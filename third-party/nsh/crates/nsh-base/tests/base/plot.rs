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
use nsh_testing::{DragOptions, Headless};

#[component]
fn DirectedAxes() -> impl IntoElement {
    use nsh_base::plot::{AxisLabelPlacement::*, AxisPlacement::*, Scale, TickFormat, plot_axis};
    let rtl = signal(false);
    let axis = |edge, side, tick, label: &'static str| {
        plot_axis()
            .placement(edge)
            .label_placement(side)
            .tick_values(vec![tick])
            .format(TickFormat::from_fn(move |_, _| label.into()))
    };
    view()
        .items_center()
        .child(view().on_press(move || rtl.set(true)).child(text("Flip")))
        .child(
            view()
                .direction(move || {
                    if rtl.get() {
                        LayoutDirection::Rtl
                    } else {
                        LayoutDirection::Ltr
                    }
                })
                .child(
                    plot()
                        .accessibility_label("Axes")
                        .w(px(200.0))
                        .h(px(100.0))
                        .data(Rows::from_columns(2, [("value".into(), vec![0.0, 10.0])]))
                        .y_scale(Scale::Linear {
                            domain: Some([0.0, 10.0]),
                            reverse: false,
                        })
                        .child(axis(Left, Outside, 5.0, "10 ק״מ"))
                        .child(axis(Left, Inside, 5.0, "Left inside"))
                        .child(axis(Right, Inside, 5.0, "Right inside"))
                        .child(axis(Right, Outside, 5.0, "Right outside"))
                        .child(axis(Bottom, Outside, 0.0, "First tick"))
                        .child(axis(Bottom, Outside, 1.0, "Last tick")),
                ),
        )
}

#[test]
fn physical_axis_edges_preserve_label_paragraph_direction() {
    let mut app = Headless::start(EngineConfig::new(
        nsh_testing::windowed_root::<DirectedAxes>(),
    ))
    .unwrap();
    let paragraph = Arc::new(Mutex::new(None));
    let observed = paragraph.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::Text { text, .. } = item
                && text.text == "10 ק״מ"
            {
                *observed.lock().unwrap() = Some(text.writing_direction.unwrap_or(text.rtl));
            }
        }
    });
    app.first_render().unwrap();
    app.wait_for("Last tick").unwrap();
    for rtl in [false, true] {
        if rtl {
            app.press("text:Flip").unwrap();
        }
        let bounds = |selector| app.screen().layout(selector).unwrap().unwrap().bounds;
        let plot = bounds("label:Axes");
        assert_eq!(bounds("text:10 ק״מ").right(), plot.left());
        assert_eq!(bounds("text:Left inside").left(), plot.left());
        assert_eq!(bounds("text:Right inside").right(), plot.right());
        assert_eq!(bounds("text:Right outside").left(), plot.right());
        assert_eq!(bounds("text:First tick").left(), plot.left());
        assert_eq!(bounds("text:Last tick").right(), plot.right());
        assert_eq!(*paragraph.lock().unwrap(), Some(rtl));
    }
}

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

/// `Week` on `os` and `idiom`.
fn week_on(os: Os, idiom: Idiom) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<Week>())
    };
    config.environment.os = os;
    config.environment.idiom = idiom;
    let mut app = Headless::start(config).expect("the engine starts");
    app.first_render().unwrap();
    app.wait_for("No day").unwrap();
    app
}

#[test]
fn a_finger_dragged_across_a_plot_scrubs_it_until_it_lifts() {
    for os in [Os::Ios, Os::Android] {
        let mut app = week_on(os, Idiom::Phone);
        // From the middle (the fourth day) a finger moves 60 points right:
        // the hover follows it to the fifth day, 50 points a day.
        app.drag_and_hold(
            "label:Visitors per day",
            point(px(60.0), px(0.0)),
            DragOptions::default(),
        )
        .unwrap();
        app.wait_for("Day 4").unwrap();
        // Back to the left: the second day.
        app.drag_and_hold(
            "label:Visitors per day",
            point(px(-110.0), px(0.0)),
            DragOptions::default(),
        )
        .unwrap();
        app.wait_for("Day 1").unwrap();
        // Lifting the finger ends the hover.
        app.drop_held().unwrap();
        app.wait_for("No day").unwrap();
    }
}

#[test]
fn a_finger_swiping_up_a_plot_does_not_scrub_it() {
    // A vertical swipe fails the plot's pan: the scroll view around a plot
    // keeps it.
    let mut app = week_on(Os::Ios, Idiom::Phone);
    app.drag_and_hold(
        "label:Visitors per day",
        point(px(0.0), px(-60.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("No day").unwrap();
}

#[test]
fn a_mouse_drag_across_a_plot_does_not_hover() {
    // The mouse hovers with no button down; its drags leave the hover
    // where it was.
    let mut app = week_on(Os::MacOs, Idiom::Desktop);
    app.drag_and_hold(
        "label:Visitors per day",
        point(px(60.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("No day").unwrap();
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

#[component]
fn DynamicPlot() -> impl IntoElement {
    let hovered = signal(None::<u32>);
    let history = signal(Vec::<String>::new());
    // Drive `data` length and `interactive` from ambient environment fields so
    // toggling them does not press another view and steal focus or pointer hover.
    let rows = computed(|| {
        let scale = nsh_core::element::font_scale();
        if scale >= 1.9 {
            Rows::from_columns(0, [("v".into(), Vec::<f64>::new())])
        } else if scale >= 1.4 {
            Rows::from_columns(2, [("v".into(), vec![10.0, 20.0])])
        } else {
            Rows::from_columns(
                7,
                [("v".into(), vec![10.0, 20.0, 30.0, 40.0, 50.0, 60.0, 70.0])],
            )
        }
    });
    let interactive = move || !nsh_core::element::reduce_motion();
    view()
        .child(
            plot()
                .test_id("dynamic-plot")
                .data(move || rows.get())
                .y(RowAccessor::key("v"))
                .interactive(interactive)
                .accessibility_label("Dynamic series")
                .w(px(300.0))
                .h(px(120.0))
                .stroke_width(px(2.0))
                .on_hover_change(move |index: &Option<u32>| {
                    hovered.set(*index);
                    history.update(|h| {
                        h.push(match index {
                            Some(i) => i.to_string(),
                            None => "none".to_owned(),
                        });
                    });
                })
                .child(line().curve(Curve::Linear).stroke_color(rgb(0x3366ff))),
        )
        .child(text(move || match hovered.get() {
            Some(row) => format!("Hovered {row}"),
            None => "Hovered none".to_owned(),
        }))
        .child(text(move || {
            format!("History [{}]", history.get().join(", "))
        }))
}

#[test]
fn clearing_data_or_disabling_interactive_clears_stale_hover() {
    let mut config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<DynamicPlot>())
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.first_render().unwrap();
    app.wait_for("Hovered none").unwrap();
    let plot_id = app.screen().id("id:dynamic-plot").unwrap();

    // Hover row 3 (middle of 7 rows), then shorten `data` to 2 rows:
    // the stale out-of-range hover must clear and emit HoverChange(None).
    app.hover("label:Dynamic series").unwrap();
    app.wait_for("Hovered 3").unwrap();
    app.set_environment("shrink", |env| env.font_scale = 1.5)
        .unwrap();
    app.wait_for("Hovered none").unwrap();

    // Hover row 1 (in the 2-row dataset), then clear `data` to empty:
    // the hover must clear again.
    app.press_key("tab").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("Hovered 0").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("Hovered 1").unwrap();
    app.set_environment("empty", |env| env.font_scale = 2.0)
        .unwrap();
    app.wait_for("Hovered none").unwrap();

    // Restore 7 rows, select row 0 via keyboard, then disable `interactive`
    // while focused: the plot must blur and emit HoverChange(None).
    app.set_environment("restore", |env| env.font_scale = 1.0)
        .unwrap();
    app.settle();
    app.press_key("right").unwrap();
    app.wait_for("Hovered 0").unwrap();

    app.clear_commands();
    app.set_environment("non-interactive", |env| env.reduce_motion = true)
        .unwrap();
    app.wait_for("Hovered none").unwrap();
    app.settle();
    assert!(
        app.screen()
            .commands()
            .iter()
            .any(|(id, cmd)| *id == plot_id && *cmd == nsh_core::Command::Blur),
        "turning interactive off while focused must issue Command::Blur"
    );

    // Re-enabling `interactive` must not resurrect the cleared hover or focus;
    // focusing and stepping again works normally.
    app.set_environment("interactive", |env| env.reduce_motion = false)
        .unwrap();
    app.settle();
    assert!(app.shows("Hovered none"));
    app.press_key("tab").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("Hovered 0").unwrap();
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
        // On a manual clock: a step runs the frames a move asks for until
        // it ends, so its drawing at rest counts in its own update however
        // slow the machine is, not in the next one.
        let mut config = EngineConfig {
            viewport: Size::new(px(390.0), px(844.0)),
            clock: nsh_engine::Clock::manual(std::time::SystemTime::now()),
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

/// Lines and areas of more rows than the plot has device pixel columns:
/// what they draw against the points they go through, and what a data
/// update of such a plot costs.
mod dense {
    use std::{
        sync::{Mutex, MutexGuard, PoisonError},
        time::{Duration, Instant},
    };

    use nsh_base::plot::{AreaY0, Curve, Scale, area, line, plot};
    use nsh_core::{
        ApproxTextEngine, Core, EventKind, EventPayload, MountItem, ROOT_ID, Size,
        canvas::{CanvasOp, Drawing, Num, PathOp},
        element::{Environment, JsEvent, RowAccessor, Rows},
        platform::{Idiom, Os},
        prelude::*,
    };
    use nsh_engine::EngineConfig;
    use nsh_testing::Headless;

    /// The plot's width and height, and the screen's device pixels per
    /// point: 512 columns, each a whole number of rows of 2^k + 1 rows.
    const WIDTH: f32 = 256.0;
    const HEIGHT: f32 = 160.0;
    const RATIO: f32 = 2.0;

    /// What a [`Dense`] plot draws: its rows, its marks' curve, an area
    /// (a band from `lo` to `v`) rather than a line, and `turn` (each turn
    /// another set of rows, one more of them).
    #[derive(Clone, Copy)]
    struct Case {
        n: usize,
        curve: Curve,
        area: bool,
        both: bool,
    }

    /// The case the next [`Dense`] shows (the headless engine runs it on a
    /// thread of its own), and the lock that keeps the tests showing one
    /// at a time.
    static CASE: Mutex<Case> = Mutex::new(Case {
        n: 0,
        curve: Curve::Linear,
        area: false,
        both: false,
    });
    static SHOWING: Mutex<()> = Mutex::new(());

    /// Makes `case` the next [`Dense`]'s until the guard drops.
    fn show(case: Case) -> MutexGuard<'static, ()> {
        let guard = SHOWING.lock().unwrap_or_else(PoisonError::into_inner);
        *CASE.lock().unwrap_or_else(PoisonError::into_inner) = case;
        guard
    }

    /// A noisy series in [0, 1] (`v`) and a band under it (`lo`), the same
    /// for the same `n` and `turn`.
    fn values(n: usize, turn: usize) -> (Vec<f64>, Vec<f64>) {
        let mut seed = 0x9e37_79b9_u32.wrapping_add(turn as u32);
        let mut noise = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            f64::from(seed) / f64::from(u32::MAX)
        };
        let v: Vec<f64> = (0..n)
            .map(|i| {
                let wave = 0.5 + 0.3 * (i as f64 * 40.0 / n as f64 + turn as f64).sin();
                (wave + 0.2 * (noise() - 0.5)).clamp(0.0, 1.0)
            })
            .collect();
        let lo = v.iter().map(|v| v * (0.4 + 0.3 * noise())).collect();
        (v, lo)
    }

    fn rows(n: usize, turn: usize) -> Rows {
        let (v, lo) = values(n, turn);
        Rows::from_columns(n, [("v".into(), v), ("lo".into(), lo)])
    }

    /// Where row `i` of `n` lands: the rows evenly across the plot, the
    /// values on a y scale from 0 at the bottom to 1 at the top.
    fn place(i: usize, n: usize, v: f64) -> (f32, f32) {
        let x = i as f64 / (n - 1) as f64 * f64::from(WIDTH);
        let y = f64::from(HEIGHT) - v * f64::from(HEIGHT);
        (x as f32, y as f32)
    }

    /// A plot of the case's rows, swapped for the next set on each press.
    #[component]
    fn Dense() -> impl IntoElement {
        let case = *CASE.lock().unwrap_or_else(PoisonError::into_inner);
        let sets = [rows(case.n, 0), rows(case.n + 1, 1), rows(case.n + 2, 2)];
        let turn = signal(0usize);
        let hovered = signal(None::<u32>);
        let mut chart = plot()
            .data(move || sets[turn.get() % sets.len()].clone())
            .y(RowAccessor::key("v"))
            .y_scale(Scale::Linear {
                domain: Some([0.0, 1.0]),
                reverse: false,
            })
            .accessibility_label("Dense")
            .w(px(WIDTH))
            .h(px(HEIGHT))
            .on_hover_change(move |index: &Option<u32>| hovered.set(*index));
        if case.area || case.both {
            chart = chart.child(
                area()
                    .curve(case.curve)
                    .y0(AreaY0::from(RowAccessor::key("lo")))
                    .fill_color(rgba(0x3366ff33)),
            );
        }
        if !case.area || case.both {
            chart = chart.child(line().curve(case.curve).stroke_color(rgb(0x3366ff)));
        }
        view()
            .label("Next")
            .w(px(300.0))
            .h(px(200.0))
            .on_press(move || turn.update(|t| *t += 1))
            .child(chart)
            .child(text(move || match hovered.get() {
                Some(row) => format!("Row {row}"),
                None => "No row".to_owned(),
            }))
    }

    /// Commits and hands the core's events to the components until none
    /// comes; `seen` gets each mount item the commits sent.
    fn pump(core: &mut Core<ApproxTextEngine>, mut seen: impl FnMut(&MountItem)) {
        let mut events = Vec::new();
        loop {
            if let Some(batch) = core.commit() {
                batch.items.iter().for_each(&mut seen);
            }
            core.take_events(&mut events);
            if events.is_empty() {
                return;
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

    /// A core showing the case on a 2x screen, laid out, and the view
    /// whose press swaps the rows.
    fn start(case: Case, mut seen: impl FnMut(&MountItem)) -> (Core<ApproxTextEngine>, u32) {
        let _showing = show(case);
        let mut core = Core::new(ApproxTextEngine, Size::new(px(390.0), px(844.0)));
        core.set_environment(Environment {
            window: Size::new(px(390.0), px(844.0)),
            pixel_ratio: RATIO,
            ..Environment::default()
        });
        core.mount_root(&nsh_testing::windowed_root::<Dense>());
        let batch = core.commit().expect("the first frame");
        batch.items.iter().for_each(&mut seen);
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
        pump(&mut core, seen);
        (core, host)
    }

    /// The marks' drawings once the plot is laid out: the last of each
    /// canvas.
    fn drawings(case: Case) -> Vec<Drawing> {
        let mut last = std::collections::BTreeMap::new();
        start(case, |item| {
            if let MountItem::Canvas { id, drawing } = item {
                last.insert(*id, (**drawing).clone());
            }
        });
        last.into_values().filter(|d| !d.ops.is_empty()).collect()
    }

    /// The vertices of the first path a drawing records (a cubic's end,
    /// its controls left out), and how many of its pieces are cubics.
    fn path(drawing: &Drawing) -> (Vec<(f32, f32)>, usize) {
        let value = |n: &Num| match n {
            Num::Const(v) => *v,
            Num::Slot(_) => panic!("a still plot draws constants"),
        };
        let (mut vertices, mut cubics, mut open) = (Vec::new(), 0, false);
        for op in &drawing.ops {
            match op {
                CanvasOp::BeginPath if !open => open = true,
                CanvasOp::Path(PathOp::MoveTo(x, y) | PathOp::LineTo(x, y)) if open => {
                    vertices.push((value(x), value(y)));
                }
                CanvasOp::Path(PathOp::CubicTo(c)) if open => {
                    cubics += 1;
                    vertices.push((value(&c[4]), value(&c[5])));
                }
                CanvasOp::Fill(..) | CanvasOp::Stroke(..) if open => break,
                _ => {}
            }
        }
        (vertices, cubics)
    }

    /// Of each device pixel column, the first, the last, the lowest and
    /// the highest y of `points` (in order along x).
    fn columns(points: &[(f32, f32)], ratio: f32) -> Vec<(i64, [f32; 4])> {
        let mut out: Vec<(i64, [f32; 4])> = Vec::new();
        for &(x, y) in points {
            let at = (x * ratio).floor() as i64;
            match out.last_mut() {
                Some((c, [_, last, low, high])) if *c == at => {
                    *last = y;
                    *low = low.min(y);
                    *high = high.max(y);
                }
                _ => out.push((at, [y, y, y, y])),
            }
        }
        out
    }

    fn assert_same_columns(drawn: &[(f32, f32)], source: &[(f32, f32)]) {
        assert_same_columns_at(drawn, source, RATIO);
    }

    fn assert_same_columns_at(drawn: &[(f32, f32)], source: &[(f32, f32)], ratio: f32) {
        let (drawn, source) = (columns(drawn, ratio), columns(source, ratio));
        assert_eq!(drawn.len(), source.len(), "the same columns");
        for ((c, d), (s_c, s)) in drawn.iter().zip(&source) {
            assert_eq!(c, s_c);
            for (d, s) in d.iter().zip(s) {
                assert!(
                    (d - s).abs() < 1e-3,
                    "column {c}: {d:?} drawn, {s:?} in the rows"
                );
            }
        }
    }

    /// The points of the case's first rows, the top edge's (`v`) or the
    /// bottom edge's (`lo`).
    fn source(n: usize, low: bool) -> Vec<(f32, f32)> {
        let (v, lo) = values(n, 0);
        let ys = if low { lo } else { v };
        ys.iter()
            .enumerate()
            .map(|(i, &v)| place(i, n, v))
            .collect()
    }

    /// A line of 2^16 + 1 rows across 512 device columns draws the same
    /// first, last, lowest and highest point in every column as the rows
    /// have, straight or smooth, in a few points per column.
    #[test]
    fn a_dense_line_covers_the_pixels_of_all_its_rows() {
        let n = 65_537;
        for curve in [Curve::Linear, Curve::Natural, Curve::StepAfter] {
            let drawn = drawings(Case {
                n,
                curve,
                area: false,
                both: false,
            });
            assert_eq!(drawn.len(), 1, "the line's canvas");
            let (vertices, cubics) = path(&drawn[0]);
            let source = source(n, false);
            // A step's corners hold the previous point's y at the next
            // one's x: its points are every other vertex after the first.
            let vertices: Vec<_> = match curve {
                Curve::StepAfter => vertices.iter().copied().step_by(2).collect(),
                _ => vertices,
            };
            assert_same_columns(&vertices, &source);
            assert!(
                vertices.len() <= 4 * 513,
                "{curve:?}: {} points",
                vertices.len()
            );
            // Smooth only between columns: a cubic per column at most.
            assert!(cubics <= 512, "{curve:?}: {cubics} cubics");
        }
    }

    /// A dense line draws again for a new pixel ratio (its window moved to
    /// another screen): as finely as the new screen shows it.
    #[test]
    fn a_dense_line_follows_the_pixel_ratio() {
        let n = 65_537;
        let case = Case {
            n,
            curve: Curve::Natural,
            area: false,
            both: false,
        };
        let (mut core, _) = start(case, |_| {});
        core.set_environment(Environment {
            window: Size::new(px(390.0), px(844.0)),
            pixel_ratio: 1.0,
            ..Environment::default()
        });
        let mut drawn = None;
        pump(&mut core, |item| {
            if let MountItem::Canvas { drawing, .. } = item {
                drawn = Some((**drawing).clone());
            }
        });
        let (vertices, _) = path(&drawn.expect("the line draws again"));
        assert_same_columns_at(&vertices, &source(n, false), 1.0);
        assert!(vertices.len() <= 4 * 257, "{} points", vertices.len());
    }

    /// A band of 2^16 + 1 rows: both its edges keep each column's first,
    /// last, lowest and highest point, at the same rows.
    #[test]
    fn a_dense_band_covers_the_pixels_of_both_its_edges() {
        let n = 65_537;
        let drawn = drawings(Case {
            n,
            curve: Curve::Natural,
            area: true,
            both: false,
        });
        assert_eq!(drawn.len(), 1, "the area's canvas");
        let (vertices, _) = path(&drawn[0]);
        // The top edge to its last point (at the right edge), then the
        // bottom edge from there back to the first.
        let end = vertices
            .iter()
            .position(|&(x, _)| x == WIDTH)
            .expect("the top edge's end");
        let top = &vertices[..=end];
        let mut bottom = vertices[end + 1..].to_vec();
        bottom.reverse();
        assert_same_columns(top, &source(n, false));
        assert_same_columns(&bottom, &source(n, true));
        assert_eq!(top.len(), bottom.len(), "a bottom point under each top one");
        for (t, b) in top.iter().zip(&bottom) {
            assert_eq!(t.0, b.0);
        }
    }

    /// Up to a row per device column, a line and a band draw every row,
    /// with the curve between each two.
    #[test]
    fn a_sparse_series_draws_every_row() {
        let n = 257;
        for (area, curve) in [
            (false, Curve::Natural),
            (true, Curve::Natural),
            (false, Curve::Linear),
        ] {
            let drawn = drawings(Case {
                n,
                curve,
                area,
                both: false,
            });
            let (vertices, cubics) = path(&drawn[0]);
            let source = source(n, false);
            let top = &vertices[..n];
            for (d, s) in top.iter().zip(&source) {
                assert!(
                    (d.0 - s.0).abs() < 1e-3 && (d.1 - s.1).abs() < 1e-3,
                    "{d:?} {s:?}"
                );
            }
            let expected = match (area, curve) {
                (_, Curve::Linear) => 0,
                (false, _) => n - 1,
                // Both edges.
                (true, _) => 2 * (n - 1),
            };
            assert_eq!(cubics, expected, "{area} {curve:?}");
        }
    }

    /// The hover finds the row under the pointer among all the rows, not
    /// only those a dense line draws: the middle one of 2^16 + 1.
    #[test]
    fn a_dense_line_hovers_its_exact_row() {
        let _showing = show(Case {
            n: 65_537,
            curve: Curve::Natural,
            area: false,
            both: true,
        });
        let mut config = EngineConfig {
            viewport: Size::new(px(390.0), px(844.0)),
            ..EngineConfig::new(nsh_testing::windowed_root::<Dense>())
        };
        config.environment.os = Os::MacOs;
        config.environment.idiom = Idiom::Desktop;
        config.environment.pixel_ratio = RATIO;
        let mut app = Headless::start(config).expect("the engine starts");
        app.first_render().unwrap();
        app.wait_for("No row").unwrap();
        app.hover("label:Dense").unwrap();
        app.wait_for("Row 32768").unwrap();
    }

    /// Times `updates` data updates of a line and an area (both smooth)
    /// over about `n` rows, and counts the operations of the drawings they
    /// mount per update.
    fn bench_updates(n: usize, updates: usize) -> (Vec<Duration>, usize) {
        let case = Case {
            n,
            curve: Curve::Natural,
            area: false,
            both: true,
        };
        let (mut core, host) = start(case, |_| {});
        let mut ops = 0;
        let mut times = Vec::with_capacity(updates);
        for _ in 0..updates {
            let start = Instant::now();
            assert!(core.component_event(host, EventKind::Press, &EventPayload::None));
            pump(&mut core, |item| {
                if let MountItem::Canvas { drawing, .. } = item {
                    ops += drawing.ops.len();
                }
            });
            times.push(start.elapsed());
        }
        (times, ops / updates)
    }

    /// `cargo test --release -p nsh-base --test base bench_plot_dense --
    /// --ignored --nocapture`: the data update turn of a 256 pt wide plot
    /// on a 2x screen with a smooth line and a smooth area over 200 to
    /// 100,000 rows, and the operations of the drawings it mounts.
    #[test]
    #[ignore = "a benchmark; run it in release with --ignored --nocapture"]
    fn bench_plot_dense() {
        println!("rows | median ms / mean ms per update | drawing ops per update");
        for (n, updates) in [(200, 400), (1_000, 200), (10_000, 100), (100_000, 30)] {
            let (mut times, ops) = bench_updates(n, updates);
            let ms = |d: &Duration| d.as_secs_f64() * 1000.0;
            let mean = times.iter().map(ms).sum::<f64>() / times.len() as f64;
            times.sort();
            let median = ms(&times[times.len() / 2]);
            println!("{n:>7} {median:>9.3} / {mean:>9.3} | {ops:>7} ops");
        }
    }
}
