//! The decisions of pointer input the desktop backends share, over plain
//! data: what a pointer going down may start along the views under it
//! ([`Grab`]: touch listeners, pans, scroll drags, a pinch, `PRESSED`
//! views, a `panActivation` [`Gate`]), when a drag starts and which
//! candidate takes it ([`Candidate`], [`startable`]), a press's events
//! ([`Press`]), a finger's consecutive taps, hover changes, hit areas, two-finger pinch / rotation
//! ([`Pinch`]), wheel latching, Ctrl + wheel zoom steps and velocities.
//!
//! The backends keep the event flow over their own views and surfaces:
//! hit testing through their toolkit's geometry, reporting touches and
//! events, driving their scroll views and animations, timers. The
//! Windows, GPUI, Linux and macOS backends use it.

use crate::{
    AuxClickButton, Bounds, EdgeInsets, EventKind, EventMask, GestureValues, NodeId, PanActivation,
    Point, Points, ROOT_ID, Size, ViewKind,
    geometry::{Radians, point},
    tailwind::state::{FOCUSED, HOVERED, PRESSED},
};

/// Distance a pointer moves before a pan or scroll drag starts.
pub const PAN_SLOP: Points = Points(6.0);
/// Distance a pointer moves before its press is cancelled.
pub const PRESS_SLOP: Points = Points(10.0);
/// How far outside the pressed view (and its hit slop) a release still
/// counts as a press.
pub const PRESS_RETENTION: Points = Points(8.0);
/// How far apart a finger may go down for two taps to be consecutive: more
/// than a mouse's few pixels, as a finger never lands twice at one place.
/// `Editor` and `RichEditor` take a double tap within the same distance.
#[doc(hidden)]
pub const TAP_SLOP: Points = Points(24.0);
/// Mouse wheel notches this close together (ms) are one scroll: they stay
/// on the scroll view the first one moved.
pub const WHEEL_LATCH: f64 = 200.0;
/// A precise (touchpad) scroll without phases ends once its deltas stop
/// for this long (ms).
pub const TOUCHPAD_IDLE: f64 = 150.0;
/// Scale one Ctrl + wheel notch pinches by.
pub const ZOOM_STEP: f32 = 1.1;
/// Points of one wheel notch at Windows' default (three lines of 16
/// points): Ctrl + wheel deltas in points are counted in these.
pub const ZOOM_NOTCH: Points = Points(48.0);
/// A Ctrl + wheel pinch ends once the notches stop for this long (ms).
pub const ZOOM_IDLE: u64 = 300;
/// Delay before `onPressDown` for touches inside scroll views (ms).
pub const SCROLL_PRESS_DELAY: u64 = 130;
/// Default `delayLongPress` (ms).
pub const LONG_PRESS: f32 = 500.0;
/// Velocities are measured over this many milliseconds.
pub const VELOCITY_WINDOW: f64 = 100.0;
/// Minimum duration a completed short press holds its `PRESSED` visual
/// state so a same-turn tap-to-click renders `:active` feedback.
pub const TAP_FEEDBACK: std::time::Duration = std::time::Duration::from_millis(64);

/// How long to hold a completed short press's `PRESSED` state after a
/// pointer release `elapsed` after the press began; `None` when the press
/// lasted at least [`TAP_FEEDBACK`], was `cancelled`, or visual feedback
/// must end `immediate`ly (reduced motion, automated tests).
pub fn tap_feedback_delay(
    elapsed: std::time::Duration,
    cancelled: bool,
    immediate: bool,
) -> Option<std::time::Duration> {
    if cancelled || immediate {
        return None;
    }
    TAP_FEEDBACK.checked_sub(elapsed).filter(|d| !d.is_zero())
}

/// Whether `at` stays within Euclidean [`PRESS_SLOP`] of `start`.
#[inline]
pub fn within_press_slop(start: Point<Points>, at: Point<Points>) -> bool {
    (at.x.0 - start.x.0).hypot(at.y.0 - start.y.0) <= PRESS_SLOP.0
}

/// Next release sequence tag for [`AuxClickEvent::with_press_target`].
#[doc(hidden)]
pub fn next_aux_sequence() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Completed non-primary mouse release from [`AuxClickTracker::release`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuxClickRelease<V> {
    /// Monotonic release sequence tag shared by all listeners of this release.
    pub sequence: u64,
    /// Original pressed view (innermost entry of the press hit chain).
    pub target: V,
    /// Live listening views from the nearest live shared ancestor outward.
    pub listeners: Vec<V>,
}

/// Tracks active non-primary mouse button presses for [`EventKind::AuxClick`]
/// independently by `(surface, pointer, button)`.
///
/// Crossing [`PRESS_SLOP`] irreversibly drops an active press so moving back
/// near the origin cannot revive it. On release, [`Self::release`] returns the
/// original press target and the live listening views from the nearest live
/// view shared by the press and release hit chains outwards, provided the
/// original press target is still live.
#[derive(Debug, Clone)]
pub struct AuxClickTracker<V, S = NodeId, P = u32> {
    entries: Vec<AuxPressEntry<V, S, P>>,
}

#[derive(Debug, Clone)]
struct AuxPressEntry<V, S, P> {
    surface: S,
    pointer: P,
    button: AuxClickButton,
    start: Point<Points>,
    chain: Vec<V>,
}

impl<V, S, P> Default for AuxClickTracker<V, S, P> {
    fn default() -> Self {
        Self::new()
    }
}

impl<V, S, P> AuxClickTracker<V, S, P> {
    /// An empty tracker.
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Whether no non-primary press is currently tracked.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Cancels every tracked press across all surfaces and pointers.
    pub fn cancel_all(&mut self) {
        self.entries.clear();
    }

    /// Cancels tracked presses of `button` across all surfaces and pointers.
    pub fn cancel_any_button(&mut self, button: AuxClickButton) {
        self.entries.retain(|entry| entry.button != button);
    }

    /// Cancels every tracked press whose original target satisfies
    /// `is_removed`.
    pub fn cancel_removed(&mut self, mut is_removed: impl FnMut(&V) -> bool) {
        self.entries
            .retain(|entry| !entry.chain.first().is_some_and(&mut is_removed));
    }
}

impl<V, S: PartialEq, P> AuxClickTracker<V, S, P> {
    /// Cancels every tracked press on `surface` (for example when that window
    /// loses activation or closes).
    pub fn cancel_surface(&mut self, surface: &S) {
        self.entries.retain(|entry| entry.surface != *surface);
    }

    /// Cancels tracked presses of `button` on `surface` (for example when a
    /// bubble-phase gesture on that window claims back navigation).
    pub fn cancel_surface_button(&mut self, surface: &S, button: AuxClickButton) {
        self.entries
            .retain(|entry| !(entry.surface == *surface && entry.button == button));
    }
}

impl<V, S: PartialEq, P: PartialEq> AuxClickTracker<V, S, P> {
    /// Records a non-primary `button` press at `start` with `chain` (hit view
    /// first, then ancestors outward), replacing any stale entry for the same
    /// `(surface, pointer, button)`. An empty `chain` records nothing.
    pub fn press(
        &mut self,
        surface: S,
        pointer: P,
        button: AuxClickButton,
        start: Point<Points>,
        chain: Vec<V>,
    ) {
        self.cancel_button(&surface, &pointer, button);
        if !chain.is_empty() {
            self.entries.push(AuxPressEntry {
                surface,
                pointer,
                button,
                start,
                chain,
            });
        }
    }

    /// Updates `pointer` on `surface` to `at`, irreversibly cancelling any
    /// tracked button on that pointer whose distance from its press origin
    /// exceeds [`PRESS_SLOP`].
    pub fn move_pointer(&mut self, surface: &S, pointer: &P, at: Point<Points>) {
        self.entries.retain(|entry| {
            !(entry.surface == *surface
                && entry.pointer == *pointer
                && !within_press_slop(entry.start, at))
        });
    }

    /// Cancels a single `(surface, pointer, button)` sequence.
    pub fn cancel_button(&mut self, surface: &S, pointer: &P, button: AuxClickButton) {
        self.entries.retain(|entry| {
            !(entry.surface == *surface && entry.pointer == *pointer && entry.button == button)
        });
    }

    /// Cancels every tracked button for `pointer` on `surface` (pointer
    /// capture loss or `pointercancel`).
    pub fn cancel_pointer(&mut self, surface: &S, pointer: &P) {
        self.entries
            .retain(|entry| !(entry.surface == *surface && entry.pointer == *pointer));
    }
}

impl<V: Clone + PartialEq, S: PartialEq, P: PartialEq> AuxClickTracker<V, S, P> {
    /// Completes `(surface, pointer, button)` at `at` over `release_chain`
    /// (innermost first), returning the original press target and the live
    /// views listening to [`EventKind::AuxClick`] from the nearest live shared
    /// ancestor outward, or `None` when cancelled or unlistened.
    #[allow(clippy::too_many_arguments)]
    pub fn release(
        &mut self,
        surface: &S,
        pointer: &P,
        button: AuxClickButton,
        at: Point<Points>,
        release_chain: &[V],
        mut is_live: impl FnMut(&V) -> bool,
        mut listens: impl FnMut(&V) -> bool,
    ) -> Option<AuxClickRelease<V>> {
        let index = self.entries.iter().position(|entry| {
            entry.surface == *surface && entry.pointer == *pointer && entry.button == button
        })?;
        let entry = self.entries.swap_remove(index);
        if !within_press_slop(entry.start, at) {
            return None;
        }
        let target = entry.chain.first()?.clone();
        if !is_live(&target) {
            return None;
        }
        let shared = release_chain
            .iter()
            .position(|view| is_live(view) && entry.chain.contains(view))?;
        let listeners: Vec<V> = release_chain[shared..]
            .iter()
            .filter(|view| is_live(view) && listens(view))
            .cloned()
            .collect();
        if listeners.is_empty() {
            return None;
        }
        Some(AuxClickRelease {
            sequence: next_aux_sequence(),
            target,
            listeners,
        })
    }
}

/// Estimates a pointer's velocity from its recent positions (points).
#[derive(Debug, Clone, Copy, Default)]
pub struct VelocityTracker {
    samples: [(f64, f32, f32); VelocityTracker::LEN],
    count: usize,
    head: usize,
}

impl VelocityTracker {
    const LEN: usize = 16;

    /// The pointer is `at` a point at `time` (ms).
    pub fn add(&mut self, time: f64, at: Point<Points>) {
        self.samples[self.head] = (time, at.x.0, at.y.0);
        self.head = (self.head + 1) % Self::LEN;
        self.count = (self.count + 1).min(Self::LEN);
    }

    /// Points per second over the last [`VELOCITY_WINDOW`] ms (zero after
    /// a pause).
    pub fn velocity(&self) -> (f32, f32) {
        if self.count < 2 {
            return (0.0, 0.0);
        }
        let at = |i: usize| self.samples[(self.head + Self::LEN - 1 - i) % Self::LEN];
        let newest = at(0);
        let mut oldest = newest;
        for i in 1..self.count {
            let s = at(i);
            if newest.0 - s.0 > VELOCITY_WINDOW {
                break;
            }
            oldest = s;
        }
        let dt = newest.0 - oldest.0;
        if dt < 1.0 {
            return (0.0, 0.0);
        }
        let k = (1000.0 / dt) as f32;
        ((newest.1 - oldest.1) * k, (newest.2 - oldest.2) * k)
    }
}

// --- Drags --------------------------------------------------------------------------

/// What a drag on a view may start.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Candidate {
    /// A pan along these axes (both when it only has listeners).
    Pan {
        /// It pans horizontally.
        x: bool,
        /// It pans vertically.
        y: bool,
        /// The view's `panActivation`, which decides instead of the axes.
        #[doc(hidden)]
        activation: Option<PanActivation>,
    },
    /// A scroll view.
    Scroll {
        /// It scrolls horizontally.
        horizontal: bool,
    },
}

impl Candidate {
    /// Whether a drag by `(dx, dy)` starts it: single-axis pans and scroll
    /// views take mostly-along-their-axis movements, so a horizontal pan
    /// coexists with a vertical scroll view around it; a pan with a
    /// `panActivation` starts when that activates.
    pub fn accepts(self, dx: Points, dy: Points) -> bool {
        let horizontal = dx.0.abs() > dy.0.abs();
        match self {
            Candidate::Pan {
                activation: Some(activation),
                ..
            } => activation.decide(dx, dy) == Some(true),
            Candidate::Pan { x, y, .. } => (x && y) || (x && horizontal) || (y && !horizontal),
            Candidate::Scroll { horizontal: h } => h == horizontal,
        }
    }

    /// The pan a view with gesture `values`, `events` and `activation`
    /// starts: along the axes it drives values of, or both when it only
    /// listens, as its activation decides when it has one. For the
    /// backends.
    #[doc(hidden)]
    pub fn pan(
        values: &GestureValues,
        events: EventMask,
        activation: Option<PanActivation>,
    ) -> Option<Candidate> {
        let pans = values.pan_x.is_some()
            || values.pan_y.is_some()
            || events.contains(EventKind::PanStart)
            || events.contains(EventKind::PanEnd);
        pans.then(|| {
            let (x, y) = match (values.pan_x.is_some(), values.pan_y.is_some()) {
                (false, false) => (true, true),
                axes => axes,
            };
            Candidate::Pan { x, y, activation }
        })
    }
}

/// The `panActivation` the gate of a view with gesture `values`, `events`
/// and `activation` decides with: its activation while something follows
/// it, the view's own native pan (`pan` values, `onPanStart` /
/// `onPanEnd`) or its responder (`onTouch`: the responder system, Rust
/// claims); none otherwise. A view whose pan is off (`pan_enabled(false)`)
/// then leaves the drags to its content and to the views around it, as
/// with no activation (a stack's swipe back inside a drawer). For the
/// backends.
#[doc(hidden)]
pub fn gate_activation(
    values: &GestureValues,
    events: EventMask,
    activation: Option<PanActivation>,
) -> Option<PanActivation> {
    activation.filter(|_| {
        events.contains(EventKind::Touch) || Candidate::pan(values, events, None).is_some()
    })
}

/// A view's `panActivation` deciding on a pointer's drag.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Gate {
    id: NodeId,
    activation: PanActivation,
    outer: usize,
    /// The pointer's offset at the last step.
    last: Point<Points>,
}

impl Gate {
    /// The gate of view `id`, whose candidates from index `outer` on are
    /// around it: they wait for its pan to fail.
    pub fn new(id: NodeId, activation: PanActivation, outer: usize) -> Gate {
        Gate {
            id,
            activation,
            outer,
            last: Point::default(),
        }
    }

    /// The index of the first candidate around the gated view.
    pub fn outer(&self) -> usize {
        self.outer
    }

    /// Decides on a drag by `(dx, dy)` from where the pointer went down:
    /// the gated view when its pan activates (the candidates around it are
    /// dropped), and whether the gate is still undecided.
    pub fn decide<V, C>(
        &self,
        candidates: &mut Vec<(V, C)>,
        dx: Points,
        dy: Points,
    ) -> (Option<NodeId>, bool) {
        self.apply(candidates, self.activation.decide(dx, dy))
    }

    fn apply<V, C>(
        &self,
        candidates: &mut Vec<(V, C)>,
        decision: Option<bool>,
    ) -> (Option<NodeId>, bool) {
        match decision {
            Some(true) => {
                candidates.truncate(self.outer);
                (Some(self.id), false)
            }
            Some(false) => (None, false),
            None => (None, true),
        }
    }

    /// [`Gate::decide`] on a pointer's gate, which stays only while
    /// undecided: the view whose pan activated. The move since the last
    /// step is judged along its line ([`PanActivation::decide_move`]).
    pub fn step<V, C>(
        gate: &mut Option<Gate>,
        candidates: &mut Vec<(V, C)>,
        dx: Points,
        dy: Points,
    ) -> Option<NodeId> {
        let mut g = gate.take()?;
        let to = crate::geometry::point(dx, dy);
        let decision = g.activation.decide_move(g.last, to);
        g.last = to;
        let (id, undecided) = g.apply(candidates, decision);
        if let Some(id) = id {
            log::debug!(target: "nsh::input", "panActivation of {id} activated");
        }
        if undecided {
            *gate = Some(g);
        }
        id
    }
}

/// The candidate a drag by `(dx, dy)` past the pan slop starts, innermost
/// first: while `gate` decides, those around it wait, and so do those
/// around a pan whose `panActivation` has not decided yet.
pub fn startable<'a, V>(
    candidates: &'a [(V, Candidate)],
    gate: Option<&Gate>,
    dx: Points,
    dy: Points,
) -> Option<&'a (V, Candidate)> {
    pick(candidates, gate, dx, dy).ok().flatten()
}

/// Whether a drag by `(dx, dy)` past the pan slop that starts nothing
/// leaves the pointer waiting for a later move: while its gate decides, or
/// a pan whose `panActivation` has not decided yet comes before any
/// candidate that starts. Otherwise its drags are over. For the backends.
#[doc(hidden)]
pub fn waits<V>(
    candidates: &[(V, Candidate)],
    gate: Option<&Gate>,
    dx: Points,
    dy: Points,
) -> bool {
    gate.is_some() || pick(candidates, gate, dx, dy).is_err()
}

/// Whether view `activated`, whose gate just activated, takes the
/// pointer's drag as its JS responder alone, so that nothing native starts:
/// unless its own native pan (`pan` values, `onPanStart`) follows the
/// activation, the one pan with a `panActivation` among the `candidates`
/// the gate left (those inside the gated view, and its own). For the
/// backends.
#[doc(hidden)]
pub fn activation_frees<V>(activated: Option<NodeId>, candidates: &[(V, Candidate)]) -> bool {
    activated.is_some()
        && !candidates.iter().any(|(_, c)| {
            matches!(
                c,
                Candidate::Pan {
                    activation: Some(_),
                    ..
                }
            )
        })
}

/// [`startable`], or `Err` while a pan's `panActivation` has not decided.
fn pick<'a, V>(
    candidates: &'a [(V, Candidate)],
    gate: Option<&Gate>,
    dx: Points,
    dy: Points,
) -> Result<Option<&'a (V, Candidate)>, ()> {
    let open = gate.map_or(candidates.len(), Gate::outer);
    for candidate in &candidates[..open] {
        let decision = match candidate.1 {
            Candidate::Pan {
                activation: Some(activation),
                ..
            } => activation.decide(dx, dy),
            c => Some(c.accepts(dx, dy)),
        };
        match decision {
            Some(true) => return Ok(Some(candidate)),
            Some(false) => {}
            None => return Err(()),
        }
    }
    Ok(None)
}

/// One view around a pointer going down, as [`Grab::add`] reads it.
#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub struct Link {
    /// The view's node.
    pub id: NodeId,
    /// The events it listens to.
    pub events: EventMask,
    /// The interaction states it tracks.
    pub tracked: u16,
    /// Its native gesture values.
    pub values: GestureValues,
    /// It scrolls: horizontally or not.
    pub scroll: Option<bool>,
    /// Its `panActivation`.
    pub pan_activation: Option<PanActivation>,
}

impl Link {
    /// A view with these props.
    pub fn new(
        id: NodeId,
        events: EventMask,
        tracked: u16,
        values: GestureValues,
        scroll: Option<bool>,
        pan_activation: Option<PanActivation>,
    ) -> Link {
        Link {
            id,
            events,
            tracked,
            values,
            scroll,
            pan_activation,
        }
    }
}

/// How a pointer went down, for [`Grab::add`].
#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub struct GrabOptions {
    /// A finger or a pen: it drags scroll views.
    pub touch: bool,
    /// An item that handles its own pointer took it (a hosted widget, a
    /// text field): no pans, scroll drags or gates.
    pub native: bool,
    /// It selects text: no pans or scroll drags.
    pub selects: bool,
    /// No other pointer is down: the gate follows the first pointer only.
    pub first: bool,
    /// Where the pointer went down in the surface, and the surface's size:
    /// an edge pan ([`PanActivation::edge`]) starts only at its edge, and
    /// never without these.
    #[doc(hidden)]
    pub start: Option<(Point<Points>, Size<Points>)>,
}

impl GrabOptions {
    /// Options of a pointer.
    pub fn new(touch: bool, native: bool, selects: bool, first: bool) -> GrabOptions {
        GrabOptions {
            touch,
            native,
            selects,
            first,
            start: None,
        }
    }

    /// The pointer went down `at` in a surface of `size`
    /// ([`GrabOptions::start`]).
    #[doc(hidden)]
    pub fn start(mut self, at: Point<Points>, size: Size<Points>) -> GrabOptions {
        self.start = Some((at, size));
        self
    }

    /// Whether the pointer may start the pans of a view with `activation`:
    /// an edge pan's only from its edge.
    fn admits(&self, activation: Option<PanActivation>) -> bool {
        match (activation, self.start) {
            (Some(a), Some((at, size))) => a.starts_at(at, size),
            (Some(a), None) => a.edge.is_none(),
            (None, _) => true,
        }
    }
}

/// What a pointer going down finds along the views under it, innermost
/// first.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Grab<V> {
    /// The views that listen to touches.
    pub path: Vec<NodeId>,
    /// What a drag may start.
    pub candidates: Vec<(V, Candidate)>,
    /// The view a second finger would pinch / rotate.
    pub pinch: Option<V>,
    /// Views that track `PRESSED`.
    pub pressed: Vec<V>,
    /// A scroll view is around it.
    pub in_scroll: bool,
    /// The `panActivation` around it.
    pub gate: Option<Gate>,
}

impl<V> Default for Grab<V> {
    fn default() -> Self {
        Grab {
            path: Vec::new(),
            candidates: Vec::new(),
            pinch: None,
            pressed: Vec::new(),
            in_scroll: false,
            gate: None,
        }
    }
}

impl<V: Clone> Grab<V> {
    /// Takes in the next view outwards.
    pub fn add(&mut self, view: &V, link: &Link, options: GrabOptions) {
        if link.events.contains(EventKind::Touch) {
            self.path.push(link.id);
        }
        if link.tracked & PRESSED != 0 {
            self.pressed.push(view.clone());
        }
        // A pointer away from an edge pan's edge starts neither of its pans.
        let pans = options.admits(link.pan_activation);
        if pans
            && !options.native
            && !options.selects
            && let Some(pan) = Candidate::pan(&link.values, link.events, link.pan_activation)
        {
            self.candidates.push((view.clone(), pan));
        }
        if let Some(horizontal) = link.scroll {
            self.in_scroll = true;
            // Dragging the content is a touchscreen's way to scroll; on the
            // desktop the mouse's drags are the app's.
            if options.touch && !options.native && !options.selects {
                self.candidates
                    .push((view.clone(), Candidate::Scroll { horizontal }));
            }
        }
        if self.pinch.is_none() && transforms(&link.values, link.events) != (false, false) {
            self.pinch = Some(view.clone());
        }
        if self.gate.is_none()
            && pans
            && options.first
            && !options.native
            && let Some(activation) =
                gate_activation(&link.values, link.events, link.pan_activation)
        {
            self.gate = Some(Gate::new(link.id, activation, self.candidates.len()));
        }
    }
}

// --- Presses ------------------------------------------------------------------------

/// Whether `events` hold a press listener.
pub fn has_press(events: EventMask) -> bool {
    [
        EventKind::Press,
        EventKind::LongPress,
        EventKind::PressDown,
        EventKind::PressUp,
    ]
    .into_iter()
    .any(|k| events.contains(k))
}

/// Whether `events` hold a tap listener: a press listener other than
/// `onLongPress`.
pub fn has_tap(events: EventMask) -> bool {
    [EventKind::Press, EventKind::PressDown, EventKind::PressUp]
        .into_iter()
        .any(|k| events.contains(k))
}

/// Whether a press on the views under the pointer (innermost first, each
/// with its kind, events and `focusable`) leaves the text selected
/// elsewhere in the window selected: it is on a control, whose action may
/// be about that text (a Reply button quoting it).
///
/// AppKit, GTK, Win32 and the browsers keep a selection while a button is
/// pressed. A press on blank space ends it, as in a browser page, and so
/// does one on a view that handles the pointer or the keyboard itself: a
/// field, an `Editor` or a slider (it hears touches), a `focusable` view
/// without `onPress`. Copy is about that view's text from then on.
#[doc(hidden)]
pub fn keeps_selection(
    views: impl IntoIterator<Item = (ViewKind, EventMask, Option<bool>)>,
) -> bool {
    for (kind, events, focusable) in views {
        if kind == ViewKind::Input || events.contains(EventKind::Touch) {
            return false;
        }
        if events.contains(EventKind::Press) {
            return true;
        }
        if focusable == Some(true) {
            return false;
        }
        if has_press(events) {
            return true;
        }
    }
    false
}

/// The press of the views under the pointer, innermost first, each with
/// its node, events, `delayLongPress` and whether it is disabled.
///
/// The innermost enabled view with a press listener gets the press. When
/// it listens only to `onLongPress`, as on the Web, iOS and Android a long
/// press recognizer does not take the taps of the views around it: the
/// taps go to the nearest enabled view outside it with a tap listener,
/// and the long press stays with it.
pub fn pick_press<V>(
    views: impl IntoIterator<Item = (V, NodeId, EventMask, Option<f32>, bool)>,
    generation: u64,
) -> Option<Press<V>> {
    let mut long: Option<Press<V>> = None;
    for (view, node, events, delay, disabled) in views {
        if disabled || !has_press(events) {
            continue;
        }
        match &long {
            None if has_tap(events) => {
                return Some(Press::new(view, node, events, delay, generation));
            }
            None => long = Some(Press::new(view, node, events, delay, generation)),
            Some(inner) if has_tap(events) => {
                let mut events = events;
                events.set(EventKind::LongPress, true);
                let mut press = Press::new(view, node, events, Some(inner.long_delay), generation);
                press.long_node = Some(inner.node);
                return Some(press);
            }
            Some(_) => {}
        }
    }
    long
}

/// A press in progress on a view `V`.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Press<V> {
    /// The view whose bounds the press must end in (the text view for a
    /// span).
    pub view: V,
    /// The node that gets the events.
    pub node: NodeId,
    /// The events it listens to.
    pub events: EventMask,
    /// Milliseconds before a long press.
    pub long_delay: f32,
    /// `onPressDown` was reported.
    pub pressed: bool,
    /// `onLongPress` was reported: the release is no press.
    pub long: bool,
    /// Tells the press's timers from those of earlier presses.
    pub generation: u64,
    /// The modifier keys held when it went down, sent with its events.
    pub modifiers: crate::keymap::Modifiers,
    /// Consecutive clicks it is (1 for a click, 2 for a double click).
    pub clicks: u32,
    /// The view inside `node` that listens only to `onLongPress` and gets
    /// it, while the taps go to `node` ([`pick_press`]).
    pub long_node: Option<NodeId>,
}

impl<V> Press<V> {
    /// A press of `node` listening to `events`, ended in `view`'s bounds,
    /// with the view's `delayLongPress`.
    pub fn new(
        view: V,
        node: NodeId,
        events: EventMask,
        long_delay: Option<f32>,
        generation: u64,
    ) -> Press<V> {
        Press {
            view,
            node,
            events,
            long_delay: long_delay.unwrap_or(LONG_PRESS),
            pressed: false,
            long: false,
            generation,
            modifiers: crate::keymap::Modifiers::default(),
            clicks: 1,
            long_node: None,
        }
    }

    /// The node that gets an event of `kind`: the long-press-only view
    /// inside for `onLongPress`, else [`Press::node`].
    pub fn target(&self, kind: EventKind) -> NodeId {
        match (kind, self.long_node) {
            (EventKind::LongPress, Some(node)) => node,
            _ => self.node,
        }
    }

    /// The press with the modifier keys held and the consecutive clicks
    /// (at least 1) of the pointer that went down.
    pub fn clicked(mut self, modifiers: crate::keymap::Modifiers, clicks: u32) -> Press<V> {
        self.modifiers = modifiers;
        self.clicks = clicks.max(1);
        self
    }

    /// The press goes in: `onPressDown`, the first time, if it listens.
    pub fn press_in(&mut self) -> Option<EventKind> {
        if self.pressed {
            return None;
        }
        self.pressed = true;
        self.events
            .contains(EventKind::PressDown)
            .then_some(EventKind::PressDown)
    }

    /// The press ends: `onPressUp`, then `onPress` if `fire` (released
    /// inside) and it was no long press, those it listens to.
    pub fn press_out(&mut self, fire: bool) -> impl Iterator<Item = EventKind> + use<V> {
        let was = std::mem::replace(&mut self.pressed, false);
        let up = was && self.events.contains(EventKind::PressUp);
        let press = was && fire && !self.long && self.events.contains(EventKind::Press);
        [
            up.then_some(EventKind::PressUp),
            press.then_some(EventKind::Press),
        ]
        .into_iter()
        .flatten()
    }
}

/// Counts the consecutive taps of fingers, for the [`Press::clicks`] of a
/// touch (iOS has UIKit's `tapCount`, Android a count of its own).
///
/// A press counts on from the last tap: a touch that ended as a press, not
/// one that scrolled, was held long or was cancelled. Every press of a
/// finger uses that tap up, so of two fingers down together at most one
/// counts on from it; the backend resets the counter ([`Default`]) when a
/// finger goes down on nothing pressable.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, Default)]
pub struct TapCounter {
    last: Option<Tap>,
}

#[derive(Debug, Clone, Copy)]
struct Tap {
    node: NodeId,
    start: Point<Points>,
    time: f64,
    count: u32,
}

impl TapCounter {
    /// A finger went down on `node` at `start` (root coordinates) at `time`
    /// (ms): the consecutive taps this is, one more than the last tap when
    /// that went down on the same node, at most `interval` ms (the system's
    /// double-click time) earlier and within [`TAP_SLOP`].
    pub fn press(&mut self, node: NodeId, start: Point<Points>, time: f64, interval: f64) -> u32 {
        let Some(last) = self.last.take() else {
            return 1;
        };
        let (dx, dy) = (start.x.0 - last.start.x.0, start.y.0 - last.start.y.0);
        let follows = last.node == node
            && (0.0..=interval).contains(&(time - last.time))
            && dx.hypot(dy) <= TAP_SLOP.0;
        if follows {
            last.count.saturating_add(1)
        } else {
            1
        }
    }

    /// The press of `node` that went down at `start` at `time` (ms) ended
    /// as tap `count` of its run: the next press counts on from it.
    pub fn tapped(&mut self, node: NodeId, start: Point<Points>, time: f64, count: u32) {
        self.last = Some(Tap {
            node,
            start,
            time,
            count,
        });
    }
}

/// Whether a release at `local` (the pressed view's coordinates) is on a
/// view of `size`, its hit `slop` and [`PRESS_RETENTION`] around them.
pub fn released_inside(local: Point<Points>, size: Size<Points>, slop: EdgeInsets) -> bool {
    let (lx, ly) = (local.x.0, local.y.0);
    let r = PRESS_RETENTION.0;
    lx >= -slop.left.0 - r
        && ly >= -slop.top.0 - r
        && lx <= size.width.0 + slop.right.0 + r
        && ly <= size.height.0 + slop.bottom.0 + r
}

// --- States and hover ---------------------------------------------------------------

/// The interaction states a view that tracks `tracked`
/// ([`crate::MountItem::TrackStates`]) reports: those, and always
/// `FOCUSED`. The core keeps one keyboard focus per surface and works out
/// `focus-within` from it (the views around the focused one, the overlays
/// counting as inside the view the app put them in), so every view the
/// focus reaches tells it, whatever its classes read. A focus change is
/// one report.
pub fn reported_states(tracked: u16) -> u16 {
    tracked | FOCUSED
}

/// Interaction states `states` with `bit` set (or cleared), when the view
/// reports it ([`reported_states`]) and they change.
pub fn next_states(tracked: u16, states: u16, bit: u16, on: bool) -> Option<u16> {
    if reported_states(tracked) & bit == 0 {
        return None;
    }
    let next = if on { states | bit } else { states & !bit };
    (next != states).then_some(next)
}

/// Whether hovering a view that tracks `tracked` and listens to `events`
/// matters: for its `hover:` styles (the `HOVERED` state) or its
/// `onMouseEnter` / `onMouseLeave` / `onMouseMove`.
pub fn hoverable(tracked: u16, events: EventMask) -> bool {
    tracked & HOVERED != 0
        || events.contains(EventKind::MouseEnter)
        || events.contains(EventKind::MouseLeave)
        || events.contains(EventKind::MouseMove)
}

/// The views under the mouse went from `old` to `new` (innermost first):
/// those it left, from the inside out, and those it came over, from the
/// outside in, as with the DOM's `pointerleave` / `pointerenter`.
pub fn hover_changes<'a, V: PartialEq>(
    old: &'a [V],
    new: &'a [V],
) -> (
    impl Iterator<Item = &'a V> + 'a,
    impl Iterator<Item = &'a V> + 'a,
) {
    (
        old.iter().filter(move |v| !new.contains(v)),
        new.iter().rev().filter(move |v| !old.contains(v)),
    )
}

// --- Hit testing --------------------------------------------------------------------

/// Whether the core lays out the children of a view of `kind`, so that
/// they are outside its bounds only in its overflow area.
pub fn laid_out(kind: ViewKind, id: NodeId) -> bool {
    id != ROOT_ID && matches!(kind, ViewKind::View | ViewKind::Text)
}

/// Where a point is relative to a view, for hit testing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct HitArea {
    /// Inside its bounds.
    pub inside: bool,
    /// Inside its bounds and hit slop: the view itself is hit.
    pub in_slop: bool,
    /// Its children are looked into.
    pub children: bool,
}

/// Where `p` (the view's coordinates) is on a view of `size` with hit
/// `slop`, whose descendants cover `overflow` outside it; `clip`: it clips
/// its children; `laid_out`: the core lays them out ([`laid_out`]), else
/// the platform places them (screens, header items) and the core knows no
/// area for them.
pub fn hit_area(
    p: Point<Points>,
    size: Size<Points>,
    slop: EdgeInsets,
    overflow: Option<Bounds<Points>>,
    clip: bool,
    laid_out: bool,
) -> HitArea {
    let (x, y) = (p.x.0, p.y.0);
    let (w, h) = (size.width.0, size.height.0);
    let inside = x >= 0.0 && y >= 0.0 && x < w && y < h;
    let in_slop =
        x >= -slop.left.0 && y >= -slop.top.0 && x < w + slop.right.0 && y < h + slop.bottom.0;
    let children = if clip {
        inside
    } else if laid_out {
        in_slop
            || overflow.is_some_and(|e| {
                x >= e.origin.x.0
                    && y >= e.origin.y.0
                    && x < e.origin.x.0 + e.size.width.0
                    && y < e.origin.y.0 + e.size.height.0
            })
    } else {
        true
    };
    HitArea {
        inside,
        in_slop,
        children,
    }
}

impl HitArea {
    /// The area left by a view's `clipPath` (`clip`) at `p` on a view of
    /// `size`: outside it, neither the view nor anything in it is hit, its
    /// hit slop and its children's overflow included (CSS's `clip-path`).
    pub fn clipped(
        self,
        clip: Option<&crate::ClipPath>,
        p: Point<Points>,
        size: Size<Points>,
    ) -> Self {
        match clip {
            Some(clip) if !clip.contains(size, p) => HitArea::default(),
            _ => self,
        }
    }
}

// --- Pans, pinches and rotations ----------------------------------------------------

/// Whether a view pinches / rotates natively or listens to it.
pub fn transforms(values: &GestureValues, events: EventMask) -> (bool, bool) {
    (
        values.pinch.is_some()
            || events.contains(EventKind::PinchStart)
            || events.contains(EventKind::PinchEnd),
        values.rotation.is_some()
            || events.contains(EventKind::RotationStart)
            || events.contains(EventKind::RotationEnd),
    )
}

/// Two fingers pinching / rotating, from where they began.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Pinch {
    distance: f32,
    angle: f32,
}

impl Pinch {
    /// Fingers at `a` and `b` begin.
    pub fn new(a: Point<Points>, b: Point<Points>) -> Pinch {
        let (dx, dy) = (b.x.0 - a.x.0, b.y.0 - a.y.0);
        Pinch {
            distance: dx.hypot(dy).max(1.0),
            angle: dy.atan2(dx),
        }
    }

    /// The fingers are at `a` and `b`: the scale and the rotation from
    /// where they began.
    pub fn at(&self, a: Point<Points>, b: Point<Points>) -> (f32, Radians) {
        let (dx, dy) = (b.x.0 - a.x.0, b.y.0 - a.y.0);
        (
            dx.hypot(dy) / self.distance,
            Radians(dy.atan2(dx) - self.angle),
        )
    }
}

/// The scale `notches` Ctrl + wheel notches pinch by: one notch is one
/// [`ZOOM_STEP`], scrolling up (negative) zooms in.
pub fn zoom_factor(notches: f32) -> f32 {
    ZOOM_STEP.powf(-notches)
}

// --- Wheels -------------------------------------------------------------------------

/// Whether wheel notches latched to a view at `last` (ms) along
/// `latched_horizontal` still go there at `time`.
pub fn latch_holds(latched_horizontal: bool, last: f64, horizontal: bool, time: f64) -> bool {
    latched_horizontal == horizontal && time - last < WHEEL_LATCH
}

/// How much longer (ms) to wait for the precise scroll whose last delta
/// came at `last` before it ends, or `None` when it ended (or there is
/// none).
pub fn touchpad_wait(last: Option<f64>, now: f64) -> Option<f64> {
    let idle = now - last?;
    (idle < TOUCHPAD_IDLE).then(|| (TOUCHPAD_IDLE - idle).max(1.0))
}

/// The innermost of `views` (innermost first) a wheel by `(dx, dy)`
/// scrolls: `axis` is a view's scroll axis (horizontal or not; `None` for
/// views that do not scroll), `takes` whether a scroll view can move by it
/// (nested views fall through to outer ones at their edges). Scroll views
/// along the wheel's axis take it: a vertical wheel over a carousel
/// scrolls the page around it, as in browsers; horizontal views take
/// vertical wheels only where nothing around scrolls vertically.
/// If no view can move, `at_edge` lets a scroll intent listener take it.
pub fn scroll_target<V>(
    views: Vec<V>,
    dx: Points,
    dy: Points,
    axis: impl Fn(&V) -> Option<bool>,
    takes: impl Fn(&V) -> bool,
    at_edge: impl Fn(&V) -> bool,
) -> Option<V> {
    let horizontal = dx.0.abs() > dy.0.abs();
    let along = |v: &V| axis(v) == Some(horizontal);
    let any_along = views.iter().any(along);
    let eligible = |v: &V| !any_along || along(v);
    let index = views
        .iter()
        .position(|v| eligible(v) && takes(v))
        .or_else(|| views.iter().position(|v| eligible(v) && at_edge(v)))?;
    views.into_iter().nth(index)
}

/// A keyboard scroll prefers a movable view along its axis, then another
/// movable view, then an intent listener along its axis at a boundary.
pub fn key_scroll_target<V>(
    views: impl IntoIterator<Item = V>,
    horizontal: bool,
    axis: impl Fn(&V) -> Option<bool>,
    takes: impl Fn(&V) -> bool,
    at_edge: impl Fn(&V) -> bool,
) -> Option<V> {
    let (mut across, mut edge) = (None, None);
    for view in views {
        let Some(axis) = axis(&view) else { continue };
        if takes(&view) {
            if axis == horizontal {
                return Some(view);
            }
            across.get_or_insert(view);
        } else if axis == horizontal && edge.is_none() && at_edge(&view) {
            edge = Some(view);
        }
    }
    across.or(edge)
}

/// Where a touchpad scroll that begins by `delta` over `views` (innermost
/// first) goes: `target`, the view the backend's own rule picked
/// ([`scroll_target`]), and the scroll views around the pointer that take the
/// scroll's other axis ([`CrossScroll`]). A one-axis scroll view in another
/// across it (a table's columns in its rows, a code block in a page) then
/// moves along both, each by the view that scrolls that way. Without a
/// `target` (nothing can move along the scroll's larger axis), a view across
/// it takes the smaller one, if the fingers mean it too ([`CROSS_JOIN`],
/// past [`CROSS_SLOP`]), and rests while they no longer do.
/// `joins`: whether a view shares a scroll with one across it
/// ([`crate::ScrollBehavior::pans_freely`]): one that snaps, pages or zooms
/// does not (a list scrolled at an angle would turn the page it is on).
/// Plumbing of the backends, not an API for apps.
#[doc(hidden)]
pub fn touchpad_target<V: Clone>(
    views: Vec<V>,
    target: Option<V>,
    delta: Point<Points>,
    axis: impl Fn(&V) -> Option<bool>,
    takes: impl Fn(&V, Point<Points>) -> bool,
    joins: impl Fn(&V) -> bool,
) -> Option<(V, CrossScroll<V>)> {
    let gated = target.is_none();
    let target = target.or_else(|| {
        let (dx, dy) = (delta.x.0.abs(), delta.y.0.abs());
        let horizontal = dx <= dy;
        let (larger, smaller, by) = if horizontal {
            (dy, dx, point(delta.x, Points::ZERO))
        } else {
            (dx, dy, point(Points::ZERO, delta.y))
        };
        if dx + dy < CROSS_SLOP || smaller < larger * CROSS_JOIN {
            return None;
        }
        views
            .iter()
            .find(|v| axis(v) == Some(horizontal) && joins(v) && takes(v, by))
            .cloned()
    })?;
    let mut cross = CrossScroll::around(&target, views, axis, joins);
    cross.gated = gated;
    Some((target, cross))
}

/// The share of a touchpad scroll's movement along one axis from which the
/// other joins it: fingers scrolling a page drift sideways by less.
const CROSS_JOIN: f32 = 0.5;
/// The share below which an axis that joined rests: lower than
/// [`CROSS_JOIN`], so a scroll near that angle does not stutter.
const CROSS_KEEP: f32 = 0.25;
/// What is left of the recent movement [`CrossScroll`] weighs after each
/// event: about five events count, so a scroll that turns is followed soon
/// and a single slanted event decides nothing.
const CROSS_DECAY: f32 = 0.8;
/// Points a touchpad scroll moves before its direction counts: the first
/// events are too small to have one. What its other axis moved until then
/// is kept and goes to the view that joins.
const CROSS_SLOP: f32 = 4.0;

/// The other axis of a touchpad scroll that `view` has: which of the scroll
/// views across that view's axis moves by it, and how far. The scroll views
/// scroll natively along one axis each, so one of them alone loses half of a
/// diagonal scroll. The view across is one under the pointer when the scroll
/// began (what comes under it later stays still) and joins when the fingers
/// move its way on purpose, so a vertical scroll of a page that drifts
/// sideways leaves a strip under the pointer alone. Once it joined it keeps
/// that axis to the end of the scroll, as the first view keeps its own, and
/// glides on by itself. Plumbing of the backends, not an API for apps.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct CrossScroll<V> {
    /// The axis of the view the scroll began on. `None`: nothing is across
    /// it, and it takes everything, as it does alone.
    horizontal: Option<bool>,
    /// The scroll began mostly across that axis, where nothing could move:
    /// the view rests while the fingers hardly move along it.
    gated: bool,
    /// The scroll views across it where the scroll began, innermost first,
    /// without those [`Self::leave`] forgot.
    across: Vec<V>,
    /// The one that joined.
    joined: Option<V>,
    /// It was removed: its axis rests for the rest of the scroll.
    left: bool,
    /// Whether that axis moves now, or rests ([`CROSS_KEEP`]).
    moving: bool,
    /// Recent movement along the first view's axis and across it.
    recent: (f32, f32),
    /// Movement until the direction counts ([`CROSS_SLOP`]), and its part
    /// across.
    slop: f32,
    pending: f32,
}

impl<V> Default for CrossScroll<V> {
    fn default() -> Self {
        Self {
            horizontal: None,
            gated: false,
            across: Vec::new(),
            joined: None,
            left: false,
            moving: false,
            recent: (0.0, 0.0),
            slop: 0.0,
            pending: 0.0,
        }
    }
}

/// One event of a touchpad scroll, shared out by [`CrossScroll::step`].
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq)]
pub struct CrossStep<V> {
    /// What moves the view the scroll began on (zero: nothing does).
    pub own: Point<Points>,
    /// The view across it that moves, and by how much.
    pub across: Option<(V, Point<Points>)>,
    /// That view joins with this event: its scroll begins.
    pub joins: bool,
}

impl<V: Clone> CrossScroll<V> {
    /// The scroll views of `views` (innermost first) across `target`'s
    /// axis, for a scroll that begins on `target`; none when it does not
    /// share one (`joins`, as [`touchpad_target`]'s).
    fn around(
        target: &V,
        views: Vec<V>,
        axis: impl Fn(&V) -> Option<bool>,
        joins: impl Fn(&V) -> bool,
    ) -> Self {
        let Some(horizontal) = axis(target).filter(|_| joins(target)) else {
            return Self::default();
        };
        let across: Vec<V> = views
            .into_iter()
            .filter(|v| axis(v) == Some(!horizontal) && joins(v))
            .collect();
        Self {
            horizontal: (!across.is_empty()).then_some(horizontal),
            across,
            ..Self::default()
        }
    }

    /// Shares an event by `delta` out; `takes`: whether a view can move by
    /// a delta.
    pub fn step(
        &mut self,
        delta: Point<Points>,
        takes: impl Fn(&V, Point<Points>) -> bool,
    ) -> CrossStep<V> {
        let Some(horizontal) = self.horizontal else {
            return CrossStep {
                own: delta,
                across: None,
                joins: false,
            };
        };
        let (mut own, across) = self.split(delta);
        if self.left {
            return CrossStep {
                own,
                across: None,
                joins: false,
            };
        }
        let (along, by) = if horizontal {
            (delta.x.0, delta.y.0)
        } else {
            (delta.y.0, delta.x.0)
        };
        self.recent.0 = self.recent.0 * CROSS_DECAY + along.abs();
        self.recent.1 = self.recent.1 * CROSS_DECAY + by.abs();
        if self.gated && self.recent.0 < self.recent.1 * CROSS_KEEP {
            own = Point::default();
        }
        let still = CrossStep {
            own,
            across: None,
            joins: false,
        };
        if self.slop < CROSS_SLOP {
            self.slop += along.abs() + by.abs();
            self.pending += by;
            if self.slop < CROSS_SLOP {
                return still;
            }
        }
        let pending = std::mem::take(&mut self.pending);
        let share = if self.moving { CROSS_KEEP } else { CROSS_JOIN };
        self.moving = self.recent.1 >= self.recent.0 * share;
        if !self.moving || (by == 0.0 && pending == 0.0) {
            return still;
        }
        // The event that ends the slop brings what came before it too.
        let across = if pending != 0.0 {
            self.across(pending)
        } else {
            across
        };
        let joins = self.joined.is_none();
        if joins {
            self.joined = self.across.iter().find(|v| takes(v, across)).cloned();
        }
        CrossStep {
            own,
            joins: joins && self.joined.is_some(),
            across: self.joined.clone().map(|view| (view, across)),
        }
    }

    /// The view that joined, if one did.
    pub fn joined(&self) -> Option<&V> {
        self.joined.as_ref()
    }

    /// Forgets the views that are `gone`, so none joins later. Returns the
    /// one that had joined, if it is one of them: its axis rests for the rest
    /// of the scroll.
    pub fn leave(&mut self, gone: impl Fn(&V) -> bool) -> Option<V> {
        self.across.retain(|v| !gone(v));
        let joined = self.joined.take_if(|v| gone(v));
        self.left |= joined.is_some();
        joined
    }

    /// The parts of `v` (a delta, a velocity) that are the first view's and
    /// the other's.
    pub fn split(&self, v: Point<Points>) -> (Point<Points>, Point<Points>) {
        let (x, y) = (point(v.x, Points::ZERO), point(Points::ZERO, v.y));
        match self.horizontal {
            None => (v, Point::default()),
            Some(true) => (x, y),
            Some(false) => (y, x),
        }
    }

    fn across(&self, by: f32) -> Point<Points> {
        if self.horizontal == Some(true) {
            point(Points::ZERO, Points(by))
        } else {
            point(Points(by), Points::ZERO)
        }
    }
}

/// The view of `views` (innermost first: the one under the pointer, then
/// the views around it) that hears a wheel (`onWheel`): the nearest that
/// `listens`, and whether it takes the wheel (`true`: nothing scrolls or
/// zooms natively). It takes it when no view nearer, nor itself, is one
/// that `scrolls` (a scroll view, a hosted widget scrolling itself):
/// a canvas inside a page hears the wheel instead of the page scrolling,
/// while a listening scroll view, or a view around one, only observes it.
pub fn wheel_listener<V>(
    views: impl IntoIterator<Item = V>,
    listens: impl Fn(&V) -> bool,
    scrolls: impl Fn(&V) -> bool,
) -> Option<(V, bool)> {
    let mut scroll_seen = false;
    for v in views {
        let scrolls = scrolls(&v);
        if listens(&v) {
            return Some((v, !scroll_seen && !scrolls));
        }
        scroll_seen |= scrolls;
    }
    None
}

/// Whether a listener that [`wheel_listener`] found taking the wheel takes
/// one mostly along the `horizontal` axis, `control` held: a view whose
/// `panActivation` names one axis ([`PanActivation::axis`]) takes only the
/// wheels along it and Ctrl + wheel (zoom), and lets the others reach the
/// scroll views around it, as a horizontal scroll view does: a timeline in
/// a page takes horizontal wheels while vertical ones scroll the page.
/// Views without one take every wheel.
pub fn wheel_along(activation: Option<PanActivation>, horizontal: bool, control: bool) -> bool {
    control
        || activation
            .and_then(|a| a.axis())
            .is_none_or(|axis| axis == horizontal)
}

/// Where a wheel or touchpad event is in a scroll, for [`WheelLatch`].
/// Plumbing of the backends, not an API for apps.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WheelStep {
    /// A touchpad gesture began (macOS' `Began`, GPUI's `Started`): its
    /// first event that moves decides where all of it goes.
    Begin,
    /// A touchpad gesture went on, or the system's momentum after it.
    Continue,
    /// The last event of a gesture (its momentum came to rest, a touchpad
    /// scroll stopped).
    End,
    /// An event outside any gesture: a mouse wheel notch, or a touchpad
    /// scroll where the platform reports no phases (Windows, the web), at
    /// `time` (ms). Steps that keep coming stay where they went: a mouse
    /// wheel's along one axis ([`latch_holds`]), a touchpad's (`precise`)
    /// whichever way they turn, as a touchpad scroll stays on its scroll
    /// view.
    Discrete {
        /// Mostly along the horizontal axis, as the scroll views take it
        /// (Shift turning a mouse's vertical notches horizontal).
        horizontal: bool,
        /// From a touchpad or a high-resolution wheel.
        precise: bool,
        /// When, in ms.
        time: f64,
    },
}

/// One scroll of the wheel or the touchpad stays where it went, as a
/// scroll view's does: a view that took it as `onWheel`
/// ([`wheel_listener`]) keeps the rest of it wherever the pointer goes,
/// and a scroll a scroll view has started is not taken over by a listener
/// that comes under the pointer meanwhile (which then only observes). The
/// backends keep one per surface and decide each event with it before
/// their scroll views do. Plumbing of the backends, not an API for apps.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct WheelLatch<V> {
    state: Option<Latched<V>>,
}

#[derive(Debug, Clone)]
enum Latched<V> {
    /// A gesture began and has not moved yet.
    Undecided,
    /// A gesture the scroll views have.
    Declined,
    /// A gesture a listener took.
    Gesture(V),
    /// Discrete steps a listener took, along `horizontal`, the last at
    /// `last` (ms).
    Steps {
        view: V,
        horizontal: bool,
        last: f64,
    },
}

impl<V> Default for WheelLatch<V> {
    fn default() -> Self {
        Self { state: None }
    }
}

impl<V: Clone> WheelLatch<V> {
    /// The view `step` goes to as `onWheel`, and whether it takes it
    /// (nothing scrolls), as [`wheel_listener`] answers but for the scroll
    /// it is part of: `find` is that answer where the pointer is now,
    /// asked only when the scroll is not decided yet or a listener may
    /// only observe it. A gesture goes where its first event that `moved`
    /// found a taker; discrete steps stay on their taker while they keep
    /// coming; while `scrolling` (a scroll view's scroll is going on:
    /// notches latched to it, a touchpad gesture or its glide) a listener
    /// only observes. `alive`: the view still shows and still listens (a
    /// taker that stopped listening lets the rest of the scroll go).
    pub fn route(
        &mut self,
        step: WheelStep,
        moved: bool,
        scrolling: bool,
        alive: impl Fn(&V) -> bool,
        find: impl FnOnce() -> Option<(V, bool)>,
    ) -> Option<(V, bool)> {
        let observe = |found: Option<(V, bool)>| found.map(|(view, _)| (view, false));
        match (step, self.state.take()) {
            (WheelStep::Begin, _) | (WheelStep::Continue, Some(Latched::Undecided)) => {
                if !moved {
                    self.state = Some(Latched::Undecided);
                    return None;
                }
                let found = find();
                self.state = Some(match &found {
                    Some((view, true)) => Latched::Gesture(view.clone()),
                    _ => Latched::Declined,
                });
                found
            }
            (WheelStep::Continue, Some(Latched::Gesture(view))) if alive(&view) => {
                self.state = Some(Latched::Gesture(view.clone()));
                Some((view, true))
            }
            (WheelStep::Continue, Some(Latched::Declined)) => {
                self.state = Some(Latched::Declined);
                observe(find())
            }
            // A gesture's events without its begin, or a listener gone.
            (WheelStep::Continue, _) => observe(find()),
            (WheelStep::End, Some(Latched::Gesture(view) | Latched::Steps { view, .. }))
                if alive(&view) =>
            {
                Some((view, true))
            }
            (WheelStep::End, _) => observe(find()),
            (
                WheelStep::Discrete {
                    horizontal,
                    precise,
                    time,
                },
                state,
            ) => {
                if !moved {
                    // Nothing to scroll: as no event.
                    self.state = state;
                    return None;
                }
                if let Some(Latched::Steps {
                    view,
                    horizontal: h,
                    last,
                }) = state
                    && latch_holds(if precise { horizontal } else { h }, last, horizontal, time)
                    && alive(&view)
                {
                    self.state = Some(Latched::Steps {
                        view: view.clone(),
                        horizontal,
                        last: time,
                    });
                    return Some((view, true));
                }
                let found = find();
                if scrolling {
                    return observe(found);
                }
                if let Some((view, true)) = &found {
                    self.state = Some(Latched::Steps {
                        view: view.clone(),
                        horizontal,
                        last: time,
                    });
                }
                found
            }
        }
    }

    /// A gesture began ([`WheelStep::Begin`]) and has not ended, whoever
    /// has it: its later events are [`WheelStep::Continue`]s (GPUI sends a
    /// touchpad's events without phases as moves of no gesture).
    pub fn in_gesture(&self) -> bool {
        matches!(
            self.state,
            Some(Latched::Undecided | Latched::Declined | Latched::Gesture(_))
        )
    }

    /// The view that took the scroll going on, if a listener did.
    pub fn taker(&self) -> Option<&V> {
        match &self.state {
            Some(Latched::Gesture(view) | Latched::Steps { view, .. }) => Some(view),
            _ => None,
        }
    }

    /// Forgets the scroll (a new touch on the touchpad, the surface reset).
    pub fn clear(&mut self) {
        self.state = None;
    }
}

// --- The keyboard -------------------------------------------------------------------

/// How the keyboard focus reached a native component that takes it
/// (`focusable` on its element), passed to the platforms'
/// `NativeComponent::focus`: the component focuses the control of its own
/// that the direction calls for, as WinUI's `NavigateFocus`, AppKit's key
/// view loop and Android's `focusSearch` do for what they host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FocusDirection {
    /// Tab reached it from the stop before it: its first control.
    Forward,
    /// Shift + Tab reached it from the stop after it: its last control.
    Backward,
    /// The app (`ref.focus()`) or a press gave it the focus: the control
    /// it had last, or its first.
    Programmatic,
}

/// The views under `root` (itself first) in Tab order: depth first, each
/// before its children in the order `children` gives them, except that a
/// shown overlay's view (`tab_after`: its [`crate::ViewProps::tab_after`])
/// goes right after the view it names and before that view's children,
/// not among the children of the root view it is in. So a popover's
/// content follows its trigger, as WAI-ARIA's non-modal popups have it.
/// An overlay whose view is not met stays where it is.
///
/// For the backends that order Tab themselves: they filter the views it
/// returns for their stops, and leave out of `children` what Tab passes
/// over (hidden subtrees, the screens under the top one).
pub fn tab_order<V>(
    root: V,
    children: impl FnMut(&V) -> Vec<V>,
    id: impl FnMut(&V) -> NodeId,
    tab_after: impl FnMut(&V) -> Option<NodeId>,
) -> Vec<V> {
    let mut walk = TabWalk {
        children,
        id,
        tab_after,
        waiting: rustc_hash::FxHashMap::default(),
        out: Vec::new(),
    };
    walk.visit(root);
    walk.out
}

/// [`tab_order`]'s walk.
struct TabWalk<V, C, I, A> {
    children: C,
    id: I,
    tab_after: A,
    /// The overlays met, by the view they go after, until it is.
    waiting: rustc_hash::FxHashMap<NodeId, Vec<V>>,
    out: Vec<V>,
}

impl<V, C, I, A> TabWalk<V, C, I, A>
where
    C: FnMut(&V) -> Vec<V>,
    I: FnMut(&V) -> NodeId,
    A: FnMut(&V) -> Option<NodeId>,
{
    fn visit(&mut self, view: V) {
        let own = (self.id)(&view);
        let children = (self.children)(&view);
        self.out.push(view);
        let mut placed = Vec::new();
        let mut rest = Vec::with_capacity(children.len());
        for child in children {
            match (self.tab_after)(&child) {
                Some(after) => {
                    placed.push((after, (self.id)(&child)));
                    self.waiting.entry(after).or_default().push(child);
                }
                None => rest.push(child),
            }
        }
        for overlay in self.waiting.remove(&own).unwrap_or_default() {
            self.visit(overlay);
        }
        for child in rest {
            self.visit(child);
        }
        // Not met under this view: where they are.
        for (after, placed) in placed {
            let Some(waiting) = self.waiting.get_mut(&after) else {
                continue;
            };
            let Some(at) = waiting.iter().position(|v| (self.id)(v) == placed) else {
                continue;
            };
            let overlay = waiting.remove(at);
            if waiting.is_empty() {
                self.waiting.remove(&after);
            }
            self.visit(overlay);
        }
    }
}

/// The Tab stop Tab (Shift + Tab with `back`) moves to among `n` from
/// `current`: past the ends it wraps around with `wrap`, else leaves them
/// (`None`).
pub fn tab_stop(current: Option<usize>, n: usize, back: bool, wrap: bool) -> Option<usize> {
    if n == 0 {
        return None;
    }
    Some(match (current, back) {
        (Some(i), false) if i + 1 == n => {
            if !wrap {
                return None;
            }
            0
        }
        (Some(0), true) => {
            if !wrap {
                return None;
            }
            n - 1
        }
        (Some(i), false) => i + 1,
        (Some(i), true) => i - 1,
        (None, false) => 0,
        (None, true) => n - 1,
    })
}

/// Whether a key down asks for the context menu of the view with the
/// keyboard focus: the Menu key (`menu_key`) or Shift+F10, as Windows, GTK
/// and WAI-ARIA have it, with neither Control, Alt nor Command / Super
/// held (Shift+Menu too).
pub fn opens_context_menu(
    menu_key: bool,
    key: Option<crate::keymap::Key>,
    modifiers: crate::keymap::Modifiers,
) -> bool {
    if modifiers.ctrl || modifiers.alt || modifiers.cmd {
        return false;
    }
    menu_key || (modifiers.shift && key == Some(crate::keymap::Key::F(10)))
}

/// Whether a key down presses the control with the keyboard focus (a view
/// that takes presses, not a text input): Return / Enter or Space with
/// neither Control, Alt nor Command / Super held (Shift may be). Such a
/// key goes to that control before the app's shortcuts and the menus'
/// key equivalents see it, so a binding of the same key elsewhere (a
/// dialog's Enter for its main action) cannot act instead of the control
/// the user moved the focus to.
pub fn presses_focused_control(
    key: crate::keymap::Key,
    modifiers: crate::keymap::Modifiers,
) -> bool {
    !(modifiers.ctrl || modifiers.alt || modifiers.cmd)
        && matches!(
            key,
            crate::keymap::Key::Enter | crate::keymap::Key::Char(' ')
        )
}

/// What a view on the way out from a secondary click is to its context
/// menu ([`context_menu_target`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContextMenuHop {
    /// It listens to `onContextMenu`.
    pub listens: bool,
    /// A text field, which has its own edit menu.
    pub field: bool,
    /// Selectable text (`userSelect: "text"`).
    pub selectable_text: bool,
    /// A selectable view (`<View selectable>`, `ViewProps::selectable_view`).
    pub selectable_view: bool,
    /// It hears `onPressOutside`: an overlay watching presses, or the
    /// root view such an overlay is shown in (the core has it listen
    /// while the overlay is shown).
    pub press_outside: bool,
}

/// Who answers a secondary click ([`context_menu_target`]), by its index
/// in the views walked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextMenuTarget {
    /// The view hears `onContextMenu`.
    Listener(usize),
    /// A text field shows its own menu.
    Field(usize),
    /// Selectable text or a selectable view shows the platform's edit menu.
    EditMenu(usize),
    /// The click is outside the overlays shown in the root view (the last
    /// hop) that close on a press outside them (an open menu): it only
    /// closes them, as a primary click does, and opens no menu, neither
    /// the app's nor the platform's. The platform reports it as a context
    /// menu on the root view, whose `onPressOutside` events the core hands
    /// out ([`crate::Core::context_menu_presses_outside`]) in place of
    /// `onContextMenu`.
    Dismiss(usize),
}

/// Who answers a secondary click on the first of `hops` (innermost first:
/// the view under the pointer, then the views around it), the same on
/// every desktop: the nearest view that listens to `onContextMenu`, unless
/// a text field or selectable text is nearer, which shows its edit menu.
/// Where the selectable view around the text (the outermost one), or a
/// view between them, listens, that listener hears it instead, so an app
/// can draw the menu of its selectable text itself; a text field nearer
/// still keeps its own menu.
///
/// While an overlay watching presses is shown, a click outside it only
/// closes it ([`ContextMenuTarget::Dismiss`]): a native menu opening over
/// an app's open menu would leave two menus up, and an app's own opening
/// elsewhere would replace it at once.
pub fn context_menu_target(hops: &[ContextMenuHop]) -> Option<ContextMenuTarget> {
    if let Some((root, inner)) = hops.split_last()
        && root.press_outside
        && !inner.iter().any(|h| h.press_outside)
    {
        return Some(ContextMenuTarget::Dismiss(hops.len() - 1));
    }
    let app_menu = hops
        .iter()
        .rposition(|h| h.selectable_view)
        .is_some_and(|area| {
            hops[..=area]
                .iter()
                .take_while(|h| !h.field)
                .any(|h| h.listens)
        });
    hops.iter().enumerate().find_map(|(i, h)| {
        if h.listens {
            Some(ContextMenuTarget::Listener(i))
        } else if h.field {
            Some(ContextMenuTarget::Field(i))
        } else if (h.selectable_text || h.selectable_view) && !app_menu {
            Some(ContextMenuTarget::EditMenu(i))
        } else {
            None
        }
    })
}

/// The innermost inline text span hearing a context menu at UTF-16 offset
/// `at`. Hover-only or press-only inner spans (such as formatting inside a
/// link) leave the enclosing span's context menu reachable.
pub fn context_menu_link(links: &[crate::TextLink], at: u32) -> Option<crate::TextLink> {
    links
        .iter()
        .filter(|link| {
            link.start <= at && at < link.end && link.events.contains(crate::EventKind::ContextMenu)
        })
        .min_by_key(|link| link.end - link.start)
        .copied()
}

/// Where a context menu asked for without a pointer (the keyboard, an
/// assistive technology) opens in a view of `size`: its bottom-start
/// corner, the bottom right one right to left (`rtl`: the surface's
/// direction, `MountItem::LayoutDirection`), so a menu placed below it
/// starts where the view does.
pub fn context_menu_anchor(size: Size<Points>, rtl: bool) -> Point<Points> {
    let x = if rtl { size.width } else { Points(0.0) };
    Point { x, y: size.height }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{point, size};

    fn p(x: f32, y: f32) -> Point<Points> {
        point(Points(x), Points(y))
    }

    fn hop(spec: &str) -> ContextMenuHop {
        ContextMenuHop {
            listens: spec.contains('L'),
            field: spec.contains('F'),
            selectable_text: spec.contains('T'),
            selectable_view: spec.contains('A'),
            press_outside: spec.contains('P'),
        }
    }

    fn menu(chain: &[&str]) -> Option<ContextMenuTarget> {
        let hops: Vec<_> = chain.iter().map(|s| hop(s)).collect();
        context_menu_target(&hops)
    }

    #[test]
    fn a_press_on_a_control_keeps_the_selection_elsewhere() {
        let on = |kinds: &[EventKind]| {
            let mut events = EventMask::default();
            for &kind in kinds {
                events.set(kind, true);
            }
            events
        };
        let none = (ViewKind::View, on(&[]), None);
        let button = (ViewKind::View, on(&[EventKind::Press]), None);
        assert!(!keeps_selection([none, none]));
        // Its label or icon is pressed.
        assert!(keeps_selection([
            (ViewKind::Text, on(&[]), None),
            button,
            none
        ]));
        assert!(keeps_selection([(
            ViewKind::View,
            on(&[EventKind::Press]),
            Some(true)
        )]));
        // A menu's trigger, which opens as the button goes down.
        assert!(keeps_selection([(
            ViewKind::View,
            on(&[EventKind::PressDown]),
            None
        )]));
        // An `Editor`'s rows place the caret and select by the touches.
        let editor = on(&[EventKind::PressDown, EventKind::Press, EventKind::Touch]);
        let editor = (ViewKind::View, editor, Some(false));
        assert!(!keeps_selection([none, editor, button]));
        // A view with keys of its own takes the keyboard.
        let keys = (ViewKind::View, on(&[EventKind::PressDown]), Some(true));
        assert!(!keeps_selection([none, keys, button]));
        assert!(!keeps_selection([
            (ViewKind::Input, on(&[EventKind::Press]), None),
            button
        ]));
    }

    #[test]
    fn context_menu_goes_to_the_nearest_listener() {
        use ContextMenuTarget::*;
        assert_eq!(menu(&["", "L", "L"]), Some(Listener(1)));
        assert_eq!(menu(&["", ""]), None);
        // A field keeps its own menu, also inside a listening area.
        assert_eq!(menu(&["F", "L"]), Some(Field(0)));
        assert_eq!(menu(&["F", "AL"]), Some(Field(0)));
    }

    #[test]
    fn selectable_text_menu_yields_to_a_listener_in_its_area() {
        use ContextMenuTarget::*;
        // Selectable text alone, or with a listener outside any selectable
        // view: the edit menu.
        assert_eq!(menu(&["T", "L"]), Some(EditMenu(0)));
        // A selectable view's text with no listener up to the area, one
        // around the area: the area's edit menu.
        assert_eq!(menu(&["", "A", "L"]), Some(EditMenu(1)));
        // The selectable view listens: it hears it, from its plain texts
        // and from selectable texts in it.
        assert_eq!(menu(&["", "AL"]), Some(Listener(1)));
        assert_eq!(menu(&["T", "AL"]), Some(Listener(1)));
        // A view between the text and the area listens.
        assert_eq!(menu(&["T", "L", "A"]), Some(Listener(1)));
        assert_eq!(menu(&["T", "", "A", "L"]), Some(EditMenu(0)));
        // The outermost selectable view is the area.
        assert_eq!(menu(&["T", "A", "AL"]), Some(Listener(2)));
    }

    #[test]
    fn a_secondary_click_outside_an_open_menu_only_closes_it() {
        use ContextMenuTarget::*;
        // The root view hosts an overlay watching presses: a click outside
        // it opens neither the app's menu, nor a field's or text's own.
        assert_eq!(menu(&["", "L", "P"]), Some(Dismiss(2)));
        assert_eq!(menu(&["F", "L", "P"]), Some(Dismiss(2)));
        assert_eq!(menu(&["T", "", "P"]), Some(Dismiss(2)));
        assert_eq!(menu(&["", "P"]), Some(Dismiss(1)));
        // A click in the overlay (it hears `onPressOutside` too) goes on
        // as without it.
        assert_eq!(menu(&["", "LP", "P"]), Some(Listener(1)));
        assert_eq!(menu(&["T", "P", "P"]), Some(EditMenu(0)));
        assert_eq!(menu(&["F", "P", "", "P"]), Some(Field(0)));
        assert_eq!(menu(&["", "P", "P"]), None);
    }

    #[test]
    fn context_menu_link_picks_innermost_listening_span() {
        let span = |start, end, node, kind| {
            let mut events = crate::EventMask::default();
            events.set(kind, true);
            crate::TextLink {
                start,
                end,
                node,
                events,
                focus_stop: false,
            }
        };
        let outer = span(0, 12, 10, crate::EventKind::ContextMenu);
        let hover_inner = span(2, 8, 11, crate::EventKind::MouseEnter);
        let press_inner = span(3, 7, 12, crate::EventKind::Press);
        let menu_inner = span(4, 6, 13, crate::EventKind::ContextMenu);

        assert_eq!(
            context_menu_link(&[outer, hover_inner, press_inner], 5).map(|l| l.node),
            Some(10)
        );
        assert_eq!(
            context_menu_link(&[outer, hover_inner, menu_inner], 5).map(|l| l.node),
            Some(13)
        );
        assert_eq!(context_menu_link(&[outer], 0).map(|l| l.node), Some(10));
        assert_eq!(context_menu_link(&[outer], 11).map(|l| l.node), Some(10));
        assert!(context_menu_link(&[outer], 12).is_none());
        assert!(context_menu_link(&[hover_inner, press_inner], 4).is_none());
    }

    #[test]
    fn velocity_over_recent_samples() {
        let mut v = VelocityTracker::default();
        for i in 0..10 {
            v.add(i as f64 * 10.0, p(i as f32 * 5.0, 0.0));
        }
        let (vx, vy) = v.velocity();
        assert!((vx - 500.0).abs() < 1.0, "{vx}");
        assert_eq!(vy, 0.0);
    }

    #[test]
    fn velocity_is_zero_after_a_pause() {
        let mut v = VelocityTracker::default();
        v.add(0.0, p(0.0, 0.0));
        v.add(10.0, p(10.0, 10.0));
        v.add(300.0, p(10.0, 10.0));
        assert_eq!(v.velocity(), (0.0, 0.0));
    }

    #[test]
    fn velocity_needs_two_samples() {
        let mut v = VelocityTracker::default();
        assert_eq!(v.velocity(), (0.0, 0.0));
        v.add(5.0, p(3.0, 3.0));
        assert_eq!(v.velocity(), (0.0, 0.0));
    }

    #[test]
    fn velocity_wraps_around() {
        let mut v = VelocityTracker::default();
        for i in 0..100 {
            v.add(i as f64 * 8.0, p(0.0, -(i as f32) * 4.0));
        }
        let (_, vy) = v.velocity();
        assert!((vy + 500.0).abs() < 1.0, "{vy}");
    }

    #[test]
    fn candidates_take_their_axis() {
        let accepts = |c: Candidate, dx: f32, dy: f32| c.accepts(Points(dx), Points(dy));
        let horizontal = Candidate::Pan {
            x: true,
            y: false,
            activation: None,
        };
        assert!(accepts(horizontal, 8.0, 2.0));
        assert!(!accepts(horizontal, 2.0, 8.0));
        let both = Candidate::Pan {
            x: true,
            y: true,
            activation: None,
        };
        assert!(accepts(both, 2.0, 8.0) && accepts(both, 8.0, 2.0));
        let vertical = Candidate::Scroll { horizontal: false };
        assert!(accepts(vertical, 1.0, -7.0));
        assert!(!accepts(vertical, -7.0, 1.0));
    }

    #[test]
    fn a_pan_with_an_activation_starts_as_it_activates() {
        let accepts = |c: Candidate, dx: f32, dy: f32| c.accepts(Points(dx), Points(dy));
        let values = GestureValues {
            pan_x: Some(1),
            ..GestureValues::default()
        };
        let right = PanActivation::default().direction(crate::PanDirection::Right);
        let pan = Candidate::pan(&values, EventMask::default(), Some(right)).unwrap();
        assert!(accepts(pan, 12.0, 3.0));
        // The axis alone would take these: the activation does not.
        assert!(!accepts(pan, -12.0, 3.0));
        assert!(!accepts(pan, 8.0, 1.0));
        let plain = Candidate::pan(&values, EventMask::default(), None).unwrap();
        assert!(accepts(plain, -12.0, 3.0));
        // A pager around it waits for it, then takes what it leaves.
        let pager = Candidate::Scroll { horizontal: true };
        let candidates = [(1, pan), (2, pager)];
        let start = |dx: f32| startable(&candidates, None, Points(dx), Points(0.0)).map(|c| c.0);
        assert_eq!(start(7.0), None);
        assert_eq!(start(-7.0), None);
        assert_eq!(start(11.0), Some(1));
        assert_eq!(start(-11.0), Some(2));
    }

    #[test]
    fn an_edge_pan_starts_only_from_its_edge() {
        let mut events = EventMask::default();
        events.set(EventKind::PanEnd, true);
        let edge = PanActivation::default().edge(crate::PanEdge::Left);
        let link = Link::new(5, events, 0, GestureValues::default(), None, Some(edge));
        let surface = crate::geometry::size(Points(400.0), Points(800.0));
        let grab = |at: Option<Point<Points>>| {
            let mut grab: Grab<&str> = Grab::default();
            let mut options = GrabOptions::new(true, false, false, true);
            if let Some(at) = at {
                options = options.start(at, surface);
            }
            grab.add(&"edge", &link, options);
            grab
        };
        let at_edge = grab(Some(crate::geometry::point(Points(12.0), Points(300.0))));
        assert_eq!(at_edge.candidates.len(), 1);
        assert_eq!(at_edge.gate.map(|g| g.outer()), Some(1));
        // Away from it: neither its native pan nor its gate.
        let inside = grab(Some(crate::geometry::point(Points(60.0), Points(300.0))));
        assert!(inside.candidates.is_empty() && inside.gate.is_none());
        // A backend that does not say where the pointer went down.
        let unknown = grab(None);
        assert!(unknown.candidates.is_empty() && unknown.gate.is_none());
        // An edge pan moves away from its edge.
        let (_, pan) = at_edge.candidates[0];
        assert!(pan.accepts(Points(14.0), Points(2.0)));
        assert!(!pan.accepts(Points(-14.0), Points(2.0)));
    }

    #[test]
    fn gates_decide_on_their_offsets() {
        let gate = Gate::new(7, PanActivation::horizontal(Points(6.0), Points(8.0)), 0);
        let mut candidates: Vec<((), Candidate)> = Vec::new();
        let mut decide = |dx: f32, dy: f32| gate.decide(&mut candidates, Points(dx), Points(dy));
        assert_eq!(decide(3.0, 3.0), (None, true));
        assert_eq!(decide(7.0, 1.0), (Some(7), false));
        assert_eq!(decide(2.0, -9.0), (None, false));
        // A fail offset passed by the same move wins.
        assert_eq!(decide(9.0, 9.0), (None, false));
    }

    #[test]
    fn a_gate_steps_to_the_offset_its_pointer_passed_first() {
        // 1.5 across for 1 down, 10 points a move: the second move passes
        // both offsets, x first.
        let sideways = PanActivation::horizontal(Points(10.0), Points(10.0));
        let mut candidates: Vec<((), Candidate)> = Vec::new();
        let mut gate = Some(Gate::new(3, sideways, 0));
        assert_eq!(
            Gate::step(&mut gate, &mut candidates, Points(-8.3), Points(-5.5)),
            None
        );
        assert_eq!(
            Gate::step(&mut gate, &mut candidates, Points(-16.6), Points(-11.1)),
            Some(3)
        );
        // 1 across for 1.5 down: y first.
        let mut gate = Some(Gate::new(3, sideways, 0));
        assert_eq!(
            Gate::step(&mut gate, &mut candidates, Points(5.5), Points(8.3)),
            None
        );
        assert_eq!(
            Gate::step(&mut gate, &mut candidates, Points(11.1), Points(16.6)),
            None
        );
        assert!(gate.is_none());
    }

    #[test]
    fn an_activated_gate_drops_the_candidates_around_it() {
        let pan = Candidate::Pan {
            x: true,
            y: true,
            activation: None,
        };
        let mut candidates = vec![(1, pan), (2, pan)];
        let mut gate = Some(Gate::new(
            1,
            PanActivation::horizontal(Points(6.0), Points(8.0)),
            1,
        ));
        // Undecided: the outer candidate waits.
        let (dx, dy) = (Points(3.0), Points(0.0));
        assert_eq!(Gate::step(&mut gate, &mut candidates, dx, dy), None);
        assert!(gate.is_some());
        assert_eq!(
            startable(&candidates, gate.as_ref(), dx, dy),
            Some(&(1, pan))
        );
        let (dx, dy) = (Points(7.0), Points(0.0));
        assert_eq!(Gate::step(&mut gate, &mut candidates, dx, dy), Some(1));
        assert!(gate.is_none());
        assert_eq!(candidates, vec![(1, pan)]);
    }

    #[test]
    fn a_long_press_only_view_leaves_taps_to_the_view_around_it() {
        let mask = |kinds: &[EventKind]| {
            let mut m = EventMask::default();
            for k in kinds {
                m.set(*k, true);
            }
            m
        };
        let long = mask(&[EventKind::LongPress]);
        let tap = mask(&[EventKind::Press]);
        let press = pick_press(
            [(1, 1, long, Some(300.0), false), (2, 2, tap, None, false)],
            0,
        )
        .unwrap();
        assert_eq!((press.view, press.node, press.long_delay), (2, 2, 300.0));
        assert_eq!(press.target(EventKind::LongPress), 1);
        assert_eq!(press.target(EventKind::Press), 2);
        assert!(press.events.contains(EventKind::LongPress));
        // Alone, it keeps the press.
        let press = pick_press([(1, 1, long, None, false)], 0).unwrap();
        assert_eq!((press.node, press.long_node), (1, None));
        // A tap listener inside wins.
        let press = pick_press([(1, 1, tap, None, false), (2, 2, long, None, false)], 0).unwrap();
        assert_eq!((press.node, press.long_node), (1, None));
        // Disabled views are skipped.
        let press = pick_press([(1, 1, tap, None, true), (2, 2, tap, None, false)], 0).unwrap();
        assert_eq!(press.node, 2);
    }

    #[test]
    fn only_a_pan_or_a_responder_has_a_gate() {
        let activation = Some(PanActivation::default().direction(crate::PanDirection::Right));
        let mask = |kinds: &[EventKind]| {
            let mut m = EventMask::default();
            for k in kinds {
                m.set(*k, true);
            }
            m
        };
        let none = GestureValues::default();
        let values = GestureValues {
            pan_x: Some(3),
            ..GestureValues::default()
        };
        let gated = |values: &GestureValues, kinds: &[EventKind]| {
            gate_activation(values, mask(kinds), activation) == activation
        };
        // Its pan off (`pan_enabled(false)` mounts no values or pan
        // listeners) and no responder: no gate, the content keeps the drags.
        assert_eq!(
            gate_activation(&none, mask(&[EventKind::Press]), activation),
            None
        );
        assert!(gated(&none, &[EventKind::PanStart]));
        assert!(gated(&none, &[EventKind::PanEnd]));
        assert!(gated(&values, &[]));
        assert!(gated(&none, &[EventKind::Touch]));
        assert_eq!(
            gate_activation(&values, mask(&[EventKind::Touch]), None),
            None
        );
        // The backends that grab: the pan's view, off, around a stack.
        let grab = |events: EventMask, values: GestureValues| {
            let mut grab: Grab<&str> = Grab::default();
            let options = GrabOptions::new(true, false, false, true);
            grab.add(
                &"drawer",
                &Link::new(2, events, 0, values, None, activation),
                options,
            );
            grab.gate
        };
        assert!(grab(EventMask::default(), none).is_none());
        assert_eq!(
            grab(mask(&[EventKind::PanStart]), none).map(|g| g.outer()),
            Some(1)
        );
        assert_eq!(
            grab(mask(&[EventKind::Touch]), none).map(|g| g.outer()),
            Some(0)
        );
    }

    #[test]
    fn grabs_collect_along_the_chain() {
        let mut grab = Grab::default();
        let mut values = GestureValues::default();
        let mut events = EventMask::default();
        events.set(EventKind::Touch, true);
        let options = GrabOptions::new(true, false, false, true);
        grab.add(
            &"inner",
            &Link::new(4, events, PRESSED, values, None, None),
            options,
        );
        values.pinch = Some(1);
        let activation = PanActivation::horizontal(Points(6.0), Points(8.0));
        let link = Link::new(6, events, 0, values, Some(false), Some(activation));
        grab.add(&"scroll", &link, options);
        assert_eq!(grab.path, vec![4, 6]);
        assert_eq!(grab.pressed, vec!["inner"]);
        assert_eq!(
            grab.candidates,
            vec![("scroll", Candidate::Scroll { horizontal: false })]
        );
        assert_eq!(grab.pinch, Some("scroll"));
        assert!(grab.in_scroll);
        assert_eq!(grab.gate.map(|g| g.outer()), Some(1));
        // The mouse drags no scroll view.
        let mut mouse = Grab::default();
        mouse.add(
            &"scroll",
            &link,
            GrabOptions::new(false, false, false, true),
        );
        assert!(mouse.candidates.is_empty() && mouse.in_scroll);
    }

    #[test]
    fn a_fingers_consecutive_taps_count_up() {
        let mut taps = TapCounter::default();
        // Presses `node` at `at` and `time`, and ends it as a tap.
        let tap = |taps: &mut TapCounter, node, at, time| {
            let count = taps.press(node, at, time, 400.0);
            taps.tapped(node, at, time, count);
            count
        };
        let at = p(50.0, 50.0);
        assert_eq!(tap(&mut taps, 2, at, 0.0), 1);
        // A finger's second tap lands beside the first.
        assert_eq!(tap(&mut taps, 2, p(66.0, 60.0), 400.0), 2);
        assert_eq!(tap(&mut taps, 2, at, 700.0), 3);
        // Each tap within the interval of the one before; a longer pause,
        // another place or another view starts again.
        assert_eq!(tap(&mut taps, 2, at, 1101.0), 1);
        assert_eq!(tap(&mut taps, 2, p(75.0, 50.0), 1200.0), 1);
        assert_eq!(tap(&mut taps, 4, p(75.0, 50.0), 1300.0), 1);
        // A press uses the tap up: the next one, whether a second finger's
        // or after a press that ended as no tap, starts again.
        assert_eq!(taps.press(4, p(75.0, 50.0), 1400.0, 400.0), 2);
        assert_eq!(taps.press(4, p(75.0, 50.0), 1500.0, 400.0), 1);
    }

    #[test]
    fn presses_report_down_up_and_press() {
        let mut events = EventMask::default();
        assert!(!has_press(events));
        events.set(EventKind::LongPress, true);
        assert!(has_press(events));
        events.set(EventKind::PressDown, true);
        events.set(EventKind::PressUp, true);
        events.set(EventKind::Press, true);
        let mut press = Press::new((), 3, events, None, 0);
        assert_eq!(press.long_delay, LONG_PRESS);
        assert!(press.press_out(true).next().is_none());
        assert_eq!(press.press_in(), Some(EventKind::PressDown));
        assert_eq!(press.press_in(), None);
        let out: Vec<_> = press.press_out(true).collect();
        assert_eq!(out, vec![EventKind::PressUp, EventKind::Press]);
        press.press_in();
        press.long = true;
        let out: Vec<_> = press.press_out(true).collect();
        assert_eq!(out, vec![EventKind::PressUp]);
    }

    #[test]
    fn releases_count_near_the_view() {
        let slop = EdgeInsets::all(Points(2.0));
        let s = size(Points(10.0), Points(10.0));
        assert!(released_inside(p(19.0, 0.0), s, slop));
        assert!(!released_inside(p(21.0, 0.0), s, slop));
        assert!(released_inside(p(-9.0, -9.0), s, slop));
    }

    #[test]
    fn states_change_only_when_tracked() {
        let hovered = HOVERED;
        assert_eq!(next_states(0, 0, hovered, true), None);
        assert_eq!(next_states(hovered, 0, hovered, true), Some(hovered));
        assert_eq!(next_states(hovered, hovered, hovered, true), None);
        assert_eq!(next_states(hovered, hovered, hovered, false), Some(0));
    }

    #[test]
    fn focus_is_reported_whatever_is_tracked() {
        assert_eq!(reported_states(0), FOCUSED);
        assert_eq!(next_states(0, 0, FOCUSED, true), Some(FOCUSED));
        assert_eq!(next_states(0, FOCUSED, FOCUSED, false), Some(0));
        assert_eq!(next_states(0, FOCUSED, FOCUSED, true), None);
    }

    #[test]
    fn hovers_leave_inside_out_and_enter_outside_in() {
        let (left, entered) = hover_changes(&[3, 2, 1], &[5, 4, 1]);
        assert_eq!(left.collect::<Vec<_>>(), vec![&3, &2]);
        assert_eq!(entered.collect::<Vec<_>>(), vec![&4, &5]);
    }

    #[test]
    fn hit_areas() {
        let s = size(Points(10.0), Points(10.0));
        let slop = EdgeInsets::all(Points(5.0));
        let a = hit_area(p(12.0, 5.0), s, slop, None, false, true);
        assert!(!a.inside && a.in_slop && a.children);
        assert!(!hit_area(p(12.0, 5.0), s, slop, None, true, true).children);
        let overflow = Bounds::new(p(0.0, 10.0), size(Points(10.0), Points(50.0)));
        let a = hit_area(p(5.0, 40.0), s, slop, Some(overflow), false, true);
        assert!(!a.in_slop && a.children);
        assert!(hit_area(p(500.0, 500.0), s, slop, None, false, false).children);
    }

    #[test]
    fn a_clip_path_bounds_the_view_and_its_children() {
        let s = size(Points(100.0), Points(100.0));
        let slop = EdgeInsets::all(Points(5.0));
        let overflow = Bounds::new(p(0.0, 100.0), size(Points(100.0), Points(50.0)));
        let clip: crate::ClipPath = crate::ClipInset::new()
            .left(crate::geometry::percentage(0.5))
            .rounded(Points(10.0))
            .into();
        let at = |x, y| {
            hit_area(p(x, y), s, slop, Some(overflow), false, true).clipped(Some(&clip), p(x, y), s)
        };
        let a = at(75.0, 50.0);
        assert!(a.inside && a.in_slop && a.children);
        // Clipped out: inside the box, in its slop, in its children's
        // overflow, and in a rounded corner.
        for (x, y) in [(25.0, 50.0), (102.0, 50.0), (75.0, 120.0), (51.0, 1.0)] {
            assert_eq!(at(x, y), HitArea::default(), "{x}, {y}");
        }
        // Without one, nothing changes.
        let a = hit_area(p(25.0, 50.0), s, slop, None, false, true);
        assert_eq!(a.clipped(None, p(25.0, 50.0), s), a);
    }

    #[test]
    fn only_laid_out_views_bound_their_children() {
        assert!(laid_out(ViewKind::View, 8));
        assert!(laid_out(ViewKind::Text, 8));
        assert!(!laid_out(ViewKind::View, ROOT_ID));
        assert!(!laid_out(ViewKind::Screen, 8));
        assert!(!laid_out(ViewKind::Modal, 8));
    }

    #[test]
    fn two_fingers_scale_and_rotate() {
        let pinch = Pinch::new(p(0.0, 0.0), p(10.0, 0.0));
        let (scale, rotation) = pinch.at(p(0.0, 0.0), p(0.0, 20.0));
        assert!((scale - 2.0).abs() < 1e-5);
        assert!((rotation.0.to_degrees() - 90.0).abs() < 1e-3);
    }

    #[test]
    fn wheel_notches_latch_along_their_axis() {
        assert!(latch_holds(false, 1000.0, false, 1150.0));
        assert!(!latch_holds(false, 1000.0, false, 1250.0));
        assert!(!latch_holds(false, 1000.0, true, 1050.0));
    }

    #[test]
    fn touchpad_scrolls_end_after_a_pause() {
        assert_eq!(touchpad_wait(None, 500.0), None);
        assert_eq!(touchpad_wait(Some(400.0), 500.0), Some(50.0));
        assert_eq!(touchpad_wait(Some(300.0), 500.0), None);
    }

    #[test]
    fn ctrl_wheel_zooms_by_notches() {
        assert!((zoom_factor(-1.0) - 1.1).abs() < 1e-5);
        assert!((zoom_factor(2.0) - 1.0 / 1.21).abs() < 1e-5);
    }

    #[test]
    fn wheels_take_scroll_views_along_their_axis() {
        // (id, axis, can scroll, listens at the edge)
        let views = vec![
            (1, Some(true), true, false),
            (2, None, false, false),
            (3, Some(false), true, false),
        ];
        let target = |dx, dy, views: &[(i32, Option<bool>, bool, bool)]| {
            scroll_target(
                views.to_vec(),
                Points(dx),
                Points(dy),
                |v| v.1,
                |v| v.1.is_some() && v.2,
                |v| v.3,
            )
            .map(|v| v.0)
        };
        assert_eq!(target(0.0, 5.0, &views), Some(3));
        assert_eq!(target(5.0, 0.0, &views), Some(1));
        // Only a horizontal view: it takes vertical wheels too.
        assert_eq!(target(0.0, 5.0, &views[..2]), Some(1));
        let short = (4, Some(false), false, true);
        assert_eq!(target(0.0, -5.0, &[short, views[2]]), Some(3));
        assert_eq!(target(0.0, -5.0, &[short]), Some(4));
    }

    #[test]
    fn scroll_keys_reach_a_short_view_when_no_ancestor_can_move() {
        let short = (1, false, false, true);
        let outer = (2, false, true, false);
        let horizontal = (3, true, true, false);
        let target = |views: &[(i32, bool, bool, bool)]| {
            key_scroll_target(
                views.iter().copied(),
                false,
                |v| Some(v.1),
                |v| v.2,
                |v| v.3,
            )
            .map(|v| v.0)
        };
        assert_eq!(target(&[short, horizontal, outer]), Some(2));
        assert_eq!(target(&[short, horizontal]), Some(3));
        assert_eq!(target(&[short]), Some(1));
    }

    /// A view of a touchpad scroll's test: its name, its axis, whether it can
    /// move, whether it shares a scroll.
    type Across = (&'static str, bool, bool, bool);

    fn touchpad(views: &[Across], dx: f32, dy: f32) -> Option<(Across, CrossScroll<Across>)> {
        let delta = point(Points(dx), Points(dy));
        let axis = |v: &Across| Some(v.1);
        let target = scroll_target(views.to_vec(), delta.x, delta.y, axis, |v| v.2, |_| false);
        touchpad_target(views.to_vec(), target, delta, axis, |v, _| v.2, |v| v.3)
    }

    /// Runs `events` on `cross`: what the first view and the one across it
    /// moved, and the one that joined.
    fn run(
        cross: &mut CrossScroll<Across>,
        events: impl IntoIterator<Item = (f32, f32)>,
    ) -> ((f32, f32), (f32, f32), Option<&'static str>) {
        let (mut own, mut across) = ((0.0, 0.0), (0.0, 0.0));
        for (dx, dy) in events {
            let step = cross.step(point(Points(dx), Points(dy)), |v, _| v.2);
            own = (own.0 + step.own.x.0, own.1 + step.own.y.0);
            if let Some((_, by)) = step.across {
                across = (across.0 + by.x.0, across.1 + by.y.0);
            }
        }
        (own, across, cross.joined().map(|v| v.0))
    }

    const COLUMNS: Across = ("columns", true, true, true);
    const ROWS: Across = ("rows", false, true, true);
    const PAGE: Across = ("page", false, true, true);

    #[test]
    fn a_diagonal_touchpad_scroll_moves_a_view_along_each_axis() {
        let (view, mut cross) = touchpad(&[COLUMNS, ROWS, PAGE], 0.8, 1.0).unwrap();
        assert_eq!(view.0, "rows");
        // Small first events too: nothing is lost before it joins.
        let events = [(0.8, 1.0)].into_iter().cycle().take(20);
        let (own, across, joined) = run(&mut cross, events);
        assert_eq!(joined, Some("columns"));
        assert!((own.1 - 20.0).abs() < 1e-3 && own.0 == 0.0, "{own:?}");
        assert!(
            (across.0 - 16.0).abs() < 1e-3 && across.1 == 0.0,
            "{across:?}"
        );
        // The speeds are each view's own.
        let v = point(Points(3.0), Points(4.0));
        let (own, across) = cross.split(v);
        assert_eq!((own.x.0, own.y.0), (0.0, 4.0));
        assert_eq!((across.x.0, across.y.0), (3.0, 0.0));
        // The rows at their end: the page has the vertical part.
        let rows = ("rows", false, false, true);
        assert_eq!(
            touchpad(&[COLUMNS, rows, PAGE], 8.0, 10.0).unwrap().0.0,
            "page"
        );
    }

    #[test]
    fn a_touchpad_scroll_that_drifts_leaves_the_other_axis() {
        let (_, mut cross) = touchpad(&[COLUMNS, ROWS], 0.0, 1.0).unwrap();
        let drift = [
            (1.0, 2.0),
            (2.0, 12.0),
            (-1.0, 9.0),
            (4.0, 10.0),
            (0.0, 11.0),
        ];
        let (own, across, joined) = run(&mut cross, drift);
        assert_eq!((own, across, joined), ((0.0, 44.0), (0.0, 0.0), None));
        // Turning on purpose, the scroll goes on along the other axis.
        let turn = [(12.0, 1.0)].into_iter().cycle().take(10);
        let (_, across, joined) = run(&mut cross, turn);
        assert_eq!(joined, Some("columns"));
        assert!(across.0 > 90.0, "{across:?}");
    }

    #[test]
    fn axes_sent_as_events_of_their_own_are_one_scroll() {
        // Windows: a vertical and a horizontal message for each move.
        let (view, mut cross) = touchpad(&[COLUMNS, ROWS], 0.0, 10.0).unwrap();
        assert_eq!(view.0, "rows");
        let events = [(0.0, 10.0), (8.0, 0.0)].into_iter().cycle().take(40);
        let (own, across, _) = run(&mut cross, events);
        assert_eq!((own, across), ((0.0, 200.0), (160.0, 0.0)));
    }

    #[test]
    fn views_that_snap_or_page_do_not_share_a_scroll() {
        let pager = ("pager", true, true, false);
        let (view, mut cross) = touchpad(&[ROWS, pager], 8.0, 10.0).unwrap();
        assert_eq!(view.0, "rows");
        assert_eq!(run(&mut cross, [(8.0, 10.0)]).2, None);
        // Nor does what is in one that has the scroll.
        let (view, mut cross) = touchpad(&[ROWS, pager], 10.0, 8.0).unwrap();
        assert_eq!(view.0, "pager");
        let (own, _, joined) = run(&mut cross, [(10.0, 8.0)]);
        assert_eq!((own, joined), ((10.0, 8.0), None));
    }

    #[test]
    fn a_scroll_along_an_axis_nothing_moves_on_keeps_its_other_one() {
        let rows = ("rows", false, false, true);
        let (view, mut cross) = touchpad(&[COLUMNS, rows], 8.0, 10.0).unwrap();
        assert_eq!(view.0, "columns");
        assert_eq!(run(&mut cross, [(8.0, 10.0)]).0, (8.0, 0.0));
        // Once the fingers only go the way nothing moves, it rests.
        let down = [(1.0, 15.0)].into_iter().cycle().take(10);
        assert!(run(&mut cross, down).0.0 <= 2.0);
        // But not one that hardly points there, or hardly moved yet.
        assert!(touchpad(&[COLUMNS, rows], 1.0, 1.0).is_none());
        assert!(touchpad(&[COLUMNS, rows], 2.0, 10.0).is_none());
        assert!(touchpad(&[COLUMNS, rows], 0.0, 10.0).is_none());
    }

    #[test]
    fn a_view_that_goes_away_leaves_its_axis() {
        let (_, mut cross) = touchpad(&[COLUMNS, ROWS], 8.0, 10.0).unwrap();
        run(&mut cross, [(8.0, 10.0)]);
        assert!(cross.leave(|v| *v == ROWS).is_none());
        assert_eq!(cross.leave(|v| *v == COLUMNS), Some(COLUMNS));
        let (own, across, joined) = run(&mut cross, [(8.0, 10.0)]);
        assert_eq!((own, across, joined), ((0.0, 10.0), (0.0, 0.0), None));
        assert!(cross.leave(|v| *v == COLUMNS).is_none());

        // Before it joined: the one around it takes the axis instead.
        let outer = ("outer", true, true, true);
        let (_, mut cross) = touchpad(&[COLUMNS, outer, ROWS], 0.0, 10.0).unwrap();
        run(&mut cross, [(0.0, 10.0)]);
        assert!(cross.leave(|v| *v == COLUMNS).is_none());
        let turn = [(12.0, 1.0)].into_iter().cycle().take(10);
        assert_eq!(run(&mut cross, turn).2, Some("outer"));
    }

    #[test]
    fn tab_order_puts_overlays_after_the_view_they_follow() {
        // (id, tab_after, children): the root view holds a trigger with a
        // label, a button after it, then its overlays: one after the
        // label, one inside that one's content, one after a view that is
        // not there, one after the root view itself.
        let tree: &[(NodeId, Option<NodeId>, &[NodeId])] = &[
            (1, None, &[2, 4, 5, 10, 7, 9]),
            (2, None, &[3]),
            (3, None, &[]),
            (4, None, &[]),
            (5, Some(3), &[6]),
            (6, None, &[]),
            (10, Some(6), &[11]),
            (11, None, &[]),
            (7, Some(99), &[8]),
            (8, None, &[]),
            (9, Some(1), &[]),
        ];
        let node = |id: NodeId| tree.iter().find(|n| n.0 == id).unwrap();
        let order = tab_order(1, |&id| node(id).2.to_vec(), |&id| id, |&id| node(id).1);
        assert_eq!(order, vec![1, 9, 2, 3, 5, 6, 10, 11, 4, 7, 8]);
    }

    #[test]
    fn tab_stops_wrap_or_leave() {
        assert_eq!(tab_stop(None, 0, false, true), None);
        assert_eq!(tab_stop(None, 3, false, true), Some(0));
        assert_eq!(tab_stop(None, 3, true, true), Some(2));
        assert_eq!(tab_stop(Some(2), 3, false, true), Some(0));
        assert_eq!(tab_stop(Some(0), 3, true, true), Some(2));
        assert_eq!(tab_stop(Some(2), 3, false, false), None);
        assert_eq!(tab_stop(Some(0), 3, true, false), None);
        assert_eq!(tab_stop(Some(1), 3, true, false), Some(0));
    }

    #[test]
    fn a_gesture_stays_on_the_listener_its_first_move_found() {
        let mut latch = WheelLatch::default();
        let alive = |_: &u32| true;
        let decided = || -> Option<(u32, bool)> { panic!("a taken gesture does not look again") };
        // Fingers down, not moving yet: undecided, the scroll views see it.
        assert_eq!(
            latch.route(WheelStep::Begin, false, false, alive, decided),
            None
        );
        // The first move finds a taker: it keeps the gesture and its
        // momentum, wherever the pointer goes.
        let first = latch.route(WheelStep::Continue, true, false, alive, || Some((7, true)));
        assert_eq!(first, Some((7, true)));
        assert_eq!(latch.taker(), Some(&7));
        assert_eq!(
            latch.route(WheelStep::Continue, true, false, alive, decided),
            Some((7, true))
        );
        assert_eq!(
            latch.route(WheelStep::End, false, false, alive, decided),
            Some((7, true))
        );
        assert_eq!(latch.taker(), None);
        // A gesture a scroll view has: a taker the pointer comes over only
        // observes it.
        let observer = latch.route(WheelStep::Begin, true, false, alive, || Some((1, false)));
        assert_eq!(observer, Some((1, false)));
        let passing = latch.route(WheelStep::Continue, true, false, alive, || Some((7, true)));
        assert_eq!(passing, Some((7, false)));
        // A taker that went away hears no more of its gesture.
        latch.route(WheelStep::Begin, true, false, alive, || Some((7, true)));
        let gone = latch.route(WheelStep::Continue, true, false, |_| false, || None);
        assert_eq!(gone, None);
    }

    #[test]
    fn notches_stay_on_their_taker_and_never_take_over_a_scroll() {
        let mut latch = WheelLatch::default();
        let alive = |_: &u32| true;
        let notch = |time| WheelStep::Discrete {
            horizontal: false,
            precise: false,
            time,
        };
        assert_eq!(
            latch.route(notch(0.0), true, false, alive, || Some((7, true))),
            Some((7, true))
        );
        // A step that moves nothing is no event, and keeps the latch.
        assert_eq!(
            latch.route(notch(10.0), false, false, alive, || Some((7, true))),
            None
        );
        assert_eq!(latch.taker(), Some(&7));
        // The taker scrolled away from under the pointer: still its.
        assert_eq!(
            latch.route(notch(50.0), true, false, alive, || None),
            Some((7, true))
        );
        // After a pause the wheel goes where the pointer is.
        let later = 50.0 + WHEEL_LATCH + 1.0;
        assert_eq!(latch.route(notch(later), true, false, alive, || None), None);
        // Notches latched to a scroll view: a taker under the pointer only
        // observes them, and the scroll view keeps scrolling.
        let scrolling = latch.route(notch(later + 10.0), true, true, alive, || Some((7, true)));
        assert_eq!(scrolling, Some((7, false)));
        // A notch along the other axis is another scroll; a touchpad's
        // steps stay whichever way they turn.
        latch.route(notch(1000.0), true, false, alive, || Some((7, true)));
        let sideways = WheelStep::Discrete {
            horizontal: true,
            precise: false,
            time: 1010.0,
        };
        assert_eq!(
            latch.route(sideways, true, false, alive, || Some((8, true))),
            Some((8, true))
        );
        let pad = WheelStep::Discrete {
            horizontal: false,
            precise: true,
            time: 1020.0,
        };
        assert_eq!(
            latch.route(pad, true, false, alive, || None),
            Some((8, true))
        );
        // A touchpad scroll's stop ends its steps (Linux).
        assert_eq!(
            latch.route(WheelStep::End, false, false, alive, || None),
            Some((8, true))
        );
        assert_eq!(latch.taker(), None);
    }

    #[test]
    fn wheel_listener_takes_the_wheel_only_inside_scroll_views() {
        // (id, listens, scrolls), innermost first.
        let pick = |views: &[(u32, bool, bool)]| {
            wheel_listener(views.iter().copied(), |v| v.1, |v| v.2).map(|(v, t)| (v.0, t))
        };
        // A canvas in a page: it takes the wheel.
        assert_eq!(
            pick(&[(3, false, false), (2, true, false), (1, false, true)]),
            Some((2, true))
        );
        // A listening scroll view observes; it still scrolls.
        assert_eq!(
            pick(&[(3, false, false), (2, true, true)]),
            Some((2, false))
        );
        // A listener around a scroll view observes.
        assert_eq!(
            pick(&[(3, false, false), (2, false, true), (1, true, false)]),
            Some((1, false))
        );
        // No listener.
        assert_eq!(pick(&[(2, false, true), (1, false, false)]), None);
    }

    #[test]
    fn wheel_listener_with_a_pan_axis_takes_only_wheels_along_it() {
        let horizontal = Some(PanActivation::horizontal(Points(6.0), Points(8.0)));
        let vertical = Some(PanActivation::vertical(Points(6.0), Points(8.0)));
        // A timeline in a page: horizontal wheels are its own, vertical ones
        // scroll the page.
        assert!(wheel_along(horizontal, true, false));
        assert!(!wheel_along(horizontal, false, false));
        // A picker in a horizontal pager.
        assert!(wheel_along(vertical, false, false));
        assert!(!wheel_along(vertical, true, false));
        // Ctrl + wheel zooms whichever way.
        assert!(wheel_along(horizontal, false, true));
        // Without a pan axis, every wheel (#1567).
        assert!(wheel_along(None, false, false));
        assert!(wheel_along(Some(PanActivation::default()), true, false));
        assert_eq!(PanActivation::default().axis(), None);
    }

    #[test]
    fn context_menu_keys() {
        use crate::keymap::{Key, Modifiers};
        let none = Modifiers::default();
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        let ctrl_shift = Modifiers {
            ctrl: true,
            ..shift
        };
        assert!(opens_context_menu(true, None, none));
        assert!(opens_context_menu(true, None, shift));
        assert!(opens_context_menu(false, Some(Key::F(10)), shift));
        assert!(!opens_context_menu(false, Some(Key::F(10)), none));
        assert!(!opens_context_menu(false, Some(Key::F(10)), ctrl_shift));
        assert!(!opens_context_menu(true, None, ctrl_shift));
        assert!(!opens_context_menu(false, Some(Key::F(9)), shift));
    }

    #[test]
    fn context_menu_anchor_is_the_bottom_start_corner() {
        let s = size(Points(120.0), Points(40.0));
        assert_eq!(context_menu_anchor(s, false), p(0.0, 40.0));
        assert_eq!(context_menu_anchor(s, true), p(120.0, 40.0));
    }

    #[test]
    fn tap_feedback_delay_holds_short_presses() {
        use std::time::Duration;
        assert_eq!(
            tap_feedback_delay(Duration::ZERO, false, false),
            Some(Duration::from_millis(64))
        );
        assert_eq!(
            tap_feedback_delay(Duration::from_millis(12), false, false),
            Some(Duration::from_millis(52))
        );
        assert_eq!(
            tap_feedback_delay(Duration::from_millis(64), false, false),
            None
        );
        assert_eq!(
            tap_feedback_delay(Duration::from_millis(120), false, false),
            None
        );
        assert_eq!(tap_feedback_delay(Duration::ZERO, true, false), None);
        assert_eq!(tap_feedback_delay(Duration::ZERO, false, true), None);
    }

    #[test]
    fn aux_click_tracker_handles_slop_overlap_removal_and_common_ancestor() {
        use std::collections::HashSet;

        use crate::{AuxClickButton, MouseButton};

        assert_eq!(AuxClickButton::from_mouse_button(MouseButton::Left), None);
        assert_eq!(
            AuxClickButton::from_mouse_button(MouseButton::Middle),
            Some(AuxClickButton::Middle)
        );
        assert_eq!(AuxClickButton::Middle.native_button(), None);
        assert_eq!(AuxClickButton::Other(5).native_button(), Some(5));
        assert_eq!(AuxClickButton::Other(5).name(), "other");

        let mut tracker: AuxClickTracker<u32> = AuxClickTracker::new();
        let live: HashSet<u32> = [1, 10, 11, 12, 20].into_iter().collect();
        let listening: HashSet<u32> = [1, 10, 11, 12, 20].into_iter().collect();

        // Tab A (11) -> Tab B (12) inside TabStrip (10) -> Root (1): only
        // TabStrip and Root fire, inside out, carrying Tab A (11) as target.
        tracker.press(1, 7, AuxClickButton::Middle, p(50.0, 20.0), vec![11, 10, 1]);
        let released = tracker
            .release(
                &1,
                &7,
                AuxClickButton::Middle,
                p(56.0, 28.0), // hypot(6, 8) == 10.0 == PRESS_SLOP
                &[12, 10, 1],
                |v| live.contains(v),
                |v| listening.contains(v),
            )
            .expect("within slop with live shared ancestors");
        assert_eq!(released.target, 11);
        assert_eq!(released.listeners, vec![10, 1]);

        // Moving past Euclidean PRESS_SLOP cancels irreversibly even if the
        // pointer moves back to the origin before release.
        tracker.press(1, 7, AuxClickButton::Middle, p(50.0, 20.0), vec![11, 10, 1]);
        tracker.move_pointer(&1, &7, p(56.1, 28.0)); // > 10.0 pt
        tracker.move_pointer(&1, &7, p(50.0, 20.0));
        assert!(
            tracker
                .release(
                    &1,
                    &7,
                    AuxClickButton::Middle,
                    p(50.0, 20.0),
                    &[11, 10, 1],
                    |v| live.contains(v),
                    |v| listening.contains(v),
                )
                .is_none()
        );

        // Overlapping non-primary buttons on the same pointer complete
        // independently with distinct release sequence tags.
        tracker.press(1, 7, AuxClickButton::Middle, p(10.0, 10.0), vec![11, 10, 1]);
        tracker.press(
            1,
            7,
            AuxClickButton::Other(5),
            p(12.0, 10.0),
            vec![12, 10, 1],
        );
        let first = tracker
            .release(
                &1,
                &7,
                AuxClickButton::Other(5),
                p(12.0, 12.0),
                &[12, 10, 1],
                |v| live.contains(v),
                |v| listening.contains(v),
            )
            .unwrap();
        assert_eq!((first.target, first.listeners), (12, vec![12, 10, 1]));
        let second = tracker
            .release(
                &1,
                &7,
                AuxClickButton::Middle,
                p(11.0, 11.0),
                &[11, 10, 1],
                |v| live.contains(v),
                |v| listening.contains(v),
            )
            .unwrap();
        assert_eq!((second.target, second.listeners), (11, vec![11, 10, 1]));
        assert_ne!(first.sequence, second.sequence);

        // Removing the press target before or during onMouseUp cancels even
        // when a shared ancestor remains live.
        tracker.press(1, 7, AuxClickButton::Right, p(10.0, 10.0), vec![11, 10, 1]);
        let live_without_target: HashSet<u32> = [1, 10, 12].into_iter().collect();
        assert!(
            tracker
                .release(
                    &1,
                    &7,
                    AuxClickButton::Right,
                    p(10.0, 10.0),
                    &[10, 1],
                    |v| live_without_target.contains(v),
                    |v| listening.contains(v),
                )
                .is_none()
        );

        // Surface, button, pointer and removed-view cancellations isolate to
        // their targets.
        tracker.press(1, 7, AuxClickButton::Back, p(0.0, 0.0), vec![11, 10, 1]);
        tracker.press(1, 7, AuxClickButton::Forward, p(0.0, 0.0), vec![11, 10, 1]);
        tracker.press(2, 7, AuxClickButton::Back, p(0.0, 0.0), vec![20]);
        tracker.cancel_surface_button(&1, AuxClickButton::Back);
        assert!(
            tracker
                .release(
                    &1,
                    &7,
                    AuxClickButton::Back,
                    p(0.0, 0.0),
                    &[11, 10, 1],
                    |v| live.contains(v),
                    |v| listening.contains(v),
                )
                .is_none()
        );
        tracker.cancel_removed(|v| *v == 20);
        assert!(
            tracker
                .release(
                    &2,
                    &7,
                    AuxClickButton::Back,
                    p(0.0, 0.0),
                    &[20],
                    |v| live.contains(v),
                    |v| listening.contains(v),
                )
                .is_none()
        );
        assert_eq!(
            tracker
                .release(
                    &1,
                    &7,
                    AuxClickButton::Forward,
                    p(0.0, 0.0),
                    &[11, 10, 1],
                    |v| live.contains(v),
                    |v| listening.contains(v),
                )
                .unwrap()
                .listeners,
            vec![11, 10, 1]
        );
        assert!(tracker.is_empty());
    }
}
