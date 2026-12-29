//! Scroll views: offsets, wheel / trackpad / keyboard scrolling,
//! snapping, sticky cells, zooming, the core's scroll requests, scroll
//! events.
//!
//! A scroll view moves along its main axis; a zoomable one
//! (`maximumZoomScale` above `minimumZoomScale`) along both, zoomed by
//! trackpad pinches and Control + wheel around the pointer and by
//! `zoomTo` ([`pinch`], [`command`]). Its offset lives in [`ScrollState`]
//! (`x` / `y`, 0 showing the start of the content inset; UIKit's zoomed
//! `contentOffset`) and is shown by its container's layer's
//! `sublayerTransform` while it moves; the container's bounds origin (as
//! `NSClipView` scrolls) takes it once the view rests ([`commit_due`]).
//! As `setBoundsOrigin:` walks the whole subtree, the commit normally
//! waits for the display link to rest too. Unedited inputs ride the same
//! transform but need the bounds at rest even if an animation continues:
//! AppKit can otherwise leave a newly visible field's text blank.
//! Scroll views around an input being edited (or a pad hosted above
//! transforms), and zoomable ones, instead update the bounds each frame:
//! the caret and the input method's window follow AppKit's geometry, and a
//! zoom is the bounds' size (the frame's over the zoom scale, which AppKit
//! shows as the container layer's scale), so AppKit draws, hit tests and
//! converts the zoomed children as they show. AppKit's geometry (hit
//! tests, conversions, `visibleRect`) follows the bounds, so what asks it
//! commits first ([`commit_pending`], [`commit_ancestors`]); NSH's own
//! (picking, [`bounds_origin`] and [`zoom`]) follows the live offset.
//! Every change goes through [`moved_to`], which moves the container,
//! pins the sticky cells, feeds the native scroll value in the same frame
//! and queues a report to the engine. Reports are coalesced to one per
//! frame by the view's frame callback, which also runs animated
//! scrolls, the indicator's fade and the refresh spinner, and stops when
//! none of them is left.
//!
//! Offsets are reported as UIKit's `contentOffset` (minus the leading
//! content inset, clamped to the content), so lists see the same numbers
//! as on iOS. Snapping and paging use [`ScrollBehavior::snap_target`].
//!
//! Trackpads follow the system's phases: a gesture (`phase`) rubber-bands
//! past the edges when `bounces`, as AppKit's `.automatic` elasticity does
//! (a horizontal view only while its content overflows, a vertical one
//! whose content fits only when no outer vertical view takes the stretch;
//! see [`bounce_target`]) and as stiffly as AppKit's (a twentieth of the
//! fingers' travel past the edge, given back one to one as they move back:
//! [`gesture_move`]), and springs back when the fingers lift. A flick
//! glides on as `NSScrollView`'s do rather than with the system's momentum
//! events: once the system's momentum begins (it does when fingers lift
//! moving), from where the fingers left the content, at their speed as
//! AppKit measures it ([`GestureSpeed`]), on AppKit's curve ([`glide_at`]),
//! stopping where it is if the momentum ends first (it runs out, or
//! fingers touch the trackpad: [`momentum_end`]);
//! a glide that runs into an edge of a view that bounces goes on past it,
//! and every spring back is `NSScrollView`'s ([`Phase::Coast`]); snapping
//! views snap from the release instead. Mouse wheels (no
//! phases) stop at the edges and settle when the notches stop. Mouse drags
//! never scroll (dragging the content is a touchscreen's way to scroll);
//! the mouse drags the indicator as a scroll bar.
//!
//! Mirrored (right to left) horizontal lists keep their offsets left to
//! right: [`NshView::place`] puts each child at the mirror image of its
//! frame, so the shown origin is the offset negated, and wheels and the
//! indicator are mirrored here.

use std::{f32::consts::PI, rc::Rc};

use nsh_core::{
    Command, EventKind, EventPayload, NodeId, PayloadValue, Points, ScrollBehavior, Size,
    StickyCell, ViewKind,
    geometry::{Bounds, point},
    scroll::{
        EdgeFade, ease_out, fading_edges, indicator_alpha, indicator_hold_left,
        indicator_span_within, projected, rate, reveal_focus_delta, snap_duration, thumb_place,
        thumb_scroll, visible_bar_shift, visible_edges,
        wheel_glide::{Glide, Notches},
    },
};
use objc2::{MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, rc::Retained};
use objc2_app_kit::{NSResponder, NSScroller, NSScrollerStyle, NSView, NSWindowOrderingMode};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGColor;
use objc2_foundation::{NSArray, NSNumber, NSObject, NSObjectProtocol, NSPoint};
use objc2_quartz_core::{CAGradientLayer, CALayer, CATransform3D};

use crate::{
    input::later,
    surface::{Next, Surface},
    view::{NshView, ScrollState, ViewState},
};

/// A wheel without a gesture (a mouse) has settled after this many ms.
const WHEEL_IDLE: f64 = 150.0;
/// After a trackpad gesture ends, the system's momentum begins within this
/// long (ms), or there is none.
const MOMENTUM_WAIT: f64 = 100.0;
/// Duration of animated scrolls (ms).
const ANIMATION: f64 = 300.0;
/// Every spring back from past an edge is `NSScrollView`'s
/// ([`Motion::Spring`], [`bounce_at`]): AppKit's `_NSElasticDeltaForTimeDelta`
/// (tabulated on macOS 26; WebKit's rubber band calls it) is
/// `(x0 + BOUNCE_SPEED * v * t) * e^(-t / BOUNCE_TIME)`
/// for content `x0` past the edge moving at `v` when it starts: where the
/// fingers let go, at their speed then, or where a glide runs into an edge
/// of a view that bounces, from the edge at the glide's speed there (as
/// AppKit's glide calculator springs back, tabulated: [`GLIDE_SCALE`]).
/// Measured against `NSScrollView` with a trackpad too: run into the top at
/// 12.8 points per ms it went 114 points past it, out in about 70 ms, back
/// to a tenth of that by 390 ms and within a point by 580 to 630 ms.
const BOUNCE_TIME: f64 = 80.0;
/// See [`BOUNCE_TIME`].
const BOUNCE_SPEED: f32 = 0.31;
/// A flick glides as `NSScrollView`'s do ([`glide_at`]), as AppKit's glide
/// calculator (`_NSScrollingMomentumCatesCalculator`, tabulated on macOS 26)
/// has it: at `v` points per ms it lasts the cube root of
/// `v / GLIDE_SCALE` seconds, its speed falling as the cube of the time
/// left, so it goes a quarter of `v` times that. Measured against
/// `NSScrollView` with a trackpad too: 36 of the 41 flicks nothing stopped
/// came to rest within a point of where the calculator put them.
const GLIDE_SCALE: f64 = 4.0;
/// The fingers' speed ([`GestureSpeed`]) leaves out an event that comes
/// within this long (ms) of the last one it took...
const SPEED_MERGE: f64 = 2.0;
/// ...and starts over from 0 at one this long (ms) after it.
const SPEED_RESET: f64 = 200.0;
/// The share of the fingers' speed so far ([`GestureSpeed`]) that an
/// event's own speed leaves.
const SPEED_KEEP: f64 = 0.2;
/// The time between trackpad events (ms) before any came: the display's
/// usual rate.
const EVENT_INTERVAL: f64 = 1000.0 / 120.0;
/// Trackpads stretch content past an edge as stiffly as `NSScrollView`
/// does ([`stretched`]): a twentieth of how far the fingers take it past
/// the edge, AppKit's `_NSElasticDeltaForReboundDelta` on macOS 26
/// (tabulated, and measured with `NSScrollView`: 300 points of the fingers'
/// deltas past the top showed 15, 719 showed 37).
const STRETCH: f32 = 20.0;
/// A view that pulls to refresh, pulled down short of its refresh
/// threshold, starts this much as stiff ([`stretch_for`]), as AppKit's
/// refresh controller makes it: the stiffness rises from it as the fourth
/// power of the share of the threshold reached.
const REFRESH_SOFT: f32 = 0.1;
/// The release speed (points per ms) a settled mouse wheel snaps with:
/// fast enough to move on to the next snap point.
const WHEEL_SNAP: f32 = 0.6;
/// Space between the indicator and the ends of the viewport.
const INDICATOR_MARGIN: f32 = 2.0;
/// The indicator's thickness.
const INDICATOR_THICK: f32 = 6.0;
/// Space between the indicator and the edge it runs along.
const INDICATOR_EDGE: f32 = 2.0;
/// How close to its edge (points) a mouse press grabs the indicator,
/// which is thinner than a pointer is precise...
const THUMB_GRAB: f32 = 12.0;
/// ...and how far past its ends.
const THUMB_SLOP: f32 = 4.0;

/// A scroll offset, a change of one or a point in a viewport (points).
/// Scroll views move along their main axis, zoomable ones along both.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(crate) struct Offset {
    pub(crate) x: f32,
    pub(crate) y: f32,
}

impl Offset {
    pub(crate) const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    fn along(self, horizontal: bool) -> f32 {
        if horizontal { self.x } else { self.y }
    }

    /// This offset with `v` along one axis.
    fn with(self, horizontal: bool, v: f32) -> Self {
        if horizontal {
            Self::new(v, self.y)
        } else {
            Self::new(self.x, v)
        }
    }

    pub(crate) fn lerp(self, to: Self, k: f32) -> Self {
        Self::new(self.x + (to.x - self.x) * k, self.y + (to.y - self.y) * k)
    }

    /// The larger distance along an axis to `to`.
    fn distance(self, to: Self) -> f32 {
        (to.x - self.x).abs().max((to.y - self.y).abs())
    }
}

impl From<Offset> for nsh_core::Point<Points> {
    fn from(o: Offset) -> Self {
        point(Points(o.x), Points(o.y))
    }
}

impl From<nsh_core::Point<Points>> for Offset {
    fn from(p: nsh_core::Point<Points>) -> Self {
        Self::new(p.x.0, p.y.0)
    }
}

impl std::ops::Sub for Offset {
    type Output = Self;

    fn sub(self, o: Self) -> Self {
        Self::new(self.x - o.x, self.y - o.y)
    }
}

impl std::ops::Add for Offset {
    type Output = Self;

    fn add(self, o: Self) -> Self {
        Self::new(self.x + o.x, self.y + o.y)
    }
}

/// What a scroll view is doing.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
enum Phase {
    /// At rest.
    #[default]
    Idle,
    /// The mouse drags the indicator as a scroll bar's thumb, from offset
    /// `start`.
    Thumb { start: f32 },
    /// Wheel or trackpad input: the last at `last` (ms), `total` points
    /// so far; `gesture` for trackpads (began / ended), not mouse wheels;
    /// `raw` is where the gesture's deltas put the offset before the
    /// rubber band, or a mouse wheel's target, which it glides to
    /// (`glide`, [`nsh_core::scroll::wheel_glide`]).
    Wheel {
        last: f64,
        total: f32,
        gesture: bool,
        raw: Offset,
        glide: Glide,
    },
    /// A trackpad gesture ended at `since` (ms), the fingers lifting at
    /// `lift` (ms, the event's time) and moving the offset at `speed`
    /// (points per ms, [`GestureSpeed`]): the system's momentum may follow,
    /// and the glide with it ([`momentum_begin`]).
    AwaitMomentum {
        since: f64,
        lift: f64,
        speed: Offset,
    },
    /// Moving on without input from `start` (ms), each axis on its own
    /// ([`Motion`]), as `NSScrollView` does: a flick's glide, which goes past
    /// an edge it runs into on a view that bounces and springs back, or a
    /// spring back from past an edge where the fingers let go. `momentum`
    /// for a glide, which the system's momentum ending stops
    /// ([`momentum_end`]): `onMomentumEnd` comes before `onScrollEnd` at
    /// the end.
    Coast {
        start: f64,
        x: Motion,
        y: Motion,
        momentum: bool,
    },
    /// An eased move from `from` to `to`, started at `start` (ms):
    /// `momentum` for snapping after a fling (momentum events), `end` to
    /// send `onScrollEnd` when it arrives.
    Animate {
        from: Offset,
        to: Offset,
        start: f64,
        duration: f64,
        momentum: bool,
        end: bool,
    },
    /// An eased zoom from `from` to `to`, started at `start` (ms), the
    /// content point (unzoomed) at viewport point `at` moving from `from_c`
    /// to `to_c` meanwhile: `zoomTo`, or a pinch springing back within the
    /// limits.
    Zoom {
        from: f32,
        to: f32,
        from_c: Offset,
        to_c: Offset,
        at: Offset,
        start: f64,
        duration: f64,
    },
}

/// How one axis of a [`Phase::Coast`] moves (offsets along it, times from
/// the coast's start).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Motion {
    /// It stays at this offset.
    Still(f32),
    /// It glides from `from` at `speed` (points per ms) as `NSScrollView`
    /// does ([`glide_at`]).
    Glide { from: f32, speed: f32 },
    /// It springs back to `edge` as `NSScrollView` does ([`bounce_at`]):
    /// from `since` (ms), `from` past it and moving at `speed`
    /// ([`BOUNCE_SPEED`] of the content's speed, points per ms), back within
    /// `duration` ([`bounce_duration`]).
    Spring {
        edge: f32,
        from: f32,
        speed: f32,
        since: f64,
        duration: f64,
    },
}

impl Motion {
    /// A spring back to `edge` from `from` past it at `speed`, from `since`.
    fn spring(edge: f32, from: f32, speed: f32, since: f64) -> Self {
        Self::Spring {
            edge,
            from,
            speed,
            since,
            duration: bounce_duration(from, speed),
        }
    }

    /// Where it comes to rest (a glide where it would stop, edges aside).
    fn target(self) -> f32 {
        match self {
            Self::Still(at) => at,
            Self::Glide { from, speed } => from + glide_distance(speed),
            Self::Spring { edge, .. } => edge,
        }
    }

    /// When (ms) it comes to rest, edges aside.
    fn end(self) -> f64 {
        match self {
            Self::Still(_) => 0.0,
            Self::Glide { speed, .. } => glide_duration(speed),
            Self::Spring {
                since, duration, ..
            } => since + duration,
        }
    }

    /// The same motion with its offsets moved by `d`.
    fn shifted(self, d: f32) -> Self {
        match self {
            Self::Still(at) => Self::Still(at + d),
            Self::Glide { from, speed } => Self::Glide {
                from: from + d,
                speed,
            },
            Self::Spring {
                edge,
                from,
                speed,
                since,
                duration,
            } => Self::Spring {
                edge: edge + d,
                from,
                speed,
                since,
                duration,
            },
        }
    }
}

/// The running state of a scroll view: input phase, the indicator and
/// the refresh spinner ([`ScrollState::live`]).
#[derive(Debug, Default, Clone)]
pub(crate) struct Live {
    phase: Phase,
    /// The view's frame callback runs.
    ticking: bool,
    /// The offset changed since it was last reported.
    report: bool,
    /// When the indicator was last shown (ms).
    shown: f64,
    /// A wake-up for the end of the indicator's hold is on its way
    /// ([`wake_after_hold`]).
    hold_timer: bool,
    /// The indicator's opacity.
    alpha: f32,
    /// The surface is dark (the indicator's color).
    dark: bool,
    /// The refresh spinner shows.
    refreshing: bool,
    /// `refreshing` turned off while pulled past the top: the spinner keeps
    /// turning and fades out until the offset returns to 0.
    dismissing: bool,
    /// When the current refresh spin started (ms), so large monotonic
    /// timestamps do not lose precision in `f32`.
    spin_start: Option<f64>,
    /// The spinner's angle (radians).
    spin: f32,
    /// The view above the container that holds the indicator and the
    /// spinner.
    overlay: Option<Retained<NSView>>,
    /// The indicator's layer.
    indicator: Option<Retained<CALayer>>,
    /// The refresh spinner's layer, with a sublayer per spoke.
    spinner: Option<Retained<CALayer>>,
    /// Trackpad offsets waiting to be shown ([`Resampled`]).
    resampled: Option<Resampled>,
    /// When the moving offset should be committed to the container's
    /// bounds (ms; [`COMMIT_MS`] after the last move).
    commit_at: f64,
    /// A bounds-commit task is scheduled.
    commit_armed: bool,
    /// Sticky cells pinned while the offset shows as a layer transform:
    /// their layers moved, their `NSView` frames wait for the bounds
    /// commit ([`pin_sticky`], [`place_shifted`]).
    shifted: Shifted,
    /// Since when the armed commit found the view at rest (ms). Without
    /// inputs it waits at most [`REST_WAIT`] from then for the display link.
    rested_at: Option<f64>,
    /// The zoom a pinch began at (a Control + wheel one's moves on at the
    /// limits, [`pinch`]).
    pinch_from: f32,
    /// The zoom last reported to the engine.
    reported_zoom: f32,
    /// The core deleted the view ([`deleted`]): its refresh spinner no
    /// longer turns.
    deleted: bool,
    /// Its fading edges, while `fadingEdgeLength` asks for any
    /// ([`update_fade`]).
    fade: Option<Box<Fade>>,
}

/// Where trackpad events (gestures and their momentum) put the offset, by
/// the events' time (ms), shown at display frames ([`tick`]) rather than
/// as they come. Events come at about the display's rate but not in step
/// with it: shown as they come, some frames get two and some none, and a
/// steady scroll judders (measured on a 120 Hz screen: up to a quarter of
/// the frames of a fling moved twice or not at all, depending on how the
/// events fell between the frames). Each frame shows the offset the
/// events give for a moment one event interval before it, interpolated,
/// so every frame moves by what that interval did.
#[derive(Debug, Default, Clone)]
struct Resampled {
    /// `(time, offset)`, oldest first; the first is the offset shown
    /// when the events began.
    points: std::collections::VecDeque<(f64, Offset)>,
    /// The time between events (ms), smoothed.
    interval: f64,
}

impl Resampled {
    /// The newest offset (where the events have put the view).
    fn goal(&self) -> Option<Offset> {
        self.points.back().map(|p| p.1)
    }

    /// How long after an event (ms) the frames show where it put the view:
    /// a little more than an interval, so the event after it has come by
    /// then, even a little late.
    fn delay(&self) -> f64 {
        self.interval + 2.0
    }

    /// Adds where an event at `time` put the offset.
    fn push(&mut self, time: f64, pos: Offset) {
        match self.points.back() {
            Some(&(last, _)) if time <= last => {
                // The same instant (or out of order): the newest wins.
                self.points.pop_back();
                self.points.push_back((last, pos));
            }
            Some(&(last, _)) => {
                // Gaps beyond a frame at 60 Hz are pauses, not the rate.
                let gap = (time - last).clamp(4.0, 17.0);
                self.interval += (gap - self.interval) * 0.25;
                self.points.push_back((time, pos));
            }
            None => self.points.push_back((time, pos)),
        }
    }

    /// The offset at `t` (ms), dropping points before it, and whether
    /// `t` is past the newest (which it then is).
    fn sample(&mut self, t: f64) -> (Offset, bool) {
        while self.points.len() > 2 && self.points[1].0 <= t {
            self.points.pop_front();
        }
        let Some(&(t0, p0)) = self.points.front() else {
            return (Offset::default(), true);
        };
        let Some(&(t1, p1)) = self.points.get(1) else {
            return (p0, true);
        };
        if t >= t1 {
            return (p1, true);
        }
        let k = if t1 > t0 {
            ((t - t0) / (t1 - t0)).clamp(0.0, 1.0)
        } else {
            1.0
        };
        (p0.lerp(p1, k as f32), false)
    }
}

// Accessors.

fn viewport(state: &ViewState, horizontal: bool) -> f32 {
    if horizontal {
        state.frame.size.width.0
    } else {
        state.frame.size.height.0
    }
}

fn main(s: &ScrollState) -> f32 {
    if s.horizontal { s.x } else { s.y }
}

fn pos(s: &ScrollState) -> Offset {
    Offset::new(s.x, s.y)
}

/// The offset of `view` (0, 0 for a view that does not scroll).
fn current(view: &NshView) -> Offset {
    view.state()
        .scroll
        .as_deref()
        .map_or(Offset::default(), pos)
}

/// The rest limits, `(min, max)`: along the main axis (the top is lower
/// while the refresh spinner shows), along both for a zoomable view; the
/// other axis stays at 0.
fn limits(state: &ViewState) -> (Offset, Offset) {
    let Some(s) = &state.scroll else {
        return Default::default();
    };
    range(s, (state.frame.size.width.0, state.frame.size.height.0))
}

/// [`limits`] of scroll state `s` in a viewport of `viewport` points.
fn range(s: &ScrollState, viewport: (f32, f32)) -> (Offset, Offset) {
    let (mx, my) = s.max(viewport);
    let top = if !s.horizontal && s.live.refreshing {
        -s.behavior.refresh_inset().0
    } else {
        0.0
    };
    if s.behavior.zooms() {
        (Offset::new(0.0, top), Offset::new(mx, my))
    } else if s.horizontal {
        (Offset::default(), Offset::new(mx, 0.0))
    } else {
        (Offset::new(0.0, top), Offset::new(0.0, my))
    }
}

/// `p` within `limits`.
fn clamp(p: Offset, (min, max): (Offset, Offset)) -> Offset {
    Offset::new(
        p.x.clamp(min.x, max.x.max(min.x)),
        p.y.clamp(min.y, max.y.max(min.y)),
    )
}

/// Where an offset `p` at rest goes back to: within `limits`, or `None`
/// when it is already there (to half a point).
fn rest_at(p: Offset, (min, max): (Offset, Offset)) -> Option<Offset> {
    let to = clamp(p, (min, max));
    ((to.x - p.x).abs() > 0.5 || (to.y - p.y).abs() > 0.5).then_some(to)
}

/// `p` moved by `d`, stopping at the limits; past them (the refresh space)
/// it only moves back.
fn stop_at_edges(p: Offset, d: Offset, (min, max): (Offset, Offset)) -> Offset {
    let one = |p: f32, d: f32, min: f32, max: f32| (p + d).clamp(min.min(p), max.max(min).max(p));
    Offset::new(one(p.x, d.x, min.x, max.x), one(p.y, d.y, min.y, max.y))
}

/// How a trackpad gesture stretches content past an edge along one axis
/// ([`stretched`]).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Rubber {
    /// The view bounces: otherwise the content stops at the edges.
    bounces: bool,
    /// The refresh threshold (points) of a vertical view that pulls to
    /// refresh and is not refreshing: past its start (the top) it is less
    /// stiff short of the threshold.
    refresh: Option<f32>,
}

impl Rubber {
    /// The rubber band of `s` (in `state`) along an axis.
    fn of(state: &ViewState, s: &ScrollState, horizontal: bool) -> Self {
        let refreshes = !horizontal
            && !s.horizontal
            && !s.live.refreshing
            && state.events.contains(EventKind::Refresh);
        Self {
            bounces: s.behavior.bounces,
            refresh: refreshes.then(|| s.behavior.refresh_threshold().0),
        }
    }
}

/// How far content shows past an edge for fingers that took it `force`
/// points past it: a twentieth ([`STRETCH`]), or, past the start of a view
/// that refreshes at `refresh` points, less stiff short of that: AppKit's
/// refresh controller divides the fingers' moves by `0.1 + 0.9 p^4` of the
/// share `p` of the threshold shown, so the fingers take 5.6 times the
/// threshold to reach it.
fn stretch_for(force: f32, refresh: Option<f32>) -> f32 {
    let Some(t) = refresh.filter(|t| *t > 0.0) else {
        return force / STRETCH;
    };
    let full = soft_force(t, t);
    if force >= full {
        return t + (force - full) / STRETCH;
    }
    // The fingers' travel only grows with the stretch: halve its range.
    let (mut lo, mut hi) = (0.0f32, t);
    for _ in 0..30 {
        let mid = (lo + hi) / 2.0;
        if soft_force(mid, t) < force {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    (lo + hi) / 2.0
}

/// The fingers' travel (points) that stretches content `stretch` past the
/// start of a view that refreshes at `threshold` ([`stretch_for`]): the
/// stiffness added up.
fn soft_force(stretch: f32, threshold: f32) -> f32 {
    let below = stretch.min(threshold);
    let p = below / threshold;
    let soft = REFRESH_SOFT * below + (1.0 - REFRESH_SOFT) / 5.0 * below * p.powi(4);
    STRETCH * (soft + (stretch - below))
}

/// The fingers' travel (points) that shows content `stretch` past an edge:
/// [`stretch_for`]'s inverse.
fn force_for(stretch: f32, refresh: Option<f32>) -> f32 {
    match refresh.filter(|t| *t > 0.0) {
        Some(t) => soft_force(stretch, t),
        None => stretch * STRETCH,
    }
}

/// Where content shows along an axis of limits `min..=max` when a
/// gesture's deltas put it at `raw`: past them stretched as `NSScrollView`
/// stretches it ([`stretch_for`]), or at them when the view does not
/// bounce.
fn stretched(raw: f32, min: f32, max: f32, r: Rubber) -> f32 {
    if raw < min {
        if r.bounces {
            min - stretch_for(min - raw, r.refresh)
        } else {
            min
        }
    } else if raw > max {
        if r.bounces {
            max + stretch_for(raw - max, None)
        } else {
            max
        }
    } else {
        raw
    }
}

/// Where a gesture's deltas would have put content that shows at `p`
/// ([`stretched`]'s inverse): fingers that touch stretched content go on
/// from where it shows.
fn unstretched(p: f32, min: f32, max: f32, r: Rubber) -> f32 {
    if p < min {
        min - force_for(min - p, r.refresh)
    } else if p > max {
        max + force_for(p - max, None)
    } else {
        p
    }
}

/// A trackpad gesture's move by `d` along an axis of limits `min..=max`,
/// its deltas having put content at `raw` and it showing at `p`: `(raw,
/// shown)` after it. Past an edge a move further out stretches the content
/// ([`stretched`]), and a move back takes the stretch back one to one, as
/// AppKit's does (what goes past the edge then scrolls the content).
fn gesture_move(raw: f32, p: f32, d: f32, min: f32, max: f32, r: Rubber) -> (f32, f32) {
    if (p < min && d > 0.0) || (p > max && d < 0.0) {
        let shown = p + d;
        return (unstretched(shown, min, max, r), shown);
    }
    let raw = raw + d;
    (raw, stretched(raw, min, max, r))
}

fn gesture_edge_intent(prev: f32, raw: f32, min: f32, max: f32, delta: f32) -> Option<f32> {
    ((prev >= min && raw < min) || (prev <= max && raw > max)).then_some(delta)
}

/// The fingers' speed through a trackpad gesture as AppKit's scrolling
/// measures it, which `NSScrollView` glides at once they lift
/// ([`momentum_begin`]): `_NSScrollingConcurrentEventMonitor`'s `velocity`
/// on macOS 26 (tabulated by feeding it events; by hand it gave the speed
/// `NSScrollView`'s glides started at in 72 of 74 flicks, to the microsecond
/// the events' times were logged in). An event counts along the axis it
/// moves most along (vertically when both are equal), at 0 along the
/// other, over the time since the last event taken: that speed is all of
/// it where there is none yet or it turns the other way, and otherwise
/// leaves [`SPEED_KEEP`] of the speed so far. An event within
/// [`SPEED_MERGE`] of the last one taken is left out, and one
/// [`SPEED_RESET`] or more after it starts over from 0. Fingers resting on
/// the trackpad send events that move by 0, so a few of them after a stop
/// leave nearly nothing to glide with.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(crate) struct GestureSpeed {
    /// Points per ms along each axis (positive: the offset grows).
    speed: (f64, f64),
    /// When the last event taken came (ms).
    last: f64,
}

impl GestureSpeed {
    /// A gesture began at `time` (ms): its own move does not count.
    pub(crate) fn began(time: f64) -> Self {
        Self {
            speed: (0.0, 0.0),
            last: time,
        }
    }

    /// The gesture moved the offset by `(dx, dy)` points (0 for fingers
    /// resting) in an event at `time` (ms).
    pub(crate) fn add(&mut self, time: f64, dx: f32, dy: f32) {
        let dt = time - self.last;
        if dt <= SPEED_MERGE {
            return;
        }
        self.last = time;
        if dt >= SPEED_RESET {
            self.speed = (0.0, 0.0);
            return;
        }
        let (dx, dy) = if dx.abs() > dy.abs() {
            (f64::from(dx), 0.0)
        } else {
            (0.0, f64::from(dy))
        };
        let one = |speed: f64, d: f64| {
            let now = d / dt;
            if now == 0.0 {
                SPEED_KEEP * speed
            } else if speed == 0.0 || (now > 0.0) != (speed > 0.0) {
                now
            } else {
                (1.0 - SPEED_KEEP) * now + SPEED_KEEP * speed
            }
        };
        self.speed = (one(self.speed.0, dx), one(self.speed.1, dy));
    }

    /// The speed now (points per ms).
    pub(crate) fn get(&self) -> Offset {
        Offset::new(self.speed.0 as f32, self.speed.1 as f32)
    }
}

/// How long (ms) a glide at `speed` (points per ms) lasts ([`GLIDE_SCALE`]).
fn glide_duration(speed: f32) -> f64 {
    1000.0 * (f64::from(speed).abs() / GLIDE_SCALE).cbrt()
}

/// How far (points, signed as `speed`) a glide at `speed` goes in all.
fn glide_distance(speed: f32) -> f32 {
    (f64::from(speed) * glide_duration(speed) / 4.0) as f32
}

/// Where a glide from `from` at `speed` (points per ms) is `t` ms after it
/// began: `NSScrollView`'s, whose speed falls as the cube of the time left
/// ([`GLIDE_SCALE`]).
fn glide_at(from: f32, speed: f32, t: f64) -> f32 {
    let end = glide_duration(speed);
    if end <= 0.0 {
        return from;
    }
    let left = (1.0 - t / end).clamp(0.0, 1.0);
    (f64::from(from) + f64::from(glide_distance(speed)) * (1.0 - left.powi(4))) as f32
}

/// The speed (points per ms) of a glide at `speed` `t` ms after it began.
fn glide_speed_at(speed: f32, t: f64) -> f32 {
    let end = glide_duration(speed);
    if end <= 0.0 {
        return 0.0;
    }
    let left = (1.0 - t / end).clamp(0.0, 1.0);
    (f64::from(speed) * left.powi(3)) as f32
}

/// When (ms after it began) a glide at `speed` has gone `d` points (signed
/// as `speed`; all of it at most).
fn glide_time_to(speed: f32, d: f32) -> f64 {
    let all = f64::from(glide_distance(speed));
    if all == 0.0 {
        return 0.0;
    }
    let share = (f64::from(d) / all).clamp(0.0, 1.0);
    glide_duration(speed) * (1.0 - (1.0 - share).powf(0.25))
}

/// Where one axis of a coast ([`Phase::Coast`]) is `t` ms into it, between
/// the edges `min` and `max`, and how it moves on (`None` once at rest). A
/// glide that runs into an edge leaves it as AppKit's glide calculator
/// does (tabulated): on a view that `bounces` it springs back from the
/// edge, taking on at the glide's speed there, and on another it stops
/// there. A glide from past an edge back in runs into the far one only.
fn coast(m: Motion, t: f64, min: f32, max: f32, bounces: bool) -> (f32, Option<Motion>) {
    let max = max.max(min);
    match m {
        Motion::Still(at) => (at, None),
        Motion::Glide { from, speed } => {
            let at = glide_at(from, speed, t);
            let edge = if speed > 0.0 && at > max && from <= max {
                Some(max)
            } else if speed < 0.0 && at < min && from >= min {
                Some(min)
            } else {
                None
            };
            match edge {
                Some(edge) if bounces => {
                    let since = glide_time_to(speed, edge - from);
                    let spring = Motion::spring(
                        edge,
                        0.0,
                        glide_speed_at(speed, since) * BOUNCE_SPEED,
                        since,
                    );
                    coast(spring, t, min, max, bounces)
                }
                Some(edge) => (edge, None),
                None if t >= glide_duration(speed) => (at, None),
                None => (at, Some(m)),
            }
        }
        Motion::Spring {
            edge,
            from,
            speed,
            since,
            duration,
        } => {
            let t = t - since;
            if t >= duration {
                (edge, None)
            } else {
                (edge + bounce_at(from, speed, t.max(0.0)), Some(m))
            }
        }
    }
}

/// How one axis let go at `p`, `back` being where it rests within the
/// limits, moves on at `speed` (points per ms), as AppKit's glide
/// calculator takes it on from past an edge (tabulated): it glides back in
/// where the glide would take it past the edge, and otherwise springs back
/// from where it is at that speed (going on out first when moving out).
fn let_go(p: f32, back: f32, speed: f32) -> Motion {
    if p == back {
        return Motion::Still(p);
    }
    let rests_inside = (p + glide_distance(speed) - back) * (back - p) > 0.0;
    if (back - p) * speed > 0.0 && rests_inside {
        Motion::Glide { from: p, speed }
    } else {
        Motion::spring(back, p - back, speed * BOUNCE_SPEED, 0.0)
    }
}

/// How far past its edge (points, signed as offsets) a spring back is `t`
/// ms after it started `from` past it, `speed` being [`BOUNCE_SPEED`] of
/// the content's speed then (points per ms): AppKit's spring
/// ([`BOUNCE_TIME`]). Leaving the edge it goes out to `speed * BOUNCE_TIME
/// / e` at `BOUNCE_TIME` and back; let go at rest it falls as
/// `e^(-t / BOUNCE_TIME)`. 0 once it would cross the edge.
fn bounce_at(from: f32, speed: f32, t: f64) -> f32 {
    if from == 0.0 && speed == 0.0 {
        return 0.0;
    }
    let (x0, v0) = (f64::from(from), f64::from(speed));
    let x = (x0 + v0 * t) * (-t / BOUNCE_TIME).exp();
    let side = if x0 != 0.0 { x0 } else { v0 };
    if x * side > 0.0 { x as f32 } else { 0.0 }
}

/// How long (ms) a spring back from `from` past its edge at `speed`
/// ([`bounce_at`]) takes to come within half a point of it on its way back.
fn bounce_duration(from: f32, speed: f32) -> f64 {
    let (mut t, mut last) = (0.0, from.abs());
    while t < 10_000.0 {
        t += 1.0;
        let x = bounce_at(from, speed, t).abs();
        if x == 0.0 || (x <= 0.5 && x <= last) {
            break;
        }
        last = x;
    }
    t
}

/// How far a zoomable view is zoomed (1 for any other view): the
/// container's bounds are its size over it.
pub(crate) fn zoom(view: &NshView) -> f32 {
    view.state().scroll.as_ref().map_or(1.0, |s| s.zoom)
}

/// The room before zoomed content smaller than the viewport, which a
/// zoomable view with `centerContent` centers (viewport points).
fn centered(state: &ViewState) -> Offset {
    let Some(s) = &state.scroll else {
        return Offset::default();
    };
    if !s.behavior.zooms() || !s.behavior.center_content {
        return Offset::default();
    }
    let inset = s.behavior.content_inset.map(|v| v.0);
    let free = |viewport: f32, content: f32| ((viewport - content * s.zoom) / 2.0).max(0.0);
    Offset::new(
        free(
            state.frame.size.width.0 - inset.left - inset.right,
            s.content.0,
        ),
        free(
            state.frame.size.height.0 - inset.top - inset.bottom,
            s.content.1,
        ),
    )
}

/// The content point (unzoomed) at point `at` of the viewport.
fn content_at(view: &NshView, at: Offset) -> Offset {
    let (ox, oy) = bounds_origin(view);
    let z = zoom(view);
    Offset::new(at.x / z + ox, at.y / z + oy)
}

/// `scale` within the zoom limits; past them by a rubber band while
/// pinching (`rubber`) when `bouncesZoom`, as the web's.
fn limit_zoom(b: &ScrollBehavior, scale: f32, rubber: bool) -> f32 {
    let (min, max) = (b.min_zoom, b.max_zoom.max(b.min_zoom));
    if scale > max {
        if rubber && b.bounces_zoom {
            max * (scale / max).powf(0.3)
        } else {
            max
        }
    } else if scale < min {
        if rubber && b.bounces_zoom {
            min * (scale / min).powf(0.3)
        } else {
            min
        }
    } else {
        scale
    }
}

/// The offset reported to the engine and in events: UIKit's
/// `contentOffset`, within the content.
fn reported(state: &ViewState) -> (f32, f32) {
    let Some(s) = &state.scroll else {
        return (0.0, 0.0);
    };
    let (mx, my) = s.max((state.frame.size.width.0, state.frame.size.height.0));
    let inset = s.behavior.content_inset.map(|v| v.0);
    (
        s.x.clamp(0.0, mx) - inset.left,
        s.y.clamp(0.0, my) - inset.top,
    )
}

/// Milliseconds on `surface`'s animation clock ([`Surface::clock`]), the
/// frames' and the input's.
pub(crate) fn now(surface: &Surface) -> f64 {
    surface.now() * 1000.0
}

/// Milliseconds on `CACurrentMediaTime`'s clock: for what real-time timers
/// ([`later`]) wait for, which a test's hold of the app's clock does not
/// stop (an offset's commit to the bounds, the pointer's repick).
pub(crate) fn real_now() -> f64 {
    objc2_quartz_core::CACurrentMediaTime() * 1000.0
}

fn phase(view: &NshView) -> Phase {
    view.state()
        .scroll
        .as_ref()
        .map_or(Phase::Idle, |s| s.live.phase)
}

fn set_phase(view: &NshView, phase: Phase) {
    if let Some(s) = view.state_mut().scroll.as_mut() {
        s.live.phase = phase;
    }
}

/// Whether the user may scroll `view`.
fn enabled(view: &NshView) -> bool {
    view.state()
        .scroll
        .as_ref()
        .is_some_and(|s| s.behavior.enabled)
}

/// Whether `view` is in a window (gets frames).
fn mapped(view: &NshView) -> bool {
    view.ns().window().is_some()
}

/// Whether `view` is a scroll view the user can scroll by `(dx, dy)`
/// (wheel deltas: positive moves the content up / left): it is enabled,
/// scrolls along that axis and is not at that edge yet. Input uses it to
/// pick which of nested scroll views a wheel moves.
pub(crate) fn can_scroll(view: &NshView, dx: f32, dy: f32) -> bool {
    let state = view.state();
    let Some(s) = &state.scroll else {
        return false;
    };
    if !s.behavior.enabled {
        return false;
    }
    let (min, max) = limits(&state);
    let (d, p) = (wheel_delta(s, dx, dy), pos(s));
    let moves = |d: f32, p: f32, min: f32, max: f32| {
        max > min && ((d > 0.0 && p < max - 0.5) || (d < 0.0 && p > min + 0.5))
    };
    moves(d.x, p.x, min.x, max.x) || moves(d.y, p.y, min.y, max.y)
}

/// How far scroll view `view` can still scroll along its axis
/// (`horizontal`) from where it is now: back towards its top or left and on towards its
/// bottom or right, in points (`None`: it is no scroll view). A disabled
/// one has no room: no gesture moves it. The test agent asks it before it
/// scrolls a view near an edge into view, so it does not pull a list
/// already at that end ([`nsh_testing::agent::Native::scroll_room`]).
#[cfg(feature = "dev")]
pub(crate) fn room(view: &NshView, horizontal: bool) -> Option<(f32, f32)> {
    let state = view.state();
    let s = state.scroll.as_ref()?;
    Some(room_in(
        s,
        (state.frame.size.width.0, state.frame.size.height.0),
        horizontal,
    ))
}

/// [`room`] for scroll state `s` in a viewport of `viewport` points.
#[cfg(any(feature = "dev", test))]
fn room_in(s: &ScrollState, viewport: (f32, f32), horizontal: bool) -> (f32, f32) {
    if !s.behavior.enabled {
        return (0.0, 0.0);
    }
    let (min, max) = range(s, viewport);
    let (p, min, max) = if horizontal {
        (s.x, min.x, max.x)
    } else {
        (s.y, min.y, max.y)
    };
    let (back, on) = ((p - min).max(0.0), (max - p).max(0.0));
    // A mirrored view's offset counts from its right.
    if horizontal && s.mirrored {
        (on, back)
    } else {
        (back, on)
    }
}

/// Whether `view` is a scroll view the user can move at all: it is
/// enabled and its content is larger than its viewport along its axis
/// (a zoomable view's along either).
/// Unlike [`can_scroll`] it needs no direction, so input can ask it as a
/// scroll begins, before the scroll has one: an embedded app passes on a
/// scroll with no such view under the pointer
/// ([`crate::input::forwards_scroll`]).
pub(crate) fn movable(view: &NshView) -> bool {
    let state = view.state();
    state
        .scroll
        .as_ref()
        .is_some_and(|s| movable_in(s, (state.frame.size.width.0, state.frame.size.height.0)))
}

/// [`movable`] for scroll state `s` in a viewport of `viewport` points.
fn movable_in(s: &ScrollState, viewport: (f32, f32)) -> bool {
    let (min, max) = range(s, viewport);
    s.behavior.enabled && (max.x > min.x || max.y > min.y)
}

/// Which scroll view in `chain` (innermost first) a trackpad gesture by
/// `(dx, dy)` stretches past its edge, when [`can_scroll`] found none that can
/// move:
///
/// 1. The innermost bouncing scroll view along the gesture's axis whose
///    content overflows, that zooms, or (vertically) that pulls to refresh.
/// 2. Otherwise, for a vertical gesture only, the outermost enabled vertical
///    scroll view in `chain`, if it bounces: on macOS, AppKit's `.automatic`
///    elasticity still stretches a standalone short vertical scroll view while
///    horizontal elasticity requires overflow, and a fitting inner vertical
///    scroll view (an editor as tall as its document inside a list) hands the
///    stretch to the list around it.
pub(crate) fn bounce_target(chain: &[NshView], dx: f32, dy: f32) -> Option<NshView> {
    let horizontal = dx.abs() > dy.abs();
    let kind = |i: usize| {
        let state = chain[i].state();
        let refreshes = state.events.contains(EventKind::Refresh);
        state.scroll.as_ref().map(|s| {
            bounce_kind(
                s,
                (state.frame.size.width.0, state.frame.size.height.0),
                horizontal,
                refreshes,
            )
        })
    };
    let idx = bounce_index(chain.len(), kind, horizontal)?;
    Some(chain[idx].clone())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bounce {
    /// Does not participate along this gesture's axis.
    None,
    /// Stretches at its edge: zooms, overflows along the gesture's axis, or
    /// pulls to refresh vertically.
    Primary,
    /// Enabled vertical scroll view whose content fits with `bounces: true`:
    /// stretches only when it is the outermost enabled vertical scroll view.
    VerticalFit,
    /// Enabled vertical scroll view with `bounces: false`: never stretches,
    /// and claims the outer vertical slot so a fitting inner view stays still.
    VerticalRigid,
}

fn bounce_kind(s: &ScrollState, viewport: (f32, f32), horizontal: bool, refreshes: bool) -> Bounce {
    if !s.behavior.enabled {
        return Bounce::None;
    }
    if s.behavior.zooms() {
        return if s.behavior.bounces {
            Bounce::Primary
        } else {
            Bounce::None
        };
    }
    if s.horizontal != horizontal {
        return Bounce::None;
    }
    let (min, max) = range(s, viewport);
    if horizontal {
        return if s.behavior.bounces && max.x > min.x {
            Bounce::Primary
        } else {
            Bounce::None
        };
    }
    if !s.behavior.bounces {
        return Bounce::VerticalRigid;
    }
    if max.y > min.y || refreshes {
        Bounce::Primary
    } else {
        Bounce::VerticalFit
    }
}

/// The index [`bounce_target`] picks among `len` views (innermost first)
/// whose [`Bounce`] classification is `kind(i)`, without collecting them.
fn bounce_index(
    len: usize,
    kind: impl Fn(usize) -> Option<Bounce>,
    horizontal: bool,
) -> Option<usize> {
    if let Some(i) = (0..len).find(|&i| kind(i) == Some(Bounce::Primary)) {
        return Some(i);
    }
    if horizontal {
        return None;
    }
    let outermost = (0..len)
        .rev()
        .find(|&i| matches!(kind(i), Some(Bounce::VerticalFit | Bounce::VerticalRigid)))?;
    (kind(outermost) == Some(Bounce::VerticalFit)).then_some(outermost)
}

/// Sends `kind` with the offset if JS listens to it.
fn emit(surface: &Rc<Surface>, view: &NshView, kind: EventKind) {
    if kind == EventKind::ScrollEnd {
        // Snapping animated values that follow it settle.
        let id = view.state().id;
        if surface.anim.borrow_mut().scroll_ended(id) {
            surface.ensure_ticking();
        }
        // A pan brought other images into sight.
        sharpen_images(view);
    }
    let (id, x, y) = {
        let state = view.state();
        if !state.events.contains(kind) {
            return;
        }
        let (x, y) = reported(&state);
        (state.id, x, y)
    };
    surface.event(id, kind, EventPayload::Scroll(point(Points(x), Points(y))));
}

/// Ends a glide, a spring back or a snap a new input interrupts
/// (`onMomentumEnd` for a glide or a snap after a flick, as UIKit sends
/// when a drag catches a glide).
fn interrupt(surface: &Rc<Surface>, view: &NshView) {
    settle(surface, view);
    let momentum = matches!(
        phase(view),
        Phase::Coast { momentum: true, .. } | Phase::Animate { momentum: true, .. }
    );
    set_phase(view, Phase::Idle);
    if momentum {
        emit(surface, view, EventKind::MomentumEnd);
    }
}

/// A trackpad event at `time` (ms, on the display link's clock) put the
/// offset at `pos`: shown from the next frame on ([`Resampled`]).
fn feed(surface: &Rc<Surface>, view: &NshView, to: Offset, time: f64) {
    if !mapped(view) {
        return moved_to(surface, view, to);
    }
    {
        let mut state = view.state_mut();
        let Some(s) = state.scroll.as_mut() else {
            return;
        };
        let shown = pos(s);
        let r = s.live.resampled.get_or_insert_with(|| Resampled {
            points: Default::default(),
            interval: EVENT_INTERVAL,
        });
        if r.points.is_empty() {
            // The motion starts from what shows, an interval before.
            r.points.push_back((time - r.interval, shown));
        }
        r.push(time, to);
    }
    ensure_ticking(surface, view);
}

/// The offset trackpad events have put `view` at (ahead of what shows
/// while [`Resampled`] catches up).
fn goal(s: &ScrollState) -> Offset {
    s.live
        .resampled
        .as_ref()
        .and_then(Resampled::goal)
        .unwrap_or_else(|| pos(s))
}

/// Shows where trackpad events put `view` at once (something else moves
/// it from there).
fn settle(surface: &Rc<Surface>, view: &NshView) {
    let goal = {
        let mut state = view.state_mut();
        let Some(s) = state.scroll.as_mut() else {
            return;
        };
        match s.live.resampled.take().and_then(|r| r.goal()) {
            Some(goal) => goal,
            None => return,
        }
    };
    moved_to(surface, view, goal);
}

// Moving.

/// The container bounds origin that shows the scroll offset: the content
/// point (unzoomed) at the viewport's top left. Mirrored children are
/// placed from the right: the offset runs the other way.
pub(crate) fn bounds_origin(view: &NshView) -> (f32, f32) {
    let state = view.state();
    let Some(s) = &state.scroll else {
        return (0.0, 0.0);
    };
    let inset = s.behavior.content_inset.map(|v| v.0);
    let room = centered(&state);
    let x = (s.x - inset.left - room.x) / s.zoom;
    (
        if s.mirrored { -x } else { x },
        (s.y - inset.top - room.y) / s.zoom,
    )
}

/// A bounds commit follows the last move by this long (ms).
const COMMIT_MS: u64 = 140;

/// Shows the offset by translating the container layer's sublayers: the
/// pixels move without any view geometry changing, so AppKit does not
/// walk the subtree (`setBoundsOrigin` invalidates every descendant's
/// geometry in the window — focus, tracking areas, cursor rects — and
/// hosted views sync their remote state, per scroll step, which is the
/// jank on long lists). The bounds commit once it settles ([`commit`])
/// puts AppKit's model right for the price of one walk per scroll.
/// An input being edited needs live bounds instead: its caret, the input
/// method's candidate window and AppKit's reveal of the selection read the
/// views' geometry, which the layer transform does not move; so does an
/// input whose pad is hosted above transforms outside this view (it does
/// not ride this view's layer), and a zoomable view, whose zoom is the
/// bounds' size. Unedited inputs ride the transform like any other view
/// until the scroll settles (see [`commit_due`]): a field AppKit sees as
/// clipped away still has its text drawn (its `visibleRect` counts it as
/// shown, nsh#7123), so revealing one draws nothing new.
fn apply_offset(surface: &Rc<Surface>, view: &NshView) {
    let origin = bounds_origin(view);
    // Every offset, inset, zoom and mirroring change comes through here:
    // scrolling can only reveal deferred views inside this view's subtree.
    if view.has_waiting() {
        crate::sight::moved();
    }
    let (inputs, zooms) = {
        let state = view.state();
        (
            state.input_count != 0,
            state.scroll.as_ref().is_some_and(|s| s.behavior.zooms()),
        )
    };
    let live = zooms || (inputs && crate::text_input::needs_live_bounds(surface, view));
    if live {
        view.commit_bounds(origin.0, origin.1);
    } else {
        let committed = view.container_bounds_origin();
        view.set_layer_scroll(committed.0 - origin.0, committed.1 - origin.1);
        arm_commit(surface, view);
    }
    // The effects around it (and a screen effect reading the surface)
    // picture the changed viewport again.
    crate::shader::ui_changed(view);
}

/// Schedules the trailing bounds commit, `COMMIT_MS` after the offset
/// last moved (`s.live.commit_at`).
fn arm_commit(surface: &Rc<Surface>, view: &NshView) {
    let (key, id) = {
        let mut state = view.state_mut();
        let Some(s) = state.scroll.as_mut() else {
            return;
        };
        s.live.commit_at = real_now() + COMMIT_MS as f64;
        if std::mem::replace(&mut s.live.commit_armed, true) {
            return;
        }
        (surface.key(), state.id)
    };
    later(COMMIT_MS, move || commit(key, id));
}

/// Views whose layers show a sticky shift their `NSView` frames do not
/// have yet ([`Live::shifted`]).
#[derive(Default, Clone)]
pub(crate) struct Shifted(Vec<NshView>);

impl std::fmt::Debug for Shifted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Shifted({})", self.0.len())
    }
}

/// Gives the sticky cells of `view` pinned by their layers alone
/// ([`pin_sticky`]) their `NSView` frames, as its offset reaches its
/// container's bounds ([`NshView::commit_bounds`]): AppKit's hit tests,
/// conversions and accessibility read the frames.
pub(crate) fn place_shifted(view: &NshView) {
    let cells = match view.state_mut().scroll.as_mut() {
        Some(s) if !s.live.shifted.0.is_empty() => std::mem::take(&mut s.live.shifted.0),
        _ => return,
    };
    for cell in cells {
        cell.place();
    }
}

/// The longest a scroll view without inputs waits for the display link
/// after coming to rest (ms): past the indicator's fade, but bounded even
/// when an animation (a spinner) keeps the link running.
const REST_WAIT: f64 = 1000.0;

/// Whether the armed bounds commit lands at `t` (ms): the offset has not
/// moved for [`COMMIT_MS`] (`commit_at`) and no scroll phase runs (`idle`;
/// input and glides go on as long as they last, each frame moving only the
/// layer transform). Only views without inputs wait further for the display
/// link to rest (`link_busy` false) or [`REST_WAIT`] to pass (`rested_at`).
fn commit_due(
    t: f64,
    commit_at: f64,
    idle: bool,
    link_busy: bool,
    holds_inputs: bool,
    rested_at: &mut Option<f64>,
) -> bool {
    if commit_at - t > 1.0 || !idle {
        *rested_at = None;
        return false;
    }
    let since = *rested_at.get_or_insert(t);
    holds_inputs || !link_busy || t - since >= REST_WAIT
}

/// Commits every pending scroll offset of `surface` to its container's
/// bounds now: before anything asks AppKit where views are (a press's hit
/// test, a conversion of rectangles), which follows the bounds, not the
/// layer transforms showing the offsets meanwhile. The armed commits still
/// run, and find nothing left to move.
pub(crate) fn commit_pending(surface: &Surface) {
    let Ok(mounter) = surface.mounter.try_borrow() else {
        return;
    };
    let pending: Vec<NshView> = mounter
        .views
        .values()
        .filter(|v| {
            v.state()
                .scroll
                .as_ref()
                .is_some_and(|s| s.live.commit_armed)
        })
        .cloned()
        .collect();
    drop(mounter);
    for view in pending {
        commit_now(&view);
    }
}

/// [`commit_pending`] for the scroll views around `view` only (what
/// AppKit's geometry of `view` depends on).
pub(crate) fn commit_ancestors(view: &NshView) {
    for v in std::iter::successors(Some(view.clone()), NshView::parent_view) {
        if v.state()
            .scroll
            .as_ref()
            .is_some_and(|s| s.live.commit_armed)
        {
            commit_now(&v);
        }
    }
}

fn commit_now(view: &NshView) {
    let origin = bounds_origin(view);
    crate::surface::quiet(|| view.commit_bounds(origin.0, origin.1));
}

/// How long [`commit`] waits before checking again (ms): sleeps straight to
/// `commit_at` while the deadline is still ahead instead of polling every 32 ms.
fn commit_retry_ms(t: f64, commit_at: f64) -> u64 {
    if commit_at - t > 1.0 {
        (commit_at - t).ceil() as u64
    } else {
        32
    }
}

/// Moves the scroll offset the layer transform has been showing into the
/// container's bounds: a single subtree walk updates tracking areas,
/// cursor rects and accessibility with where things really are.
fn commit(key: u64, id: nsh_core::NodeId) {
    let Some(surface) = Surface::with_key(key) else {
        return;
    };
    let Ok(mounter) = surface.mounter.try_borrow() else {
        // A batch is being applied: try again shortly.
        later(20, move || commit(key, id));
        return;
    };
    let Some(view) = mounter.views.get(&id).cloned() else {
        return;
    };
    drop(mounter);
    // `setBoundsOrigin` walks the whole subtree (descendants' window
    // geometry, tracking areas, cursor rects, hosted views' remote
    // state). Prefer a quiet frame unless that would leave newly visible
    // fields waiting for an unrelated animation to end.
    let idle = phase(&view) == Phase::Idle;
    let link_busy = surface.wants_frames();
    let delay = {
        let mut state = view.state_mut();
        let holds_inputs = state.input_count != 0;
        let Some(s) = state.scroll.as_mut() else {
            return;
        };
        let t = real_now();
        let due = commit_due(
            t,
            s.live.commit_at,
            idle,
            link_busy,
            holds_inputs,
            &mut s.live.rested_at,
        );
        if due {
            s.live.commit_armed = false;
            s.live.rested_at = None;
            None
        } else {
            Some(commit_retry_ms(t, s.live.commit_at))
        }
    };
    if let Some(delay) = delay {
        later(delay, move || commit(key, id));
        return;
    }
    let origin = bounds_origin(&view);
    crate::surface::quiet(|| view.commit_bounds(origin.0, origin.1));
}

/// Moves `view`'s offset to `to` (not clamped: drags rubber band) and
/// updates everything that follows it.
fn moved_to(surface: &Rc<Surface>, view: &NshView, to: Offset) {
    if current(view) != to {
        shown_at(surface, view, to);
    }
}

/// Shows `view` at offset `to` (and its zoom) and updates everything that
/// follows it.
fn shown_at(surface: &Rc<Surface>, view: &NshView, to: Offset) {
    shown_at_with(surface, view, to, true);
}

fn shown_at_with(surface: &Rc<Surface>, view: &NshView, to: Offset, wake: bool) {
    let visible = view
        .state()
        .scroll
        .as_ref()
        .is_some_and(|s| s.indicator)
        .then(|| view.visible_bounds());
    let (id, x, y, pulled) = {
        let mut state = view.state_mut();
        let (w, h) = (state.frame.size.width.0, state.frame.size.height.0);
        let Some(s) = state.scroll.as_mut() else {
            return;
        };
        // How far it is pulled past its top, when that changes.
        let pulled = (!s.horizontal && (s.y < 0.0 || to.y < 0.0)).then(|| Points((-to.y).max(0.0)));
        (s.x, s.y) = (to.x, to.y);
        if !s.horizontal && to.y >= 0.0 {
            s.live.dismissing = false;
            if !s.live.refreshing {
                s.live.spin_start = None;
                s.live.spin = 0.0;
            }
        }
        if s.indicator && visible.and_then(|v| thumb(s, w, h, v)).is_some() {
            s.live.shown = now(surface);
            s.live.alpha = 1.0;
            s.live.dark = crate::system::dark(surface);
        } else {
            s.live.alpha = 0.0;
        }
        s.live.report = true;
        let (x, y) = reported(&state);
        (state.id, x, y, pulled)
    };
    crate::surface::quiet(|| {
        apply_offset(surface, view);
        pin_sticky(surface, view);
        update_overlays_with(view, visible);
        update_nested_bars(view);
        update_fade(view);
    });
    crate::input::content_moved(surface, Some(view));
    crate::selectable_view::invalidate_cache(surface);
    let mut fed = surface.anim.borrow_mut().scrolled(id, x, y);
    if let Some(distance) = pulled {
        fed |= surface.anim.borrow_mut().pulled(id, distance);
    }
    if fed && surface.mounter.try_borrow().is_ok() {
        // While a batch is applied the surface writes animations after it.
        surface.write_animations();
    }
    if wake {
        if mapped(view) {
            ensure_ticking(surface, view);
        } else {
            // No frames come while it is not in a window: report now.
            report(surface, view);
        }
    }
}

/// What work remains after a non-animated programmatic move whose offset has
/// already been reported synchronously ([`wake_idle_move`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IdleWake {
    None,
    Hold(u64),
    Tick,
}

fn idle_wake_action(
    phase: &Phase,
    resampling: bool,
    spinning: bool,
    outside_rest: bool,
    mapped: bool,
    indicator_visible: bool,
    since_shown: f64,
) -> IdleWake {
    let moving = !matches!(
        phase,
        Phase::Idle | Phase::Thumb { .. } | Phase::Wheel { gesture: true, .. }
    );
    if moving || resampling || spinning || outside_rest {
        IdleWake::Tick
    } else if mapped && indicator_visible {
        match indicator_hold_left(since_shown) {
            Some(ms) => IdleWake::Hold(ms),
            None => IdleWake::Tick,
        }
    } else {
        IdleWake::None
    }
}

/// Schedules only what a non-animated move still needs after [`report`]:
/// frames for motion, resampling, the refresh spinner, or out-of-rest
/// clamping; a direct [`wake_after_hold`] timer when the overlay indicator is
/// showing; otherwise nothing (no `CADisplayLink` wakeup).
fn wake_idle_move(surface: &Rc<Surface>, view: &NshView) {
    let action = {
        let state = view.state();
        let Some(s) = state.scroll.as_ref() else {
            return;
        };
        if s.live.ticking {
            return;
        }
        let spinning = !s.horizontal
            && main(s) < 0.0
            && (s.live.refreshing || s.live.dismissing)
            && !s.live.deleted
            && s.behavior.refresh_indicator.is_none();
        let outside_rest = s.live.phase == Phase::Idle && rest_at(pos(s), limits(&state)).is_some();
        idle_wake_action(
            &s.live.phase,
            s.live.resampled.is_some(),
            spinning,
            outside_rest,
            mapped(view),
            s.indicator && s.live.alpha > 0.0,
            now(surface) - s.live.shown,
        )
    };
    match action {
        IdleWake::None => {}
        IdleWake::Hold(ms) => wake_after_hold(surface, view, ms),
        IdleWake::Tick => ensure_ticking(surface, view),
    }
}

fn report(surface: &Surface, view: &NshView) {
    let (id, x, y, applied, zoom, unzoomed) = {
        let mut state = view.state_mut();
        let Some(s) = state.scroll.as_mut() else {
            return;
        };
        if !std::mem::take(&mut s.live.report) {
            return;
        }
        let applied = s.applied;
        // The zoom goes before the offset it changed: `onScroll` carries it
        // (and the 1 a view that zooms no more is back at).
        let known = s.behavior.zooms() || s.live.reported_zoom != 0.0;
        let zoom = (known && s.zoom != s.live.reported_zoom).then(|| {
            s.live.reported_zoom = s.zoom;
            s.zoom
        });
        let unzoomed = (s.zoom - 1.0).abs() < 1e-4;
        let (x, y) = reported(&state);
        (state.id, x, y, applied, zoom, unzoomed)
    };
    surface.set_raster_scroll(id, unzoomed.then_some((x, y)));
    if let Some(zoom) = zoom {
        surface.control(|c| c.zoom(id, zoom));
    }
    surface.control(|c| c.scroll(id, point(Points(x), Points(y)), applied));
    crate::access::scroll_bar::moved(view);
}

/// Eases to `to` (clamped to the rest limits).
fn animate_to(
    surface: &Rc<Surface>,
    view: &NshView,
    to: Offset,
    duration: f64,
    momentum: bool,
    end: bool,
) {
    settle(surface, view);
    let to = clamp(to, limits(&view.state()));
    let from = current(view);
    if from.distance(to) < 0.5 || duration <= 0.0 {
        set_phase(view, Phase::Idle);
        moved_to(surface, view, to);
        if momentum {
            emit(surface, view, EventKind::MomentumEnd);
        }
        if end {
            emit(surface, view, EventKind::ScrollEnd);
        }
        return;
    }
    set_phase(
        view,
        Phase::Animate {
            from,
            to,
            start: now(surface),
            duration,
            momentum,
            end,
        },
    );
    ensure_ticking(surface, view);
}

/// The user let go moving the offset at `speed` points per ms (positive:
/// it grows): springs back or glides back in from past an edge, snaps or
/// settles. Snapping uses `snap_velocity` when it is not 0 (a settled mouse
/// wheel), else the speed along the main axis.
fn release(surface: &Rc<Surface>, view: &NshView, speed: Offset, snap_velocity: f32) {
    settle(surface, view);
    let (p, back, target, v) = {
        let state = view.state();
        let Some(s) = &state.scroll else { return };
        let lims = limits(&state);
        let (p, max) = (pos(s), lims.1.along(s.horizontal));
        let v = speed.along(s.horizontal);
        let pos = main(s);
        let lead = if s.horizontal {
            s.behavior.content_inset.left.0
        } else {
            s.behavior.content_inset.top.0
        };
        let dim = viewport(&state, s.horizontal);
        let snap_velocity = if snap_velocity == 0.0 {
            v
        } else {
            snap_velocity
        };
        // Snap points are content offsets: UIKit's coordinates. Zoomed
        // content does not snap.
        let target = s
            .behavior
            .snap_target(
                Points(pos - lead),
                projected(Points(pos), v, rate(&s.behavior)) - Points(lead),
                snap_velocity,
                Points(dim),
                Points(max + dim - lead),
            )
            .filter(|_| !s.behavior.zooms())
            .map(|t| (p.with(s.horizontal, t.0 + lead), t.0 + lead - pos));
        (p, clamp(p, lims), target, v)
    };
    if p.distance(back) > 0.5 || (back.y == 0.0 && p.y < 0.0) {
        // From where it showed when the fingers let go, at their speed then
        // (0 after a pause: [`GestureSpeed`]).
        let (x, y) = (let_go(p.x, back.x, speed.x), let_go(p.y, back.y, speed.y));
        let momentum = matches!(x, Motion::Glide { .. }) || matches!(y, Motion::Glide { .. });
        if momentum {
            emit(surface, view, EventKind::MomentumStart);
        }
        set_phase(
            view,
            Phase::Coast {
                start: now(surface),
                x,
                y,
                momentum,
            },
        );
        ensure_ticking(surface, view);
    } else if let Some((target, distance)) = target {
        let duration = snap_duration(Points(distance), v);
        if duration > 0.0 {
            emit(surface, view, EventKind::MomentumStart);
        }
        animate_to(surface, view, target, duration, duration > 0.0, true);
    } else {
        set_phase(view, Phase::Idle);
        emit(surface, view, EventKind::ScrollEnd);
    }
}

// The frame clock.

fn ensure_ticking(surface: &Rc<Surface>, view: &NshView) {
    {
        let mut state = view.state_mut();
        let Some(s) = state.scroll.as_mut() else {
            return;
        };
        if s.live.ticking {
            return;
        }
        s.live.ticking = true;
    }
    let view = view.clone();
    // Whether only the indicator's fade is left (the agent of `nsh test`
    // does not wait for it).
    let mut fading = false;
    surface.add_frame_callback(move |surface, now| {
        surface.leaves_inputs();
        let left = tick(surface, &view, now * 1000.0);
        if (left == Tick::Fading) != fading {
            fading = !fading;
            surface.cosmetic_frame(fading);
        }
        if matches!(left, Tick::Busy | Tick::Fading) {
            return deadline(&view).map_or(Next::Frame, |ms| Next::At(ms / 1000.0));
        }
        if left == Tick::Hold {
            // Measure remaining hold from the current monotonic clock, not the
            // display link timestamp, because `shown` comes from `now(surface)`.
            let wait = view
                .state_mut()
                .scroll
                .as_mut()
                .map(|s| indicator_hold_left(self::now(surface) - s.live.shown));
            match wait {
                Some(Some(ms)) => {
                    if let Some(s) = view.state_mut().scroll.as_mut() {
                        s.live.ticking = false;
                    }
                    wake_after_hold(surface, &view, ms);
                    return Next::Done;
                }
                Some(None) => return Next::Frame,
                None => {}
            }
        }
        if let Some(s) = view.state_mut().scroll.as_mut() {
            s.live.ticking = false;
        }
        Next::Done
    });
}

/// What [`wake_after_hold`] should do when its timer fires.
enum HoldWake {
    Done,
    ClearOverlay,
    Rearm(u64),
    Fade,
}

/// Nothing changes on screen until the indicator's hold ends: no frames until
/// then, or following the end of a stream would run the display link all along.
fn wake_after_hold(surface: &Rc<Surface>, view: &NshView, ms: u64) {
    let armed = view
        .state_mut()
        .scroll
        .as_mut()
        .is_some_and(|s| !std::mem::replace(&mut s.live.hold_timer, true));
    if !armed {
        return;
    }
    let key = surface.key();
    let view = dispatch2::MainThreadBound::new(view.clone(), view.mtm());
    later(ms, move || {
        let view = view.into_inner(MainThreadMarker::new().expect("main queue"));
        let attached = mapped(&view);
        let action = view
            .state_mut()
            .scroll
            .as_mut()
            .map_or(HoldWake::Done, |s| {
                s.live.hold_timer = false;
                // No frames come out of the window: the indicator is gone when it returns.
                if !attached {
                    let had_indicator = s.live.alpha > 0.0;
                    s.live.alpha = 0.0;
                    if had_indicator {
                        HoldWake::ClearOverlay
                    } else {
                        HoldWake::Done
                    }
                } else if s.live.alpha <= 0.0
                    || s.live.ticking
                    || matches!(s.live.phase, Phase::Thumb { .. })
                {
                    HoldWake::Done
                } else if let Some(rem) = Surface::with_key(key)
                    .and_then(|surface| indicator_hold_left(now(&surface) - s.live.shown))
                {
                    HoldWake::Rearm(rem)
                } else {
                    HoldWake::Fade
                }
            });
        match action {
            HoldWake::Done => {}
            HoldWake::ClearOverlay => update_overlays(&view),
            HoldWake::Rearm(rem) => {
                if let Some(surface) = Surface::with_key(key) {
                    wake_after_hold(&surface, &view, rem);
                }
            }
            HoldWake::Fade => {
                if let Some(surface) = Surface::with_key(key) {
                    ensure_ticking(&surface, &view);
                }
            }
        }
    });
}

/// The core deleted `view` (it alone or with its parent): its refresh
/// spinner stops turning. The core never ends a deleted view's refresh, so
/// a spinner turning on would keep its frame callback, which holds the
/// view, running every frame for good: the view never freed and the display
/// link never at rest. Its other motion ends by itself, as before.
pub(crate) fn deleted(view: &NshView) {
    if let Some(s) = view.state_mut().scroll.as_mut() {
        s.live.deleted = true;
    }
}

/// When `view`'s motion next comes to something (ms, the frames' clock):
/// an eased move's end, a mouse wheel's or a touchpad's rest; what runs
/// its frame while no frames are drawn ([`Next::At`]). `None` while only
/// drawing is left (the indicator's fade, the spinner) or input it waits
/// for.
fn deadline(view: &NshView) -> Option<f64> {
    let state = view.state();
    let end = match state.scroll.as_ref()?.live.phase {
        Phase::Animate {
            start, duration, ..
        }
        | Phase::Zoom {
            start, duration, ..
        } => start + duration,
        Phase::Coast { start, x, y, .. } => start + x.end().max(y.end()),
        Phase::Wheel {
            last,
            gesture: false,
            glide,
            ..
        } => (last + WHEEL_IDLE).max(glide.end()),
        Phase::AwaitMomentum { since, .. } => since + MOMENTUM_WAIT,
        _ => return None,
    };
    // A millisecond past it: the frame there finds it ended whatever the
    // rounding.
    Some(end + 1.0)
}

/// What a scroll view has left to do after a frame ([`tick`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tick {
    /// Nothing: its frame callback ends.
    Done,
    /// Motion, input it waits for, or the refresh spinner.
    Busy,
    /// Only the indicator's hold remains.
    Hold,
    /// Only the indicator's fade.
    Fading,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Indicator {
    Gone,
    Holding,
    Fading,
}

/// One frame of `view`'s motion.
fn tick(surface: &Rc<Surface>, view: &NshView, now: f64) -> Tick {
    let sampled = {
        let mut state = view.state_mut();
        let Some(s) = state.scroll.as_mut() else {
            return Tick::Done;
        };
        // Events still come in these phases: hold at the newest until the
        // next one, rather than ending.
        let input = matches!(
            s.live.phase,
            Phase::Wheel { gesture: true, .. } | Phase::AwaitMomentum { .. }
        );
        match s.live.resampled.as_mut() {
            Some(r) => {
                let (pos, past) = r.sample(now - r.delay());
                if past && !input {
                    s.live.resampled = None;
                }
                Some(pos)
            }
            None => None,
        }
    };
    if let Some(pos) = sampled {
        moved_to(surface, view, pos);
    }
    let (phase, p, (min, max), bounces) = {
        let state = view.state();
        let Some(s) = &state.scroll else {
            return Tick::Done;
        };
        (s.live.phase, pos(s), limits(&state), s.behavior.bounces)
    };
    match phase {
        Phase::Animate {
            from,
            to,
            start,
            duration,
            momentum,
            end,
        } => {
            let t = (now - start) / duration;
            moved_to(surface, view, from.lerp(to, ease_out(t)));
            if t >= 1.0 {
                set_phase(view, Phase::Idle);
                if momentum {
                    emit(surface, view, EventKind::MomentumEnd);
                }
                if end {
                    emit(surface, view, EventKind::ScrollEnd);
                }
            }
        }
        // A glide's from when the frames show where the fingers left it.
        Phase::Coast {
            start,
            x,
            y,
            momentum,
        } if now >= start => {
            let t = now - start;
            let (at_x, next_x) = coast(x, t, min.x, max.x, bounces);
            let (at_y, next_y) = coast(y, t, min.y, max.y, bounces);
            moved_to(surface, view, Offset::new(at_x, at_y));
            if next_x.is_none() && next_y.is_none() {
                set_phase(view, Phase::Idle);
                if momentum {
                    emit(surface, view, EventKind::MomentumEnd);
                }
                emit(surface, view, EventKind::ScrollEnd);
            } else {
                // An axis that ran into an edge springs back from it; one
                // that came to rest stays where it is.
                let next = (
                    next_x.unwrap_or(Motion::Still(at_x)),
                    next_y.unwrap_or(Motion::Still(at_y)),
                );
                if next != (x, y) {
                    set_phase(
                        view,
                        Phase::Coast {
                            start,
                            x: next.0,
                            y: next.1,
                            momentum,
                        },
                    );
                }
            }
        }
        Phase::Zoom {
            from,
            to,
            from_c,
            to_c,
            at,
            start,
            duration,
        } => {
            let t = (now - start) / duration;
            let k = ease_out(t);
            zoom_at(
                surface,
                view,
                from + (to - from) * k,
                from_c.lerp(to_c, k),
                at,
            );
            if t >= 1.0 {
                set_phase(view, Phase::Idle);
                sharpen(view);
            }
        }
        Phase::Wheel {
            last,
            gesture: false,
            raw,
            glide,
            ..
        } if now - last <= WHEEL_IDLE || now < glide.end() => {
            moved_to(surface, view, glide.value(raw.into(), now).into());
        }
        Phase::Wheel {
            total,
            gesture: false,
            raw,
            ..
        } => {
            // A mouse wheel came to rest: snapping views move on to the
            // next snap point in the wheel's direction, and a view pulled
            // past an edge bounces back.
            moved_to(surface, view, raw);
            set_phase(view, Phase::Idle);
            let snaps = view
                .state()
                .scroll
                .as_ref()
                .is_some_and(|s| s.behavior.snaps() || s.behavior.paging);
            let v = if snaps && total.abs() >= 1.0 {
                total.signum() * WHEEL_SNAP
            } else {
                0.0
            };
            release(surface, view, Offset::default(), v);
        }
        Phase::AwaitMomentum { since, .. } if now - since > MOMENTUM_WAIT => {
            set_phase(view, Phase::Idle);
            emit(surface, view, EventKind::ScrollEnd);
        }
        // Nothing moves it: an offset past either end goes back.
        Phase::Idle => {
            if let Some(to) = rest_at(p, (min, max)) {
                moved_to(surface, view, to);
            }
        }
        _ => {}
    }
    report(surface, view);
    // Its motion ended in this frame past the end of content that shrank
    // meanwhile: the next frame takes it back (`Phase::Idle` above).
    let outside_rest = {
        let state = view.state();
        state.scroll.as_deref().is_some_and(|s| {
            s.live.phase == Phase::Idle && rest_at(pos(s), limits(&state)).is_some()
        })
    };
    let (left, overlays) = {
        let mut state = view.state_mut();
        let Some(s) = state.scroll.as_mut() else {
            return Tick::Done;
        };
        let resampling = s.live.resampled.is_some();
        let mut indicator = Indicator::Gone;
        let mut overlays = false;
        if matches!(s.live.phase, Phase::Thumb { .. }) {
            // A held thumb stays until it is let go (`thumb_end`).
            s.live.shown = now;
        } else if s.live.alpha > 0.0 {
            let since = now - s.live.shown;
            let alpha = indicator_alpha(since);
            if alpha != s.live.alpha {
                s.live.alpha = alpha;
                overlays = true;
            }
            indicator = match indicator_hold_left(since) {
                Some(_) => Indicator::Holding,
                None if alpha > 0.0 => Indicator::Fading,
                None => Indicator::Gone,
            };
        }
        if matches!(s.live.phase, Phase::Idle) && s.live.dismissing {
            s.live.dismissing = false;
            if !s.live.refreshing {
                s.live.spin_start = None;
                s.live.spin = 0.0;
            }
            overlays = true;
        }
        // A deleted view's spinner stops ([`deleted`]).
        let spinning = !s.horizontal
            && main(s) < 0.0
            && (s.live.refreshing || s.live.dismissing)
            && !s.live.deleted
            && s.behavior.refresh_indicator.is_none();
        if spinning {
            let start = *s.live.spin_start.get_or_insert(now);
            s.live.spin = spin_angle(now - start);
            overlays = true;
        }
        let left = if outside_rest {
            Tick::Busy
        } else {
            what_is_left(&s.live.phase, resampling, indicator, spinning)
        };
        (left, overlays)
    };
    if overlays {
        update_overlays(view);
    }
    left
}

/// What a scroll view in `phase` has left after a frame: its own motion
/// (an animated scroll, a glide, a mouse wheel coming to rest, the wait
/// for momentum), trackpad offsets still to show (`resampling`) or the
/// refresh spinner (`spinning`) keep it busy; the phases events drive
/// (a trackpad gesture, a held thumb) wait for them; otherwise only the
/// indicator's hold or fade may be left.
fn what_is_left(phase: &Phase, resampling: bool, indicator: Indicator, spinning: bool) -> Tick {
    let moving = !matches!(
        phase,
        Phase::Idle | Phase::Thumb { .. } | Phase::Wheel { gesture: true, .. }
    );
    if moving || resampling || spinning {
        Tick::Busy
    } else {
        match indicator {
            Indicator::Fading => Tick::Fading,
            Indicator::Holding => Tick::Hold,
            Indicator::Gone => Tick::Done,
        }
    }
}

// The indicator and the refresh spinner.

fn rect(x: f32, y: f32, w: f32, h: f32) -> CGRect {
    CGRect::new(
        CGPoint::new(x as f64, y as f64),
        CGSize::new(w.max(0.0) as f64, h.max(0.0) as f64),
    )
}

define_class!(
    /// Holds a scroll view's indicator and refresh spinner above its
    /// container (and so above the content), as macOS's overlay scrollers
    /// are; never takes the mouse.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "NshScrollOverlay"]
    struct Overlay;

    unsafe impl NSObjectProtocol for Overlay {}

    impl Overlay {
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

        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, _point: NSPoint) -> Option<Retained<NSView>> {
            None
        }
    }
);

/// A layer in `view`'s overlay view (made on first use), which stays the
/// size of the view.
fn overlay_layer(
    view: &NshView,
    overlay: &mut Option<Retained<NSView>>,
) -> Option<Retained<CALayer>> {
    let host = match overlay {
        Some(host) => host.clone(),
        None => {
            // SAFETY: NSView's designated initializer.
            let host: Retained<Overlay> =
                unsafe { msg_send![Overlay::alloc(view.mtm()), initWithFrame: view.ns().bounds()] };
            host.setWantsLayer(true);
            view.with_body(|body| body.addSubview(&host));
            let host = Retained::into_super(host);
            *overlay = Some(host.clone());
            host
        }
    };
    let layer = CALayer::new();
    layer.setAnchorPoint(CGPoint::new(0.0, 0.0));
    host.layer()?.addSublayer(&layer);
    Some(layer)
}

/// The indicator's frame in a `w` × `h` scroll view of which `visible` is
/// in sight, and how far it can travel along its track. The bar runs
/// along the visible part's bottom (a horizontal view) or right edge, so
/// a scroll view taller or wider than the one it is in keeps its bar in
/// view. `None` when the content fits or nothing of the view is visible.
fn thumb(s: &ScrollState, w: f32, h: f32, visible: Bounds<Points>) -> Option<(CGRect, f32)> {
    // Zoomed content pans both ways, without a bar (as on the web).
    if s.behavior.zooms() {
        return None;
    }
    let (right, bottom) = visible_edges(Size::new(Points(w), Points(h)), visible)?;
    let (right, bottom) = (right.0, bottom.0);
    let inset = s.behavior.content_inset.map(|v| v.0);
    let bar = s.behavior.scrollbar_inset.map(|v| v.0.max(0.0));
    // Along the axis, from where the offset counts (the right of a mirrored
    // view).
    let (dim, total, offset, before, after) = if s.horizontal {
        let (before, after) = if s.mirrored {
            (bar.right, bar.left)
        } else {
            (bar.left, bar.right)
        };
        (
            w,
            s.content.0 + inset.left + inset.right,
            s.x,
            before,
            after,
        )
    } else {
        (
            h,
            s.content.1 + inset.top + inset.bottom,
            s.y,
            bar.top,
            bar.bottom,
        )
    };
    let (start, len) = indicator_span_within(
        Points(dim),
        Points(total),
        Points(offset),
        Points(before),
        Points(after),
    )?;
    let (start, len) = (start.0, len.0);
    let frame = if s.horizontal {
        let x = if s.mirrored { w - start - len } else { start };
        rect(
            x,
            bottom - bar.bottom - INDICATOR_THICK - INDICATOR_EDGE,
            len,
            INDICATOR_THICK,
        )
    } else {
        rect(
            right - bar.right - INDICATOR_THICK - INDICATOR_EDGE,
            start,
            INDICATOR_THICK,
            len,
        )
    };
    Some((frame, dim - before - after - 2.0 * INDICATOR_MARGIN - len))
}

/// Nested scroll views place their bars on the part their ancestors leave
/// in sight: a parent that scrolled or resized moves that part.
///
/// Only branches that hold a scroll view are walked (`scroll_count`), as
/// inputs are tracked, so an editor's rows are not visited on each frame.
pub(crate) fn update_nested_bars(view: &NshView) {
    if view.scroll_count() <= u32::from(view.state().scroll.is_some()) {
        return;
    }
    let surface = view.surface();
    let layered_owner = view
        .state()
        .scroll
        .as_ref()
        .is_some_and(|s| s.live.commit_armed)
        .then_some(view);
    visit_nested_scrolls(view, &mut |child| {
        update_overlays(child);
        if let Some(surface) = surface.as_ref() {
            pin_sticky_with(surface.as_ref(), child, layered_owner);
        }
    });
}

fn visit_nested_scrolls(view: &NshView, f: &mut impl FnMut(&NshView)) {
    for sub in view.container().subviews().iter() {
        let Some(child) = NshView::from_ns(&sub) else {
            continue;
        };
        let nested = child.scroll_count();
        if nested == 0 {
            continue;
        }
        let itself = u32::from(child.state().scroll.is_some());
        if itself != 0 {
            f(&child);
        }
        if nested > itself {
            visit_nested_scrolls(&child, f);
        }
    }
}

/// Updates the indicator and the refresh spinner of `view` to its offset
/// and its frame.
pub(crate) fn update_overlays(view: &NshView) {
    update_overlays_with(view, None);
}

fn update_overlays_with(view: &NshView, visible: Option<Bounds<Points>>) {
    let needs_visible = view
        .state()
        .scroll
        .as_ref()
        .is_some_and(|s| s.indicator && s.live.alpha > 0.0);
    let visible = if needs_visible {
        Some(visible.unwrap_or_else(|| view.visible_bounds()))
    } else {
        None
    };
    let mut state = view.state_mut();
    let (w, h) = (state.frame.size.width.0, state.frame.size.height.0);
    let refresh_listened = state.events.contains(EventKind::Refresh);
    let Some(s) = state.scroll.as_mut() else {
        return;
    };
    if let Some(overlay) = &s.live.overlay {
        let size = overlay.frame().size;
        if size.width != w as f64 || size.height != h as f64 {
            overlay.setFrame(rect(0.0, 0.0, w, h));
        }
    }
    // The indicator.
    let frame = visible.and_then(|v| thumb(s, w, h, v).map(|(frame, _)| frame));
    match frame {
        Some(frame) => {
            if s.live.indicator.is_none() {
                s.live.indicator = overlay_layer(view, &mut s.live.overlay);
            }
            if let Some(layer) = &s.live.indicator {
                layer.setBounds(rect(
                    0.0,
                    0.0,
                    frame.size.width as f32,
                    frame.size.height as f32,
                ));
                layer.setPosition(frame.origin);
                layer.setCornerRadius(INDICATOR_THICK as f64 / 2.0);
                let color = if s.live.dark {
                    CGColor::new_srgb(1.0, 1.0, 1.0, 0.55)
                } else {
                    CGColor::new_srgb(0.0, 0.0, 0.0, 0.45)
                };
                layer.setBackgroundColor(Some(&color));
                layer.setOpacity(s.live.alpha);
                layer.setHidden(false);
            }
        }
        None => {
            if let Some(layer) = &s.live.indicator {
                layer.setHidden(true);
            }
        }
    }
    // The refresh spinner.
    let Some((progress, opacity)) = spinner_state(s, refresh_listened) else {
        if let Some(layer) = &s.live.spinner {
            layer.setHidden(true);
        }
        return;
    };
    if s.live.spinner.is_none() {
        s.live.spinner = overlay_layer(view, &mut s.live.overlay).inspect(|layer| {
            for _ in 0..SPOKES {
                let spoke = CALayer::new();
                spoke.setBounds(rect(0.0, 0.0, 2.5, 5.5));
                spoke.setCornerRadius(1.25);
                layer.addSublayer(&spoke);
            }
        });
    }
    let Some(layer) = &s.live.spinner else { return };
    layer.setHidden(false);
    layer.setOpacity(opacity);
    let cy = s.behavior.content_inset.top.0 - s.y - s.behavior.refresh_inset().0 / 2.0;
    layer.setBounds(rect(0.0, 0.0, 0.0, 0.0));
    layer.setPosition(CGPoint::new((w / 2.0) as f64, cy as f64));
    let shown = ((progress * SPOKES as f32).ceil() as usize).min(SPOKES);
    let step = 2.0 * PI / SPOKES as f32;
    // Turns in whole spokes, as a native spinner does.
    let lead = (s.live.spin / step) as usize % SPOKES;
    let base = if s.live.dark { 1.0 } else { 0.25 };
    // SAFETY: a getter; the spinner's sublayers are the spokes we added,
    // never mutated elsewhere while this runs (main thread).
    let Some(spokes) = (unsafe { layer.sublayers() }) else {
        return;
    };
    for (i, spoke) in spokes.iter().enumerate() {
        let fade = if progress < 1.0 {
            0.8
        } else {
            1.0 - ((lead + SPOKES - i) % SPOKES) as f32 / SPOKES as f32 * 0.85
        };
        // Each spoke 7.25 points from the center, pointing outwards.
        let angle = i as f32 * step;
        let (sin, cos) = angle.sin_cos();
        spoke.setPosition(CGPoint::new((sin * 7.25) as f64, (-cos * 7.25) as f64));
        spoke.setAffineTransform(objc2_core_foundation::CGAffineTransform {
            a: cos as f64,
            b: sin as f64,
            c: -sin as f64,
            d: cos as f64,
            tx: 0.0,
            ty: 0.0,
        });
        let color = CGColor::new_srgb(base, base, base, fade as f64);
        spoke.setBackgroundColor(Some(&color));
        spoke.setHidden(i >= shown);
    }
}

/// Spokes of the refresh spinner.
const SPOKES: usize = 8;

/// Angle (radians) of the refresh spinner `elapsed` ms after it started (one
/// turn a second), reduced in `f64` before casting to `f32` so large
/// monotonic clocks stay precise.
fn spin_angle(elapsed: f64) -> f32 {
    let frac = elapsed.max(0.0).rem_euclid(1000.0) / 1000.0;
    frac as f32 * 2.0 * PI
}

/// Pull progress (`0..=1`) and layer opacity (`0..=1`) of the refresh spinner,
/// or `None` when it does not show.
fn spinner_state(s: &ScrollState, refresh_listened: bool) -> Option<(f32, f32)> {
    let active = s.live.refreshing || s.live.dismissing;
    if s.horizontal
        || s.y >= 0.0
        || s.behavior.refresh_indicator.is_some()
        || !(active || refresh_listened)
    {
        return None;
    }
    let progress = if active {
        1.0
    } else {
        (-s.y / s.behavior.refresh_threshold().0).min(1.0)
    };
    let opacity = if s.live.dismissing {
        (-s.y / s.behavior.refresh_inset().0).clamp(0.0, 1.0)
    } else {
        1.0
    };
    Some((progress, opacity))
}

// Sticky cells.

/// Calls `f` with the view of node `id` in `view` (a child, or for a list
/// in the scroll view's viewport, the list's).
fn with_cell(surface: &Surface, view: &NshView, id: nsh_core::NodeId, f: impl FnOnce(&NshView)) {
    if let Ok(mounter) = surface.mounter.try_borrow() {
        if let Some(cell) = mounter.views.get(&id) {
            f(cell);
        }
        return;
    }
    // While a batch is applied the mounter is borrowed: the scroll items
    // lend its table to the surface (`Mounter::lend_views`). A cell the
    // batch deleted has left it, as it left the tree.
    if let Some(views) = surface.lent_views.borrow().as_ref() {
        if let Some(cell) = views.get(&id) {
            f(cell);
        }
        return;
    }
    // Anything else that moves an offset while a batch is applied: look
    // among the children, then deeper (the cells of a list in the scroll
    // view's viewport are in the list).
    #[cfg(feature = "dev")]
    surface.cell_walks.set(surface.cell_walks.get() + 1);
    let mut views = view.child_views();
    if let Some(cell) = views.iter().find(|c| c.id() == id) {
        f(cell);
        return;
    }
    while let Some(v) = views.pop() {
        if v.id() == id {
            f(&v);
            return;
        }
        views.extend(v.child_views());
    }
}

/// Translates the sticky cells to the offset.
fn pin_sticky(surface: &Surface, view: &NshView) {
    pin_sticky_with(surface, view, None);
}

fn pin_sticky_with(surface: &Surface, view: &NshView, layer_owner: Option<&NshView>) {
    let (cells, origin, horizontal, frame_size, layered, lifted) = {
        let state = view.state();
        let Some(s) = &state.scroll else { return };
        if s.sticky.is_empty() {
            return;
        }
        // Bars lifted above the container stay where they are: it is the
        // container that scrolls ([`lift_bars`]).
        let lifted: Vec<NodeId> = s
            .live
            .fade
            .as_ref()
            .map_or_else(Vec::new, |f| f.lifted.iter().map(NshView::id).collect());
        // While the offset shows as a layer transform (`apply_offset`), the
        // cells move by their layers too: an `NSView` frame change makes
        // AppKit walk the window's views at the next commit, several ms a
        // frame on a long page. Their frames follow with the bounds.
        let layered = s.live.commit_armed;
        let inset = s.behavior.content_inset;
        let origin = point(Points(s.x - inset.left.0), Points(s.y - inset.top.0));
        // The list is shared: this runs on every scroll frame.
        (
            Rc::clone(&s.sticky),
            origin,
            s.horizontal,
            state.frame.size,
            layered,
            lifted,
        )
    };
    let bar_shift = if cells.iter().any(|c| c.pinned) {
        let d = visible_bar_shift(frame_size, view.visible_bounds(), horizontal);
        (d.x.0, d.y.0)
    } else {
        (0.0, 0.0)
    };
    let layered_host = layer_owner.or_else(|| layered.then_some(view));
    // An animated offset is the graph's (pinned again with its frames,
    // `pin_animated_sticky`, when it is being written).
    let anim = surface.anim.try_borrow().ok();
    let mut shifted = Vec::new();
    for c in cells.iter() {
        let shift = if c.pinned && lifted.contains(&c.cell) {
            bar_shift
        } else {
            let extra = c.offset.zip(anim.as_ref()).map_or(0.0, |(n, a)| a.value(n));
            let shift2 = c.shift(origin, horizontal, Points(extra));
            if c.pinned {
                (shift2.x.0 + bar_shift.0, shift2.y.0 + bar_shift.1)
            } else {
                (shift2.x.0, shift2.y.0)
            }
        };
        with_cell(surface, view, c.cell, |cell| {
            let changed = {
                let mut cs = cell.state_mut();
                std::mem::replace(&mut cs.shift, shift) != shift
            };
            if changed && layered_host.is_some() {
                cell.shift_layer();
                shifted.push(cell.clone());
            } else if changed {
                cell.place();
            }
        });
    }
    drop(anim);
    if !shifted.is_empty()
        && let Some(host) = layered_host
    {
        let mut state = host.state_mut();
        if let Some(s) = state.scroll.as_mut() {
            for cell in shifted {
                if !s.live.shifted.0.contains(&cell) {
                    s.live.shifted.0.push(cell);
                }
            }
        }
    }
}

/// Pins again the sticky cells of the scroll views whose cells stick an
/// animated value further in, after the graph's values were written.
pub(crate) fn pin_animated_sticky(surface: &Surface) {
    let views: Vec<u32> = surface.anim.borrow().sticky_views().to_vec();
    if views.is_empty() {
        return;
    }
    for id in views {
        let view = surface
            .mounter
            .try_borrow()
            .ok()
            .and_then(|m| m.views.get(&id).cloned());
        if let Some(view) = view {
            pin_sticky(surface, &view);
        }
    }
}

/// Whether scroll view `view` currently has any sticky cells.
pub(crate) fn has_sticky(view: &NshView) -> bool {
    view.state()
        .scroll
        .as_ref()
        .is_some_and(|s| !s.sticky.is_empty())
}

/// Keeps the sticky cells last among `view`'s children, so they draw (and
/// take pointers) above the other cells.
pub(crate) fn front_sticky(view: &NshView) {
    enum StickyIds {
        Small([nsh_core::NodeId; 8], usize),
        Set(rustc_hash::FxHashSet<nsh_core::NodeId>),
    }
    let sticky = {
        let state = view.state();
        let Some(s) = &state.scroll else { return };
        if s.sticky.is_empty() {
            return;
        }
        if s.sticky.len() > 8 {
            StickyIds::Set(s.sticky.iter().map(|c| c.cell).collect())
        } else {
            let mut ids = [0; 8];
            for (dst, c) in ids.iter_mut().zip(s.sticky.iter()) {
                *dst = c.cell;
            }
            StickyIds::Small(ids, s.sticky.len())
        }
    };
    let children = view.child_views();
    let is_sticky = |v: &NshView| {
        let id = v.id();
        match &sticky {
            StickyIds::Small(ids, len) => ids[..*len].contains(&id),
            StickyIds::Set(set) => set.contains(&id),
        }
    };
    let mut cells: Vec<&NshView> = Vec::new();
    let mut needs_reorder = false;
    for child in &children {
        if is_sticky(child) {
            cells.push(child);
        } else if !cells.is_empty() {
            needs_reorder = true;
        }
    }
    if !needs_reorder {
        return;
    }
    let container: Retained<NSView> = view.container();
    for cell in cells {
        // Re-adding moves it on top of its siblings (hosted views are not
        // in a scroll view's container).
        crate::surface::quiet(|| container.addSubview(cell.ns()));
    }
}

// Fading edges.

/// A scroll view's fading edges (`fadingEdgeLength`): a gradient that masks
/// its container over the viewport. The container's layer holds the
/// content alone: the indicator and the refresh spinner are in the overlay
/// above it, and the built-in bar (a child pinned to the viewport) is
/// lifted above it while the view fades ([`lift_bars`]), so none of them
/// fades. The mask is not a sublayer, but Core Animation moves it with
/// the `sublayerTransform` that shows a moving offset all the same: it is
/// moved back by that offset on every move ([`update_fade`], [`mask_frame`]).
#[derive(Default, Clone)]
pub(crate) struct Fade {
    /// The mask, made once an edge first fades.
    mask: Option<Retained<CAGradientLayer>>,
    /// The stops it shows ([`fade_stops`]); `None` while no edge fades,
    /// when it is off the container.
    stops: Option<[(f32, f32); 4]>,
    /// The axis its gradient runs along (horizontal).
    horizontal: Option<bool>,
    /// The built-in bars lifted above the container ([`lift_bars`]).
    lifted: Vec<NshView>,
}

impl std::fmt::Debug for Fade {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fade")
            .field("stops", &self.stops)
            .field("lifted", &self.lifted.len())
            .finish()
    }
}

/// The fades at the start (top / left) and the end (bottom / right) of a
/// scroll view's axis in a `frame`-sized viewport. A mirrored view's
/// offset counts from the right: the content past its left edge is what
/// lies past its far end.
fn fade_edges(s: &ScrollState, frame: (f32, f32)) -> (EdgeFade, EdgeFade) {
    let (mx, my) = s.max(frame);
    let (viewport, max) = if s.horizontal {
        (frame.0, mx)
    } else {
        (frame.1, my)
    };
    let offset = main(s);
    let offset = if s.horizontal && s.mirrored {
        max - offset
    } else {
        offset
    };
    fading_edges(
        s.behavior.fading_edge,
        Points(viewport),
        Points(viewport + max),
        Points(offset),
    )
}

/// The stops of a fading-edge mask over a viewport `viewport` points long:
/// the content's opacity and where along the axis (0 at the start, 1 at
/// the end), from the edge's opacity to full `length` in. `None` when
/// neither edge fades: the mask comes off.
pub(crate) fn fade_stops(start: EdgeFade, end: EdgeFade, viewport: f32) -> Option<[(f32, f32); 4]> {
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
    let colors: Vec<Retained<objc2::runtime::AnyObject>> = stops
        .iter()
        .map(|&(alpha, _)| {
            let color = CGColor::new_srgb(0.0, 0.0, 0.0, alpha as f64);
            // SAFETY: a CGColor, which `colors` takes; CF objects are
            // Objective-C objects.
            unsafe {
                Retained::from_raw(
                    objc2_core_foundation::CFRetained::into_raw(color)
                        .as_ptr()
                        .cast(),
                )
                .expect("color")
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

/// Whether `mask` is `layer`'s mask.
fn is_mask_of(layer: &CALayer, mask: &CALayer) -> bool {
    layer.mask().is_some_and(|m| std::ptr::eq(&*m, mask))
}

/// The fading-edge mask of the scroll view in `state` while an edge fades:
/// the decoration keeps it on the container in place of a clip shape
/// (scroll views have none: they take one radius).
pub(crate) fn fade_mask(state: &ViewState) -> Option<Retained<CALayer>> {
    let f = state.scroll.as_ref()?.live.fade.as_ref()?;
    f.stops?;
    f.mask.clone().map(Retained::into_super)
}

/// The frame of a fading-edge mask over a container whose bounds are
/// `bounds` and whose sublayers move by `transform` (the uncommitted part
/// of the offset, [`NshView::set_layer_scroll`]): Core Animation applies
/// the sublayer transform to the mask as well, so the mask is put back by
/// its translation to cover the viewport.
fn mask_frame(bounds: CGRect, transform: &CATransform3D) -> CGRect {
    CGRect::new(
        CGPoint::new(
            bounds.origin.x - transform.m41,
            bounds.origin.y - transform.m42,
        ),
        bounds.size,
    )
}

/// Fades the content of `view` at the edges of its viewport, to its
/// offset, size, content and `fadingEdgeLength`: the mask's stops change
/// only when the fades do, and its frame when the container's bounds or
/// the sublayer transform showing a moving offset do; nothing is laid
/// out. A view that fades nowhere returns at once, and one whose fades
/// show nothing (its content fits) has no mask on its container.
pub(crate) fn update_fade(view: &NshView) {
    // Called wherever a container's bounds change, scroll view or not:
    // nothing is borrowed for a view that never faded.
    let fades = view.try_state().is_some_and(|state| {
        state
            .scroll
            .as_ref()
            .is_some_and(|s| !s.behavior.fading_edge.is_none() || s.live.fade.is_some())
    });
    if !fades {
        return;
    }
    let (mask, stops, restop, axis, hidden) = {
        // Its state may be read around a placement: the next change
        // catches up.
        let Some(mut state) = view.try_state_mut() else {
            return;
        };
        let frame = (state.frame.size.width.0, state.frame.size.height.0);
        let hidden = state.decor().is_some_and(|d| d.hides_children());
        let Some(s) = state.scroll.as_mut() else {
            return;
        };
        let (start, end) = fade_edges(s, frame);
        let stops = fade_stops(start, end, if s.horizontal { frame.0 } else { frame.1 });
        let horizontal = s.horizontal;
        let f = s.live.fade.get_or_insert_with(Box::default);
        let restop = f.stops != stops;
        f.stops = stops;
        let axis = (f.horizontal != Some(horizontal)).then_some(horizontal);
        if stops.is_some() {
            f.horizontal = Some(horizontal);
        }
        if f.mask.is_none() && stops.is_some() {
            f.mask = Some(CAGradientLayer::new());
        }
        let mask = f.mask.clone();
        // Off with nothing lifted: nothing is left of it.
        if s.behavior.fading_edge.is_none() && f.lifted.is_empty() {
            s.live.fade = None;
        }
        (mask, stops, restop, axis, hidden)
    };
    let Some(mask) = mask else { return };
    let Some(layer) = view.container_view().and_then(|c| c.layer()) else {
        return;
    };
    let container = view.container();
    crate::surface::quiet(|| {
        let Some(stops) = stops else {
            if is_mask_of(&layer, &mask) {
                // SAFETY: clearing the container's mask, ours.
                unsafe { layer.setMask(None) };
            }
            return;
        };
        if let Some(horizontal) = axis {
            // Under the flipped geometry 0 is the top, as the visual's
            // gradients have it.
            mask.setStartPoint(CGPoint::new(0.0, 0.0));
            mask.setEndPoint(if horizontal {
                CGPoint::new(1.0, 0.0)
            } else {
                CGPoint::new(0.0, 1.0)
            });
        }
        if restop || axis.is_some() {
            set_fade_stops(&mask, &stops);
        }
        // Over the viewport in the container's own space: its bounds, whose
        // origin is the committed offset and whose size is the viewport's
        // in content points (a zoom scales them). Core Animation applies
        // the sublayers' transform (a moving offset) to the mask too, so
        // the mask sits that far back to stay over the viewport.
        let frame = mask_frame(container.bounds(), &layer.sublayerTransform());
        if mask.frame() != frame {
            mask.setFrame(frame);
        }
        // While a shader draws instead of the children, its mask hides them
        // (`decor::hide_children`); the decoration puts this one back.
        if !hidden && !is_mask_of(&layer, &mask) {
            // SAFETY: the container's layer owns the mask, which has no
            // superlayer of its own.
            unsafe { layer.setMask(Some(&mask)) };
        }
    });
}

/// Keeps the built-in bars of `view` (its children pinned to the viewport,
/// [`StickyCell::pinned`]) above its container while it has fading edges,
/// out of the mask that fades the content, and puts them back on top of
/// the container's children once it fades no more or they are pinned no
/// more. A lifted bar stays where it is (the container is what scrolls):
/// its shift is none. Picking finds it among the view's own subviews, as
/// it finds hosted views.
fn lift_bars(view: &NshView) {
    let (wanted, lifted) = {
        let state = view.state();
        let Some(s) = &state.scroll else { return };
        let wanted: Vec<NodeId> = if s.behavior.fading_edge.is_none() {
            Vec::new()
        } else {
            s.sticky
                .iter()
                .filter(|c| c.pinned)
                .map(|c| c.cell)
                .collect()
        };
        let lifted = s
            .live
            .fade
            .as_ref()
            .map_or_else(Vec::new, |f| f.lifted.clone());
        (wanted, lifted)
    };
    if wanted.is_empty() && lifted.is_empty() {
        return;
    }
    let Some(container) = view.container_view() else {
        return;
    };
    let body = view.with_body(|b| b.retain());
    let in_body = |cell: &NshView| {
        crate::view::superview(cell.ns()).is_some_and(|p| std::ptr::eq(&*p, &*body))
    };
    let mut kept = Vec::new();
    for cell in lifted {
        let here = in_body(&cell);
        if here && wanted.contains(&cell.id()) {
            kept.push(cell);
        } else if here {
            // Back on top of the children, below hosted views; the pinning
            // that follows gives a cell still sticky its shift.
            crate::surface::quiet(|| container.addSubview(cell.ns()));
            view.raise_natives();
            cell.state_mut().shift = (0.0, 0.0);
            cell.place();
        }
        // Elsewhere, the mounter took it out (or inserted it again, in the
        // container, where it is lifted again below).
    }
    if !wanted.is_empty() {
        let children: Vec<NshView> = container
            .subviews()
            .iter()
            .filter_map(|v| NshView::from_ns(&v))
            .filter(|c| wanted.contains(&c.id()))
            .collect();
        for cell in children {
            if kept.iter().any(|k| k.id() == cell.id()) {
                continue;
            }
            cell.state_mut().shift = (0.0, 0.0);
            crate::surface::quiet(|| {
                body.addSubview_positioned_relativeTo(
                    cell.ns(),
                    NSWindowOrderingMode::Above,
                    Some(&*container),
                );
            });
            cell.place();
            kept.push(cell);
        }
    }
    let mut state = view.state_mut();
    let Some(s) = state.scroll.as_mut() else {
        return;
    };
    match &mut s.live.fade {
        Some(f) => f.lifted = kept,
        None if !kept.is_empty() => {
            s.live.fade = Some(Box::new(Fade {
                lifted: kept,
                ..Fade::default()
            }));
        }
        None => {}
    }
    if s.behavior.fading_edge.is_none()
        && s.live
            .fade
            .as_ref()
            .is_some_and(|f| f.lifted.is_empty() && f.stops.is_none())
    {
        s.live.fade = None;
    }
}

/// `child` was inserted into `parent`'s container: a built-in bar of a
/// view with fading edges goes back above it.
pub(crate) fn inserted(parent: &NshView, child: &NshView) {
    let lifts = {
        let state = parent.state();
        state.scroll.as_ref().is_some_and(|s| {
            !s.behavior.fading_edge.is_none()
                && s.sticky.iter().any(|c| c.pinned && c.cell == child.id())
        })
    };
    if lifts {
        lift_bars(parent);
    }
}

/// Follows a change of `view`'s fading edges, its sticky cells or its
/// axis: lifts or puts back its bars, then masks its content anew.
fn refade(surface: &Rc<Surface>, view: &NshView) {
    let fades = view
        .state()
        .scroll
        .as_ref()
        .is_some_and(|s| !s.behavior.fading_edge.is_none() || s.live.fade.is_some());
    if !fades {
        return;
    }
    lift_bars(view);
    pin_sticky(surface, view);
    update_fade(view);
}

// Mount items.

/// `ScrollConfig`.
pub(crate) fn config(
    surface: &Rc<Surface>,
    view: &NshView,
    horizontal: bool,
    indicator: bool,
    replaced: bool,
    mirrored: bool,
) {
    let changed = {
        let mut state = view.state_mut();
        let Some(s) = state.scroll.as_mut() else {
            return;
        };
        s.horizontal = horizontal;
        // The view shows its indicator only when it asks to, on either
        // axis: a mouse without a horizontal wheel still moves a
        // horizontal view with Shift + wheel, with the vertical wheel
        // where nothing around scrolls vertically, and with the keys. A
        // built-in bar of the app's (`replaced`) takes its place.
        s.indicator = indicator && !replaced;
        if !indicator {
            s.live.alpha = 0.0;
        }
        let mirrored = mirrored && horizontal;
        std::mem::replace(&mut s.mirrored, mirrored) != mirrored
    };
    if changed {
        // The children's places depend on the mirroring.
        for child in view.child_views() {
            child.place();
        }
    }
    apply_offset(surface, view);
    pin_sticky(surface, view);
    update_overlays(view);
    // The axis the edges fade along.
    update_fade(view);
}

/// `ScrollContent`. Content that shrank below the offset pulls it back on
/// the next frame, once the rest of the batch (the `ScrollBy` that keeps
/// the visible content in place) is applied.
pub(crate) fn content(surface: &Rc<Surface>, view: &NshView, size: Size<Points>) {
    let (past, zooms) = {
        let mut state = view.state_mut();
        let Some(s) = state.scroll.as_mut() else {
            return;
        };
        s.content = (size.width.0, size.height.0);
        let zooms = s.behavior.zooms();
        (past_end(&state), zooms)
    };
    if zooms {
        // Centered content moves with its size.
        apply_offset(surface, view);
    }
    if past {
        ensure_ticking(surface, view);
    }
    update_overlays(view);
    update_fade(view);
    crate::access::scroll_bar::moved(view);
}

/// Whether the offset of `state` lies past the far end of its content.
fn past_end(state: &ViewState) -> bool {
    let Some(s) = state.scroll.as_deref() else {
        return false;
    };
    let p = pos(s);
    let (min, max) = limits(state);
    p.x > max.x.max(min.x) + 0.5 || p.y > max.y.max(min.y) + 0.5
}

/// The scroll view's frame changed size. A viewport that grew past the
/// end of the content (scrolled to the bottom, then the window made
/// taller) pulls the offset back on the next frame, as content that
/// shrank does ([`content`]); otherwise the space below the content
/// shows empty until the next scroll. Waits for the frame, not now: a
/// `ScrollContent` later in the batch may grow the content with it.
pub(crate) fn resized(surface: &Rc<Surface>, view: &NshView) {
    if past_end(&view.state()) {
        ensure_ticking(surface, view);
    }
    update_overlays(view);
    update_fade(view);
}

/// `ScrollBy`: the core keeps the visible content in place (items above
/// the viewport changed size); not clamped, the core knows its content
/// (a `ScrollContent` later in the batch may make room for it). At rest,
/// an offset it leaves past either end goes back on the next frame
/// ([`tick`]): the offset reported is within the content, so the core
/// would never correct a view resting before its start (#3235).
pub(crate) fn scroll_by(surface: &Rc<Surface>, view: &NshView, dx: f32, dy: f32) {
    let (p, d) = {
        let mut state = view.state_mut();
        let Some(s) = state.scroll.as_mut() else {
            return;
        };
        s.applied = s.applied.wrapping_add(1);
        // The off axis would only push the content out of the viewport
        // (zoomed content moves along both).
        let d = if s.behavior.zooms() {
            Offset::new(dx, dy)
        } else {
            Offset::default().with(s.horizontal, if s.horizontal { dx } else { dy })
        };
        // A gesture or animation in flight moves along.
        s.live.phase = match s.live.phase {
            // The thumb stays under the pointer: the next move scrolls
            // to where it points, past the shift.
            Phase::Wheel {
                last,
                total,
                gesture,
                raw,
                glide,
            } => Phase::Wheel {
                last,
                total,
                gesture,
                raw: raw + d,
                glide: glide.shifted(d.into()),
            },
            Phase::Animate {
                from,
                to,
                start,
                duration,
                momentum,
                end,
            } => Phase::Animate {
                from: from + d,
                to: to + d,
                start,
                duration,
                momentum,
                end,
            },
            Phase::Coast {
                start,
                x,
                y,
                momentum,
            } => Phase::Coast {
                start,
                x: x.shifted(d.x),
                y: y.shifted(d.y),
                momentum,
            },
            other => other,
        };
        if let Some(r) = s.live.resampled.as_mut() {
            for p in &mut r.points {
                p.1 = p.1 + d;
            }
        }
        s.live.report = true;
        (pos(s), d)
    };
    let to = p + d;
    let moved = d != Offset::default() && current(view) != to;
    let idle = moved && phase(view) == Phase::Idle;
    if moved {
        if idle {
            shown_at_with(surface, view, to, false);
        } else {
            shown_at(surface, view, to);
        }
    }
    report(surface, view);
    if idle {
        wake_idle_move(surface, view);
    }
}

/// Scrolls `view` at rest by `(dx, dy)` along its axis, within its rest
/// limits: a selection dragged past its edge. False if it did not move.
pub(crate) fn autoscroll(surface: &Rc<Surface>, view: &NshView, dx: f32, dy: f32) -> bool {
    let (from, to) = {
        let state = view.state();
        let Some(s) = &state.scroll else {
            return false;
        };
        if !matches!(s.live.phase, Phase::Idle) {
            return false;
        }
        let from = pos(s);
        // Mirrored lists keep left-to-right offsets.
        let d = match (s.behavior.zooms(), s.horizontal, s.mirrored) {
            (true, ..) => Offset::new(dx, dy),
            (false, true, true) => Offset::new(-dx, 0.0),
            (false, true, false) => Offset::new(dx, 0.0),
            _ => Offset::new(0.0, dy),
        };
        (from, clamp(from + d, limits(&state)))
    };
    if to == from {
        return false;
    }
    moved_to(surface, view, to);
    true
}

/// `StickyCells`. Returns whether `view` now has any sticky cells (caller
/// defers [`front_sticky`] to the end of the batch).
pub(crate) fn sticky(surface: &Rc<Surface>, view: &NshView, cells: &[StickyCell]) -> bool {
    let has_sticky = !cells.is_empty();
    let old = {
        let mut state = view.state_mut();
        let Some(s) = state.scroll.as_mut() else {
            return false;
        };
        std::mem::replace(&mut s.sticky, cells.into())
    };
    // Cells no longer sticky go back to their frames.
    for c in old.iter() {
        let still = view
            .state()
            .scroll
            .as_ref()
            .is_some_and(|s| s.sticky.iter().any(|n| n.cell == c.cell));
        if !still {
            with_cell(surface, view, c.cell, |cell| {
                cell.state_mut().shift = (0.0, 0.0);
                cell.place();
            });
        }
    }
    // A built-in bar that came or went is lifted or put back.
    lift_bars(view);
    pin_sticky(surface, view);
    update_fade(view);
    has_sticky
}

/// `ScrollBehavior`.
pub(crate) fn behavior(surface: &Rc<Surface>, view: &NshView, behavior: &ScrollBehavior) {
    let (inset, refresh, held, zoom) = {
        let mut state = view.state_mut();
        let Some(s) = state.scroll.as_mut() else {
            return;
        };
        let inset = s.behavior.content_inset != behavior.content_inset
            || s.behavior.zooms() != behavior.zooms()
            || s.behavior.center_content != behavior.center_content;
        let refresh = s.behavior.refresh_indicator != behavior.refresh_indicator;
        s.behavior = behavior.clone();
        // Within the new limits; back to 1 when it zooms no more.
        let zoom = if behavior.zooms() {
            limit_zoom(behavior, s.zoom, false)
        } else {
            1.0
        };
        if !behavior.enabled && matches!(s.live.phase, Phase::Thumb { .. } | Phase::Wheel { .. }) {
            s.live.phase = Phase::Idle;
        }
        // A refresh in progress keeps the room of the indicator now showing.
        let held = (refresh
            && !s.horizontal
            && s.live.refreshing
            && main(s) < 0.0
            && !matches!(s.live.phase, Phase::Wheel { gesture: true, .. }))
        .then(|| behavior.refresh_inset().0);
        (inset, refresh, held, (zoom != s.zoom).then_some(zoom))
    };
    if let Some(zoom) = zoom {
        zoom_to(surface, view, zoom, None, false);
    }
    if inset {
        apply_offset(surface, view);
        pin_sticky(surface, view);
    }
    if inset || refresh {
        update_overlays(view);
    }
    refade(surface, view);
    if let Some(room) = held {
        let to = current(view).with(false, -room);
        animate_to(surface, view, to, ANIMATION, false, false);
    }
}

/// `Refreshing`: shows the spinner above the content (scrolling to it
/// when at the top) or hides it.
pub(crate) fn refreshing(surface: &Rc<Surface>, view: &NshView, refreshing: bool) {
    let (pos, held, inset) = {
        let mut state = view.state_mut();
        let Some(s) = state.scroll.as_mut() else {
            return;
        };
        if s.horizontal || s.live.refreshing == refreshing {
            return;
        }
        s.live.refreshing = refreshing;
        if refreshing {
            s.live.dismissing = false;
        } else if main(s) < 0.0 {
            s.live.dismissing = true;
        } else {
            s.live.dismissing = false;
            s.live.spin_start = None;
            s.live.spin = 0.0;
        }
        (
            main(s),
            matches!(s.live.phase, Phase::Wheel { gesture: true, .. }),
            s.behavior.refresh_inset().0,
        )
    };
    update_overlays(view);
    if held {
        return;
    }
    let at = |y: f32| current(view).with(false, y);
    if refreshing && pos <= 0.5 {
        animate_to(surface, view, at(-inset), ANIMATION, false, false);
    } else if !refreshing && pos < 0.0 {
        animate_to(surface, view, at(0.0), ANIMATION, false, false);
    }
}

/// `scrollTo`, `scrollToEnd` (the core resolves `scrollToIndex` and,
/// usually, `scrollToEnd` into `scrollTo`) and `zoomTo`.
pub(crate) fn command(surface: &Rc<Surface>, view: &NshView, command: &Command) {
    if let Command::ZoomTo {
        scale,
        center,
        animated,
    } = *command
    {
        // Not one of the core's counted scrolls (`ScrollBy`, `ScrollTo`),
        // as on the other platforms.
        let center = center.map(|c| Offset::new(c.x.0, c.y.0));
        return zoom_to(surface, view, scale, center, animated);
    }
    let (target, animated) = {
        let mut state = view.state_mut();
        let lims = limits(&state);
        let Some(s) = state.scroll.as_mut() else {
            return;
        };
        let inset = s.behavior.content_inset.map(|v| v.0);
        let p = pos(s);
        let (target, animated) = match *command {
            Command::ScrollTo { x, y, animated } => {
                let to = Offset::new(x.0 + inset.left, y.0 + inset.top);
                // Zoomed content goes to both; any other view along its axis.
                let to = if s.behavior.zooms() {
                    to
                } else {
                    p.with(s.horizontal, to.along(s.horizontal))
                };
                (to, animated)
            }
            Command::ScrollToEnd { animated } => {
                (p.with(s.horizontal, lims.1.along(s.horizontal)), animated)
            }
            Command::ScrollToIndex { .. } => {
                log::debug!("scroll: {command:?} is not supported");
                return;
            }
            _ => return,
        };
        s.applied = s.applied.wrapping_add(1);
        s.live.report = true;
        (clamp(target, lims), animated)
    };
    interrupt(surface, view);
    if animated {
        animate_to(surface, view, target, ANIMATION, false, true);
        report(surface, view);
    } else {
        // A programmatic scroll ends with `onScrollEnd` whether it animates
        // or not, when the offset changed.
        let moved = current(view) != target;
        if moved {
            shown_at_with(surface, view, target, false);
            emit(surface, view, EventKind::ScrollEnd);
        }
        report(surface, view);
        if moved {
            wake_idle_move(surface, view);
        }
    }
}

// Zooming.

/// Zooms `view` to `scale` with content point `c` (unzoomed) at point `at`
/// of its viewport, as far as the content's edges let it.
fn zoom_at(surface: &Rc<Surface>, view: &NshView, scale: f32, c: Offset, at: Offset) {
    let to = {
        let mut state = view.state_mut();
        let Some(s) = state.scroll.as_mut() else {
            return;
        };
        s.zoom = scale;
        let inset = s.behavior.content_inset.map(|v| v.0);
        let room = centered(&state);
        let to = Offset::new(
            c.x * scale + room.x - at.x + inset.left,
            c.y * scale + room.y - at.y + inset.top,
        );
        clamp(to, limits(&state))
    };
    shown_at(surface, view, to);
}

/// `zoomTo`: `scale` (within the limits) with content point `center`
/// (unzoomed) in the middle of the viewport, or the point there now.
fn zoom_to(
    surface: &Rc<Surface>,
    view: &NshView,
    scale: f32,
    center: Option<Offset>,
    animated: bool,
) {
    let (from, to, at) = {
        let state = view.state();
        let Some(s) = &state.scroll else { return };
        // One that zooms no more goes back to 1 ([`behavior`]).
        if !s.behavior.zooms() && s.zoom == 1.0 {
            log::debug!("scroll: zoomTo on a scroll view that does not zoom");
            return;
        }
        let to = if s.behavior.zooms() {
            limit_zoom(&s.behavior, scale, false)
        } else {
            1.0
        };
        let size = state.frame.size;
        (
            s.zoom,
            to,
            Offset::new(size.width.0 / 2.0, size.height.0 / 2.0),
        )
    };
    interrupt(surface, view);
    let now_c = content_at(view, at);
    let c = center.unwrap_or(now_c);
    if animated && mapped(view) && (to - from).abs() > 1e-4 {
        zoom_eased(surface, view, from, to, now_c, c, at);
    } else {
        zoom_at(surface, view, to, c, at);
        sharpen(view);
        report(surface, view);
    }
}

/// Eases the zoom from `from` to `to`, the content point at `at` moving
/// from `from_c` to `to_c`.
fn zoom_eased(
    surface: &Rc<Surface>,
    view: &NshView,
    from: f32,
    to: f32,
    from_c: Offset,
    to_c: Offset,
    at: Offset,
) {
    set_phase(
        view,
        Phase::Zoom {
            from,
            to,
            from_c,
            to_c,
            at,
            start: now(surface),
            duration: ANIMATION,
        },
    );
    ensure_ticking(surface, view);
}

/// Whether a pinch at `view` zooms it: it zooms and is `zoomable`.
pub(crate) fn pinches(view: &NshView) -> bool {
    view.state()
        .scroll
        .as_ref()
        .is_some_and(|s| s.behavior.zooms() && s.behavior.pinch)
}

/// A pinch (a trackpad's, or Control + wheel steps) over `view`
/// ([`pinches`]) began: what moves stops.
pub(crate) fn pinch_begin(surface: &Rc<Surface>, view: &NshView) {
    interrupt(surface, view);
    if let Some(s) = view.state_mut().scroll.as_mut() {
        s.live.pinch_from = s.zoom;
    }
}

/// The pinch is at `scale` times the zoom it began at, around point `at` of
/// the viewport, which stays on the same content point. Past the limits
/// it rubber-bands when `rubber` (fingers) and `bouncesZoom`; otherwise it
/// stops there, and moves on from there (wheel steps back zoom out at
/// once).
pub(crate) fn pinch(
    surface: &Rc<Surface>,
    view: &NshView,
    scale: f32,
    at: (f32, f32),
    rubber: bool,
) {
    let at = Offset::new(at.0, at.1);
    let to = {
        let mut state = view.state_mut();
        let Some(s) = state.scroll.as_mut() else {
            return;
        };
        let raw = s.live.pinch_from * scale;
        let to = limit_zoom(&s.behavior, raw, rubber);
        if !rubber && to != raw {
            s.live.pinch_from = to / scale;
        }
        to
    };
    let c = content_at(view, at);
    zoom_at(surface, view, to, c, at);
}

/// The pinch around `at` ended: past the limits it springs back to them.
pub(crate) fn pinch_end(surface: &Rc<Surface>, view: &NshView, at: (f32, f32)) {
    let at = Offset::new(at.0, at.1);
    let (from, to) = {
        let state = view.state();
        let Some(s) = &state.scroll else { return };
        (s.zoom, limit_zoom(&s.behavior, s.zoom, false))
    };
    if (to - from).abs() > 1e-4 {
        let c = content_at(view, at);
        zoom_eased(surface, view, from, to, c, c, at);
    } else {
        sharpen(view);
    }
}

/// Draws the texts and canvases of `view`'s subtree again at the density
/// its zoom and the transforms above it need, once a zoom ends, as iOS
/// does, so that zoomed in they stay sharp rather than scale their
/// pictures (and back at the screen's once it is not zoomed in).
fn sharpen(view: &NshView) {
    view.sharpen();
    sharpen_images(view);
}

/// Decodes the images in sight in `view` at the size they show at, if it or
/// a scroll view around it zooms, or else those in the zoomable ones in it.
fn sharpen_images(view: &NshView) {
    let zooms = |view: &NshView| {
        let state = view.state();
        state.scroll.as_ref().is_some_and(|s| s.behavior.zooms())
    };
    if zooms(view) || ancestors(view).any(|v| zooms(&v)) {
        crate::image::sharpen_in(view);
    } else if view.scroll_count() > 1 {
        visit_nested_scrolls(view, &mut |child| {
            if zooms(child) {
                crate::image::sharpen_in(child);
            }
        });
    }
}

/// The scale the zooms of the scroll views around `view` show it at.
/// AppKit multiplies them as `f64` too, so its scale divided by this is the
/// unzoomed one to the last `f32` digit.
pub(crate) fn zoom_around(view: &NshView) -> f64 {
    ancestors(view).map(|v| f64::from(zoom(&v))).product()
}

fn ancestors(view: &NshView) -> impl Iterator<Item = NshView> {
    std::iter::successors(view.parent_view(), |v| v.parent_view())
}

// Pointer drags.

/// Stops a momentum snap, smooth mouse-wheel glide, or coast in `view` at its
/// current visual offset so a mouse press inside it lands on a stationary
/// control without interrupting programmatic or keyboard scroll animations.
pub(crate) fn stop_for_press(surface: &Rc<Surface>, view: &NshView) {
    let active = match phase(view) {
        Phase::Animate { momentum: true, .. } => true,
        Phase::Wheel {
            gesture: false,
            glide,
            ..
        } => now(surface) < glide.end(),
        Phase::Coast { momentum: true, .. } => {
            momentum_end(surface, view);
            return;
        }
        _ => false,
    };
    if active {
        interrupt(surface, view);
        emit(surface, view, EventKind::ScrollEnd);
    }
}

/// How a pointer at `(x, y)` hits a scroll view's scrollbar thumb.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum ThumbHit {
    /// Outside the thumb grab region.
    None,
    /// On the drawn indicator, or anywhere in a legacy scrollbar's grab band.
    Drawn,
    /// Only in the invisible extra slop around a visible overlay thumb.
    Slop { horizontal: bool, cross_size: f32 },
}

/// Whether a release of `view` at its offset starts a refresh (pulled far
/// enough past the top and JS listens), marking it refreshing.
fn pulled_to_refresh(surface: &Surface, view: &NshView) -> bool {
    let refresh = {
        let state = view.state();
        let Some(s) = &state.scroll else { return false };
        !s.horizontal
            && !s.live.refreshing
            && state.events.contains(EventKind::Refresh)
            && s.behavior.refreshes(Points(main(s)))
    };
    if refresh {
        // Shown right away, as UIRefreshControl does; JS turns it off.
        if let Some(s) = view.state_mut().scroll.as_mut() {
            s.live.refreshing = true;
            s.live.dismissing = false;
        }
        surface.event(view.id(), EventKind::Refresh, EventPayload::None);
    }
    refresh
}

/// Whether a mouse press at `(x, y)` (view coordinates) hits `view`'s
/// indicator: on the desktop it is a scroll bar, faded out or not with
/// legacy scrollers, only while it shows with overlay ones. Distinguishes
/// direct hits on the drawn bar from the extra invisible slop halo on
/// overlay scrollers so callers can yield that halo to compact controls.
pub(crate) fn thumb_hit(view: &NshView, x: f32, y: f32) -> ThumbHit {
    let state = view.state();
    let Some(s) = &state.scroll else {
        return ThumbHit::None;
    };
    if !s.indicator || !s.behavior.enabled {
        return ThumbHit::None;
    }
    let overlay = overlay_scrollers(view);
    // An overlay scroller that is not showing takes no clicks (AppKit's
    // pass to the content under them): nothing is drawn there, and in a
    // short strip the band covers its controls. Legacy scrollers are always
    // there, and the indicator shows while the pointer is over the view
    // ([`hovered`]).
    if s.live.alpha <= 0.0 && overlay {
        return ThumbHit::None;
    }
    let visible = view.visible_bounds();
    let (w, h) = (state.frame.size.width.0, state.frame.size.height.0);
    let Some((right, bottom)) = visible_edges(state.frame.size, visible) else {
        return ThumbHit::None;
    };
    let (right, bottom) = (right.0, bottom.0);
    let Some((frame, _)) = thumb(s, w, h, visible) else {
        return ThumbHit::None;
    };
    // The edge the indicator runs along, moved in by its inset.
    let bar = s.behavior.scrollbar_inset.map(|v| v.0.max(0.0));
    let (along, across, start, len, edge, size) = if s.horizontal {
        (
            x,
            y,
            frame.origin.x as f32,
            frame.size.width as f32,
            bottom - bar.bottom,
            visible.size.height.0,
        )
    } else {
        (
            y,
            x,
            frame.origin.y as f32,
            frame.size.height as f32,
            right - bar.right,
            visible.size.width.0,
        )
    };
    let band = grab_band(size);
    if !((edge - band..=edge).contains(&across)
        && (start - THUMB_SLOP..=start + len + THUMB_SLOP).contains(&along))
    {
        return ThumbHit::None;
    }
    if !overlay {
        return ThumbHit::Drawn;
    }
    let drawn = (INDICATOR_THICK + INDICATOR_EDGE).min(band);
    if (edge - drawn..=edge).contains(&across) && (start..=start + len).contains(&along) {
        ThumbHit::Drawn
    } else {
        ThumbHit::Slop {
            horizontal: s.horizontal,
            cross_size: size,
        }
    }
}

#[cfg(test)]
pub(crate) fn test_start_animate(
    surface: &Surface,
    view: &NshView,
    to_y: f32,
    duration: f64,
    momentum: bool,
) {
    let from = current(view);
    set_phase(
        view,
        Phase::Animate {
            from,
            to: Offset::new(from.x, to_y),
            start: now(surface),
            duration,
            momentum,
            end: true,
        },
    );
}

#[cfg(test)]
pub(crate) fn test_start_wheel_glide(surface: &Surface, view: &NshView, to_y: f32) {
    let from = current(view);
    let to = Offset::new(from.x, to_y);
    let at = now(surface);
    let glide = Glide::new(from.into(), to.into(), at);
    set_phase(
        view,
        Phase::Wheel {
            last: at,
            total: to_y - from.y,
            gesture: false,
            raw: to,
            glide,
        },
    );
}

#[cfg(test)]
pub(crate) fn test_is_idle(view: &NshView) -> bool {
    matches!(phase(view), Phase::Idle)
}

#[cfg(test)]
pub(crate) fn test_set_indicator_alpha(view: &NshView, alpha: f32) {
    if let Some(s) = view.state_mut().scroll.as_mut() {
        s.indicator = true;
        s.live.alpha = alpha;
        if s.live.indicator.is_none() {
            s.live.indicator = Some(CALayer::new());
        }
    }
}

/// How close to its edge (points) a press grabs the indicator of a view
/// `size` points across it: [`THUMB_GRAB`], but no more than a third of a
/// short strip (a row of chips keeps most of its height for them), and
/// never less than the drawn indicator and the gap under it.
fn grab_band(size: f32) -> f32 {
    THUMB_GRAB.min((size / 3.0).max(INDICATOR_THICK + INDICATOR_EDGE))
}

/// Whether the system shows scrollers only while scrolling (the overlay
/// style, which a trackpad or "Show scroll bars: When scrolling" gives)
/// rather than as legacy bars that stay where they are. Asked at each use:
/// AppKit follows the setting and the pointing devices that come and go.
fn overlay_scrollers(view: &NshView) -> bool {
    #[cfg(test)]
    if let Some(overlay) = TEST_OVERLAY_SCROLLER.get() {
        return overlay;
    }
    NSScroller::preferredScrollerStyle(view.mtm()) == NSScrollerStyle::Overlay
}

#[cfg(test)]
thread_local! {
    static TEST_OVERLAY_SCROLLER: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) fn test_set_overlay_scroller(overlay: Option<bool>) {
    TEST_OVERLAY_SCROLLER.set(overlay);
}

/// Reveal the indicator on hover, as legacy scrollers are always there;
/// with overlay scrollers the indicator shows only while scrolling.
pub(crate) fn hovered(surface: &Rc<Surface>, view: &NshView) {
    if overlay_scrollers(view) {
        return;
    }
    let can_show = view
        .state()
        .scroll
        .as_ref()
        .is_some_and(|s| s.indicator && s.behavior.enabled);
    if !can_show {
        return;
    }
    let visible = view.visible_bounds();
    {
        let mut state = view.state_mut();
        let (w, h) = (state.frame.size.width.0, state.frame.size.height.0);
        let Some(s) = state.scroll.as_mut() else {
            return;
        };
        if !s.indicator || !s.behavior.enabled || thumb(s, w, h, visible).is_none() {
            return;
        }
        s.live.shown = now(surface);
        if s.live.alpha == 1.0 {
            return;
        }
        s.live.alpha = 1.0;
        s.live.dark = crate::system::dark(surface);
    }
    update_overlays_with(view, Some(visible));
    ensure_ticking(surface, view);
}

/// The mouse grabbed `view`'s indicator ([`grabs_thumb`]).
pub(crate) fn thumb_begin(surface: &Rc<Surface>, view: &NshView) {
    interrupt(surface, view);
    let visible = view.visible_bounds();
    {
        let mut state = view.state_mut();
        let Some(s) = state.scroll.as_ref() else {
            return;
        };
        let (w, h) = (state.frame.size.width.0, state.frame.size.height.0);
        let max = limits(&state).1.along(s.horizontal);
        let travel = thumb(s, w, h, visible).map_or(0.0, |(_, travel)| travel);
        let start = thumb_place(Points(main(s)), Points(max), Points(travel)).0;
        let Some(s) = state.scroll.as_mut() else {
            return;
        };
        s.live.phase = Phase::Thumb { start };
        s.live.shown = now(surface);
        s.live.alpha = 1.0;
        s.live.dark = crate::system::dark(surface);
    }
    update_overlays_with(view, Some(visible));
    emit(surface, view, EventKind::ScrollDragStart);
}

/// The grabbed indicator was dragged by `(dx, dy)` points since it was
/// grabbed: the content moves the other way, so the thumb follows the
/// pointer (a content drag moves the content with it), at the offset of
/// its place in the range and travel of now ([`Phase::Thumb`]).
pub(crate) fn thumb_move(surface: &Rc<Surface>, view: &NshView, dx: f32, dy: f32) {
    let Phase::Thumb { start } = phase(view) else {
        return;
    };
    let pos = {
        let visible = view.visible_bounds();
        let state = view.state();
        let Some(s) = &state.scroll else { return };
        let Some((_, travel)) = thumb(
            s,
            state.frame.size.width.0,
            state.frame.size.height.0,
            visible,
        ) else {
            return;
        };
        let lims = limits(&state);
        let d = if !s.horizontal {
            dy
        } else if s.mirrored {
            -dx
        } else {
            dx
        };
        let max = lims.1.along(s.horizontal);
        let to = thumb_scroll(Points(start + d), Points(max), Points(travel)).0;
        clamp(pos(s).with(s.horizontal, to), lims)
    };
    moved_to(surface, view, pos);
}

/// The grabbed indicator was let go: it fades from now, snapping views
/// settle on a snap point.
pub(crate) fn thumb_end(surface: &Rc<Surface>, view: &NshView) {
    if !matches!(phase(view), Phase::Thumb { .. }) {
        return;
    }
    set_phase(view, Phase::Idle);
    if let Some(s) = view.state_mut().scroll.as_mut() {
        s.live.shown = now(surface);
    }
    ensure_ticking(surface, view);
    emit(surface, view, EventKind::ScrollDragEnd);
    release(surface, view, Offset::default(), 0.0);
}

// Wheels and trackpads.

/// What wheel deltas `(dx, dy)` move `s` by (positive: the offset grows):
/// their main-axis share, both for zoomed content.
fn wheel_delta(s: &ScrollState, dx: f32, dy: f32) -> Offset {
    let d = if s.behavior.zooms() {
        return Offset::new(dx, dy);
    } else if !s.horizontal {
        dy
    } else if dx != 0.0 {
        if s.mirrored { -dx } else { dx }
    } else {
        // Vertical wheels scroll horizontal views too.
        dy
    };
    Offset::default().with(s.horizontal, d)
}

/// A trackpad scroll gesture over `view` began (also fingers resting on
/// it: that stops what moves).
pub(crate) fn wheel_begin(surface: &Rc<Surface>, view: &NshView) {
    if !enabled(view) {
        return;
    }
    interrupt(surface, view);
    let cleared = view.state_mut().scroll.as_mut().is_some_and(|s| {
        let cleared = !s.live.refreshing && std::mem::take(&mut s.live.dismissing);
        if cleared {
            s.live.spin_start = None;
            s.live.spin = 0.0;
        }
        cleared
    });
    if cleared {
        update_overlays(view);
    }
    // Stretched content goes on from where it shows.
    let raw = {
        let state = view.state();
        match &state.scroll {
            Some(s) => {
                let (min, max) = limits(&state);
                let p = pos(s);
                Offset::new(
                    unstretched(p.x, min.x, max.x.max(min.x), Rubber::of(&state, s, true)),
                    unstretched(p.y, min.y, max.y.max(min.y), Rubber::of(&state, s, false)),
                )
            }
            None => Offset::default(),
        }
    };
    set_phase(
        view,
        Phase::Wheel {
            last: now(surface),
            total: 0.0,
            gesture: true,
            raw,
            glide: Glide::default(),
        },
    );
    emit(surface, view, EventKind::ScrollDragStart);
}

/// A wheel or trackpad scroll by `(dx, dy)` points (positive: the content
/// moves up / left). Without [`wheel_begin`] it is a mouse wheel, which
/// settles by itself once it stops; a `notched` one on a `smoothWheel`
/// view glides there as Chromium's does, on a `wheelMomentum` one with
/// momentum ([`nsh_core::scroll::wheel_glide`]), others land at once as
/// AppKit's.
pub(crate) fn wheel(
    surface: &Rc<Surface>,
    view: &NshView,
    dx: f32,
    dy: f32,
    notched: bool,
    time: f64,
) {
    if !enabled(view) {
        return;
    }
    let (gesture, total, prev, glide) = match phase(view) {
        Phase::Wheel {
            gesture,
            total,
            raw,
            glide,
            ..
        } => (gesture, total, raw, Some(glide)),
        _ => {
            interrupt(surface, view);
            (false, 0.0, current(view), None)
        }
    };
    let at = now(surface);
    let (pos, total, raw, smooth, glide, intent) = {
        let state = view.state();
        let Some(s) = &state.scroll else { return };
        let (min, max) = limits(&state);
        let b = &s.behavior;
        let smooth = notched
            && !gesture
            && (b.smooth_wheel || b.wheel_momentum)
            && !b.zooms()
            && !b.snaps()
            && !b.paging
            && !surface.environment.get().reduce_motion;
        // A notch's lines are the view's own (`wheelLineHeight`), not
        // AppKit's 10 points.
        let k = if notched && b.wheel_line_height.0 > 0.0 {
            b.wheel_line_height.0 / crate::input::WHEEL_LINE
        } else {
            1.0
        };
        let d = wheel_delta(s, dx * k, dy * k);
        let total = total + d.along(s.horizontal);
        if gesture {
            // Trackpads stretch past the edges as AppKit's do.
            let p = goal(s);
            let (rx, x) = gesture_move(
                prev.x,
                p.x,
                d.x,
                min.x,
                max.x.max(min.x),
                Rubber::of(&state, s, true),
            );
            let (ry, y) = gesture_move(
                prev.y,
                p.y,
                d.y,
                min.y,
                max.y.max(min.y),
                Rubber::of(&state, s, false),
            );
            let raw = Offset::new(rx, ry);
            let along = s.horizontal;
            let intent = gesture_edge_intent(
                prev.along(along),
                raw.along(along),
                min.along(along),
                max.along(along),
                d.along(along),
            );
            (
                Offset::new(x, y),
                total,
                raw,
                false,
                Glide::default(),
                intent,
            )
        } else if smooth && b.wheel_momentum {
            let (glide, to) = Glide::notch(
                glide.map(|glide| (glide, prev.into())),
                pos(s).into(),
                d.into(),
                // A mouse's lines are its notches, more of them in one
                // event as the system accelerates.
                Notches::new(
                    d.along(s.horizontal).abs() / (crate::input::WHEEL_LINE * k),
                    time,
                ),
                at,
                |from, d| stop_at_edges(from.into(), d.into(), (min, max)).into(),
            );
            let to = Offset::from(to);
            (to, total, to, true, glide, Some(d.along(s.horizontal)))
        } else {
            // A smooth wheel's steps add up from where the last one
            // pointed, not from where its glide has got to. Past an edge
            // (the refresh space) wheels only move back.
            let from = if smooth { prev } else { pos(s) };
            let to = stop_at_edges(from, d, (min, max));
            // It glides there, in the frames ([`tick`]): on from the glide
            // in flight, or anew from where it is.
            let glide = match glide {
                _ if !smooth => Glide::default(),
                Some(g) if at < g.end() => g.retargeted(prev.into(), to.into(), at),
                _ => Glide::new(pos(s).into(), to.into(), at),
            };
            (to, total, to, smooth, glide, Some(d.along(s.horizontal)))
        }
    };
    if let Some(delta) = intent {
        // A gesture stretching past either edge can keep the same reported offset.
        scroll_intent(surface, view, "scroll", Some(delta));
    }
    set_phase(
        view,
        Phase::Wheel {
            last: at,
            total,
            gesture,
            raw,
            glide,
        },
    );
    if gesture {
        feed(surface, view, pos, time);
    } else if !smooth {
        moved_to(surface, view, pos);
    }
    ensure_ticking(surface, view);
}

/// The trackpad gesture ended, the fingers lifting at `time` (ms) and
/// moving the offset at `speed` (points per ms, [`GestureSpeed`]): springs
/// back from past an edge, snaps, or waits for the system's momentum to
/// glide ([`momentum_begin`]).
pub(crate) fn wheel_end(surface: &Rc<Surface>, view: &NshView, speed: Offset, time: f64) {
    let Phase::Wheel { gesture, total, .. } = phase(view) else {
        return;
    };
    let (speed, v, snaps) = {
        let state = view.state();
        let Some(s) = &state.scroll else { return };
        let speed = wheel_delta(s, speed.x, speed.y);
        (
            speed,
            speed.along(s.horizontal),
            s.behavior.snaps() || s.behavior.paging,
        )
    };
    set_phase(view, Phase::Idle);
    if gesture {
        emit(surface, view, EventKind::ScrollDragEnd);
        pulled_to_refresh(surface, view);
    }
    // After the refresh check: refreshing lowers the top limit.
    let outside = {
        let state = view.state();
        let p = state.scroll.as_deref().map_or(Offset::default(), goal);
        let back = clamp(p, limits(&state));
        p.distance(back) > 0.5 || (back.y == 0.0 && p.y < 0.0)
    };
    if gesture && !outside && !snaps {
        // The system's momentum may follow ([`momentum_begin`]).
        set_phase(
            view,
            Phase::AwaitMomentum {
                since: now(surface),
                lift: time,
                speed,
            },
        );
        ensure_ticking(surface, view);
        return;
    }
    let snap = if v == 0.0 && total.abs() >= 1.0 {
        total.signum() * WHEEL_SNAP
    } else {
        0.0
    };
    release(surface, view, speed, snap);
}

/// The system's momentum after a trackpad gesture began on `view`: whether
/// the view takes it. The system's momentum begins once fingers lift
/// moving, and the glide `NSScrollView` makes of the flick begins with it:
/// from where the fingers left the content as the frames showed them
/// there, at their speed when they lifted ([`GestureSpeed`]), on AppKit's
/// curve ([`glide_at`]); the momentum's own events go unused. A view that
/// springs back or snaps instead does not take it; one gliding back in
/// from past an edge ([`release`]) does, unchanged.
pub(crate) fn momentum_begin(surface: &Rc<Surface>, view: &NshView) -> bool {
    match phase(view) {
        Phase::AwaitMomentum { lift, speed, .. } => {
            let (from, delay) = {
                let state = view.state();
                let Some(s) = &state.scroll else { return false };
                (
                    goal(s),
                    s.live.resampled.as_ref().map_or(0.0, Resampled::delay),
                )
            };
            let glide = |from: f32, speed: f32| {
                if speed == 0.0 {
                    Motion::Still(from)
                } else {
                    Motion::Glide { from, speed }
                }
            };
            set_phase(
                view,
                Phase::Coast {
                    // A momentum later than that starts it where it shows.
                    start: (lift + delay).max(now(surface)),
                    x: glide(from.x, speed.x),
                    y: glide(from.y, speed.y),
                    momentum: true,
                },
            );
            emit(surface, view, EventKind::MomentumStart);
            ensure_ticking(surface, view);
            true
        }
        Phase::Coast { momentum: true, .. } => true,
        _ => false,
    }
}

/// The system's momentum ended (it ran out, or fingers touched the
/// trackpad), fingers began a gesture or the mouse was pressed: a glide
/// stops where it shows, as `NSScrollView`'s does. Its spring back from an
/// edge it ran into goes on and ends by itself ([`tick`] sends the events
/// then).
pub(crate) fn momentum_end(surface: &Rc<Surface>, view: &NshView) {
    let Phase::Coast {
        start,
        x,
        y,
        momentum: true,
    } = phase(view)
    else {
        return;
    };
    let (lims, bounces) = {
        let state = view.state();
        let Some(s) = &state.scroll else { return };
        (limits(&state), s.behavior.bounces)
    };
    let t = (now(surface) - start).max(0.0);
    let stop = |m: Motion, min: f32, max: f32| match coast(m, t, min, max, bounces) {
        (_, Some(spring @ Motion::Spring { .. })) => spring,
        (at, _) => Motion::Still(at),
    };
    let (x, y) = (stop(x, lims.0.x, lims.1.x), stop(y, lims.0.y, lims.1.y));
    if matches!(x, Motion::Spring { .. }) || matches!(y, Motion::Spring { .. }) {
        set_phase(
            view,
            Phase::Coast {
                start,
                x,
                y,
                momentum: true,
            },
        );
        return;
    }
    settle(surface, view);
    set_phase(view, Phase::Idle);
    if t > 0.0 {
        moved_to(surface, view, Offset::new(x.target(), y.target()));
    }
    emit(surface, view, EventKind::MomentumEnd);
    emit(surface, view, EventKind::ScrollEnd);
}

/// Puts `view` into an active momentum coast started `elapsed_ms` ago at
/// `speed_y` points per millisecond, for deterministic unit tests.
#[cfg(test)]
pub(crate) fn test_start_momentum_coast(
    surface: &Surface,
    view: &NshView,
    elapsed_ms: f64,
    speed_y: f32,
) {
    let from = current(view);
    set_phase(
        view,
        Phase::Coast {
            start: now(surface) - elapsed_ms,
            x: Motion::Still(from.x),
            y: Motion::Glide {
                from: from.y,
                speed: speed_y,
            },
            momentum: true,
        },
    );
}

// The keyboard.

/// Points an arrow key scrolls, as browsers do.
const KEY_LINE: f32 = 40.0;
/// The share of the viewport a page key scrolls (the rest stays in view).
const KEY_PAGE: f32 = 0.875;
/// Duration of keyboard scrolls (ms); repeats retarget the running one.
const KEY_ANIMATION: f64 = 200.0;

/// Where a scroll key moves along an axis.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum KeyMove {
    /// By this many points (positive: towards the end).
    Points(f32),
    /// By this many viewports.
    Pages(f32),
    /// To the start.
    Start,
    /// To the end.
    End,
}

/// Virtual key codes of the keys that scroll.
mod keys {
    pub(crate) const SPACE: u16 = 49;
    pub(crate) const HOME: u16 = 115;
    pub(crate) const PAGE_UP: u16 = 116;
    pub(crate) const END: u16 = 119;
    pub(crate) const PAGE_DOWN: u16 = 121;
    pub(crate) const LEFT: u16 = 123;
    pub(crate) const RIGHT: u16 = 124;
    pub(crate) const DOWN: u16 = 125;
    pub(crate) const UP: u16 = 126;
}

/// What key `code` scrolls: whether along the horizontal axis, and how.
/// `shortcut` is Command, Control or Option held (shortcuts never scroll).
pub(crate) fn key_move(code: u16, shift: bool, shortcut: bool) -> Option<(bool, KeyMove)> {
    if shortcut {
        return None;
    }
    Some(match code {
        keys::UP => (false, KeyMove::Points(-KEY_LINE)),
        keys::DOWN => (false, KeyMove::Points(KEY_LINE)),
        keys::LEFT => (true, KeyMove::Points(-KEY_LINE)),
        keys::RIGHT => (true, KeyMove::Points(KEY_LINE)),
        keys::PAGE_UP => (false, KeyMove::Pages(-1.0)),
        keys::PAGE_DOWN => (false, KeyMove::Pages(1.0)),
        keys::SPACE if shift => (false, KeyMove::Pages(-1.0)),
        keys::SPACE => (false, KeyMove::Pages(1.0)),
        keys::HOME => (false, KeyMove::Start),
        keys::END => (false, KeyMove::End),
        _ => return None,
    })
}

/// The offset a key move from `base` aims at, within `[min, max]`.
fn key_target(m: KeyMove, base: f32, viewport: f32, min: f32, max: f32) -> f32 {
    let max = max.max(min);
    match m {
        KeyMove::Points(d) => base + d,
        KeyMove::Pages(n) => base + n * (viewport * KEY_PAGE).max(KEY_LINE),
        KeyMove::Start => min,
        KeyMove::End => max,
    }
    .clamp(min, max)
}

/// Scrolls the innermost scroll view from `from` outwards that the key
/// move `(horizontal, m)` can move, animated; whether one moved.
pub(crate) fn key_scroll(
    surface: &Rc<Surface>,
    from: &NshView,
    horizontal: bool,
    m: KeyMove,
) -> bool {
    let sign = match m {
        KeyMove::Points(d) => d.signum(),
        KeyMove::Pages(n) => n.signum(),
        KeyMove::Start => -1.0,
        KeyMove::End => 1.0,
    };
    let (dx, dy) = if horizontal { (sign, 0.0) } else { (0.0, sign) };
    let Some(view) = key_scroll_view(from, horizontal, dx, dy) else {
        return false;
    };
    let (base, viewport, min, max, axis) = {
        let state = view.state();
        let Some(s) = &state.scroll else {
            return false;
        };
        let (min, max) = limits(&state);
        // A repeat continues from where the running scroll goes.
        let base = match s.live.phase {
            Phase::Animate { to, .. } => to,
            Phase::Coast { x, y, .. } => Offset::new(x.target(), y.target()),
            _ => pos(s),
        };
        // Zoomed content moves along the key's axis.
        let axis = if s.behavior.zooms() {
            horizontal
        } else {
            s.horizontal
        };
        (base, viewport(&state, axis), min, max, axis)
    };
    let to = base.with(
        axis,
        key_target(
            m,
            base.along(axis),
            viewport,
            min.along(axis),
            max.along(axis),
        ),
    );
    let (intent, delta) = match m {
        KeyMove::Start => ("start", None),
        KeyMove::End => ("end", None),
        KeyMove::Points(d) => ("scroll", Some(d)),
        KeyMove::Pages(n) => ("scroll", Some(n * (viewport * KEY_PAGE).max(KEY_LINE))),
    };
    scroll_intent(surface, &view, intent, delta);
    interrupt(surface, &view);
    let doc_edge = !axis
        && matches!(m, KeyMove::Start | KeyMove::End)
        && view
            .state()
            .scroll
            .as_ref()
            .is_some_and(|s| !s.behavior.zooms());
    if doc_edge {
        report(surface, &view);
    } else {
        animate_to(surface, &view, to, KEY_ANIMATION, false, true);
    }
    // A list follows its real end from here on (rows never rendered are
    // only estimated), and the other keys leave it.
    let id = view.state().id;
    let m = match m {
        KeyMove::Points(d) => nsh_core::scroll::KeyMove::Points(Points(d)),
        KeyMove::Pages(n) => nsh_core::scroll::KeyMove::Pages(n),
        KeyMove::Start => nsh_core::scroll::KeyMove::Start,
        KeyMove::End => nsh_core::scroll::KeyMove::End,
    };
    surface.control(|c| c.key_scrolled(id, m));
    true
}

/// The innermost scroll view from `view` outwards that a key moving by
/// `(dx, dy)` can move; for vertical keys one along that axis first, then
/// a horizontal one (as vertical wheels move those).
fn key_scroll_view(view: &NshView, horizontal: bool, dx: f32, dy: f32) -> Option<NshView> {
    nsh_core::input::key_scroll_target(
        std::iter::successors(Some(view.clone()), NshView::parent_view),
        horizontal,
        |v| v.state().scroll.as_ref().map(|s| s.horizontal),
        |v| v.kind() == ViewKind::Scroll && can_scroll(v, dx, dy),
        listens_to_scroll_intent,
    )
}

pub(crate) fn listens_to_scroll_intent(view: &NshView) -> bool {
    let state = view.state();
    state.events.contains(EventKind::ScrollIntent)
        && state.scroll.as_ref().is_some_and(|s| s.behavior.enabled)
}

fn scroll_intent(surface: &Surface, view: &NshView, intent: &'static str, delta: Option<f32>) {
    if listens_to_scroll_intent(view) {
        let mut payload = vec![("intent", PayloadValue::Str(intent.into()))];
        if let Some(delta) = delta {
            payload.push(("delta", PayloadValue::Number(delta.into())));
        }
        surface.event(
            view.state().id,
            EventKind::ScrollIntent,
            EventPayload::Map(payload),
        );
    }
}

/// Scrolls the scroll views around `target` (animated) so that it shows,
/// as iOS and Android do for the focused field. Called when a field gets
/// the keyboard focus, and when another stop gets it other than by a click
/// (Tab, `focus()`).
pub(crate) fn reveal(surface: &Rc<Surface>, target: &NshView) {
    // The rectangles are AppKit's, which the bounds place.
    commit_ancestors(target);
    reveal_with(surface, target, |view| {
        // In the scroll view's coordinates: zoomed, as AppKit converts.
        target
            .ns()
            .convertRect_toView(target.ns().bounds(), Some(view.ns()))
    });
}

/// Scrolls the scroll views around `target` (animated) so that `rect` (in
/// `target`'s coordinates) shows: the caret a key moved a selection's
/// focus to. A text view draws in its parent's layer, with no superview
/// AppKit could convert through: `rect` goes up the views' tree instead
/// ([`rect_in`]).
pub(crate) fn reveal_rect(surface: &Rc<Surface>, target: &NshView, rect: CGRect) {
    reveal_with(surface, target, |view| rect_in(target, rect, view));
}

/// `rect` of `target` in the viewport of `scroll`, a view around it: moved
/// by the frames of the views between, and by the offset and zoom of each
/// scroll view on the way, as [`crate::selectable_view`] places its texts.
fn rect_in(target: &NshView, rect: CGRect, scroll: &NshView) -> CGRect {
    let (mut x, mut y, mut scale) = (rect.origin.x, rect.origin.y, 1.0);
    let mut current = target.clone();
    while let Some(parent) = current.parent_view() {
        let frame = current.ns().frame();
        let (ox, oy) = bounds_origin(&parent);
        let z = f64::from(zoom(&parent));
        x = (frame.origin.x + x - f64::from(ox)) * z;
        y = (frame.origin.y + y - f64::from(oy)) * z;
        scale *= z;
        if &parent == scroll {
            break;
        }
        current = parent;
    }
    CGRect::new(
        CGPoint::new(x, y),
        CGSize::new(rect.size.width * scale, rect.size.height * scale),
    )
}

/// Scrolls the scroll views around `target` (animated) so that the
/// rectangle `rect_in` gives in each one's viewport shows.
fn reveal_with(surface: &Rc<Surface>, target: &NshView, rect_in: impl Fn(&NshView) -> CGRect) {
    // Content moved by the scroll views inside, which rectangles measured
    // now do not show yet.
    let (mut moved_x, mut moved_y) = (0.0, 0.0);
    let mut current = target.parent_view();
    while let Some(view) = current {
        current = view.parent_view();
        if view.kind() != ViewKind::Scroll || !mapped(&view) {
            continue;
        }
        let bounds = rect_in(&view);
        let (base, p, lims, dims) = {
            let state = view.state();
            let Some(s) = &state.scroll else { continue };
            let base = match s.live.phase {
                Phase::Animate { to, .. } => to,
                Phase::Coast { x, y, .. } => Offset::new(x.target(), y.target()),
                _ => pos(s),
            };
            let dims = Offset::new(viewport(&state, true), viewport(&state, false));
            (base, pos(s), limits(&state), dims)
        };
        // Along both axes: the limits keep a view where it does not move.
        let reveal = |start: f64, len: f64, moved: f32, horizontal: bool| {
            // Pending animations count from where they are headed.
            let start = start as f32 - moved - (base.along(horizontal) - p.along(horizontal));
            let end = Points(start + len as f32);
            let dim = Points(dims.along(horizontal));
            base.along(horizontal) + reveal_focus_delta(Points(start), end, dim).0
        };
        let (o, size) = (bounds.origin, bounds.size);
        let to = clamp(
            Offset::new(
                reveal(o.x, size.width, moved_x, true),
                reveal(o.y, size.height, moved_y, false),
            ),
            lims,
        );
        if base.distance(to) < 0.5 {
            continue;
        }
        moved_x += to.x - base.x;
        moved_y += to.y - base.y;
        interrupt(surface, &view);
        animate_to(surface, &view, to, ANIMATION, false, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trackpad_paging_reports_signed_intent_once_at_each_clamped_edge() {
        let rigid = Rubber {
            bounces: false,
            refresh: None,
        };
        for (edge, delta) in [(0.0, -12.0), (600.0, 12.0)] {
            let (raw, shown) = gesture_move(edge, edge, delta, 0.0, 600.0, rigid);
            assert_eq!(shown, edge);
            assert_eq!(
                gesture_edge_intent(edge, raw, 0.0, 600.0, delta),
                Some(delta)
            );
            let (next, _) = gesture_move(raw, shown, delta, 0.0, 600.0, rigid);
            assert_eq!(gesture_edge_intent(raw, next, 0.0, 600.0, delta), None);
        }
    }

    /// A view at rest goes back within its limits from past either end:
    /// a `ScrollBy` that left a list 144 pt before its start comes back
    /// to it, as one past its end does (#3235); within them (to half a
    /// point, and the refresh space above the top while it refreshes) it
    /// stays.
    #[test]
    fn a_view_at_rest_goes_back_from_past_either_end() {
        let limits = (Offset::new(0.0, 0.0), Offset::new(0.0, 600.0));
        assert_eq!(
            rest_at(Offset::new(0.0, -144.0), limits),
            Some(Offset::new(0.0, 0.0))
        );
        assert_eq!(
            rest_at(Offset::new(0.0, 700.0), limits),
            Some(Offset::new(0.0, 600.0))
        );
        assert_eq!(rest_at(Offset::new(0.0, 200.0), limits), None);
        assert_eq!(rest_at(Offset::new(0.0, -0.4), limits), None);
        let refreshing = (Offset::new(0.0, -60.0), Offset::new(0.0, 600.0));
        assert_eq!(rest_at(Offset::new(0.0, -60.0), refreshing), None);
        // Content shorter than the viewport rests at its start.
        let short = (Offset::new(0.0, 0.0), Offset::new(0.0, -100.0));
        assert_eq!(
            rest_at(Offset::new(0.0, -50.0), short),
            Some(Offset::new(0.0, 0.0))
        );
    }

    /// A press grabs the indicator within 12 pt of its edge, but a short
    /// strip (a 24 pt row of chips, #5209) keeps all but the drawn
    /// indicator and its gap for its controls.
    #[test]
    fn a_short_strip_keeps_its_controls_out_of_the_grab_band() {
        assert_eq!(grab_band(200.0), THUMB_GRAB);
        assert_eq!(grab_band(36.0), THUMB_GRAB);
        assert_eq!(grab_band(30.0), 10.0);
        assert_eq!(grab_band(24.0), INDICATOR_THICK + INDICATOR_EDGE);
        assert_eq!(grab_band(12.0), INDICATOR_THICK + INDICATOR_EDGE);
    }

    /// A scroll view of `content` points in a 300 x 200 viewport.
    fn movable_with(content: (f32, f32), horizontal: bool, enabled: bool) -> bool {
        let s = ScrollState {
            content,
            horizontal,
            behavior: nsh_core::ScrollBehavior {
                enabled,
                ..Default::default()
            },
            ..Default::default()
        };
        movable_in(&s, (300.0, 200.0))
    }

    /// A scroll view switched off (`scrollable={false}`) cannot move, however
    /// long its content: an embedded app passes its scrolls on.
    #[test]
    fn a_disabled_scroll_view_does_not_move() {
        assert!(!movable_with((300.0, 800.0), false, false));
        assert!(!movable_with((900.0, 200.0), true, false));
    }

    /// A scroll view whose content fits its viewport along its axis cannot
    /// move, even when the content overflows across it.
    #[test]
    fn a_scroll_view_whose_content_fits_does_not_move() {
        assert!(!movable_with((300.0, 200.0), false, true));
        assert!(!movable_with((300.0, 120.0), false, true));
        assert!(!movable_with((900.0, 200.0), false, true));
        assert!(!movable_with((300.0, 800.0), true, true));
    }

    /// An enabled scroll view whose content overflows along its axis moves:
    /// an embedded app keeps its scrolls.
    #[test]
    fn an_overflowing_scroll_view_moves() {
        assert!(movable_with((300.0, 800.0), false, true));
        assert!(movable_with((900.0, 200.0), true, true));
    }

    /// A scroll view's [`Bounce`] classification for `content` points in a
    /// 300 x 200 viewport along `horizontal`.
    /// [`bounce_index`] over already classified views.
    fn bounce_in(kinds: &[Option<Bounce>], horizontal: bool) -> Option<usize> {
        bounce_index(kinds.len(), |i| kinds[i], horizontal)
    }

    fn bounce_kind_with(
        content: (f32, f32),
        view_horizontal: bool,
        horizontal: bool,
        refreshes: bool,
        bounces: bool,
    ) -> Bounce {
        let s = ScrollState {
            content,
            horizontal: view_horizontal,
            behavior: nsh_core::ScrollBehavior {
                enabled: true,
                bounces,
                ..Default::default()
            },
            ..Default::default()
        };
        bounce_kind(&s, (300.0, 200.0), horizontal, refreshes)
    }

    /// A standalone short vertical scroll view still stretches (AppKit's
    /// `.automatic` vertical elasticity), while a horizontal scroll view whose
    /// content fits does not.
    #[test]
    fn standalone_bounce_matches_appkit_axes() {
        let short_v = bounce_kind_with((300.0, 120.0), false, false, false, true);
        let short_h = bounce_kind_with((300.0, 200.0), true, true, false, true);
        assert_eq!(bounce_in(&[Some(short_v)], false), Some(0));
        assert_eq!(bounce_in(&[Some(short_h)], true), None);
    }

    /// An inner vertical scroll view whose content fits (an editor as tall as
    /// its document inside a list) hands the stretch to the outer list,
    /// whether the outer list overflows or also fits; if the outer list
    /// disables bounce, neither stretches.
    #[test]
    fn nested_fitting_vertical_scroll_view_hands_bounce_to_outer() {
        let fit = bounce_kind_with((300.0, 120.0), false, false, false, true);
        let overflow = bounce_kind_with((300.0, 800.0), false, false, false, true);
        let no_bounce = bounce_kind_with((300.0, 800.0), false, false, false, false);
        assert_eq!(bounce_in(&[Some(fit), Some(overflow)], false), Some(1));
        assert_eq!(bounce_in(&[Some(fit), Some(fit)], false), Some(1));
        assert_eq!(bounce_in(&[Some(fit), Some(no_bounce)], false), None);
        // When the inner view itself overflows, it keeps its edge stretch.
        assert_eq!(bounce_in(&[Some(overflow), Some(overflow)], false), Some(0));
    }

    #[test]
    fn an_overflowing_scroll_view_bounces_along_its_axis() {
        let tall_v = bounce_kind_with((300.0, 800.0), false, false, false, true);
        let wide_h = bounce_kind_with((900.0, 200.0), true, true, false, true);
        let wrong_axis = bounce_kind_with((300.0, 800.0), false, true, false, true);
        assert_eq!(bounce_in(&[Some(tall_v)], false), Some(0));
        assert_eq!(bounce_in(&[Some(wide_h)], true), Some(0));
        assert_eq!(bounce_in(&[Some(wrong_axis)], true), None);
    }

    /// Pulling to refresh needs the stretch, however short the content, even
    /// when nested inside another vertical scroll view.
    #[test]
    fn a_scroll_view_that_refreshes_bounces_when_its_content_fits() {
        let refreshes = bounce_kind_with((300.0, 120.0), false, false, true, true);
        let outer_fit = bounce_kind_with((300.0, 120.0), false, false, false, true);
        assert_eq!(bounce_in(&[Some(refreshes)], false), Some(0));
        assert_eq!(
            bounce_in(&[Some(refreshes), Some(outer_fit)], false),
            Some(0)
        );
    }

    #[test]
    fn a_long_scroll_commits_only_when_it_ends() {
        let mut rested = None;
        let mut due = |t, at, idle, busy| commit_due(t, at, idle, busy, false, &mut rested);
        // Ten seconds of input or glide: never mid-scroll.
        for t in (0..10_000).step_by(16) {
            let t = t as f64;
            assert!(!due(t, t + 140.0, false, true));
        }
        // The offset still moved recently: not yet.
        assert!(!due(10_000.0, 10_100.0, true, false));
        // At rest, with the display link resting too.
        assert!(due(10_200.0, 10_100.0, true, false));
    }

    #[test]
    fn a_running_animation_does_not_delay_inputs_at_rest() {
        let deadline = COMMIT_MS as f64;
        let mut rested = None;
        let mut due = |t, idle| commit_due(t, deadline, idle, true, true, &mut rested);
        assert!(!due(deadline - 2.0, true));
        assert!(!due(deadline, false));
        assert!(due(deadline, true));
    }

    #[test]
    fn a_running_animation_holds_a_commit_only_briefly() {
        let mut rested = None;
        assert!(!commit_due(1000.0, 900.0, true, true, false, &mut rested));
        assert!(!commit_due(
            1000.0 + REST_WAIT - 32.0,
            900.0,
            true,
            true,
            false,
            &mut rested
        ));
        assert!(commit_due(
            1000.0 + REST_WAIT,
            900.0,
            true,
            true,
            false,
            &mut rested
        ));
        // Input again starts the wait over.
        let mut rested = Some(0.0);
        assert!(!commit_due(5000.0, 4900.0, false, true, false, &mut rested));
        assert_eq!(rested, None);
    }

    #[test]
    fn commit_retry_sleeps_to_commit_at_without_polling() {
        // Sleeps directly to `commit_at` while the deadline is ahead.
        assert_eq!(commit_retry_ms(100.0, 240.0), 140);
        assert_eq!(commit_retry_ms(199.4, 240.0), 41);
        // Once `commit_at` has passed (waiting for idle or link_busy), rechecks at 32 ms.
        assert_eq!(commit_retry_ms(240.0, 240.0), 32);
        assert_eq!(commit_retry_ms(239.5, 240.0), 32);

        // Simulate a 1 s stream updating `commit_at = t + 140` every 50 ms
        // (20 non-animated `scrollTo` updates) and every 80 ms (13 updates):
        // sleeping to `commit_at` fires far fewer timers than 32 ms polling.
        for interval in [50u64, 80u64] {
            let run = |retry: fn(f64, f64) -> u64| -> usize {
                let mut next_fire = COMMIT_MS as f64;
                let mut fires = 0usize;
                let mut last_move = 0.0;
                let mut t = 0.0;
                while t <= 1200.0 {
                    if t < 1000.0 && (t as u64).is_multiple_of(interval) {
                        last_move = t;
                    }
                    if t >= next_fire {
                        fires += 1;
                        let commit_at = last_move + COMMIT_MS as f64;
                        if commit_at - t <= 1.0 {
                            break;
                        }
                        next_fire = t + retry(t, commit_at) as f64;
                    }
                    t += 1.0;
                }
                fires
            };
            let before = run(|_, _| 32);
            let after = run(commit_retry_ms);
            eprintln!("stream {interval}ms: commit timer fires {before} -> {after}");
            assert!(
                after * 2 < before,
                "expected >2x fewer commit timer wakes at {interval}ms interval: {before} -> {after}"
            );
        }
    }

    #[test]
    fn idle_wake_skips_display_link_when_resting() {
        // Indicator off or no thumb: neither display link nor hold timer.
        assert_eq!(
            idle_wake_action(&Phase::Idle, false, false, false, true, false, 0.0),
            IdleWake::None
        );
        // Unmapped view: no hold timer.
        assert_eq!(
            idle_wake_action(&Phase::Idle, false, false, false, false, true, 0.0),
            IdleWake::None
        );
        // Visible indicator in hold window: direct hold timer, no display link.
        assert_eq!(
            idle_wake_action(&Phase::Idle, false, false, false, true, true, 0.0),
            IdleWake::Hold(indicator_hold_left(0.0).unwrap())
        );
        // Expired hold: wake display link to fade out.
        assert_eq!(
            idle_wake_action(&Phase::Idle, false, false, false, true, true, 900.0),
            IdleWake::Tick
        );
        // Out-of-rest offset (even unmapped), spinner, or resampling still wakes.
        assert_eq!(
            idle_wake_action(&Phase::Idle, false, false, true, false, false, 0.0),
            IdleWake::Tick
        );
        assert_eq!(
            idle_wake_action(&Phase::Idle, false, true, false, true, false, 0.0),
            IdleWake::Tick
        );
        assert_eq!(
            idle_wake_action(&Phase::Idle, true, false, false, true, false, 0.0),
            IdleWake::Tick
        );
    }

    /// A keyboard scroll keeps the view busy while it moves; then only its
    /// indicator's fade is left, which `nsh test`'s agent does not wait for
    /// (`Surface::animating`); the spinner and resampled offsets stay busy.
    #[test]
    fn only_the_indicators_fade_is_cosmetic() {
        let gliding = Phase::Animate {
            from: Offset::new(0.0, 0.0),
            to: Offset::new(0.0, 40.0),
            start: 0.0,
            duration: KEY_ANIMATION,
            momentum: false,
            end: true,
        };
        assert_eq!(
            what_is_left(&gliding, false, Indicator::Fading, false),
            Tick::Busy
        );
        assert_eq!(
            what_is_left(&Phase::Idle, false, Indicator::Holding, false),
            Tick::Hold
        );
        assert_eq!(
            what_is_left(&Phase::Idle, false, Indicator::Fading, false),
            Tick::Fading
        );
        assert_eq!(
            what_is_left(&Phase::Idle, false, Indicator::Gone, false),
            Tick::Done
        );
        assert_eq!(
            what_is_left(&Phase::Idle, true, Indicator::Fading, false),
            Tick::Busy
        );
        assert_eq!(
            what_is_left(&Phase::Idle, false, Indicator::Fading, true),
            Tick::Busy
        );
        let waiting = Phase::AwaitMomentum {
            since: 0.0,
            lift: 0.0,
            speed: Offset::default(),
        };
        assert_eq!(
            what_is_left(&waiting, false, Indicator::Fading, false),
            Tick::Busy
        );
        let gliding = Phase::Coast {
            start: 0.0,
            x: Motion::Still(0.0),
            y: Motion::Glide {
                from: 0.0,
                speed: 1.0,
            },
            momentum: true,
        };
        assert_eq!(
            what_is_left(&gliding, false, Indicator::Fading, false),
            Tick::Busy
        );
    }

    #[test]
    fn resampling_moves_evenly_between_events() {
        let mut r = Resampled {
            points: Default::default(),
            interval: 8.0,
        };
        let at = |y: f32| Offset::new(0.0, y);
        r.points.push_back((0.0, at(0.0)));
        // Events every 8 ms, 10 points each; frames sample at other times.
        for i in 1..=4 {
            r.push(i as f64 * 8.0, at(i as f32 * 10.0));
        }
        assert!((r.interval - 8.0).abs() < 1e-9);
        assert_eq!(r.goal(), Some(at(40.0)));
        assert_eq!(r.sample(4.0), (at(5.0), false));
        assert_eq!(r.sample(12.0), (at(15.0), false));
        assert_eq!(r.sample(20.0), (at(25.0), false));
        // Past the newest event: it holds there.
        assert_eq!(r.sample(50.0), (at(40.0), true));
        // An event at the same instant replaces the newest.
        r.push(32.0, at(42.0));
        assert_eq!(r.goal(), Some(at(42.0)));
    }

    #[test]
    fn zooms_stay_within_their_limits_unless_fingers_stretch_them() {
        let b = ScrollBehavior {
            min_zoom: 0.25,
            max_zoom: 1.5,
            ..ScrollBehavior::default()
        };
        assert_eq!(limit_zoom(&b, 1.2, true), 1.2);
        assert_eq!(limit_zoom(&b, 3.0, false), 1.5);
        assert_eq!(limit_zoom(&b, 0.1, false), 0.25);
        // A pinch past the limits rubber-bands, less and less.
        let over = limit_zoom(&b, 3.0, true);
        assert!(over > 1.5 && over < 2.0, "{over}");
        assert!(limit_zoom(&b, 0.1, true) < 0.25);
        let firm = ScrollBehavior {
            bounces_zoom: false,
            ..b
        };
        assert_eq!(limit_zoom(&firm, 3.0, true), 1.5);
    }

    #[test]
    fn wheels_move_zoomed_content_both_ways_and_other_views_along_their_axis() {
        let mut s = ScrollState::default();
        assert_eq!(wheel_delta(&s, 3.0, 5.0), Offset::new(0.0, 5.0));
        s.horizontal = true;
        assert_eq!(wheel_delta(&s, 3.0, 5.0), Offset::new(3.0, 0.0));
        assert_eq!(wheel_delta(&s, 0.0, 5.0), Offset::new(5.0, 0.0));
        s.behavior.max_zoom = 2.0;
        assert_eq!(wheel_delta(&s, 3.0, 5.0), Offset::new(3.0, 5.0));
        // At the edges they stop, past them (the refresh space) they only
        // move back.
        let lims = (Offset::new(0.0, 0.0), Offset::new(100.0, 50.0));
        assert_eq!(
            stop_at_edges(Offset::new(95.0, 10.0), Offset::new(10.0, -20.0), lims),
            Offset::new(100.0, 0.0)
        );
        assert_eq!(
            stop_at_edges(Offset::new(0.0, -30.0), Offset::new(0.0, -5.0), lims),
            Offset::new(0.0, -30.0)
        );
    }

    #[test]
    fn room_is_what_a_gesture_can_still_move_along_the_axis() {
        // A list of 520 points in a 300 point viewport, at its top: no
        // room back (a gesture there pulls it past its top), 220 on.
        let mut s = ScrollState {
            content: (200.0, 520.0),
            ..ScrollState::default()
        };
        s.behavior.enabled = true;
        assert_eq!(room_in(&s, (200.0, 300.0), false), (0.0, 220.0));
        s.y = 80.0;
        assert_eq!(room_in(&s, (200.0, 300.0), false), (80.0, 140.0));
        // Content that fits has none either way.
        s.y = 0.0;
        assert_eq!(room_in(&s, (200.0, 600.0), false), (0.0, 0.0));
        // A mirrored horizontal one counts from its right.
        let mut h = ScrollState {
            content: (500.0, 100.0),
            horizontal: true,
            mirrored: true,
            x: 50.0,
            ..ScrollState::default()
        };
        h.behavior.enabled = true;
        assert_eq!(room_in(&h, (200.0, 100.0), true), (250.0, 50.0));
        h.mirrored = false;
        assert_eq!(room_in(&h, (200.0, 100.0), true), (50.0, 250.0));
        // A disabled one moves for no gesture.
        s.behavior.enabled = false;
        assert_eq!(room_in(&s, (200.0, 300.0), false), (0.0, 0.0));
    }

    #[test]
    fn scroll_keys() {
        assert_eq!(
            key_move(keys::DOWN, false, false),
            Some((false, KeyMove::Points(KEY_LINE)))
        );
        assert_eq!(
            key_move(keys::SPACE, true, false),
            Some((false, KeyMove::Pages(-1.0)))
        );
        assert_eq!(key_move(keys::LEFT, false, true), None);
        assert_eq!(key_move(0, false, false), None);
        assert_eq!(
            key_target(KeyMove::Pages(1.0), 0.0, 400.0, 0.0, 1000.0),
            350.0
        );
        assert_eq!(key_target(KeyMove::End, 0.0, 400.0, 0.0, 1000.0), 1000.0);
    }

    #[test]
    fn refresh_spinner_dismissal_and_large_clock_precision() {
        let mut s = ScrollState {
            y: -32.0,
            ..Default::default()
        };
        assert_eq!(spinner_state(&s, true), Some((0.5, 1.0)));
        assert_eq!(spinner_state(&s, false), None);

        s.y = -56.0;
        s.live.refreshing = true;
        assert_eq!(spinner_state(&s, false), Some((1.0, 1.0)));

        // Ending refresh enters dismissing: keeps full spinning progress and
        // fades out linearly with the remaining offset, including under a top
        // content inset where the spinner stays visible until y reaches 0.
        s.behavior.content_inset.top = Points(48.0);
        s.live.refreshing = false;
        s.live.dismissing = true;
        assert_eq!(spinner_state(&s, true), Some((1.0, 1.0)));
        assert_eq!(spinner_state(&s, false), Some((1.0, 1.0)));
        s.y = -28.0;
        assert_eq!(spinner_state(&s, true), Some((1.0, 0.5)));
        s.y = -2.8;
        assert_eq!(spinner_state(&s, true), Some((1.0, 0.05)));
        s.y = 0.0;
        assert_eq!(spinner_state(&s, true), None);

        // Large elapsed times keep sub-spoke precision when reduced in f64.
        let step = 2.0 * PI / SPOKES as f32;
        for i in 0..SPOKES {
            let angle = spin_angle(10_000_000_000.0 + i as f64 * 125.0);
            let lead = (angle / step) as usize % SPOKES;
            assert_eq!(lead, i);
        }
    }

    /// A bounce goes out and comes back as `NSScrollView`'s did where it was
    /// measured ([`BOUNCE_TIME`]): run into the top at 12.8 points per ms it
    /// goes about 114 points past it in about 70 ms, comes back to a tenth
    /// of that by about 390 ms and within a point by about 600 ms; at about
    /// 17 points per ms it goes further. It keeps its view busy until it
    /// ends.
    #[test]
    fn a_bounce_springs_back_as_nsscrollviews_does() {
        let speed = -12.8 * BOUNCE_SPEED;
        let at = |t: usize| bounce_at(0.0, speed, t as f64);
        assert_eq!(at(0), 0.0);
        let peak = BOUNCE_TIME as usize;
        let deepest = at(peak);
        assert!((-125.0..=-105.0).contains(&deepest), "{deepest}");
        assert!(at(peak - 10) > deepest && at(peak + 10) > deepest);
        let tenth = (peak..2000).find(|&t| at(t) > deepest * 0.1).unwrap();
        assert!((370..=410).contains(&tenth), "{tenth}");
        let point = (peak..2000).find(|&t| at(t) > -1.0).unwrap();
        assert!((560..=660).contains(&point), "{point}");
        // It ends within half a point, never past the edge the other way.
        let end = bounce_duration(0.0, speed);
        assert!(bounce_at(0.0, speed, end) >= -0.5 && bounce_at(0.0, speed, end - 1.0) < -0.5);
        assert!((0..2000).all(|t| at(t) <= 0.0));
        let harder = bounce_at(0.0, -17.0 * BOUNCE_SPEED, BOUNCE_TIME);
        assert!((-170.0..=-140.0).contains(&harder), "{harder}");
        let bounce = Phase::Coast {
            start: 0.0,
            x: Motion::Still(0.0),
            y: Motion::spring(0.0, 0.0, speed, 0.0),
            momentum: true,
        };
        assert_eq!(
            what_is_left(&bounce, false, Indicator::Fading, false),
            Tick::Busy
        );
    }

    /// Past an edge a trackpad stretches content as stiffly as
    /// `NSScrollView` (a twentieth of the fingers' travel), and fingers
    /// moving back take the stretch back one to one, then scroll the
    /// content; stretched content goes on from where it shows. A view that
    /// pulls to refresh starts at half the fingers' travel past its top and
    /// reaches its threshold with 5.6 times it, then is as stiff.
    #[test]
    fn trackpads_stretch_past_the_edges_as_nsscrollview_does() {
        let r = Rubber {
            bounces: true,
            refresh: None,
        };
        assert_eq!(stretched(-300.0, 0.0, 600.0, r), -15.0);
        assert_eq!(stretched(900.0, 0.0, 600.0, r), 615.0);
        assert_eq!(stretched(200.0, 0.0, 600.0, r), 200.0);
        let rigid = Rubber {
            bounces: false,
            refresh: None,
        };
        assert_eq!(stretched(-300.0, 0.0, 600.0, rigid), 0.0);
        for p in [-40.0, -3.0, 0.0, 250.0, 612.0] {
            let back = stretched(unstretched(p, 0.0, 600.0, r), 0.0, 600.0, r);
            assert!((back - p).abs() < 1e-3, "{p} {back}");
        }
        assert_eq!(
            gesture_move(-300.0, -15.0, -20.0, 0.0, 600.0, r),
            (-320.0, -16.0)
        );
        assert_eq!(
            gesture_move(-320.0, -16.0, 10.0, 0.0, 600.0, r),
            (-120.0, -6.0)
        );
        assert_eq!(gesture_move(-120.0, -6.0, 10.0, 0.0, 600.0, r), (4.0, 4.0));
        let refresh = Rubber {
            bounces: true,
            refresh: Some(64.0),
        };
        assert!((stretched(-10.0, 0.0, 600.0, refresh) + 5.0).abs() < 0.05);
        let at = stretched(-5.6 * 64.0, 0.0, 600.0, refresh);
        assert!((at + 64.0).abs() < 0.01, "{at}");
        let beyond = stretched(-5.6 * 64.0 - 200.0, 0.0, 600.0, refresh);
        assert!((beyond + 74.0).abs() < 0.01, "{beyond}");
        for p in [-1.0, -30.0, -64.0, -90.0] {
            let back = stretched(unstretched(p, 0.0, 600.0, refresh), 0.0, 600.0, refresh);
            assert!((back - p).abs() < 1e-2, "{p} {back}");
        }
        assert_eq!(stretched(900.0, 0.0, 600.0, refresh), 615.0);
    }

    /// Let go past an edge, a view springs back as AppKit's
    /// `_NSElasticDeltaForTimeDelta` does (its values, tabulated on macOS
    /// 26): at rest it falls as e^(-t / 80 ms), 150 points from 90% to 10%
    /// in about 176 ms and within half a point in about 456 ms; still moving
    /// out as the fingers lift, it goes further out first and takes longer;
    /// moving back fast enough to cross the edge, it ends there.
    #[test]
    fn a_release_springs_back_as_nsscrollviews_does() {
        assert!((bounce_at(-100.0, 0.0, 40.0) + 60.65).abs() < 0.01);
        assert!((bounce_at(-100.0, 0.0, 80.0) + 36.79).abs() < 0.01);
        assert!((bounce_at(0.0, -BOUNCE_SPEED, 80.0) + 9.12).abs() < 0.01);
        let at = |t: usize| bounce_at(-150.0, 0.0, t as f64);
        assert_eq!(at(0), -150.0);
        let ninety = (0..2000).find(|&t| at(t) > -135.0).unwrap();
        let tenth = (0..2000).find(|&t| at(t) > -15.0).unwrap();
        assert!((165..=190).contains(&(tenth - ninety)), "{ninety} {tenth}");
        let end = bounce_duration(-150.0, 0.0);
        assert!((440.0..=470.0).contains(&end), "{end}");
        assert!((0..2000).all(|t| at(t) <= 0.0 && at(t + 1) >= at(t)));
        let out = -2.0 * BOUNCE_SPEED;
        assert!((0..400).any(|t| bounce_at(-20.0, out, t as f64) < -25.0));
        assert!(bounce_duration(-20.0, out) > 400.0);
        let crossing = bounce_duration(-20.0, 2.0);
        assert!(crossing <= 11.0, "{crossing}");
        assert_eq!(bounce_at(-20.0, 2.0, 20.0), 0.0);
    }

    /// The fingers' speed is what AppKit's scrolling measures
    /// (`_NSScrollingConcurrentEventMonitor`'s `velocity` on macOS 26,
    /// tabulated by feeding it events 8.333 ms apart; points per second
    /// here): each event's own speed takes four fifths, its first sets it
    /// and turning the other way starts it over; events closer than 2 ms
    /// to the last one taken are left out, 200 ms or more after it starts
    /// it over from 0; resting fingers' events take it down a fifth at a
    /// time; an event counts along the axis it moves most along.
    #[test]
    fn the_fingers_speed_is_appkits() {
        const EVENT: f64 = 8.333;
        let close = |speed: f32, appkit: f64| {
            let got = f64::from(speed) * 1000.0;
            assert!((got - appkit).abs() < 0.05, "{got} vs {appkit}");
        };
        // 10 points an event, then each change of `tail` at its gap (ms).
        let run = |tail: &[(f64, f32, f32)]| {
            let mut g = GestureSpeed::began(0.0);
            let mut t = 0.0;
            for _ in 0..5 {
                t += EVENT;
                g.add(t, 0.0, 10.0);
            }
            close(g.get().y, 1200.05);
            tail.iter()
                .map(|&(dt, dx, dy)| {
                    t += dt;
                    g.add(t, dx, dy);
                    g.get()
                })
                .collect::<Vec<_>>()
        };
        let step = run(&[
            (EVENT, 0.0, 30.0),
            (EVENT, 0.0, 10.0),
            (EVENT, 0.0, 10.0),
            (EVENT, 0.0, 10.0),
        ]);
        for (got, appkit) in step.iter().zip([3120.12, 1584.06, 1276.85, 1215.41]) {
            close(got.y, appkit);
        }
        let uneven = run(&[
            (4.0, 0.0, 10.0),
            (12.0, 0.0, 10.0),
            (2.0, 0.0, 10.0),
            (EVENT, 0.0, 10.0),
        ]);
        for (got, appkit) in uneven.iter().zip([2240.01, 1114.67, 1114.67, 997.15]) {
            close(got.y, appkit);
        }
        close(run(&[(2.0, 0.0, 10.0)])[0].y, 1200.05);
        close(run(&[(2.01, 0.0, 10.0)])[0].y, 4220.1);
        close(run(&[(199.0, 0.0, 10.0)])[0].y, 280.2);
        let reset = run(&[(200.0, 0.0, 10.0), (EVENT, 0.0, 10.0), (EVENT, 0.0, 20.0)]);
        for (got, appkit) in reset.iter().zip([0.0, 1200.05, 2160.1]) {
            close(got.y, appkit);
        }
        close(run(&[(EVENT, 0.0, -10.0)])[0].y, -1200.05);
        let resting = run(&[(EVENT, 0.0, 0.0), (EVENT, 0.0, 0.0), (EVENT, 0.0, 0.0)]);
        for (got, appkit) in resting.iter().zip([240.01, 48.0, 9.6]) {
            close(got.y, appkit);
        }
        let across = run(&[(EVENT, 8.0, 7.0), (EVENT, 0.0, 10.0)]);
        close(across[0].x, 960.04);
        close(across[0].y, 240.01);
        close(across[1].x, 192.01);
        close(across[1].y, 1008.04);
        for (dx, dy) in [(7.0, 8.0), (8.0, 8.0)] {
            let along = run(&[(EVENT, dx, dy), (EVENT, 0.0, 10.0)]);
            close(along[0].x, 0.0);
            close(along[0].y, 1008.04);
            close(along[1].y, 1161.65);
        }
    }

    /// A glide is AppKit's glide calculator's
    /// (`_NSScrollingMomentumCatesCalculator` on macOS 26, tabulated): its
    /// length and distance at 1, 3 and 10 points per ms and where it is a
    /// third and half way through at 1.2345. Into an edge it leaves it at
    /// its speed there and springs back as the calculator does, from 100
    /// points short at 2 points per ms; a view that does not bounce stops
    /// at the edge.
    #[test]
    fn a_glide_is_appkits() {
        for (speed, ms, distance) in [
            (1.0, 630.0, 157.49),
            (3.0, 908.6, 681.42),
            (10.0, 1357.2, 3393.02),
        ] {
            assert!((glide_duration(speed) - ms).abs() < 0.1, "{speed}");
            assert!((glide_distance(speed) - distance).abs() < 0.01, "{speed}");
        }
        let end = glide_duration(1.2345);
        assert!((end - 675.79).abs() < 0.01, "{end}");
        assert!((glide_at(0.0, 1.2345, end / 3.0) - 167.367).abs() < 0.01);
        assert!((glide_at(0.0, 1.2345, end / 2.0) - 195.53).abs() < 0.01);
        assert!((glide_at(0.0, 1.2345, end) - 208.565).abs() < 0.01);
        assert_eq!(glide_at(0.0, 1.2345, 2.0 * end), glide_at(0.0, 1.2345, end));
        assert!((glide_time_to(2.0, 100.0) - 55.57).abs() < 0.01);
        assert!((glide_speed_at(2.0, 55.57) - 1.6087).abs() < 0.001);
        // Past the bottom edge of a 600-point view of 10,000 points.
        let glide = Motion::Glide {
            from: 9300.0,
            speed: 2.0,
        };
        for (t, past) in [
            (27.78, -47.2823),
            (105.6, 13.3495),
            (155.6, 14.2864),
            (255.6, 8.1849),
        ] {
            let (at, _) = coast(glide, t, 0.0, 9400.0, true);
            assert!((at - 9400.0 - past).abs() < 0.05, "{t}: {at}");
        }
        let (at, next) = coast(glide, 105.6, 0.0, 9400.0, true);
        assert!(matches!(next, Some(Motion::Spring { since, .. }) if (since - 55.57).abs() < 0.01));
        assert!(at > 9400.0);
        assert_eq!(coast(glide, 105.6, 0.0, 9400.0, false), (9400.0, None));
        let (at, next) = coast(glide, 2000.0, 0.0, 9400.0, true);
        assert_eq!((at, next), (9400.0, None));
        // Within the limits it comes to rest where the curve ends.
        let free = Motion::Glide {
            from: 1000.0,
            speed: -1.0,
        };
        assert_eq!(
            coast(free, 700.0, 0.0, 9400.0, true),
            (glide_at(1000.0, -1.0, 700.0), None)
        );
        assert!(coast(free, 300.0, 0.0, 9400.0, true).1.is_some());
    }

    /// Let go past an edge, a view moves on as AppKit's glide calculator
    /// takes it from there (tabulated, 50 points past the bottom edge of a
    /// view that ends at 9,400, or past the top): moving back in fast
    /// enough to glide past the edge it glides in, on the same curve as a
    /// flick; slower, at rest or moving out it springs back from where it
    /// is at that speed.
    #[test]
    fn letting_go_past_an_edge_is_appkits() {
        let follow = |m: Motion, appkit: &[(f64, f32)], edge: f32| {
            for &(t, past) in appkit {
                let (at, _) = coast(m, t, 0.0, 9400.0, true);
                assert!((at - edge - past).abs() < 0.05, "{t}: {at}");
            }
        };
        let fast_in = let_go(9450.0, 9400.0, -0.5);
        assert!(matches!(fast_in, Motion::Glide { .. }), "{fast_in:?}");
        follow(
            fast_in,
            &[
                (20.0, 40.58),
                (50.0, 28.51),
                (100.0, 13.10),
                (200.0, -4.40),
                (500.0, -12.50),
            ],
            9400.0,
        );
        let slow_in = let_go(9450.0, 9400.0, -0.3);
        assert!(matches!(slow_in, Motion::Spring { .. }), "{slow_in:?}");
        follow(
            slow_in,
            &[
                (20.0, 37.49),
                (50.0, 24.27),
                (100.0, 11.66),
                (200.0, 2.58),
                (300.0, 0.52),
            ],
            9400.0,
        );
        follow(
            let_go(9450.0, 9400.0, 0.8),
            &[
                (20.0, 42.80),
                (50.0, 33.40),
                (100.0, 21.43),
                (200.0, 8.18),
                (300.0, 2.93),
            ],
            9400.0,
        );
        follow(
            let_go(9450.0, 9400.0, 0.0),
            &[
                (20.0, 38.94),
                (50.0, 26.76),
                (100.0, 14.33),
                (200.0, 4.10),
                (300.0, 1.18),
            ],
            9400.0,
        );
        follow(
            let_go(-50.0, 0.0, 0.5),
            &[
                (20.0, -40.58),
                (50.0, -28.51),
                (100.0, -13.10),
                (200.0, 4.40),
                (400.0, 12.40),
            ],
            0.0,
        );
        assert_eq!(let_go(200.0, 200.0, 3.0), Motion::Still(200.0));
    }

    fn stops_of(s: &ScrollState, frame: (f32, f32)) -> Option<[(f32, f32); 4]> {
        let (start, end) = fade_edges(s, frame);
        fade_stops(start, end, if s.horizontal { frame.0 } else { frame.1 })
    }

    fn assert_stops(got: Option<[(f32, f32); 4]>, want: [(f32, f32); 4]) {
        let got = got.expect("a mask");
        for (g, w) in got.iter().zip(want.iter()) {
            assert!(
                (g.0 - w.0).abs() < 1e-5 && (g.1 - w.1).abs() < 1e-5,
                "{got:?} != {want:?}"
            );
        }
    }

    /// The mask fades the content at an edge with content beyond it, by
    /// the core's fades, over the viewport (insets count as content), and
    /// comes off where nothing fades.
    #[test]
    fn fading_edges_mask_the_content_past_each_edge() {
        let mut s = ScrollState::default();
        s.behavior.fading_edge = nsh_core::FadingEdge::both(Points(20.0));
        s.content = (100.0, 300.0);
        // At the top: the bottom alone.
        assert_stops(
            stops_of(&s, (100.0, 100.0)),
            [(1.0, 0.0), (1.0, 0.2), (1.0, 0.8), (0.0, 1.0)],
        );
        // Ten points down: the top half grown in.
        s.y = 10.0;
        assert_stops(
            stops_of(&s, (100.0, 100.0)),
            [(0.5, 0.0), (1.0, 0.2), (1.0, 0.8), (0.0, 1.0)],
        );
        // Near the end, with a bottom inset that counts as content: the
        // bottom fades out as the inset comes in, and is gone at the end.
        s.behavior.content_inset.bottom = Points(30.0);
        s.y = 220.0;
        assert_stops(
            stops_of(&s, (100.0, 100.0)),
            [(0.0, 0.0), (1.0, 0.2), (1.0, 0.8), (0.5, 1.0)],
        );
        s.y = 230.0;
        assert_stops(
            stops_of(&s, (100.0, 100.0)),
            [(0.0, 0.0), (1.0, 0.2), (1.0, 0.8), (1.0, 1.0)],
        );
        // Content that fits fades nowhere: no mask.
        s.content = (100.0, 50.0);
        s.behavior.content_inset.bottom = Points(0.0);
        s.y = 0.0;
        assert_eq!(stops_of(&s, (100.0, 100.0)), None);
        // No fading edge: none either.
        s.content = (100.0, 300.0);
        s.behavior.fading_edge = nsh_core::FadingEdge::default();
        assert_eq!(stops_of(&s, (100.0, 100.0)), None);
    }

    /// A horizontal view fades along its width; a mirrored one starts at
    /// the right, so its content lies past its left edge.
    #[test]
    fn horizontal_fading_edges_follow_the_mirroring() {
        let mut s = ScrollState {
            horizontal: true,
            content: (400.0, 50.0),
            ..ScrollState::default()
        };
        s.behavior.fading_edge = nsh_core::FadingEdge {
            start: Points(10.0),
            end: Points(40.0),
        };
        assert_stops(
            stops_of(&s, (200.0, 50.0)),
            [(1.0, 0.0), (1.0, 0.05), (1.0, 0.8), (0.0, 1.0)],
        );
        s.mirrored = true;
        assert_stops(
            stops_of(&s, (200.0, 50.0)),
            [(0.0, 0.0), (1.0, 0.05), (1.0, 0.8), (1.0, 1.0)],
        );
    }
}
