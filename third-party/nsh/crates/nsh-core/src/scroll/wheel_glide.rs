//! A mouse wheel's smooth scroll, as Chromium animates one
//! (`cc/animation/scroll_offset_animation_curve.cc`, `ScrollType::kMouseWheel`):
//! each step eases in and out (`cubic-bezier(0.42, 0, 0.58, 1)`) to its
//! target over 100–200 ms, shorter the farther it goes; a step during the
//! glide moves the target on by its delta and starts a new segment from
//! where the glide is, at the speed it has there, so a run of steps flows
//! into one motion instead of restarting each time. Without it every step
//! landed at once, a jump per event. Times are ms, offsets points.
//!
//! `smoothWheel` glides a scroll view's notches with it on every desktop:
//! the shared scroll views (Linux, Windows, GPUI: [`super::wheel_smooth`])
//! and macOS's own.
//!
//! `wheelMomentum` scrolls them with momentum instead ([`Glide::notch`]).
//! A notch moves part of its way at once and decays over the rest, so a
//! slow wheel follows the finger; the faster a run turns, the farther each
//! notch goes, and a fast run coasts on once it stops. The coast starts at
//! rest under what is left of the notches and takes over as they decay, so
//! the speed only falls after the last one. Both decays are closed forms:
//! what a run has left is one number however many notches it had. Speeds
//! and a run's length are in notches, not points: a notch is 10 points in
//! one view and 86 in another, and the wheel turns the same. A
//! high-resolution wheel sends a notch in parts ([`Notches`]), which count
//! once they add up to it.

use crate::geometry::{Point, Points, point};

/// An offset or a change of one (points).
#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct Offset {
    x: f32,
    y: f32,
}

impl Offset {
    fn lerp(self, to: Self, k: f32) -> Self {
        Self {
            x: self.x + (to.x - self.x) * k,
            y: self.y + (to.y - self.y) * k,
        }
    }
}

impl std::ops::Add for Offset {
    type Output = Self;

    fn add(self, o: Self) -> Self {
        Self {
            x: self.x + o.x,
            y: self.y + o.y,
        }
    }
}

impl std::ops::Sub for Offset {
    type Output = Self;

    fn sub(self, o: Self) -> Self {
        Self {
            x: self.x - o.x,
            y: self.y - o.y,
        }
    }
}

impl From<Point<Points>> for Offset {
    fn from(p: Point<Points>) -> Self {
        Self { x: p.x.0, y: p.y.0 }
    }
}

impl From<Offset> for Point<Points> {
    fn from(o: Offset) -> Self {
        point(Points(o.x), Points(o.y))
    }
}

/// One 60 Hz frame (ms): Chromium counts its durations in them.
const FRAME: f64 = 1000.0 / 60.0;
/// Chromium's `kInverseDelta*`: steps up to 120 points take 12 frames,
/// from 480 points 6, linearly between.
const RAMP_START: f64 = 120.0;
const RAMP_END: f64 = 480.0;
const MIN_FRAMES: f64 = 6.0;
const MAX_FRAMES: f64 = 12.0;
/// The ease-in-out curve's control points (`kEaseInOutControlPoints`).
const X1: f64 = 0.42;
const X2: f64 = 0.58;
const Y2: f64 = 1.0;
/// Chromium's `kEpsilon` (points, and seconds for durations).
const EPSILON: f64 = 0.01;

/// Notches farther apart than this (ms) are not one run.
const RUN_GAP: f64 = 170.0;
/// Parts of a notch add up to it from here (they are rounded).
const WHOLE: f64 = 0.999;
/// The shortest interval (ms) a notch's speed is measured over (a wheel
/// sends several at once), and the fastest speed (notches per second).
const MIN_INTERVAL: f64 = 8.0;
const MAX_SPEED: f64 = 150.0;
/// How much of the speed measured last a new one keeps.
const SPEED_KEPT: f64 = 0.55;
/// A run this long, faster than `COAST_FROM` (notches per second), coasts:
/// for `COAST_TIME` (s) at its speed, in full from `COAST_FULL`, and at most
/// `COAST_MAX` notches or `COAST_SHARE` of how far the run went.
const COAST_NOTCHES: u32 = 3;
const COAST_FROM: f64 = 15.0;
const COAST_FULL: f64 = 50.0;
const COAST_TIME: f64 = 0.09;
const COAST_MAX: f64 = 8.0;
const COAST_SHARE: f64 = 0.55;
/// The coast's time constant (ms): critically damped, from rest to rest.
const COAST_DECAY: f64 = 55.0;
/// What is left (points) when a glide with momentum comes to rest.
const REST: f64 = 0.25;

/// How a notch moves at a speed: how much of it at once, the time constant
/// (ms) the rest decays with, and how many times its length it goes.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Feel {
    at_once: f64,
    decay: f64,
    gain: f64,
}

/// [`Feel`]s by speed (notches per second), linearly between.
const FEELS: [(f64, Feel); 3] = [
    (
        0.0,
        Feel {
            at_once: 0.6,
            decay: 22.5,
            gain: 1.0,
        },
    ),
    (
        COAST_FROM,
        Feel {
            at_once: 0.5,
            decay: 30.0,
            gain: 1.0,
        },
    ),
    (
        COAST_FULL,
        Feel {
            at_once: 0.3,
            decay: 40.0,
            gain: 1.8,
        },
    ),
];

impl Feel {
    fn at(speed: f64) -> Self {
        let [slow, mid, fast] = FEELS;
        let (a, b) = if speed < mid.0 {
            (slow, mid)
        } else {
            (mid, fast)
        };
        let k = ((speed - a.0) / (b.0 - a.0)).clamp(0.0, 1.0);
        let mix = |a: f64, b: f64| a + (b - a) * k;
        Self {
            at_once: mix(a.1.at_once, b.1.at_once),
            decay: mix(a.1.decay, b.1.decay),
            gain: mix(a.1.gain, b.1.gain),
        }
    }
}

/// How far a wheel turned, as the system reported it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct Notches {
    /// How many notches, without a sign: a high-resolution wheel sends one
    /// in parts (1/8), a system that accelerates may send several at once.
    /// 0 when it is not known: one.
    pub count: f32,
    /// When it turned (ms), on any clock that only goes forward: the
    /// event's own time where the system has one, as events that waited for
    /// a busy main thread arrive together.
    pub time: f64,
}

impl Notches {
    /// `count` notches turned at `time` (ms).
    pub const fn new(count: f32, time: f64) -> Self {
        Self { count, time }
    }
}

/// A run of notches with momentum ([`Glide::notch`]), from its last one on.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Run {
    /// The way it goes along its axis: 1 or -1.
    sign: f64,
    /// The whole notches it had.
    notches: u32,
    /// What it turned since the last whole one, and when that was (or when
    /// the run began).
    part: f64,
    since: f64,
    /// When it turned last ([`Notches::time`]).
    time: f64,
    /// Its speed (notches per second), before `Feel::gain`.
    speed: f64,
    /// How many notches it went, after it.
    length: f64,
    /// How far (points) the last notch left to go: what decays with
    /// `decay`, and the coast.
    left: f64,
    decay: f64,
    coast: f64,
}

impl Run {
    /// A run that begins at `time`.
    fn new(sign: f64, time: f64) -> Self {
        Self {
            sign,
            notches: 0,
            part: 0.0,
            since: time,
            time,
            speed: 0.0,
            length: 0.0,
            left: 0.0,
            decay: 1.0,
            coast: 0.0,
        }
    }

    /// It turned on: its speed is measured from one whole notch to the
    /// next, so the parts of one never look like a fast run.
    fn turned(mut self, Notches { count, time }: Notches) -> Self {
        self.time = time;
        self.part += f64::from(count);
        if self.part < WHOLE {
            return self;
        }
        let interval = (time - self.since).max(MIN_INTERVAL);
        let speed = (self.part / interval * 1000.0).min(MAX_SPEED);
        self.speed = match self.notches {
            0 => 0.0,
            1 => speed,
            _ => self.speed * SPEED_KEPT + speed * (1.0 - SPEED_KEPT),
        };
        self.notches += 1;
        self.part = 0.0;
        self.since = time;
        self
    }

    /// What is left of the notches and of the coast `t` ms on.
    fn left_at(&self, t: f64) -> (f64, f64) {
        let x = t / COAST_DECAY;
        (
            self.left * (-t / self.decay).exp(),
            self.coast * (1.0 + x) * (-x).exp(),
        )
    }

    /// How much of the way it has gone `t` ms on (0..=1).
    fn progress(&self, t: f64) -> f64 {
        let all = self.left + self.coast;
        if all <= 0.0 {
            return 1.0;
        }
        let (left, coast) = self.left_at(t.max(0.0));
        1.0 - (left + coast) / all
    }

    /// How long until it rests: the first frame with less than [`REST`]
    /// left.
    fn duration(&self) -> f64 {
        let mut t = 0.0;
        loop {
            let (left, coast) = self.left_at(t);
            if left + coast < REST {
                return t;
            }
            t += FRAME;
        }
    }
}

/// The glide in flight. `target` is kept by the caller (the wheel phase's
/// `raw`), so a shift of the content moves it with the rest.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Glide {
    /// Where the current segment starts.
    initial: Offset,
    /// The curve's time origin (ms, the frames' clock).
    start: f64,
    /// When the current segment began, from `start`.
    retarget: f64,
    /// When it ends, from `start`.
    total: f64,
    /// The segment's first control point's y: 0, or what carries the
    /// previous segment's speed on.
    y1: f64,
    /// A run of notches with momentum, which goes on as it does instead of
    /// on the curve.
    run: Option<Run>,
}

/// The larger component, with its sign (`MaximumDimension`).
fn major(d: Offset) -> f64 {
    if d.x.abs() > d.y.abs() {
        d.x as f64
    } else {
        d.y as f64
    }
}

/// How long a segment of `delta` takes, less what it is late by
/// (`EaseInOutSegmentDuration`, `kInverseDelta`).
fn segment(delta: Offset, late: f64) -> f64 {
    let slope = (MIN_FRAMES - MAX_FRAMES) / (RAMP_END - RAMP_START);
    let offset = MAX_FRAMES - RAMP_START * slope;
    let frames = (offset + major(delta).abs() * slope).clamp(MIN_FRAMES, MAX_FRAMES);
    (frames * FRAME - late).max(0.0)
}

impl Glide {
    /// A glide from `initial` to `target` starting `now`: one frame in
    /// already, as Chromium starts it (`animation_start_offset`), so the
    /// first frame drawn has moved.
    pub fn new(initial: Point<Points>, target: Point<Points>, now: f64) -> Self {
        let (initial, target) = (Offset::from(initial), Offset::from(target));
        Self {
            initial,
            start: now - FRAME,
            retarget: 0.0,
            total: segment(target - initial, 0.0),
            y1: 0.0,
            run: None,
        }
    }

    /// A mouse wheel turned by `notches`, `delta` points, with momentum at
    /// `now`, on a view that shows `here`: the glide and its target. `last`
    /// is the glide the notches before it left, with its target: one the
    /// same way goes on from it, a turn drops what it had left. `stop` moves
    /// an offset by a delta as far as the view's edges let it.
    pub fn notch(
        last: Option<(Self, Point<Points>)>,
        here: Point<Points>,
        delta: Point<Points>,
        notches: Notches,
        now: f64,
        stop: impl Fn(Point<Points>, Point<Points>) -> Point<Points>,
    ) -> (Self, Point<Points>) {
        let delta = Offset::from(delta);
        let length = major(delta).abs();
        if length < EPSILON {
            return last.unwrap_or((Self::new(here, here, now), here));
        }
        let sign = major(delta).signum();
        // `d` points along the notch, and how far a move went along it
        let along = |d: f64| Offset {
            x: (f64::from(delta.x) * d / length) as f32,
            y: (f64::from(delta.y) * d / length) as f32,
        };
        let moved = |from: Offset, d: f64| -> (Offset, f64) {
            let to = Offset::from(stop(from.into(), along(d).into()));
            (to, major(to - from).abs())
        };
        let last = last.and_then(|(glide, target)| {
            let run = glide.run.filter(|run| run.sign == sign)?;
            Some((glide, run, Offset::from(target)))
        });
        // What the notches before left goes on; their coast does not.
        let (from, left) = match last {
            Some((glide, run, target)) if now < glide.end() => (
                glide.at(target, now),
                run.left_at((now - glide.start).max(0.0)).0,
            ),
            Some((.., target)) => (target, 0.0),
            None => (here.into(), 0.0),
        };
        // It moved, so it turned: a whole notch where none was told
        let notches = match notches {
            Notches { count, time } if count <= 0.0 => Notches::new(1.0, time),
            _ => notches,
        };
        let count = f64::from(notches.count);
        let mut run = match last {
            Some((_, run, _)) if (0.0..=RUN_GAP).contains(&(notches.time - run.time)) => run,
            _ => Run::new(sign, notches.time),
        }
        .turned(notches);
        let feel = Feel::at(run.speed);
        run.length += count * feel.gain;
        let step = length * feel.gain;
        let (arrives, reach) = moved(from, left + step);
        let at_once = (step * feel.at_once).min(reach);
        let coast = if run.notches >= COAST_NOTCHES && run.speed > COAST_FROM {
            let k = ((run.speed - COAST_FROM) / (COAST_FULL - COAST_FROM)).min(1.0);
            (run.speed * feel.gain * COAST_TIME * k)
                .min(COAST_MAX)
                .min(run.length * COAST_SHARE)
        } else {
            0.0
        };
        let (target, coast) = moved(arrives, coast * length / count);
        run.left = reach - at_once;
        run.decay = feel.decay;
        run.coast = coast;
        let glide = Self {
            initial: from + along(at_once),
            start: now,
            total: run.duration(),
            run: Some(run),
            ..Self::default()
        };
        (glide, target.into())
    }

    /// When it arrives (ms, the frames' clock).
    pub fn end(&self) -> f64 {
        self.start + self.total
    }

    /// Moved with the content by `d` (`ApplyAdjustment`).
    pub fn shifted(self, d: Point<Points>) -> Self {
        Self {
            initial: self.initial + d.into(),
            ..self
        }
    }

    fn curve(&self) -> Bezier {
        Bezier::new(X1, self.y1, X2, Y2)
    }

    /// Where it is at `now` on its way to `target` (`GetValue`).
    pub fn value(&self, target: Point<Points>, now: f64) -> Point<Points> {
        self.at(target.into(), now).into()
    }

    fn at(&self, target: Offset, now: f64) -> Offset {
        let duration = self.total - self.retarget;
        let t = now - self.start - self.retarget;
        if duration <= 0.0 || t >= duration {
            return target;
        }
        if t <= 0.0 {
            return self.initial;
        }
        if let Some(run) = &self.run {
            return self.initial.lerp(target, run.progress(t) as f32);
        }
        let p = self.curve().solve(t / duration);
        self.initial.lerp(target, p as f32)
    }

    /// Its speed at curve time `t` (points per second, `CalculateVelocity`).
    fn velocity(&self, target: Offset, t: f64) -> f64 {
        let duration = self.total - self.retarget;
        if duration <= 0.0 {
            return 0.0;
        }
        let slope = self.curve().velocity((t - self.retarget) / duration);
        slope * (major(target - self.initial) / (duration / 1000.0))
    }

    /// A step during the glide moved its target from `old` to `new` at
    /// `now` (`UpdateTarget`).
    pub fn retargeted(self, old: Point<Points>, new: Point<Points>, now: f64) -> Self {
        self.moved_on(old.into(), new.into(), now)
    }

    fn moved_on(mut self, old: Offset, new: Offset, now: f64) -> Self {
        if self.run.is_some() {
            // The view's wheel had momentum until now
            return Self::new(self.at(old, now).into(), new.into(), now);
        }
        let mut t = now - self.start;
        let late = (self.retarget - t).max(0.0);
        t = t.max(self.retarget);
        if major(old - new).abs() < EPSILON {
            return self;
        }
        let here = self.at(old, self.start + t);
        let delta = new - here;
        if major(delta).abs() < EPSILON {
            self.initial = here;
            self.retarget = t;
            self.total = t;
            return self;
        }
        let old_duration = self.total - self.retarget;
        if old_duration <= 0.0 {
            self.total = segment(delta, late);
            return self;
        }
        let velocity = self.velocity(old, t);
        // The speed it has bounds the new segment's length (less "rubber
        // band" when a fast glide gets a short step)
        let bound = if velocity.abs() < EPSILON {
            f64::INFINITY
        } else {
            let b = major(delta) / velocity * 2.5 * 1000.0;
            if b < 0.0 { f64::INFINITY } else { b }
        };
        let duration = segment(delta, late).min(bound);
        if duration / 1000.0 < EPSILON {
            self.total = t;
            return self;
        }
        // The new segment starts at the speed the old one had there
        let slope = (velocity * (duration / 1000.0) / major(delta)).clamp(-1000.0, 1000.0);
        self.y1 = X1 * slope;
        self.initial = here;
        self.retarget = t;
        self.total = t + duration;
        self
    }
}

/// A cubic Bézier timing function from (0, 0) to (1, 1) (`gfx::CubicBezier`).
struct Bezier {
    ax: f64,
    bx: f64,
    cx: f64,
    ay: f64,
    by: f64,
    cy: f64,
}

impl Bezier {
    fn new(x1: f64, y1: f64, x2: f64, y2: f64) -> Self {
        let cx = 3.0 * x1;
        let bx = 3.0 * (x2 - x1) - cx;
        let cy = 3.0 * y1;
        let by = 3.0 * (y2 - y1) - cy;
        Self {
            ax: 1.0 - cx - bx,
            bx,
            cx,
            ay: 1.0 - cy - by,
            by,
            cy,
        }
    }

    fn x(&self, t: f64) -> f64 {
        ((self.ax * t + self.bx) * t + self.cx) * t
    }

    fn y(&self, t: f64) -> f64 {
        ((self.ay * t + self.by) * t + self.cy) * t
    }

    fn dx(&self, t: f64) -> f64 {
        (3.0 * self.ax * t + 2.0 * self.bx) * t + self.cx
    }

    fn dy(&self, t: f64) -> f64 {
        (3.0 * self.ay * t + 2.0 * self.by) * t + self.cy
    }

    /// The curve's parameter where its x is `x`: Newton, then bisection.
    fn t_for(&self, x: f64) -> f64 {
        let mut t = x;
        for _ in 0..8 {
            let err = self.x(t) - x;
            if err.abs() < 1e-7 {
                return t;
            }
            let d = self.dx(t);
            if d.abs() < 1e-6 {
                break;
            }
            t -= err / d;
        }
        let (mut lo, mut hi) = (0.0, 1.0);
        t = x;
        while lo < hi {
            let v = self.x(t);
            if (v - x).abs() < 1e-7 {
                return t;
            }
            if x > v {
                lo = t
            } else {
                hi = t
            }
            t = (hi - lo) / 2.0 + lo;
            if hi - lo < 1e-9 {
                break;
            }
        }
        t
    }

    /// Progress at time fraction `x`.
    fn solve(&self, x: f64) -> f64 {
        self.y(self.t_for(x.clamp(0.0, 1.0)))
    }

    /// The curve's slope (progress per time fraction) at `x`.
    fn velocity(&self, x: f64) -> f64 {
        let t = self.t_for(x.clamp(0.0, 1.0));
        let dx = self.dx(t);
        if dx.abs() < 1e-9 {
            0.0
        } else {
            self.dy(t) / dx
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn y(v: f32) -> Offset {
        Offset { x: 0.0, y: v }
    }

    #[test]
    fn durations_follow_the_step() {
        let d = |v: f32| segment(y(v), 0.0);
        assert!((d(40.0) - 200.0).abs() < 0.01);
        assert!((d(300.0) - 150.0).abs() < 0.01);
        assert!((d(1000.0) - 100.0).abs() < 0.01);
    }

    #[test]
    fn eases_in_and_out_and_arrives() {
        let to = y(100.0);
        let g = Glide::new(Offset::default().into(), to.into(), 0.0);
        assert_eq!(g.at(to, -FRAME), Offset::default());
        let mid = g.at(to, g.start + g.total / 2.0).y;
        assert!((mid - 50.0).abs() < 0.5);
        assert_eq!(g.at(to, g.end()), to);
    }

    #[test]
    fn a_step_mid_glide_keeps_its_speed() {
        let (a, b) = (y(100.0), y(200.0));
        let g = Glide::new(Offset::default().into(), a.into(), 0.0);
        let now = g.start + g.total / 2.0;
        let before = g.velocity(a, now - g.start);
        let h = g.moved_on(a, b, now);
        assert!((h.at(b, now).y - g.at(a, now).y).abs() < 0.01);
        let after = h.velocity(b, now - h.start);
        assert!((after - before).abs() / before < 0.02, "{before} {after}");
        assert_eq!(h.at(b, h.end()), b);
    }

    /// Notches of `d` points at `times` in a view `0..=max` long from
    /// `start`, each as if every frame between had drawn.
    fn turned(start: f32, max: f32, notches: &[(f64, f32)]) -> (Glide, Offset) {
        let events: Vec<_> = notches
            .iter()
            .map(|&(time, d)| (time, Notches::new(1.0, time), d))
            .collect();
        handled(start, max, &events)
    }

    /// The same for events handled at a time (ms) other than their own, or
    /// of a part of a notch.
    fn handled(start: f32, max: f32, events: &[(f64, Notches, f32)]) -> (Glide, Offset) {
        let mut last = None;
        let mut here = y(start);
        for &(now, notches, d) in events {
            if let Some((g, to)) = last {
                here = Glide::at(&g, Offset::from(to), now);
            }
            let stop = |p, d: Point<Points>| {
                let to = Offset::from(p) + d.into();
                y(to.y.clamp(0.0, max)).into()
            };
            last = Some(Glide::notch(
                last,
                here.into(),
                y(d).into(),
                notches,
                now,
                stop,
            ));
        }
        let (g, to) = last.unwrap();
        (g, to.into())
    }

    fn run(count: usize, interval: f64, d: f32) -> Vec<(f64, f32)> {
        (0..count).map(|i| (i as f64 * interval, d)).collect()
    }

    /// [`run`] of a high-resolution wheel: each notch of `d` points in eight
    /// parts, `gap` ms apart.
    fn split(count: usize, interval: f64, d: f32, gap: f64) -> Vec<(f64, Notches, f32)> {
        (0..count * 8)
            .map(|i| {
                let time = (i / 8) as f64 * interval + (i % 8) as f64 * gap;
                (time, Notches::new(0.125, time), d / 8.0)
            })
            .collect()
    }

    #[test]
    fn a_notch_with_momentum_moves_at_once_and_goes_its_length() {
        let (g, to) = turned(1000.0, 5000.0, &[(0.0, 20.0)]);
        assert_eq!(to, y(1020.0));
        assert!((g.at(to, 0.0).y - 1012.0).abs() < 0.01);
        assert!(g.at(to, FRAME).y > 1015.0);
        assert!(g.end() < 110.0, "{}", g.end());
        assert_eq!(g.at(to, g.end()), to);
    }

    #[test]
    fn slow_notches_with_momentum_go_line_by_line() {
        // No gain and no coast: ten lines are ten lines, however long.
        for d in [10.0, 20.0, 48.0, 86.2, 120.0] {
            for interval in [90.0, 100.0, 125.0, 160.0] {
                let (_, to) = turned(0.0, 5000.0, &run(10, interval, d));
                assert!((to.y - 10.0 * d).abs() < 0.05, "{d} {interval} {to:?}");
            }
        }
    }

    #[test]
    fn a_run_goes_as_many_lines_whatever_their_length() {
        for interval in [22.0, 30.0, 50.0] {
            let lines = |d: f32| {
                let (g, to) = turned(0.0, 50_000.0, &run(10, interval, d));
                let stop = 9.0 * interval;
                (to.y / d, g.at(to, stop).y / d)
            };
            let (all, stopped) = lines(20.0);
            assert!(all > 10.5, "{interval} {all}");
            for d in [10.0, 40.0, 86.2] {
                let (a, s) = lines(d);
                assert!((a - all).abs() < 0.01, "{interval} {d}: {a} {all}");
                assert!((s - stopped).abs() < 0.01, "{interval} {d}: {s} {stopped}");
            }
        }
    }

    #[test]
    fn the_parts_of_a_notch_add_up_to_it() {
        for d in [20.0, 86.2] {
            // One notch, its parts as close as a wheel sends them
            for gap in [0.0, 4.0, 8.0, 15.0] {
                let (_, to) = handled(0.0, 5000.0, &split(1, 0.0, d, gap));
                assert!((to.y - d).abs() < 0.01, "{d} {gap} {to:?}");
            }
            // A slow run is as long as its notches
            for (interval, gap) in [(125.0, 4.0), (125.0, 15.0), (100.0, 12.5)] {
                let (_, to) = handled(0.0, 5000.0, &split(10, interval, d, gap));
                assert!((to.y - 10.0 * d).abs() < 0.05, "{d} {interval} {to:?}");
            }
            // A fast one goes nearly as far as whole notches do: a part
            // moves at the speed of the notch before
            let (_, whole) = turned(0.0, 50_000.0, &run(10, 24.0, d));
            let (_, parts) = handled(0.0, 50_000.0, &split(10, 24.0, d, 3.0));
            let share = parts.y / whole.y;
            assert!((0.85..=1.0).contains(&share), "{d} {share}");
        }
    }

    #[test]
    fn slow_notches_handled_together_are_not_a_fast_run() {
        // The main thread was busy: three notches, 100 ms apart, at once.
        let late = |i: usize| {
            let time = i as f64 * 100.0;
            (1000.0, Notches::new(1.0, time), 20.0)
        };
        let (_, to) = handled(0.0, 5000.0, &[late(0), late(1), late(2)]);
        assert!((to.y - 60.0).abs() < 0.01, "{to:?}");
    }

    #[test]
    fn a_fast_run_goes_farther_and_coasts() {
        let notches = run(10, 22.0, 20.0);
        let stop = notches.last().unwrap().0;
        let (g, to) = turned(0.0, 5000.0, &notches);
        assert!(to.y > 400.0, "{to:?}");
        let coast = to.y - g.at(to, stop).y;
        assert!((100.0..250.0).contains(&coast), "{coast}");
        // Most of it is over soon.
        assert!(to.y - g.at(to, stop + 250.0).y < coast * 0.06);
        assert!(g.end() - stop < 600.0, "{}", g.end() - stop);
    }

    #[test]
    fn the_speed_only_falls_after_a_run() {
        for (interval, d) in [(16.0, 100.0), (22.0, 20.0), (40.0, 40.0), (70.0, 60.0)] {
            let notches = run(10, interval, d);
            let stop = notches.last().unwrap().0;
            let (g, to) = turned(0.0, 50_000.0, &notches);
            let mut before = f32::INFINITY;
            let mut now = stop;
            while now + FRAME < g.end() {
                let step = g.at(to, now + FRAME).y - g.at(to, now).y;
                assert!(step >= 0.0 && step <= before + 0.05, "{interval} {now}");
                before = step;
                now += FRAME;
            }
        }
    }

    #[test]
    fn a_turn_drops_the_momentum() {
        let mut notches = run(10, 22.0, 20.0);
        let (g, to) = turned(0.0, 5000.0, &notches);
        let turn = notches.last().unwrap().0 + 60.0;
        let here = g.at(to, turn).y;
        notches.push((turn, -20.0));
        let (g, to) = turned(0.0, 5000.0, &notches);
        assert!((to.y - (here - 20.0)).abs() < 0.01);
        assert!((g.at(to, turn).y - (here - 12.0)).abs() < 0.01);
    }

    #[test]
    fn a_pause_starts_a_new_run() {
        let mut notches = run(10, 22.0, 20.0);
        let next = notches.last().unwrap().0 + RUN_GAP + 10.0;
        let (g, to) = turned(0.0, 5000.0, &notches);
        let here = g.at(to, next).y;
        notches.push((next, 20.0));
        let (_, to) = turned(0.0, 5000.0, &notches);
        // The coast stops there; what little the run had left does not.
        assert!((to.y - (here + 20.0)).abs() < 1.0, "{to:?} {here}");
    }

    #[test]
    fn momentum_stops_at_an_edge() {
        let notches = run(10, 22.0, 20.0);
        let (g, to) = turned(0.0, 260.0, &notches);
        assert_eq!(to, y(260.0));
        let mut now = notches.last().unwrap().0;
        while now < g.end() + 100.0 {
            assert!(g.at(to, now).y <= 260.0);
            now += FRAME;
        }
        // Nothing is owed past it: back moves at once.
        let mut back = notches.clone();
        back.push((900.0, -20.0));
        let (g, to) = turned(0.0, 260.0, &back);
        assert_eq!(to, y(240.0));
        assert!((g.at(to, 900.0).y - 248.0).abs() < 0.01);
    }
}
