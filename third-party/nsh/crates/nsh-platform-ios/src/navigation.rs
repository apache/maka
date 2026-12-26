//! Native navigation: stacks of screens on `UINavigationController`, and
//! modals presented as view controllers.
//!
//! The core lays screens out at their stack's size (content below the
//! header) and modals at the size reported here; this module only
//! arranges controllers and reports what the user does natively (popping
//! with the back button or a swipe, swiping a sheet down).
//!
//! UIKit asks some of this synchronously (may the swipe begin, may the back
//! button pop, may the sheet close): the answers come from props already
//! mounted (`popOnSwipe`, `popOnBack`, `closeOnSwipe`, `closeOnEscape`),
//! never from JS.

use std::{
    cell::{Cell, RefCell},
    ptr::NonNull,
    rc::Rc,
    sync::Arc,
};

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchTime, MainThreadBound};
use nsh_core::{
    Color, EdgeInsets, EventKind, EventPayload, HeaderItem, HeaderItemContent, HeaderSystemItem,
    ModalAnimation, ModalConfig, ModalPresentation, NavShader, NodeId, PayloadValue, Points,
    ScreenAnimation, ScreenConfig, SheetDetent, Size,
    desktop::{MenuAction, MenuItem},
    element::header::{KeptContent, MenuLifetime, same_buttons},
};
use nsh_engine::EngineControl;
use objc2::{
    ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
    rc::{Retained, Weak},
    runtime::{AnyClass, AnyObject, ProtocolObject},
    sel,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSObject, NSObjectProtocol, NSString};
use objc2_quartz_core::{CALayer, CAMediaTiming, CATransaction, CATransform3D, CATransition};
use objc2_ui_kit::{
    NSDirectionalRectEdge, NSForegroundColorAttributeName, NSObjectUIAccessibility, UIAction,
    UIAdaptivePresentationControllerDelegate, UIBarButtonItem, UIBarButtonItemBadge,
    UIBarButtonItemStyle, UIBarButtonSystemItem, UIBehavioralStyle, UIButton,
    UIButtonConfiguration, UIColor, UIControlEvents, UIEdgeInsets, UIFont, UIGestureRecognizer,
    UIGestureRecognizerDelegate, UIImage, UIImageRenderingMode, UIImageSymbolConfiguration,
    UIInterfaceOrientationMask, UIMenu, UIMenuElement, UIMenuElementAttributes, UIMenuElementState,
    UIMenuOptions, UIModalPresentationStyle, UIModalTransitionStyle, UINavigationBar,
    UINavigationBarAppearance, UINavigationController, UINavigationControllerDelegate,
    UINavigationItem, UINavigationItemLargeTitleDisplayMode, UIPresentationController, UIResponder,
    UIScrollView, UIScrollViewContentInsetAdjustmentBehavior, UISheetPresentationController,
    UISheetPresentationControllerDelegate, UISheetPresentationControllerDetent,
    UISheetPresentationControllerDetentIdentifierLarge,
    UISheetPresentationControllerDetentIdentifierMedium,
    UISheetPresentationControllerDetentResolutionContext, UITransitionContextFromViewControllerKey,
    UIUserInterfaceLayoutDirection, UIView, UIViewAutoresizing, UIViewController,
    UIViewControllerTransitionCoordinator, UIViewControllerTransitionCoordinatorContext,
};

use crate::{
    bottom_bar::Update as BottomBarUpdate,
    mount::SharedMounter,
    native_view::NshView,
    state_words::StateWords,
    system_menu_button::keep_item_order,
    system_tab_bar::{DOT_FONT_SIZE, DOT_GLYPH},
};

fn insets_payload(i: EdgeInsets) -> EventPayload {
    EventPayload::Map(vec![
        ("top", PayloadValue::Number(i.top.0 as f64)),
        ("right", PayloadValue::Number(i.right.0 as f64)),
        ("bottom", PayloadValue::Number(i.bottom.0 as f64)),
        ("left", PayloadValue::Number(i.left.0 as f64)),
    ])
}

/// `RequestClose`'s payload: what the user did (`"cancel"`, `"swipe"`).
fn close_reason(reason: &str) -> EventPayload {
    EventPayload::Map(vec![("reason", PayloadValue::Str(reason.to_owned()))])
}

/// A `UIKeyCommand` for Escape that calls `nshEscape:`.
fn escape_command() -> Retained<AnyObject> {
    let class = AnyClass::get(c"UIKeyCommand").expect("UIKeyCommand");
    // SAFETY: a UIKit constant, and UIKeyCommand's documented factory.
    unsafe {
        msg_send![
            class,
            keyCommandWithInput: objc2_ui_kit::UIKeyInputEscape,
            modifierFlags: 0isize,
            action: objc2::sel!(nshEscape:)
        ]
    }
}

fn ui_color(c: Color) -> Retained<UIColor> {
    let (r, g, b, a) = c.to_f64();
    UIColor::colorWithRed_green_blue_alpha(r, g, b, a)
}

pub(crate) struct ScreenIvars {
    id: NodeId,
    control: EngineControl,
    /// Height of the header area the core laid the content out below.
    padded: Cell<f32>,
    /// The core lays the content out below the header: it gets the header's
    /// real height (`set_screen_header`).
    measure: Cell<bool>,
    /// The header height last reported to the core.
    measured: Cell<Option<f32>>,
    insets: Cell<Option<EdgeInsets>>,
    /// A large title or scroll-edge background follows the content under it.
    follow_scroll: Cell<bool>,
    /// The scroll view last given to UIKit as the content scroll view.
    followed: RefCell<Option<Weak<UIScrollView>>>,
    follows_tab: Cell<bool>,
    /// `!headerVisible`: whether the bar is hidden while this screen is on
    /// top of its stack (`follow_header`).
    header_hidden: Cell<bool>,
    /// `headerLargeTitle`: the last value applied to this screen, so an
    /// in-place toggle on the top screen resizes the bar.
    large_title: Cell<Option<bool>>,
    /// `headerLargeTitle` toggled while this screen was on top; applied on
    /// `follow_large_title` (or once any running transition ends).
    resize_large_title: Cell<bool>,
    /// Suppresses intermediate `report_insets` while hiding and showing the bar
    /// to force UIKit to recompute its large-title height.
    refreshing_bar: Cell<bool>,
}

define_class!(
    /// The controller of one screen; its view hosts the screen's root view.
    #[unsafe(super(UIViewController, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ScreenIvars]
    pub(crate) struct ScreenController;

    impl ScreenController {
        #[unsafe(method(viewDidLayoutSubviews))]
        fn view_did_layout_subviews(&self) {
            // SAFETY: calling the superclass implementation.
            let _: () = unsafe { msg_send![super(self), viewDidLayoutSubviews] };
            self.report_insets();
            self.follow_content_scroll();
        }

        /// The stack correcting what UIKit granted a screen beside a side
        /// bar changes its safe area without moving anything in it: the
        /// module hears the corrected insets from here, not a layout pass.
        #[unsafe(method(viewSafeAreaInsetsDidChange))]
        fn view_safe_area_insets_did_change(&self) {
            // SAFETY: calling the superclass implementation.
            let _: () = unsafe { msg_send![super(self), viewSafeAreaInsetsDidChange] };
            self.report_insets();
        }
    }
);

impl ScreenController {
    /// Reports the top of the view's safe area (the bottom of the header UIKit
    /// shows, wherever it put it) as the header the content starts below.
    /// The core's estimate (the bar's height plus the status bar) is wrong
    /// on Mac Catalyst, where the bar can sit in the window's title bar.
    fn report_header(&self, view: &UIView, top: f32) {
        let ivars = self.ivars();
        let header = if !ivars.measure.get() {
            None
        } else if view.window().is_some()
            && let Some(nav) = self.navigationController()
            && !nav.isNavigationBarHidden()
        {
            Some(top)
        } else {
            // Off screen or between headers: keep what was measured.
            return;
        };
        if ivars.measured.replace(header) != header {
            ivars
                .control
                .set_screen_header(ivars.id, header.map(Points));
        }
    }

    fn new(mtm: MainThreadMarker, id: NodeId, control: EngineControl) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(ScreenIvars {
            id,
            control,
            padded: Cell::new(0.0),
            measure: Cell::new(false),
            measured: Cell::new(None),
            insets: Cell::new(None),
            follow_scroll: Cell::new(false),
            followed: RefCell::new(None),
            follows_tab: Cell::new(false),
            header_hidden: Cell::new(false),
            large_title: Cell::new(None),
            resize_large_title: Cell::new(false),
            refreshing_bar: Cell::new(false),
        });
        // SAFETY: UIViewController's designated initializer.
        unsafe {
            msg_send![super(this), initWithNibName: Option::<&NSString>::None, bundle: Option::<&NSObject>::None]
        }
    }

    pub(crate) fn screen_id(&self) -> NodeId {
        self.ivars().id
    }

    /// Shows or hides the bar of the stack this screen is on top of, as its
    /// `headerVisible` says. A stack shows the bar for the screen it pushes
    /// or pops to (`willShow`); a screen already on top that changes
    /// `headerVisible` brings no transition, and the core already lays its
    /// content out for the header it asked for. A transition under way
    /// (the stack's, or a modal's over it) keeps the bar it started with:
    /// the bar follows once it ends, if this screen is still on top.
    fn follow_header(&self) {
        let Some(nav) = self.navigationController() else {
            return;
        };
        let on_top = nav
            .topViewController()
            .is_some_and(|top| std::ptr::eq::<UIViewController>(&*top, &**self));
        let hidden = self.ivars().header_hidden.get();
        if !on_top || nav.isNavigationBarHidden() == hidden {
            return;
        }
        if let Some(coordinator) = nav.transitionCoordinator() {
            let pending = Cell::new(Some(self.retain()));
            let wait = RcBlock::new(
                move |_: NonNull<
                    ProtocolObject<dyn UIViewControllerTransitionCoordinatorContext>,
                >| {
                    let Some(screen) = pending.take() else {
                        return;
                    };
                    let mtm = screen.mtm();
                    let bound = MainThreadBound::new(screen, mtm);
                    // The main queue's next turn: the transition is over by
                    // then.
                    DispatchQueue::main().exec_async(move || {
                        let mtm = MainThreadMarker::new().expect("the main queue");
                        bound.into_inner(mtm).follow_header();
                    });
                },
            );
            // Refused when the transition is already ending.
            if coordinator.animateAlongsideTransition_completion(None, Some(&wait)) {
                return;
            }
        }
        let animated = self.viewIfLoaded().is_some_and(|v| v.window().is_some());
        nav.setNavigationBarHidden_animated(hidden, animated);
    }

    /// Resizes the navigation bar when `headerLargeTitle` toggles in place on
    /// the top screen. Turning large titles off shrinks an expanded bar with
    /// `sizeToFit`; turning them on toggles `setNavigationBarHidden` off/on so
    /// UIKit recomputes the large-title bar height (`sizeThatFits` still
    /// reports the inline height after an in-place switch on iOS 27).
    pub(crate) fn follow_large_title(&self) {
        let ivars = self.ivars();
        if !ivars.resize_large_title.get() {
            return;
        }
        let Some(nav) = self.navigationController() else {
            ivars.resize_large_title.set(false);
            return;
        };
        let on_top = nav
            .topViewController()
            .is_some_and(|top| std::ptr::eq::<UIViewController>(&*top, &**self));
        if !on_top
            || nav.isNavigationBarHidden()
            || self.viewIfLoaded().is_none_or(|v| v.window().is_none())
        {
            ivars.resize_large_title.set(false);
            return;
        }
        if let Some(coordinator) = nav.transitionCoordinator() {
            let pending = Cell::new(Some(Weak::from_retained(&self.retain())));
            let mtm = self.mtm();
            let wait = RcBlock::new(
                move |_: NonNull<
                    ProtocolObject<dyn UIViewControllerTransitionCoordinatorContext>,
                >| {
                    let Some(screen) = pending.take() else {
                        return;
                    };
                    let bound = MainThreadBound::new(screen, mtm);
                    DispatchQueue::main().exec_async(move || {
                        let mtm = MainThreadMarker::new().expect("the main queue");
                        if let Some(screen) = bound.into_inner(mtm).load() {
                            screen.follow_large_title();
                        }
                    });
                },
            );
            if coordinator.animateAlongsideTransition_completion(None, Some(&wait)) {
                return;
            }
        }
        ivars.resize_large_title.set(false);
        match ivars.large_title.get() {
            Some(true) => {
                ivars.refreshing_bar.set(true);
                nav.setNavigationBarHidden_animated(true, false);
                nav.setNavigationBarHidden_animated(false, false);
                ivars.refreshing_bar.set(false);
                fit_large_title(&nav);
                if let Some(view) = self.viewIfLoaded() {
                    view.setNeedsLayout();
                }
                self.report_insets();
            }
            Some(false) => {
                let bar = nav.navigationBar();
                let size = bar.frame().size;
                if bar.sizeThatFits(size).height < size.height {
                    bar.sizeToFit();
                    if let Some(view) = self.viewIfLoaded() {
                        view.setNeedsLayout();
                    }
                }
            }
            None => {}
        }
    }

    fn follows_tab(&self) -> bool {
        !self.hidesBottomBarWhenPushed() && self.tabBarController().is_some()
    }

    pub(crate) fn tracks_content_scroll(&self) -> bool {
        self.follows_tab() || self.ivars().follow_scroll.get()
    }

    // A large title, the header appearance and tab minimization must follow
    // the same outer scroll, including when its content mounts in a later batch.
    pub(crate) fn follow_content_scroll(&self) {
        let ivars = self.ivars();
        let tab = self.follows_tab();
        let large = ivars.large_title.get() == Some(true);
        let found = if tab || ivars.follow_scroll.get() {
            self.viewIfLoaded()
                .and_then(|view| content_scroll(&view, tab || large))
        } else {
            None
        };
        let followed = ivars.followed.borrow().as_ref().and_then(Weak::load);
        let was_tab = ivars.follows_tab.replace(tab);
        let changed =
            followed.as_deref().map(std::ptr::from_ref) != found.as_deref().map(std::ptr::from_ref);
        if was_tab != tab || changed {
            if changed && let Some(previous) = &followed {
                adjust_scroll_insets(previous, false);
            }
            let mut edges = NSDirectionalRectEdge::Top;
            if tab {
                edges |= NSDirectionalRectEdge::Bottom;
            } else if was_tab {
                self.setContentScrollView_forEdge(None, NSDirectionalRectEdge::Bottom);
            }
            self.setContentScrollView_forEdge(found.as_deref(), edges);
            *ivars.followed.borrow_mut() = found.as_deref().map(Weak::new);
        }
        if let Some(scroll) = found {
            adjust_scroll_insets(&scroll, large);
        }
    }

    /// The screen's insets not covered by system UI or its header, for
    /// `safeAreaInsets()` inside it; and where its content starts below
    /// the header.
    pub(crate) fn report_insets(&self) {
        if self.ivars().refreshing_bar.get() {
            return;
        }
        let Some(view) = self.view() else { return };
        let s = view.safeAreaInsets();
        self.report_header(&view, s.top as f32);
        let insets = EdgeInsets {
            top: Points((s.top as f32 - self.ivars().padded.get()).max(0.0)),
            right: Points(s.right as f32),
            bottom: Points(s.bottom as f32),
            left: Points(s.left as f32),
        };
        if self.ivars().insets.replace(Some(insets)) != Some(insets) {
            let id = self.ivars().id;
            self.ivars()
                .control
                .dispatch_event(id, EventKind::Insets, insets_payload(insets));
        }
    }
}

fn adjust_scroll_insets(scroll: &UIScrollView, large: bool) {
    let behavior = if large {
        UIScrollViewContentInsetAdjustmentBehavior::Automatic
    } else {
        UIScrollViewContentInsetAdjustmentBehavior::Never
    };
    if scroll.contentInsetAdjustmentBehavior() == behavior {
        return;
    }
    // UIKit preserves the top on safe area changes, but not when adjustment
    // itself changes (e.g. entering or leaving selection mode).
    let mut offset = scroll.contentOffset();
    let at_top = offset.y <= -scroll.adjustedContentInset().top + 0.5;
    scroll.setContentInsetAdjustmentBehavior(behavior);
    if at_top {
        offset.y = -scroll.adjustedContentInset().top;
        scroll.setContentOffset(offset);
    }
}

/// The largest visible outer vertical scroll. A tab or large title can
/// also follow content that starts below an opaque header.
fn content_scroll(root: &UIView, below_header: bool) -> Option<Retained<UIScrollView>> {
    let bounds = root.bounds();
    let mut best: Option<(CGFloat, Retained<UIScrollView>)> = None;
    let mut queue = vec![root.retain()];
    while let Some(parent) = queue.pop() {
        for child in parent.subviews().iter() {
            if child.isHidden() || child.alpha() <= 0.0 {
                continue;
            }
            let Ok(scroll) = child.clone().downcast::<UIScrollView>() else {
                queue.push(child);
                continue;
            };
            if !scroll.isScrollEnabled()
                || scroll.alwaysBounceHorizontal()
                || (!scroll.alwaysBounceVertical()
                    && scroll.contentSize().height <= scroll.bounds().size.height)
            {
                continue;
            }
            let frame = parent.convertRect_toView(scroll.frame(), Some(root));
            let width = (frame.origin.x + frame.size.width).min(bounds.size.width)
                - frame.origin.x.max(0.0);
            let height = (frame.origin.y + frame.size.height).min(bounds.size.height)
                - frame.origin.y.max(0.0);
            if (!below_header && frame.origin.y > 0.5) || width <= 0.0 || height <= 0.0 {
                continue;
            }
            let area = width * height;
            if best.as_ref().is_none_or(|(most, _)| area > *most) {
                best = Some((area, scroll));
            }
        }
    }
    best.map(|(_, scroll)| scroll)
}

pub(crate) fn first_responder(view: &UIView) -> Option<Retained<UIView>> {
    if view.isFirstResponder() {
        return Some(view.retain());
    }
    view.subviews()
        .iter()
        .find_map(|child| first_responder(&child))
}

// During a focus handoff the scrub can reach the presenter. Consume it
// only when the top modal actually blocks what is behind it (leaving
// undimmed sheets at or below largestUndimmedDetent to let the page
// behind handle escape).
pub(crate) fn escape_modal(view: &UIView) -> bool {
    let Some(mut top) = view.window().and_then(|window| window.rootViewController()) else {
        return false;
    };
    while let Some(next) = top.presentedViewController() {
        top = next;
    }
    let Some(modal) = top.downcast_ref::<ModalController>() else {
        return false;
    };
    if !modal.blocks_behind() {
        return false;
    }
    modal.cancel();
    true
}

/// Detent heights reported by UIKit's live
/// `UISheetPresentationControllerDetentResolutionContext`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct DetentMetrics {
    /// `context.maximumDetentValue()`, used by custom Height/Fraction resolvers.
    max: f64,
    /// `mediumDetent().resolvedValueInContext(context)`.
    medium: f64,
    /// `largeDetent().resolvedValueInContext(context)`.
    large: f64,
}

fn resolved_detent_height(detent: SheetDetent, metrics: DetentMetrics) -> f64 {
    let max = metrics.max.max(0.0);
    match detent {
        SheetDetent::Medium => metrics.medium.clamp(0.0, max),
        SheetDetent::Large => metrics.large.clamp(0.0, max),
        SheetDetent::Height(height) => f64::from(height.0).clamp(0.0, max),
        SheetDetent::Fraction(fraction) => (max * f64::from(fraction.0)).clamp(0.0, max),
    }
}

/// Scale-invariant ordering check used before UIKit invokes a custom detent
/// resolver (or for built-in-only sheets that never run a custom resolver).
/// Returns `None` when comparing mixed fixed/relative detents without live
/// UIKit resolution metrics.
fn detent_exceeds_without_metrics(current: SheetDetent, undimmed: SheetDetent) -> Option<bool> {
    if current == undimmed || undimmed == SheetDetent::Large {
        return Some(false);
    }
    match (current, undimmed) {
        (SheetDetent::Large, SheetDetent::Medium) => Some(true),
        (SheetDetent::Large, SheetDetent::Fraction(f)) => Some(f.0 < 1.0),
        (SheetDetent::Height(a), SheetDetent::Height(b)) => Some(a.0 > b.0),
        (SheetDetent::Fraction(a), SheetDetent::Fraction(b)) => Some(a.0 > b.0),
        _ => None,
    }
}

/// Whether a sheet presentation with `detents` dims and blocks interaction
/// with the page behind it at its current `selected` detent, using UIKit's
/// resolved detent heights when custom detents are present.
fn sheet_blocks_behind(
    detents: &[SheetDetent],
    selected: Option<SheetDetent>,
    largest_undimmed: Option<SheetDetent>,
    metrics: Option<DetentMetrics>,
) -> bool {
    let Some(undimmed) = largest_undimmed else {
        return true;
    };
    if !detents.contains(&undimmed) {
        return true;
    }
    let Some(current) = selected.filter(|detent| detents.contains(detent)) else {
        // Without an explicit selection UIKit opens at the smallest detent,
        // which is always <= largest_undimmed because undimmed is in detents.
        return false;
    };
    if current == undimmed {
        return false;
    }
    if let Some(metrics) = metrics {
        resolved_detent_height(current, metrics) > resolved_detent_height(undimmed, metrics)
    } else {
        detent_exceeds_without_metrics(current, undimmed).unwrap_or(true)
    }
}

fn accessibility_view(element: &AnyObject) -> Option<Retained<UIView>> {
    // A text link is a virtual element; its container owns the view.
    let container = element
        .downcast_ref::<objc2_ui_kit::UIAccessibilityElement>()
        .and_then(|element| element.accessibilityContainer());
    container
        .as_deref()
        .unwrap_or(element)
        .downcast_ref::<UIView>()
        .map(Message::retain)
}

fn voice_over_focus() -> Weak<AnyObject> {
    if !objc2_ui_kit::UIAccessibilityIsVoiceOverRunning() {
        return Weak::default();
    }
    // SAFETY: UIKit exports this constant for the lifetime of the process.
    let voice_over = unsafe { objc2_ui_kit::UIAccessibilityNotificationVoiceOverIdentifier };
    objc2_ui_kit::UIAccessibilityFocusedElement(Some(voice_over))
        .as_ref()
        .map(Weak::from_retained)
        .unwrap_or_default()
}

fn screen_changed(target: Option<&AnyObject>) {
    if objc2_ui_kit::UIAccessibilityIsVoiceOverRunning() {
        // SAFETY: a screen change accepts an accessibility element or nil
        // to let UIKit pick the first accessible item on the new screen.
        unsafe {
            objc2_ui_kit::UIAccessibilityPostNotification(
                objc2_ui_kit::UIAccessibilityScreenChangedNotification,
                target,
            )
        }
    }
}

pub(crate) struct ModalIvars {
    return_focus: Cell<Weak<AnyObject>>,
    zoom_source: RefCell<Weak<UIView>>,
    zoom_layers: RefCell<Option<(Weak<CALayer>, Weak<CALayer>)>>,
    closing_alignment: Cell<Option<CGRect>>,
    id: NodeId,
    control: EngineControl,
    reported: Cell<Option<(CGSize, EdgeInsets)>>,
    /// `supportedOrientations`; empty keeps the presenter's.
    orientations: Cell<UIInterfaceOrientationMask>,
    /// `closeOnSwipe`: a swipe down closes the sheet natively.
    close_on_swipe: Cell<bool>,
    /// `closeOnEscape`: the Escape key (and VoiceOver's escape gesture)
    /// closes it natively.
    close_on_escape: Cell<bool>,
    /// It appears and leaves with an animation.
    animated: Cell<bool>,
    /// The user closed it natively; the app has not hidden it yet.
    closed: Cell<bool>,
    /// The app is hiding it (`ModalHost::dismiss`).
    dismissing: Cell<bool>,
    /// Its dismissal waits for a transition where it is to end
    /// ([`dismiss_settled`]): a modal presented over it meanwhile would go
    /// with it once it runs ([`transition_over`]).
    deferred: Cell<bool>,
    /// Its dismissal waits for the system UI presented over it (an alert,
    /// a picker, a share sheet) to close ([`hold_under_system_ui`]): a
    /// modal presented over it meanwhile would go with it once it runs.
    held: Cell<bool>,
    /// The identifiers of the sheet's UIKit detents, the configured detent to
    /// report to JS, and the effective detent kind UIKit uses (for iOS 15
    /// medium/large fallback).
    detents: RefCell<Vec<(Retained<NSString>, SheetDetent, SheetDetent)>>,
    /// The height of the window it was presented over, which decides
    /// between medium and large for a custom detent before iOS 16.
    screen: Cell<CGFloat>,
    /// Live detent heights captured from UIKit's custom detent resolver.
    detent_metrics: Cell<Option<DetentMetrics>>,
    /// Whether this presentation is a sheet (false for FullScreen).
    is_sheet: Cell<bool>,
    /// The sheet's configured `largestUndimmedDetent`, if any.
    largest_undimmed: Cell<Option<SheetDetent>>,
}

define_class!(
    /// The controller a modal is presented with.
    #[unsafe(super(UIViewController, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ModalIvars]
    pub(crate) struct ModalController;

    unsafe impl NSObjectProtocol for ModalController {}

    impl ModalController {
        #[unsafe(method(viewDidLayoutSubviews))]
        fn view_did_layout_subviews(&self) {
            // SAFETY: calling the superclass implementation.
            let _: () = unsafe { msg_send![super(self), viewDidLayoutSubviews] };
            self.report_size();
        }

        #[unsafe(method(viewDidAppear:))]
        fn view_did_appear(&self, animated: bool) {
            // SAFETY: calling the superclass implementation.
            let _: () = unsafe { msg_send![super(self), viewDidAppear: animated] };
            let id = self.ivars().id;
            let zoom = self.respondsToSelector(sel!(preferredTransition))
                && self.preferredTransition().is_some();
            self.ivars().control.dispatch_event(
                id,
                EventKind::Show,
                EventPayload::Map(vec![("iosZoomTransition", PayloadValue::Bool(zoom))]),
            );
        }

        /// Dismissed by other code than NSH's: a close the user made in
        /// what the modal shows, as AVKit's close button of a video filling
        /// it, which dismisses the controller presenting the player. UIKit
        /// reports no such dismissal to the presentation's delegate: it is
        /// reported as Escape's (`cancel`), so the app hides it and what it
        /// shows (a playing video) goes. On the main queue's next turn,
        /// after a swipe's `presentationControllerDidDismiss:`, and once
        /// the modal is gone.
        #[unsafe(method(viewDidDisappear:))]
        fn view_did_disappear(&self, animated: bool) {
            // SAFETY: calling the superclass implementation.
            let _: () = unsafe { msg_send![super(self), viewDidDisappear: animated] };
            if !self.isBeingDismissed() || self.ivars().closed.get() || self.ivars().dismissing.get() {
                return;
            }
            let mtm = self.mtm();
            let weak = MainThreadBound::new(Weak::from_retained(&self.retain()), mtm);
            DispatchQueue::main().exec_async(move || {
                let mtm = MainThreadMarker::new().expect("the main queue");
                let Some(this) = weak.into_inner(mtm).load() else { return };
                let ivars = this.ivars();
                if ivars.closed.get()
                    || ivars.dismissing.get()
                    || this.presentingViewController().is_some()
                {
                    return;
                }
                this.restore_focus();
                ivars.closed.set(true);
                ivars
                    .control
                    .dispatch_event(ivars.id, EventKind::RequestClose, close_reason("cancel"));
                ivars
                    .control
                    .dispatch_event(ivars.id, EventKind::Dismiss, EventPayload::None);
            });
        }

        /// Escape on a hardware keyboard.
        #[unsafe(method_id(keyCommands))]
        fn key_commands(&self) -> Option<Retained<NSArray<AnyObject>>> {
            // SAFETY: calling the superclass implementation.
            let inherited: Option<Retained<NSArray<AnyObject>>> =
                unsafe { msg_send![super(self), keyCommands] };
            let mut commands = inherited.map(|a| a.to_vec()).unwrap_or_default();
            commands.push(escape_command());
            Some(NSArray::from_retained_slice(&commands))
        }

        #[unsafe(method(nshEscape:))]
        fn escape(&self, _sender: Option<&AnyObject>) {
            self.cancel();
        }

        /// VoiceOver's escape gesture (a two-finger scrub).
        #[unsafe(method(accessibilityPerformEscape))]
        fn accessibility_perform_escape(&self) -> bool {
            if self.presentedViewController().is_some() {
                self.viewIfLoaded().is_some_and(|view| escape_modal(&view))
            } else {
                self.cancel();
                true
            }
        }
    }

    impl ModalController {
        #[unsafe(method(preferredStatusBarStyle))]
        fn preferred_status_bar_style(&self) -> objc2_ui_kit::UIStatusBarStyle {
            crate::system::preferred_status_bar_style()
        }

        #[unsafe(method(prefersStatusBarHidden))]
        fn prefers_status_bar_hidden(&self) -> bool {
            crate::system::prefers_status_bar_hidden()
        }

        #[unsafe(method(preferredStatusBarUpdateAnimation))]
        fn preferred_status_bar_update_animation(&self) -> objc2_ui_kit::UIStatusBarAnimation {
            crate::system::status_bar_animation()
        }

        #[unsafe(method(supportedInterfaceOrientations))]
        fn supported_interface_orientations(&self) -> UIInterfaceOrientationMask {
            let own = self.ivars().orientations.get();
            if !own.is_empty() {
                return own;
            }
            // The presenter's: the root controller answers with the page's
            // under it, NSH's own and a host's that forwards it alike, and a
            // host's that does not keeps its own for its dialogs too.
            if let Some(presenter) = self.presentingViewController() {
                return presenter.supportedInterfaceOrientations();
            }
            // SAFETY: calling the superclass implementation.
            unsafe { msg_send![super(self), supportedInterfaceOrientations] }
        }
    }

    unsafe impl UIAdaptivePresentationControllerDelegate for ModalController {
        /// Answered from `closeOnSwipe`: close natively (reported when
        /// done), or let `open` decide (a swipe down only asks).
        #[unsafe(method(presentationControllerShouldDismiss:))]
        fn should_dismiss(&self, _controller: &UIPresentationController) -> bool {
            self.ivars().close_on_swipe.get()
        }

        /// The user swiped a `closeOnSwipe` sheet away.
        #[unsafe(method(presentationControllerDidDismiss:))]
        fn did_dismiss(&self, _controller: &UIPresentationController) {
            self.restore_focus();
            let ivars = self.ivars();
            ivars.closed.set(true);
            ivars
                .control
                .dispatch_event(ivars.id, EventKind::RequestClose, close_reason("swipe"));
            ivars
                .control
                .dispatch_event(ivars.id, EventKind::Dismiss, EventPayload::None);
        }

        /// A swipe down on a sheet that stays (`closeOnSwipe` false).
        #[unsafe(method(presentationControllerDidAttemptToDismiss:))]
        fn did_attempt_to_dismiss(&self, _controller: &UIPresentationController) {
            let id = self.ivars().id;
            self.ivars()
                .control
                .dispatch_event(id, EventKind::RequestClose, close_reason("swipe"));
        }
    }

    unsafe impl UISheetPresentationControllerDelegate for ModalController {
        /// The user moved the sheet to another detent (a drag, the
        /// grabber, a scroll at its edge, a screen reader).
        #[unsafe(method(sheetPresentationControllerDidChangeSelectedDetentIdentifier:))]
        fn did_change_detent(&self, sheet: &UISheetPresentationController) {
            let Some(selected) = sheet.selectedDetentIdentifier() else {
                return;
            };
            let ivars = self.ivars();
            let detent = ivars
                .detents
                .borrow()
                .iter()
                .find(|(identifier, _, _)| identifier.isEqualToString(&selected))
                .map(|&(_, detent, _)| detent);
            if let Some(detent) = detent {
                self.sync_accessibility_modal();
                ivars.control.dispatch_event(
                    ivars.id,
                    EventKind::DetentChange,
                    detent.change_payload(),
                );
            }
        }
    }
);

fn visible_zoom_source(source: Retained<UIView>) -> Option<Retained<UIView>> {
    if objc2_ui_kit::UIAccessibilityIsReduceMotionEnabled() {
        return None;
    }
    let window = source.window()?;
    let mut visible = source.convertRect_toView(source.bounds(), Some(&window));
    visible = objc2_core_graphics::CGRectIntersection(visible, window.bounds());
    let mut view = Some(source.clone());
    while let Some(v) = view {
        if v.isHidden() || v.alpha() < 0.01 {
            return None;
        }
        if v.clipsToBounds() {
            let clip = v.convertRect_toView(v.bounds(), Some(&window));
            visible = objc2_core_graphics::CGRectIntersection(visible, clip);
        }
        if visible.is_empty() {
            return None;
        }
        view = v.superview();
    }
    Some(source)
}

impl ModalController {
    fn new(mtm: MainThreadMarker, id: NodeId, control: EngineControl) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(ModalIvars {
            return_focus: Cell::default(),
            zoom_source: RefCell::new(Weak::default()),
            zoom_layers: RefCell::new(None),
            closing_alignment: Cell::new(None),
            id,
            control,
            reported: Cell::new(None),
            orientations: Cell::new(UIInterfaceOrientationMask::empty()),
            close_on_swipe: Cell::new(false),
            close_on_escape: Cell::new(false),
            animated: Cell::new(true),
            closed: Cell::new(false),
            dismissing: Cell::new(false),
            deferred: Cell::new(false),
            held: Cell::new(false),
            detents: RefCell::new(Vec::new()),
            screen: Cell::new(0.0),
            detent_metrics: Cell::new(None),
            is_sheet: Cell::new(false),
            largest_undimmed: Cell::new(None),
        });
        // SAFETY: UIViewController's designated initializer.
        unsafe {
            msg_send![super(this), initWithNibName: Option::<&NSString>::None, bundle: Option::<&NSObject>::None]
        }
    }

    /// Drops `return_focus` when this modal does not block interaction behind
    /// it and VoiceOver is already focused on an element in the presenting page.
    fn keep_behind_focus(&self) {
        if self.blocks_behind() {
            return;
        }
        let Some(current) = voice_over_focus().load() else {
            return;
        };
        let Some(view) = accessibility_view(&current) else {
            return;
        };
        let inside_modal = self
            .viewIfLoaded()
            .is_some_and(|modal| view.isDescendantOfView(&modal));
        if !inside_modal
            && let Some(presenter) = self.presentingViewController()
            && let Some(root) = presenter.viewIfLoaded()
            && view.isDescendantOfView(&root)
        {
            self.ivars().return_focus.set(Weak::default());
        }
    }

    fn restore_focus(&self) {
        let Some(target) = self.ivars().return_focus.take().load() else {
            return;
        };
        let Some(view) = accessibility_view(&target) else {
            return;
        };
        let Some(top) = crate::system::top_controller(&view) else {
            return;
        };
        let Some(root) = top.viewIfLoaded() else {
            return;
        };
        if crate::keyboard::visible(&view) && view.isDescendantOfView(&root) {
            screen_changed(Some(&target));
        }
    }

    fn zoom_source(&self) -> Option<Retained<UIView>> {
        visible_zoom_source(self.ivars().zoom_source.borrow().load()?)
    }

    fn zoom_alignment(&self) -> Option<CGRect> {
        let ivars = self.ivars();
        let source = ivars.zoom_source.borrow().load()?;
        let layers = ivars.zoom_layers.borrow();
        let (from, to) = layers.as_ref()?;
        let from = from.load()?;
        let to = to.load()?;
        let src = from.bounds();
        let dst = to.bounds();
        if src.is_empty() || dst.is_empty() {
            return None;
        }
        // Map the thumbnail viewport through both fitted pictures. A cover
        // thumbnail can represent just a crop of the contained destination.
        let crop = source
            .layer()
            .convertRect_toLayer(source.bounds(), Some(&from));
        let sx = dst.size.width / src.size.width;
        let sy = dst.size.height / src.size.height;
        let rect = CGRect::new(
            CGPoint::new(
                dst.origin.x + (crop.origin.x - src.origin.x) * sx,
                dst.origin.y + (crop.origin.y - src.origin.y) * sy,
            ),
            CGSize::new(crop.size.width * sx, crop.size.height * sy),
        );
        Some(to.convertRect_toLayer(rect, Some(&self.view()?.layer())))
    }

    fn allow_zoom_dismiss(
        &self,
        context: &objc2_ui_kit::UIZoomTransitionInteractionContext,
    ) -> bool {
        let velocity = context.velocity();
        if !context.willBegin()
            || velocity.dy <= velocity.dx.abs()
            || !self.ivars().close_on_swipe.get()
            || objc2_ui_kit::UIAccessibilityIsReduceMotionEnabled()
        {
            return false;
        }
        let mut hit = self
            .view()
            .and_then(|v| v.hitTest_withEvent(context.location(), None));
        while let Some(view) = hit {
            if let Some(scroll) = view.downcast_ref::<UIScrollView>()
                && (scroll.isZooming() || scroll.zoomScale() > scroll.minimumZoomScale())
            {
                return false;
            }
            hit = view.superview();
        }
        true
    }

    fn install_zoom(&self, enabled: bool, sheet: bool) {
        if !self.respondsToSelector(sel!(setPreferredTransition:)) {
            return;
        }
        if !enabled || self.zoom_source().is_none() {
            if self.preferredTransition().is_some() {
                self.setPreferredTransition(None);
            }
            return;
        }
        self.ivars().closing_alignment.set(None);
        // Leave the sheet's detent and dismissal gestures to UIKit.
        let options = (!sheet).then(|| self.full_screen_zoom_options());
        let weak = Weak::from(self);
        let provider = RcBlock::new(
            move |_: NonNull<objc2_ui_kit::UIZoomTransitionSourceViewProviderContext>| {
                weak.load()
                    .and_then(|c| c.zoom_source())
                    .map_or(std::ptr::null_mut(), Retained::autorelease_return)
            },
        );
        // SAFETY: UIKit receives an autoreleased live view or nil, never a borrowed pointer.
        let transition = unsafe {
            objc2_ui_kit::UIViewControllerTransition::zoomWithOptions_sourceViewProvider(
                options.as_deref(),
                &provider,
            )
        };
        self.setPreferredTransition(Some(&transition));
    }

    fn full_screen_zoom_options(&self) -> Retained<objc2_ui_kit::UIZoomTransitionOptions> {
        let options = objc2_ui_kit::UIZoomTransitionOptions::new();
        let weak = Weak::from(self);
        let alignment = RcBlock::new(
            move |_: NonNull<objc2_ui_kit::UIZoomTransitionAlignmentRectContext>| {
                weak.load()
                    .and_then(|c| {
                        c.ivars()
                            .closing_alignment
                            .get()
                            .or_else(|| c.zoom_alignment())
                    })
                    // SAFETY: immutable Core Graphics constant for no preferred alignment.
                    .unwrap_or(unsafe { objc2_core_graphics::CGRectNull })
            },
        );
        options.setAlignmentRectProvider(Some(&alignment));
        let weak = Weak::from(self);
        let should_begin = RcBlock::new(
            move |context: NonNull<objc2_ui_kit::UIZoomTransitionInteractionContext>| {
                // SAFETY: UIKit supplies a live context for the duration of this callback.
                objc2::runtime::Bool::new(
                    weak.load()
                        .is_some_and(|c| c.allow_zoom_dismiss(unsafe { context.as_ref() })),
                )
            },
        );
        options.setInteractiveDismissShouldBegin(Some(&should_begin));
        options
    }

    /// Applies the close flags (also while presented).
    fn set_flags(&self, c: &ModalConfig) {
        let ivars = self.ivars();
        ivars.close_on_swipe.set(c.close_on_swipe);
        ivars.close_on_escape.set(c.close_on_escape);
        ivars.animated.set(c.animation != ModalAnimation::None);
        // A sheet that stays only reports the swipe
        // (`presentationControllerDidAttemptToDismiss:`).
        self.setModalInPresentation(!c.close_on_swipe);
    }

    /// Applies the sheet's detents, grabber and undimmed detent of `c`
    /// (a sheet presentation only), against `old`, what it had (`None`
    /// before it is presented: it opens at `detent`, else `defaultDetent`,
    /// else the smallest). The app's `detent` moves it when it changes.
    fn apply_sheet(&self, c: &ModalConfig, old: Option<&ModalConfig>) {
        let Some(sheet) = self.sheetPresentationController() else {
            return;
        };
        let has = |c: &ModalConfig| {
            !c.detents.is_empty()
                || c.grabber
                || c.detent.is_some()
                || c.default_detent.is_some()
                || c.largest_undimmed_detent.is_some()
        };
        // A sheet without the options keeps UIKit's own defaults untouched.
        if !has(c) && !old.is_some_and(has) {
            if old.is_none() {
                self.ivars().detents.borrow_mut().clear();
                self.ivars().detent_metrics.set(None);
                self.ivars().largest_undimmed.set(None);
            }
            return;
        }
        let same = old.is_some_and(|o| {
            o.detents == c.detents
                && o.grabber == c.grabber
                && o.detent == c.detent
                && o.largest_undimmed_detent == c.largest_undimmed_detent
        });
        if same {
            return;
        }
        let mtm = self.mtm();
        let weak = MainThreadBound::new(Weak::from_retained(&self.retain()), mtm);
        let made = sheet_detents(mtm, &c.detents, self.ivars().screen.get(), &weak);
        let identifier = |detent: Option<SheetDetent>| {
            let detent = detent?;
            made.iter()
                .find(|d| d.detent == detent)
                .map(|d| d.identifier.clone())
        };
        let selected = match old {
            None => Some(identifier(c.detent.or(c.default_detent))),
            Some(o) if o.detent != c.detent && c.detent.is_some() => Some(identifier(c.detent)),
            Some(_) => None,
        };
        let undimmed = identifier(c.largest_undimmed_detent);
        let natives: Vec<Retained<UISheetPresentationControllerDetent>> = if made.is_empty() {
            // UIKit's default: the full height.
            vec![UISheetPresentationControllerDetent::largeDetent(mtm)]
        } else {
            made.iter().map(|d| d.native.clone()).collect()
        };
        *self.ivars().detents.borrow_mut() = made
            .into_iter()
            .map(|d| (d.identifier, d.detent, d.resolved))
            .collect();
        let apply = || {
            sheet.setDetents(&NSArray::from_retained_slice(&natives));
            sheet.setPrefersGrabberVisible(c.grabber);
            sheet.setLargestUndimmedDetentIdentifier(undimmed.as_deref());
            if let Some(selected) = &selected {
                sheet.setSelectedDetentIdentifier(selected.as_deref());
            }
        };
        if old.is_some() && self.presentingViewController().is_some() {
            sheet.animateChanges(&RcBlock::new(apply));
        } else {
            apply();
        }
        self.ivars().largest_undimmed.set(c.largest_undimmed_detent);
        if old.is_some() {
            self.sync_accessibility_modal();
        }
    }

    fn update_detent_metrics(&self, metrics: DetentMetrics) {
        if self.ivars().detent_metrics.replace(Some(metrics)) != Some(metrics) {
            self.sync_accessibility_modal();
        }
    }

    /// Whether this modal currently dims and blocks interaction with the page behind it.
    fn blocks_behind(&self) -> bool {
        let ivars = self.ivars();
        if !ivars.is_sheet.get() {
            return true;
        }
        let Some(sheet) = self.sheetPresentationController() else {
            return true;
        };
        let entries = ivars.detents.borrow();
        let detents: Vec<SheetDetent> = entries.iter().map(|&(_, _, resolved)| resolved).collect();
        let selected = sheet.selectedDetentIdentifier().and_then(|id| {
            entries
                .iter()
                .find(|(ident, _, _)| ident.isEqualToString(&id))
                .map(|&(_, _, resolved)| resolved)
        });
        let largest_undimmed = ivars.largest_undimmed.get().and_then(|target| {
            entries
                .iter()
                .find(|&&(_, configured, _)| configured == target)
                .map(|&(_, _, resolved)| resolved)
        });
        sheet_blocks_behind(
            &detents,
            selected,
            largest_undimmed,
            ivars.detent_metrics.get(),
        )
    }

    /// Syncs `accessibilityViewIsModal` on the controller's root view with whether
    /// the modal currently blocks interaction behind it.
    fn sync_accessibility_modal(&self) {
        if let Some(root) = self.viewIfLoaded() {
            root.setAccessibilityViewIsModal(self.blocks_behind(), self.mtm());
        }
    }

    fn freeze_zoom_alignment(&self) {
        self.ivars().closing_alignment.set(self.zoom_alignment());
    }

    // JS can release the entire subtree in the removal batch, before UIKit starts dismissing.
    fn hold_zoom_content(&self) -> Option<Retained<UIView>> {
        if self.respondsToSelector(sel!(preferredTransition))
            && self.preferredTransition().is_some()
            && !objc2_ui_kit::UIAccessibilityIsReduceMotionEnabled()
            && let Some(root) = self.view()
            && let Some(snapshot) = root.snapshotViewAfterScreenUpdates(false)
        {
            snapshot.setAutoresizingMask(
                UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight,
            );
            root.addSubview(&snapshot);
            return Some(snapshot);
        }
        None
    }

    /// Escape: reported as `cancel`, and closed natively with
    /// `closeOnEscape` (reported when done).
    fn cancel(&self) {
        let ivars = self.ivars();
        // Not presented, already dismissing, or under another modal (the top one handles it).
        if ivars.closed.get()
            || ivars.dismissing.get()
            || self.presentingViewController().is_none()
            || self.presentedViewController().is_some()
        {
            return;
        }
        let (id, control) = (ivars.id, ivars.control.clone());
        let close = ivars.close_on_escape.get();
        let animated = ivars.animated.get();
        let closing_view = if close && animated {
            self.freeze_zoom_alignment();
            self.hold_zoom_content()
        } else {
            None
        };
        control.dispatch_event(id, EventKind::RequestClose, close_reason("cancel"));
        if !close {
            return;
        }
        ivars.closed.set(true);
        let dismissed = self.retain();
        let block = block2::RcBlock::new(move || {
            if let Some(view) = &closing_view {
                view.removeFromSuperview();
            }
            dismissed.restore_focus();
            control.dispatch_event(id, EventKind::Dismiss, EventPayload::None);
        });
        dismiss_settled(self.retain(), animated, block, false);
    }

    /// Lays the modal's content out at the size it is presented at.
    fn report_size(&self) {
        let Some(view) = self.view() else { return };
        let size = view.bounds().size;
        let s = view.safeAreaInsets();
        let insets = EdgeInsets {
            top: Points(s.top as f32),
            right: Points(s.right as f32),
            bottom: Points(s.bottom as f32),
            left: Points(s.left as f32),
        };
        if size.width <= 0.0
            || self.ivars().reported.replace(Some((size, insets))) == Some((size, insets))
        {
            return;
        }
        let ivars = self.ivars();
        ivars.control.set_root_size(
            ivars.id,
            Size::new(Points(size.width as f32), Points(size.height as f32)),
            insets,
        );
        ivars
            .control
            .dispatch_event(ivars.id, EventKind::Insets, insets_payload(insets));
    }
}

/// A UIKit detent made for a [`SheetDetent`], with its identifier.
struct MadeDetent {
    native: Retained<UISheetPresentationControllerDetent>,
    /// Known when it is made: `-[UISheetPresentationControllerDetent
    /// identifier]` needs iOS 16.
    identifier: Retained<NSString>,
    detent: SheetDetent,
    /// The effective detent kind UIKit uses (`Medium`/`Large` when iOS 15
    /// falls back from custom detents).
    resolved: SheetDetent,
}

/// The UIKit detents of `detents`: UIKit's medium and large, and a custom
/// detent of the height asked for (iOS 16 and later; before, the nearer
/// of medium and large). A detent that comes out the same as an earlier
/// one is left out. `screen`: the height of the window, against which a
/// height is a share before iOS 16.
fn sheet_detents(
    mtm: MainThreadMarker,
    detents: &[SheetDetent],
    screen: CGFloat,
    modal: &MainThreadBound<Weak<ModalController>>,
) -> Vec<MadeDetent> {
    let class = <UISheetPresentationControllerDetent as ClassType>::class();
    // SAFETY: `respondsToSelector:` on the class object.
    let custom: bool =
        unsafe { msg_send![class, respondsToSelector: sel!(customDetentWithIdentifier:resolver:)] };
    let screen = screen.max(1.0);
    let medium = || {
        // SAFETY: a constant of UIKit since iOS 15, the oldest NSH runs on.
        let identifier = unsafe { UISheetPresentationControllerDetentIdentifierMedium }.retain();
        (
            UISheetPresentationControllerDetent::mediumDetent(mtm),
            identifier,
            SheetDetent::Medium,
        )
    };
    let large = || {
        // SAFETY: as `medium`'s.
        let identifier = unsafe { UISheetPresentationControllerDetentIdentifierLarge }.retain();
        (
            UISheetPresentationControllerDetent::largeDetent(mtm),
            identifier,
            SheetDetent::Large,
        )
    };
    let mut out: Vec<MadeDetent> = Vec::new();
    for &detent in detents {
        let (native, identifier, resolved) = match detent {
            SheetDetent::Medium => medium(),
            SheetDetent::Large => large(),
            // Named by their value, so a detent the app moves in its list
            // keeps its identifier and UIKit keeps it selected.
            SheetDetent::Height(height) if custom => {
                let (n, id) = custom_detent(
                    mtm,
                    &format!("nsh.height.{:08x}", height.0.to_bits()),
                    detent,
                    MainThreadBound::new(modal.get(mtm).clone(), mtm),
                );
                (n, id, detent)
            }
            SheetDetent::Fraction(fraction) if custom => {
                let (n, id) = custom_detent(
                    mtm,
                    &format!("nsh.fraction.{:08x}", fraction.0.to_bits()),
                    detent,
                    MainThreadBound::new(modal.get(mtm).clone(), mtm),
                );
                (n, id, detent)
            }
            SheetDetent::Height(_) | SheetDetent::Fraction(_) => {
                let share = match detent {
                    SheetDetent::Height(height) => height.0 as CGFloat / screen,
                    SheetDetent::Fraction(fraction) => fraction.0 as CGFloat,
                    SheetDetent::Medium | SheetDetent::Large => 1.0,
                };
                if share < 0.75 { medium() } else { large() }
            }
        };
        if out
            .iter()
            .any(|made| made.identifier.isEqualToString(&identifier))
        {
            continue;
        }
        out.push(MadeDetent {
            native,
            identifier,
            detent,
            resolved,
        });
    }
    out
}

/// A custom UIKit detent (iOS 16 and later) named `name`, at the height
/// of `detent` (`Height` or `Fraction`) within the sheet's room.
fn custom_detent(
    mtm: MainThreadMarker,
    name: &str,
    detent: SheetDetent,
    modal: MainThreadBound<Weak<ModalController>>,
) -> (
    Retained<UISheetPresentationControllerDetent>,
    Retained<NSString>,
) {
    let identifier = NSString::from_str(name);
    let resolver = RcBlock::new(
        move |context: NonNull<
            ProtocolObject<dyn UISheetPresentationControllerDetentResolutionContext>,
        >|
              -> CGFloat {
            // SAFETY: UIKit passes a live context for the call.
            let ctx = unsafe { context.as_ref() };
            let max = ctx.maximumDetentValue();
            if let Some(mtm) = MainThreadMarker::new()
                && let Some(controller) = modal.get(mtm).load()
            {
                let medium_val = UISheetPresentationControllerDetent::mediumDetent(mtm)
                    .resolvedValueInContext(ctx);
                let large_val = UISheetPresentationControllerDetent::largeDetent(mtm)
                    .resolvedValueInContext(ctx);
                let large = if large_val.is_finite() && large_val > 0.0 {
                    large_val
                } else {
                    max
                };
                let medium = if medium_val.is_finite() && medium_val > 0.0 {
                    medium_val
                } else {
                    max * 0.5
                };
                controller.update_detent_metrics(DetentMetrics { max, medium, large });
            }
            let height = match detent {
                SheetDetent::Height(height) => height.0 as CGFloat,
                SheetDetent::Fraction(fraction) => max * fraction.0 as CGFloat,
                SheetDetent::Medium | SheetDetent::Large => max,
            };
            height.clamp(0.0, max)
        },
    );
    let native = UISheetPresentationControllerDetent::customDetentWithIdentifier_resolver(
        Some(&identifier),
        &resolver,
        mtm,
    );
    (native, identifier)
}

pub(crate) struct NavIvars {
    stack: NodeId,
    mounter: SharedMounter,
    /// The app's own change of screens is being applied.
    applying: Cell<bool>,
    /// The safe area compensation is being written (`compensate_safe_area`).
    compensating: Cell<bool>,
    /// How long, in seconds, the change of screens `reconcile` just made
    /// without UIKit's animation runs (a fade, a shared-element move, a
    /// shader): its pages hear `onTransitionEnd` once it is over, as no
    /// transition coordinator tells when that is. Taken by the next
    /// `willShow`, which UIKit calls from `setViewControllers` for a stack
    /// on screen; one off screen leaves it to its next showing, whose end
    /// then comes as late.
    settles_in: Cell<f64>,
    /// Which page the change of screens `reconcile` just made brings to the
    /// top, and whether it pops: taken by the next `willShow`, as
    /// `settles_in`.
    change: RefCell<Option<TopChange>>,
}

/// A change of the page on top that the app made (`StackHost::reconcile`).
struct TopChange {
    /// The page on top from now on.
    arriving: Weak<UIViewController>,
    /// The page a pop takes off the top; `None` for a push or a replace,
    /// where the page that arrives was not in the stack before.
    popped: Option<Weak<UIViewController>>,
}

/// Shows the hidden bar of `nav` for the page an animated transition
/// brings in, where UIKit keeps the bar at rest; `false` when it does not
/// apply (the bar shows already, or no animated transition runs), for the
/// caller to show the bar UIKit's way.
///
/// UIKit's animated `setNavigationBarHidden(false, animated: true)` slides
/// the bar in at the top of the stack's view, but a stack that does not
/// start under the status bar keeps its bar lower at rest: 16 points down
/// in an iPhone page sheet with a grabber, 10 in an iPad stack below the
/// status bar. The page that arrives gets the safe area of the bar where it
/// slides in, so the page's content, and the bar with it, dropped by those
/// points as the transition ended (`didShow` lays the page out again for
/// that). Shown without
/// animation, UIKit puts the bar at its place at once; it slides in here
/// along the transition, from the side the page comes in from, as UIKit's
/// own does.
pub(crate) fn show_bar_along_transition(nav: &UINavigationController) -> bool {
    if !nav.isNavigationBarHidden() {
        return false;
    }
    let Some(coordinator) = nav.transitionCoordinator() else {
        return false;
    };
    let Some(view) = nav.viewIfLoaded() else {
        return false;
    };
    if !coordinator.isAnimated() || view.window().is_none() {
        return false;
    }
    // A push keeps the page that leaves on the stack.
    // SAFETY: UIKit's immutable key.
    let push =
        unsafe { coordinator.viewControllerForKey(UITransitionContextFromViewControllerKey) }
            .is_some_and(|from| {
                nav.viewControllers()
                    .iter()
                    .any(|c| std::ptr::eq::<UIViewController>(&*c, &*from))
            });
    let rtl =
        view.effectiveUserInterfaceLayoutDirection() == UIUserInterfaceLayoutDirection::RightToLeft;
    nav.setNavigationBarHidden_animated(false, false);
    // Laid out now, before the transition's animation starts: a pass while
    // it runs puts the bar at the top again.
    view.layoutIfNeeded();
    let bar = nav.navigationBar();
    let width = bar.bounds().size.width;
    // A push comes in from the trailing edge, a pop from the leading one.
    let dx = if push != rtl { width } else { -width };
    let rest = CATransform3D::new_translation(0.0, 0.0, 0.0);
    bar.layer()
        .setTransform(CATransform3D::new_translation(dx, 0.0, 0.0));
    let sliding = bar.clone();
    let along = RcBlock::new(
        move |_: NonNull<ProtocolObject<dyn UIViewControllerTransitionCoordinatorContext>>| {
            sliding.layer().setTransform(rest);
        },
    );
    // A cancelled transition runs the slide back; the page that stays then
    // hides the bar again (`willShow` comes for it once more).
    let settling = bar.clone();
    let done = RcBlock::new(
        move |_: NonNull<ProtocolObject<dyn UIViewControllerTransitionCoordinatorContext>>| {
            settling.layer().setTransform(rest);
        },
    );
    if !coordinator.animateAlongsideTransition_completion(Some(&along), Some(&done)) {
        bar.layer().setTransform(rest);
    }
    true
}

/// iOS 26's full-screen content pop gesture recognizer, when present.
fn content_back_swipe(nav: &UINavigationController) -> Option<Retained<UIGestureRecognizer>> {
    nav.respondsToSelector(objc2::sel!(interactiveContentPopGestureRecognizer))
        .then(|| nav.interactiveContentPopGestureRecognizer())
        .flatten()
}

/// The recognizers of `nav`'s swipe back: the screen edge's and, since
/// iOS 26, the content's, which can take an edge drag too.
pub(crate) fn back_swipes(nav: &UINavigationController) -> Vec<Retained<UIGestureRecognizer>> {
    nav.interactivePopGestureRecognizer()
        .into_iter()
        .chain(content_back_swipe(nav))
        .collect()
}

/// Whether a `panActivation` can recognize a mid-page drag in `back_dir`,
/// so iOS 26's content pop recognizer should wait for it to fail first.
/// Edge pans defer to back swipes instead; vertical-only pans and pans
/// locked to the opposite direction cannot take a back-swipe drag.
fn activation_competes_with_content_pop(
    a: nsh_core::PanActivation,
    back_dir: nsh_core::PanDirection,
) -> bool {
    if a.edge.is_some() {
        return false;
    }
    match a.way() {
        Some(way) => way == back_dir,
        None => a.axis() != Some(false),
    }
}

/// Whether `recognizer` is a stack's iOS 26 content pop recognizer and
/// `other` is a descendant view's horizontal pan that should win over a
/// mid-page swipe back.
fn content_pop_defers_to(
    recognizer: &UIGestureRecognizer,
    other: &UIGestureRecognizer,
    is_plain_horizontal_pan: impl FnOnce() -> bool,
) -> bool {
    if !other.isEnabled() {
        return false;
    }
    let (Some(nav_view), Some(other_view)) = (recognizer.view(), other.view()) else {
        return false;
    };
    if std::ptr::eq::<UIView>(&*nav_view, &*other_view) || !other_view.isDescendantOfView(&nav_view)
    {
        return false;
    }
    let Some(nav) =
        controller_of(&nav_view).and_then(|c| c.downcast::<UINavigationController>().ok())
    else {
        return false;
    };
    let is_content_pop = content_back_swipe(&nav)
        .is_some_and(|r| std::ptr::eq::<UIGestureRecognizer>(&*r, recognizer));
    if !is_content_pop {
        return false;
    }
    let back_dir = if nav_view.effectiveUserInterfaceLayoutDirection()
        == UIUserInterfaceLayoutDirection::RightToLeft
    {
        nsh_core::PanDirection::Left
    } else {
        nsh_core::PanDirection::Right
    };
    if let Some(pan) = other.downcast_ref::<crate::touch::ActivatedPan>() {
        return activation_competes_with_content_pop(pan.activation(), back_dir);
    }
    if let Some(gate) = other.downcast_ref::<crate::touch::PanGate>() {
        return activation_competes_with_content_pop(gate.activation(), back_dir);
    }
    is_plain_horizontal_pan()
}

/// Whether `other` is the swipe back of a stack `view` is in (or of a stack
/// around that one): an edge pan waits for it to fail, so a swipe that can
/// go back does, and the pan takes the swipes of a screen with nothing to
/// go back to.
pub(crate) fn is_back_swipe(view: &UIView, other: &UIGestureRecognizer) -> bool {
    let Some(controller) = controller_of(view) else {
        return false;
    };
    let mut nav = match controller.clone().downcast::<UINavigationController>() {
        Ok(nav) => Some(nav),
        Err(_) => controller.navigationController(),
    };
    while let Some(n) = nav {
        if back_swipes(&n)
            .iter()
            .any(|r| std::ptr::eq::<UIGestureRecognizer>(&**r, other))
        {
            return true;
        }
        nav = n.navigationController();
    }
    false
}

/// A drag that starts at the screen's edge belongs to the stack: the top
/// screen's scroll views wait for the back gesture to fail before they pan,
/// so a swipe at the edge goes back instead of scrolling the page. The
/// gesture fails at once for a drag that is not at the edge. Scroll views
/// mounted after the screen's last stack change get it with the next one.
fn defer_to_back_swipe(nav: &UINavigationController) {
    let Some(pop) = nav.interactivePopGestureRecognizer() else {
        return;
    };
    let Some(view) = nav.topViewController().and_then(|c| c.view()) else {
        return;
    };
    let mut pending = vec![view];
    while let Some(view) = pending.pop() {
        if let Some(scroll) = view.downcast_ref::<UIScrollView>() {
            scroll
                .panGestureRecognizer()
                .requireGestureRecognizerToFail(&pop);
        }
        pending.extend(view.subviews().iter());
    }
}

/// Gives every screen whose view UIKit left empty its parent's bounds.
///
/// UIKit sizes a pushed controller's view from the navigation view, which
/// is still empty when the stack mounts: autoresizing cannot grow a zero
/// size, so the view keeps an empty frame even once the navigation view
/// has one. The screen's content is not clipped, so it draws correctly,
/// but an empty view answers `pointInside:` with false, which ends
/// `hitTest:` there, and the accessibility snapshot UI tests read drops
/// the whole subtree under it: the screen is visible and nothing in it
/// can be touched or found.
fn size_screens(nav: &UINavigationController) {
    for controller in nav.viewControllers().iter() {
        if !controller.isViewLoaded() {
            continue;
        }
        let Some(view) = controller.view() else {
            continue;
        };
        let Some(parent) = view.superview() else {
            continue;
        };
        let size = view.bounds().size;
        let bounds = parent.bounds();
        if (size.width <= 0.0 || size.height <= 0.0)
            && bounds.size.width > 0.0
            && bounds.size.height > 0.0
        {
            view.setFrame(bounds);
        }
    }
}

/// Holds a screen's horizontal safe area to the part of it its stack covers.
///
/// A bar the device keeps along one side of the screen (the iPhone Duo's
/// vertical bar) is an inset of the window, and `UINavigationController`
/// hands that inset to the screens it shows without asking whether it still
/// reaches the bar: a stack laid out in a column that stops well short of it
/// passes the bar's whole width down as trailing safe area anyway. Content
/// stays where it belongs (the core lays it out from the insets the screen
/// reports, and a scroll view here adjusts nothing), but UIKit parks scroll
/// indicators that far in from the edge, and `safeAreaInsets()` reads that
/// wide inside the module.
///
/// What a screen is owed on a side is how much of the window's unsafe strip
/// there the stack's view really covers; a negative `additionalSafeAreaInsets`
/// takes the rest back. Both numbers come from the window and the stack's
/// frame, never from what a screen's safe area currently is. Recovering the
/// inset UIKit granted by subtracting the compensation already applied is the
/// tempting shortcut, and it cannot heal. UIKit floors a safe area at zero, so
/// once a compensation overshoots (the bar changes side and yesterday's value
/// stays behind) that subtraction hands the overshoot straight back, and every
/// later pass arrives at the same wrong number again. Taken from geometry and
/// written to both sides every time, it is idempotent, and leaves nothing
/// behind on the side the bar left. The stack's frame is its untransformed
/// place: a container's transform moves the picture of the stack, not the
/// part of the window it covers (see [`hold_safe_area`]).
fn clip_side_safe_area(nav: &UINavigationController) -> bool {
    let Some(view) = nav.viewIfLoaded() else {
        return false;
    };
    // Out of the window there is no bar to measure against; the layout pass
    // that follows the stack going back in works this out again.
    let Some(window) = view.window() else {
        return false;
    };
    let safe = window.safeAreaInsets();
    let bounds = window.bounds();
    let frame = match untransformed_place(&view) {
        Some((above, frame)) => above.convertRect_toView(frame, Some(&window)),
        None => view.convertRect_toView(view.bounds(), Some(&window)),
    };
    let (stack_min, stack_max) = (frame.min().x, frame.max().x);
    let covered = |min: CGFloat, max: CGFloat| (stack_max.min(max) - stack_min.max(min)).max(0.0);
    let left = covered(bounds.min().x, bounds.min().x + safe.left) - safe.left;
    let right = covered(bounds.max().x - safe.right, bounds.max().x) - safe.right;
    let mut wrote = false;
    for controller in nav.viewControllers().iter() {
        let current = controller.additionalSafeAreaInsets();
        if current.left == left && current.right == right {
            continue;
        }
        controller.setAdditionalSafeAreaInsets(UIEdgeInsets {
            left,
            right,
            ..current
        });
        wrote = true;
    }
    wrote
}

/// The superview of the outermost transformed layer between `view` (itself
/// included) and its window, with `view`'s bounds where they sit in it when
/// no transform applies; `None` when no layer on the way has a transform.
fn untransformed_place(view: &UIView) -> Option<(Retained<UIView>, CGRect)> {
    let size = view.bounds().size;
    let (mut x, mut y) = (0.0, 0.0);
    let mut place = None;
    let mut v = view.retain();
    while let Some(parent) = v.superview() {
        let layer = v.layer();
        let (center, bounds, anchor) = (v.center(), v.bounds(), layer.anchorPoint());
        // Where `view` sits in `parent`'s bounds, which a scroll view moves
        // by its offset: the rectangle is kept in those coordinates.
        x += center.x - bounds.size.width * anchor.x;
        y += center.y - bounds.size.height * anchor.y;
        if !layer.transform().is_identity() {
            place = Some((parent.clone(), CGRect::new(CGPoint::new(x, y), size)));
        }
        let offset = parent.bounds().origin;
        x -= offset.x;
        y -= offset.y;
        v = parent;
    }
    place
}

/// Keeps the safe area UIKit measures through a transform from falling short
/// of what the stack's untransformed place is owed.
///
/// UIKit measures a controller's safe area through the transforms around it,
/// on its own layout passes only: a pass while a container shows the stack
/// scaled or moved (a drawer that shrinks the page into a card) hands it the
/// insets of that picture, and they stay after the transform goes, since a
/// transform starts no pass. What the stack is owed comes from the safe area
/// of the view just above the outermost transform (the window's insets and
/// whatever a host or an outer stack adds there), against the stack's
/// untransformed place in that view; what falls short goes into the stack's
/// `additionalSafeAreaInsets`. Insets added inside the transformed views (a
/// host's tab bar when the host scales its tab controller) are measured by
/// UIKit in the same picture and stay as they are: nothing here takes away
/// from what UIKit granted. With no transform around, nothing is added.
fn hold_safe_area(nav: &UINavigationController) -> bool {
    let Some(view) = nav.viewIfLoaded() else {
        return false;
    };
    if view.window().is_none() {
        return false;
    }
    let current = nav.additionalSafeAreaInsets();
    let wanted = match untransformed_place(&view) {
        None => UIEdgeInsets {
            top: 0.0,
            left: 0.0,
            bottom: 0.0,
            right: 0.0,
        },
        Some((above, frame)) => {
            let (bounds, area) = (above.bounds(), above.safeAreaInsets());
            let safe = view.safeAreaInsets();
            // What is added is never negative, so UIKit's floor at zero
            // never cuts the sum: less what was added, the safe area is
            // exactly what UIKit granted.
            let short = |owed: CGFloat, safe: CGFloat, added: CGFloat| {
                (owed.max(0.0) - (safe - added)).max(0.0)
            };
            UIEdgeInsets {
                top: short(
                    bounds.min().y + area.top - frame.min().y,
                    safe.top,
                    current.top,
                ),
                left: short(
                    bounds.min().x + area.left - frame.min().x,
                    safe.left,
                    current.left,
                ),
                bottom: short(
                    frame.max().y - bounds.max().y + area.bottom,
                    safe.bottom,
                    current.bottom,
                ),
                right: short(
                    frame.max().x - bounds.max().x + area.right,
                    safe.right,
                    current.right,
                ),
            }
        }
    };
    let near = |a: CGFloat, b: CGFloat| (a - b).abs() < 0.01;
    if near(current.top, wanted.top)
        && near(current.left, wanted.left)
        && near(current.bottom, wanted.bottom)
        && near(current.right, wanted.right)
    {
        return false;
    }
    nav.setAdditionalSafeAreaInsets(wanted);
    true
}

/// Lays `nav` and its bar out for the stack's untransformed place.
///
/// UIKit lays a stack out through the transforms around it, so a pass while
/// a container shows the stack moved or scaled (a push drawer) places the
/// bar for that picture: a bar the device keeps along one side of the screen
/// (the iPhone Duo's vertical bar) goes to the side the picture is nearest,
/// over the page. A transform changing starts no pass, so the bar would stay
/// there after the transform goes. Here the transforms on the way to the
/// window are lifted for the pass, in a transaction that draws nothing in
/// between, and put back: the bar is placed where the stack really is, and
/// stays there while the transform moves the picture. The safe area
/// compensation ([`clip_side_safe_area`], [`hold_safe_area`]) is worked out
/// again in the same pass.
pub(crate) fn lay_out_in_place(nav: &UINavigationController) {
    let Some(view) = nav.viewIfLoaded() else {
        return;
    };
    if view.window().is_none() {
        return;
    }
    let mut lifted = Vec::new();
    let mut v = Some(view.retain());
    while let Some(view) = v {
        let layer = view.layer();
        let transform = layer.transform();
        if !transform.is_identity() {
            lifted.push((layer, transform));
        }
        v = view.superview();
    }
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    for (layer, _) in &lifted {
        layer.setTransform(CATransform3D::new_translation(0.0, 0.0, 0.0));
    }
    view.setNeedsLayout();
    nav.navigationBar().setNeedsLayout();
    view.layoutIfNeeded();
    for (layer, transform) in &lifted {
        layer.setTransform(*transform);
    }
    CATransaction::commit();
}

/// [`lay_out_in_place`] for a stack under a transform, after its header
/// changed there; without one, UIKit's own pass places the bar right.
pub(crate) fn lay_out_header_in_place(nav: &UINavigationController) {
    if nav
        .viewIfLoaded()
        .is_some_and(|v| untransformed_place(&v).is_some())
    {
        lay_out_in_place(nav);
    }
}

/// Gives the bar of `nav` the height of the large title its top screen asks
/// for, when UIKit left it lower and the screen's content rests at its top.
///
/// A stack laid out in the frame its first screen arrives shows that screen
/// with the bar at the height of an inline title (`sizeThatFits` already
/// gives the large title's): the screen's safe area and its scroll view's
/// offset follow that height, and UIKit then reads the content as scrolled
/// under a collapsed large title, which stays collapsed. Sized here, the
/// bar grows the safe area, UIKit keeps the scroll view at its top, and the
/// title shows large. Content the user scrolled keeps its collapsed title.
fn fit_large_title(nav: &UINavigationController) {
    let bar = nav.navigationBar();
    if nav.isNavigationBarHidden() || !bar.prefersLargeTitles() {
        return;
    }
    let Some(top) = nav.topViewController() else {
        return;
    };
    if top.navigationItem().largeTitleDisplayMode() != UINavigationItemLargeTitleDisplayMode::Always
    {
        return;
    }
    let scrolled = top
        .viewIfLoaded()
        .and_then(|view| content_scroll(&view, true))
        .is_some_and(|s| s.contentOffset().y > -s.adjustedContentInset().top + 0.5);
    let size = bar.frame().size;
    if !scrolled && bar.sizeThatFits(size).height > size.height {
        bar.sizeToFit();
    }
}

define_class!(
    /// A stack's navigation controller: the back button asks it before
    /// popping (`navigationBar:shouldPopItem:`), answered from `preventBack`.
    #[unsafe(super(UINavigationController, UIViewController, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = NavIvars]
    pub(crate) struct NavController;

    unsafe impl NSObjectProtocol for NavController {}

    impl NavController {
        /// The header's back button: a screen listening to `onBackPress`
        /// hears of it, and one with `popOnBack` false stays.
        #[unsafe(method(navigationBar:shouldPopItem:))]
        fn should_pop_item(&self, bar: &UINavigationBar, item: &UINavigationItem) -> bool {
            let ivars = self.ivars();
            // The app's own pops, and the end of an interactive swipe
            // (`popOnSwipe`, a transition already running), are no press.
            let press = !ivars.applying.get() && self.transitionCoordinator().is_none();
            let mut stay = false;
            if press
                && let Ok(m) = ivars.mounter.get(self.mtm()).try_borrow()
                && let Some(m) = m.as_ref()
                && let Some((screen, listens, prevent)) = m.stack_back_press(ivars.stack)
            {
                if listens {
                    m.dispatch(screen, EventKind::BackRequest);
                }
                stay = prevent;
            }
            if stay {
                false
            } else {
                // The page goes: its keyboard hides with the pop, as a
                // native back button's does, not once the page has left
                // the window.
                if press && let Some(view) = self.topViewController().and_then(|c| c.view()) {
                    view.endEditing(true);
                }
                // SAFETY: calling the superclass implementation.
                unsafe { msg_send![super(self), navigationBar: bar, shouldPopItem: item] }
            }
        }

        /// Whatever a layout pass left empty (a stack that grew after it
        /// mounted, a window that changed size) is sized here.
        #[unsafe(method(viewDidLayoutSubviews))]
        fn view_did_layout_subviews(&self) {
            // SAFETY: calling the superclass implementation.
            let _: () = unsafe { msg_send![super(self), viewDidLayoutSubviews] };
            size_screens(self);
            self.compensate_safe_area();
            // A column of a split (or its compact stack): the core lays the
            // column's pages out at the size the split gives it.
            let ivars = self.ivars();
            if let Ok(mut m) = ivars.mounter.get(self.mtm()).try_borrow_mut()
                && let Some(m) = m.as_mut()
            {
                m.split_column_laid_out(ivars.stack);
            }
        }

        /// A side bar arriving, leaving or changing side moves no view of
        /// the stack, so the screens' compensation is worked out here too.
        #[unsafe(method(viewSafeAreaInsetsDidChange))]
        fn view_safe_area_insets_did_change(&self) {
            // SAFETY: calling the superclass implementation.
            let _: () = unsafe { msg_send![super(self), viewSafeAreaInsetsDidChange] };
            self.compensate_safe_area();
        }
    }
);

impl NavController {
    /// Works out the screens' and the stack's safe area compensation
    /// ([`clip_side_safe_area`], [`hold_safe_area`]).
    ///
    /// Writing `additionalSafeAreaInsets` makes UIKit tell this controller
    /// of the change before the write returns, so this runs again inside
    /// itself. Each pass is worked out from geometry, so that inner run has
    /// nothing to add when UIKit reports the insets back as written; when it
    /// does not (a container's transform moving while the keyboard resizes
    /// the page, #5146), each run wrote again and they nested until the
    /// main thread's stack overflowed. The inner run is skipped. Skipping it
    /// alone could leave a value read mid-update in place until some later
    /// layout pass (a transform settling starts none), so once a write has
    /// returned the outer run works the compensation out again, a few times
    /// at most, until a pass writes nothing.
    fn compensate_safe_area(&self) {
        const PASSES: usize = 3;
        let compensating = &self.ivars().compensating;
        if compensating.replace(true) {
            return;
        }
        for _ in 0..PASSES {
            // Both run on every pass: `|`, not `||`.
            let wrote = clip_side_safe_area(self) | hold_safe_area(self);
            if !wrote {
                break;
            }
        }
        compensating.set(false);
    }

    fn new(mtm: MainThreadMarker, stack: NodeId, mounter: SharedMounter) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(NavIvars {
            stack,
            mounter,
            applying: Cell::new(false),
            compensating: Cell::new(false),
            settles_in: Cell::new(0.0),
            change: RefCell::new(None),
        });
        // SAFETY: UIViewController's designated initializer.
        unsafe {
            msg_send![super(this), initWithNibName: Option::<&NSString>::None, bundle: Option::<&NSObject>::None]
        }
    }
}

pub(crate) struct StackDelegateIvars {
    stack: NodeId,
    mounter: SharedMounter,
    /// An accepted gesture ended editing; return it if the same page wins.
    editor: RefCell<Option<Weak<UIView>>>,
    /// The page on top after the last transition (`didShow`): the one that
    /// leaves when the next shows a page below it.
    top: RefCell<Option<Weak<UIViewController>>>,
    /// The end of a change without UIKit's animation, waiting for its
    /// motion (`end_after`): the page, `closing`, and which wait it is.
    pending_end: RefCell<Option<(Retained<UIViewController>, bool, u64)>>,
    /// Counts the waits (`pending_end`'s and `coordinated_end`'s), so a
    /// wait whose end already went out finds another one pending (or none)
    /// and leaves it.
    ends: Cell<u64>,
    /// The end of a change with UIKit's animation, until its coordinator's
    /// completion or `didShow`, whichever comes first, sends it: the page,
    /// `closing`, and which wait it is (counted with `ends`).
    coordinated_end: RefCell<Option<(Retained<UIViewController>, bool, u64)>>,
}

define_class!(
    /// Follows the navigation controller of one stack: per-screen header
    /// visibility, swipe-back permission, and screens the user popped.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = StackDelegateIvars]
    pub(crate) struct StackDelegate;

    unsafe impl NSObjectProtocol for StackDelegate {}

    unsafe impl UINavigationControllerDelegate for StackDelegate {
        #[unsafe(method(navigationController:willShowViewController:animated:))]
        fn will_show(
            &self,
            nav: &UINavigationController,
            controller: &UIViewController,
            animated: bool,
        ) {
            // UIKit's own hook for this: it runs for pushes and pops, before
            // the transition starts, with a live `transitionCoordinator` — the
            // place a `UITabBarController` moves its bar from.
            update_bottom_bar(nav, BottomBarUpdate::AlongsideTransition);
            // Native tab accessories reconcile in the coordinator's completion.
            // A swipe back that the user cancels ends without `didShow`, so the
            // bar has to be put back where the stack now says it belongs once
            // the interaction ends (a completed one lands on the same value).
            if !nav
                .tabBarController()
                .is_some_and(|tabs| crate::tab_view::is_ours(&tabs))
                && let Some(coordinator) = nav.transitionCoordinator()
            {
                let nav = unsafe {
                    Retained::retain(
                        nav as *const UINavigationController as *mut UINavigationController,
                    )
                }
                .expect("the navigation controller lives");
                let block = RcBlock::new(
                    move |_context: NonNull<
                        ProtocolObject<dyn UIViewControllerTransitionCoordinatorContext>,
                    >| {
                        update_bottom_bar(&nav, BottomBarUpdate::AlongsideTransition);
                    },
                );
                coordinator.notifyWhenInteractionChangesUsingBlock(&block);
            }
            self.tell_transition(nav, controller);
            self.with_mounter(|m| m.stack_will_show(nav, controller, animated));
            self.fly_heroes(nav);
        }

        #[unsafe(method(navigationController:didShowViewController:animated:))]
        fn did_show(
            &self,
            nav: &UINavigationController,
            controller: Option<&UIViewController>,
            _animated: bool,
        ) {
            // UIKit passes nil for a stack laid out with no page: a column
            // of a split that expands, before its pages come back from the
            // compact stack. UIKit calls again once a page is shown.
            let Some(controller) = controller else {
                return;
            };
            if let Some(editor) = self.ivars().editor.borrow_mut().take()
                && let Some(editor) = editor.load()
                && let Some(view) = controller.view()
                && editor.isDescendantOfView(&view)
                && let Some(window) = editor.window()
                && first_responder(&window).is_none_or(|r| crate::keyboard::is_root_focus(&r))
            {
                // The swipe was cancelled. Another control's focus wins; the
                // surface root, which took the keys when the editor
                // resigned, is no control's focus.
                editor.becomeFirstResponder();
            }
            // An animated change of screens is deferred to a layout pass of
            // the navigation view, which puts the screen that arrives in the
            // hierarchy after `reconcile` has sized what was there: the one
            // it brought in is only reachable here.
            size_screens(nav);
            defer_to_back_swipe(nav);
            fit_large_title(nav);
            if let Some(screen) = controller.downcast_ref::<ScreenController>() {
                screen.ivars().resize_large_title.set(false);
            }
            // A bar that comes back with the transition (the screen that
            // left hid the header) is put at the top of a stack that starts
            // below the top of the window, above where UIKit keeps it at
            // rest, and nothing lays the screen out again once the
            // transition is over: this pass moves the bar to its place and
            // reports the header the screen's content starts below.
            if let Some(view) = controller.viewIfLoaded() {
                view.setNeedsLayout();
            }
            // UIKit may still expose the coordinator here, but the animation
            // is over. Reconcile the bar directly against the final stack.
            update_bottom_bar(nav, BottomBarUpdate::Settled);
            *self.ivars().top.borrow_mut() = Some(Weak::new(controller));
            // UIKit tells `didShow` before the coordinator's completion: the
            // end goes out first, as the page that left is reported popped
            // next and the app removes it then.
            self.end_shown(nav, controller);
            let stack = self.ivars().stack;
            self.with_mounter(|m| m.stack_did_show(stack));
            // UIKit installs its own pop delegate while loading the navigation
            // view. Restore ours after showing a screen so hidden headers and
            // iOS 26's content pop recognizer still use the mounted swipe-back
            // policy.
            for pop in back_swipes(nav) {
                pop.setDelegate(Some(ProtocolObject::from_ref(self)));
            }
        }
    }

    unsafe impl UIGestureRecognizerDelegate for StackDelegate {
        /// Swipe back: only with something to go back to, if the top
        /// screen allows it.
        #[unsafe(method(gestureRecognizerShouldBegin:))]
        fn should_begin(&self, recognizer: &UIGestureRecognizer) -> bool {
            let stack = self.ivars().stack;
            let mtm = self.mtm();
            let allowed = match self.ivars().mounter.get(mtm).try_borrow() {
                Ok(m) => m.as_ref().is_some_and(|m| m.stack_can_pop(stack)),
                Err(_) => false,
            };
            if allowed
                && let Some(view) = recognizer.view()
                && let Some(editor) = first_responder(&view)
            {
                // The outgoing view stays attached until the pop ends.
                // Resign now, after the permission/root/transition guards,
                // so the keyboard hides while the finger is still down.
                self.ivars()
                    .editor
                    .replace(Some(Weak::from_retained(&editor)));
                view.endEditing(true);
            }
            allowed
        }

        /// On iOS 26, `interactiveContentPopGestureRecognizer` begins from a
        /// mid-page drag after ~10pt. Replacing UIKit's default delegate with
        /// `StackDelegate` drops UIKit's yielding to descendant horizontal
        /// pans, so a view's `ActivatedPan` / `PanGate` with a larger
        /// `active_offset_x` (or plain horizontal pan) would lose the race
        /// and pop the page. Let descendant non-edge horizontal pans decide
        /// first while keeping the screen-edge `interactivePopGestureRecognizer`
        /// ahead of them.
        #[unsafe(method(gestureRecognizer:shouldRequireFailureOfGestureRecognizer:))]
        fn requires_failure_of(
            &self,
            recognizer: &UIGestureRecognizer,
            other: &UIGestureRecognizer,
        ) -> bool {
            let mtm = self.mtm();
            content_pop_defers_to(recognizer, other, || {
                self.ivars()
                    .mounter
                    .get(mtm)
                    .try_borrow()
                    .ok()
                    .is_some_and(|m| m.as_ref().is_some_and(|m| m.is_horizontal_plain_pan(other)))
            })
        }
    }
);

/// The target of a UIKit bar button (`ios={{ headerRightSystemItem }}`,
/// `ios={{ headerLeftSymbol }}`, ...): a press on it presses the screen's
/// `headerLeft` or `headerRight`, whose element the app listens to.
struct BarItemIvars {
    mounter: SharedMounter,
    /// The screen whose slot the button presses.
    screen: NodeId,
    /// The leading slot (`headerLeft`), else the trailing one.
    leading: bool,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = BarItemIvars]
    struct BarItemTarget;

    impl BarItemTarget {
        #[unsafe(method(nshPress:))]
        fn press(&self, _sender: Option<&NSObject>) {
            let ivars = self.ivars();
            if let Ok(mut m) = ivars.mounter.get(self.mtm()).try_borrow_mut()
                && let Some(m) = m.as_mut()
            {
                m.press_header(ivars.screen, ivars.leading);
            }
        }
    }
);

impl BarItemTarget {
    fn new(
        mtm: MainThreadMarker,
        screen: NodeId,
        leading: bool,
        mounter: SharedMounter,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(BarItemIvars {
            mounter,
            screen,
            leading,
        });
        // SAFETY: NSObject's designated initializer.
        unsafe { msg_send![super(this), init] }
    }
}

/// The target of an `ios.headerLeftItems` / `ios.headerRightItems` button
/// without a menu:
/// reports the root's `Menu` event with the item's press id. The id is a
/// [`Cell`] so a kept button can take the current binding's id without
/// rebuilding the `UIBarButtonItem`.
struct HeaderItemIvars {
    mounter: SharedMounter,
    press_id: Cell<u32>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = HeaderItemIvars]
    struct HeaderItemTarget;

    impl HeaderItemTarget {
        #[unsafe(method(nshPress:))]
        fn press(&self, _sender: Option<&NSObject>) {
            let ivars = self.ivars();
            let press_id = ivars.press_id.get();
            if press_id == 0 {
                return;
            }
            if let Ok(mut m) = ivars.mounter.get(self.mtm()).try_borrow_mut()
                && let Some(m) = m.as_mut()
            {
                m.menu_id_event(press_id, None);
            }
        }
    }
);

impl HeaderItemTarget {
    fn new(mtm: MainThreadMarker, press_id: u32, mounter: SharedMounter) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(HeaderItemIvars {
            mounter,
            press_id: Cell::new(press_id),
        });
        // SAFETY: NSObject's designated initializer.
        unsafe { msg_send![super(this), init] }
    }

    fn set_press_id(&self, press_id: u32) {
        self.ivars().press_id.set(press_id);
    }
}

/// What a UIKit bar button shows.
#[derive(Debug, Clone, PartialEq)]
enum BarButton {
    /// `headerLeftSystemItem` / `headerRightSystemItem`.
    System(HeaderSystemItem),
    /// `headerLeftSymbol` / `headerRightSymbol`: an SF Symbol's name.
    Symbol(Arc<str>),
}

/// A system bar button: what it shows, the button and its target.
type SystemBarItem = (
    BarButton,
    Retained<UIBarButtonItem>,
    Retained<BarItemTarget>,
);

/// `ios.headerLeftItems` / `ios.headerRightItems`: the description,
/// buttons and press targets kept while the buttons' identity stays (UIKit
/// holds targets weakly). Targets are one per button (`None` when it has a
/// menu), so a re-bind can refresh `press_id` by index. Rebuilding a bar
/// button flashes it, so menus, labels, `disabled` and press ids update in
/// place.
type ItemsBar = (
    Vec<HeaderItem>,
    Vec<Retained<UIBarButtonItem>>,
    Vec<Option<Retained<HeaderItemTarget>>>,
);

/// UIKit's bar button showing `kind`, pressing `target`; `None` for a
/// symbol name SF Symbols does not have.
fn make_bar_button(
    mtm: MainThreadMarker,
    kind: &BarButton,
    target: &BarItemTarget,
) -> Option<Retained<UIBarButtonItem>> {
    let action = Some(objc2::sel!(nshPress:));
    match kind {
        // SAFETY: UIKit's designated initializer of a system bar button;
        // the caller keeps the target as long as the button, and `nshPress:`
        // is the target's action.
        BarButton::System(item) => Some(unsafe {
            UIBarButtonItem::initWithBarButtonSystemItem_target_action(
                UIBarButtonItem::alloc(mtm),
                system_bar_item(*item),
                Some(target),
                action,
            )
        }),
        BarButton::Symbol(name) => {
            let image = UIImage::systemImageNamed(&NSString::from_str(name))?;
            // SAFETY: as above, with an image.
            Some(unsafe {
                UIBarButtonItem::initWithImage_style_target_action(
                    UIBarButtonItem::alloc(mtm),
                    Some(&image),
                    UIBarButtonItemStyle::Plain,
                    Some(target),
                    action,
                )
            })
        }
    }
}

/// An SF Symbol image, or `None` when the name is unknown.
fn system_image(name: &str) -> Option<Retained<UIImage>> {
    UIImage::systemImageNamed(&NSString::from_str(name))
}

/// Dispatches a menu / press id as the root's `Menu` event.
fn menu_select(
    mounter: &SharedMounter,
    mtm: MainThreadMarker,
    id: u32,
    lifetime: Option<Arc<MenuLifetime>>,
) {
    if id == 0 {
        return;
    }
    if let Ok(mut m) = mounter.get(mtm).try_borrow_mut()
        && let Some(m) = m.as_mut()
    {
        m.menu_id_event(id, lifetime);
    }
}

/// A `UIAction` for a [`MenuAction`].
fn make_menu_action(
    mtm: MainThreadMarker,
    action: &MenuAction,
    mounter: SharedMounter,
    lifetime: Option<Arc<MenuLifetime>>,
) -> Retained<UIAction> {
    let title = NSString::from_str(&action.label);
    // Prefer an SF Symbol; `icon` (an image source) is for desktop menus.
    let image = action.symbol.as_deref().and_then(system_image);
    let id = action.id;
    let handler = RcBlock::new(move |_: NonNull<UIAction>| {
        menu_select(&mounter, mtm, id, lifetime.clone());
    });
    // No UIKit identifier: the API lets an app reuse an action id in two
    // menus, and UIKit may drop or merge elements that share one. The
    // handler already carries the id.
    // SAFETY: UIKit copies the handler; the block stays while the action does.
    let item = unsafe {
        UIAction::actionWithTitle_image_identifier_handler(
            &title,
            image.as_deref(),
            None,
            (&*handler as *const block2::DynBlock<_>).cast_mut(),
            mtm,
        )
    };
    let mut attrs = UIMenuElementAttributes::empty();
    if !action.enabled {
        attrs |= UIMenuElementAttributes::Disabled;
    }
    if action.destructive {
        attrs |= UIMenuElementAttributes::Destructive;
    }
    item.setAttributes(attrs);
    item.setState(if action.checked == Some(true) {
        UIMenuElementState::On
    } else {
        UIMenuElementState::Off
    });
    item
}

/// Builds a `UIMenu` tree from [`MenuItem`]s.
fn make_menu(
    mtm: MainThreadMarker,
    items: &[MenuItem],
    mounter: &SharedMounter,
    lifetime: Option<&Arc<MenuLifetime>>,
) -> Retained<UIMenu> {
    let children = menu_children(mtm, items, mounter, lifetime, true);
    UIMenu::menuWithTitle_children(&NSString::from_str(""), &children, mtm)
}

/// One menu element from a non-separator [`MenuItem`].
fn menu_element(
    mtm: MainThreadMarker,
    entry: &MenuItem,
    mounter: &SharedMounter,
    lifetime: Option<&Arc<MenuLifetime>>,
    enabled: bool,
) -> Option<Retained<UIMenuElement>> {
    match entry {
        MenuItem::Separator => None,
        MenuItem::Action(action) => {
            let mut action = action.clone();
            if !enabled {
                action.enabled = false;
            }
            Some(Retained::into_super(make_menu_action(
                mtm,
                &action,
                mounter.clone(),
                lifetime.cloned(),
            )))
        }
        MenuItem::Submenu {
            label,
            enabled: submenu_enabled,
            items,
            icon: _,
            symbol,
            inline,
        } => {
            let child_enabled = enabled && *submenu_enabled;
            let nested = menu_children(mtm, items, mounter, lifetime, child_enabled);
            let image = symbol.as_deref().and_then(system_image);
            let options = if *inline {
                UIMenuOptions::DisplayInline
            } else {
                UIMenuOptions::empty()
            };
            let submenu = UIMenu::menuWithTitle_image_identifier_options_children(
                &NSString::from_str(label),
                image.as_deref(),
                None,
                options,
                &nested,
                mtm,
            );
            Some(Retained::into_super(submenu))
        }
    }
}

/// Menu children for a list of [`MenuItem`]s. Separators split the list into
/// consecutive inline `UIMenu` groups (UIKit draws separators between those);
/// with no separators the elements stay flat. A disabled submenu has no
/// enabled state of its own, so its children are disabled instead.
fn menu_children(
    mtm: MainThreadMarker,
    entries: &[MenuItem],
    mounter: &SharedMounter,
    lifetime: Option<&Arc<MenuLifetime>>,
    enabled: bool,
) -> Retained<NSArray<UIMenuElement>> {
    let has_separator = entries.iter().any(|e| matches!(e, MenuItem::Separator));
    if !has_separator {
        let children: Vec<_> = entries
            .iter()
            .filter_map(|entry| menu_element(mtm, entry, mounter, lifetime, enabled))
            .collect();
        return NSArray::from_retained_slice(&children);
    }
    let mut children: Vec<Retained<UIMenuElement>> = Vec::new();
    let mut group: Vec<Retained<UIMenuElement>> = Vec::new();
    let flush = |group: &mut Vec<Retained<UIMenuElement>>,
                 children: &mut Vec<Retained<UIMenuElement>>| {
        if group.is_empty() {
            return;
        }
        let elems = NSArray::from_retained_slice(group);
        let section = UIMenu::menuWithTitle_image_identifier_options_children(
            &NSString::from_str(""),
            None,
            None,
            UIMenuOptions::DisplayInline,
            &elems,
            mtm,
        );
        children.push(Retained::into_super(section));
        group.clear();
    };
    for entry in entries {
        match entry {
            MenuItem::Separator => flush(&mut group, &mut children),
            other => {
                if let Some(el) = menu_element(mtm, other, mounter, lifetime, enabled) {
                    group.push(el);
                }
            }
        }
    }
    flush(&mut group, &mut children);
    NSArray::from_retained_slice(&children)
}

/// A bar button from its content only (no menu, target or action yet);
/// `badge` picks a symbol's badge variant where bar buttons have no badge
/// of their own ([`header_symbol`]).
fn make_header_item_content(
    mtm: MainThreadMarker,
    content: &HeaderItemContent,
    fallback_title: &str,
    badge: Option<&str>,
    enabled: bool,
) -> Retained<UIBarButtonItem> {
    match content {
        // SAFETY: UIKit's designated initializer with no target yet; the
        // caller sets the menu or the target and action.
        HeaderItemContent::SystemItem(system) => unsafe {
            UIBarButtonItem::initWithBarButtonSystemItem_target_action(
                UIBarButtonItem::alloc(mtm),
                system_bar_item(*system),
                None,
                None,
            )
        },
        HeaderItemContent::Symbol(name) => match header_symbol(name, badge, enabled) {
            Some(image) => unsafe {
                UIBarButtonItem::initWithImage_style_target_action(
                    UIBarButtonItem::alloc(mtm),
                    Some(&image),
                    UIBarButtonItemStyle::Plain,
                    None,
                    None,
                )
            },
            None => unsafe {
                UIBarButtonItem::initWithTitle_style_target_action(
                    UIBarButtonItem::alloc(mtm),
                    Some(&NSString::from_str(fallback_title)),
                    UIBarButtonItemStyle::Plain,
                    None,
                    None,
                )
            },
        },
        HeaderItemContent::Label(title) => unsafe {
            UIBarButtonItem::initWithTitle_style_target_action(
                UIBarButtonItem::alloc(mtm),
                Some(&NSString::from_str(title)),
                UIBarButtonItemStyle::Plain,
                None,
                None,
            )
        },
        HeaderItemContent::SymbolTitle { symbol, title } => {
            let button = symbol_title_button(mtm);
            show_symbol_title(
                mtm,
                &button,
                header_symbol(symbol, badge, enabled).as_deref(),
                title,
            );
            UIBarButtonItem::initWithCustomView(UIBarButtonItem::alloc(mtm), &button)
        }
        _ => unsafe {
            UIBarButtonItem::initWithTitle_style_target_action(
                UIBarButtonItem::alloc(mtm),
                Some(&NSString::from_str(fallback_title)),
                UIBarButtonItemStyle::Plain,
                None,
                None,
            )
        },
    }
}

/// The system button standing in a bar button that shows an SF Symbol and
/// a title: a `UIBarButtonItem` with both shows only its image, so the item
/// takes this button as its custom view, which the bar places as it places
/// its own buttons.
fn symbol_title_button(mtm: MainThreadMarker) -> Retained<UIButton> {
    let config = UIButtonConfiguration::plainButtonConfiguration(mtm);
    UIButton::buttonWithConfiguration_primaryAction(&config, None)
}

/// Shows `image` (`title` alone without one: a name SF Symbols does not
/// have) and `title` on `button` ([`symbol_title_button`]).
fn show_symbol_title(
    mtm: MainThreadMarker,
    button: &UIButton,
    image: Option<&UIImage>,
    title: &str,
) {
    let config = button
        .configuration()
        .unwrap_or_else(|| UIButtonConfiguration::plainButtonConfiguration(mtm));
    config.setImage(image);
    config.setTitle(Some(&NSString::from_str(title)));
    // The gap UIKit leaves between a symbol and its label in a menu row.
    config.setImagePadding(4.0);
    button.setConfiguration(Some(&config));
}

/// The system button of a bar button that shows a symbol and a title.
fn custom_button(item: &UIBarButtonItem) -> Option<Retained<UIButton>> {
    item.customView()?.downcast::<UIButton>().ok()
}

/// Title / image, menu, label, enabled and press id on an existing bar
/// button (label and symbol content only: system items are rebuilt).
fn update_header_item(
    mtm: MainThreadMarker,
    item: &HeaderItem,
    button: &UIBarButtonItem,
    target: Option<&HeaderItemTarget>,
    mounter: &SharedMounter,
    words: &StateWords,
) {
    // What to show is the core's (`kept_button`, tested there); this applies it.
    let kept = nsh_core::element::header::kept_button(item);
    match kept.content {
        KeptContent::Title(title) => {
            button.setTitle(Some(&NSString::from_str(title)));
            button.setImage(None);
        }
        KeptContent::Symbol { name, fallback } => {
            match header_symbol(name, kept.badge, kept.enabled) {
                Some(image) => {
                    button.setImage(Some(&image));
                    button.setTitle(None);
                }
                None => {
                    button.setTitle(Some(&NSString::from_str(fallback)));
                    button.setImage(None);
                }
            }
        }
        KeptContent::SymbolTitle { name, title } => {
            if let Some(custom) = custom_button(button) {
                show_symbol_title(
                    mtm,
                    &custom,
                    header_symbol(name, kept.badge, kept.enabled).as_deref(),
                    title,
                );
            }
        }
        KeptContent::Unchanged => {}
    }
    let menu = item
        .menu
        .as_ref()
        .map(|menu| make_menu(mtm, menu, mounter, item.menu_lifetime.as_ref()));
    match custom_button(button) {
        Some(custom) => {
            custom.setShowsMenuAsPrimaryAction(menu.is_some());
            custom.setMenu(menu.as_deref());
            custom.setEnabled(kept.enabled);
        }
        None => button.setMenu(menu.as_deref()),
    }
    if let Some(target) = target {
        // The previous binding's handlers are gone; take this binding's id
        // (0 when `onPress` was removed).
        target.set_press_id(item.press_id);
    }
    button.setEnabled(kept.enabled);
    set_shares_background(button, kept.shares_background);
    set_badge(mtm, button, kept.badge, words);
    // `None` clears a label an earlier binding set.
    set_item_label(mtm, button, kept.label);
    set_item_id(button, item);
}

/// Whether `button` shares its glass background with its neighbors:
/// `sharesBackground` is iOS 26's, and earlier versions draw no such
/// background, so they skip it.
fn set_shares_background(button: &UIBarButtonItem, shares: bool) {
    if button.respondsToSelector(objc2::sel!(setSharesBackground:)) {
        button.setSharesBackground(shares);
    }
}

/// Whether bar buttons draw a badge of their own (iOS 26's
/// `UIBarButtonItemBadge` and `UIBarButtonItem.badge`).
fn bar_buttons_have_badges() -> bool {
    AnyClass::get(c"UIBarButtonItemBadge").is_some()
        && UIBarButtonItem::class().responds_to(objc2::sel!(setBadge:))
}

/// The system's badge on `button`: `""` a dot, other text as given (`None`
/// takes the one set before away). Earlier iOS versions have no such badge:
/// there [`header_symbol`] shows a symbol's badge variant instead.
///
/// VoiceOver reads a badge as the button's value: UIKit words a text badge
/// itself, but would read the dot's glyph, so a dot's value is the words
/// UIKit speaks for its own dot badge (`new_items`), in the language of the
/// app's text; any other badge clears it.
fn set_badge(
    mtm: MainThreadMarker,
    button: &UIBarButtonItem,
    badge: Option<&str>,
    words: &StateWords,
) {
    use objc2_ui_kit::NSObjectUIAccessibility;
    if !bar_buttons_have_badges() {
        return;
    }
    let value = (badge == Some("")).then(|| NSString::from_str(words.new_items));
    let badge = badge.map(|text| match text {
        "" => dot_badge(mtm),
        text => UIBarButtonItemBadge::badgeWithString(&NSString::from_str(text), mtm),
    });
    button.setBadge(badge.as_deref());
    button.setAccessibilityValue(value.as_deref(), mtm);
}

/// A badge with no text, as a tab's: UIKit's `indicatorBadge` is as large
/// as a one-digit badge whatever its font, but a badge with text is sized
/// to its text, so the dot is a small glyph in the badge's red on a clear
/// badge, in the place UIKit gives badges.
fn dot_badge(mtm: MainThreadMarker) -> Retained<UIBarButtonItemBadge> {
    let badge = UIBarButtonItemBadge::badgeWithString(&NSString::from_str(DOT_GLYPH), mtm);
    badge.setBackgroundColor(Some(&UIColor::clearColor()));
    badge.setForegroundColor(Some(&UIColor::systemRedColor()));
    badge.setFont(Some(&UIFont::systemFontOfSize(DOT_FONT_SIZE)));
    badge
}

/// The SF Symbol that draws `name` with a badge, for a badged symbol
/// button where bar buttons have no badge of their own (before iOS 26):
/// `.badge` goes before a trailing `.fill`, as SF Symbols names them
/// (`bell` → `bell.badge`, `bell.fill` → `bell.badge.fill`). The caller
/// keeps `name` when SF Symbols has no such symbol.
fn badge_symbol(name: &str) -> String {
    match name.strip_suffix(".fill") {
        Some(base) => format!("{base}.badge.fill"),
        None => format!("{name}.badge"),
    }
}

/// The SF Symbol `name` on a bar button with `badge`. Where bar buttons
/// draw no badge of their own (before iOS 26), a badged button shows the
/// symbol's badge variant (`bell.badge`; `name` itself when SF Symbols has
/// none), the badge in red and the rest in the tint. The bar draws its
/// buttons' images as templates, in one color, so the image keeps its own
/// colors, which a disabled button does not dim: there the variant is a
/// template like the other buttons, dimmed with its badge.
fn header_symbol(name: &str, badge: Option<&str>, enabled: bool) -> Option<Retained<UIImage>> {
    if badge.is_some()
        && !bar_buttons_have_badges()
        && let Some(image) = system_image(&badge_symbol(name))
    {
        if !enabled {
            return Some(image);
        }
        let colors =
            NSArray::from_retained_slice(&[UIColor::systemRedColor(), UIColor::tintColor()]);
        let palette = UIImageSymbolConfiguration::configurationWithPaletteColors(&colors);
        let image = image
            .imageByApplyingSymbolConfiguration(&palette)
            .unwrap_or(image);
        return Some(image.imageWithRenderingMode(UIImageRenderingMode::AlwaysOriginal));
    }
    system_image(name)
}

/// VoiceOver's label of a bar button, on the system button it shows when
/// it has one (what VoiceOver reads there; its title without a label).
fn set_item_label(mtm: MainThreadMarker, button: &UIBarButtonItem, label: Option<&str>) {
    use objc2_ui_kit::NSObjectUIAccessibility;
    let label = label.map(NSString::from_str);
    button.setAccessibilityLabel(label.as_deref(), mtm);
    if let Some(custom) = custom_button(button) {
        custom.setAccessibilityLabel(label.as_deref(), mtm);
    }
}

/// The button's accessibility identifier from the item's `key`, as a view's
/// `testID` is: what UI tests (a test's selector `id:<key>`) find it by.
fn set_item_id(button: &UIBarButtonItem, item: &HeaderItem) {
    if button.respondsToSelector(objc2::sel!(setIdentifier:)) {
        let transition = item.transition_id.as_deref().map(NSString::from_str);
        button.setIdentifier(transition.as_deref());
    }
    let id = item.key.as_deref().map(NSString::from_str);
    // SAFETY: UIBarButtonItem's `UIAccessibilityIdentification` setter, an
    // optional string.
    let _: () = unsafe { msg_send![button, setAccessibilityIdentifier: id.as_deref()] };
    if let Some(custom) = custom_button(button) {
        // SAFETY: UIView's `UIAccessibilityIdentification` setter, as above.
        let _: () = unsafe { msg_send![&*custom, setAccessibilityIdentifier: id.as_deref()] };
    }
}

/// One `ios.headerLeftItems` / `ios.headerRightItems` button.
fn make_header_item(
    mtm: MainThreadMarker,
    item: &HeaderItem,
    mounter: SharedMounter,
    targets: &mut Vec<Option<Retained<HeaderItemTarget>>>,
    words: &StateWords,
) -> Retained<UIBarButtonItem> {
    let fallback = item.label.as_deref().unwrap_or(match &item.content {
        HeaderItemContent::Label(t) => t.as_ref(),
        HeaderItemContent::Symbol(s) => s.as_ref(),
        _ => "",
    });
    let button = make_header_item_content(
        mtm,
        &item.content,
        fallback,
        item.badge.as_deref(),
        !item.disabled,
    );
    let custom = custom_button(&button);
    // On every button, as a later binding can give it a menu
    // (`update_header_item`).
    keep_item_order(&button);
    if let Some(custom) = &custom {
        keep_item_order(custom);
    }
    if let Some(menu) = &item.menu {
        let menu = make_menu(mtm, menu, &mounter, item.menu_lifetime.as_ref());
        match &custom {
            Some(custom) => {
                custom.setMenu(Some(&menu));
                custom.setShowsMenuAsPrimaryAction(true);
            }
            // With no primary action, a tap opens the menu (iOS 14+).
            None => button.setMenu(Some(&menu)),
        }
        targets.push(None);
    } else {
        let target = HeaderItemTarget::new(mtm, item.press_id, mounter);
        // SAFETY: UIKit holds the target weakly; the caller keeps it as long
        // as the button, and `nshPress:` is its action.
        unsafe {
            match &custom {
                Some(custom) => custom.addTarget_action_forControlEvents(
                    Some(&*target),
                    objc2::sel!(nshPress:),
                    UIControlEvents::PrimaryActionTriggered,
                ),
                None => {
                    button.setTarget(Some(&*target));
                    button.setAction(Some(objc2::sel!(nshPress:)));
                }
            }
        }
        targets.push(Some(target));
    }
    if let Some(custom) = &custom {
        custom.setEnabled(!item.disabled);
    }
    button.setEnabled(!item.disabled);
    set_shares_background(&button, item.shares_background);
    set_badge(mtm, &button, item.badge.as_deref(), words);
    if let Some(label) = item.label.as_deref() {
        set_item_label(mtm, &button, Some(label));
    }
    set_item_id(&button, item);
    button
}

/// The accessibility label of the first labelled view in `view` (itself
/// first): what VoiceOver reads for the bar button standing in for it.
fn first_label(view: &UIView) -> Option<Retained<NSString>> {
    // SAFETY: `accessibilityLabel` is UIView's (NSObject's informal
    // protocol), returning an optional string.
    let label: Option<Retained<NSString>> = unsafe { msg_send![view, accessibilityLabel] };
    if let Some(label) = label.filter(|l| l.length() > 0) {
        return Some(label);
    }
    view.subviews().iter().find_map(|v| first_label(&v))
}

/// UIKit's bar button of `item`.
fn system_bar_item(item: HeaderSystemItem) -> UIBarButtonSystemItem {
    match item {
        HeaderSystemItem::Add => UIBarButtonSystemItem::Add,
        HeaderSystemItem::Done => UIBarButtonSystemItem::Done,
        HeaderSystemItem::Close => UIBarButtonSystemItem::Close,
        HeaderSystemItem::Edit => UIBarButtonSystemItem::Edit,
        HeaderSystemItem::Compose => UIBarButtonSystemItem::Compose,
        HeaderSystemItem::Search => UIBarButtonSystemItem::Search,
        HeaderSystemItem::Share => UIBarButtonSystemItem::Action,
        HeaderSystemItem::Trash => UIBarButtonSystemItem::Trash,
        HeaderSystemItem::Save => UIBarButtonSystemItem::Save,
        HeaderSystemItem::Cancel => UIBarButtonSystemItem::Cancel,
    }
}

impl StackDelegate {
    fn new(mtm: MainThreadMarker, stack: NodeId, mounter: SharedMounter) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(StackDelegateIvars {
            stack,
            mounter,
            editor: RefCell::new(None),
            top: RefCell::new(None),
            pending_end: RefCell::new(None),
            ends: Cell::new(0),
            coordinated_end: RefCell::new(None),
        });
        // SAFETY: NSObject's designated initializer.
        unsafe { msg_send![super(this), init] }
    }

    /// `willShow`: the page that comes (a push) or goes (a pop, a swipe
    /// back starting) hears its transition start, then its end, or
    /// `onGestureCancel` when the user lets the swipe go and it stays. The
    /// events go out from the screen's own engine control: the mounter is
    /// busy while a batch sets the view controllers.
    ///
    /// What `willShow` sees differs by how the screens change, so the
    /// page and the moment of the end are not read off one state:
    /// - a change the app made is told by `reconcile` ([`TopChange`]): in
    ///   an animated `setViewControllers` that pops, `viewControllers`
    ///   still lists the page that leaves, in an order UIKit does not
    ///   promise (iOS 27 puts it below the page it reveals);
    /// - a pop the user makes has already taken the page that leaves out
    ///   of `viewControllers`;
    /// - a change without UIKit's animation (a fade, a shared-element
    ///   move, a shader) has no coordinator: its end comes once the
    ///   motion `reconcile` ran is over (`settles_in`);
    /// - a swipe the user lets go calls `willShow` again for the page
    ///   that stays, with the coordinator cancelled: the completion of
    ///   the first call already tells the cancel.
    fn tell_transition(&self, nav: &UINavigationController, controller: &UIViewController) {
        let (settles_in, change) = nav
            .downcast_ref::<NavController>()
            .map_or((0.0, None), |n| {
                let ivars = n.ivars();
                (ivars.settles_in.replace(0.0), ivars.change.take())
            });
        let same = |a: &UIViewController, b: &UIViewController| std::ptr::eq(a, b);
        let coordinator = nav.transitionCoordinator();
        if coordinator.as_ref().is_some_and(|c| c.isCancelled()) {
            return;
        }
        // Left by a change UIKit showed nothing for: not this one's.
        let change = change.filter(|c| c.arriving.load().is_some_and(|a| same(&a, controller)));
        let leaving = match change {
            Some(TopChange { popped: None, .. }) => None,
            Some(TopChange {
                popped: Some(popped),
                ..
            }) => match popped.load() {
                Some(popped) => Some(popped),
                // Already gone: no page is left to tell.
                None => return,
            },
            None => {
                let previous = self.ivars().top.borrow().as_ref().and_then(Weak::load);
                if previous.as_ref().is_some_and(|p| same(p, controller)) {
                    return;
                }
                let shown = nav.viewControllers();
                previous.filter(|p| !shown.iter().any(|s| same(&s, p)))
            }
        };
        let closing = leaving.is_some();
        let page = leaving.unwrap_or_else(|| controller.retain());
        // A change made before the motion of the last one was over: that
        // one ends now, before this one starts.
        self.flush_end();
        let unsent = self.ivars().coordinated_end.borrow_mut().take();
        if let Some((page, closing, _)) = unsent {
            screen_transition_event(&page, EventKind::TransitionEnd, closing);
        }
        screen_transition_event(&page, EventKind::TransitionStart, closing);
        let Some(coordinator) = coordinator else {
            self.end_after(page, closing, settles_in);
            return;
        };
        let wait = self.next_wait();
        *self.ivars().coordinated_end.borrow_mut() = Some((page.clone(), closing, wait));
        let delegate = Weak::from_retained(&self.retain());
        let ending = page.clone();
        let block = RcBlock::new(
            move |context: NonNull<
                ProtocolObject<dyn UIViewControllerTransitionCoordinatorContext>,
            >| {
                // A stack already gone has no page left to tell.
                let Some(delegate) = delegate.load() else {
                    return;
                };
                // Still this change's end, unless `didShow` (or the next
                // change) sent it.
                let unsent = delegate.take_coordinated_end(wait);
                // SAFETY: UIKit passes a live context to the completion.
                if unsafe { context.as_ref() }.isCancelled() {
                    screen_transition_event(&ending, EventKind::GestureCancel, closing);
                } else if unsent {
                    screen_transition_event(&ending, EventKind::TransitionEnd, closing);
                }
            },
        );
        if !coordinator.animateAlongsideTransition_completion(None, Some(&block)) {
            self.take_coordinated_end(wait);
            screen_transition_event(&page, EventKind::TransitionEnd, closing);
        }
    }

    /// A pop UIKit makes (the back swipe, the back button, not the app's)
    /// of a page with heroes ([`ScreenConfig::hero_links`]): they move into
    /// their sources along the transition ([`crate::hero`]), and the page's
    /// `Dismiss` tells the core so ([`crate::mount::Mounter::hero_flights`]).
    fn fly_heroes(&self, nav: &UINavigationController) {
        let Some(coordinator) = nav.transitionCoordinator() else {
            return;
        };
        // A cancelled swipe calls `willShow` again for the page that stays.
        if coordinator.isCancelled()
            || nav
                .downcast_ref::<NavController>()
                .is_some_and(|n| n.ivars().applying.get())
        {
            return;
        }
        // SAFETY: UIKit's immutable key.
        let Some(from) =
            (unsafe { coordinator.viewControllerForKey(UITransitionContextFromViewControllerKey) })
        else {
            return;
        };
        // A pop: the page that leaves is off the stack already.
        if nav
            .viewControllers()
            .iter()
            .any(|c| std::ptr::eq::<UIViewController>(&*c, &*from))
        {
            return;
        }
        let (Some(screen), Some(view)) =
            (from.downcast_ref::<ScreenController>(), from.viewIfLoaded())
        else {
            return;
        };
        let page = screen.screen_id();
        let mut heroes = None;
        self.with_mounter(|m| heroes = m.hero_flights(page));
        let Some(heroes) = heroes else {
            return;
        };
        let mtm = self.mtm();
        let mounter = self.ivars().mounter.clone();
        let landing = Rc::new(HeroLanding { mounter, page, mtm });
        if crate::hero::fly(&coordinator, &view, heroes, landing.clone(), mtm) {
            return;
        }
        // Too late to move along: the core moves them once the app takes
        // the page out.
        crate::hero::Landing::page_gone(&*landing, true);
    }

    /// `didShow`: the page of a change with UIKit's animation hears its end
    /// now if the change completed — the page that left is neither
    /// `controller` nor still in the stack, or the one that came is
    /// `controller`. A swipe the user lets go shows the page that stays
    /// again: its coordinator's completion tells the cancel.
    fn end_shown(&self, nav: &UINavigationController, controller: &UIViewController) {
        let completed = match self.ivars().coordinated_end.borrow().as_ref() {
            Some((page, true, _)) => {
                !std::ptr::eq::<UIViewController>(&**page, controller)
                    && !nav
                        .viewControllers()
                        .iter()
                        .any(|c| std::ptr::eq::<UIViewController>(&*c, &**page))
            }
            Some((page, false, _)) => std::ptr::eq::<UIViewController>(&**page, controller),
            None => false,
        };
        if !completed {
            return;
        }
        let pending = self.ivars().coordinated_end.borrow_mut().take();
        if let Some((page, closing, _)) = pending {
            screen_transition_event(&page, EventKind::TransitionEnd, closing);
        }
    }

    /// Takes the coordinated end still waiting if it is `wait`'s: whether
    /// it was.
    fn take_coordinated_end(&self, wait: u64) -> bool {
        let mut pending = self.ivars().coordinated_end.borrow_mut();
        let due = pending.as_ref().is_some_and(|p| p.2 == wait);
        if due {
            *pending = None;
        }
        due
    }

    /// The number of the next wait for an end.
    fn next_wait(&self) -> u64 {
        let wait = self.ivars().ends.get().wrapping_add(1);
        self.ivars().ends.set(wait);
        wait
    }

    /// Tells `page` that its transition ended, `seconds` from now (at once
    /// for a change without motion), unless another starts before:
    /// [`Self::flush_end`] then sends it first.
    fn end_after(&self, page: Retained<UIViewController>, closing: bool, seconds: f64) {
        if seconds <= 0.0 {
            screen_transition_event(&page, EventKind::TransitionEnd, closing);
            return;
        }
        let wait = self.next_wait();
        *self.ivars().pending_end.borrow_mut() = Some((page, closing, wait));
        let mtm = self.mtm();
        let delegate = MainThreadBound::new(Weak::from_retained(&self.retain()), mtm);
        let when = DispatchTime::NOW.time((seconds * 1e9) as i64);
        let scheduled = DispatchQueue::main().after(when, move || {
            let mtm = MainThreadMarker::new().expect("the main queue");
            let Some(delegate) = delegate.into_inner(mtm).load() else {
                return;
            };
            let due = delegate
                .ivars()
                .pending_end
                .borrow()
                .as_ref()
                .is_some_and(|p| p.2 == wait);
            if due {
                delegate.flush_end();
            }
        });
        if let Err(err) = scheduled {
            log::warn!("cannot wait for the end of a page transition: {err:?}");
            self.flush_end();
        }
    }

    /// Sends the end still waiting for its motion, if any.
    fn flush_end(&self) {
        let pending = self.ivars().pending_end.borrow_mut().take();
        if let Some((page, closing, _)) = pending {
            screen_transition_event(&page, EventKind::TransitionEnd, closing);
        }
    }

    fn with_mounter(&self, f: impl FnOnce(&mut crate::mount::Mounter)) {
        // Navigation callbacks can come while a batch is applied (setting
        // the view controllers): then the mounter catches up at its end.
        if let Ok(mut m) = self.ivars().mounter.get(self.mtm()).try_borrow_mut()
            && let Some(m) = m.as_mut()
        {
            f(m);
        }
    }
}

/// What the mounter says once the heroes of page `page` landed.
struct HeroLanding {
    mounter: SharedMounter,
    page: NodeId,
    mtm: MainThreadMarker,
}

impl crate::hero::Landing for HeroLanding {
    fn page_gone(&self, cancelled: bool) -> bool {
        let gone = match self.mounter.get(self.mtm).try_borrow() {
            Ok(m) => m
                .as_ref()
                .is_none_or(|m| m.heroes_landed(self.page, cancelled)),
            // Inside a batch: the page is still there for UIKit.
            Err(_) => false,
        };
        if cancelled {
            return gone;
        }
        // A pop that went through leaves no mark for a later one, also
        // when it sent no `Dismiss` to take it (the first page of a split's
        // column). Cleared after this turn: the `Dismiss` that UIKit's
        // `didShow` sends in the same turn takes it first, whichever of the
        // two UIKit calls first.
        let (mounter, page) = (self.mounter.clone(), self.page);
        DispatchQueue::main().exec_async(move || {
            let mtm = MainThreadMarker::new().expect("main queue");
            if let Ok(m) = mounter.get(mtm).try_borrow()
                && let Some(m) = m.as_ref()
            {
                m.heroes_landed(page, true);
            }
        });
        gone
    }

    fn refly_seconds(&self) -> f64 {
        FADE_SECONDS
    }
}

/// Tells the page of `controller` (when it is one) that its transition
/// started, ended or was cancelled (`kind`).
fn screen_transition_event(controller: &UIViewController, kind: EventKind, closing: bool) {
    if let Some(screen) = controller.downcast_ref::<ScreenController>() {
        let id = screen.ivars().id;
        screen.ivars().control.dispatch_event(
            id,
            kind,
            nsh_core::navigation::transition_payload(closing),
        );
    }
}

/// How long a `fade` or `shared` page cross-fades, in seconds.
const FADE_SECONDS: f64 = 0.25;

#[derive(Clone, Copy, PartialEq, Eq)]
enum StackParent {
    Detached,
    Surface,
    Split(NodeId),
    Tab(NodeId),
}

/// A navigation stack.
pub(crate) struct StackHost {
    /// Placed by the core; hosts the navigation controller's view.
    pub(crate) container: Retained<NshView>,
    pub(crate) nav: Retained<NavController>,
    _delegate: Retained<StackDelegate>,
    /// The screens, bottom to top, as the app has them.
    pub(crate) screens: Vec<NodeId>,
    /// Screens the user popped natively, until the app removes them.
    pub(crate) popped: Vec<NodeId>,
    /// The screens last given to the navigation controller (changes wait
    /// while a transition runs).
    pub(crate) applied: std::cell::RefCell<Vec<NodeId>>,
    parent: StackParent,
}

impl StackHost {
    pub(crate) fn new(mtm: MainThreadMarker, id: NodeId, mounter: SharedMounter) -> Self {
        let container = NshView::new(mtm);
        let nav = NavController::new(mtm, id, mounter.clone());
        let delegate = StackDelegate::new(mtm, id, mounter);
        // SAFETY: the delegate lives as long as the stack.
        unsafe { nav.setDelegate(Some(ProtocolObject::from_ref(&*delegate))) };
        keep_in_window(&nav.navigationBar());
        if let Some(view) = nav.view() {
            view.setAutoresizingMask(
                UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight,
            );
            view.setFrame(container.bounds());
            container.addSubview(&view);
        }
        // Loading the navigation view installs UIKit's gesture delegates.
        // Apply our permission delegate afterwards, to both recognizers:
        // on iOS 26 even an edge drag can use the content recognizer, whose
        // default delegate prevents popping with a hidden navigation bar.
        for pop in back_swipes(&nav) {
            pop.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        }
        Self {
            container,
            nav,
            _delegate: delegate,
            screens: Vec::new(),
            popped: Vec::new(),
            applied: Default::default(),
            parent: StackParent::Detached,
        }
    }

    /// Makes the navigation controller a child of the controller showing
    /// the stack (appearance callbacks, safe areas, rotation).
    pub(crate) fn contain(&mut self) {
        if self.parent != StackParent::Detached {
            return;
        }
        let Some(parent) = controller_of(&self.container) else {
            return;
        };
        // Off screen, the controller found may not be the one that shows
        // the stack yet; a dialog's is (its views are its own), and its
        // stack joins it before the dialog is presented, which happens
        // after its first screens are given, in the same batch.
        if self.container.window().is_none()
            && !parent.isKindOfClass(<ModalController as ClassType>::class())
        {
            return;
        }
        parent.addChildViewController(&self.nav);
        self.nav.didMoveToParentViewController(Some(&parent));
        self.parent = StackParent::Surface;
    }

    pub(crate) fn split(&self) -> Option<NodeId> {
        match self.parent {
            StackParent::Split(id) => Some(id),
            _ => None,
        }
    }

    pub(crate) fn join_split(&mut self, id: NodeId) {
        self.join(StackParent::Split(id));
    }

    pub(crate) fn leave_split(&mut self) {
        if self.split().is_some() {
            self.leave();
        }
    }

    pub(crate) fn join_tab(&mut self, id: NodeId) {
        self.join(StackParent::Tab(id));
    }

    pub(crate) fn leave_tab(&mut self, id: NodeId) {
        if self.parent == StackParent::Tab(id) {
            self.leave();
        }
    }

    fn join(&mut self, parent: StackParent) {
        if self.parent == parent {
            return;
        }
        // UIKit rejects adoption while the view is still in the surface hierarchy.
        if self.parent == StackParent::Surface {
            self.nav.willMoveToParentViewController(None);
        }
        if let Some(view) = self.nav.viewIfLoaded() {
            view.removeFromSuperview();
        }
        if self.parent == StackParent::Surface {
            self.nav.removeFromParentViewController();
        }
        self.parent = parent;
    }

    fn leave(&mut self) {
        let nav = &self.nav;
        nav.willMoveToParentViewController(None);
        if let Some(view) = nav.view() {
            view.removeFromSuperview();
            view.setFrame(self.container.bounds());
            self.container.addSubview(&view);
        }
        nav.removeFromParentViewController();
        self.parent = StackParent::Detached;
    }

    /// Empties the navigation controller without a transition (a collapsing
    /// split takes the screens into its compact stack, an expanding one
    /// gives them back to the columns): what it was given is forgotten, so
    /// nothing reads as popped.
    pub(crate) fn detach_screens(&self) {
        self.applied.borrow_mut().clear();
        if self.nav.viewControllers().count() == 0 {
            return;
        }
        let none: Retained<NSArray<UIViewController>> = NSArray::new();
        self.nav.ivars().applying.set(true);
        self.nav.setViewControllers_animated(&none, false);
        self.nav.ivars().applying.set(false);
    }

    /// Shows the app's screens: pushes, pops or replaces as needed.
    /// `leaving` is the transition of the screen on top until now.
    /// `shaders` are the `transitionShader`s of the screen that comes and of
    /// the one on top until now: through one, the screens change at once,
    /// after `before` was given the navigation controller's view, the
    /// shader and whether it pops, and answered whether it draws it (where
    /// it cannot, the screens change with their own motion). `motion` is
    /// how long, in seconds, the layout moves of the batch making the
    /// change run: a shared-element page's transition lasts as long as its
    /// heroes move.
    pub(crate) fn reconcile(
        &self,
        screens: &[(NodeId, Retained<ScreenController>, ScreenAnimation)],
        leaving: Option<ScreenAnimation>,
        shaders: (Option<&NavShader>, Option<&NavShader>),
        motion: f64,
        before: impl FnOnce(&UIView, &NavShader, bool) -> bool,
    ) {
        let desired: Vec<Retained<UIViewController>> = screens
            .iter()
            .map(|(_, c, _)| Retained::into_super(c.clone()))
            .collect();
        let current = self.nav.viewControllers();
        let same = current.count() == desired.len()
            && desired
                .iter()
                .zip(current.iter())
                .all(|(a, b)| std::ptr::eq::<UIViewController>(&**a, &*b));
        if same {
            return;
        }
        let top_changed = match (current.lastObject(), desired.last()) {
            (Some(a), Some(b)) => !std::ptr::eq::<UIViewController>(&*a, &**b),
            _ => true,
        };
        // The animation of the screen that appears (push) or leaves (pop).
        let pushing = desired.len() >= current.count();
        let animation = if pushing {
            screens.last().map(|s| s.2)
        } else {
            leaving
        }
        .unwrap_or_default();
        // A page cross-fades around its shared elements.
        let fades = matches!(animation, ScreenAnimation::Fade | ScreenAnimation::Shared);
        let shader = if pushing { shaders.0 } else { shaders.1 }
            .filter(|_| top_changed && current.count() > 0);
        let through = match (shader, self.nav.view()) {
            (Some(shader), Some(view)) => before(&view, shader, !pushing),
            _ => false,
        };
        // UIKit's own push or pop.
        let slides = matches!(animation, ScreenAnimation::Default | ScreenAnimation::Slide);
        let animated = !through && top_changed && current.count() > 0 && slides;
        // Without UIKit's animation no coordinator says when the change is
        // over: the pages hear its end after the motion run here.
        let settles_in = match shader {
            Some(shader) if through => shader.duration.as_secs_f64(),
            _ if top_changed && current.count() > 0 && fades => {
                if animation == ScreenAnimation::Shared {
                    FADE_SECONDS.max(motion)
                } else {
                    FADE_SECONDS
                }
            }
            _ => 0.0,
        };
        self.nav.ivars().settles_in.set(settles_in);
        // A change below the top leaves the last one's to the `willShow` that
        // is still to come: UIKit may call it in a later layout pass.
        if top_changed {
            let change = current
                .lastObject()
                .zip(desired.last())
                .map(|(old, new)| TopChange {
                    arriving: Weak::from_retained(new),
                    popped: current
                        .iter()
                        .any(|c| std::ptr::eq::<UIViewController>(&*c, &**new))
                        .then(|| Weak::from_retained(&old)),
                });
            self.nav.ivars().change.replace(change);
        }
        if !through && top_changed && current.count() > 0 && fades {
            let fade = CATransition::new();
            fade.setDuration(FADE_SECONDS);
            if let Some(view) = self.nav.view() {
                view.layer().addAnimation_forKey(&fade, None);
            }
        }
        // The page on top leaves (a pop, a replace): its keyboard hides with
        // the transition.
        if top_changed
            && let Some(top) = current.lastObject()
            && !desired
                .iter()
                .any(|c| std::ptr::eq::<UIViewController>(&**c, &*top))
            && let Some(view) = top.view()
        {
            view.endEditing(true);
        }
        let array = NSArray::from_retained_slice(&desired);
        *self.applied.borrow_mut() = screens.iter().map(|(id, _, _)| *id).collect();
        self.nav.ivars().applying.set(true);
        self.nav.setViewControllers_animated(&array, animated);
        self.nav.ivars().applying.set(false);

        // A stack whose size is settled is never laid out again for the
        // screens it is given, so nothing would size a screen UIKit left
        // empty until something unrelated (a rotation, a change of
        // appearance) forces a layout pass.
        size_screens(&self.nav);
        defer_to_back_swipe(&self.nav);
    }

    /// Puts the bar where this stack says it goes, if it is the stack on
    /// screen and no transition is running: a page can turn
    /// `hidesBottomBarWhenPushed` on while it is already shown, and nothing was
    /// pushed or popped for `reconcile` to follow.
    pub(crate) fn sync_bottom_bar(&self) {
        let Some(view) = self.nav.view() else {
            return;
        };
        if view.window().is_none() || view.isHidden() || self.nav.transitionCoordinator().is_some()
        {
            return;
        }
        update_bottom_bar(&self.nav, BottomBarUpdate::Settled);
    }
}

/// A retained tab can be hidden at any enclosing container.
fn ancestors_visible(view: &UIView) -> bool {
    if view.isHidden() {
        return false;
    }
    let mut ancestor = view.superview();
    while let Some(view) = ancestor {
        if view.isHidden() {
            return false;
        }
        ancestor = view.superview();
    }
    true
}

/// Whether the bar belongs off screen: UIKit's own rule for
/// `hidesBottomBarWhenPushed` — the bar stays hidden while **any** screen of
/// the stack asks for it, until that screen is popped (Apple: "the bottom bar
/// remains hidden until the view controller is popped from the stack").
pub(crate) fn bottom_bar_hidden(nav: &UINavigationController) -> bool {
    match crate::split::bar_role(nav) {
        // An expanded split's columns show side by side: a page of any of
        // them keeps the bar off screen, as a page of one stack does.
        crate::split::BarRole::Shown { shown, .. } => shown.iter().any(|nav| hides_bar(nav)),
        _ => hides_bar(nav),
    }
}

/// Whether a screen of `nav` asks for the bar off screen.
fn hides_bar(nav: &UINavigationController) -> bool {
    let controllers = nav.viewControllers();
    controllers.iter().any(|controller| {
        // SAFETY: asking UIKit for the property it defines for every screen.
        let hides: bool = unsafe { msg_send![&*controller, hidesBottomBarWhenPushed] };
        hides
    })
}

/// Slides the app's system tab bars out (`hiding`) or back in, in the
/// running transition's animation: same duration, same curve, one step with
/// the page. Nothing is unmounted, so the bar is never rebuilt.
///
/// Called from `navigationController:willShowViewController:animated:` — the
/// hook UIKit runs for both pushes and pops, before the transition starts —
/// which is where a `UITabBarController` moves its own bar from — and from
/// `sync_bottom_bar` for a stack that did not move. The app owns its
/// independent `hidden` prop throughout both paths.
fn update_bottom_bar(nav: &UINavigationController, update: BottomBarUpdate) {
    if let Some(tabs) = nav
        .tabBarController()
        .filter(|tabs| crate::tab_view::is_ours(tabs))
    {
        crate::tab_view::update_navigation(tabs, nav, update);
        return;
    }
    let Some(view) = nav.view() else {
        return;
    };
    // NSH hides the stack's container (or a retained tab's ancestor), not
    // UINavigationController's own view. Apply this guard to transitions as
    // well as option syncs, so background stacks never control the shared bar.
    if view.window().is_none() || !ancestors_visible(&view) {
        return;
    }
    let parent = match crate::split::bar_role(nav) {
        crate::split::BarRole::Stack => match view.superview() {
            Some(parent) => parent,
            None => return,
        },
        // A split's navigation controller is in the split's own views: the
        // bar is looked for from where the split is, as from a stack there.
        crate::split::BarRole::Shown { place, .. } => place,
        // Its pages show in another of the split's, which moves the bar.
        crate::split::BarRole::Idle => return,
    };
    // The bar is a component's view, nested in the container the component
    // system puts it in: look through the siblings' subtrees for it.
    fn collect_tab_bars(view: &UIView, depth: usize, out: &mut Vec<Retained<UIView>>) {
        if depth == 0 || view.isHidden() {
            return;
        }
        for sub in view.subviews().iter() {
            // SAFETY: asking UIKit for the class of a subview.
            let is_bar: bool =
                unsafe { msg_send![&*sub, isKindOfClass: objc2_ui_kit::UITabBar::class()] };
            if is_bar {
                // Our bar hides itself once a push has moved it out of sight
                // (`nshSetBottomHidden:`), so a hidden one is still the bar
                // the pop has to bring back. A hidden container still rules
                // it out (checked above at each level).
                // SAFETY: asking a view whether it is ours.
                let ours: bool =
                    unsafe { msg_send![&*sub, respondsToSelector: sel!(nshSetBottomHidden:)] };
                if ours || !sub.isHidden() {
                    out.push(sub.clone());
                }
            } else if !sub.isHidden() {
                collect_tab_bars(&sub, depth - 1, out);
            }
        }
    }
    // The bar is not a direct sibling of the nav view: both sit in the
    // component containers of the app's root view, so walk up until an
    // ancestor holds one.
    let mut bars: Vec<Retained<UIView>> = Vec::new();
    let mut ancestor = Some(parent.clone());
    for _ in 0..6 {
        let Some(view) = ancestor else { break };
        collect_tab_bars(&view, 4, &mut bars);
        if !bars.is_empty() {
            break;
        }
        ancestor = view.superview();
    }
    if bars.is_empty() {
        return;
    }
    let hiding = bottom_bar_hidden(nav);
    // The bar moves itself (`nshSetBottomHidden:`): its own layout sets the
    // frame on every pass, so a transform set from here would be undone by
    // the next one whenever a screen below it changes size.
    let bars = Rc::new(bars);
    let apply = Rc::new(move || {
        // A retained tab may have been hidden since the coordinator queued us.
        if view.window().is_none() || !ancestors_visible(&view) {
            return;
        }
        for bar in bars.iter() {
            // SAFETY: asking a view whether it is ours before messaging it.
            let ours: bool =
                unsafe { msg_send![&**bar, respondsToSelector: sel!(nshSetBottomHidden:)] };
            if ours {
                let _: () = unsafe { msg_send![&**bar, nshSetBottomHidden: hiding] };
            }
        }
    });
    update.apply(
        || {
            let Some(coordinator) = nav.transitionCoordinator() else {
                return false;
            };
            let apply = apply.clone();
            let block = RcBlock::new(
                move |_context: NonNull<
                    ProtocolObject<dyn UIViewControllerTransitionCoordinatorContext>,
                >| {
                    apply();
                },
            );
            coordinator.animateAlongsideTransition_completion(Some(&block), None)
        },
        || apply(),
    );
}

/// One screen.
pub(crate) struct ScreenHost {
    pub(crate) controller: Retained<ScreenController>,
    /// The UIKit bar buttons standing in for `headerLeft` and `headerRight`
    /// (`ios={{ headerLeftSystemItem }}`, `ios={{ headerRightSymbol }}`,
    /// ...), made once per look and kept while it stays, with their targets
    /// (UIKit keeps a bar button's target weakly).
    left_system: RefCell<Option<SystemBarItem>>,
    right_system: RefCell<Option<SystemBarItem>>,
    /// `ios.headerLeftItems` / `ios.headerRightItems`: rebuilt when the
    /// buttons change ([`same_buttons`]), updated in place otherwise.
    left_items: RefCell<Option<ItemsBar>>,
    right_items: RefCell<Option<ItemsBar>>,
    /// The screen's root view, placed by the core.
    pub(crate) view: Retained<NshView>,
    pub(crate) config: ScreenConfig,
    /// A pop UIKit makes of this page moves its heroes
    /// ([`crate::mount::Mounter::hero_flights`]): its `Dismiss` comes after
    /// the core is told so.
    pub(crate) heroes_flying: Cell<bool>,
}

impl ScreenHost {
    pub(crate) fn new(mtm: MainThreadMarker, id: NodeId, control: EngineControl) -> Self {
        let controller = ScreenController::new(mtm, id, control);
        let view = NshView::new(mtm);
        if let Some(root) = controller.view() {
            root.setBackgroundColor(Some(&UIColor::systemBackgroundColor()));
            root.addSubview(&view);
        }
        Self {
            controller,
            view,
            config: ScreenConfig::default(),
            heroes_flying: Cell::new(false),
            left_system: RefCell::new(None),
            right_system: RefCell::new(None),
            left_items: RefCell::new(None),
            right_items: RefCell::new(None),
        }
    }

    /// Applies the header options; `item` returns the view of a header item.
    /// The bar is UIKit's: a `header` slot (`header_view`, the whole bar
    /// where NSH draws it) is never placed, so it stays out of sight.
    pub(crate) fn apply_header(
        &self,
        item: impl Fn(NodeId) -> Option<Retained<UIView>>,
        press: Option<SharedMounter>,
        words: &StateWords,
    ) {
        let mtm = self.controller.mtm();
        let c = &self.config;
        let nav_item = self.controller.navigationItem();
        nav_item.setTitle(c.title.as_deref().map(NSString::from_str).as_deref());
        let title_view = c.title_view.and_then(&item);
        nav_item.setTitleView(title_view.as_deref());
        let custom = |id: Option<NodeId>| {
            id.and_then(&item)
                .map(|v| UIBarButtonItem::initWithCustomView(UIBarButtonItem::alloc(mtm), &v))
        };
        // UIKit's own button in place of the app's view, pressing that view
        // (none without one). The same look keeps its button: rebuilding it
        // on every header change would flash it.
        let system = |leading: bool,
                      kept: &RefCell<Option<SystemBarItem>>,
                      slot: Option<NodeId>,
                      kind: Option<BarButton>| {
            let (Some(kind), Some(slot), Some(mounter)) = (kind, slot, press.clone()) else {
                kept.borrow_mut().take();
                return None;
            };
            let mut kept = kept.borrow_mut();
            if kept.as_ref().is_none_or(|(k, ..)| *k != kind) {
                let target = BarItemTarget::new(mtm, self.controller.screen_id(), leading, mounter);
                *kept = make_bar_button(mtm, &kind, &target).map(|b| (kind, b, target));
            }
            let (_, button, _) = kept.as_ref()?;
            // VoiceOver reads the app's label of the view it stands in for.
            let label = item(slot).and_then(|v| first_label(&v));
            {
                use objc2_ui_kit::NSObjectUIAccessibility;
                button.setAccessibilityLabel(label.as_deref(), mtm);
            }
            Some(button.clone())
        };
        let look = |item: Option<HeaderSystemItem>, symbol: &Option<Arc<str>>| {
            item.map(BarButton::System)
                .or_else(|| symbol.clone().map(BarButton::Symbol))
        };
        // `headerLeftItems` / `headerRightItems` (non-empty) win over the
        // single system / symbol button and leave the slot's view out of
        // the bar.
        let items = |kept: &RefCell<Option<ItemsBar>>, items: &[HeaderItem]| {
            let mut kept = kept.borrow_mut();
            // Rebuild only when the buttons themselves change; a menu's
            // `checked` state would otherwise flash the bar on every choice.
            let rebuild = kept
                .as_ref()
                .is_none_or(|(cached, ..)| !same_buttons(cached, items));
            if rebuild {
                if let Some(mounter) = press.clone() {
                    let mut targets = Vec::new();
                    let buttons: Vec<_> = items
                        .iter()
                        .map(|item| {
                            make_header_item(mtm, item, mounter.clone(), &mut targets, words)
                        })
                        .collect();
                    *kept = Some((items.to_vec(), buttons, targets));
                } else {
                    *kept = None;
                }
            } else if let Some((cached, buttons, targets)) = kept.as_mut()
                && cached.as_slice() != items
            {
                if let Some(mounter) = press.clone() {
                    for (item, (button, target)) in
                        items.iter().zip(buttons.iter().zip(targets.iter()))
                    {
                        update_header_item(mtm, item, button, target.as_deref(), &mounter, words);
                    }
                }
                *cached = items.to_vec();
            }
            kept.as_ref()
                .map(|(_, buttons, _)| NSArray::from_retained_slice(buttons))
        };
        if !c.left_items.is_empty() {
            self.left_system.borrow_mut().take();
            let array = items(&self.left_items, &c.left_items);
            nav_item.setLeftBarButtonItems(array.as_deref());
        } else {
            self.left_items.borrow_mut().take();
            let left = system(
                true,
                &self.left_system,
                c.left,
                look(c.left_system_item, &c.left_symbol),
            )
            .or_else(|| custom(c.left));
            // The whole list, as for the trailing slot below.
            let left: Vec<Retained<UIBarButtonItem>> = left.into_iter().collect();
            nav_item.setLeftBarButtonItems(Some(&NSArray::from_retained_slice(&left)));
        }
        nav_item.setLeftItemsSupplementBackButton(true);
        if !c.right_items.is_empty() {
            self.right_system.borrow_mut().take();
            let array = items(&self.right_items, &c.right_items);
            nav_item.setRightBarButtonItems(array.as_deref());
        } else {
            self.right_items.borrow_mut().take();
            let right = system(
                false,
                &self.right_system,
                c.right,
                look(c.right_system_item, &c.right_symbol),
            )
            .or_else(|| custom(c.right));
            // The whole list, not `setRightBarButtonItem:`: given nil, that
            // clears only the first of the `headerRightItems` a page made
            // again (a region's page, the same screen) had, and the others
            // stay with their menus.
            let right: Vec<Retained<UIBarButtonItem>> = right.into_iter().collect();
            nav_item.setRightBarButtonItems(Some(&NSArray::from_retained_slice(&right)));
        }
        nav_item.setHidesBackButton(!c.back_visible);
        nav_item.setBackButtonTitle(c.back_title.as_deref().map(NSString::from_str).as_deref());
        nav_item.setLargeTitleDisplayMode(if c.large_title {
            UINavigationItemLargeTitleDisplayMode::Always
        } else {
            UINavigationItemLargeTitleDisplayMode::Never
        });
        let appearances = header_appearances(mtm, c);
        let (standard, scroll_edge) = match &appearances {
            Some((standard, scroll_edge)) => (Some(&**standard), Some(&**scroll_edge)),
            None => (None, None),
        };
        nav_item.setStandardAppearance(standard);
        nav_item.setScrollEdgeAppearance(scroll_edge);
        nav_item.setCompactAppearance(standard);
        // The bar of the screen on top, too (Catalyst does not always take
        // the item's appearance).
        if let Some(nav) = self.controller.navigationController()
            && nav
                .topViewController()
                .is_some_and(|top| std::ptr::eq::<UIViewController>(&*top, &**self.controller))
        {
            style_bar(&nav.navigationBar(), c);
        }
        let padded = if c.header_transparent || c.large_title {
            0.0
        } else {
            c.header_height.0
        };
        let ivars = self.controller.ivars();
        ivars.padded.set(padded);
        ivars
            .measure
            .set(c.header_visible && !c.header_transparent && !c.large_title);
        ivars
            .follow_scroll
            .set(c.large_title || (c.header_transparent && c.header_background_on_scroll));
        ivars.header_hidden.set(!c.header_visible);
        let on_top = self.controller.navigationController().is_some_and(|nav| {
            nav.topViewController()
                .is_some_and(|top| std::ptr::eq::<UIViewController>(&*top, &**self.controller))
        });
        if let Some(was) = ivars.large_title.replace(Some(c.large_title))
            && was != c.large_title
            && on_top
        {
            ivars.resize_large_title.set(true);
        }
        // After `measure`: the safe area the bar changes reports the header.
        self.controller.follow_header();
        self.controller.report_insets();
        self.controller.follow_content_scroll();
    }
}

/// Keeps `bar` in the window with the iPad style: in Mac Catalyst's Mac
/// idiom UIKit otherwise moves a navigation bar's contents into the window's
/// toolbar (the back button next to the traffic lights), where the title,
/// the header's colors and the core's layout do not apply.
impl ScreenHost {
    /// UIKit's own `hidesBottomBarWhenPushed`, so
    /// `navigationController:willShowViewController:` reads the page's choice
    /// the way it would inside a `UITabBarController`. Set as soon as the
    /// screen's options arrive — before the push that shows it.
    pub(crate) fn set_hides_bottom_bar(&self, hides: bool) {
        // SAFETY: UIKit's property on the controller this screen wraps.
        let _: () = unsafe { msg_send![&*self.controller, setHidesBottomBarWhenPushed: hides] };
    }

    /// `ios={{ zoomTransition }}`: the page zooms from and back into
    /// `source` (UIKit's `.zoom`, iOS 18+, with its interactive swipe back
    /// and pinch), or moves with its animation without one. Before the
    /// push that shows it: the navigation controller reads it then, and
    /// again on the way back.
    pub(crate) fn set_zoom_source(&self, source: Option<&UIView>) {
        // `preferredTransition` is iOS 18+ (nsh supports iOS 15).
        if !self
            .controller
            .respondsToSelector(objc2::sel!(setPreferredTransition:))
        {
            return;
        }
        let Some(source) = source else {
            self.controller.setPreferredTransition(None);
            return;
        };
        // Weak: the page below may let the view go (a list recycling its
        // cell); UIKit then zooms from the page's center.
        let source = objc2::rc::Weak::from(source);
        type Context = objc2_ui_kit::UIZoomTransitionSourceViewProviderContext;
        let provider = block2::RcBlock::new(move |context: NonNull<Context>| -> *mut UIView {
            // SAFETY: UIKit supplies a live context for the duration of this callback.
            let context = unsafe { context.as_ref() };
            source
                .load()
                .and_then(visible_zoom_source)
                .filter(|view| {
                    context
                        .sourceViewController(view.mtm())
                        .viewIfLoaded()
                        .is_some_and(|root| view.isDescendantOfView(&root))
                })
                .map_or(std::ptr::null_mut(), Retained::autorelease_return)
        });
        // SAFETY: the block returns a view or null, as UIKit expects.
        let transition = unsafe {
            objc2_ui_kit::UIViewControllerTransition::zoomWithOptions_sourceViewProvider(
                None, &provider,
            )
        };
        self.controller.setPreferredTransition(Some(&transition));
    }
}

pub(crate) fn keep_in_window(bar: &UINavigationBar) {
    // `preferredBehavioralStyle` is iOS 16+ (nsh supports iOS 15, where
    // bars always stay in the window).
    if bar.respondsToSelector(objc2::sel!(setPreferredBehavioralStyle:)) {
        bar.setPreferredBehavioralStyle(UIBehavioralStyle::Pad);
    }
}

/// The header's appearances from the screen's options (`None`: UIKit's):
/// the standard one (also the compact one), and the one while the content
/// rests at its top (the scroll edge), clear for a transparent header that
/// shows its background only on scroll.
fn header_appearances(
    mtm: MainThreadMarker,
    c: &ScreenConfig,
) -> Option<(
    Retained<UINavigationBarAppearance>,
    Retained<UINavigationBarAppearance>,
)> {
    if c.background_color.is_none()
        && c.title_color.is_none()
        && !c.header_transparent
        && c.header_shadow_visible
    {
        return None;
    }
    let on_scroll = c.header_transparent && c.header_background_on_scroll;
    let standard = header_appearance(mtm, c, c.header_transparent && !on_scroll);
    let scroll_edge = if on_scroll {
        header_appearance(mtm, c, true)
    } else {
        standard.clone()
    };
    Some((standard, scroll_edge))
}

/// One appearance of the header: `transparent`, or its background color,
/// else UIKit's default background.
fn header_appearance(
    mtm: MainThreadMarker,
    c: &ScreenConfig,
    transparent: bool,
) -> Retained<UINavigationBarAppearance> {
    let appearance = UINavigationBarAppearance::new(mtm);
    if transparent {
        appearance.configureWithTransparentBackground();
    } else if let Some(bg) = c.background_color {
        appearance.configureWithOpaqueBackground();
        appearance.setBackgroundColor(Some(&ui_color(bg)));
    } else {
        appearance.configureWithDefaultBackground();
    }
    if !c.header_shadow_visible {
        // The configured backgrounds come with UIKit's hairline (the shadow
        // image is nil after `configureWith…`): no color, no line.
        appearance.setShadowColor(None);
    }
    if let Some(color) = c.title_color {
        let attributes = objc2_foundation::NSDictionary::from_retained_objects(
            // SAFETY: an immutable UIKit constant.
            &[unsafe { NSForegroundColorAttributeName }],
            &[Retained::into_super(Retained::into_super(ui_color(color)))],
        );
        // SAFETY: a valid title attributes dictionary.
        unsafe {
            appearance.setTitleTextAttributes(&attributes);
            appearance.setLargeTitleTextAttributes(&attributes);
        }
    }
    appearance
}

/// Styles a stack's navigation bar for the screen it shows: the screen's
/// navigation item carries the same appearance, but Mac Catalyst does not
/// always apply it, so the bar gets it as well.
pub(crate) fn style_bar(bar: &UINavigationBar, c: &ScreenConfig) {
    let mtm = bar.mtm();
    bar.setPrefersLargeTitles(c.large_title);
    let tint = c.tint_color.map(ui_color);
    // SAFETY: a plain setter; `None` restores the default tint.
    unsafe { bar.setTintColor(tint.as_deref()) };
    match header_appearances(mtm, c) {
        Some((standard, scroll_edge)) => {
            bar.setStandardAppearance(&standard);
            bar.setScrollEdgeAppearance(Some(&scroll_edge));
            bar.setCompactAppearance(Some(&standard));
        }
        None => {
            let appearance = UINavigationBarAppearance::new(mtm);
            bar.setStandardAppearance(&appearance);
            bar.setScrollEdgeAppearance(None);
            bar.setCompactAppearance(None);
        }
    }
}

/// One modal.
pub(crate) struct ModalHost {
    pub(crate) controller: Retained<ModalController>,
    /// The modal's root view, placed by the core.
    pub(crate) view: Retained<NshView>,
    pub(crate) config: ModalConfig,
    pub(crate) presented: bool,
    /// Taken along by the dismissal of a modal under it while the app
    /// still showed it: presented again once that one is gone, or, hidden
    /// meanwhile, reported closed then.
    taken: bool,
}

impl ModalHost {
    pub(crate) fn new(mtm: MainThreadMarker, id: NodeId, control: EngineControl) -> Self {
        let controller = ModalController::new(mtm, id, control);
        let view = NshView::new(mtm);
        if let Some(root) = controller.view() {
            root.setAccessibilityViewIsModal(true, mtm);
            root.addSubview(&view);
        }
        Self {
            controller,
            view,
            config: ModalConfig::default(),
            presented: false,
            taken: false,
        }
    }

    /// Whether presenting it (`shown`) or dismissing it changes what shows.
    pub(crate) fn changes(&self, shown: bool) -> bool {
        let closed = self.controller.ivars().closed.get();
        if shown {
            !self.presented || closed
        } else {
            self.presented && !closed
        }
    }

    /// The modals presented over this one, the lowest first: they go when
    /// it is dismissed (through its presenter, which dismisses everything
    /// above).
    pub(crate) fn modals_above(&self) -> Vec<NodeId> {
        let mut above = Vec::new();
        let mut next = self.controller.presentedViewController();
        while let Some(c) = next {
            if let Some(modal) = c.downcast_ref::<ModalController>() {
                above.push(modal.ivars().id);
            }
            next = c.presentedViewController();
        }
        above
    }

    /// How many controllers present this one, down to the window's (0
    /// when it is not presented): a lower modal is dismissed first, and
    /// takes the ones above it.
    pub(crate) fn depth(&self) -> usize {
        let mut depth = 0;
        let mut next = self.controller.presentingViewController();
        while let Some(c) = next {
            depth += 1;
            next = c.presentingViewController();
        }
        depth
    }

    /// Dismissed with a modal under it, which takes it along: no longer
    /// presented, and not reported as closed by the user when it goes.
    /// Whether it was showing (one the user closed is already leaving, and
    /// reported).
    pub(crate) fn dismissed_under(&mut self) -> bool {
        if !self.presented || self.controller.ivars().closed.get() {
            return false;
        }
        self.presented = false;
        self.taken = true;
        self.controller.ivars().dismissing.set(true);
        if let Some(view) = self.controller.view() {
            view.endEditing(true);
        }
        true
    }

    /// Hidden by the app after a dismissal under it took it along
    /// ([`ModalHost::dismissed_under`]): `Some(true)` when it is gone
    /// already, `Some(false)` while that dismissal runs; `None` when it was
    /// not taken.
    pub(crate) fn hidden_after_taken(&mut self) -> Option<bool> {
        if !std::mem::take(&mut self.taken) {
            return None;
        }
        Some(self.gone())
    }

    /// Out of the presentation (dismissed, or never presented).
    pub(crate) fn gone(&self) -> bool {
        self.controller.presentingViewController().is_none()
    }

    /// Presents the modal over the controller showing `from` (at once
    /// when `at_once`: a shader draws its coming). The caller checks
    /// [`transition_over`] first. A modal taken along by a dismissal under
    /// it comes again as it came the first time: `Show` is reported again
    /// and a sheet opens at its first detent.
    pub(crate) fn present(&mut self, from: &UIView, at_once: bool) {
        if self.presented && !self.controller.ivars().closed.get() {
            return;
        }
        self.taken = false;
        self.controller.ivars().closed.set(false);
        self.controller.ivars().dismissing.set(false);
        // Kept under system UI last time it went (`hold_under_system_ui`).
        if let Some(view) = self.controller.view() {
            view.setUserInteractionEnabled(true);
        }
        let Some(mut presenter) = controller_of(from) else {
            return log::warn!("cannot present a modal: no view controller shows the app");
        };
        while let Some(next) = presenter.presentedViewController() {
            presenter = next;
        }
        let c = &self.config;
        let controller = &self.controller;
        controller
            .ivars()
            .orientations
            .set(crate::system::orientation_mask(c.orientations));
        controller.set_flags(c);
        // Full screen, the modal has no look of its own: the app's popup
        // and backdrop show over what is behind. Sheets are the system's.
        let sheet = c.presentation != ModalPresentation::FullScreen;
        controller.ivars().is_sheet.set(sheet);
        controller.setModalPresentationStyle(match c.presentation {
            ModalPresentation::FullScreen => UIModalPresentationStyle::OverFullScreen,
            ModalPresentation::PageSheet => UIModalPresentationStyle::PageSheet,
            ModalPresentation::FormSheet => UIModalPresentationStyle::FormSheet,
        });
        // Catalyst's Mac idiom shows sheets as macOS sheets at a default
        // size that may not fit the window: fit them to it.
        if sheet
            && objc2_ui_kit::UIDevice::currentDevice(from.mtm()).userInterfaceIdiom()
                == objc2_ui_kit::UIUserInterfaceIdiom::Mac
            && let Some(window) = from.window()
        {
            let size = window.bounds().size;
            controller.setPreferredContentSize(objc2_core_foundation::CGSize::new(
                size.width,
                (size.height - 60.0).max(0.0),
            ));
        }
        controller.setModalTransitionStyle(match c.animation {
            ModalAnimation::Fade => UIModalTransitionStyle::CrossDissolve,
            _ => UIModalTransitionStyle::CoverVertical,
        });
        controller.ivars().return_focus.set(voice_over_focus());
        controller.install_zoom(!at_once && c.animation != ModalAnimation::None, sheet);
        if let Some(view) = controller.view() {
            let color = if sheet {
                UIColor::systemBackgroundColor()
            } else {
                UIColor::clearColor()
            };
            view.setBackgroundColor(Some(&color));
        }
        if let Some(p) = controller.presentationController() {
            // SAFETY: the controller is its own delegate and outlives the
            // presentation.
            unsafe { p.setDelegate(Some(ProtocolObject::from_ref(&**controller))) };
        }
        // Its detents and grabber, set before it is presented, as UIKit
        // asks.
        if let Some(window) = from.window() {
            controller.ivars().screen.set(window.bounds().size.height);
        }
        controller.apply_sheet(c, None);
        controller.sync_accessibility_modal();
        // Presented outside the surface: the app's appearance is set on
        // it too.
        controller.setOverrideUserInterfaceStyle(crate::system::appearance());
        // Its container (a sheet's glass) is styled again once shown: UIKit
        // makes the views of the presentation as it runs.
        let shown = controller.clone();
        let done = RcBlock::new(move || {
            crate::system::style_presented(&shown, crate::system::appearance());
            if !shown.ivars().dismissing.get()
                && !shown.ivars().closed.get()
                && shown.presentedViewController().is_none()
            {
                screen_changed(None);
            }
        });
        presenter.presentViewController_animated_completion(
            controller,
            c.animation != ModalAnimation::None && !at_once,
            Some(&done),
        );
        crate::system::style_presented(controller, crate::system::appearance());
        self.presented = true;
    }

    /// Applies `config` (the close flags and the sheet's detents also
    /// while presented).
    pub(crate) fn configure(
        &mut self,
        config: ModalConfig,
        source: Option<&UIView>,
        alignment: Option<(Retained<CALayer>, Retained<CALayer>)>,
    ) {
        self.controller
            .ivars()
            .zoom_layers
            .replace(alignment.map(|(a, b)| (Weak::from(a), Weak::from(b))));
        self.controller
            .ivars()
            .zoom_source
            .replace(source.map(Weak::from).unwrap_or_default());
        self.controller.set_flags(&config);
        if self.presented && !self.controller.ivars().closed.get() {
            self.controller.apply_sheet(&config, Some(&self.config));
        }
        self.config = config;
    }

    pub(crate) fn freeze_zoom_alignment(&self) {
        self.controller.freeze_zoom_alignment();
    }

    /// Dismisses the modal (at once when `at_once`: a shader draws its
    /// going), once no transition runs where it is; `done` runs when it is
    /// gone.
    pub(crate) fn dismiss(&mut self, at_once: bool, done: impl Fn() + 'static) {
        if !self.presented {
            return;
        }
        self.presented = false;
        // UIKit can deliver viewDidDisappear: after the app has already
        // hidden a modal in response to Escape, especially if it waited.
        self.controller.ivars().dismissing.set(true);
        if self.controller.ivars().closed.replace(false) {
            return;
        }
        // Its keyboard hides with it.
        if let Some(view) = self.controller.view() {
            view.endEditing(true);
        }
        let animated = self.config.animation != ModalAnimation::None && !at_once;
        let closing_view = if animated {
            self.controller.hold_zoom_content()
        } else {
            None
        };
        let block = block2::RcBlock::new(move || {
            if let Some(view) = &closing_view {
                view.removeFromSuperview();
            }
            done();
        });
        // Through the presenter: a modal that presents another one (a sheet
        // over it) would otherwise only dismiss that one, and stay on
        // screen with its content already gone (closing a sheet and its
        // modal together). The presenter dismisses this modal and every
        // controller above it.
        dismiss_settled(self.controller.clone(), animated, block, false);
    }
}

/// The controller in a transition (being presented or dismissed) where
/// `controller` is: its presenter, itself or one above it. UIKit refuses a
/// dismissal through the presenter while one runs ("while a presentation
/// or dismiss is in progress") and never calls its completion.
fn transition_at(controller: &UIViewController) -> Option<Retained<UIViewController>> {
    let moving = |c: &UIViewController| {
        (c.isBeingPresented() || c.isBeingDismissed()) && c.transitionCoordinator().is_some()
    };
    if let Some(presenter) = controller.presentingViewController()
        && moving(&presenter)
    {
        return Some(presenter);
    }
    let mut next = Some(controller.retain());
    while let Some(c) = next {
        if moving(&c) {
            return Some(c);
        }
        next = c.presentedViewController();
    }
    None
}

/// Dismisses `controller` through its presenter, once no transition runs
/// where it is ([`transition_at`]; meanwhile it is `deferred`); `waited`
/// after such a wait, when it may have left meanwhile (with a dismissal
/// under it, or by the user's swipe): then only `done` runs.
fn dismiss_settled(
    controller: Retained<ModalController>,
    animated: bool,
    done: RcBlock<dyn Fn()>,
    waited: bool,
) {
    if let Some(moving) = transition_at(&controller)
        && let Some(coordinator) = moving.transitionCoordinator()
    {
        let pending = Rc::new(Cell::new(Some((controller.clone(), done.clone()))));
        let on_completion = pending.clone();
        let wait = RcBlock::new(
            move |_: NonNull<ProtocolObject<dyn UIViewControllerTransitionCoordinatorContext>>| {
                let Some((controller, done)) = on_completion.take() else {
                    return;
                };
                let mtm = controller.mtm();
                let bound = MainThreadBound::new((controller, done), mtm);
                // The main queue's next turn: the transition is over by
                // then.
                DispatchQueue::main().exec_async(move || {
                    let mtm = MainThreadMarker::new().expect("the main queue");
                    let (controller, done) = bound.into_inner(mtm);
                    controller.ivars().deferred.set(false);
                    dismiss_settled(controller, animated, done, true);
                });
            },
        );
        // UIKit can call the completion even when it returns false.
        if coordinator.animateAlongsideTransition_completion(None, Some(&wait))
            || pending.take().is_none()
        {
            controller.ivars().deferred.set(true);
            return;
        }
    }
    if system_ui_over(&controller) {
        return hold_under_system_ui(controller, animated, done);
    }
    controller.keep_behind_focus();
    let dismissed = controller.clone();
    let done = RcBlock::new(move || {
        dismissed.restore_focus();
        done.call(());
    });
    match controller.presentingViewController() {
        Some(presenter) => {
            presenter.dismissViewControllerAnimated_completion(animated, Some(&done))
        }
        None if waited => done.call(()),
        None => controller.dismissViewControllerAnimated_completion(animated, Some(&done)),
    }
}

/// Whether system UI, and only that, is presented over `controller`: an
/// alert, a picker, a share sheet or what else is not one of NSH's modals
/// (those over it are dismissed with it, and come back if the app still
/// shows them).
fn system_ui_over(controller: &UIViewController) -> bool {
    let mut next = controller.presentedViewController();
    let mut any = false;
    while let Some(c) = next {
        if c.isKindOfClass(ModalController::class()) {
            return false;
        }
        any = true;
        next = c.presentedViewController();
    }
    any
}

/// How often a modal kept under system UI looks whether it closed, in
/// milliseconds.
const HELD_LOOK_MS: u64 = 250;

/// Keeps `controller` presented, its content gone and taking no touches,
/// until the system UI over it closes, then dismisses it. Dismissed through
/// its presenter now, it would take that UI along, and UIKit tells no one:
/// an alert's actions, a picker's delegate, a share sheet's completion
/// never run, and what the app awaits never settles. That happens when the
/// app shows system UI as it closes a modal: over a sheet drawn by the app,
/// whose motion out ends after the UI came, or over a modal the app closes
/// on a later turn. The modal's close is reported once it is gone, as
/// always.
fn hold_under_system_ui(
    controller: Retained<ModalController>,
    animated: bool,
    done: RcBlock<dyn Fn()>,
) {
    controller.ivars().held.set(true);
    if let Some(view) = controller.view() {
        view.setUserInteractionEnabled(false);
    }
    let mtm = controller.mtm();
    let bound = MainThreadBound::new((controller, done), mtm);
    let when = DispatchTime::NOW.time((HELD_LOOK_MS * 1_000_000) as i64);
    let scheduled = DispatchQueue::main().after(when, move || {
        let mtm = MainThreadMarker::new().expect("the main queue");
        let (controller, done) = bound.into_inner(mtm);
        if system_ui_over(&controller) {
            return hold_under_system_ui(controller, animated, done);
        }
        controller.ivars().held.set(false);
        dismiss_settled(controller, animated, done, true);
    });
    if let Err(err) = scheduled {
        log::warn!("cannot wait for the system UI over a modal: {err:?}");
    }
}

/// The navigation bars showing in `view`'s subtree, in drawing order (the
/// front one last).
#[cfg(feature = "dev")]
fn bars(view: &UIView, out: &mut Vec<Retained<UIView>>) {
    if view.isHidden() || view.alpha() < 0.01 {
        return;
    }
    if view.isKindOfClass(<UINavigationBar as objc2::ClassType>::class()) {
        out.push(objc2::Message::retain(view));
    }
    for sub in view.subviews().iter() {
        bars(&sub, out);
    }
}

/// Whether `view`'s class name has `part` in it (UIKit's private views are
/// found by what they are).
#[cfg(feature = "dev")]
pub(crate) fn class_named(view: &UIView, part: &str) -> bool {
    view.class().name().to_string_lossy().contains(part)
}

/// The back button a user taps in the front header shown in `root` (a
/// window, a sheet's view): the navigation bar's (UIKit draws it, so it is
/// found by what it is).
#[cfg(feature = "dev")]
pub(crate) fn back_button(root: &UIView) -> Option<Retained<UIView>> {
    // A showing bar button that carries the back chevron's mask (the bar
    // keeps a page's it left, hidden, for a while).
    fn back(view: &UIView) -> Option<Retained<UIView>> {
        if view.isHidden() || view.alpha() < 0.01 {
            return None;
        }
        let subviews = view.subviews();
        if class_named(view, "ButtonBarButton")
            && subviews.iter().any(|v| class_named(&v, "BackButton"))
        {
            return Some(objc2::Message::retain(view));
        }
        subviews.iter().find_map(|v| back(&v))
    }
    let mut found = Vec::new();
    bars(root, &mut found);
    // The front one: the last drawn.
    found.iter().rev().find_map(|bar| back(bar))
}

/// What names a bar button to a test: its identifier (the item's `key`) or
/// its accessibility label.
#[cfg(feature = "dev")]
pub(crate) enum BarName<'a> {
    Id(&'a str),
    Label(&'a str),
}

/// The button a user taps for the bar button `name` names in the front
/// header that has one over `window` (UIKit draws it for the item, which
/// carries the name).
#[cfg(feature = "dev")]
pub(crate) fn bar_button(
    window: &objc2_ui_kit::UIWindow,
    name: &BarName<'_>,
) -> Option<Retained<UIView>> {
    fn text(object: &AnyObject, getter: objc2::runtime::Sel) -> Option<String> {
        // SAFETY: an optional-string getter (`accessibilityIdentifier`,
        // `accessibilityLabel`) the object answers, checked first.
        unsafe {
            let answers: bool = msg_send![object, respondsToSelector: getter];
            if !answers {
                return None;
            }
            let text: Option<Retained<NSString>> =
                objc2::msg_send![object, performSelector: getter];
            text.map(|t| t.to_string())
        }
    }
    fn named(object: &AnyObject, name: &BarName<'_>) -> bool {
        match name {
            BarName::Id(id) => {
                text(object, objc2::sel!(accessibilityIdentifier)).as_deref() == Some(*id)
            }
            BarName::Label(label) => {
                text(object, objc2::sel!(accessibilityLabel)).is_some_and(|l| l.trim() == *label)
                    || text(object, objc2::sel!(title)).is_some_and(|l| l.trim() == *label)
            }
        }
    }
    // A showing view in the bar that carries the name itself.
    fn view_named(view: &UIView, name: &BarName<'_>) -> Option<Retained<UIView>> {
        if view.isHidden() || view.alpha() < 0.01 {
            return None;
        }
        if class_named(view, "ButtonBarButton") && named(view, name) {
            return Some(objc2::Message::retain(view));
        }
        view.subviews().iter().find_map(|v| view_named(&v, name))
    }
    let mut found = Vec::new();
    bars(window, &mut found);
    found.iter().rev().find_map(|bar| {
        let bar = bar.downcast_ref::<UINavigationBar>()?;
        let item = bar.topItem()?;
        let items = [item.rightBarButtonItems(), item.leftBarButtonItems()];
        let item = items
            .iter()
            .flatten()
            .flat_map(|items| items.to_vec())
            .find(|item| named(item, name));
        match item {
            // The view UIKit made for the item (`view`, private), else
            // the bar's button that took the item's name.
            Some(item) => {
                // SAFETY: the item's `view` getter (private), returning an
                // optional view; an item without one is asked first.
                let view: Option<Retained<UIView>> = unsafe {
                    let answers: bool = msg_send![&*item, respondsToSelector: objc2::sel!(view)];
                    if answers {
                        msg_send![&*item, view]
                    } else {
                        None
                    }
                };
                view.filter(|v| v.window().is_some() && !v.isHidden())
                    .or_else(|| view_named(bar, name))
            }
            None => view_named(bar, name),
        }
    })
}

/// Whether a navigation controller in `window`'s app (its presented
/// controllers' included) is in a transition: a push or pop UIKit is still
/// animating, which takes no gesture for a sheet until it ends.
#[cfg(feature = "dev")]
pub(crate) fn navigation_transitioning(window: &objc2_ui_kit::UIWindow) -> bool {
    navigation_transition(window).is_some()
}

/// The transition of the stack in `window` that pushes or pops a page.
#[cfg(feature = "dev")]
pub(crate) fn navigation_transition(
    window: &objc2_ui_kit::UIWindow,
) -> Option<Retained<ProtocolObject<dyn UIViewControllerTransitionCoordinator>>> {
    fn walk(
        c: &UIViewController,
    ) -> Option<Retained<ProtocolObject<dyn UIViewControllerTransitionCoordinator>>> {
        if c.isKindOfClass(<UINavigationController as objc2::ClassType>::class())
            && let Some(coordinator) = c.transitionCoordinator()
        {
            return Some(coordinator);
        }
        c.childViewControllers()
            .iter()
            .find_map(|c| walk(&c))
            .or_else(|| c.presentedViewController().and_then(|p| walk(&p)))
    }
    window.rootViewController().and_then(|root| walk(&root))
}

/// The deepest stack with more than one page that shows in `window`.
#[cfg(feature = "dev")]
pub(crate) fn shown_stack(
    window: &objc2_ui_kit::UIWindow,
) -> Option<Retained<UINavigationController>> {
    fn walk(c: &UIViewController) -> Option<Retained<UINavigationController>> {
        let deeper = c
            .presentedViewController()
            .and_then(|p| walk(&p))
            .or_else(|| c.childViewControllers().iter().find_map(|c| walk(&c)));
        deeper.or_else(|| {
            c.downcast_ref::<UINavigationController>()
                .filter(|n| {
                    n.viewControllers().len() > 1
                        && n.viewIfLoaded().is_some_and(|v| v.window().is_some())
                })
                .map(|n| n.retain())
        })
    }
    walk(&*window.rootViewController()?)
}

/// The sheet presented over `window`'s app (a modal), whose swipe down
/// goes back; `None` without one (alerts are dialogs, not sheets).
#[cfg(feature = "dev")]
pub(crate) fn presented_sheet(window: &objc2_ui_kit::UIWindow) -> Option<Retained<UIView>> {
    let mut top = window.rootViewController()?;
    let mut sheet = None;
    while let Some(next) = top.presentedViewController() {
        if next.isKindOfClass(<objc2_ui_kit::UIAlertController as objc2::ClassType>::class()) {
            break;
        }
        sheet = next.view();
        top = next;
    }
    sheet
}

/// The controller a modal presented now over the one showing `from` waits
/// for: the lowest of those presented over it that is in a transition
/// (coming, or leaving: NSH's dismissal, a swipe, Escape), that NSH just
/// dismissed (`dismissed`, the modals dismissed in this pass, whose
/// transition may not have started yet), or whose dismissal waits for a
/// transition to end ([`dismiss_settled`], from an earlier pass): for that
/// one, the transition it waits for, or itself once that has ended and its
/// dismissal is about to run; or whose dismissal waits for the system UI
/// over it to close ([`hold_under_system_ui`]). Presented over a leaving
/// one, the modal
/// would go with it (UIKit dismisses everything above the controller it
/// dismisses); over a moving one UIKit refuses it. A dismissal UIKit
/// refused leaves its modal in place, with no transition: no longer
/// awaited after its pass.
pub(crate) fn transition_over(
    from: &UIView,
    dismissed: &[NodeId],
) -> Option<Retained<UIViewController>> {
    let mut next = controller_of(from)?.presentedViewController();
    while let Some(c) = next {
        let modal = c.downcast_ref::<ModalController>().map(|m| m.ivars());
        let just = modal.is_some_and(|m| m.dismissing.get() && dismissed.contains(&m.id));
        let moving =
            (c.isBeingPresented() || c.isBeingDismissed()) && c.transitionCoordinator().is_some();
        if just || moving {
            return Some(c);
        }
        if modal.is_some_and(|m| m.deferred.get()) {
            return Some(transition_at(&c).unwrap_or(c));
        }
        if modal.is_some_and(|m| m.held.get()) {
            return Some(c);
        }
        next = c.presentedViewController();
    }
    None
}

/// Whether `controller` is a modal whose dismissal waits for the system UI
/// over it to close ([`hold_under_system_ui`]).
pub(crate) fn held_under_system_ui(controller: &UIViewController) -> bool {
    controller
        .downcast_ref::<ModalController>()
        .is_some_and(|m| m.ivars().held.get())
}

/// The view controller whose view contains `view`.
pub(crate) fn controller_of(view: &UIView) -> Option<Retained<UIViewController>> {
    let mut responder: Option<Retained<UIResponder>> = view.nextResponder();
    while let Some(r) = responder {
        if let Ok(controller) = r.clone().downcast::<UIViewController>() {
            return Some(controller);
        }
        responder = r.nextResponder();
    }
    None
}

#[cfg(test)]
mod tests {
    use nsh_core::{PanActivation, PanDirection, PanEdge, Points};

    use super::{
        DefinedClass, SharedMounter, StackDelegate, UINavigationController,
        activation_competes_with_content_pop, badge_symbol,
    };

    /// UIKit tells a stack laid out with no page that it shows nil (a column
    /// of a split that expands, before its pages come back).
    #[test]
    fn a_stack_shown_with_no_page_is_left_alone() {
        use std::cell::RefCell;

        use dispatch2::MainThreadBound;
        use objc2::{MainThreadMarker, msg_send, runtime::AnyObject};

        // SAFETY: the controller and the delegate are made, told and dropped
        // on this test thread only; the controller loads no view.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let mounter = SharedMounter::new(MainThreadBound::new(RefCell::new(None), mtm));
        // Kept: the last one waits for the main queue as it drops, which a
        // test never runs.
        std::mem::forget(mounter.clone());
        let delegate = StackDelegate::new(mtm, 1, mounter);
        let nav = UINavigationController::new(mtm);
        let page: Option<&AnyObject> = None;
        // SAFETY: the delegate's own method, with the arguments UIKit gives.
        let _: () = unsafe {
            msg_send![
                &*delegate,
                navigationController: &*nav,
                didShowViewController: page,
                animated: false,
            ]
        };
        assert!(delegate.ivars().top.borrow().is_none());
    }

    #[test]
    fn the_badge_symbol_goes_before_fill() {
        assert_eq!(badge_symbol("bell"), "bell.badge");
        assert_eq!(badge_symbol("bell.fill"), "bell.badge.fill");
        assert_eq!(badge_symbol("envelope.open"), "envelope.open.badge");
    }

    #[test]
    fn content_pop_defers_only_to_non_edge_pans_matching_back_direction() {
        let horiz = PanActivation::horizontal(Points(18.0), Points(12.0));
        assert!(activation_competes_with_content_pop(
            horiz,
            PanDirection::Right
        ));
        assert!(activation_competes_with_content_pop(
            horiz,
            PanDirection::Left
        ));

        let right = PanActivation::default()
            .direction(PanDirection::Right)
            .active_offset_x(Points(18.0));
        assert!(activation_competes_with_content_pop(
            right,
            PanDirection::Right
        ));
        assert!(!activation_competes_with_content_pop(
            right,
            PanDirection::Left
        ));

        let left = PanActivation::default().direction(PanDirection::Left);
        assert!(!activation_competes_with_content_pop(
            left,
            PanDirection::Right
        ));
        assert!(activation_competes_with_content_pop(
            left,
            PanDirection::Left
        ));

        let vert = PanActivation::vertical(Points(16.0), Points(12.0));
        assert!(!activation_competes_with_content_pop(
            vert,
            PanDirection::Right
        ));
        let down = PanActivation::default().direction(PanDirection::Down);
        assert!(!activation_competes_with_content_pop(
            down,
            PanDirection::Right
        ));

        // Edge pans defer to back swipes instead; never create a circular requirement.
        let edge = PanActivation::default().edge(PanEdge::Left);
        assert!(!activation_competes_with_content_pop(
            edge,
            PanDirection::Right
        ));
    }

    #[test]
    fn sheet_blocks_behind_tracks_largest_undimmed_and_selected_detent() {
        use nsh_core::geometry::Percentage;

        use super::{DetentMetrics, SheetDetent, sheet_blocks_behind};

        // 844pt window whose UIKit sheet maximumDetentValue is 760pt (medium = 380pt).
        let metrics = DetentMetrics {
            max: 760.0,
            medium: 380.0,
            large: 760.0,
        };
        let detents = [
            SheetDetent::Height(nsh_core::Points(200.0)),
            SheetDetent::Medium,
            SheetDetent::Large,
        ];

        // No largestUndimmedDetent or missing from active detents: always blocks.
        assert!(sheet_blocks_behind(
            &detents,
            Some(SheetDetent::Medium),
            None,
            Some(metrics),
        ));
        assert!(sheet_blocks_behind(
            &[],
            None,
            Some(SheetDetent::Medium),
            Some(metrics),
        ));
        assert!(sheet_blocks_behind(
            &[SheetDetent::Large],
            Some(SheetDetent::Large),
            Some(SheetDetent::Medium),
            Some(metrics),
        ));

        // Built-in detents work even without custom resolver metrics (metrics = None).
        assert!(!sheet_blocks_behind(
            &[SheetDetent::Medium, SheetDetent::Large],
            Some(SheetDetent::Medium),
            Some(SheetDetent::Medium),
            None,
        ));
        assert!(sheet_blocks_behind(
            &[SheetDetent::Medium, SheetDetent::Large],
            Some(SheetDetent::Large),
            Some(SheetDetent::Medium),
            None,
        ));
        assert!(!sheet_blocks_behind(
            &[SheetDetent::Medium, SheetDetent::Large],
            None,
            Some(SheetDetent::Medium),
            None,
        ));

        // Mixed Height(400) and Fraction(0.5) in arbitrary order when maximumDetentValue = 760:
        // Fraction(0.5) resolves to 380pt < Height(400) = 400pt (opposite of 844 * 0.5 = 422pt!).
        let h400 = SheetDetent::Height(nsh_core::Points(400.0));
        let f50 = SheetDetent::Fraction(Percentage(0.5));
        let mixed_unsorted = [h400, f50];

        // largestUndimmedDetent = Fraction(0.5) (380pt): Fraction(0.5) is undimmed, Height(400) blocks.
        assert!(!sheet_blocks_behind(
            &mixed_unsorted,
            Some(f50),
            Some(f50),
            Some(metrics),
        ));
        assert!(sheet_blocks_behind(
            &mixed_unsorted,
            Some(h400),
            Some(f50),
            Some(metrics),
        ));
        // Unselected opens at the smallest detent (380pt <= 380pt): undimmed.
        assert!(!sheet_blocks_behind(
            &mixed_unsorted,
            None,
            Some(f50),
            Some(metrics),
        ));

        // largestUndimmedDetent = Height(400) (400pt): both 380pt and 400pt stay undimmed.
        assert!(!sheet_blocks_behind(
            &mixed_unsorted,
            Some(f50),
            Some(h400),
            Some(metrics),
        ));
        assert!(!sheet_blocks_behind(
            &mixed_unsorted,
            Some(h400),
            Some(h400),
            Some(metrics),
        ));

        // On a taller sheet (maximumDetentValue = 900pt), Fraction(0.5) = 450pt > Height(400) = 400pt.
        let taller = DetentMetrics {
            max: 900.0,
            medium: 450.0,
            large: 900.0,
        };
        assert!(!sheet_blocks_behind(
            &mixed_unsorted,
            Some(h400),
            Some(f50),
            Some(taller),
        ));
        assert!(sheet_blocks_behind(
            &mixed_unsorted,
            Some(f50),
            Some(h400),
            Some(taller),
        ));

        // Height larger than max clamps to max, matching Large.
        let clamped_tall = SheetDetent::Height(nsh_core::Points(900.0));
        assert!(!sheet_blocks_behind(
            &[SheetDetent::Medium, clamped_tall, SheetDetent::Large],
            Some(clamped_tall),
            Some(SheetDetent::Large),
            Some(metrics),
        ));
    }
}
