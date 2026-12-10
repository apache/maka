//! `nsh/base/plot` in a Rust app: rows made in Rust, marks styled with the
//! typed paint methods, and the row under the pointer reported to the app.

use std::sync::{Arc, Mutex};

use nsh_base::plot::{
    ColorScale, Curve, DivergingScale, PlotMotion, SliceClass, TreemapPadding, TreemapValueLabel,
    area, grid, line, pie, plot, treemap,
};
use nsh_core::{
    MountItem, Size,
    animation::{AnimationOp, Driver},
    element::{RowAccessor, RowText, Rows, Spring, Timing},
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

/// A week of visitors and the day under the pointer.
#[component]
fn Week() -> impl IntoElement {
    let hovered = signal(None::<u32>);
    let rows = Rows::from_columns(
        7,
        [(
            "visitors".into(),
            vec![1820.0, 2140.0, 1960.0, 2480.0, 2310.0, 1290.0, 1180.0],
        )],
    );
    view()
        .child(
            plot()
                .data(rows)
                .y(RowAccessor::key("visitors"))
                .accessibility_label("Visitors per day")
                .w(px(300.0))
                .h(px(120.0))
                .stroke_width(px(2.0))
                .on_hover_change(move |index: &Option<u32>| hovered.set(*index))
                .child(
                    grid()
                        .y(vec![0.0, 1500.0, 3000.0])
                        .stroke_color(rgb(0xcccccc)),
                )
                .child(area().curve(Curve::Linear).fill_color(rgba(0x3366ff33)))
                .child(line().curve(Curve::Linear).stroke_color(rgb(0x3366ff))),
        )
        .child(text(move || match hovered.get() {
            Some(day) => format!("Day {day}"),
            None => "No day".to_owned(),
        }))
}

#[test]
fn a_rust_plot_reports_the_row_under_the_pointer() {
    let mut config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<Week>())
    };
    // A mouse to hover with: the desktop.
    config.environment.os = Os::MacOs;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.first_render().unwrap();
    app.wait_for("No day").unwrap();
    // The middle of the plot: the fourth of seven days.
    app.hover("label:Visitors per day").unwrap();
    app.wait_for("Day 3").unwrap();
}

/// A pie of three shares and the slice under the pointer.
#[component]
fn Shares() -> impl IntoElement {
    let hovered = signal(None::<u32>);
    let rows = Rows::from_columns(3, [("share".into(), vec![1.0, 4.0, 3.0])]);
    view()
        .child(
            plot()
                .data(rows)
                .accessibility_label("Shares")
                .w(px(200.0))
                .h(px(200.0))
                .on_hover_change(move |index: &Option<u32>| hovered.set(*index))
                .child(
                    pie()
                        .value(RowAccessor::key("share"))
                        .inner_radius(relative(0.0))
                        .pad_angle(Radians(0.02))
                        .slice_class(SliceClass::from_fn(|i| match i {
                            0 => "fill-chart-1".into(),
                            _ => "fill-chart-2".into(),
                        }))
                        .stroke_color(rgb(0xffffff)),
                ),
        )
        .child(text(move || match hovered.get() {
            Some(slice) => format!("Slice {slice}"),
            None => "No slice".to_owned(),
        }))
}

#[test]
fn a_rust_pie_reports_the_slice_under_the_pointer() {
    let mut config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<Shares>())
    };
    config.environment.os = Os::MacOs;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.first_render().unwrap();
    app.wait_for("No slice").unwrap();
    // The middle of a whole pie (no hole) reads as 3 o'clock: inside the second
    // slice, from an eighth of the turn to its half and more.
    app.hover("label:Shares").unwrap();
    app.wait_for("Slice 1").unwrap();
}

/// A week of visitors whose hover glides between rows on a pointer spring,
/// with two spots to point at: the second and the sixth day.
#[component]
fn Gliding() -> impl IntoElement {
    let hovered = signal(None::<u32>);
    let rows = Rows::from_columns(
        7,
        [(
            "visitors".into(),
            vec![1820.0, 2140.0, 1960.0, 2480.0, 2310.0, 1290.0, 1180.0],
        )],
    );
    // Over the rows at 50 and 250 (seven rows across 300 points), taking
    // no pointer of their own: the plot hears the mouse where they are.
    let spot = |label: &'static str, x: f32| {
        view()
            .absolute()
            .left(px(x - 5.0))
            .top(px(55.0))
            .w(px(10.0))
            .h(px(10.0))
            .label(label)
    };
    view()
        .child(
            plot()
                .data(rows)
                .y(RowAccessor::key("visitors"))
                .accessibility_label("Visitors per day")
                .w(px(300.0))
                .h(px(120.0))
                .motion(PlotMotion {
                    pointer: Some(Spring {
                        stiffness: 380.0,
                        damping: 36.0,
                        ..Spring::default()
                    }),
                    enter: Some(Timing {
                        duration_ms: 120.0,
                        ..Timing::default()
                    }),
                    ..PlotMotion::default()
                })
                .cross_line_class("w-px bg-black")
                .dot_class("size-2 rounded-full bg-black")
                .on_hover_change(move |index: &Option<u32>| hovered.set(*index))
                .child(line().curve(Curve::Linear).stroke_color(rgb(0x3366ff)))
                .child(spot("Tuesday", 50.0))
                .child(spot("Saturday", 250.0)),
        )
        .child(text(move || match hovered.get() {
            Some(day) => format!("Day {day}"),
            None => "No day".to_owned(),
        }))
}

#[test]
fn the_hover_follows_the_pointer_in_the_same_frame_and_glides_on_keys() {
    let mut config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<Gliding>())
    };
    config.environment.os = Os::MacOs;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    // The animations each step starts, by the step.
    let started = Arc::new(Mutex::new(Vec::<(String, Driver)>::new()));
    let into = started.clone();
    app.observe(move |step, batch| {
        for item in &batch.items {
            if let MountItem::Animation(AnimationOp::Start { driver, .. }) = item {
                into.lock().unwrap().push((step.to_owned(), *driver));
            }
        }
    });
    let springs = |step: &str| {
        started
            .lock()
            .unwrap()
            .iter()
            .filter(|(s, d)| s == step && matches!(d, Driver::Spring { .. }))
            .count()
    };
    let any = |step: &str| {
        started
            .lock()
            .unwrap()
            .iter()
            .filter(|(s, _)| s == step)
            .count()
    };
    app.first_render().unwrap();
    app.wait_for("No day").unwrap();
    // Entering: the parts take the row at once and only the fade animates.
    app.hover("label:Tuesday").unwrap();
    app.wait_for("Day 1").unwrap();
    assert_eq!(springs("hover(label:Tuesday)"), 0);
    // Over the plot to another row: the cross line, the dot and the
    // tooltip land on it in the same frame, with no spring toward it.
    app.hover("label:Saturday").unwrap();
    app.wait_for("Day 5").unwrap();
    assert_eq!(any("hover(label:Saturday)"), 0);
    // A step of the keys is discrete: the parts glide to the next row on
    // the pointer spring.
    app.press_key("tab").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("Day 6").unwrap();
    assert!(springs("keyboard.press(right)") > 0);
}

/// A market map made in Rust: two sectors and three stocks, their ids and
/// parents from Rust functions of the rows' indices, sized by cap and
/// colored by change on a diverging scale.
#[component]
fn Market() -> impl IntoElement {
    const IDS: [&str; 5] = ["tech", "fin", "NVDA", "MSFT", "JPM"];
    const PARENTS: [&str; 5] = ["", "", "tech", "tech", "fin"];
    let hovered = signal(None::<u32>);
    let rows = Rows::from_columns(
        5,
        [
            ("cap".into(), vec![0.0, 0.0, 4300.0, 3700.0, 830.0]),
            ("chg".into(), vec![0.0, 0.0, 2.4, -0.6, 1.3]),
        ],
    );
    view()
        .child(
            plot()
                .data(rows)
                .color_scale(ColorScale::from(
                    DivergingScale::new([rgb(0xdc2626), rgb(0xe5e5e5), rgb(0x16a34a)])
                        .domain([-3.0, 3.0]),
                ))
                .accessibility_label("Market map")
                .w(px(300.0))
                .h(px(160.0))
                .on_hover_change(move |index: &Option<u32>| hovered.set(*index))
                .child(
                    treemap()
                        .id(RowText::from_fn(|i| IDS[i].into()))
                        .parent(RowText::from_fn(|i| PARENTS[i].into()))
                        .value(RowAccessor::key("cap"))
                        .color_value(RowAccessor::key("chg"))
                        .padding_inner(TreemapPadding::from([px(3.0), px(1.0)]))
                        .padding_top(TreemapPadding::from(px(18.0)))
                        .label(RowText::from_fn(|i| IDS[i].into()))
                        .value_label(TreemapValueLabel::from_fn(|_, value| {
                            format!("{value:.0}B").into()
                        })),
                ),
        )
        .child(text(move || match hovered.get() {
            Some(row) => format!("Node {}", IDS[row as usize]),
            None => "No node".to_owned(),
        }))
}

#[test]
fn a_rust_treemap_lays_out_its_rows_and_reports_the_node_under_the_pointer() {
    let mut config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<Market>())
    };
    config.environment.os = Os::MacOs;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.first_render().unwrap();
    app.wait_for("No node").unwrap();
    // Each leaf named, with its value; a group's value is its leaves' sum.
    app.wait_for("4300B").unwrap();
    app.wait_for("JPM").unwrap();
    // The middle of the map (150): inside Technology (8,000 of 8,830, 270
    // wide), right of NVIDIA (4,300 of its 8,000, 145 wide): Microsoft.
    app.hover("label:Market map").unwrap();
    app.wait_for("Node MSFT").unwrap();
}

/// What a data update records: how many drawings each mark's canvas
/// records per update, a grid, an area, a line and a y axis over rows the
/// app swaps, and the time of an update turn.
mod update {
    use std::{
        collections::HashMap,
        rc::Rc,
        sync::Mutex,
        time::{Duration, Instant},
    };

    use nsh_base::plot::{
        AxisLabelPlacement, AxisPlacement, Curve, PlotMotion, area, grid, line,
        observe_mark_drawings, plot, plot_axis,
    };
    use nsh_core::{
        ApproxTextEngine, Core, EventKind, EventPayload, MountItem, ROOT_ID, Size,
        element::{JsEvent, RowAccessor, Rows, Timing},
        platform::{Idiom, Os},
        prelude::*,
    };
    use nsh_engine::EngineConfig;
    use nsh_testing::Headless;

    /// The canvases' drawings, by canvas, since it was last emptied.
    type Tally = Mutex<Vec<u64>>;

    /// `n + turn` rows whose values differ with `turn`, over a range that
    /// differs too: each swap adds a row (as live data does, which moves
    /// each row along x) and moves the y domain.
    fn rows(n: usize, turn: usize) -> Rows {
        let n = n + turn;
        let (phase, height) = (turn as f64 * 0.7, 100.0 + 60.0 * (turn % 3) as f64);
        let values = (0..n)
            .map(|i| 200.0 + height * (i as f64 * 0.3 + phase).sin())
            .collect();
        Rows::from_columns(n, [("v".into(), values)])
    }

    /// A plot of about `n` rows that swaps them for the next on each press
    /// of it, moving its domain over `motion.update` with `moving`; each
    /// drawing its marks record goes to `tally`.
    fn updated(n: usize, moving: bool, tally: &'static Tally) -> impl IntoElement {
        observe_mark_drawings(Some(Rc::new(move |canvas| {
            tally.lock().unwrap().push(canvas);
        })));
        cleanup(|| observe_mark_drawings(None));
        let sets = [rows(n, 0), rows(n, 1), rows(n, 2)];
        let turn = signal(0usize);
        let motion = moving.then(|| PlotMotion {
            update: Some(Timing {
                duration_ms: 200.0,
                ..Timing::default()
            }),
            ..PlotMotion::default()
        });
        view()
            .label("Next")
            .w(px(360.0))
            .h(px(200.0))
            .on_press(move || turn.update(|t| *t += 1))
            .child(
                plot()
                    .data(move || sets[turn.get() % sets.len()].clone())
                    .y(RowAccessor::key("v"))
                    .w(px(300.0))
                    .h(px(160.0))
                    .motion(motion)
                    .child(grid())
                    .child(area().curve(Curve::Linear))
                    .child(line())
                    // Its labels inside: outside, the plot keeps them
                    // within its edges, laying the scale out again once
                    // they are laid out for the new ticks.
                    .child(
                        plot_axis()
                            .placement(AxisPlacement::Left)
                            .label_placement(AxisLabelPlacement::Inside),
                    ),
            )
    }

    static STILL: Tally = Mutex::new(Vec::new());
    static MOVING: Tally = Mutex::new(Vec::new());

    #[component]
    fn Still() -> impl IntoElement {
        updated(7, false, &STILL)
    }

    #[component]
    fn Moving() -> impl IntoElement {
        updated(7, true, &MOVING)
    }

    /// The drawings recorded since the last call, by canvas.
    fn drawn(tally: &Tally) -> HashMap<u64, usize> {
        let mut by = HashMap::new();
        for canvas in tally.lock().unwrap().drain(..) {
            *by.entry(canvas).or_insert(0) += 1;
        }
        by
    }

    /// The drawings each canvas records on each of three data updates.
    fn drawings_per_update(root: nsh_core::element::Root, tally: &Tally) -> Vec<Vec<usize>> {
        let mut config = EngineConfig {
            viewport: Size::new(px(390.0), px(844.0)),
            ..EngineConfig::new(root)
        };
        config.environment.os = Os::MacOs;
        config.environment.idiom = Idiom::Desktop;
        let mut app = Headless::start(config).expect("the engine starts");
        app.first_render().unwrap();
        app.settle();
        drawn(tally);
        (0..3)
            .map(|_| {
                // Settled: a move over `motion.update` has ended too.
                app.press("label:Next").unwrap();
                let mut counts: Vec<_> = drawn(tally).into_iter().collect();
                counts.sort();
                counts.into_iter().map(|(_, n)| n).collect()
            })
            .collect()
    }

    /// A data update records each mark's drawing once, in the pass that
    /// reads the new rows: never the new rows' places with the old rows'
    /// values, nor again once the domain's move starts. A move records
    /// once more when it ends, at rest.
    #[test]
    fn a_data_update_records_each_mark_once() {
        let still = drawings_per_update(nsh_testing::windowed_root::<Still>(), &STILL);
        let moving = drawings_per_update(nsh_testing::windowed_root::<Moving>(), &MOVING);
        println!("drawings per canvas per update: {still:?}; moving: {moving:?}");
        // The grid, the area and the line.
        assert_eq!(still, vec![vec![1; 3]; 3]);
        assert_eq!(moving, vec![vec![2; 3]; 3]);
    }

    thread_local! {
        static BENCH_N: std::cell::Cell<(usize, bool)> = const { std::cell::Cell::new((0, false)) };
    }

    static BENCH: Tally = Mutex::new(Vec::new());

    #[component]
    fn Bench() -> impl IntoElement {
        let (n, moving) = BENCH_N.get();
        updated(n, moving, &BENCH)
    }

    /// Commits and hands the core's events to the components (a layout
    /// listener's frame, a view's new frame), as the engine does, until
    /// none comes: the mount items its commits sent.
    fn pump(core: &mut Core<ApproxTextEngine>) -> usize {
        let (mut events, mut items) = (Vec::new(), 0);
        loop {
            items += core.commit().map_or(0, |batch| batch.items.len());
            core.take_events(&mut events);
            if events.is_empty() {
                return items;
            }
            for event in events.drain(..) {
                match event {
                    JsEvent::Event(id, kind, payload) => {
                        core.component_event(id, kind, &payload);
                    }
                    JsEvent::LayoutListener {
                        host,
                        id,
                        listener,
                        frame,
                    } => core.component_layout(host, id, &listener, frame),
                    _ => {}
                }
            }
        }
    }

    /// Times `updates` data updates of a plot of `n` rows (the press and
    /// the commits that send what it changed) and counts the drawings the
    /// marks recorded and the mount items sent.
    fn bench_updates(n: usize, moving: bool, updates: usize) -> (Vec<Duration>, usize, usize) {
        BENCH_N.set((n, moving));
        let mut core = Core::new(ApproxTextEngine, Size::new(px(390.0), px(844.0)));
        core.mount_root(&nsh_testing::windowed_root::<Bench>());
        let batch = core.commit().expect("the first frame");
        let host = batch
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::Insert {
                    parent: ROOT_ID,
                    child,
                    ..
                } => Some(*child),
                _ => None,
            })
            .expect("the root's host");
        // The layout's size reaches the marks: they draw.
        pump(&mut core);
        assert!(!drawn(&BENCH).is_empty(), "the marks drew");
        let mut items = 0;
        let mut times = Vec::with_capacity(updates);
        for _ in 0..updates {
            let start = Instant::now();
            assert!(core.component_event(host, EventKind::Press, &EventPayload::None));
            items += pump(&mut core);
            times.push(start.elapsed());
        }
        let drawings = drawn(&BENCH).values().sum::<usize>();
        (times, drawings, items)
    }

    /// `cargo test --release -p nsh-base --test base bench_plot_update --
    /// --ignored --nocapture`: the update turn of a plot with a grid, an
    /// area, a line and a y axis over 10,000 rows, its drawings and mount
    /// items.
    #[test]
    #[ignore = "a benchmark; run it in release with --ignored --nocapture"]
    fn bench_plot_update() {
        let updates = 100;
        println!("median ms / mean ms per update | drawings | mount items per update");
        for (name, moving) in [("10k rows", false), ("10k rows, motion.update", true)] {
            let (mut times, drawings, items) = bench_updates(10_000, moving, updates);
            let ms = |d: &Duration| d.as_secs_f64() * 1000.0;
            let mean = times.iter().map(ms).sum::<f64>() / times.len() as f64;
            times.sort();
            let median = ms(&times[times.len() / 2]);
            println!(
                "{name:<26} {median:>8.3} / {mean:>8.3} | {:>5.2} drawings | {:>7.1} items",
                drawings as f64 / updates as f64,
                items as f64 / updates as f64,
            );
        }
    }
}
