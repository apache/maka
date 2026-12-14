//! A plot's dots and bars while `motion.update` moves them, run headless:
//! where they are drawn at the start, the middle and the end of a move
//! (the recorded drawing resolved against the animation graph, as a
//! platform draws it), and what a move costs: the nodes of the animation
//! graph it makes and how long its turn takes.

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use nsh_base::plot::{BandScale, PlotMotion, Scale, bar, dot, plot};
use nsh_core::{
    MountItem, Size,
    animation::{AnimationOp, Graph},
    canvas::{CanvasOp, Drawing, Num, PathOp},
    element::{RowAccessor, Rows, Timing},
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

/// How long a move takes (linear, so its middle is half the way).
const MOVE_MS: f32 = 300.0;

/// The values of `n` rows, 10 to 90 inside the domain of 0 to 100, in
/// another order when `swapped`: the same extent, so a swap moves the dots
/// and leaves the domain.
fn values(n: usize, swapped: bool) -> Vec<f64> {
    (0..n)
        .map(|i| {
            let i = if swapped { n - 1 - i } else { i };
            10.0 + 80.0 * ((i * 37) % n) as f64 / n as f64
        })
        .collect()
}

/// A plot of `n` rows of dots (or of square bars) that moves with the
/// plot's `motion.update` and fades the rows away from the hovered one:
/// "Swap" puts the values in another order, "Widen" moves the y domain
/// from 0–100 to 0–200 and back.
fn moving_plot(bars: bool, n: usize) -> impl IntoElement {
    let swapped = signal(false);
    let wide = signal(false);
    let rows = move || {
        let xs = (0..n).map(|i| i as f64).collect();
        Rows::from_columns(
            n,
            [("x".into(), xs), ("v".into(), values(n, swapped.get()))],
        )
    };
    let y_scale = move || {
        Some(Scale::Linear {
            domain: Some([0.0, if wide.get() { 200.0 } else { 100.0 }]),
            reverse: false,
        })
    };
    let chart = plot()
        .data(rows)
        .y(RowAccessor::key("v"))
        .y_scale(y_scale)
        .motion(PlotMotion {
            update: Some(Timing::new(MOVE_MS, Easing::Linear)),
            ..PlotMotion::default()
        })
        .w(px(300.0))
        .h(px(200.0))
        .fill_color(rgb(0x3366ff));
    let chart = match bars {
        true => chart
            .x_scale(Some(Scale::Band(BandScale::default())))
            .child(bar().inactive_opacity(Percentage(0.3))),
        false => chart
            .x(RowAccessor::key("x"))
            .x_scale(Some(Scale::Linear {
                domain: Some([0.0, n as f64]),
                reverse: false,
            }))
            .child(dot().inactive_opacity(Percentage(0.3))),
    };
    let toggle = |label: &'static str, flag: Signal<bool>| {
        view()
            .label(label)
            .w(px(40.0))
            .h(px(20.0))
            .on_press(move || flag.update(|f| *f = !*f))
    };
    view()
        .child(chart)
        .child(toggle("Swap", swapped))
        .child(toggle("Widen", wide))
}

#[component]
fn FewDots() -> impl IntoElement {
    moving_plot(false, 40)
}

#[component]
fn FewBars() -> impl IntoElement {
    moving_plot(true, 40)
}

#[component]
fn Dots1k() -> impl IntoElement {
    moving_plot(false, 1_000)
}

#[component]
fn Dots10k() -> impl IntoElement {
    moving_plot(false, 10_000)
}

#[component]
fn Bars1k() -> impl IntoElement {
    moving_plot(true, 1_000)
}

/// What the test sees of the batches: the animation graph they build, the
/// nodes each step makes, and the marks' drawings.
#[derive(Default)]
struct Seen {
    /// The graph the animation ops build, as a platform's animator.
    graph: Graph,
    /// Nodes of the graph made so far.
    created: usize,
    /// Drawings of the marks' canvas so far.
    drawings: usize,
    /// The last of them (kept only for the checks of where the marks are).
    last: Option<Arc<Drawing>>,
    /// The last drawing that came with animations starting (a move), with
    /// the graph as that batch left it.
    moving: Option<(Arc<Drawing>, Graph)>,
    /// Set by the benchmark before a press: the next drawing's batch
    /// records when it came and the nodes made by then.
    armed: bool,
    /// When the first drawing after the press came, and the nodes made by
    /// then (that batch's included).
    first: Option<(Instant, usize)>,
}

/// Starts `C` with a mouse (the plot follows the pointer, so the rows fade)
/// and watches its batches, keeping the graph and the drawings with `keep`.
fn start<C: Component<Props = ()>>(keep: bool) -> (Headless, Arc<Mutex<Seen>>) {
    let mut config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<C>())
    };
    config.environment.os = Os::MacOs;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    let seen = Arc::new(Mutex::new(Seen::default()));
    let into = seen.clone();
    app.observe(move |_, batch| {
        let mut seen = into.lock().unwrap();
        let seen = &mut *seen;
        let (mut drawn, mut started) = (false, false);
        for item in &batch.items {
            match item {
                MountItem::Animation(op) => {
                    if matches!(
                        op,
                        AnimationOp::CreateValue { .. }
                            | AnimationOp::CreateInterpolate { .. }
                            | AnimationOp::CreateDiffClamp { .. }
                            | AnimationOp::CreateMath { .. }
                    ) {
                        seen.created += 1;
                    }
                    started |= matches!(op, AnimationOp::Start { .. });
                    if keep {
                        seen.graph.apply(op.clone(), &mut Vec::new());
                    }
                }
                MountItem::Canvas { drawing, .. } if !shapes(drawing).is_empty() => {
                    seen.drawings += 1;
                    drawn = true;
                    if keep {
                        seen.last = Some(drawing.clone());
                    }
                }
                _ => {}
            }
        }
        if drawn && std::mem::take(&mut seen.armed) {
            seen.first = Some((Instant::now(), seen.created));
        }
        if keep && drawn && started {
            let last = seen.last.clone().expect("drawn");
            seen.moving = Some((last, seen.graph.clone()));
        }
    });
    app.first_render().unwrap();
    app.wait_for("label:Swap").unwrap();
    (app, seen)
}

/// A shape as drawn: a circle's center and radii, or a box's corners.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Shape {
    Circle { x: f32, y: f32, rx: f32, ry: f32 },
    Box { x0: f32, y0: f32, x1: f32, y1: f32 },
}

impl Shape {
    fn numbers(self) -> [f32; 4] {
        match self {
            Shape::Circle { x, y, rx, ry } => [x, y, rx, ry],
            Shape::Box { x0, y0, x1, y1 } => [x0, y0, x1, y1],
        }
    }
}

/// The circles and boxes `drawing` draws, in its coordinates, each number
/// read through `value` (a slot's value) and placed by the transform
/// recorded before it, as a canvas places a path's points. Only the
/// transforms the plot's marks record (translate, scale, an affine matrix
/// without rotation, save / restore).
fn resolve(drawing: &Drawing, value: impl Fn(u16) -> f32) -> Vec<Shape> {
    // `[a, b, c, d, e, f]`: x' = a x + c y + e, y' = b x + d y + f.
    type Matrix = [f32; 6];
    let times = |m: Matrix, n: Matrix| -> Matrix {
        [
            m[0] * n[0] + m[2] * n[1],
            m[1] * n[0] + m[3] * n[1],
            m[0] * n[2] + m[2] * n[3],
            m[1] * n[2] + m[3] * n[3],
            m[0] * n[4] + m[2] * n[5] + m[4],
            m[1] * n[4] + m[3] * n[5] + m[5],
        ]
    };
    let num = |n: &Num| match *n {
        Num::Const(c) => c,
        Num::Slot(s) => value(s),
    };
    let at = |m: Matrix, x: f32, y: f32| (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]);
    let mut m: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    let mut saved = Vec::new();
    let mut out = Vec::new();
    for op in &drawing.ops {
        match op {
            CanvasOp::Save => saved.push(m),
            CanvasOp::Restore => m = saved.pop().expect("a save to restore"),
            CanvasOp::Translate(x, y) => m = times(m, [1.0, 0.0, 0.0, 1.0, num(x), num(y)]),
            CanvasOp::Scale(x, y) => m = times(m, [num(x), 0.0, 0.0, num(y), 0.0, 0.0]),
            CanvasOp::Transform(n) => m = times(m, n.each_ref().map(num)),
            CanvasOp::SetTransform(n) => m = n.each_ref().map(num),
            CanvasOp::Rotate(_) => panic!("the marks record no rotation"),
            CanvasOp::Path(PathOp::Arc { x, y, radius, .. }) => {
                assert!(m[1] == 0.0 && m[2] == 0.0, "an axis-aligned transform");
                let (cx, cy) = at(m, num(x), num(y));
                let r = num(radius);
                out.push(Shape::Circle {
                    x: cx,
                    y: cy,
                    rx: (m[0] * r).abs(),
                    ry: (m[3] * r).abs(),
                });
            }
            CanvasOp::Path(PathOp::Rect([x, y, w, h])) => {
                let (x0, y0) = at(m, num(x), num(y));
                let (x1, y1) = at(m, num(x) + num(w), num(y) + num(h));
                out.push(Shape::Box {
                    x0: x0.min(x1),
                    y0: y0.min(y1),
                    x1: x0.max(x1),
                    y1: y0.max(y1),
                });
            }
            _ => {}
        }
    }
    out
}

/// The shapes of `drawing` with no animated number.
fn shapes(drawing: &Drawing) -> Vec<Shape> {
    resolve(drawing, |_| 0.0)
}

/// The shapes of the last drawing at rest: once its moves are over.
fn at_rest(app: &mut Headless, seen: &Arc<Mutex<Seen>>) -> Vec<Shape> {
    app.wait(Duration::from_millis(MOVE_MS as u64 + 200))
        .unwrap();
    let seen = seen.lock().unwrap();
    let drawing = seen.last.as_ref().expect("a drawing");
    // Nothing runs: the graph's values are where the moves left them.
    resolve(drawing, |s| {
        seen.graph.eval(drawing.slots[s as usize]).number()
    })
}

/// Presses `button`, then the shapes the drawing it brings shows at the
/// start, the middle and the end of the move, the graph run on its own
/// clock as a platform's animator runs it.
fn moved(app: &mut Headless, seen: &Arc<Mutex<Seen>>, button: &str) -> [Vec<Shape>; 3] {
    seen.lock().unwrap().moving = None;
    app.press(&format!("label:{button}")).unwrap();
    let watched = seen.clone();
    app.wait_until("the marks moving", Duration::from_secs(5), move |_| {
        watched.lock().unwrap().moving.is_some()
    })
    .unwrap();
    // The graph as the moves start, run here on a clock of its own (the
    // app's animator runs its copy on the app's).
    let (drawing, mut graph) = seen.lock().unwrap().moving.take().expect("a move");
    let drawing = &drawing;
    let mut finished = Vec::new();
    let mut at = |t: f64| {
        graph.tick(t, &mut finished);
        resolve(drawing, |s| graph.eval(drawing.slots[s as usize]).number())
    };
    // The moves count from the first frame.
    let seconds = f64::from(MOVE_MS) / 1000.0;
    [at(10.0), at(10.0 + seconds / 2.0), at(10.0 + seconds)]
}

/// Asserts `got` is `want`, number by number, to a hundredth of a point.
fn assert_near(got: &[Shape], want: &[Shape], what: &str) {
    assert_eq!(got.len(), want.len(), "{what}: as many shapes");
    for (i, (g, w)) in got.iter().zip(want).enumerate() {
        let near = g
            .numbers()
            .iter()
            .zip(w.numbers())
            .all(|(a, b)| (a - b).abs() < 0.01);
        assert!(near, "{what}, shape {i}: {g:?}, want {w:?}");
    }
}

/// `a` and `b` mixed: each number `a * (1 - t) + b * t`.
fn mix(a: &[Shape], b: &[Shape], t: f32) -> Vec<Shape> {
    a.iter()
        .zip(b)
        .map(|(a, b)| {
            let [p, q] = [a.numbers(), b.numbers()];
            let n: [f32; 4] = std::array::from_fn(|i| p[i] * (1.0 - t) + q[i] * t);
            match a {
                Shape::Circle { .. } => Shape::Circle {
                    x: n[0],
                    y: n[1],
                    rx: n[2],
                    ry: n[3],
                },
                Shape::Box { .. } => Shape::Box {
                    x0: n[0],
                    y0: n[1],
                    x1: n[2],
                    y1: n[3],
                },
            }
        })
        .collect()
}

/// A move of the domain from 0–100 to 0–200 (linear) shows the domain
/// 0–150 halfway: a place on it is `1/3` of the way from where it was on
/// the old one to where it is on the new one (a place goes as `1 /` the
/// domain's end, and `1/150` is a third of the way from `1/100` to `1/200`).
const WIDENED_HALFWAY: f32 = 2.0 / 3.0;

/// While the y domain moves, each dot's center goes along with it and its
/// circle stays round and its size; a swap of the values moves each dot
/// from its old place to its new one.
#[test]
fn dots_move_with_the_domain_and_keep_their_size() {
    let (mut app, seen) = start::<FewDots>(true);
    let rest = at_rest(&mut app, &seen);
    assert_eq!(rest.len(), 40);
    let [start, middle, end] = moved(&mut app, &seen, "Widen");
    let widened = at_rest(&mut app, &seen);
    assert_ne!(rest, widened, "the dots moved");
    assert_near(&start, &rest, "start of the domain's move");
    assert_near(
        &middle,
        &mix(&rest, &widened, WIDENED_HALFWAY),
        "its middle",
    );
    assert_near(&end, &widened, "its end");
    for shape in start.iter().chain(&middle).chain(&end) {
        let Shape::Circle { rx, ry, .. } = *shape else {
            panic!("dots are circles")
        };
        assert!(
            (rx - 3.0).abs() < 1e-3 && (ry - 3.0).abs() < 1e-3,
            "{shape:?}"
        );
    }

    let [start, middle, end] = moved(&mut app, &seen, "Swap");
    let swapped = at_rest(&mut app, &seen);
    assert_ne!(widened, swapped, "the dots moved");
    assert_near(&start, &widened, "start of the swap");
    assert_near(&middle, &mix(&widened, &swapped, 0.5), "its middle");
    assert_near(&end, &swapped, "its end");
}

/// While the y domain moves, each square bar's box goes along with it: its
/// top with its value, its base with 0.
#[test]
fn square_bars_move_with_the_domain() {
    let (mut app, seen) = start::<FewBars>(true);
    let rest = at_rest(&mut app, &seen);
    assert_eq!(rest.len(), 40);
    let [start, middle, end] = moved(&mut app, &seen, "Widen");
    let widened = at_rest(&mut app, &seen);
    assert_ne!(rest, widened, "the bars moved");
    assert_near(&start, &rest, "start of the domain's move");
    assert_near(
        &middle,
        &mix(&rest, &widened, WIDENED_HALFWAY),
        "its middle",
    );
    assert_near(&end, &widened, "its end");
}

/// The cost of a move: presses `button` `times` times (each move left to
/// end before the next press): the median of the nodes of the animation
/// graph made by the batch that draws the marks again, and the least and
/// the median time from the press until that batch is in (the turn of the
/// change, its commit and the trip of its batch; the least is the one a
/// busy machine disturbs least).
fn cost(
    app: &mut Headless,
    seen: &Arc<Mutex<Seen>>,
    button: &str,
    times: usize,
) -> (usize, Duration, Duration) {
    let mut nodes = Vec::new();
    let mut took = Vec::new();
    for _ in 0..times {
        let made = {
            let mut seen = seen.lock().unwrap();
            seen.armed = true;
            seen.first = None;
            seen.created
        };
        let t = Instant::now();
        app.press(&format!("label:{button}")).unwrap();
        let watched = seen.clone();
        app.wait_until(
            "the marks drawn again",
            Duration::from_secs(30),
            move |_| watched.lock().unwrap().first.is_some(),
        )
        .unwrap();
        let (at, created) = seen.lock().unwrap().first.expect("drawn");
        took.push(at - t);
        nodes.push(created - made);
        app.wait(Duration::from_millis(MOVE_MS as u64 + 200))
            .unwrap();
    }
    took.sort();
    nodes.sort();
    (nodes[times / 2], took[0], took[times / 2])
}

/// The nodes and the time of a swap of the values and of a move of the
/// domain, for 1k and 10k dots and 1k square bars. Run in release with
/// `cargo test -p nsh-base --release --test base bench_plot_moves -- --ignored
/// --nocapture`.
#[test]
#[ignore = "a benchmark; run it in release with --ignored --nocapture"]
fn bench_plot_moves() {
    fn run<C: Component<Props = ()>>(name: &str) {
        let (mut app, seen) = start::<C>(false);
        app.wait(Duration::from_millis(MOVE_MS as u64 + 200))
            .unwrap();
        for button in ["Swap", "Widen"] {
            let (nodes, least, median) = cost(&mut app, &seen, button, 31);
            println!(
                "{name:>10} {button:>6}: {nodes:>7} nodes, {least:>10.2?} least, {median:>10.2?} median"
            );
        }
    }
    run::<Dots1k>("1k dots");
    run::<Dots10k>("10k dots");
    run::<Bars1k>("1k bars");
}
