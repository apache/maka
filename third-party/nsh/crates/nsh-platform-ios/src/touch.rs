//! `TouchTracker`: reports touches to the JS responder system (`onTouch`);
//! `PanGate`: a view's `panActivation`.
//!
//! One tracker sits on the surface root and on each modal's root. It only
//! observes: it never recognizes in a way that blocks other gestures, and
//! views still get their touches. Touches start being tracked when the view
//! under them, or one around it, listens to `onTouch`.
//!
//! A gate sits on each view with a `panActivation` whose native pan or
//! responder follows it (`nsh_core::input::gate_activation`; not on one
//! whose pan is off, which leaves the drags to its content) and decides,
//! as the fingers move, whether its pan activates
//! ([`PanActivation::decide`]): the pans of the scroll views around it
//! must wait for it to fail
//! (`shouldBeRequiredToFailByGestureRecognizer:`), so they keep the touches
//! when it fails and never get them when it activates; the activation goes
//! to the engine with the tracker's touches (`TouchEvent::activated`), and
//! the view becomes the responder there. A scroll view inside the view
//! waits too when the gate names one axis it cannot scroll along (a
//! sideways pan around a vertical list): UIScrollView's pan begins once
//! the finger has moved its slop along its path, so without the wait it
//! would take a mostly sideways diagonal before the gate decides, unlike
//! the other platforms, where such a list takes only movements mostly
//! along its axis (`nsh_core::input::Candidate::accepts`).

use std::cell::{Cell, RefCell};

use nsh_core::{
    NodeId, PanActivation, PanDirection, Point, Points, Size, TouchEvent, TouchPhase, TouchPoint,
    geometry::point,
};
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, rc::Retained,
};
use objc2_core_foundation::CGPoint;
use objc2_foundation::{NSObject, NSObjectProtocol, NSSet};
use objc2_ui_kit::{
    UIEvent, UIGestureRecognizer, UIGestureRecognizerState, UIPanGestureRecognizer, UIScrollView,
    UITouch, UIView,
};

use crate::target::EventTarget;

/// A finger being tracked.
pub(crate) struct Tracked {
    touch: Retained<UITouch>,
    id: u32,
    target: NodeId,
    /// The target's view, for `locationX/Y`.
    view: Retained<UIView>,
    path: Vec<NodeId>,
}

pub(crate) struct TrackerIvars {
    target: Retained<EventTarget>,
    tracked: RefCell<Vec<Tracked>>,
    /// The timestamp of the touches last reported.
    reported: Cell<f64>,
    /// A gate activated with touches not reported yet: the next report
    /// carries it.
    activated: Cell<Option<NodeId>>,
}

thread_local! {
    /// Finger identifiers, unique across trackers.
    static NEXT_ID: Cell<u32> = const { Cell::new(0) };
}

define_class!(
    #[unsafe(super(UIGestureRecognizer, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TrackerIvars]
    pub(crate) struct TouchTracker;

    unsafe impl NSObjectProtocol for TouchTracker {}

    impl TouchTracker {
        #[unsafe(method(touchesBegan:withEvent:))]
        fn touches_began(&self, touches: &NSSet<UITouch>, event: &UIEvent) {
            self.ivars()
                .target
                .input_with(nsh_core::platform::InputModality::Pointer);
            interrupt_other_swipes(touches, event);
            let mut began = Vec::new();
            for touch in touches.iter() {
                let Some(view) = touch.view() else { continue };
                let point = touch.locationInView(Some(&view));
                let Some((target, target_view, path)) =
                    self.ivars().target.touch_target(&view, point)
                else {
                    continue;
                };
                let id = NEXT_ID.get();
                NEXT_ID.set(id.wrapping_add(1));
                began.push(Tracked {
                    touch: touch.retain(),
                    id,
                    target,
                    view: target_view,
                    path,
                });
            }
            if began.is_empty() {
                return;
            }
            let changed: Vec<u32> = began.iter().map(|t| t.id).collect();
            self.ivars().tracked.borrow_mut().extend(began);
            self.report(TouchPhase::Start, &changed, None);
        }

        #[unsafe(method(touchesMoved:withEvent:))]
        fn touches_moved(&self, touches: &NSSet<UITouch>, event: &UIEvent) {
            let changed = self.ids_of(touches);
            if !changed.is_empty() {
                self.report(TouchPhase::Move, &changed, Some(event));
            }
        }

        #[unsafe(method(touchesEnded:withEvent:))]
        fn touches_ended(&self, touches: &NSSet<UITouch>, _event: &UIEvent) {
            // A tap that only dismisses the keyboard reaches no responder.
            let dismissing = touches.count() == 1
                && touches
                    .anyObject()
                    .is_some_and(|t| self.ivars().target.dismissing_tap(&t));
            self.lift(touches, if dismissing { TouchPhase::Cancel } else { TouchPhase::End });
        }

        #[unsafe(method(touchesCancelled:withEvent:))]
        fn touches_cancelled(&self, touches: &NSSet<UITouch>, _event: &UIEvent) {
            self.lift(touches, TouchPhase::Cancel);
        }

        #[unsafe(method(reset))]
        fn reset(&self) {
            // SAFETY: calling the superclass implementation.
            let _: () = unsafe { msg_send![super(self), reset] };
            self.cancel_all();
        }

        #[unsafe(method(canBePreventedByGestureRecognizer:))]
        fn can_be_prevented(&self, _other: &UIGestureRecognizer) -> bool {
            false
        }

        #[unsafe(method(canPreventGestureRecognizer:))]
        fn can_prevent(&self, _other: &UIGestureRecognizer) -> bool {
            false
        }
    }
);

impl TouchTracker {
    pub(crate) fn new(mtm: MainThreadMarker, target: &Retained<EventTarget>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(TrackerIvars {
            target: target.clone(),
            tracked: RefCell::new(Vec::new()),
            reported: Cell::new(f64::NAN),
            activated: Cell::new(None),
        });
        // SAFETY: the designated initializer, without an action.
        let this: Retained<Self> = unsafe {
            msg_send![super(this), initWithTarget: Option::<&NSObject>::None, action: Option::<objc2::runtime::Sel>::None]
        };
        this.setCancelsTouchesInView(false);
        this.setDelaysTouchesBegan(false);
        this.setDelaysTouchesEnded(false);
        this
    }

    /// The pan gate of view `id` activated with the touches of `timestamp`
    /// (seconds): reported with them, now if they already were.
    fn activate(&self, id: NodeId, timestamp: f64) {
        let tracked: Vec<u32> = self.ivars().tracked.borrow().iter().map(|t| t.id).collect();
        if tracked.is_empty() {
            return;
        }
        self.ivars().activated.set(Some(id));
        if self.ivars().reported.get() == timestamp * 1000.0 {
            self.report(TouchPhase::Move, &tracked, None);
        }
    }

    /// A native gesture (a scroll view) took the touches over: JS gets a
    /// cancel and hears no more of them.
    pub(crate) fn cancel_all(&self) {
        if self.ivars().tracked.borrow().is_empty() {
            return;
        }
        let changed: Vec<u32> = self.ivars().tracked.borrow().iter().map(|t| t.id).collect();
        self.report(TouchPhase::Cancel, &changed, None);
        self.ivars().tracked.borrow_mut().clear();
    }

    fn ids_of(&self, touches: &NSSet<UITouch>) -> Vec<u32> {
        let tracked = self.ivars().tracked.borrow();
        touches
            .iter()
            .filter_map(|touch| {
                tracked
                    .iter()
                    .find(|t| std::ptr::eq::<UITouch>(&*t.touch, &*touch))
                    .map(|t| t.id)
            })
            .collect()
    }

    fn lift(&self, touches: &NSSet<UITouch>, phase: TouchPhase) {
        let changed = self.ids_of(touches);
        if !changed.is_empty() {
            self.report(phase, &changed, None);
            self.ivars()
                .tracked
                .borrow_mut()
                .retain(|t| !changed.contains(&t.id));
        }
        if self.ivars().tracked.borrow().is_empty() {
            self.ivars().activated.set(None);
            // Done with this sequence (a possible recognizer would wait).
            // SAFETY: `setState:` is the subclass API of UIGestureRecognizer.
            let _: () = unsafe { msg_send![self, setState: UIGestureRecognizerState::Failed] };
        }
    }

    /// Sends the tracked fingers, `changed` marking those the event is
    /// about (with their paths when they `start`), and when they `move`,
    /// the samples `event` merged into them.
    fn report(&self, phase: TouchPhase, changed: &[u32], event: Option<&UIEvent>) {
        let Some(root) = self.view() else { return };
        let tracked = self.ivars().tracked.borrow();
        let mut timestamp = 0.0;
        let points = tracked
            .iter()
            .map(|t| {
                let page = t.touch.locationInView(Some(&root));
                let local = t.touch.locationInView(Some(&t.view));
                timestamp = t.touch.timestamp() * 1000.0;
                let is_changed = changed.contains(&t.id);
                let pencil = t.touch.r#type() == objc2_ui_kit::UITouchType::Pencil;
                let (pressure, tilt) = sample(&t.touch, &root, pencil);
                let mut finger = TouchPoint {
                    id: t.id,
                    target: t.target,
                    path: if phase == TouchPhase::Start && is_changed {
                        t.path.clone()
                    } else {
                        Vec::new()
                    },
                    page: point(Points(page.x as f32), Points(page.y as f32)),
                    location: point(Points(local.x as f32), Points(local.y as f32)),
                    changed: is_changed,
                    pointer_type: if pencil {
                        nsh_core::PointerType::Pen
                    } else {
                        nsh_core::PointerType::Touch
                    },
                    pressure: if is_changed && matches!(phase, TouchPhase::End | TouchPhase::Cancel)
                    {
                        0.0
                    } else {
                        pressure
                    },
                    tilt_x: tilt.0,
                    tilt_y: tilt.1,
                    coalesced: Vec::new(),
                    eraser: false,
                    barrel: false,
                };
                // The merged samples end with the touch itself (`finger`).
                if is_changed
                    && phase == TouchPhase::Move
                    && let Some(merged) = event.and_then(|e| e.coalescedTouchesForTouch(&t.touch))
                {
                    let older = merged.count().saturating_sub(1);
                    for c in merged.iter().take(older) {
                        let page = c.locationInView(Some(&root));
                        let (pressure, tilt) = sample(&c, &root, pencil);
                        finger.push_coalesced(
                            point(Points(page.x as f32), Points(page.y as f32)),
                            pressure,
                            tilt.0,
                            tilt.1,
                            c.timestamp() * 1000.0,
                        );
                    }
                }
                finger
            })
            .collect();
        drop(tracked);
        self.ivars().reported.set(timestamp);
        self.ivars().target.touches(Box::new(TouchEvent {
            phase,
            timestamp,
            points,
            modifiers: Default::default(),
            activated: self.ivars().activated.take(),
        }));
    }
}

pub(crate) struct GateIvars {
    activation: Cell<PanActivation>,
    /// The finger the gate follows and where it went down (window points).
    finger: RefCell<Option<(Retained<UITouch>, CGPoint)>>,
    /// The finger's offset from there at its last move.
    judged: Cell<Point<Points>>,
}

define_class!(
    /// `panActivation`: recognizes a pan once the finger passes an active
    /// offset, fails once it passes a fail offset first. It has no action:
    /// recognizing makes the scroll views around it fail, and the
    /// activation goes to the engine with the touches.
    #[unsafe(super(UIGestureRecognizer, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = GateIvars]
    pub(crate) struct PanGate;

    unsafe impl NSObjectProtocol for PanGate {}

    impl PanGate {
        #[unsafe(method(touchesBegan:withEvent:))]
        fn touches_began(&self, touches: &NSSet<UITouch>, event: &UIEvent) {
            if !admits_swipe(
                self.ivars().activation.get(),
                self.view().as_deref(),
                touches,
                event,
            ) {
                reject_swipe(self);
                return;
            }
            if self.ivars().finger.borrow().is_some() {
                return;
            }
            let Some(touch) = touches.iter().next() else {
                return;
            };
            let at = touch.locationInView(None);
            // An edge pan starts only from its edge of the window.
            let activation = self.ivars().activation.get();
            if !starts_at(&activation, &touch, at)
                || starts_on_selection_handle(self, activation, &touch)
            {
                self.set_state(UIGestureRecognizerState::Failed);
                return;
            }
            *self.ivars().finger.borrow_mut() = Some((touch.retain(), at));
            self.ivars().judged.set(Point::default());
        }

        #[unsafe(method(touchesMoved:withEvent:))]
        fn touches_moved(&self, _touches: &NSSet<UITouch>, event: &UIEvent) {
            if self.ivars().activation.get().swipe_x.is_some() && touch_count(event) != 1 {
                reject_swipe(self);
                return;
            }
            let state = self.state();
            if state == UIGestureRecognizerState::Began || state == UIGestureRecognizerState::Changed {
                self.set_state(UIGestureRecognizerState::Changed);
                return;
            }
            if state != UIGestureRecognizerState::Possible {
                return;
            }
            let Some((touch, start)) = self.ivars().finger.borrow().clone() else {
                return;
            };
            let at = touch.locationInView(None);
            // Judged along the line from the last move: one move of a
            // diagonal can pass both offsets.
            let to = point(Points((at.x - start.x) as f32), Points((at.y - start.y) as f32));
            let from = self.ivars().judged.replace(to);
            let activation = self.ivars().activation.get();
            match decide_horizontal_pan_move(activation, from, to, |dx| {
                yields_to_horizontal_scroll(self, &touch, dx)
            }) {
                Some(true) => {
                    self.set_state(UIGestureRecognizerState::Began);
                    self.report_activation(touch.timestamp());
                }
                Some(false) => self.set_state(UIGestureRecognizerState::Failed),
                None => {}
            }
        }

        #[unsafe(method(touchesEnded:withEvent:))]
        fn touches_ended(&self, touches: &NSSet<UITouch>, _event: &UIEvent) {
            self.lift(touches, UIGestureRecognizerState::Ended);
        }

        #[unsafe(method(touchesCancelled:withEvent:))]
        fn touches_cancelled(&self, touches: &NSSet<UITouch>, _event: &UIEvent) {
            self.lift(touches, UIGestureRecognizerState::Cancelled);
        }

        #[unsafe(method(reset))]
        fn reset(&self) {
            // SAFETY: calling the superclass implementation.
            let _: () = unsafe { msg_send![super(self), reset] };
            self.ivars().finger.borrow_mut().take();
        }

        /// The pans of the scroll views around the view, and of those
        /// inside it across its axis, wait for the gate.
        #[unsafe(method(shouldBeRequiredToFailByGestureRecognizer:))]
        fn should_be_required_to_fail_by(&self, other: &UIGestureRecognizer) -> bool {
            self.holds_back(other)
        }

        /// An edge pan lets a stack's swipe back go first.
        #[unsafe(method(shouldRequireFailureOfGestureRecognizer:))]
        fn should_require_failure_of(&self, other: &UIGestureRecognizer) -> bool {
            self.ivars().activation.get().edge.is_some()
                && self
                    .view()
                    .is_some_and(|view| crate::navigation::is_back_swipe(&view, other))
        }

        /// Recognizers on the same view (`pan`, `pinch`) go on with it.
        #[unsafe(method(canPreventGestureRecognizer:))]
        fn can_prevent(&self, other: &UIGestureRecognizer) -> bool {
            match (self.view(), other.view()) {
                (Some(a), Some(b)) => !std::ptr::eq::<UIView>(&*a, &*b),
                _ => true,
            }
        }
    }
);

impl PanGate {
    pub(crate) fn new(mtm: MainThreadMarker, activation: PanActivation) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(GateIvars {
            activation: Cell::new(activation),
            finger: RefCell::new(None),
            judged: Cell::new(Point::default()),
        });
        // SAFETY: the designated initializer, without an action.
        let this: Retained<Self> = unsafe {
            msg_send![super(this), initWithTarget: Option::<&NSObject>::None, action: Option::<objc2::runtime::Sel>::None]
        };
        // The view and the views inside it still get their touches.
        this.setCancelsTouchesInView(false);
        this.setDelaysTouchesBegan(false);
        this.setDelaysTouchesEnded(false);
        this
    }

    pub(crate) fn set_activation(&self, activation: PanActivation) {
        self.ivars().activation.set(activation);
    }

    pub(crate) fn activation(&self) -> PanActivation {
        self.ivars().activation.get()
    }

    /// Whether `other` is the pan of a scroll view around the view, or of
    /// one inside it that cannot scroll along the gate's one axis: until
    /// the gate decides, the finger's movement is the gate's to judge.
    /// Asked once per recognition attempt, so a scroll view's content
    /// growing past its bounds takes effect with the next touch.
    fn holds_back(&self, other: &UIGestureRecognizer) -> bool {
        let (Some(view), Some(other_view)) = (self.view(), other.view()) else {
            return false;
        };
        let Some(scroll) = other_view.downcast_ref::<UIScrollView>() else {
            return false;
        };
        let pan = scroll.panGestureRecognizer();
        let pan: &UIGestureRecognizer = &pan;
        if !std::ptr::eq(pan, other) {
            return false;
        }
        if view.isDescendantOfView(scroll) {
            return true;
        }
        let activation = self.ivars().activation.get();
        let Some(horizontal) = activation.axis() else {
            return false;
        };
        if !scroll.isDescendantOfView(&view) {
            return false;
        }
        if horizontal && activation.edge.is_none() {
            holds_back_inner_horizontal_scroll_view(activation, scroll)
        } else {
            !scrolls_along(scroll, horizontal)
        }
    }

    fn set_state(&self, state: UIGestureRecognizerState) {
        // SAFETY: `setState:` is the subclass API of UIGestureRecognizer.
        let _: () = unsafe { msg_send![self, setState: state] };
    }

    fn lift(&self, touches: &NSSet<UITouch>, how: UIGestureRecognizerState) {
        let followed = self
            .ivars()
            .finger
            .borrow()
            .as_ref()
            .is_some_and(|(finger, _)| {
                touches
                    .iter()
                    .any(|t| std::ptr::eq::<UITouch>(&*t, &**finger))
            });
        if !followed {
            return;
        }
        let state = self.state();
        self.set_state(
            if state == UIGestureRecognizerState::Began
                || state == UIGestureRecognizerState::Changed
            {
                how
            } else {
                UIGestureRecognizerState::Failed
            },
        );
    }

    /// Tells the tracker of the root around the view, which reports the
    /// activation with the touches of `timestamp`.
    fn report_activation(&self, timestamp: f64) {
        let Some(view) = self.view() else { return };
        let id = view.tag() as NodeId;
        let mut current = Some(view);
        while let Some(v) = current {
            if let Some(recognizers) = v.gestureRecognizers() {
                for r in recognizers.iter() {
                    if let Some(tracker) = r.downcast_ref::<TouchTracker>() {
                        tracker.activate(id, timestamp);
                        return;
                    }
                }
            }
            current = v.superview();
        }
    }
}

/// Whether a finger going down at `at` (window points) may start a pan with
/// `activation`: an edge pan's finger goes down at its edge of the window.
fn starts_at(activation: &PanActivation, touch: &UITouch, at: CGPoint) -> bool {
    let Some(window) = touch.window() else {
        return true;
    };
    let size = window.bounds().size;
    activation.starts_at(
        point(Points(at.x as f32), Points(at.y as f32)),
        Size::new(Points(size.width as f32), Points(size.height as f32)),
    )
}

// A stationary finger on a sibling gets neither a new start nor a move.
fn interrupt_other_swipes(began: &NSSet<UITouch>, event: &UIEvent) {
    let Some(all) = event.allTouches() else {
        return;
    };
    if all.count() == began.count() {
        return;
    }
    for touch in all.iter().filter(|t| !began.containsObject(t)) {
        let Some(recognizers) = touch.gestureRecognizers() else {
            continue;
        };
        for r in recognizers.iter() {
            if r.downcast_ref::<PanGate>()
                .is_some_and(|gate| gate.ivars().activation.get().swipe_x.is_some())
                || r.downcast_ref::<ActivatedPan>()
                    .is_some_and(|pan| pan.ivars().activation.get().swipe_x.is_some())
            {
                reject_swipe(&r);
            }
        }
    }
}

fn touch_count(event: &UIEvent) -> usize {
    event.allTouches().map_or(0, |touches| touches.count())
}

fn reject_swipe(recognizer: &UIGestureRecognizer) {
    let state = match recognizer.state() {
        UIGestureRecognizerState::Possible => UIGestureRecognizerState::Failed,
        UIGestureRecognizerState::Began | UIGestureRecognizerState::Changed => {
            UIGestureRecognizerState::Cancelled
        }
        _ => return,
    };
    // SAFETY: only PanGate and ActivatedPan use this subclass API.
    let _: () = unsafe { msg_send![recognizer, setState: state] };
}

fn admits_swipe(
    activation: PanActivation,
    view: Option<&UIView>,
    touches: &NSSet<UITouch>,
    event: &UIEvent,
) -> bool {
    let Some(swipe) = activation.swipe_x else {
        return true;
    };
    let Some(view) = view else { return false };
    let Some(touch) = touches.iter().next() else {
        return false;
    };
    let bounds = view.bounds();
    let x = touch.locationInView(Some(view)).x - bounds.origin.x;
    swipe.admits(
        Points(x as f32),
        Points(bounds.size.width as f32),
        touch_count(event),
    )
}

pub(crate) struct ActivatedPanIvars {
    activation: Cell<PanActivation>,
    /// The finger the activation follows and where it went down (window
    /// points).
    finger: RefCell<Option<(Retained<UITouch>, CGPoint)>>,
    /// The finger's offset from there at its last move.
    judged: Cell<Point<Points>>,
    /// The activation activated: the pan recognizes as usual.
    active: Cell<bool>,
}

define_class!(
    /// A view's own pan (`pan`, `onPanStart`) with a `panActivation` along
    /// a way or past offsets: it sees the finger's moves only once the
    /// activation activates, so it begins then, and fails when the
    /// activation fails. Edge pans use `UIScreenEdgePanGestureRecognizer`.
    #[unsafe(super(UIPanGestureRecognizer, UIGestureRecognizer, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ActivatedPanIvars]
    pub(crate) struct ActivatedPan;

    unsafe impl NSObjectProtocol for ActivatedPan {}

    impl ActivatedPan {
        #[unsafe(method(touchesBegan:withEvent:))]
        fn touches_began(&self, touches: &NSSet<UITouch>, event: &UIEvent) {
            if !admits_swipe(
                self.ivars().activation.get(),
                self.view().as_deref(),
                touches,
                event,
            ) {
                reject_swipe(self);
                return;
            }
            if self.ivars().finger.borrow().is_none()
                && let Some(touch) = touches.iter().next()
            {
                if starts_on_selection_handle(self, self.ivars().activation.get(), &touch) {
                    // SAFETY: setState: is the recognizer subclass API.
                    let _: () = unsafe { msg_send![self, setState: UIGestureRecognizerState::Failed] };
                    return;
                }
                let at = touch.locationInView(None);
                *self.ivars().finger.borrow_mut() = Some((touch.retain(), at));
                self.ivars().judged.set(Point::default());
            }
            // SAFETY: calling the superclass implementation.
            let _: () = unsafe { msg_send![super(self), touchesBegan: touches, withEvent: event] };
        }

        #[unsafe(method(touchesMoved:withEvent:))]
        fn touches_moved(&self, touches: &NSSet<UITouch>, event: &UIEvent) {
            if self.ivars().activation.get().swipe_x.is_some() && touch_count(event) != 1 {
                reject_swipe(self);
                return;
            }
            if !self.ivars().active.get() {
                let Some((touch, start)) = self.ivars().finger.borrow().clone() else {
                    return;
                };
                let at = touch.locationInView(None);
                let to = point(Points((at.x - start.x) as f32), Points((at.y - start.y) as f32));
                let from = self.ivars().judged.replace(to);
                let activation = self.ivars().activation.get();
                match decide_horizontal_pan_move(activation, from, to, |dx| {
                    yields_to_horizontal_scroll(self, &touch, dx)
                }) {
                    Some(true) => self.ivars().active.set(true),
                    Some(false) => {
                        // SAFETY: `setState:` is the subclass API of
                        // UIGestureRecognizer.
                        let _: () =
                            unsafe { msg_send![self, setState: UIGestureRecognizerState::Failed] };
                        return;
                    }
                    None => return,
                }
            }
            // SAFETY: calling the superclass implementation.
            let _: () = unsafe { msg_send![super(self), touchesMoved: touches, withEvent: event] };
        }

        #[unsafe(method(reset))]
        fn reset(&self) {
            // SAFETY: calling the superclass implementation.
            let _: () = unsafe { msg_send![super(self), reset] };
            self.ivars().finger.borrow_mut().take();
            self.ivars().active.set(false);
        }

        #[unsafe(method(shouldBeRequiredToFailByGestureRecognizer:))]
        fn should_be_required_to_fail_by(&self, other: &UIGestureRecognizer) -> bool {
            self.holds_back(other)
        }
    }
);

impl ActivatedPan {
    /// A pan sending `action` to `target`.
    pub(crate) fn new(
        mtm: MainThreadMarker,
        activation: PanActivation,
        target: &EventTarget,
        action: objc2::runtime::Sel,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(ActivatedPanIvars {
            activation: Cell::new(activation),
            finger: RefCell::new(None),
            judged: Cell::new(Point::default()),
            active: Cell::new(false),
        });
        // SAFETY: the designated initializer; `target` implements `action`
        // and outlives the recognizer (the mounter keeps both).
        unsafe { msg_send![super(this), initWithTarget: target, action: action] }
    }

    pub(crate) fn activation(&self) -> PanActivation {
        self.ivars().activation.get()
    }

    fn holds_back(&self, other: &UIGestureRecognizer) -> bool {
        let activation = self.ivars().activation.get();
        if activation.edge.is_some() || activation.axis() != Some(true) {
            return false;
        }
        let (Some(view), Some(other_view)) = (self.view(), other.view()) else {
            return false;
        };
        let Some(scroll) = other_view.downcast_ref::<UIScrollView>() else {
            return false;
        };
        let pan = scroll.panGestureRecognizer();
        let pan: &UIGestureRecognizer = &pan;
        std::ptr::eq(pan, other)
            && scroll.isDescendantOfView(&view)
            && holds_back_inner_horizontal_scroll_view(activation, scroll)
    }
}

/// Reject at touchdown when the finger starts on a text selection handle so
/// the handle drag wins before the gate reports activation to the responder.
fn starts_on_selection_handle(
    recognizer: &UIGestureRecognizer,
    activation: PanActivation,
    touch: &UITouch,
) -> bool {
    if activation.edge.is_some() || activation.axis() != Some(true) {
        return false;
    }
    let Some(owner) = recognizer.view() else {
        return false;
    };
    let mut current = touch.view();
    while let Some(view) = current {
        if std::ptr::eq::<UIView>(&*owner, &*view) {
            break;
        }
        if view
            .downcast_ref::<crate::selectable_view::SelectionHandle>()
            .is_some()
        {
            return true;
        }
        current = view.superview();
    }
    false
}

/// Decides a move for a pan gesture that may wrap an inner horizontal scroll
/// view. Yields at activation if an inner scroll view can move in the drag
/// direction, and fails early once a predominantly horizontal drag passes
/// [`PanActivation::MIN_DISTANCE`] toward remaining inner scroll room so a
/// large `activeOffsetX` does not stall an at-edge scroller when dragged away
/// from its edge.
fn decide_horizontal_pan_move(
    activation: PanActivation,
    from: Point<Points>,
    to: Point<Points>,
    inner_can_scroll: impl FnOnce(f64) -> bool,
) -> Option<bool> {
    let yields_horizontal = activation.edge.is_none() && activation.axis() == Some(true);
    match activation.decide_move(from, to) {
        Some(true) => Some(!(yields_horizontal && inner_can_scroll(f64::from(to.x.0)))),
        Some(false) => Some(false),
        None => (yields_horizontal
            && to.x.0.abs() > PanActivation::MIN_DISTANCE.0
            && to.x.0.abs() >= to.y.0.abs()
            && inner_can_scroll(f64::from(to.x.0)))
        .then_some(false),
    }
}

/// Whether an enabled inner `UIScrollView` overflows horizontally and can
/// still scroll in the drag direction (`dx` in window points). Ignores
/// `alwaysBounceHorizontal` so non-overflowing rows and scroll views already
/// at their edge do not block outer swipes.
fn yields_to_horizontal_scroll(recognizer: &UIGestureRecognizer, touch: &UITouch, dx: f64) -> bool {
    let Some(owner) = recognizer.view() else {
        return false;
    };
    let mut current = touch.view();
    while let Some(view) = current {
        if std::ptr::eq::<UIView>(&*owner, &*view) {
            break;
        }
        if let Some(scroll) = view.downcast_ref::<UIScrollView>()
            && scroll.isScrollEnabled()
        {
            let from = scroll.convertPoint_fromView(CGPoint::new(0.0, 0.0), None);
            let to = scroll.convertPoint_fromView(CGPoint::new(1.0, 0.0), None);
            let local_dx = dx * (to.x - from.x);
            let inset = scroll.adjustedContentInset();
            if scroll_can_move_horizontally(
                scroll.contentSize().width,
                scroll.bounds().size.width,
                inset.left,
                inset.right,
                scroll.contentOffset().x,
                local_dx,
            ) {
                return true;
            }
        }
        current = view.superview();
    }
    false
}

/// Whether a horizontal scroll view overflows its bounds and can still scroll
/// for a finger dragging by `dx` in the scroll view's coordinates (negative
/// drags increase `contentOffset.x`; positive drags decrease it).
fn scroll_can_move_horizontally(
    content_width: f64,
    bounds_width: f64,
    inset_left: f64,
    inset_right: f64,
    offset_x: f64,
    dx: f64,
) -> bool {
    if !dx.is_finite() || dx == 0.0 {
        return false;
    }
    let min_x = -inset_left;
    let max_x = content_width + inset_right - bounds_width;
    if max_x <= min_x + 0.5 {
        return false;
    }
    if dx < 0.0 {
        offset_x < max_x - 0.5
    } else {
        offset_x > min_x + 0.5
    }
}

/// Whether a non-edge horizontal pan should make an inner `UIScrollView`'s pan
/// wait for it to fail before starting (e.g. when `activeOffsetX` exceeds
/// UIKit's ~10pt scroll-pan slop): true whenever the scroll view is disabled,
/// does not overflow horizontally (ignoring `alwaysBounceHorizontal`), or is
/// already at its edge in at least one direction the outer pan accepts.
fn holds_back_inner_horizontal_scroll_view(
    activation: PanActivation,
    scroll: &UIScrollView,
) -> bool {
    if !scroll.isScrollEnabled() {
        return true;
    }
    let from = scroll.convertPoint_fromView(CGPoint::new(0.0, 0.0), None);
    let to = scroll.convertPoint_fromView(CGPoint::new(1.0, 0.0), None);
    let mirrored = (to.x - from.x) < 0.0;
    let inset = scroll.adjustedContentInset();
    holds_back_inner_horizontal_scroll(
        activation.direction,
        mirrored,
        scroll.contentSize().width,
        scroll.bounds().size.width,
        inset.left,
        inset.right,
        scroll.contentOffset().x,
    )
}

/// Pure failure-dependency decision for an inner horizontal scroll view under a
/// non-edge horizontal pan: hold the scroll pan back whenever there is at least
/// one direction accepted by the outer pan in which the inner scroll view
/// cannot move (non-overflowing content or already at that edge).
fn holds_back_inner_horizontal_scroll(
    direction: Option<PanDirection>,
    mirrored: bool,
    content_width: f64,
    bounds_width: f64,
    inset_left: f64,
    inset_right: f64,
    offset_x: f64,
) -> bool {
    let sign = if mirrored { -1.0 } else { 1.0 };
    let wants_right = !matches!(direction, Some(PanDirection::Left));
    let wants_left = !matches!(direction, Some(PanDirection::Right));
    (wants_right
        && !scroll_can_move_horizontally(
            content_width,
            bounds_width,
            inset_left,
            inset_right,
            offset_x,
            sign,
        ))
        || (wants_left
            && !scroll_can_move_horizontally(
                content_width,
                bounds_width,
                inset_left,
                inset_right,
                offset_x,
                -sign,
            ))
}

/// Whether `scroll` scrolls, or bounces, horizontally (else vertically).
fn scrolls_along(scroll: &UIScrollView, horizontal: bool) -> bool {
    let (bounds, content, inset) = (
        scroll.bounds().size,
        scroll.contentSize(),
        scroll.adjustedContentInset(),
    );
    if horizontal {
        (scroll.bounces() && scroll.alwaysBounceHorizontal())
            || content.width + inset.left + inset.right > bounds.width
    } else {
        (scroll.bounces() && scroll.alwaysBounceVertical())
            || content.height + inset.top + inset.bottom > bounds.height
    }
}

/// A touch's pressure (0.5 without force sensing) and, for a pencil, its
/// tilt (see [`tilt`]), measured in `root`.
fn sample(touch: &UITouch, root: &UIView, pencil: bool) -> (f32, (f32, f32)) {
    let max_force = touch.maximumPossibleForce();
    let pressure = if max_force > 0.0 {
        (touch.force() / max_force).clamp(0.0, 1.0) as f32
    } else {
        0.5
    };
    let tilt = if pencil {
        tilt(touch.altitudeAngle(), touch.azimuthAngleInView(Some(root)))
    } else {
        (0.0, 0.0)
    };
    (pressure, tilt)
}

/// A pen's `tiltX` / `tiltY` in degrees (the DOM's) from its altitude
/// (radians from the surface) and azimuth (radians, clockwise from the
/// right in a y-down view).
fn tilt(altitude: f64, azimuth: f64) -> (f32, f32) {
    let t = altitude.tan();
    if !t.is_finite() || t <= 0.0 {
        return (0.0, 0.0);
    }
    let x = (azimuth.cos() / t).atan().to_degrees();
    let y = (azimuth.sin() / t).atan().to_degrees();
    (x as f32, y as f32)
}

#[cfg(test)]
mod tests {
    use nsh_core::{PanActivation, PanDirection, PanEdge, Points, geometry::point};

    use super::{
        decide_horizontal_pan_move, holds_back_inner_horizontal_scroll,
        scroll_can_move_horizontally,
    };

    #[test]
    fn non_overflowing_horizontal_scroll_never_blocks_outer_pan() {
        // Short chip row / code block (even with alwaysBounceHorizontal enabled by default).
        assert!(!scroll_can_move_horizontally(
            200.0, 300.0, 0.0, 0.0, 0.0, -15.0
        ));
        assert!(!scroll_can_move_horizontally(
            200.0, 300.0, 0.0, 0.0, 0.0, 15.0
        ));
        assert!(!scroll_can_move_horizontally(
            300.0, 300.0, 0.0, 0.0, 0.0, -15.0
        ));
        assert!(!scroll_can_move_horizontally(
            300.0, 300.0, 0.0, 0.0, 0.0, 15.0
        ));
    }

    #[test]
    fn overflowing_horizontal_scroll_blocks_only_in_movable_directions() {
        // Wide carousel (content 900 in 300 viewport -> offset range [0, 600]).
        // At start: dragging right (opening a drawer) passes through; dragging left scrolls.
        assert!(!scroll_can_move_horizontally(
            900.0, 300.0, 0.0, 0.0, 0.0, 15.0
        ));
        assert!(scroll_can_move_horizontally(
            900.0, 300.0, 0.0, 0.0, 0.0, -15.0
        ));

        // In the middle: both directions scroll the carousel.
        assert!(scroll_can_move_horizontally(
            900.0, 300.0, 0.0, 0.0, 200.0, 15.0
        ));
        assert!(scroll_can_move_horizontally(
            900.0, 300.0, 0.0, 0.0, 200.0, -15.0
        ));

        // At right end: dragging left passes through; dragging right scrolls back.
        assert!(!scroll_can_move_horizontally(
            900.0, 300.0, 0.0, 0.0, 600.0, -15.0
        ));
        assert!(scroll_can_move_horizontally(
            900.0, 300.0, 0.0, 0.0, 600.0, 15.0
        ));

        // Content insets extend the scrollable range [-16, -4].
        assert!(!scroll_can_move_horizontally(
            280.0, 300.0, 16.0, 16.0, -16.0, 10.0
        ));
        assert!(scroll_can_move_horizontally(
            280.0, 300.0, 16.0, 16.0, -16.0, -10.0
        ));
        assert!(!scroll_can_move_horizontally(
            280.0, 300.0, 16.0, 16.0, -4.0, -10.0
        ));
        assert!(scroll_can_move_horizontally(
            280.0, 300.0, 16.0, 16.0, -4.0, 10.0
        ));

        // Zero or non-finite dx never yields.
        assert!(!scroll_can_move_horizontally(
            900.0, 300.0, 0.0, 0.0, 200.0, 0.0
        ));
        assert!(!scroll_can_move_horizontally(
            900.0,
            300.0,
            0.0,
            0.0,
            200.0,
            f64::NAN
        ));
    }

    #[test]
    fn inner_horizontal_scroll_waits_for_outer_pan_when_short_or_at_edge() {
        // Short chip row with alwaysBounceHorizontal enabled (content 200 <= bounds 300):
        // must wait for outer pan (even with activeOffsetX: 40 > UIKit's ~10pt slop)
        // in every horizontal direction so it cannot rubber-band before the gate decides.
        for dir in [None, Some(PanDirection::Left), Some(PanDirection::Right)] {
            assert!(holds_back_inner_horizontal_scroll(
                dir, false, 200.0, 300.0, 0.0, 0.0, 0.0,
            ));
        }

        // Wide carousel (content 900 in 300 viewport -> offset [0, 600]):
        // Middle (offset 200): can scroll both ways, so never held back (zero dead zone).
        for dir in [None, Some(PanDirection::Left), Some(PanDirection::Right)] {
            assert!(!holds_back_inner_horizontal_scroll(
                dir, false, 900.0, 300.0, 0.0, 0.0, 200.0,
            ));
        }
        // Left edge (offset 0): held back for Right or bidirectional pan (cannot scroll right),
        // not held back for Left-only pan (can scroll left immediately).
        assert!(holds_back_inner_horizontal_scroll(
            None, false, 900.0, 300.0, 0.0, 0.0, 0.0,
        ));
        assert!(holds_back_inner_horizontal_scroll(
            Some(PanDirection::Right),
            false,
            900.0,
            300.0,
            0.0,
            0.0,
            0.0,
        ));
        assert!(!holds_back_inner_horizontal_scroll(
            Some(PanDirection::Left),
            false,
            900.0,
            300.0,
            0.0,
            0.0,
            0.0,
        ));
        // Right edge (offset 600): mirror of left edge.
        assert!(holds_back_inner_horizontal_scroll(
            Some(PanDirection::Left),
            false,
            900.0,
            300.0,
            0.0,
            0.0,
            600.0,
        ));
        assert!(!holds_back_inner_horizontal_scroll(
            Some(PanDirection::Right),
            false,
            900.0,
            300.0,
            0.0,
            0.0,
            600.0,
        ));
        // Mirrored scroll view flips the physical drag direction mapped to offset_x.
        assert!(holds_back_inner_horizontal_scroll(
            Some(PanDirection::Left),
            true,
            900.0,
            300.0,
            0.0,
            0.0,
            0.0,
        ));
        assert!(!holds_back_inner_horizontal_scroll(
            Some(PanDirection::Right),
            true,
            900.0,
            300.0,
            0.0,
            0.0,
            0.0,
        ));
    }

    #[test]
    fn large_active_offset_yields_early_to_scrollable_direction_without_stalling() {
        let zero = point(Points(0.0), Points(0.0));
        // Wide carousel at its left edge (offset 0 of [0, 600]):
        // dragging left (dx < 0) can scroll; dragging right (dx > 0) cannot.
        let at_left_edge = |dx| scroll_can_move_horizontally(900.0, 300.0, 0.0, 0.0, 0.0, dx);
        // Short chip row (content 200 <= bounds 300): cannot scroll either way.
        let short_row = |dx| scroll_can_move_horizontally(200.0, 300.0, 0.0, 0.0, 0.0, dx);

        let horiz_40 = PanActivation::horizontal(Points(40.0), Points(10.0));
        let right_40 = PanActivation::default()
            .direction(PanDirection::Right)
            .active_offset_x(Points(40.0))
            .fail_offset_y(Points(10.0));

        for activation in [horiz_40, right_40] {
            // Below MIN_DISTANCE (10pt), stay undecided in both directions.
            assert_eq!(
                decide_horizontal_pan_move(
                    activation,
                    zero,
                    point(Points(-9.0), Points(0.0)),
                    at_left_edge,
                ),
                None
            );
            // Dragging left past 10pt toward scrollable content fails immediately
            // instead of stalling until the 40pt activeOffsetX.
            assert_eq!(
                decide_horizontal_pan_move(
                    activation,
                    zero,
                    point(Points(-11.0), Points(0.0)),
                    at_left_edge,
                ),
                Some(false)
            );
            // Dragging right at the left edge cannot scroll the carousel, so it
            // stays undecided at 15pt and activates once past 40pt.
            assert_eq!(
                decide_horizontal_pan_move(
                    activation,
                    zero,
                    point(Points(15.0), Points(0.0)),
                    at_left_edge,
                ),
                None
            );
            assert_eq!(
                decide_horizontal_pan_move(
                    activation,
                    point(Points(15.0), Points(0.0)),
                    point(Points(41.0), Points(0.0)),
                    at_left_edge,
                ),
                Some(true)
            );
            // Short non-overflowing row never fails early before 40pt.
            assert_eq!(
                decide_horizontal_pan_move(
                    activation,
                    zero,
                    point(Points(-15.0), Points(0.0)),
                    short_row,
                ),
                None
            );
            // Vertical drag past failOffsetY still fails via PanActivation.
            assert_eq!(
                decide_horizontal_pan_move(
                    activation,
                    zero,
                    point(Points(0.0), Points(11.0)),
                    short_row,
                ),
                Some(false)
            );
        }

        // Small activeOffsetX (< MIN_DISTANCE) still yields at activation.
        let horiz_5 = PanActivation::horizontal(Points(5.0), Points(10.0));
        assert_eq!(
            decide_horizontal_pan_move(
                horiz_5,
                zero,
                point(Points(-6.0), Points(0.0)),
                at_left_edge,
            ),
            Some(false)
        );
        assert_eq!(
            decide_horizontal_pan_move(
                horiz_5,
                zero,
                point(Points(6.0), Points(0.0)),
                at_left_edge,
            ),
            Some(true)
        );

        // Edge pans never yield to inner horizontal scroll views.
        let edge_40 = PanActivation::default()
            .edge(PanEdge::Left)
            .active_offset_x(Points(40.0));
        assert_eq!(
            decide_horizontal_pan_move(
                edge_40,
                zero,
                point(Points(-15.0), Points(0.0)),
                at_left_edge,
            ),
            None
        );
        assert_eq!(
            decide_horizontal_pan_move(edge_40, zero, point(Points(41.0), Points(0.0)), |_| true,),
            Some(true)
        );
    }
}
