//! Native view subclasses. `NshView` backs `<view>` and `<image>` (and, through
//! [`crate::text_view::TextView`], `<text>`). It implements what plain
//! UIViews cannot: `pointerEvents`, `hitSlop` and accessibility computed
//! from the app's properties.

use std::{
    cell::RefCell,
    sync::{Arc, Weak as SyncWeak},
};

use block2::RcBlock;
use nsh_core::{
    Accessibility, AccessibilityCurrent, AccessibilityRole, Checked, ClipPath, EventKind,
    EventMask, EventPayload, FadingEdge, NodeId, PayloadValue, PointerEvents, Points, ViewProps,
    keymap::Keystroke,
    scroll::{EdgeFade, fading_edges},
};
use nsh_engine::EngineControl;
use objc2::{
    ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
    rc::{Retained, Weak},
    runtime::{AnyObject, ProtocolObject},
    sel,
};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGColor;
use objc2_foundation::{NSArray, NSNumber, NSObject, NSObjectProtocol, NSSet, NSString, ns_string};
use objc2_quartz_core::{CABasicAnimation, CAGradientLayer, CALayer};
use objc2_ui_kit::{
    NSLayoutConstraint, UIAccessibilityContainerType, UIAccessibilityCustomAction,
    UIAccessibilityPageScrolledNotification, UIAccessibilityPostNotification,
    UIAccessibilityScrollDirection, UIAccessibilityTraitAdjustable, UIAccessibilityTraitButton,
    UIAccessibilityTraitHeader, UIAccessibilityTraitImage, UIAccessibilityTraitKeyboardKey,
    UIAccessibilityTraitLink, UIAccessibilityTraitNone, UIAccessibilityTraitNotEnabled,
    UIAccessibilityTraitSearchField, UIAccessibilityTraitSelected, UIAccessibilityTraitStaticText,
    UIAccessibilityTraitSummaryElement, UIAccessibilityTraitUpdatesFrequently,
    UIAccessibilityTraits, UIEvent, UIFocusAnimationCoordinator, UIFocusUpdateContext,
    UIGestureRecognizer, UIGestureRecognizerState, UIImage, UIKeyCommand,
    UILargeContentViewerInteraction, UIPress, UIPressesEvent, UIResponder, UIScrollView,
    UIScrollViewDelegate, UITapGestureRecognizer, UITouch, UIView,
};

use crate::target::EventTarget;

#[derive(Default)]
struct NshScrollViewIvars {
    /// Outer scroll mask currently owned by [`crate::visual::Visual`].
    mask: RefCell<Option<Weak<CALayer>>>,
    /// Viewport-fixed decoration overlays and backdrop layer, if any
    /// ([`set_viewport_layers`]).
    fixed_layers: RefCell<Option<FixedLayers>>,
    /// Its fading edges (`fadingEdgeLength`), while it has any
    /// ([`set_fade`]).
    fade: RefCell<Option<Fade>>,
}

/// The layers a scroll view keeps at its viewport (`front` and `back`
/// overlays, and a backdrop effect view's layer) and whether each mirrors a
/// `bounds.origin` animation.
#[derive(Default)]
struct FixedLayers {
    front: Option<Weak<CALayer>>,
    back: Option<Weak<CALayer>>,
    backdrop: Option<Weak<CALayer>>,
    mirrored: [bool; 3],
}

/// A scroll view's fading edges: a gradient masking the view that holds
/// its content, over the viewport. A mask on the scroll view's own layer
/// would fade everything in it, UIKit's indicators (subviews among the
/// content) and the built-in bar (a child pinned to the viewport) too, so
/// the content moves into a [`FadeView`] of its own, below them, which
/// the mask covers; a zoomable view's content is in its zoom view
/// already, which is masked instead. Nothing is laid out again: the
/// holder sits at the content's origin, so the children keep their
/// frames, and a scroll moves the mask alone ([`NshScrollView::sync_fade`]).
struct Fade {
    /// The lengths in the scroll view's own space: a mirrored view's
    /// `scaleX = -1` shows its left as the right.
    edge: FadingEdge,
    horizontal: bool,
    /// The view the mask is on: the holder, or the zoom view.
    target: Retained<UIView>,
    /// `target` is a [`FadeView`] of ours, which goes when the fade does.
    holder: bool,
    /// The mask, made once an edge first fades.
    mask: Option<Retained<CAGradientLayer>>,
    /// The stops it shows ([`fade_stops`]); `None` while no edge fades,
    /// when it is off its view.
    stops: Option<[(f32, f32); 4]>,
    /// The axis its stops were laid along.
    laid: Option<bool>,
}

define_class!(
    /// Holds a fading scroll view's content ([`Fade`]): a plain view at
    /// the content's origin that touches pass through, to its children or
    /// to the scroll view.
    #[unsafe(super(UIView, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "NshFadeView"]
    struct FadeView;

    impl FadeView {
        // Children may lie anywhere in the content: the holder's own size
        // does not bound them.
        #[unsafe(method(pointInside:withEvent:))]
        fn point_inside(&self, _point: CGPoint, _event: Option<&UIEvent>) -> bool {
            true
        }

        #[unsafe(method_id(hitTest:withEvent:))]
        fn hit_test(&self, point: CGPoint, event: Option<&UIEvent>) -> Option<Retained<UIView>> {
            // SAFETY: calling UIView's implementation.
            let hit: Option<Retained<UIView>> =
                unsafe { msg_send![super(self), hitTest: point, withEvent: event] };
            hit.filter(|v| !std::ptr::eq::<UIView>(&**v, &**self))
        }
    }
);

define_class!(
    #[unsafe(super(UIScrollView, UIView, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = NshScrollViewIvars]
    struct NshScrollView;

    impl NshScrollView {
        #[unsafe(method_id(initWithFrame:))]
        fn init_with_frame(this: objc2::rc::Allocated<Self>, frame: CGRect) -> Retained<Self> {
            let this = this.set_ivars(NshScrollViewIvars::default());
            // SAFETY: UIScrollView's designated initializer.
            unsafe { msg_send![super(this), initWithFrame: frame] }
        }

        #[unsafe(method(setBounds:))]
        fn set_bounds(&self, bounds: CGRect) {
            // SAFETY: calling UIScrollView's implementation.
            let _: () = unsafe { msg_send![super(self), setBounds: bounds] };
            self.sync_mask();
            self.sync_viewport_layers();
            self.sync_fade();
        }

        #[unsafe(method(setContentSize:))]
        fn set_content_size(&self, size: CGSize) {
            // SAFETY: calling UIScrollView's implementation.
            let _: () = unsafe { msg_send![super(self), setContentSize: size] };
            self.sync_fade();
        }

        #[unsafe(method(adjustedContentInsetDidChange))]
        fn adjusted_content_inset_did_change(&self) {
            // SAFETY: calling UIScrollView's implementation, as UIKit asks.
            let _: () = unsafe { msg_send![super(self), adjustedContentInsetDidChange] };
            self.sync_fade();
        }
    }
);

impl NshScrollView {
    fn owns_mask(&self, layer: &CALayer) -> bool {
        self.ivars()
            .mask
            .borrow()
            .as_ref()
            .and_then(Weak::load)
            .is_some_and(|ours| Retained::as_ptr(&ours) == std::ptr::from_ref(layer))
    }

    /// Keeps NSH's top-left-anchored outer scroll mask aligned with the scroll
    /// view's viewport origin, mirroring any running `bounds.origin` animation
    /// (such as UIKit keyboard avoidance) onto `mask.position`.
    fn sync_mask(&self) {
        let Some(mask) = self.layer().mask() else {
            return;
        };
        if !self.owns_mask(&mask) {
            return;
        }
        crate::decor::quiet(|| mask.setPosition(self.bounds().origin));
        self.follow_origin(&mask);
    }

    /// Keeps the fixed decoration layers (and a backdrop effect layer) at
    /// the viewport, like the mask. Nothing is clipped to the overlays.
    fn sync_viewport_layers(&self) {
        let mut slot = match self.ivars().fixed_layers.try_borrow_mut() {
            Ok(slot) => slot,
            Err(_) => return,
        };
        let Some(fixed) = slot.as_mut() else { return };
        let layers = [
            fixed.front.as_ref().and_then(Weak::load),
            fixed.back.as_ref().and_then(Weak::load),
            fixed.backdrop.as_ref().and_then(Weak::load),
        ];
        if layers.iter().all(Option::is_none) {
            return;
        }
        let origin = self.bounds().origin;
        // SAFETY: plain Core Animation getter on the view's layer.
        let animating =
            unsafe { self.layer().animationForKey(ns_string!("bounds.origin")) }.is_some();
        for (i, l) in layers.iter().enumerate() {
            let Some(l) = l else { continue };
            // Overlays anchor at (0, 0); a view's layer anchors at (0.5, 0.5).
            let target = if i == 2 {
                let size = l.bounds().size;
                CGPoint::new(origin.x + size.width / 2.0, origin.y + size.height / 2.0)
            } else {
                origin
            };
            if l.position() != target {
                crate::decor::quiet(|| l.setPosition(target));
            }
            if fixed.mirrored[i] || animating {
                self.follow_origin(l);
            }
            fixed.mirrored[i] = animating;
        }
    }

    /// Mirrors a running `bounds.origin` animation (UIKit's keyboard
    /// avoidance) onto `mask.position`, a layer pinned to the viewport in
    /// the content's space.
    fn follow_origin(&self, mask: &CALayer) {
        let pos_key = ns_string!("position");
        // SAFETY: plain Core Animation getter.
        let anim = unsafe { self.layer().animationForKey(ns_string!("bounds.origin")) };
        if let Some(anim) = anim.and_then(|a| a.downcast::<CABasicAnimation>().ok()) {
            // SAFETY: CAAnimation conforms to NSCopying; the copy is ours.
            let pos: Retained<CABasicAnimation> = unsafe { msg_send![&*anim, copy] };
            pos.setKeyPath(Some(pos_key));
            pos.setDelegate(None);
            mask.addAnimation_forKey(&pos, Some(pos_key));
        } else {
            mask.removeAnimationForKey(pos_key);
        }
    }

    /// Fades the content at the edges of the viewport, to the offset, the
    /// viewport, the content and its insets: the mask's stops change only
    /// when the fades do, and it moves with the viewport (a layer property;
    /// nothing is laid out). A view without fading edges returns at once,
    /// and one whose fades show nothing (its content fits) has no mask.
    fn sync_fade(&self) {
        // UIKit may move the offset while `set_fade` holds it: it syncs
        // once done.
        let Ok(mut slot) = self.ivars().fade.try_borrow_mut() else {
            return;
        };
        let Some(f) = slot.as_mut() else {
            return;
        };
        let bounds = self.bounds();
        let size = self.contentSize();
        let inset = self.adjustedContentInset();
        // UIKit's offsets run from minus the leading inset.
        let (viewport, total, offset) = if f.horizontal {
            (
                bounds.size.width,
                size.width + inset.left + inset.right,
                bounds.origin.x + inset.left,
            )
        } else {
            (
                bounds.size.height,
                size.height + inset.top + inset.bottom,
                bounds.origin.y + inset.top,
            )
        };
        let (start, end) = fading_edges(
            f.edge,
            Points(viewport as f32),
            Points(total as f32),
            Points(offset as f32),
        );
        let stops = fade_stops(start, end, viewport as f32);
        let layer = f.target.layer();
        let Some(stops) = stops else {
            f.stops = None;
            if let Some(mask) = &f.mask
                && is_mask_of(&layer, mask)
            {
                // SAFETY: clearing the holder's mask, ours.
                crate::decor::quiet(|| unsafe { layer.setMask(None) });
            }
            return;
        };
        let mask = f
            .mask
            .get_or_insert_with(|| {
                let mask = CAGradientLayer::new();
                // Pinned by its top left, as the outer scroll mask is.
                mask.setAnchorPoint(CGPoint::ZERO);
                mask.setStartPoint(CGPoint::ZERO);
                mask
            })
            .clone();
        let laid = (f.laid != Some(f.horizontal)).then_some(f.horizontal);
        let restop = f.stops != Some(stops) || laid.is_some();
        f.stops = Some(stops);
        f.laid = Some(f.horizontal);
        // The viewport in the masked view's space: the content's for the
        // holder, the unzoomed content's for a zoom view.
        let me: &UIView = self;
        let viewport = f.target.convertRect_fromView(bounds, Some(me));
        let follows = f.holder;
        drop(slot);
        crate::decor::quiet(|| {
            if let Some(horizontal) = laid {
                mask.setEndPoint(if horizontal {
                    CGPoint::new(1.0, 0.0)
                } else {
                    CGPoint::new(0.0, 1.0)
                });
            }
            if restop {
                set_fade_stops(&mask, &stops);
            }
            let size = CGRect::new(CGPoint::ZERO, viewport.size);
            if mask.bounds() != size {
                mask.setBounds(size);
            }
            if mask.position() != viewport.origin {
                mask.setPosition(viewport.origin);
            }
            if !is_mask_of(&layer, &mask) {
                // SAFETY: the masked view's layer owns the mask, which has
                // no superlayer of its own.
                unsafe { layer.setMask(Some(&mask)) };
            }
        });
        if follows {
            self.follow_origin(&mask);
        }
    }
}

/// Whether `mask` is `layer`'s mask.
fn is_mask_of(layer: &CALayer, mask: &CALayer) -> bool {
    layer.mask().is_some_and(|m| std::ptr::eq(&*m, mask))
}

/// The stops of a fading-edge mask over a viewport `viewport` points long:
/// the content's opacity and where along the axis (0 at the start, 1 at
/// the end), from the edge's opacity to full `length` in. `None` when
/// neither edge fades: the mask comes off.
fn fade_stops(start: EdgeFade, end: EdgeFade, viewport: f32) -> Option<[(f32, f32); 4]> {
    if viewport <= 0.0 || !(start.is_visible() || end.is_visible()) {
        return None;
    }
    let along = |length: Points| (length.0 / viewport).clamp(0.0, 0.5);
    Some([
        (start.edge_opacity(), 0.0),
        (1.0, along(start.length)),
        (1.0, 1.0 - along(end.length)),
        (end.edge_opacity(), 1.0),
    ])
}

/// Gives `mask` the opacities and locations of `stops`.
fn set_fade_stops(mask: &CAGradientLayer, stops: &[(f32, f32); 4]) {
    let colors: Vec<Retained<AnyObject>> = stops
        .iter()
        .map(|&(alpha, _)| {
            let color = CGColor::new_srgb(0.0, 0.0, 0.0, alpha as f64);
            // SAFETY: a CGColor, which `colors` takes; CF objects are
            // Objective-C objects.
            unsafe {
                Retained::from_raw(CFRetained::into_raw(color).as_ptr().cast()).expect("color")
            }
        })
        .collect();
    let locations: Vec<Retained<NSNumber>> = stops
        .iter()
        .map(|&(_, at)| NSNumber::new_f64(at as f64))
        .collect();
    // SAFETY: an array of CGColors, as `colors` documents.
    unsafe { mask.setColors(Some(&NSArray::from_retained_slice(&colors))) };
    mask.setLocations(Some(&NSArray::from_retained_slice(&locations)));
}

/// Gives scroll view `view` fading edges `edge` along its axis
/// (`horizontal`; `mirrored` when it is shown right to left), or takes them
/// away. Its content (the node children of `container`, where children go,
/// but the bars in `pinned`) moves into a holder masked over the viewport,
/// or the zoom view of a zoomable view (`zoom`) is masked; the bars and
/// UIKit's indicators stay above, unfaded. A view whose edges are all zero
/// has no holder and no mask.
#[allow(clippy::too_many_arguments)]
pub(crate) fn set_fade(
    view: &UIView,
    edge: FadingEdge,
    horizontal: bool,
    mirrored: bool,
    zoom: Option<&UIView>,
    container: &UIView,
    pinned: &[Retained<UIView>],
    mtm: MainThreadMarker,
) {
    let Some(scroll) = view.downcast_ref::<NshScrollView>() else {
        return;
    };
    let old = scroll.ivars().fade.borrow_mut().take();
    if edge.is_none() {
        if let Some(old) = old {
            unfade(old);
        }
        return;
    }
    // The holder stays while it can: moving the children is not free.
    let keep = old.as_ref().is_some_and(|f| match zoom {
        Some(zoom) => std::ptr::eq::<UIView>(&*f.target, zoom),
        None => {
            f.holder
                && f.target
                    .superview()
                    .is_some_and(|s| std::ptr::eq::<UIView>(&*s, container))
        }
    });
    let mut fade = match old {
        Some(f) if keep => f,
        old => {
            // One on a view it no longer fits (the view began or stopped
            // zooming, its children went elsewhere) goes first.
            if let Some(old) = old {
                unfade(old);
            }
            let target = match zoom {
                Some(zoom) => zoom.retain(),
                None => {
                    let holder: Retained<FadeView> =
                        // SAFETY: a plain view initializer.
                        unsafe { msg_send![FadeView::alloc(mtm), init] };
                    let holder = Retained::into_super(holder);
                    // Below everything: the node children move in, and
                    // UIKit's views (indicators, refresh control) stay where
                    // they were around them.
                    container.insertSubview_atIndex(&holder, 0);
                    holder
                }
            };
            Fade {
                edge,
                horizontal,
                holder: zoom.is_none(),
                target,
                mask: None,
                stops: None,
                laid: None,
            }
        }
    };
    // In its own space: a mirrored view shows its left at the right.
    fade.edge = if mirrored && horizontal {
        FadingEdge {
            start: edge.end,
            end: edge.start,
        }
    } else {
        edge
    };
    fade.horizontal = horizontal;
    if fade.holder {
        gather(&fade.target, container, pinned);
    }
    *scroll.ivars().fade.borrow_mut() = Some(fade);
    scroll.sync_fade();
}

/// Moves the node children of `container` into `holder`, in their order,
/// and the bars of `pinned` out of it, above it.
fn gather(holder: &UIView, container: &UIView, pinned: &[Retained<UIView>]) {
    let is_pinned = |v: &UIView| pinned.iter().any(|p| std::ptr::eq::<UIView>(&**p, v));
    for child in holder.subviews().iter() {
        if is_pinned(&child) {
            container.insertSubview_aboveSubview(&child, holder);
        }
    }
    // Node views are tagged with their id; UIKit's own views are not.
    for child in container.subviews().iter() {
        if child.tag() > 0 && !is_pinned(&child) && !std::ptr::eq::<UIView>(&*child, holder) {
            holder.addSubview(&child);
        }
    }
}

/// Takes a fade away: its mask off the view it is on, and a holder's
/// children back where it was, in their order.
fn unfade(fade: Fade) {
    let layer = fade.target.layer();
    if let Some(mask) = &fade.mask
        && is_mask_of(&layer, mask)
    {
        // SAFETY: clearing the view's mask, ours.
        crate::decor::quiet(|| unsafe { layer.setMask(None) });
    }
    if !fade.holder {
        return;
    }
    if let Some(parent) = fade.target.superview() {
        for child in fade.target.subviews().iter() {
            parent.insertSubview_belowSubview(&child, &fade.target);
        }
    }
    fade.target.removeFromSuperview();
}

/// The view holding the content of fading scroll view `view`, which its
/// children go into ([`set_fade`]).
pub(crate) fn fade_holder(view: &UIView) -> Option<Retained<UIView>> {
    let scroll = view.downcast_ref::<NshScrollView>()?;
    let fade = scroll.ivars().fade.borrow();
    fade.as_ref().filter(|f| f.holder).map(|f| f.target.clone())
}

/// Takes the fading edges of scroll view `view` away for now: its zoom
/// view is about to come or go, taking the content along
/// (`crate::zoom::set_zoomable`). [`set_fade`] gives them back.
pub(crate) fn pause_fade(view: &UIView) {
    if let Some(scroll) = view.downcast_ref::<NshScrollView>()
        && let Some(old) = scroll.ivars().fade.borrow_mut().take()
    {
        unfade(old);
    }
}

/// Whether scroll view `view` has fading edges.
pub(crate) fn fades(view: &UIView) -> bool {
    view.downcast_ref::<NshScrollView>()
        .is_some_and(|scroll| scroll.ivars().fade.borrow().is_some())
}

pub(crate) fn scroll_view(mtm: MainThreadMarker) -> Retained<UIScrollView> {
    // SAFETY: calls `NshScrollView::init_with_frame`.
    let scroll: Retained<NshScrollView> =
        unsafe { msg_send![NshScrollView::alloc(mtm), initWithFrame: CGRect::ZERO] };
    Retained::into_super(scroll)
}

pub(crate) fn set_scroll_mask(view: &UIView, mask: Option<&CALayer>) {
    if let Some(scroll) = view.downcast_ref::<NshScrollView>() {
        let prev = scroll
            .ivars()
            .mask
            .replace(mask.map(Weak::new))
            .and_then(|w| w.load());
        if let Some(prev) = prev
            && mask.is_none_or(|m| Retained::as_ptr(&prev) != std::ptr::from_ref(m))
        {
            prev.removeAnimationForKey(ns_string!("position"));
        }
        if mask.is_some() {
            scroll.sync_mask();
        }
    }
}

/// Keeps the given decoration overlays and backdrop layer of a scroll view at
/// its viewport while the content scrolls; all `None` lets go of them.
pub(crate) fn set_viewport_layers(
    view: &UIView,
    front: Option<&CALayer>,
    back: Option<&CALayer>,
    backdrop: Option<&CALayer>,
) {
    if let Some(scroll) = view.downcast_ref::<NshScrollView>() {
        if front.is_none() && back.is_none() && backdrop.is_none() {
            scroll.ivars().fixed_layers.replace(None);
        } else {
            scroll.ivars().fixed_layers.replace(Some(FixedLayers {
                front: front.map(Weak::new),
                back: back.map(Weak::new),
                backdrop: backdrop.map(Weak::new),
                mirrored: [true; 3],
            }));
        }
        scroll.sync_viewport_layers();
    }
}

pub(crate) fn sync_scroll_mask(view: &UIView) {
    if let Some(scroll) = view.downcast_ref::<NshScrollView>() {
        scroll.sync_mask();
    }
}

pub(crate) fn owns_scroll_mask(view: &UIView, layer: &CALayer) -> bool {
    view.downcast_ref::<NshScrollView>()
        .is_some_and(|scroll| scroll.owns_mask(layer))
}

#[derive(Clone, Default)]
pub(crate) struct FileDrop {
    listener: Arc<()>,
    drag: u64,
}

impl FileDrop {
    pub(crate) fn same_listener(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.listener, &other.listener)
    }

    pub(crate) fn same_drag(&self, other: &Self) -> bool {
        self.drag == other.drag
    }
}

#[derive(Default)]
struct FileDrag {
    session: Option<Weak<AnyObject>>,
    count: usize,
    current: FileDrop,
}

impl FileDrag {
    fn over(&self, session: &AnyObject) -> bool {
        self.session
            .as_ref()
            .and_then(Weak::load)
            .is_some_and(|s| std::ptr::eq(&*s, session))
    }
}

#[derive(Default)]
pub(crate) struct NshViewIvars {
    props: RefCell<ViewProps>,
    viewer: RefCell<Option<Retained<UILargeContentViewerInteraction>>>,
    /// Where accessibility actions are reported (set once the view is mounted).
    control: RefCell<Option<EngineControl>>,
    /// The surface's target, for raw keys and focus (set once mounted). A
    /// weak reference: the target's mounter owns this view.
    target: RefCell<Option<Weak<EventTarget>>>,
    /// The events the app listens to, which key handling reads without the
    /// mounter (`key_capture` and `on_key_down` / `on_key_up`).
    events: std::cell::Cell<EventMask>,
    drop_contents: RefCell<Option<Box<crate::file_drop::Destination>>>,
    file_drag: RefCell<Option<Box<FileDrag>>>,
    /// A tap that focuses this view when it is `focusable` without taking
    /// presses (it neither claims nor cancels touches).
    focus_tap: RefCell<Option<Retained<FocusTap>>>,
    /// The view handles presses: an accessibility element by default, and
    /// "activate" presses it.
    pressable: std::cell::Cell<bool>,
    /// The area descendants cover outside the bounds (`MountItem::Overflow`):
    /// touches there are looked for in the subviews.
    overflow: std::cell::Cell<Option<CGRect>>,
    /// `clipPath`: outside it, touches reach neither the view nor its
    /// subviews.
    clip: RefCell<Option<ClipPath>>,
    /// The view that holds the children inside interactive glass
    /// (`Decor::set_glass`): a touch on it, between the children, is a touch
    /// on this view, which must land inside the glass for it to react.
    glass: RefCell<Option<Retained<UIView>>>,
    glass_overflow: std::cell::Cell<bool>,
    /// An `increment` / `decrement` reported whose value has not arrived
    /// yet, and the value VoiceOver read since (`Some` once it asked).
    step: RefCell<Option<Option<String>>>,
    /// A header bar button's custom view: its width and height constraints
    /// (the bar sizes such a view with Auto Layout).
    size: RefCell<Option<[Retained<NSLayoutConstraint>; 2]>>,
    /// Invisible `UITextField` proxy created only while this view listens
    /// with `onTextInput` and holds focus.
    ime_field: RefCell<Option<Retained<crate::input::CustomImeField>>>,
    /// True while handing first responder from this view to its own
    /// `ime_field`, suppressing a spurious blur.
    ime_redirect: std::cell::Cell<bool>,
    /// True while restoring first responder from `ime_field` back to this
    /// view when `onTextInput` is removed, suppressing a duplicate `onFocus`.
    ime_restoring: std::cell::Cell<bool>,
    /// True while `ime_field` gives up first responder: UIKit offers it to
    /// the nearest view around it, this one, which is losing the focus too.
    ime_leaving: std::cell::Cell<bool>,
}

define_class!(
    /// A UIView with React Native's touch and accessibility properties.
    #[unsafe(super(UIView, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = NshViewIvars]
    pub(crate) struct NshView;

    impl NshView {
        /// Sets this class's ivars for subclasses (`TextView`, `CanvasView`) too.
        #[unsafe(method_id(initWithFrame:))]
        fn init_with_frame(this: objc2::rc::Allocated<Self>, frame: CGRect) -> Retained<Self> {
            let this = this.set_ivars(NshViewIvars::default());
            // SAFETY: UIView's designated initializer.
            let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
            // UIKit defaults `multipleTouchEnabled` to false and drops a second
            // finger hitting the view before `TouchTracker` sees it, breaking
            // multi-finger `onTouch` streams (e.g. pinch-to-zoom on a canvas).
            view.setMultipleTouchEnabled(true);
            view
        }

        #[unsafe(method_id(hitTest:withEvent:))]
        fn hit_test(&self, point: CGPoint, event: Option<&UIEvent>) -> Option<Retained<UIView>> {
            self.hit(point, event)
        }

        #[unsafe(method(pointInside:withEvent:))]
        fn point_inside(&self, point: CGPoint, event: Option<&UIEvent>) -> bool {
            self.inside(point, event)
        }

        #[unsafe(method(isAccessibilityElement))]
        fn is_accessibility_element(&self) -> bool {
            self.a11y_element()
        }

        #[unsafe(method_id(accessibilityLabel))]
        fn accessibility_label(&self) -> Option<Retained<NSString>> {
            self.a11y_label()
        }

        // The description, then the hint: UIKit has one place for what
        // VoiceOver reads after the name and the value.
        #[unsafe(method_id(accessibilityHint))]
        fn accessibility_hint(&self) -> Option<Retained<NSString>> {
            self.ivars()
                .props
                .borrow()
                .accessibility
                .help_text(None)
                .as_deref()
                .map(NSString::from_str)
        }

        #[unsafe(method_id(accessibilityValue))]
        fn accessibility_value(&self) -> Option<Retained<NSString>> {
            let value = self.a11y_value(&self.ivars().props.borrow());
            if let Some(read) = self.ivars().step.borrow_mut().as_mut() {
                *read = Some(value.clone().unwrap_or_default());
            }
            value.map(|v| NSString::from_str(&v))
        }

        #[unsafe(method(accessibilityTraits))]
        fn accessibility_traits(&self) -> UIAccessibilityTraits {
            self.a11y_traits()
        }

        #[unsafe(method(accessibilityContainerType))]
        fn accessibility_container_type(&self) -> UIAccessibilityContainerType {
            container_type(&self.ivars().props.borrow().accessibility)
        }

        #[unsafe(method(accessibilityElementsHidden))]
        fn accessibility_elements_hidden(&self) -> bool {
            self.ivars().props.borrow().accessibility.hidden || self.cut_from_table()
        }

        #[unsafe(method_id(accessibilityIdentifier))]
        fn accessibility_identifier(&self) -> Option<Retained<NSString>> {
            self.ivars().props.borrow().test_id.as_deref().map(NSString::from_str)
        }

        #[unsafe(method_id(accessibilityCustomActions))]
        fn accessibility_custom_actions(&self) -> Option<Retained<NSArray<UIAccessibilityCustomAction>>> {
            self.a11y_actions()
        }

        #[unsafe(method(accessibilityActivate))]
        fn accessibility_activate(&self) -> bool {
            self.a11y_activate()
        }

        /// VoiceOver's three-finger swipe on what the view holds, asked of
        /// each view up from there until one scrolls.
        #[unsafe(method(accessibilityScroll:))]
        fn accessibility_scroll(&self, direction: UIAccessibilityScrollDirection) -> bool {
            let grid = matches!(
                self.ivars().props.borrow().accessibility.role,
                AccessibilityRole::Grid | AccessibilityRole::Table
            );
            if grid && page_inside(self, direction) {
                // SAFETY: a system notification, without an argument.
                unsafe {
                    UIAccessibilityPostNotification(UIAccessibilityPageScrolledNotification, None);
                }
                true
            } else {
                // SAFETY: the superclass's method.
                unsafe { msg_send![super(self), accessibilityScroll: direction] }
            }
        }

        #[unsafe(method(accessibilityIncrement))]
        fn accessibility_increment(&self) {
            self.standard_action("increment");
        }

        #[unsafe(method(accessibilityDecrement))]
        fn accessibility_decrement(&self) {
            self.standard_action("decrement");
        }

        /// A `focusable` view is a stop of the keyboard focus (`focusable`,
        /// or taking presses), as Tab and `ref.focus()` move it there. A
        /// transparent one takes it too ([`crate::keyboard::shown`]), as on
        /// the other platforms: a popup coming in from `opacity: 0` has the
        /// item it asked for focused as it opens. Tab passes over it.
        #[unsafe(method(canBecomeFirstResponder))]
        fn can_become_first_responder(&self) -> bool {
            self.is_focus_stop() && crate::keyboard::shown(self)
        }

        /// It edits no text: no software keyboard comes up for it
        /// ([`crate::keyboard::no_software_keyboard`]).
        #[unsafe(method_id(inputView))]
        fn input_view(&self) -> Option<Retained<UIView>> {
            crate::keyboard::no_software_keyboard(self)
        }

        /// The same stop is a UIKit focus item, so the system's own Tab
        /// traversal reaches it from the window's initial focus (where
        /// available) and the focus engine follows the responder where it
        /// is visible: the engine passes over a transparent one, and one
        /// inside a `disabled` view, as Tab does.
        #[unsafe(method(canBecomeFocused))]
        fn can_become_focused(&self) -> bool {
            self.is_focus_stop()
                && crate::keyboard::visible(self)
                && !crate::keyboard::in_disabled_subtree(self)
        }

        /// UIKit focus entered or left this item: the first responder
        /// follows, so hardware keys go to the view the system focused.
        #[allow(deprecated)]
        #[unsafe(method(didUpdateFocusInContext:withAnimationCoordinator:))]
        fn did_update_focus(
            &self,
            context: &UIFocusUpdateContext,
            coordinator: &UIFocusAnimationCoordinator,
        ) {
            // SAFETY: calling the superclass implementation.
            let _: () = unsafe {
                msg_send![
                    super(self),
                    didUpdateFocusInContext: context,
                    withAnimationCoordinator: coordinator
                ]
            };
            crate::keyboard::adopt_focus(context);
        }

        /// Key commands of a focused stop: a Tab an app shortcut binds or a
        /// mounted capture takes gets a `UIKeyCommand` with priority, so
        /// UIKit's focus traversal does not take it first. A normal
        /// (unbound, uncaptured) Tab gets none and follows the focus engine.
        #[unsafe(method_id(keyCommands))]
        fn key_commands(&self) -> Option<Retained<NSArray<UIKeyCommand>>> {
            // SAFETY: calling the superclass implementation.
            let inherited: Option<Retained<NSArray<UIKeyCommand>>> =
                unsafe { msg_send![super(self), keyCommands] };
            if self.isFirstResponder() && self.is_focus_stop() {
                crate::keyboard::tab_key_commands(self, inherited)
            } else {
                inherited
            }
        }

        /// `nshTabKeyCommand:`: a bound or captured Tab delivered with
        /// priority.
        #[unsafe(method(nshTabKeyCommand:))]
        fn nsh_tab_key_command(&self, command: &UIKeyCommand) {
            crate::keyboard::tab_command(self, command);
        }

        /// The keyboard focus moved to the view: its `focus:` styles and
        /// `onFocus` report it, as an input's do.
        #[unsafe(method(becomeFirstResponder))]
        fn become_first_responder(&self) -> bool {
            if self.ivars().ime_leaving.get() {
                false
            } else if self.holds_ime_focus() {
                // It has the focus already, through its input method proxy.
                true
            } else {
                let was = self.isFirstResponder();
                // SAFETY: calling the superclass implementation.
                let accepted: bool = unsafe { msg_send![super(self), becomeFirstResponder] };
                if accepted && !was && !self.ivars().ime_restoring.get() {
                    self.focus_changed(true);
                    if self.events().contains(EventKind::TextInput) {
                        self.activate_ime_field();
                    }
                }
                accepted
            }
        }

        /// The keyboard focus left the view: no key release is invented for
        /// the keys it held, and its `onBlur` reports the move.
        #[unsafe(method(resignFirstResponder))]
        fn resign_first_responder(&self) -> bool {
            // SAFETY: calling the superclass implementation.
            let resigned: bool = unsafe { msg_send![super(self), resignFirstResponder] };
            // A component's view handing the focus to its component's own
            // views keeps NSH's focus; so does handing off to this view's
            // own hidden IME proxy.
            if resigned
                && !self.ivars().ime_redirect.get()
                && !crate::component::handing_in(self.id())
            {
                self.focus_changed(false);
                if let Some(target) = self.keyboard_target() {
                    // On the next turn the root takes the keys back only if
                    // nothing (an input, a hosted view, another custom view)
                    // took the focus meanwhile.
                    target.restore_root_focus_for(self);
                }
            }
            resigned
        }

        /// Hardware keys on a focused view: the app's shortcuts, then the
        /// raw notifications and the capture rules
        /// ([`crate::keyboard::began`]).
        #[unsafe(method(pressesBegan:withEvent:))]
        fn presses_began(&self, presses: &NSSet<UIPress>, event: Option<&UIPressesEvent>) {
            if !crate::keyboard::began(self, presses) {
                // SAFETY: calling the superclass implementation.
                let _: () = unsafe { msg_send![super(self), pressesBegan: presses, withEvent: event] };
            }
        }

        /// UIKit reports no keyboard transition through it: the press goes
        /// on unchanged (`crate::keyboard::changed`).
        #[unsafe(method(pressesChanged:withEvent:))]
        fn presses_changed(&self, presses: &NSSet<UIPress>, event: Option<&UIPressesEvent>) {
            if !crate::keyboard::changed(self, presses) {
                // SAFETY: calling the superclass implementation.
                let _: () =
                    unsafe { msg_send![super(self), pressesChanged: presses, withEvent: event] };
            }
        }

        /// A key's release, if this view has the keyboard focus now.
        #[unsafe(method(pressesEnded:withEvent:))]
        fn presses_ended(&self, presses: &NSSet<UIPress>, event: Option<&UIPressesEvent>) {
            if !crate::keyboard::ended(self, presses) {
                // SAFETY: calling the superclass implementation.
                let _: () = unsafe { msg_send![super(self), pressesEnded: presses, withEvent: event] };
            }
        }

        /// A key's press was cancelled: no release is synthesized.
        #[unsafe(method(pressesCancelled:withEvent:))]
        fn presses_cancelled(&self, presses: &NSSet<UIPress>, event: Option<&UIPressesEvent>) {
            if !crate::keyboard::cancelled(self, presses) {
                // SAFETY: calling the superclass implementation.
                let _: () =
                    unsafe { msg_send![super(self), pressesCancelled: presses, withEvent: event] };
            }
        }
    }
);

define_class!(
    /// The tap that gives a `focusable` view without press handlers the
    /// keyboard focus ([`NshView::update_focus_tap`]). It only watches the
    /// touch: a tap recognizer otherwise claims it on release, before the
    /// press of a pressable view inside the focusable one ends, and that
    /// press never arrives.
    #[unsafe(super(UITapGestureRecognizer, UIGestureRecognizer, NSObject))]
    #[thread_kind = MainThreadOnly]
    pub(crate) struct FocusTap;

    impl FocusTap {
        /// A touch on a stop inside the view is that stop's: its own focus
        /// tap focuses it, an input focuses itself, and a control (a view
        /// that takes presses) takes its press and no focus.
        #[unsafe(method(touchesBegan:withEvent:))]
        fn touches_began(&self, touches: &NSSet<UITouch>, event: &UIEvent) {
            if let (Some(view), Some(touch)) = (self.view(), touches.anyObject())
                && crate::keyboard::stop_inside(&touch, &view)
            {
                // SAFETY: `setState:` is the subclass API of
                // UIGestureRecognizer.
                let _: () = unsafe { msg_send![self, setState: UIGestureRecognizerState::Failed] };
                return;
            }
            // SAFETY: calling the superclass implementation.
            let _: () = unsafe { msg_send![super(self), touchesBegan: touches, withEvent: event] };
        }

        /// The recognizers of the views inside (a press, another gesture)
        /// recognize the same touch.
        #[unsafe(method(canPreventGestureRecognizer:))]
        fn can_prevent(&self, _other: &UIGestureRecognizer) -> bool {
            false
        }
    }
);

impl FocusTap {
    fn new(mtm: MainThreadMarker, target: &EventTarget) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: the designated initializer; `handleFocusTap:` is
        // implemented by `EventTarget`, which the mounter keeps alive as
        // long as the recognizer's view.
        let this: Retained<Self> = unsafe {
            msg_send![super(this), initWithTarget: target, action: sel!(handleFocusTap:)]
        };
        // The view's own press handlers still hear the touches.
        this.setCancelsTouchesInView(false);
        this.setDelaysTouchesBegan(false);
        this.setDelaysTouchesEnded(false);
        this
    }
}

impl NshView {
    /// `pointerEvents`.
    pub(crate) fn pointer_events(&self) -> PointerEvents {
        self.ivars().props.borrow().pointer_events
    }

    fn hit(&self, point: CGPoint, event: Option<&UIEvent>) -> Option<Retained<UIView>> {
        if self.clipped_out(point) {
            return None;
        }
        let mode = self.ivars().props.borrow().pointer_events;
        // SAFETY: calling the superclass implementation.
        let hit = || -> Option<Retained<UIView>> {
            unsafe { msg_send![super(self), hitTest: point, withEvent: event] }
        };
        match mode {
            PointerEvents::Auto | PointerEvents::BoxNone
                if self.outside_in_overflow(point, event) =>
            {
                self.hit_overflow(point, event)
            }
            PointerEvents::Auto => hit(),
            PointerEvents::None => None,
            PointerEvents::BoxNone => hit().filter(|v| !self.is_own_box(v)),
            PointerEvents::BoxOnly => {
                let visible =
                    self.isUserInteractionEnabled() && !self.isHidden() && self.alpha() > 0.01;
                (visible && self.inside(point, event)).then(|| {
                    // Inside interactive glass, so that it reacts as well.
                    let glass = self.ivars().glass.borrow().clone();
                    glass.unwrap_or_else(|| Retained::into_super(self.retain()))
                })
            }
        }
    }

    /// Whether `hit` is this view's own box rather than one of its children:
    /// the view itself, or its interactive glass up to the view that holds
    /// the children in it.
    fn is_own_box(&self, hit: &UIView) -> bool {
        std::ptr::eq::<UIView>(hit, self.as_ref())
            || self
                .ivars()
                .glass
                .borrow()
                .as_ref()
                .is_some_and(|g| std::ptr::eq::<UIView>(hit, &**g) || g.isDescendantOfView(hit))
    }

    /// The point is outside the view (and its hit slop) but in the area
    /// its descendants cover, which UIKit's hit test never looks at.
    fn outside_in_overflow(&self, point: CGPoint, event: Option<&UIEvent>) -> bool {
        let Some(e) = self.ivars().overflow.get() else {
            return false;
        };
        point.x >= e.origin.x
            && point.y >= e.origin.y
            && point.x < e.origin.x + e.size.width
            && point.y < e.origin.y + e.size.height
            && !self.clipsToBounds()
            && self.isUserInteractionEnabled()
            && !self.isHidden()
            && self.alpha() > 0.01
            && !self.inside(point, event)
    }

    /// UIKit's hit test of the subviews, without its bounds check: the
    /// topmost subview with a target under the point; never the view itself
    /// (the point is outside it).
    fn hit_overflow(&self, point: CGPoint, event: Option<&UIEvent>) -> Option<Retained<UIView>> {
        // UIKit rejects the point at both the effect view and its holder.
        // Only a rectangular, unclipped container lets us skip those boxes.
        let subviews = match self.ivars().glass.borrow().as_deref() {
            Some(holder) if self.ivars().glass_overflow.get() => holder.subviews(),
            Some(_) => return None,
            None => self.subviews(),
        };
        for i in (0..subviews.count()).rev() {
            let sub = subviews.objectAtIndex(i);
            let local = self.convertPoint_toView(point, Some(&sub));
            if let Some(hit) = sub.hitTest_withEvent(local, event) {
                return Some(hit);
            }
        }
        None
    }

    /// The point is outside the view's `clipPath`.
    fn clipped_out(&self, point: CGPoint) -> bool {
        self.ivars().clip.borrow().as_ref().is_some_and(|clip| {
            let b = self.bounds();
            let size =
                nsh_core::geometry::size(Points(b.size.width as f32), Points(b.size.height as f32));
            let at = nsh_core::geometry::point(
                Points((point.x - b.origin.x) as f32),
                Points((point.y - b.origin.y) as f32),
            );
            !clip.contains(size, at)
        })
    }

    fn inside(&self, point: CGPoint, event: Option<&UIEvent>) -> bool {
        if self.clipped_out(point) {
            return false;
        }
        let slop = self.ivars().props.borrow().hit_slop.map(|v| v.0);
        if slop == Default::default() {
            // SAFETY: calling the superclass implementation.
            return unsafe { msg_send![super(self), pointInside: point, withEvent: event] };
        }
        let b = self.bounds();
        let x0 = b.origin.x - slop.left as f64;
        let y0 = b.origin.y - slop.top as f64;
        let x1 = b.origin.x + b.size.width + slop.right as f64;
        let y1 = b.origin.y + b.size.height + slop.bottom as f64;
        point.x >= x0 && point.x < x1 && point.y >= y0 && point.y < y1
    }

    fn a11y_element(&self) -> bool {
        is_element(
            &self.ivars().props.borrow().accessibility,
            self.ivars().pressable.get(),
            || holds_elements(self),
        ) && !self.cut_from_table()
    }

    /// A row, a cell or a title a table keeps ready beyond its edges, all
    /// of it clipped away: VoiceOver, which goes by frames and not by what
    /// shows, would stop at it among what lies beside the table. Looked at
    /// when VoiceOver asks, so scrolling a table costs nothing for it.
    fn cut_from_table(&self) -> bool {
        matches!(
            self.ivars().props.borrow().accessibility.role,
            AccessibilityRole::Row | AccessibilityRole::Cell | AccessibilityRole::ColumnHeader
        ) && crate::sight::cut_off(self)
    }

    fn a11y_label(&self) -> Option<Retained<NSString>> {
        let props = self.ivars().props.borrow();
        if let Some(label) = &props.accessibility.label {
            return Some(NSString::from_str(label));
        }
        // A group's elements read their own text, unless the group was
        // made one element.
        if is_container(&props.accessibility) && props.accessibility.accessible != Some(true) {
            return None;
        }
        drop(props);
        // Like React Native: an element without a label reads the text
        // inside it.
        let mut text = String::new();
        collect_text(self, &mut text);
        (!text.is_empty()).then(|| NSString::from_str(&text))
    }

    fn a11y_traits(&self) -> UIAccessibilityTraits {
        let props = self.ivars().props.borrow();
        let mut traits = traits(&props);
        if self.ivars().pressable.get() && props.accessibility.role == AccessibilityRole::None {
            // SAFETY: an immutable UIKit constant.
            traits |= unsafe { UIAccessibilityTraitButton };
        }
        // A control in a cell says its own state.
        let read_for_cell = match props.accessibility.role {
            AccessibilityRole::Cell => true,
            AccessibilityRole::None
            | AccessibilityRole::Text
            | AccessibilityRole::Image
            | AccessibilityRole::Header => !self.ivars().pressable.get(),
            _ => false,
        };
        if read_for_cell && in_selected(self) {
            // SAFETY: an immutable UIKit constant.
            traits |= unsafe { UIAccessibilityTraitSelected };
        }
        traits
    }

    fn a11y_actions(&self) -> Option<Retained<NSArray<UIAccessibilityCustomAction>>> {
        let props = self.ivars().props.borrow();
        let id = self.tag() as NodeId;
        let control = self.ivars().control.borrow().clone()?;
        let mtm = self.mtm();
        let actions: Vec<_> = props
            .accessibility
            .actions
            .iter()
            .filter(|a| !is_standard_action(&a.name))
            .map(|a| {
                let name = a.name.clone();
                let control = control.clone();
                let handler: RcBlock<
                    dyn Fn(std::ptr::NonNull<UIAccessibilityCustomAction>) -> objc2::runtime::Bool,
                > = RcBlock::new(move |_| {
                    action(&control, id, &name);
                    objc2::runtime::Bool::YES
                });
                let label = NSString::from_str(a.label.as_deref().unwrap_or(&a.name));
                // SAFETY: a block-based custom action (iOS 13+); UIKit copies
                // the block.
                unsafe {
                    UIAccessibilityCustomAction::initWithName_actionHandler(
                        UIAccessibilityCustomAction::alloc(mtm),
                        &label,
                        RcBlock::as_ptr(&handler),
                    )
                }
            })
            .collect();
        (!actions.is_empty()).then(|| NSArray::from_retained_slice(&actions))
    }

    fn a11y_activate(&self) -> bool {
        let id = self.tag() as NodeId;
        let Some(control) = self.ivars().control.borrow().clone() else {
            return false;
        };
        if self.has_action("activate") {
            action(&control, id, "activate");
            return true;
        }
        if self.ivars().pressable.get() {
            control.dispatch_event(id, EventKind::Press, EventPayload::None);
            return true;
        }
        false
    }
}

impl NshView {
    pub(crate) fn new(mtm: MainThreadMarker) -> Retained<Self> {
        // SAFETY: our designated initializer.
        unsafe {
            msg_send![Self::alloc(mtm), initWithFrame: CGRect::new(CGPoint::ZERO, CGSize::ZERO)]
        }
    }

    /// Sizes a view the system lays out with Auto Layout (a header bar
    /// button's custom view): width and height constraints, made once and
    /// updated after, so the bar lays it out again when its size changes —
    /// a frame set later is not read, and the view keeps the size, the hit
    /// area and the place the bar gave it at first.
    pub(crate) fn set_layout_size(&self, size: CGSize) {
        let mut kept = self.ivars().size.borrow_mut();
        match kept.as_ref() {
            Some([w, h]) => {
                if w.constant() != size.width {
                    w.setConstant(size.width);
                }
                if h.constant() != size.height {
                    h.setConstant(size.height);
                }
            }
            None => {
                self.setTranslatesAutoresizingMaskIntoConstraints(false);
                let w = self.widthAnchor().constraintEqualToConstant(size.width);
                let h = self.heightAnchor().constraintEqualToConstant(size.height);
                w.setActive(true);
                h.setActive(true);
                *kept = Some([w, h]);
            }
        }
        // The content lays out from the bounds; the bar places the origin.
        let origin = self.frame().origin;
        self.setFrame(CGRect::new(origin, size));
    }

    /// Sets the touch, accessibility and test properties.
    pub(crate) fn set_props(&self, props: ViewProps, control: &EngineControl) {
        if self.ivars().props.borrow().native_id != props.native_id {
            self.ivars().file_drag.borrow_mut().take();
            if let Some(drop) = self.ivars().drop_contents.borrow_mut().as_mut() {
                drop.pending = None;
            }
        }
        let symbol_changed =
            self.ivars().props.borrow().large_content_symbol != props.large_content_symbol;
        if symbol_changed {
            self.set_large_content_symbol(props.large_content_symbol.as_deref());
        }
        if props.large_content_symbol.is_some()
            && (symbol_changed
                || self.ivars().props.borrow().accessibility.label != props.accessibility.label)
        {
            self.setLargeContentTitle(
                props
                    .accessibility
                    .label
                    .as_deref()
                    .map(NSString::from_str)
                    .as_deref(),
            );
        }
        let late = self.late_step_value(&props);
        *self.ivars().props.borrow_mut() = props;
        *self.ivars().control.borrow_mut() = Some(control.clone());
        if !self.is_focus_stop() {
            self.drop_ime_field();
        }
        if let Some(value) = late {
            crate::system::announce(&value);
        }
    }

    /// Remembers the surface's target, for raw keys and focus. Weak: the
    /// target's mounter owns this view, so a strong reference would keep
    /// both alive.
    pub(crate) fn set_target(&self, target: &EventTarget) {
        *self.ivars().target.borrow_mut() = Some(Weak::new(target));
    }

    /// VoiceOver, Tab and UIKit's focus engine find nothing in the view from
    /// now on (they ask its props).
    pub(crate) fn retire(&self) {
        let accessibility = &mut self.ivars().props.borrow_mut().accessibility;
        accessibility.hidden = true;
        accessibility.state.disabled = true;
    }

    /// The events the app listens to (`MountItem::Events`).
    pub(crate) fn set_events(&self, events: EventMask) {
        self.ivars().events.set(events);
        if !events.contains(EventKind::FileDrop) {
            self.ivars().file_drag.borrow_mut().take();
            if let Some(drop) = self.ivars().drop_contents.borrow_mut().as_mut() {
                drop.pending = None;
            }
        }
    }

    pub(crate) fn set_drop_request(&self, request: Option<Arc<nsh_core::picker::FilePickRequest>>) {
        let mut current = self.ivars().drop_contents.borrow_mut();
        if matches!((&*current, &request), (Some(d), Some(r)) if Arc::ptr_eq(&d.request, r)) {
            return;
        }
        if current.is_some() || request.is_some() {
            self.ivars().file_drag.borrow_mut().take();
        }
        *current = request.map(|request| {
            Box::new(crate::file_drop::Destination {
                request,
                pending: None,
            })
        });
    }

    pub(crate) fn drop_offer(
        &self,
        session: &objc2::runtime::AnyObject,
    ) -> Option<crate::file_drop::Offer> {
        let limit = self
            .ivars()
            .drop_contents
            .borrow()
            .as_ref()
            .map(|drop| drop.request.limit as usize);
        crate::file_drop::offer(session, self.events(), limit)
    }

    pub(crate) fn file_drag_entered(&self, session: &AnyObject, count: usize) -> bool {
        let mut state = self.ivars().file_drag.borrow_mut();
        let drag = state.get_or_insert_default();
        if drag.over(session) {
            if drag.count == count {
                return false;
            }
            drag.count = count;
            return true;
        }
        drag.current.drag += 1;
        drag.count = count;
        drag.session = Some(Weak::from(session));
        true
    }

    pub(crate) fn take_file_drag(&self, session: &AnyObject) -> Option<FileDrop> {
        let mut state = self.ivars().file_drag.borrow_mut();
        let drag = state.as_mut().filter(|d| d.over(session))?;
        drag.session = None;
        Some(drag.current.clone())
    }

    pub(crate) fn commit_file_drop(&self, session: &AnyObject) -> FileDrop {
        let mut state = self.ivars().file_drag.borrow_mut();
        let drag = state.get_or_insert_default();
        if drag.over(session) {
            drag.session = None;
        } else {
            drag.current.drag += 1;
        }
        drag.current.clone()
    }

    pub(crate) fn current_file_drop(&self) -> Option<FileDrop> {
        self.ivars()
            .file_drag
            .borrow()
            .as_ref()
            .map(|d| d.current.clone())
    }

    pub(crate) fn begin_drop(
        &self,
        count: usize,
    ) -> (
        Arc<nsh_core::picker::FilePickRequest>,
        SyncWeak<crate::file_drop::Pending>,
    ) {
        let mut current = self.ivars().drop_contents.borrow_mut();
        let drop = current.as_mut().expect("registered contents destination");
        let batch = std::sync::Mutex::new(crate::file_drop::Reading::new(count));
        let token = Arc::downgrade(drop.pending.insert(Arc::new(batch)));
        (drop.request.clone(), token)
    }

    pub(crate) fn finish_drop(&self, token: &SyncWeak<crate::file_drop::Pending>) -> bool {
        let mut current = self.ivars().drop_contents.borrow_mut();
        let Some(drop) = current.as_mut() else {
            return false;
        };
        drop.pending
            .take_if(|t| token.ptr_eq(&Arc::downgrade(t)))
            .is_some()
    }

    /// A `focusable` view that takes no presses (one that takes keys) gets
    /// the keyboard focus from a tap recognizer that neither claims nor
    /// cancels touches. It is removed once the view stops being such a stop
    /// or starts taking presses: a tap gives a control no focus.
    pub(crate) fn update_focus_tap(&self, target: &EventTarget) {
        let wants = self.is_focus_stop() && !self.takes_presses();
        let mut kept = self.ivars().focus_tap.borrow_mut();
        match (&*kept, wants) {
            (Some(_), true) | (None, false) => {}
            (None, true) => {
                let tap = FocusTap::new(self.mtm(), target);
                self.addGestureRecognizer(&tap);
                *kept = Some(tap);
            }
            (Some(tap), false) => {
                self.removeGestureRecognizer(tap);
                *kept = None;
            }
        }
    }

    /// The events the app listens to.
    pub(crate) fn events(&self) -> EventMask {
        self.ivars().events.get()
    }

    /// The view handles presses (`onPress`), so Return and Space press it
    /// and, unless `focusable` says otherwise, Tab stops at it.
    pub(crate) fn takes_presses(&self) -> bool {
        self.ivars().pressable.get()
    }

    /// Whether the view is a stop of the keyboard focus
    /// ([`ViewProps::focus_stop`]): it shows, is not disabled and is
    /// `focusable` or takes presses.
    pub(crate) fn is_focus_stop(&self) -> bool {
        let props = self.ivars().props.borrow();
        props.focus_stop(self.ivars().pressable.get())
    }

    /// Whether this view's ancestry needs raw key notifications: a
    /// `on_key_down` / `on_key_up` listener or a capture rule.
    pub(crate) fn listens_key(&self) -> bool {
        let events = self.ivars().events.get();
        events.contains(EventKind::KeyDown)
            || events.contains(EventKind::KeyUp)
            || !self.ivars().props.borrow().key_capture.is_none()
    }

    /// Whether this view's mounted capture rule captures `stroke` (`None`
    /// for a key no keystroke names: only `KeyCapture::All` captures it).
    pub(crate) fn captures_key(&self, stroke: Option<&Keystroke>) -> bool {
        let props = self.ivars().props.borrow();
        !props.accessibility.state.disabled && props.key_capture.captures_key(stroke)
    }

    /// The spoken value: an explicit `accessibilityValue`, plus checked,
    /// mixed pressed, expanded, current and invalid states (UIKit has no
    /// traits for those), in the language of the app's text.
    fn a11y_value(&self, props: &ViewProps) -> Option<String> {
        let words = self
            .keyboard_target()
            .map_or(crate::state_words::DEFAULT, |target| target.state_words());
        state_value(props, words)
    }

    /// The surface's target, once the view is mounted.
    pub(crate) fn keyboard_target(&self) -> Option<Retained<EventTarget>> {
        self.ivars().target.borrow().as_ref().and_then(Weak::load)
    }

    /// The node id the view stands for.
    pub(crate) fn id(&self) -> NodeId {
        self.tag() as NodeId
    }

    /// The keyboard focus entered or left the view: its `focus:` styles and
    /// `onFocus` / `onBlur` follow, and a loss clears the keys held (no
    /// release is invented).
    fn focus_changed(&self, focused: bool) {
        let Some(target) = self.keyboard_target() else {
            return;
        };
        target.view_focused(self.id(), focused, self.events());
    }

    pub(crate) fn focus_changed_from_ime(&self, focused: bool) {
        self.focus_changed(focused);
        if !focused && let Some(target) = self.keyboard_target() {
            target.restore_root_focus_for(self);
        }
    }

    fn activate_ime_field(&self) {
        if self.window().is_none() {
            return;
        }
        let field = {
            let mut slot = self.ivars().ime_field.borrow_mut();
            let field = slot
                .get_or_insert_with(|| crate::input::CustomImeField::new(self.mtm()))
                .clone();
            if field.superview().is_none() {
                self.addSubview(&field);
            }
            field
        };
        if field.isFirstResponder() {
            return;
        }
        self.ivars().ime_redirect.set(true);
        let _ = field.becomeFirstResponder();
        self.ivars().ime_redirect.set(false);
    }

    /// `ime_field` took first responder: reported unless this view handed
    /// it over, having reported the focus itself. UIKit also gives it back
    /// to the field directly, as after a back swipe that is cancelled.
    pub(crate) fn ime_field_focused(&self) {
        if !self.ivars().ime_redirect.get() {
            self.focus_changed(true);
        }
    }

    pub(crate) fn set_ime_leaving(&self, leaving: bool) {
        self.ivars().ime_leaving.set(leaving);
    }

    /// Whether the view has the focus through its `ime_field`.
    fn holds_ime_focus(&self) -> bool {
        self.ivars()
            .ime_field
            .borrow()
            .as_ref()
            .is_some_and(|field| field.isFirstResponder())
    }

    /// Detaches `ime_field` as the view loses the focus or goes away: its
    /// composition is cancelled, and a focus it held is reported lost.
    fn drop_ime_field(&self) {
        let field = self.ivars().ime_field.borrow_mut().take();
        if let Some(field) = field {
            let had_focus = field.isFirstResponder();
            field.detach();
            if had_focus {
                self.focus_changed_from_ime(false);
            }
        }
    }

    /// Synchronizes the hidden IME proxy after `onTextInput` is added or
    /// removed while this view is mounted.
    pub(crate) fn sync_ime(&self) {
        let listens = self.events().contains(EventKind::TextInput);
        if listens {
            if self.isFirstResponder() {
                self.activate_ime_field();
            }
            return;
        }
        let field = self.ivars().ime_field.borrow_mut().take();
        if let Some(field) = field {
            let had_focus = field.isFirstResponder();
            field.detach();
            if had_focus {
                self.ivars().ime_restoring.set(true);
                let kept =
                    self.is_focus_stop() && self.window().is_some() && self.becomeFirstResponder();
                self.ivars().ime_restoring.set(false);
                if !kept {
                    self.focus_changed_from_ime(false);
                }
            }
        }
    }

    /// Resigns keyboard focus whether held directly by this view or by its
    /// hidden [`crate::input::CustomImeField`] proxy.
    pub(crate) fn resign_focus(&self) -> bool {
        let field = self.ivars().ime_field.borrow().clone();
        if let Some(field) = field
            && field.isFirstResponder()
        {
            return field.resignFirstResponder();
        }
        self.resignFirstResponder()
    }
}

/// Whether `root` or any descendant `NshView` (even across intermediate
/// `UIView` containers such as `UIScrollView`) has a focused `CustomImeField`.
pub(crate) fn has_focused_ime_in(root: &UIView) -> bool {
    if let Some(view) = root.downcast_ref::<NshView>()
        && view.holds_ime_focus()
    {
        return true;
    }
    for subview in root.subviews().iter() {
        if has_focused_ime_in(&subview) {
            return true;
        }
    }
    false
}

/// Cancels and detaches any active `CustomImeField` in `root`'s UIView subtree.
pub(crate) fn cancel_ime_in(root: &UIView) {
    if let Some(view) = root.downcast_ref::<NshView>() {
        view.drop_ime_field();
    }
    for subview in root.subviews().iter() {
        cancel_ime_in(&subview);
    }
}

/// Cancels active custom IME compositions in `root`'s UIView subtree without
/// detaching proxies (used on app/scene deactivation).
pub(crate) fn cancel_ime_composition_in(root: &UIView) {
    if let Some(view) = root.downcast_ref::<NshView>()
        && let Some(field) = view.ivars().ime_field.borrow().clone()
    {
        field.cancel_composition();
    }
    for subview in root.subviews().iter() {
        cancel_ime_composition_in(&subview);
    }
}

impl NshView {
    /// The value an `increment` / `decrement` led to, when it arrives after
    /// VoiceOver read the element's value (the action is answered on the
    /// engine thread, so it usually does): VoiceOver reads the value right
    /// after `accessibilityIncrement` returns and never again, so the new
    /// one is announced. A value that arrives before VoiceOver asks is the
    /// one it reads, and is not announced twice.
    fn late_step_value(&self, props: &ViewProps) -> Option<String> {
        if self.ivars().step.borrow().is_none() {
            return None;
        }
        let value = self.a11y_value(props).unwrap_or_default();
        if self
            .a11y_value(&self.ivars().props.borrow())
            .unwrap_or_default()
            == value
        {
            return None;
        }
        let read = self.ivars().step.take().flatten()?;
        // SAFETY: `UIAccessibilityFocus`'s informal protocol on NSObject.
        let focused: bool = unsafe { msg_send![self, accessibilityElementIsFocused] };
        (focused && !value.is_empty() && read != value).then_some(value)
    }

    /// The view is a selectable view (`ViewProps::selectable_view`).
    pub(crate) fn is_selectable_view(&self) -> bool {
        self.ivars().props.borrow().selectable_view
    }

    pub(crate) fn detect_selection_data(&self) -> bool {
        self.ivars().props.borrow().detect_selection_data
    }

    /// The app's menu replacing the view's selection menu (`contextMenu`):
    /// `None` keeps the system's own.
    pub(crate) fn context_menu(&self) -> Option<std::sync::Arc<[nsh_core::desktop::MenuItem]>> {
        self.ivars().props.borrow().context_menu.clone()
    }

    /// The view is a text that continues the one before it
    /// (`ViewProps::continues_text`: a wrapped line's later part).
    pub(crate) fn continues_text(&self) -> bool {
        self.ivars().props.borrow().continues_text
    }

    /// Horizontal auto margins `(left, right)` expanding a text's selection
    /// hit box (`ViewProps::selection_margins`).
    pub(crate) fn selection_margins(&self) -> (Points, Points) {
        self.ivars().props.borrow().selection_margins
    }

    /// The line of its area's document the text shows
    /// (`ViewProps::document_line`).
    pub(crate) fn document_line(&self) -> Option<u32> {
        self.ivars().props.borrow().document_line
    }

    /// Every line the selectable view shows, when it mounts only those in
    /// view (`ViewProps::selection_document`).
    pub(crate) fn selection_document(&self) -> Option<nsh_core::selection::SelectionDocument> {
        self.ivars().props.borrow().selection_document.clone()
    }

    /// The area descendants cover outside the bounds, in the view's
    /// coordinates (`MountItem::Overflow`).
    pub(crate) fn set_overflow(&self, extent: Option<CGRect>) {
        self.ivars().overflow.set(extent);
    }

    /// `clipPath`: where touches reach the view and its subviews.
    pub(crate) fn set_clip_path(&self, clip: Option<ClipPath>) {
        *self.ivars().clip.borrow_mut() = clip;
    }

    /// The view that holds the children inside interactive glass, while
    /// there is one.
    pub(crate) fn set_glass(&self, glass: Option<Retained<UIView>>) {
        self.ivars().glass.replace(glass);
    }

    pub(crate) fn set_glass_overflow(&self, visible: bool) {
        self.ivars().glass_overflow.set(visible);
    }

    fn set_large_content_symbol(&self, symbol: Option<&str>) {
        let mut viewer = self.ivars().viewer.borrow_mut();
        self.setShowsLargeContentViewer(symbol.is_some());
        if let Some(symbol) = symbol {
            let image = UIImage::systemImageNamed(&NSString::from_str(symbol));
            self.setLargeContentImage(image.as_deref());
            self.setScalesLargeContentImage(true);
            if viewer.is_none() {
                let interaction = UILargeContentViewerInteraction::new(self.mtm());
                self.addInteraction(ProtocolObject::from_ref(&*interaction));
                *viewer = Some(interaction);
            }
        } else if let Some(interaction) = viewer.take() {
            self.removeInteraction(ProtocolObject::from_ref(&*interaction));
            self.setLargeContentImage(None);
            self.setLargeContentTitle(None);
        }
    }

    /// Replaces the label of the props set last (`MountItem::AccessibilityLabel`).
    pub(crate) fn set_accessibility_label(&self, label: Option<std::sync::Arc<str>>) {
        if self.ivars().viewer.borrow().is_some() {
            self.setLargeContentTitle(label.as_deref().map(NSString::from_str).as_deref());
        }
        self.ivars().props.borrow_mut().accessibility.label = label;
    }

    /// Whether the view says nothing of its own to a screen reader (no
    /// role, name, value, help, actions or press, and not made one
    /// element): a text view's inline links and views can then be elements
    /// of their own ([`crate::text_access`]).
    pub(crate) fn reads_only_content(&self) -> bool {
        let a = &self.ivars().props.borrow().accessibility;
        a.role == AccessibilityRole::None
            && a.accessible != Some(true)
            && a.label.is_none()
            && a.value.is_none()
            && a.hint.is_none()
            && a.description.is_none()
            && a.actions.is_empty()
            && !self.ivars().pressable.get()
    }

    /// `accessibilityState={{ disabled: true }}`.
    pub(crate) fn accessibility_disabled(&self) -> bool {
        self.ivars().props.borrow().accessibility.state.disabled
    }

    /// The view is `disabled`, not only said to be so to assistive
    /// technologies ([`Self::accessibility_disabled`]).
    pub(crate) fn disabled(&self) -> bool {
        self.ivars().props.borrow().disabled
    }

    /// The view has press handlers.
    pub(crate) fn set_pressable(&self, pressable: bool, control: &EngineControl) {
        self.ivars().pressable.set(pressable);
        if pressable && self.ivars().control.borrow().is_none() {
            *self.ivars().control.borrow_mut() = Some(control.clone());
        }
    }

    fn has_action(&self, name: &str) -> bool {
        self.ivars()
            .props
            .borrow()
            .accessibility
            .actions
            .iter()
            .any(|a| &*a.name == name)
    }

    fn standard_action(&self, name: &str) {
        if self.has_action(name)
            && let Some(control) = self.ivars().control.borrow().as_ref()
        {
            if matches!(name, "increment" | "decrement") {
                *self.ivars().step.borrow_mut() = Some(None);
            }
            action(control, self.tag() as NodeId, name);
        }
    }
}

fn action(control: &EngineControl, id: NodeId, name: &str) {
    control.dispatch_event(
        id,
        EventKind::AccessibilityAction,
        EventPayload::Map(vec![("actionName", PayloadValue::Str(name.to_owned()))]),
    );
}

/// Actions VoiceOver performs with gestures rather than from the actions
/// menu.
fn is_standard_action(name: &str) -> bool {
    matches!(
        name,
        "activate" | "increment" | "decrement" | "magicTap" | "escape"
    )
}

/// The element steps its value (`increment` / `decrement` among its
/// actions): VoiceOver performs those (swipe up / down) only on adjustable
/// elements, whatever their role.
fn steps(a: &Accessibility) -> bool {
    a.actions
        .iter()
        .any(|x| matches!(&*x.name, "increment" | "decrement"))
}

/// Whether a view is one element for VoiceOver, which then does not move
/// into it. A container's label names the group VoiceOver enters, not one
/// element that would hide what is inside it. An alert, a status, a table
/// or a grid that `holds` no element is one itself: there is nothing to
/// enter, and its label would not be read.
fn is_element(a: &Accessibility, pressable: bool, holds: impl FnOnce() -> bool) -> bool {
    !a.hidden
        && a.accessible.unwrap_or_else(|| {
            pressable
                || (a.label.is_some() && !(is_container(a) && (!may_be_leaf(a.role) || holds())))
        })
}

/// Container roles whose view may hold nothing VoiceOver stops at: a
/// status drawn as an icon, a table without rows.
fn may_be_leaf(role: AccessibilityRole) -> bool {
    matches!(
        role,
        AccessibilityRole::Alert
            | AccessibilityRole::Status
            | AccessibilityRole::Table
            | AccessibilityRole::Grid
    )
}

/// Whether VoiceOver has an element to stop at inside `view`.
fn holds_elements(view: &UIView) -> bool {
    view.subviews().iter().any(|v| {
        // SAFETY: UIAccessibility's getters, which every view has.
        let (element, hidden, parts): (bool, bool, Option<Retained<NSArray>>) = unsafe {
            (
                msg_send![&v, isAccessibilityElement],
                msg_send![&v, accessibilityElementsHidden],
                msg_send![&v, accessibilityElements],
            )
        };
        !hidden
            && !v.isHidden()
            && (element || parts.is_some_and(|p| p.count() > 0) || holds_elements(&v))
    })
}

/// Whether `view` is in a selected cell or row of a table. VoiceOver says a
/// state only on an element, and it stops at what a cell holds.
pub(crate) fn in_selected(view: &UIView) -> bool {
    let mut above = view.superview();
    while let Some(parent) = above {
        if let Some(part) = parent.downcast_ref::<NshView>() {
            let props = part.ivars().props.borrow();
            let a = &props.accessibility;
            match a.role {
                AccessibilityRole::Cell | AccessibilityRole::Row if a.state.selected => {
                    return true;
                }
                AccessibilityRole::Row | AccessibilityRole::Grid | AccessibilityRole::Table => {
                    return false;
                }
                _ => {}
            }
        }
        above = parent.superview();
    }
    false
}

/// Scrolls the largest scroll view in `view` that can still move in
/// `direction` by a page; whether one did. The cells of a `DataTable` are
/// beside its scroll views, not in them, so UIKit finds none from a cell.
/// What scrolls inside a row or a cell is not the table's.
fn page_inside(view: &UIView, direction: UIAccessibilityScrollDirection) -> bool {
    fn find(
        view: &UIView,
        direction: UIAccessibilityScrollDirection,
        best: &mut Option<(f64, Retained<UIScrollView>, CGPoint)>,
    ) {
        for child in view.subviews() {
            let part = child.downcast_ref::<NshView>().is_some_and(|v| {
                matches!(
                    v.ivars().props.borrow().accessibility.role,
                    AccessibilityRole::Row
                        | AccessibilityRole::Cell
                        | AccessibilityRole::ColumnHeader
                        | AccessibilityRole::Grid
                        | AccessibilityRole::Table
                )
            });
            if part || child.isHidden() {
                continue;
            }
            find(&child, direction, best);
            let Ok(scroll) = child.downcast::<UIScrollView>() else {
                continue;
            };
            let size = scroll.bounds().size;
            let area = size.width * size.height;
            if scroll.isScrollEnabled()
                && best.as_ref().is_none_or(|(a, ..)| area > *a)
                && let Some(to) = page_offset(&scroll, direction)
            {
                *best = Some((area, scroll, to));
            }
        }
    }
    let mut best = None;
    find(view, direction, &mut best);
    let Some((_, scroll, to)) = best else {
        return false;
    };
    scroll.setContentOffset_animated(to, false);
    // UIKit reports no end of a scroll without animation, which the app's
    // `onScrollEnd` and the table's own settling wait for.
    if let Some(delegate) = scroll.delegate()
        && delegate.respondsToSelector(sel!(scrollViewDidEndScrollingAnimation:))
    {
        delegate.scrollViewDidEndScrollingAnimation(&scroll);
    }
    true
}

/// Where `scroll` goes by a page in `direction`; none at its end. The
/// vertical directions are those the scroll bar moves in, the horizontal
/// ones those the fingers move in. Sideways a page is half the view: fixed
/// columns cover a part of it, and none may be skipped.
fn page_offset(
    scroll: &UIScrollView,
    direction: UIAccessibilityScrollDirection,
) -> Option<CGPoint> {
    use UIAccessibilityScrollDirection as Direction;
    let (x, y) = match direction {
        Direction::Down | Direction::Next => (0.0, 1.0),
        Direction::Up | Direction::Previous => (0.0, -1.0),
        Direction::Left => (0.5, 0.0),
        Direction::Right => (-0.5, 0.0),
        _ => return None,
    };
    let (from, size, content) = (
        scroll.contentOffset(),
        scroll.bounds().size,
        scroll.contentSize(),
    );
    let inset = scroll.adjustedContentInset();
    let page = |from: f64, by: f64, size: f64, content: f64, before: f64, after: f64| {
        let page = size - before - after;
        let last = (content + after - size).max(-before);
        (from + by * page).clamp(-before, last)
    };
    let to = CGPoint::new(
        page(
            from.x,
            x,
            size.width,
            content.width,
            inset.left,
            inset.right,
        ),
        page(
            from.y,
            y,
            size.height,
            content.height,
            inset.top,
            inset.bottom,
        ),
    );
    ((to.x - from.x) * x + (to.y - from.y) * y >= 1.0).then_some(to)
}

/// Roles of groups whose elements stay VoiceOver's own: a semantic
/// group, which VoiceOver names by its label as it moves into it. A
/// dialog is one (UIKit has no dialog trait): its title is said as the
/// focus enters it, and its controls stay reachable, and so is a tab's
/// panel (UIKit has no tab panel trait either). So is a list: a labelled
/// list names its items, which are reached one by one, and so are an
/// alert (a toast with an action), a status, a table and a grid.
fn is_container(a: &Accessibility) -> bool {
    matches!(
        a.role,
        AccessibilityRole::List
            | AccessibilityRole::Listbox
            | AccessibilityRole::Group
            | AccessibilityRole::Region
            | AccessibilityRole::Navigation
            | AccessibilityRole::Tree
            | AccessibilityRole::Toolbar
            | AccessibilityRole::Radiogroup
            | AccessibilityRole::Tablist
            | AccessibilityRole::Dialog
            | AccessibilityRole::AlertDialog
            | AccessibilityRole::TabPanel
            | AccessibilityRole::Alert
            | AccessibilityRole::Status
            | AccessibilityRole::Table
            | AccessibilityRole::Grid
    )
}

/// How VoiceOver presents a container: a list as a list (it says where
/// the list starts and ends), the other containers as semantic groups.
fn container_type(a: &Accessibility) -> UIAccessibilityContainerType {
    match a.role {
        AccessibilityRole::List | AccessibilityRole::Listbox => UIAccessibilityContainerType::List,
        _ if is_container(a) => UIAccessibilityContainerType::SemanticGroup,
        _ => UIAccessibilityContainerType::None,
    }
}

/// The traits of `props`' role, state and actions.
fn traits(props: &ViewProps) -> UIAccessibilityTraits {
    let a = &props.accessibility;
    // SAFETY: immutable UIKit constants.
    unsafe {
        let mut t = match a.role {
            AccessibilityRole::Button
            | AccessibilityRole::ImageButton
            | AccessibilityRole::Checkbox
            | AccessibilityRole::Radio
            | AccessibilityRole::Switch
            | AccessibilityRole::Tab
            | AccessibilityRole::Menuitem
            | AccessibilityRole::MenuItemCheckbox
            | AccessibilityRole::MenuItemRadio
            // UIKit has no tree item trait: an item is expanded or chosen
            // by activating it.
            | AccessibilityRole::TreeItem
            // UIKit has no option trait: an option is chosen by activating
            // it, and the selected one carries the Selected trait below.
            | AccessibilityRole::Option => UIAccessibilityTraitButton,
            AccessibilityRole::Link => UIAccessibilityTraitLink,
            AccessibilityRole::Search => UIAccessibilityTraitSearchField,
            // UIKit has no text field trait: a native text field is one by
            // its class, and a view given the role keeps no trait of its own.
            AccessibilityRole::Textbox => UIAccessibilityTraitNone,
            AccessibilityRole::Image => UIAccessibilityTraitImage,
            AccessibilityRole::KeyboardKey => UIAccessibilityTraitKeyboardKey,
            AccessibilityRole::Text => UIAccessibilityTraitStaticText,
            AccessibilityRole::Adjustable | AccessibilityRole::Spinbutton => {
                UIAccessibilityTraitAdjustable
            }
            AccessibilityRole::Header | AccessibilityRole::ColumnHeader => {
                UIAccessibilityTraitHeader
            }
            AccessibilityRole::Summary => UIAccessibilityTraitSummaryElement,
            // UIKit has no status trait; a view given the role keeps no trait of
            // its own (unlike `Summary`, which marks an app-launch summary).
            AccessibilityRole::Status => UIAccessibilityTraitNone,
            AccessibilityRole::Progressbar | AccessibilityRole::Timer => {
                UIAccessibilityTraitUpdatesFrequently
            }
            _ => UIAccessibilityTraitNone,
        };
        if a.role == AccessibilityRole::ImageButton {
            t |= UIAccessibilityTraitImage;
        }
        if steps(a) {
            t |= UIAccessibilityTraitAdjustable;
        }
        if a.state.disabled {
            t |= UIAccessibilityTraitNotEnabled;
        }
        // A toggle button that is on reads as selected, as WebKit reads
        // ARIA's `aria-pressed` (UIKit's toggle trait is iOS 17's).
        if a.state.selected || a.state.pressed == Some(Checked::True) {
            t |= UIAccessibilityTraitSelected;
        }
        if a.state.busy {
            t |= UIAccessibilityTraitUpdatesFrequently;
        }
        t
    }
}

/// The spoken value with the state spoken in `words`
/// (`NshView::a11y_value`).
fn state_value(props: &ViewProps, words: &crate::state_words::StateWords) -> Option<String> {
    let a = &props.accessibility;
    let mut parts: Vec<String> = Vec::new();
    if let Some(v) = &a.value {
        if let Some(text) = &v.text {
            parts.push(text.to_string());
        } else if let Some(now) = v.now {
            match (v.min, v.max) {
                (Some(min), Some(max)) if max > min => {
                    parts.push(format!(
                        "{}%",
                        (((now - min) / (max - min)) * 100.0).round()
                    ));
                }
                _ => parts.push(format!("{now}")),
            }
        }
    }
    match a.state.checked {
        Some(Checked::True) => parts.push(words.checked.into()),
        Some(Checked::False) => parts.push(words.not_checked.into()),
        Some(Checked::Mixed) => parts.push(words.mixed.into()),
        None => {}
    }
    if a.state.pressed == Some(Checked::Mixed) {
        parts.push(words.mixed.into());
    }
    match a.state.expanded {
        Some(true) => parts.push(words.expanded.into()),
        Some(false) => parts.push(words.collapsed.into()),
        None => {}
    }
    if let Some(current) = a.state.current {
        let kind = match current {
            AccessibilityCurrent::True => 0,
            AccessibilityCurrent::Page => 1,
            AccessibilityCurrent::Step => 2,
            AccessibilityCurrent::Location => 3,
            AccessibilityCurrent::Date => 4,
            AccessibilityCurrent::Time => 5,
        };
        parts.push(words.current[kind].into());
    }
    // ARIA's `aria-invalid`, read after the value as WebKit reads it.
    if a.state.invalid {
        parts.push(words.invalid.into());
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// Appends the accessibility labels of the text inside `view`.
fn collect_text(view: &UIView, out: &mut String) {
    for child in view.subviews().iter() {
        if child.isHidden() {
            continue;
        }
        // SAFETY: an NSObject; asking whether it is a text view.
        let is_text: bool =
            unsafe { msg_send![&*child, isKindOfClass: crate::text_view::TextView::class()] };
        if is_text {
            let label: Option<Retained<NSString>> =
                unsafe { msg_send![&*child, accessibilityLabel] };
            if let Some(label) = label {
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(&label.to_string());
            }
        } else {
            collect_text(&child, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nsh_core::AccessibilityActionDef;

    use super::*;

    #[test]
    #[ignore = "requires a UIKit main-thread harness"]
    fn committed_url_drops_survive_each_other_but_not_rebinding() {
        let mtm = MainThreadMarker::new().expect("UIKit needs the main thread");
        let view = NshView::new(mtm);
        let s1 = NSObject::new();
        let s2 = NSObject::new();
        let first = view.commit_file_drop(&s1);
        let second = view.commit_file_drop(&s2);
        let current = view.current_file_drop().expect("active listener");
        assert!(second.same_listener(&current));
        assert!(first.same_listener(&current));
        let before_rebind = view.commit_file_drop(&s1);
        view.set_drop_request(Some(Arc::new(nsh_core::picker::FilePickRequest::default())));
        view.set_drop_request(None);
        assert!(
            view.current_file_drop()
                .is_none_or(|c| !before_rebind.same_listener(&c))
        );
        let before_listener_removed = view.commit_file_drop(&s1);
        view.set_events(EventMask::default());
        assert!(
            view.current_file_drop()
                .is_none_or(|c| !before_listener_removed.same_listener(&c))
        );
    }

    #[test]
    #[ignore = "requires an iOS 26 UIKit main-thread harness"]
    fn glass_overflow_hits_frontmost_child_only_when_visible() {
        use crate::decor::{Decor, Kind};
        use nsh_core::ViewStyle;

        let mtm = MainThreadMarker::new().expect("UIKit needs the main thread");
        let view = NshView::new(mtm);
        view.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(40.0, 40.0)));
        view.set_overflow(Some(CGRect::new(CGPoint::ZERO, CGSize::new(80.0, 40.0))));
        let back = UIView::new(mtm);
        let front = UIView::new(mtm);
        for child in [&back, &front] {
            child.setFrame(CGRect::new(
                CGPoint::new(50.0, 0.0),
                CGSize::new(20.0, 20.0),
            ));
            view.addSubview(child);
        }
        let mut decor = Decor::default();
        let mut style = ViewStyle {
            glass_container_spacing: Points(16.0),
            ..ViewStyle::default()
        };
        let mut apply = |s: &ViewStyle| decor.apply(&view, Kind::View, s, s.background_color, mtm);
        let hit = || view.hitTest_withEvent(CGPoint::new(60.0, 10.0), None);
        apply(&style);
        assert_eq!(hit().as_deref(), Some(&*front));
        front.setHidden(true);
        view.ivars().props.borrow_mut().pointer_events = PointerEvents::BoxNone;
        assert_eq!(hit().as_deref(), Some(&*back));
        for mode in [PointerEvents::BoxOnly, PointerEvents::None] {
            view.ivars().props.borrow_mut().pointer_events = mode;
            assert!(hit().is_none());
        }
        view.ivars().props.borrow_mut().pointer_events = PointerEvents::Auto;
        style.overflow_hidden = true;
        apply(&style);
        assert!(hit().is_none());
        style.overflow_hidden = false;
        style.border_radius = Points(8.0);
        apply(&style);
        assert!(hit().is_none());
        style.border_radius = Points::ZERO;
        apply(&style);
        assert_eq!(hit().as_deref(), Some(&*back));
    }

    fn props(role: AccessibilityRole, actions: &[&str]) -> ViewProps {
        let mut props = ViewProps::default();
        props.accessibility.role = role;
        props.accessibility.actions = actions
            .iter()
            .map(|name| AccessibilityActionDef {
                name: Arc::from(*name),
                label: None,
            })
            .collect();
        props
    }

    /// `increment` / `decrement` add the adjustable trait to the role's.
    #[test]
    fn stepping_actions_make_the_element_adjustable() {
        // SAFETY: immutable UIKit constants.
        let (image, adjustable, button) = unsafe {
            (
                UIAccessibilityTraitImage,
                UIAccessibilityTraitAdjustable,
                UIAccessibilityTraitButton,
            )
        };
        let traits_of = |role, actions: &[&str]| traits(&props(role, actions));
        assert_eq!(
            traits_of(AccessibilityRole::Image, &["increment", "decrement"]),
            image | adjustable
        );
        assert_eq!(
            traits_of(AccessibilityRole::Image, &["decrement"]),
            image | adjustable
        );
        assert_eq!(
            traits_of(AccessibilityRole::None, &["increment"]),
            adjustable
        );
        assert_eq!(traits_of(AccessibilityRole::Adjustable, &[]), adjustable);
        // UIKit has no text field trait to give a text box.
        assert_eq!(traits_of(AccessibilityRole::Textbox, &[]), 0);
        // UIKit has no status trait to give a status element.
        assert_eq!(traits_of(AccessibilityRole::Status, &[]), 0);
        // Without them every role keeps its traits.
        assert_eq!(traits_of(AccessibilityRole::Image, &[]), image);
        assert_eq!(
            traits_of(AccessibilityRole::Button, &["activate", "archive"]),
            button
        );
        assert_eq!(traits_of(AccessibilityRole::None, &["magicTap"]), 0);
    }

    /// A toggle button that is on is selected; its mixed state and a
    /// current item are spoken in the value.
    #[test]
    fn pressed_and_current_states() {
        let en = crate::state_words::for_language("en");
        // SAFETY: immutable UIKit constants.
        let (button, selected) =
            unsafe { (UIAccessibilityTraitButton, UIAccessibilityTraitSelected) };
        let mut on = props(AccessibilityRole::Button, &[]);
        on.accessibility.state.pressed = Some(Checked::True);
        assert_eq!(traits(&on), button | selected);
        assert_eq!(state_value(&on, en), None);
        let mut mixed = props(AccessibilityRole::Button, &[]);
        mixed.accessibility.state.pressed = Some(Checked::Mixed);
        assert_eq!(traits(&mixed), button);
        assert_eq!(state_value(&mixed, en).as_deref(), Some("mixed"));
        let mut page = props(AccessibilityRole::Link, &[]);
        page.accessibility.state.current = Some(AccessibilityCurrent::Page);
        assert_eq!(state_value(&page, en).as_deref(), Some("current page"));
        let zh = crate::state_words::for_language("zh-Hans");
        assert_eq!(state_value(&page, zh).as_deref(), Some("当前页面"));
        page.accessibility.state.invalid = true;
        page.accessibility.state.expanded = Some(false);
        assert_eq!(
            state_value(&page, zh).as_deref(),
            Some("已收起, 当前页面, 数据无效")
        );
        // Groups and toolbars are containers (a labelled toolbar names the
        // controls VoiceOver enters), others are not.
        assert!(is_container(
            &props(AccessibilityRole::Navigation, &[]).accessibility
        ));
        assert!(is_container(
            &props(AccessibilityRole::Toolbar, &[]).accessibility
        ));
        // A labelled radio group names the set, its radios still reached.
        assert!(is_container(
            &props(AccessibilityRole::Radiogroup, &[]).accessibility
        ));
        // A labelled tab list names the list, its tabs still reached.
        assert!(is_container(
            &props(AccessibilityRole::Tablist, &[]).accessibility
        ));
        // A labelled dialog names what VoiceOver enters, never hiding it.
        assert!(is_container(
            &props(AccessibilityRole::Dialog, &[]).accessibility
        ));
        assert!(is_container(
            &props(AccessibilityRole::AlertDialog, &[]).accessibility
        ));
        // A tab's panel keeps its content reachable.
        assert!(is_container(
            &props(AccessibilityRole::TabPanel, &[]).accessibility
        ));
        assert!(!is_container(
            &props(AccessibilityRole::Button, &[]).accessibility
        ));
    }

    /// A labelled list is a list VoiceOver moves into, not one element
    /// that hides its items; other containers stay semantic groups.
    #[test]
    fn labelled_lists_are_list_containers() {
        let labelled = |role| {
            let mut props = props(role, &[]);
            props.accessibility.label = Some(Arc::from("Ideas"));
            props.accessibility
        };
        for role in [AccessibilityRole::List, AccessibilityRole::Listbox] {
            assert!(!is_element(&labelled(role), false, || true), "{role:?}");
            // Made one element, or pressed as a whole, it stays one.
            let mut one = labelled(role);
            one.accessible = Some(true);
            assert!(is_element(&one, false, || true), "{role:?}");
            assert!(is_element(&labelled(role), true, || true), "{role:?}");
            assert_eq!(
                container_type(&labelled(role)),
                UIAccessibilityContainerType::List,
                "{role:?}"
            );
        }
        // A labelled view that is not a container is still one element.
        assert!(is_element(
            &labelled(AccessibilityRole::Image),
            false,
            || true
        ));
        assert_eq!(
            container_type(&labelled(AccessibilityRole::Group)),
            UIAccessibilityContainerType::SemanticGroup
        );
        assert_eq!(
            container_type(&labelled(AccessibilityRole::Button)),
            UIAccessibilityContainerType::None
        );
    }

    /// A labelled alert, status, table or grid names what is in it; one
    /// that holds no element is read itself.
    #[test]
    fn a_labelled_alert_or_grid_keeps_its_content_reachable() {
        // SAFETY: the views live on this test thread alone, in no window.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        for role in [
            AccessibilityRole::Alert,
            AccessibilityRole::Status,
            AccessibilityRole::Table,
            AccessibilityRole::Grid,
        ] {
            let view = NshView::new(mtm);
            {
                let mut props = view.ivars().props.borrow_mut();
                props.accessibility.role = role;
                props.accessibility.label = Some(Arc::from("Bed saved"));
            }
            assert!(view.a11y_element(), "{role:?}: nothing in it");
            let (holder, action) = (UIView::new(mtm), NshView::new(mtm));
            holder.addSubview(&action);
            view.addSubview(&holder);
            assert!(view.a11y_element(), "{role:?}: no element in it");
            action.ivars().pressable.set(true);
            assert!(!view.a11y_element(), "{role:?}: its action is reached");
            holder.setHidden(true);
            assert!(view.a11y_element(), "{role:?}: its action is hidden");
            holder.setHidden(false);
            // Made one element, or pressed as a whole, it stays one.
            view.ivars().pressable.set(true);
            assert!(view.a11y_element(), "{role:?}: pressed");
            view.ivars().pressable.set(false);
            view.ivars().props.borrow_mut().accessibility.accessible = Some(true);
            assert!(view.a11y_element(), "{role:?}: one element");
        }
    }

    /// The rows a table keeps beyond its clipped edges are none of
    /// VoiceOver's stops; those a scroll view was scrolled past are.
    #[test]
    fn a_row_clipped_away_is_hidden_unless_it_scrolls() {
        // SAFETY: the views live on this test thread alone, in no window.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let at = |y, h| CGRect::new(CGPoint::new(0.0, y), CGSize::new(100.0, h));
        let row = NshView::new(mtm);
        row.ivars().props.borrow_mut().accessibility.role = AccessibilityRole::Row;
        let hidden = || -> bool {
            // SAFETY: UIAccessibility's getter, which every view has.
            unsafe { msg_send![&row, accessibilityElementsHidden] }
        };
        let (table, rows) = (UIView::new(mtm), UIView::new(mtm));
        table.setFrame(at(0.0, 64.0));
        table.addSubview(&rows);
        rows.addSubview(&row);
        row.setFrame(at(80.0, 32.0));
        assert!(!hidden(), "what overflows shows");
        table.setClipsToBounds(true);
        assert!(hidden(), "below the table's edge");
        row.setFrame(at(48.0, 32.0));
        assert!(!hidden(), "half of it shows");
        let list = objc2_ui_kit::UIScrollView::new(mtm);
        list.setFrame(at(0.0, 64.0));
        list.setClipsToBounds(true);
        list.addSubview(&row);
        row.setFrame(at(80.0, 32.0));
        assert!(!hidden(), "a list scrolls to it");
    }

    /// What a selected row or cell holds says so; a control in it does not.
    #[test]
    fn what_a_selected_row_holds_is_selected() {
        // SAFETY: these views live on this test thread alone, in no window.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let of = |role| {
            let view = NshView::new(mtm);
            view.ivars().props.borrow_mut().accessibility.role = role;
            view
        };
        let select = |view: &NshView, on| {
            view.ivars().props.borrow_mut().accessibility.state.selected = on;
        };
        // SAFETY: an immutable UIKit constant.
        let selected = |view: &NshView| unsafe {
            view.a11y_traits() & UIAccessibilityTraitSelected == UIAccessibilityTraitSelected
        };
        let (grid, row, cell) = (
            of(AccessibilityRole::Grid),
            of(AccessibilityRole::Row),
            of(AccessibilityRole::Cell),
        );
        let (text, checkbox) = (of(AccessibilityRole::None), of(AccessibilityRole::Checkbox));
        let holder = UIView::new(mtm);
        grid.addSubview(&row);
        row.addSubview(&holder);
        holder.addSubview(&cell);
        cell.addSubview(&text);
        cell.addSubview(&checkbox);
        assert!(!selected(&text));
        select(&row, true);
        assert!(selected(&text) && selected(&cell), "a selected row");
        cell.ivars().pressable.set(true);
        assert!(selected(&cell), "a cell that takes presses is read itself");
        assert!(!selected(&checkbox), "a control says its own state");
        select(&row, false);
        select(&cell, true);
        assert!(selected(&text), "a selected cell");
        select(&cell, false);
        select(&grid, true);
        assert!(!selected(&text), "what is around the table");
    }

    /// A table pages its own scroll view from a cell beside it, and leaves
    /// the swipe to the page around it at its end.
    #[test]
    fn a_table_pages_the_scroll_view_beside_its_cells() {
        use UIAccessibilityScrollDirection as Direction;
        // SAFETY: these views live on this test thread alone, in no window.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let sized = |w, h| CGRect::new(CGPoint::ZERO, CGSize::new(w, h));
        let table = UIView::initWithFrame(UIView::alloc(mtm), sized(100.0, 100.0));
        assert!(!page_inside(&table, Direction::Down));
        let rows = UIScrollView::initWithFrame(UIScrollView::alloc(mtm), sized(100.0, 100.0));
        rows.setContentSize(CGSize::new(100.0, 250.0));
        // The columns' scroll view is as tall as the rows and inside theirs.
        let columns = UIScrollView::initWithFrame(UIScrollView::alloc(mtm), sized(100.0, 250.0));
        columns.setContentSize(CGSize::new(170.0, 250.0));
        rows.addSubview(&columns);
        table.addSubview(&rows);
        // A cell with a larger list of its own, which is never the table's.
        let cell = NshView::new(mtm);
        cell.ivars().props.borrow_mut().accessibility.role = AccessibilityRole::Cell;
        let list = UIScrollView::initWithFrame(UIScrollView::alloc(mtm), sized(300.0, 300.0));
        list.setContentSize(CGSize::new(900.0, 900.0));
        cell.addSubview(&list);
        table.addSubview(&cell);
        let mut at = Vec::new();
        for direction in [
            Direction::Up,
            Direction::Down,
            Direction::Next,
            Direction::Down,
            Direction::Left,
            Direction::Left,
            Direction::Right,
            Direction::Previous,
        ] {
            let moved = page_inside(&table, direction);
            at.push((moved, columns.contentOffset().x, rows.contentOffset().y));
        }
        assert_eq!(
            at,
            [
                (false, 0.0, 0.0),
                (true, 0.0, 100.0),
                (true, 0.0, 150.0),
                (false, 0.0, 150.0),
                (true, 50.0, 150.0),
                (true, 70.0, 150.0),
                (true, 20.0, 150.0),
                (true, 20.0, 50.0),
            ]
        );
        assert_eq!((list.contentOffset().x, list.contentOffset().y), (0.0, 0.0));
    }

    /// Fading edges fade the content alone, by the core's fades, as it
    /// scrolls: UIKit's indicators and a built-in bar stay whole, and the
    /// content goes back where it was when the fade does.
    #[test]
    fn fading_edges_fade_the_content_alone() {
        use nsh_platform_apple::canvas_image::bitmap_context;
        use objc2_core_graphics::CGBitmapContextGetData;
        use objc2_ui_kit::UIColor;

        // SAFETY: these views live on this test thread alone, in no window.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let viewport = CGRect::new(CGPoint::ZERO, CGSize::new(100.0, 100.0));
        let host = UIView::initWithFrame(UIView::alloc(mtm), viewport);
        let scroll = scroll_view(mtm);
        host.addSubview(&scroll);
        scroll.setFrame(viewport);
        scroll.setContentSize(CGSize::new(100.0, 400.0));
        let black = |frame: CGRect, tag: isize| {
            let v = UIView::initWithFrame(UIView::alloc(mtm), frame);
            v.setBackgroundColor(Some(&UIColor::blackColor()));
            v.setTag(tag);
            scroll.addSubview(&v);
            v
        };
        let content = black(CGRect::new(CGPoint::ZERO, scroll.contentSize()), 1);
        // A bar pinned to the viewport (at the offset it is shown at) and
        // a stand-in for UIKit's indicator, which is no node view.
        let bar = black(
            CGRect::new(CGPoint::new(90.0, 0.0), CGSize::new(10.0, 100.0)),
            2,
        );
        let indicator = black(
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(4.0, 100.0)),
            0,
        );
        let sample = || {
            let cx = bitmap_context(100, 100).unwrap();
            host.layer().renderInContext(&cx);
            // SAFETY: the live bitmap has 100 tightly packed rows of BGRA.
            let pixels = unsafe {
                std::slice::from_raw_parts(
                    CGBitmapContextGetData(Some(&cx)).cast::<u8>(),
                    100 * 100 * 4,
                )
            };
            let alpha = |x: usize, y: usize| pixels[4 * ((99 - y) * 100 + x) + 3];
            // Content at the top, middle and bottom; the bar and the
            // indicator at the bottom.
            [
                alpha(50, 1),
                alpha(50, 50),
                alpha(50, 98),
                alpha(95, 98),
                alpha(2, 98),
            ]
        };
        let pinned = [bar.clone()];
        set_fade(
            &scroll,
            FadingEdge::both(Points(20.0)),
            false,
            false,
            None,
            &scroll,
            &pinned,
            mtm,
        );
        let holder = fade_holder(&scroll).expect("a holder");
        assert!(content.superview().is_some_and(|s| s == holder));
        let in_scroll = |v: &UIView| {
            v.superview()
                .is_some_and(|s| std::ptr::eq::<UIView>(&*s, &**scroll))
        };
        assert!(in_scroll(&bar) && in_scroll(&indicator));
        // At the top: the bottom alone fades.
        let [top, middle, bottom, bar_alpha, indicator_alpha] = sample();
        assert_eq!(
            (top, middle, bar_alpha, indicator_alpha),
            (255, 255, 255, 255)
        );
        assert!(bottom < 64, "{bottom}");
        // Scrolled to the middle, the bar and indicator moved along: both
        // edges fade.
        scroll.setContentOffset(CGPoint::new(0.0, 150.0));
        for v in [&bar, &indicator] {
            let mut frame = v.frame();
            frame.origin.y = 150.0;
            v.setFrame(frame);
        }
        let [top, middle, bottom, bar_alpha, indicator_alpha] = sample();
        assert!(top < 64 && bottom < 64, "{top} {bottom}");
        assert_eq!((middle, bar_alpha, indicator_alpha), (255, 255, 255));
        // Gone: the content is back in the scroll view, whole.
        set_fade(
            &scroll,
            FadingEdge::default(),
            false,
            false,
            None,
            &scroll,
            &pinned,
            mtm,
        );
        assert!(fade_holder(&scroll).is_none());
        assert!(in_scroll(&content));
        assert_eq!(sample(), [255; 5]);
    }

    /// The mask's stops: from the edge's opacity to full `length` in, and
    /// none where no edge fades.
    #[test]
    fn fade_stops_run_from_each_edge() {
        let fade = FadingEdge {
            start: Points(10.0),
            end: Points(40.0),
        };
        let (start, end) = fading_edges(fade, Points(200.0), Points(400.0), Points(5.0));
        assert_eq!(
            fade_stops(start, end, 200.0),
            Some([(0.5, 0.0), (1.0, 0.05), (1.0, 0.8), (0.0, 1.0)])
        );
        let (start, end) = fading_edges(fade, Points(200.0), Points(150.0), Points(0.0));
        assert_eq!(fade_stops(start, end, 200.0), None);
    }
}
