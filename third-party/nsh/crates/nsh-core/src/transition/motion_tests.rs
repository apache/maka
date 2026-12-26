//! How a view moves, checked frame by frame: [`Film`] steps an animation,
//! changing its target on the way, and [`Film::faults`] says where the
//! motion is not one an eye would take for a single thing moving.

use super::*;
use crate::{
    Style, StyleValue,
    element::Spring,
    geometry::{point, size},
};

/// What the view showed on one display frame.
#[derive(Debug, Clone, Copy)]
struct Sample {
    /// Milliseconds.
    time: f64,
    value: f32,
    /// Per millisecond, as the value came to this frame.
    velocity: f32,
    /// Where it was headed on the way to the next frame.
    target: f32,
}

/// What is wrong with a motion, and on which sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    /// It moved farther, or less far, than its speed at both ends of the
    /// step explains: it jumped, or stopped dead.
    Step(usize),
    /// It left for the other side though it was not moving that way.
    Away(usize),
    /// It turned back again right after it turned.
    Jitter(usize),
    /// It did not end exactly on its target, or got there with a jump.
    Landing,
}

/// The samples of one motion, a display frame apart.
pub(crate) struct Film(Vec<Sample>);

/// Display frames are this many steps of [`STEP`] apart (120 Hz).
const FRAME: usize = 8;
/// Milliseconds between two steps: short, so that the difference of two
/// values is the speed.
const STEP: f64 = 8.333_333 / FRAME as f64;

impl Film {
    /// Steps `subject` until it finishes, aiming it at each target when its
    /// time (a frame) comes.
    pub(crate) fn shoot(subject: &mut impl Subject, targets: &[(usize, f32)]) -> Film {
        let mut samples = Vec::new();
        let mut targets = targets.iter().copied().peekable();
        let (mut target, mut before) = (f32::NAN, subject.value());
        for i in 0.. {
            let time = i as f64 * STEP;
            // The clock does not start at 0.
            let finished = subject.step(1000.0 + time);
            let value = subject.value();
            let on_frame = i % FRAME == 0;
            let aimed = on_frame
                && targets
                    .next_if(|(frame, _)| *frame == i / FRAME)
                    .map(|(_, to)| {
                        target = to;
                        subject.aim(to);
                        // Within the rounding of where another view is.
                        let off = (subject.value() - value).abs();
                        assert!(off < 1e-3, "aiming it moved it by {off}");
                    })
                    .is_some();
            let last = finished && !aimed && targets.peek().is_none();
            if on_frame || last {
                samples.push(Sample {
                    time,
                    value,
                    velocity: (value - before) / STEP as f32,
                    target,
                });
            }
            if last {
                break;
            }
            assert!(i < 100_000, "it never finishes");
            before = value;
        }
        Film(samples)
    }

    fn faults(&self) -> Vec<Fault> {
        let film = &self.0;
        let ends = |f: fn(f32, f32) -> f32| film.iter().map(|s| s.value).reduce(f).unwrap();
        // What passes unseen: half a percent of the way it moves.
        let unseen = (ends(f32::max) - ends(f32::min)) * 0.005;
        let mut faults = Vec::new();
        let mut turned: Option<(usize, f32)> = None;
        for (i, pair) in film.windows(2).enumerate() {
            let [a, b] = [pair[0], pair[1]];
            let dt = (b.time - a.time) as f32;
            let moved = b.value - a.value;
            // The speed changes within the step too: that much is not told.
            let told = (a.velocity + b.velocity) / 2.0 * dt;
            let untold = a.velocity.abs().max(b.velocity.abs()) * dt / 10.0;
            if (moved - told).abs() > unseen + untold {
                faults.push(Fault::Step(i + 1));
            }
            let away = (a.value - a.target).signum();
            if moved * away > unseen && a.velocity * away <= 0.0 {
                faults.push(Fault::Away(i + 1));
            }
            if a.velocity * b.velocity < 0.0 {
                if turned.is_some_and(|(at, value)| i - at <= 3 && (a.value - value).abs() > unseen)
                {
                    faults.push(Fault::Jitter(i + 1));
                }
                turned = Some((i, a.value));
            }
        }
        if let [.., before, last] = film[..]
            && (last.value != last.target || (last.value - before.value).abs() > unseen)
        {
            faults.push(Fault::Landing);
        }
        faults
    }

    /// The values around frame `at`, for a message.
    fn around(&self, at: usize) -> String {
        self.0[at.saturating_sub(3)..(at + 8).min(self.0.len())]
            .iter()
            .map(|s| {
                format!(
                    "{:7.1} ms {:9.3} ({:+.3}/ms)\n",
                    s.time, s.value, s.velocity
                )
            })
            .collect()
    }

    #[track_caller]
    pub(crate) fn check(&self, what: &str, turned_at: usize) {
        let faults = self.faults();
        assert!(
            faults.is_empty(),
            "{what}: {faults:?}\n{}",
            self.around(turned_at)
        );
    }
}

/// Something one number of which animates.
pub(crate) trait Subject {
    fn aim(&mut self, to: f32);
    /// One frame: true when nothing is left to animate.
    fn step(&mut self, now: f64) -> bool;
    fn value(&self) -> f32;
}

/// A panel sliding along x as a layout animation.
struct Panel {
    live: Live,
    frame: Bounds<Points>,
    transition: LayoutTransition,
}

impl Panel {
    fn new(transition: LayoutTransition) -> Self {
        Panel {
            live: Live::default(),
            frame: Bounds::new(
                point(Points(0.0), Points(0.0)),
                size(Points(300.0), Points(400.0)),
            ),
            transition,
        }
    }
}

impl Subject for Panel {
    fn aim(&mut self, to: f32) {
        let to = Bounds::new(point(Points(to), Points(0.0)), self.frame.size);
        self.live.move_frame(self.frame, to, self.transition);
    }

    fn step(&mut self, now: f64) -> bool {
        self.live
            .step_frame(now, &mut self.frame, &mut Box::default())
            .finished
    }

    fn value(&self) -> f32 {
        self.frame.origin.x.0
    }
}

/// A view whose style transitions: `write` sets the number in a style and
/// `read` gets it from the one shown.
struct Restyled {
    live: Live,
    style: Box<ViewStyle>,
    timing: &'static str,
    write: fn(&mut Style, f32),
    read: fn(&ViewStyle) -> f32,
}

impl Restyled {
    fn new(
        timing: &'static str,
        from: f32,
        write: fn(&mut Style, f32),
        read: fn(&ViewStyle) -> f32,
    ) -> Self {
        let mut restyled = Restyled {
            live: Live::default(),
            style: Box::default(),
            timing,
            write,
            read,
        };
        restyled.style = restyled.style_at(from);
        restyled
    }

    fn style_at(&self, value: f32) -> Box<ViewStyle> {
        let mut style = Style::default();
        for (key, value) in [
            ("transitionProperty", StyleValue::Str("all")),
            ("transitionDuration", StyleValue::Number(300.0)),
            ("transitionTimingFunction", StyleValue::Str(self.timing)),
        ] {
            style.set(key, value).unwrap();
        }
        (self.write)(&mut style, value);
        Box::new(style.view)
    }
}

impl Subject for Restyled {
    fn aim(&mut self, to: f32) {
        let new = self.style_at(to);
        let old = std::mem::replace(&mut self.style, new);
        match restyle(&old, &mut self.style, false) {
            Some(restyle) => self.live.restyle(restyle),
            None => self.live.stop_style(),
        }
    }

    fn step(&mut self, now: f64) -> bool {
        self.live
            .step_frame(now, &mut Bounds::default(), &mut self.style)
            .finished
    }

    fn value(&self) -> f32 {
        (self.read)(&self.style)
    }
}

/// A view that appears (aimed at 1) and disappears (at 0).
struct Guest {
    live: Live,
    transition: LayoutTransition,
    inserted: bool,
}

impl Subject for Guest {
    fn aim(&mut self, to: f32) {
        if to == 1.0 {
            self.inserted = true;
            self.live.appear(self.transition);
        } else {
            self.live.disappear(self.transition);
        }
    }

    fn step(&mut self, now: f64) -> bool {
        self.live
            .step_frame(now, &mut Bounds::default(), &mut Box::default())
            .finished
    }

    fn value(&self) -> f32 {
        match self.live.presence.as_ref() {
            Some(p) => p.value,
            None => f32::from(self.inserted && !self.live.dying),
        }
    }
}

/// Critically damped.
const SPRING: &str = "spring(400, 40, 1)";

pub(crate) fn springs() -> [(&'static str, LayoutTransition); 4] {
    [
        (
            "critically damped",
            LayoutTransition::spring(Spring::new(280.0)),
        ),
        (
            "underdamped",
            LayoutTransition::spring(Spring::new(280.0).damping_ratio(0.6)),
        ),
        (
            "overdamped",
            LayoutTransition::spring(Spring::new(280.0).damping_ratio(1.8)),
        ),
        (
            "fitted to a duration",
            LayoutTransition::new(LayoutCurve::FittedSpring { damping_ratio: 0.8 }, 400.0),
        ),
    ]
}

/// A film of the values `f` gives for each frame, headed to 1.
fn film(f: impl Fn(f32) -> f32) -> Film {
    let mut samples: Vec<_> = (0..40)
        .map(|i| {
            let time = i as f32 * 8.0;
            Sample {
                time: time.into(),
                value: f(time),
                velocity: f(time) - f(time - 1.0),
                target: 1.0,
            }
        })
        .collect();
    samples.push(Sample {
        time: 320.0,
        value: 1.0,
        velocity: 0.0,
        target: 1.0,
    });
    Film(samples)
}

#[test]
fn the_checker_tells_each_fault() {
    let good = |t: f32| Spring::new(200.0).progress(t);
    assert_eq!(film(good).faults(), []);
    // A twentieth of the way at once.
    let jumped = film(|t| (good(t) + if t >= 80.0 { 0.05 } else { 0.0 }).min(1.0));
    assert!(
        jumped.faults().contains(&Fault::Step(10)),
        "{:?}",
        jumped.faults()
    );
    // Held for two frames in the middle.
    let held = film(|t| good(if t < 40.0 { t } else { (t - 16.0).max(40.0) }));
    assert!(
        held.faults().contains(&Fault::Step(6)),
        "{:?}",
        held.faults()
    );
    // Pulled back from rest before it goes.
    let away = film(|t| good(t - 48.0) - 0.05 * (1.0 - (t / 16.0 - 1.0).powi(2)).max(0.0));
    assert!(
        away.faults().contains(&Fault::Away(1)),
        "{:?}",
        away.faults()
    );
    let shaking = film(|t| good(t) + 0.03 * (t * std::f32::consts::TAU / 20.0).sin());
    assert!(
        shaking
            .faults()
            .iter()
            .any(|f| matches!(f, Fault::Jitter(_))),
        "{:?}",
        shaking.faults()
    );
    let mut short = film(good);
    short.0.last_mut().unwrap().value = 0.999;
    assert_eq!(short.faults(), [Fault::Landing]);
    assert_eq!(
        film(|t| good(t) * 0.9).faults().last(),
        Some(&Fault::Landing)
    );
}

#[test]
fn a_panel_reversed_on_a_spring_keeps_its_speed() {
    for (name, transition) in springs() {
        // From early in the motion to late in it.
        for frame in [2, 6, 12, 20] {
            let film = Film::shoot(&mut Panel::new(transition), &[(0, 300.0), (frame, 0.0)]);
            film.check(&format!("{name}, reversed on frame {frame}"), frame);
        }
    }
}

#[test]
fn a_panel_sent_elsewhere_twice_keeps_its_speed() {
    for (name, transition) in springs() {
        let film = Film::shoot(
            &mut Panel::new(transition),
            &[(0, 300.0), (8, 120.0), (13, 500.0)],
        );
        film.check(name, 8);
    }
}

#[test]
fn a_style_on_a_spring_keeps_its_speed() {
    type Case = (
        &'static str,
        f32,
        f32,
        fn(&mut Style, f32),
        fn(&ViewStyle) -> f32,
    );
    let cases: [Case; 6] = [
        (
            "translateX",
            0.0,
            300.0,
            |s, v| {
                s.set("transform", StyleValue::Str(&format!("translateX({v}px)")))
                    .unwrap()
            },
            |s| pure_2d_translation(&s.transform).unwrap().0,
        ),
        (
            "opacity",
            0.0,
            0.8,
            |s, v| s.set("opacity", StyleValue::Number(v)).unwrap(),
            |s| s.opacity,
        ),
        (
            "borderRadius",
            4.0,
            60.0,
            |s, v| s.set("borderRadius", StyleValue::Number(v)).unwrap(),
            |s| s.border_radius.0,
        ),
        (
            "boxShadow",
            4.0,
            60.0,
            |s, v| {
                s.set(
                    "boxShadow",
                    StyleValue::Str(&format!("0 {v}px 4px #000000")),
                )
                .unwrap()
            },
            |s| box_shadows(s)[0].offset_y.0,
        ),
        (
            "filter",
            4.0,
            60.0,
            |s, v| {
                s.set("filter", StyleValue::Str(&format!("blur({v}px)")))
                    .unwrap()
            },
            |s| blur_radius(s).unwrap().0,
        ),
        (
            "clipPath",
            4.0,
            60.0,
            |s, v| {
                s.set(
                    "clipPath",
                    StyleValue::Str(&format!("inset({v}px 0px 0px 0px)")),
                )
                .unwrap()
            },
            |s| match s.clip_path() {
                Some(crate::ClipPath::Inset(inset)) => inset.offsets.top.0,
                _ => unreachable!("an inset"),
            },
        ),
    ];
    for (name, from, to, write, read) in cases {
        let mut view = Restyled::new(SPRING, from, write, read);
        let film = Film::shoot(&mut view, &[(0, to), (9, from)]);
        film.check(name, 9);
    }
}

#[test]
fn a_view_removed_while_it_appears_on_a_spring_keeps_its_speed() {
    for (name, transition) in springs() {
        for frame in [3, 9] {
            let mut guest = Guest {
                live: Live::default(),
                transition,
                inserted: false,
            };
            let film = Film::shoot(&mut guest, &[(0, 1.0), (frame, 0.0)]);
            film.check(&format!("{name}, removed on frame {frame}"), frame);
        }
    }
}

const FRAME_MS: f64 = 1000.0 / 120.0;

/// The values `subject` shows on `frames` display frames, `change` done to
/// it after each.
fn frames<S: Subject>(
    mut subject: S,
    frames: usize,
    change: impl Fn(&mut S, usize),
) -> (S, Vec<f32>) {
    let values = (0..frames)
        .map(|i| {
            subject.step(1000.0 + i as f64 * FRAME_MS);
            let value = subject.value();
            change(&mut subject, i);
            value
        })
        .collect();
    (subject, values)
}

#[track_caller]
fn same(a: &[f32], b: &[f32]) {
    for (i, (a, b)) in a.iter().zip(b).enumerate() {
        assert!((a - b).abs() < 0.02, "frame {i}: {a} != {b}");
    }
}

#[test]
fn a_target_set_again_changes_nothing() {
    for (_, transition) in springs() {
        // The fitted one starts its duration again, which is another spring.
        let LayoutCurve::Spring(_) = transition.curve else {
            continue;
        };
        let run = |change: fn(&mut Panel, usize)| {
            frames(Panel::new(transition), 30, |panel, i| {
                if i == 0 {
                    panel.aim(300.0);
                }
                change(panel, i);
            })
            .1
        };
        let undisturbed = run(|_, _| {});
        same(
            &run(|panel, i| {
                if i == 9 {
                    panel.aim(300.0)
                }
            }),
            &undisturbed,
        );
        // On every frame, as something else in the layout keeps changing,
        // and twice before the next one.
        same(&run(|panel, _| panel.aim(300.0)), &undisturbed);
        same(
            &run(|panel, i| {
                if i == 9 {
                    panel.aim(20.0);
                    panel.aim(300.0);
                }
            }),
            &undisturbed,
        );
    }
}

#[test]
fn colors_on_a_spring_keep_their_speed() {
    let mut text = TextColor::default();
    let to = |to, from| {
        let transition = LayoutTransition::spring(Spring::new(280.0));
        Recolor(Recoloring::Start {
            from,
            to,
            timing: Timing::layout(&transition),
        })
    };
    let (black, white) = (Color::rgba(0, 0, 0, 255), Color::rgba(255, 255, 255, 255));
    text.recolor(to(white, black));
    let mut shown = Vec::new();
    for i in 0..60 {
        text.step_frame(1000.0 + i as f64 * FRAME_MS);
        shown.push(text.value().unwrap_or(black).to_f64().0 * 255.0);
        if i == 8 {
            text.recolor(to(black, white));
            assert_eq!(text.value().unwrap().to_f64().0 * 255.0, shown[8]);
        }
    }
    // It goes on lighter before it darkens, and ends black.
    let before = shown[8] - shown[7];
    assert!(before > 5.0, "{shown:?}");
    assert!((shown[9] - shown[8]) > before / 2.0, "{shown:?}");
    assert!(shown.iter().all(|v| *v < 255.0));
    assert!(!text.running());
}

#[test]
fn only_a_spring_after_a_spring_keeps_the_speed() {
    let spring = LayoutTransition::spring(Spring::new(280.0));
    let curve = LayoutTransition::new(LayoutCurve::EaseInEaseOut, 300.0);
    let mut late = spring;
    late.delay_ms = 50.0;
    for (first, second) in [
        (curve, curve),
        (curve, spring),
        (spring, curve),
        (spring, late),
    ] {
        let (_, values) = frames(Panel::new(first), 20, |panel, i| match i {
            0 => panel.aim(300.0),
            9 => {
                panel.transition = second;
                panel.aim(0.0);
            }
            _ => {}
        });
        // Its first step shows where it was.
        assert_eq!(values[10], values[9]);
        assert!(values[11] <= values[10]);
    }
}

#[test]
fn a_stall_after_a_spring_takes_over_does_not_skip_its_beginning() {
    // GPUI steps every frame as a deadline's.
    for step in [Live::step_frame, Live::step] {
        let mut panel = Panel::new(LayoutTransition::spring(Spring::new(280.0)));
        let show = |panel: &mut Panel, now: f64| {
            step(&mut panel.live, now, &mut panel.frame, &mut Box::default());
            panel.value()
        };
        panel.aim(300.0);
        let mut now = 1000.0;
        let mut at = 0.0;
        for _ in 0..10 {
            at = show(&mut panel, now);
            now += FRAME_MS;
        }
        panel.aim(0.0);
        // Laid out for 200 ms: about a frame of the motion goes by, not all.
        now += 200.0;
        let next = show(&mut panel, now);
        assert!(next > at && next < at + 45.0, "{at} {next}");
        let then = show(&mut panel, now + FRAME_MS);
        assert!((then - next).abs() < 20.0, "{next} {then}");
    }
}

#[test]
fn a_style_takes_the_speed_of_each_of_its_values() {
    // x is sent back while the opacity, in the same transition, goes on.
    let mut view = Restyled::new(
        SPRING,
        0.0,
        |s, v| {
            s.set("transform", StyleValue::Str(&format!("translateX({v}px)")))
                .unwrap();
            s.set(
                "opacity",
                StyleValue::Number(if v == 0.0 { 0.0 } else { 1.0 }),
            )
            .unwrap();
        },
        |s| s.opacity,
    );
    let undisturbed = frames(
        Restyled::new(SPRING, 0.0, view.write, view.read),
        20,
        |view, i| {
            if i == 0 {
                view.aim(300.0);
            }
        },
    )
    .1;
    view.aim(0.0);
    let (view, opacity) = frames(view, 20, |view, i| match i {
        0 => view.aim(300.0),
        7 => view.aim(-300.0),
        _ => {}
    });
    same(&opacity, &undisturbed);
    assert!(pure_2d_translation(&view.style.transform).unwrap().0 < 0.0);
}

/// A style with all that transitions in it, at `v` from 0 to 1.
fn rich(s: &mut Style, v: f32) {
    let mut set = |key: &str, value: String| s.set(key, StyleValue::Str(&value)).unwrap();
    set(
        "transform",
        format!(
            "perspective({}px) translateX({}px) rotate({}deg)",
            400.0 + 800.0 * v,
            300.0 * v,
            90.0 * v
        ),
    );
    set(
        "boxShadow",
        format!(
            "0 {}px {}px #000000, {}px 0 4px #ff0000",
            40.0 * v,
            10.0 + 30.0 * v,
            20.0 * v
        ),
    );
    set(
        "clipPath",
        format!(
            "polygon(0% 0%, {}% 0%, 50% {}px)",
            10.0 + 80.0 * v,
            100.0 * v
        ),
    );
    set(
        "maskImage",
        format!(
            "linear-gradient({}deg, #000000 {}%, #00000000 100%)",
            180.0 * v,
            60.0 * v
        ),
    );
    set("filter", format!("blur({}px)", 2.0 + 20.0 * v));
    let mut set = |key: &str, value: f32| s.set(key, StyleValue::Number(value)).unwrap();
    set("borderTopLeftRadius", 4.0 + 50.0 * v);
    set("borderRadius", 30.0 * v);
    set("borderWidth", 1.0 + 9.0 * v);
    set("opacity", 0.2 + 0.8 * v);
}

/// The numbers of a [`rich`] style.
fn numbers(s: &ViewStyle) -> Vec<f32> {
    let mut out: Vec<f32> = s.transform.ops().iter().map(|op| op.value).collect();
    for b in box_shadows(s) {
        out.extend([b.offset_x.0, b.offset_y.0, b.blur.0]);
    }
    let Some(crate::ClipPath::Polygon { points, .. }) = s.clip_path() else {
        unreachable!("a polygon");
    };
    for (fraction, offset) in points.iter() {
        out.extend([fraction.x.0 * 100.0, offset.y.0]);
    }
    for mask in mask_images(s) {
        let crate::GradientKind::Linear { angle } = mask.kind else {
            unreachable!("a linear gradient");
        };
        out.push(angle.0 * 100.0);
        for stop in &mask.stops {
            let Some(crate::geometry::DefiniteLength::Fraction(at)) = stop.position else {
                unreachable!("a percentage");
            };
            out.push(at.0 * 100.0);
        }
    }
    out.push(blur_radius(s).unwrap().0);
    out.extend(
        s.corner_radius
            .to_array()
            .into_iter()
            .flatten()
            .map(|r| r.0),
    );
    out.extend(s.borders.widths.to_array().map(|w| w.0));
    out.extend([s.border_radius.0, s.opacity * 100.0]);
    out
}

#[test]
fn every_number_of_a_style_keeps_its_own_speed() {
    let run = |again: bool| {
        let mut shown = Vec::new();
        let mut view = Restyled::new(SPRING, 0.0, rich, |s| s.opacity);
        for i in 0..30 {
            view.step(1000.0 + i as f64 * FRAME_MS);
            shown.push(numbers(&view.style));
            if i == 0 || (again && i % 3 == 0) {
                view.aim(1.0);
            }
        }
        shown
    };
    let undisturbed = run(false);
    assert!(undisturbed[0].len() > 20);
    for (frame, (a, b)) in run(true).iter().zip(&undisturbed).enumerate() {
        for (i, (a, b)) in a.iter().zip(b).enumerate() {
            // A perspective, up to 1200, is the reciprocal of what moves.
            let close = b.abs().max(20.0) * 0.002;
            assert!(
                (a - b).abs() < close,
                "frame {frame}, number {i}: {a} != {b}"
            );
        }
    }
}

#[test]
fn a_value_that_jumped_has_no_speed() {
    let write: fn(&mut Style, f32) = |s, v| {
        let transform = if v < 0.0 {
            format!("scale({})", -v)
        } else {
            format!("translateX({v}px)")
        };
        s.set("transform", StyleValue::Str(&transform)).unwrap();
        s.set(
            "opacity",
            StyleValue::Number(if v == 300.0 { 0.0 } else { 1.0 }),
        )
        .unwrap();
    };
    let read = |s: &ViewStyle| s.transform.ops()[0].value;
    let (_, scale) = frames(
        Restyled::new(SPRING, 0.0, write, read),
        20,
        |view, i| match i {
            0 => view.aim(300.0),
            // A list of another kind applies at once, while the opacity goes on.
            6 => view.aim(-2.0),
            9 => view.aim(-1.0),
            _ => {}
        },
    );
    assert_eq!(scale[7..10], [2.0; 3]);
    assert!(scale[10] <= 2.0 && scale[10] > 1.9, "{scale:?}");
    assert!(scale[10..].windows(2).all(|w| w[1] <= w[0]), "{scale:?}");
}
