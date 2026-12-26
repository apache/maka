//! The speed a layer's property moves at on a spring, for the spring that
//! interrupts it to start with: a panel sent back halfway slows down and
//! turns instead of stopping dead.
//!
//! Core Animation has one starting speed per animation
//! (`CASpringAnimation.initialVelocity`), the part of its way it covers per
//! second. So the speed is taken along the new way: all of it when the
//! property goes back or on along the line it moved on, else the part that
//! points at the new target.

use std::{ffi::c_void, ptr::NonNull};

use objc2::{msg_send, runtime::AnyObject, sel};
use objc2_core_foundation::{CFType, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGPath};
use objc2_foundation::{NSNumber, NSObjectProtocol, NSString, NSValue};
use objc2_quartz_core::{
    CACurrentMediaTime, CALayer, CAMediaTiming, CASpringAnimation, CATransform3D,
};

/// The `initialVelocity` with which a spring takes `layer`'s `key` on from
/// `from`, the value on screen, to `to`: 0, from rest, unless a spring from
/// one value to another moves it now.
pub(crate) fn carried(layer: &CALayer, key: &NSString, from: &AnyObject, to: &AnyObject) -> f64 {
    // SAFETY: a plain getter.
    let Some(old) = unsafe { layer.animationForKey(key) }
        .and_then(|a| a.downcast::<CASpringAnimation>().ok())
        .filter(|a| !a.isAdditive())
    else {
        return 0.0;
    };
    let now = layer.convertTime_fromLayer(CACurrentMediaTime(), None);
    speed_along(&old, now, from, to).unwrap_or(0.0)
}

/// How much of the way from `from` to `to` per second `old`, which shows
/// `from` at `now` (its layer's time), moves.
fn speed_along(old: &CASpringAnimation, now: f64, from: &AnyObject, to: &AnyObject) -> Option<f64> {
    let (start, end) = (old.fromValue()?, old.toValue()?);
    // Core Animation dates an animation when it commits it: one of this
    // very transaction has not moved yet.
    let begin = old.beginTime();
    let elapsed = if begin == 0.0 {
        0.0
    } else {
        (now - begin) * f64::from(old.speed())
    };
    if elapsed < 0.0 || elapsed >= old.duration() {
        return None;
    }
    let stiffness = old.stiffness() / old.mass();
    let mut damping = old.damping() / old.mass();
    if !allows_overdamping(old) {
        damping = damping.min(2.0 * stiffness.sqrt());
    }
    let rate = rate(stiffness, damping, old.initialVelocity(), elapsed);
    let (old_way, new_way) = (way(&start, &end, Some(from))?, way(from, to, None)?);
    if old_way.len() != new_way.len() {
        return None;
    }
    // A path's box says little about its points once it hardly moves.
    if foundation(to).downcast_ref::<CGPath>().is_some()
        && new_way.iter().all(|(_, d)| d.abs() < 1.0)
    {
        return None;
    }
    let speed = rate * along(&old_way, &new_way);
    speed.is_finite().then_some(speed)
}

/// Whether `spring` is slower than a critically damped one when its damping
/// says so: from iOS 17, and off unless asked for.
fn allows_overdamping(spring: &CASpringAnimation) -> bool {
    // SAFETY: a plain getter, where there is one.
    spring.respondsToSelector(sel!(allowsOverdamping))
        && unsafe { msg_send![spring, allowsOverdamping] }
}

/// How many of `new` make up what of `old` points along it. The numbers of
/// a unit ([`Unit`]) weigh by how far they go, so that a point left to move
/// does not count as a radian to turn.
fn along(old: &[(Unit, f64)], new: &[(Unit, f64)]) -> f64 {
    let dot = |a: &[(Unit, f64)], b: &[(Unit, f64)], unit: Unit| {
        let of_unit = a.iter().zip(b).filter(|((u, _), _)| *u == unit);
        of_unit.map(|((_, a), (_, b))| a * b).sum::<f64>()
    };
    let (mut shared, mut whole) = (0.0, 0.0);
    for unit in [Unit::Length, Unit::Factor, Unit::Turn] {
        let (o, n) = (dot(old, old, unit), dot(new, new, unit));
        // What nobody sees move (a rounding error) does not count.
        let least = if unit == Unit::Length { 1e-2 } else { 1e-4 };
        let weight = 1.0 / (o.max(n) + least * least);
        shared += weight * dot(old, new, unit);
        whole += weight * n;
    }
    shared / whole
}

/// What a number of a [`way`] counts.
#[derive(Clone, Copy, PartialEq)]
enum Unit {
    /// Points, or whatever a value of one kind counts.
    Length,
    /// Scales and skews.
    Factor,
    /// Radians.
    Turn,
}

/// How fast (in ways per second) a spring moves `t` seconds after it left
/// at `v0`: `x'' = stiffness (1 - x) - damping x'`, both per unit of mass.
fn rate(stiffness: f64, damping: f64, v0: f64, t: f64) -> f64 {
    let (decay, disc) = (damping / 2.0, stiffness - damping * damping / 4.0);
    let root = disc.abs().sqrt();
    // `carry`: how far a unit of starting speed has moved it; `slope`: how
    // fast that changes. A step from rest moves at `stiffness * carry`.
    let (carry, slope) = if root * t < 1e-4 {
        let e = (-decay * t).exp();
        (t * e, (1.0 - decay * t) * e)
    } else if disc > 0.0 {
        let (e, (sin, cos)) = ((-decay * t).exp(), (root * t).sin_cos());
        (e * sin / root, e * (cos - decay / root * sin))
    } else {
        let (slow, fast) = (decay - root, decay + root);
        let (s, f) = ((-slow * t).exp(), (-fast * t).exp());
        ((s - f) / (2.0 * root), (fast * f - slow * s) / (2.0 * root))
    };
    stiffness * carry + v0 * slope
}

/// The numbers that take `from` to `to`, in a fixed order; `None` for
/// values that do not interpolate. `shown`, a value on the way, tells which
/// way round a half turn goes.
fn way(from: &AnyObject, to: &AnyObject, shown: Option<&AnyObject>) -> Option<Vec<(Unit, f64)>> {
    if let (Some(a), Some(b)) = (transform(from), transform(to)) {
        return turn_way(&a, &b, shown.and_then(transform).as_ref());
    }
    let (a, b) = (numbers(from)?, numbers(to)?);
    let ways = a.iter().zip(&b).map(|(a, b)| (Unit::Length, b - a));
    (a.len() == b.len()).then(|| ways.collect())
}

/// The numbers of a number, point, size, rectangle, color or path
/// (its box).
fn numbers(value: &AnyObject) -> Option<Vec<f64>> {
    if let Some(n) = value.downcast_ref::<NSNumber>() {
        return Some(vec![n.as_f64()]);
    }
    if value.downcast_ref::<NSValue>().is_some() {
        if let Some(p) = structure::<CGPoint>(value, b"{CGPoint=") {
            return Some(vec![p.x, p.y]);
        }
        if let Some(s) = structure::<CGSize>(value, b"{CGSize=") {
            return Some(vec![s.width, s.height]);
        }
        let r = structure::<CGRect>(value, b"{CGRect=")?;
        return Some(vec![r.origin.x, r.origin.y, r.size.width, r.size.height]);
    }
    let value = foundation(value);
    if let Some(color) = value.downcast_ref::<CGColor>() {
        let (n, parts) = (
            CGColor::number_of_components(Some(color)),
            CGColor::components(Some(color)),
        );
        if parts.is_null() {
            return None;
        }
        // SAFETY: a color has as many components as it says.
        return Some(unsafe { std::slice::from_raw_parts(parts, n) }.to_vec());
    }
    value.downcast_ref::<CGPath>().map(outline)
}

/// `value` as a Core Foundation object, to ask for its type.
fn foundation(value: &AnyObject) -> &CFType {
    // SAFETY: every Objective-C object answers `CFGetTypeID`; Core
    // Animation's colors and paths are Core Foundation's own.
    unsafe { &*std::ptr::from_ref(value).cast() }
}

/// The struct `T` in `value`, an `NSValue` of the type whose encoding starts
/// with `encoding`.
fn structure<T: Copy>(value: &AnyObject, encoding: &[u8]) -> Option<T> {
    let value = value.downcast_ref::<NSValue>()?;
    // SAFETY: a C string that lives as long as the value.
    let of = unsafe { std::ffi::CStr::from_ptr(value.objCType().as_ptr()) };
    if !of.to_bytes().starts_with(encoding) {
        return None;
    }
    let mut out = std::mem::MaybeUninit::<T>::uninit();
    // SAFETY: the value holds a `T`, which its encoding says.
    unsafe {
        value.getValue_size(
            NonNull::new_unchecked(out.as_mut_ptr().cast::<c_void>()),
            size_of::<T>(),
        );
        Some(out.assume_init())
    }
}

fn transform(value: &AnyObject) -> Option<CATransform3D> {
    structure(value, b"{CATransform3D=")
}

/// The box around `path`. Not its points: what Core Animation shows on the
/// way need not be made of the elements of the path it was given, and the
/// paths NSH animates (shadows, masks) move with a size.
fn outline(path: &CGPath) -> Vec<f64> {
    let r = CGPath::path_bounding_box(Some(path));
    vec![r.origin.x, r.origin.y, r.size.width, r.size.height]
}

/// A transform as Core Animation interpolates it: moved, scaled and skewed
/// by numbers, and turned around one axis. (A perspective alone counts as
/// no way.)
struct Parts {
    translation: [f64; 3],
    /// Scales and skews.
    factors: [f64; 6],
    mirrored: bool,
    /// The turn, a unit quaternion (x, y, z, w).
    turn: [f64; 4],
}

fn parts(m: &CATransform3D) -> Parts {
    type V = [f64; 3];
    let dot = |a: V, b: V| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let less = |a: V, b: V, k: f64| [a[0] - k * b[0], a[1] - k * b[1], a[2] - k * b[2]];
    let unit = |a: V| {
        let n = dot(a, a).sqrt();
        (if n > 0.0 { a.map(|v| v / n) } else { a }, n)
    };
    let (x, y, z) = (
        [m.m11, m.m12, m.m13],
        [m.m21, m.m22, m.m23],
        [m.m31, m.m32, m.m33],
    );
    let (mut x, mut sx) = unit(x);
    let xy = dot(x, y);
    let (y, sy) = unit(less(y, x, xy));
    let (xz, yz) = (dot(x, z), dot(y, z));
    let (z, sz) = unit(less(less(z, x, xz), y, yz));
    // A mirrored one is a turn of a negative scale.
    let cross = [
        y[1] * z[2] - y[2] * z[1],
        y[2] * z[0] - y[0] * z[2],
        y[0] * z[1] - y[1] * z[0],
    ];
    let mirrored = dot(x, cross) < 0.0;
    if mirrored {
        (x, sx) = (x.map(|v| -v), -sx);
    }
    // From the rows of the rotation: the largest part first, so that none
    // divides by almost 0.
    let (t, r) = (x[0] + y[1] + z[2], [x, y, z]);
    let turn = if t > 0.0 {
        let s = (t + 1.0).sqrt() * 2.0;
        [
            (y[2] - z[1]) / s,
            (z[0] - x[2]) / s,
            (x[1] - y[0]) / s,
            s / 4.0,
        ]
    } else {
        let i = (0..3)
            .max_by(|&a, &b| r[a][a].total_cmp(&r[b][b]))
            .unwrap_or(0);
        let (j, k) = ((i + 1) % 3, (i + 2) % 3);
        let s = (1.0 + r[i][i] - r[j][j] - r[k][k]).max(1e-12).sqrt() * 2.0;
        let mut q = [0.0; 4];
        q[i] = s / 4.0;
        q[j] = (r[i][j] + r[j][i]) / s;
        q[k] = (r[i][k] + r[k][i]) / s;
        q[3] = (r[j][k] - r[k][j]) / s;
        q
    };
    Parts {
        translation: [m.m41, m.m42, m.m43],
        factors: [sx, sy, sz, xy, xz, yz],
        mirrored,
        turn,
    }
}

/// The turn from `a` to `b` the short way: its axis, as long as its angle.
fn turned(a: [f64; 4], b: [f64; 4]) -> [f64; 3] {
    let ([ax, ay, az, aw], [bx, by, bz, bw]) = (a, b);
    // a⁻¹ b.
    let q = [
        aw * bx - ax * bw - ay * bz + az * by,
        aw * by - ay * bw - az * bx + ax * bz,
        aw * bz - az * bw - ax * by + ay * bx,
        aw * bw + ax * bx + ay * by + az * bz,
    ];
    let sin = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2]).sqrt();
    if sin < 1e-12 {
        return [0.0; 3];
    }
    let (sign, w) = if q[3] < 0.0 {
        (-1.0, -q[3])
    } else {
        (1.0, q[3])
    };
    let k = sign * 2.0 * sin.atan2(w) / sin;
    [q[0] * k, q[1] * k, q[2] * k]
}

/// [`way`] of transforms. The numbers of a turn are its axis times its
/// angle, seen from where it starts: a turn back is the negative of it.
/// `None` into a mirror image, which has no one way.
fn turn_way(
    a: &CATransform3D,
    b: &CATransform3D,
    shown: Option<&CATransform3D>,
) -> Option<Vec<(Unit, f64)>> {
    let (from, to) = (parts(a), parts(b));
    if from.mirrored != to.mirrored {
        return None;
    }
    let mut turn = turned(from.turn, to.turn);
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    // Half a turn is as short either way: it goes the way it has gone.
    if dot(turn, turn).sqrt() > 3.1
        && let Some(shown) = shown
        && dot(turn, turned(from.turn, parts(shown).turn)) < 0.0
    {
        turn = turn.map(|v| -v);
    }
    let lengths = from.translation.iter().zip(&to.translation);
    let factors = from.factors.iter().zip(&to.factors);
    Some(
        lengths
            .map(|(a, b)| (Unit::Length, b - a))
            .chain(factors.map(|(a, b)| (Unit::Factor, b - a)))
            .chain(turn.map(|v| (Unit::Turn, v)))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use nsh_core::{Transition, TransitionProps, element::Spring};
    use objc2::{MainThreadMarker, rc::Retained};
    use objc2_core_graphics::CGMutablePath;
    use objc2_foundation::ns_string;
    use objc2_quartz_core::CATransaction;
    use objc2_ui_kit::{NSValueUIGeometryExtensions, UIView};

    use super::*;
    use crate::test_tree::TestTree;

    const STIFFNESS: f64 = 503.5;

    fn number(v: f64) -> Retained<AnyObject> {
        Retained::into_super(Retained::into_super(NSNumber::new_f64(v))).into()
    }

    fn moved(x: f64, angle: f64) -> CATransform3D {
        let mut m = CATransform3D::new_rotation(angle, 0.0, 1.0, 0.0);
        m.m41 = x;
        m
    }

    fn matrix(m: CATransform3D) -> Retained<AnyObject> {
        let layer = CALayer::new();
        layer.setTransform(m);
        crate::interaction::value(&layer, ns_string!("transform")).expect("a transform")
    }

    fn spring(damping: f64, from: &AnyObject, to: &AnyObject) -> Retained<CASpringAnimation> {
        let a = CASpringAnimation::new();
        a.setStiffness(STIFFNESS);
        a.setDamping(damping);
        a.setDuration(5.0);
        // SAFETY: values of the property the test animates.
        unsafe {
            a.setFromValue(Some(from));
            a.setToValue(Some(to));
        }
        a.setBeginTime(100.0);
        a
    }

    /// The closed form against the equation stepped in a microsecond each:
    /// bouncing, critically damped and slow springs, from rest and not.
    #[test]
    fn the_speed_is_the_equations() {
        for damping in [8.0, 30.0, 2.0 * STIFFNESS.sqrt(), 90.0] {
            for v0 in [0.0, 6.0, -9.0] {
                let (mut x, mut v) = (0.0, v0);
                for step in 0..300_000 {
                    if step % 50_000 == 0 {
                        let got = rate(STIFFNESS, damping, v0, step as f64 * 1e-6);
                        assert!(
                            (got - v).abs() < 1e-2,
                            "{damping} {v0} {step}: {got}, not {v}"
                        );
                    }
                    v += (STIFFNESS * (1.0 - x) - damping * v) * 1e-6;
                    x += v * 1e-6;
                }
            }
        }
    }

    /// Sent back a third of the way, it covers its new way backwards, three
    /// times as fast in ways; on to twice as far, forwards.
    #[test]
    fn the_speed_is_in_new_ways() {
        let old = spring(40.0, &number(0.0), &number(300.0));
        let speed = rate(STIFFNESS, 40.0, 0.0, 0.05) * 300.0;
        assert!(speed > 1000.0);
        for (to, way) in [(0.0, -100.0), (700.0, 600.0)] {
            let v = speed_along(&old, 100.05, &number(100.0), &number(to)).expect("moving");
            assert!((v - speed / way).abs() < 1e-6, "{to}: {v}");
        }
        // Waiting out its delay, ended, or already where it goes.
        assert_eq!(speed_along(&old, 99.0, &number(0.0), &number(9.0)), None);
        assert_eq!(speed_along(&old, 105.0, &number(300.0), &number(0.0)), None);
        assert_eq!(speed_along(&old, 100.05, &number(9.0), &number(9.0)), None);
    }

    /// A turn past a right angle goes back at the speed it came, in 3D too.
    #[test]
    fn a_turn_keeps_its_speed() {
        for end in [1.0, 2.9, std::f64::consts::PI] {
            let old = spring(40.0, &matrix(moved(0.0, 0.0)), &matrix(moved(0.0, end)));
            let shown = matrix(moved(0.0, end * 0.7));
            let v = speed_along(&old, 100.05, &shown, &matrix(moved(0.0, 0.0))).expect("moving");
            let expected = -rate(STIFFNESS, 40.0, 0.0, 0.05) / 0.7;
            assert!((v - expected).abs() < 1e-3, "{end}: {v}, not {expected}");
        }
    }

    /// Sent off across its way, only what points at the new target goes on.
    #[test]
    fn a_corner_keeps_the_speed_towards_the_target() {
        let point = |x, y| -> Retained<AnyObject> {
            // SAFETY: a plain constructor.
            let value = unsafe { NSValue::valueWithCGPoint(CGPoint::new(x, y)) };
            Retained::into_super(Retained::into_super(value))
        };
        let old = spring(40.0, &point(0.0, 0.0), &point(200.0, 0.0));
        let v = speed_along(&old, 100.05, &point(100.0, 0.0), &point(100.0, 90.0));
        assert_eq!(v, Some(0.0));
    }

    /// A point and a half left to move and a quarter turn to make: the speed
    /// it moved at does not become a spin.
    #[test]
    fn points_do_not_turn_into_radians() {
        let old = spring(40.0, &matrix(moved(0.0, 0.0)), &matrix(moved(300.0, 0.0)));
        let v = speed_along(
            &old,
            100.05,
            &matrix(moved(98.0, 0.0)),
            &matrix(moved(99.6, 1.57)),
        );
        assert!(v.is_some_and(|v| v.abs() < 0.1), "{v:?}");
    }

    /// Core Animation draws a spring damped past critical as a critical one.
    #[test]
    fn an_overdamped_spring_is_critical() {
        let speed = |damping| {
            let old = spring(damping, &number(0.0), &number(300.0));
            speed_along(&old, 100.05, &number(100.0), &number(0.0)).expect("moving")
        };
        assert!((speed(90.0) - speed(2.0 * STIFFNESS.sqrt())).abs() < 1e-6);
    }

    #[test]
    fn a_path_keeps_its_speed() {
        let value = |path: &CGMutablePath| {
            let layer = CALayer::new();
            layer.setShadowPath(Some(path));
            crate::interaction::value(&layer, ns_string!("shadowPath")).expect("a path")
        };
        let rect = |w: f64| {
            let path = CGMutablePath::new();
            let r = CGRect::new(CGPoint::ZERO, CGSize::new(w, 10.0));
            // SAFETY: a valid path and a null transform.
            unsafe { CGMutablePath::add_rect(Some(&path), std::ptr::null(), r) };
            value(&path)
        };
        // The same shape of other elements, as on screen midway.
        let shown = {
            let (path, m) = (CGMutablePath::new(), std::ptr::null());
            let corners = [(150.0, 0.0), (150.0, 10.0), (0.0, 10.0), (0.0, 0.0)];
            // SAFETY: a valid path and null transforms.
            unsafe {
                CGMutablePath::move_to_point(Some(&path), m, 0.0, 0.0);
                let (mut x0, mut y0) = (0.0, 0.0);
                for (x, y) in corners {
                    CGMutablePath::add_curve_to_point(Some(&path), m, x0, y0, x, y, x, y);
                    (x0, y0) = (x, y);
                }
            }
            value(&path)
        };
        let old = spring(40.0, &rect(0.0), &rect(300.0));
        let v = speed_along(&old, 100.05, &shown, &rect(0.0)).expect("moving");
        let expected = -2.0 * rate(STIFFNESS, 40.0, 0.0, 0.05);
        assert!((v - expected).abs() < 1e-6, "{v}, not {expected}");
        // Next to no way for the box may be a long one for its points.
        assert_eq!(speed_along(&old, 100.05, &shown, &rect(150.5)), None);
    }

    /// A style transition on a spring sent back midway starts at the speed
    /// it had, not at rest; on a curve, or after a delay, at rest.
    #[test]
    fn a_reversed_style_transition_goes_on() {
        // SAFETY: the view lives on this test thread alone, in no window.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let physics = Spring {
            stiffness: STIFFNESS as f32,
            damping: 40.0,
            ..Spring::default()
        };
        let tree = TestTree::new();
        let reverse = |t: Transition| {
            let view = UIView::new(mtm);
            let layer = view.layer();
            tree.hold(&layer);
            layer.setTransform(moved(300.0, 0.0));
            // So soft that a busy machine still finds it moving.
            let old = spring(0.44, &matrix(moved(0.0, 0.0)), &matrix(moved(300.0, 0.0)));
            old.setStiffness(0.05);
            old.setDuration(100.0);
            old.setBeginTime(CACurrentMediaTime() - 4.0);
            layer.addAnimation_forKey(&old, Some(ns_string!("transform")));
            // On screen, where the transition takes it on from.
            CATransaction::flush();
            CATransaction::begin();
            let decor = crate::decor::Decor::default();
            let old_style = nsh_core::ViewStyle::default();
            let new_style = nsh_core::ViewStyle {
                transition: Some(t),
                ..Default::default()
            };
            let changes = crate::interaction::style_changes(&layer, &decor, &old_style, &new_style);
            layer.setTransform(moved(0.0, 0.0));
            for change in changes {
                change.start();
            }
            // SAFETY: a plain getter.
            let new = unsafe { layer.animationForKey(ns_string!("transform")) }.expect("runs");
            CATransaction::commit();
            new.downcast::<CASpringAnimation>()
                .ok()
                .map(|a| a.initialVelocity())
        };
        let mut on = Transition::default();
        on.properties = TransitionProps(TransitionProps::TRANSFORM);
        on.spring = Some(physics);
        let (mut late, mut curve) = (on, on);
        late.delay = 100.0;
        (curve.spring, curve.duration) = (None, 300.0);
        let v = reverse(on).expect("a spring");
        // A third of the way back a second, and less the later this runs.
        assert!((-10.0..-0.005).contains(&v), "goes on where it went: {v}");
        assert_eq!(reverse(late), Some(0.0));
        assert_eq!(reverse(curve), None);
    }
}
