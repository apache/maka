//! `Terminal`: reports its size in cells once it is laid out, whatever that
//! size is, the one its emulator starts at (80 × 24) included.

use nsh_base::{Terminal, TerminalApi, TerminalEvent, terminal};
use nsh_core::{Size, element::measure_text, prelude::*};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

#[derive(Clone, PartialEq, Props)]
struct HarnessProps {
    /// How many of the terminal's columns its box is wide.
    cols: u16,
}

/// A terminal in a box `cols` of its cells wide and 24 rows high (half a
/// cell over each way, so rounding never loses one), and the sizes it
/// reported.
#[component]
fn Harness(props: HarnessProps) -> impl IntoElement {
    let sizes = signal(Vec::<String>::new());
    let cell = measure_text("13px monospace", "0000000000") / 10.0;
    view()
        .child(
            view()
                .w(Length::from(cell * (props.cols as f32 + 0.5)))
                .h(px(18.0 * 24.5))
                .child(terminal().font_family("monospace").flex_1().on_resize(
                    move |e: &TerminalEvent| {
                        if let TerminalEvent::Resize(cols, rows) = e {
                            sizes.update(|s| s.push(format!("{cols}x{rows}")));
                        }
                    },
                )),
        )
        .child(text(move || format!("Sizes {}", sizes.get().join(", "))))
}

fn start(cols: u16) -> Headless {
    let config = EngineConfig {
        viewport: Size::new(px(1200.0), px(800.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Harness>(move || {
            HarnessProps { cols }
        }))
    };
    Headless::start(config).expect("the engine starts")
}

#[test]
fn the_first_layout_reports_the_size_even_at_the_one_the_emulator_starts_at() {
    let mut app = start(80);
    app.wait_for("text:Sizes 80x24").unwrap();
    let mut wider = start(81);
    wider.wait_for("text:Sizes 81x24").unwrap();
}

/// A terminal whose box widens a column every 10ms from 80 to 90, as a
/// split's handle dragged across it does, and the sizes it reported.
#[component]
fn Dragged(_props: HarnessProps) -> impl IntoElement {
    let sizes = signal(Vec::<String>::new());
    let cols = signal(80u16);
    let cell = measure_text("13px monospace", "0000000000") / 10.0;
    let _drag = set_interval(std::time::Duration::from_millis(10), move || {
        if cols.get_untracked() < 90 {
            cols.update(|c| *c += 1);
        }
    });
    view()
        .child(
            view()
                .w(move || Length::from(cell * (cols.get() as f32 + 0.5)))
                .h(px(18.0 * 24.5))
                .child(terminal().font_family("monospace").flex_1().on_resize(
                    move |e: &TerminalEvent| {
                        if let TerminalEvent::Resize(cols, rows) = e {
                            sizes.update(|s| s.push(format!("{cols}x{rows}")));
                        }
                    },
                )),
        )
        .child(text(move || format!("Sizes {}", sizes.get().join(", "))))
}

#[test]
fn a_drag_resizes_the_terminal_once_it_settles_not_at_every_column() {
    let config = EngineConfig {
        viewport: Size::new(px(1200.0), px(800.0)),
        // The drag widens the box a column every 10 ms of the app's time
        // and the terminal applies a size once it has held 80 ms. A manual
        // clock runs those timers in order whatever the machine is doing,
        // so a busy machine cannot stretch one drag step past the settle
        // and apply an intermediate size.
        clock: nsh_engine::Clock::manual(std::time::SystemTime::now()),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Dragged>(|| {
            HarnessProps { cols: 80 }
        }))
    };
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Sizes 80x24").unwrap();
    app.run_for(std::time::Duration::from_millis(400)).unwrap();
    app.wait_for("text:Sizes 80x24, 90x24").unwrap();
}

/// A terminal whose ref takes raw byte slices split mid-character and
/// mid-escape-sequence, displaying the emulator text and last title.
#[component]
fn ByteFeed(_props: HarnessProps) -> impl IntoElement {
    let term_ref = component_ref::<Terminal>();
    let title = signal(String::new());
    let output = signal(String::new());
    view()
        .child(
            view().w(px(400.0)).h(px(18.0 * 5.0)).child(
                terminal()
                    .font_family("monospace")
                    .component_ref(&term_ref)
                    .flex_1()
                    .on_title_change(move |t: &SharedString| title.set(t.to_string())),
            ),
        )
        .child(
            view()
                .test_id("write")
                .w(px(40.0))
                .h(px(20.0))
                .on_press(move || {
                    let Some(api) = term_ref.api::<TerminalApi>() else {
                        return;
                    };
                    let utf8 = "你好".as_bytes();
                    api.write_bytes(b"");
                    api.write_bytes(&utf8[..2]);
                    api.write_bytes(&utf8[2..4]);
                    api.write_bytes(&utf8[4..]);
                    api.write_bytes(b"\x1b]0;Bu");
                    api.write_bytes(b"ild\x07");
                    output.set(api.text().trim_end().to_owned());
                }),
        )
        .child(text(move || {
            format!("Out {} Title {}", output.get(), title.get())
        }))
}

#[test]
fn write_bytes_feeds_split_utf8_and_escape_chunks_without_corruption() {
    let config = EngineConfig {
        viewport: Size::new(px(600.0), px(400.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<ByteFeed>(|| {
            HarnessProps { cols: 80 }
        }))
    };
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("id:write").unwrap();
    app.press("id:write").unwrap();
    app.wait_for("text:Out 你好 Title Build").unwrap();
}

/// How a terminal's tab is held while another shows.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Held {
    /// `display: none`: no size, no layout.
    Collapsed,
    /// `visibility: hidden`: laid out at its size, not drawn.
    Laid,
}

#[derive(Clone, PartialEq, Props)]
struct TabsProps {
    tabs: usize,
    /// Whether hidden tabs stay laid out (`visibility: hidden`).
    laid: bool,
}

/// `tabs` terminals stacked in one box, the first shown, the others held as
/// `laid` says. Presses: `show-<i>` shows terminal `i`, `fill` writes 500
/// lines to each, `widen` and `narrow` change the box's width. The text
/// lists the sizes each terminal reported.
#[component]
fn Tabs(props: TabsProps) -> impl IntoElement {
    let shown = signal(0usize);
    let wide = signal(false);
    let sizes = signal(Vec::<String>::new());
    let refs: Vec<_> = (0..props.tabs)
        .map(|_| component_ref::<Terminal>())
        .collect();
    let mut stack = view()
        .w(move || px(if wide.get() { 640.0 } else { 600.0 }))
        .h(px(18.0 * 24.5));
    for (i, term_ref) in refs.iter().enumerate() {
        let laid = props.laid;
        stack = stack.child(
            view()
                .absolute()
                .inset_0()
                .style_with(move |s| match (shown.get() == i, laid) {
                    (true, _) => s,
                    (false, false) => s.hidden(),
                    (false, true) => s.invisible(),
                })
                .child(
                    terminal()
                        .font_family("monospace")
                        .component_ref(term_ref)
                        .flex_1()
                        .on_resize(move |e: &TerminalEvent| {
                            if let TerminalEvent::Resize(cols, rows) = e {
                                sizes.update(|s| s.push(format!("{i}={cols}x{rows}")));
                            }
                        }),
                ),
        );
    }
    let mut shows = view().flex_row();
    for i in 0..props.tabs {
        shows = shows.child(
            view()
                .test_id(&format!("show-{i}"))
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || shown.set(i)),
        );
    }
    view()
        .child(stack)
        .child(shows)
        .child(
            view()
                .test_id("fill")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || {
                    for term_ref in &refs {
                        if let Some(api) = term_ref.api::<TerminalApi>() {
                            let lines: String = (0..500)
                                .map(|n| format!("\x1b[32mline {n}\x1b[0m the quick brown fox\r\n"))
                                .collect();
                            api.write(lines);
                        }
                    }
                }),
        )
        .child(
            view()
                .test_id("widen")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || wide.set(true)),
        )
        .child(
            view()
                .test_id("narrow")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || wide.set(false)),
        )
        .child(text(move || format!("Shown {}", shown.get())))
        .child(text(move || format!("Wide {}", wide.get())))
        .child(text(move || format!("Sizes {}", sizes.get().join(", "))))
}

fn start_tabs(tabs: usize, held: Held) -> Headless {
    let config = EngineConfig {
        viewport: Size::new(px(1200.0), px(800.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Tabs>(move || TabsProps {
            tabs,
            laid: held == Held::Laid,
        }))
    };
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("id:fill").unwrap();
    app.press("id:fill").unwrap();
    app.idle(std::time::Duration::from_millis(200)).unwrap();
    app
}

/// Counts the mount items sent from now on.
fn count_items(app: &mut Headless) -> Items {
    let items = Items::default();
    let into = items.clone();
    app.observe(move |_, batch| {
        let mut kinds = into.lock().unwrap();
        for item in &batch.items {
            let name = format!("{item:?}");
            let name = name.split([' ', '(', '{']).next().unwrap_or_default();
            *kinds.entry(name.to_owned()).or_default() += 1;
        }
    });
    items
}

/// The mount items sent, by kind.
type Items = std::sync::Arc<std::sync::Mutex<std::collections::BTreeMap<String, usize>>>;

fn total(items: &Items) -> usize {
    items.lock().unwrap().values().sum()
}

fn sizes_reported(app: &Headless) -> String {
    app.screen()
        .texts()
        .into_iter()
        .find(|t| t.starts_with("Sizes"))
        .unwrap_or_default()
        .to_owned()
}

/// The mount items and the time a terminal's tab takes to show again (its
/// two tabs both shown once already), and the sizes reported meanwhile.
fn reshow(held: Held) -> (usize, std::time::Duration, String, String) {
    let mut app = start_tabs(2, held);
    let items = count_items(&mut app);
    let first = sizes_reported(&app);
    for tab in ["id:show-1", "id:show-0"] {
        app.press(tab).unwrap();
        app.idle(std::time::Duration::from_millis(300)).unwrap();
    }
    items.lock().unwrap().clear();
    app.press("id:show-1").unwrap();
    app.idle(std::time::Duration::from_millis(300)).unwrap();
    items.lock().unwrap().clear();
    let start = std::time::Instant::now();
    app.press("id:show-0").unwrap();
    app.wait_for("text:Shown 0").unwrap();
    let took = start.elapsed();
    app.idle(std::time::Duration::from_millis(300)).unwrap();
    println!("{held:?} re-show by kind: {:?}", items.lock().unwrap());
    (total(&items), took, first, sizes_reported(&app))
}

#[test]
fn a_terminal_hidden_and_shown_again_keeps_its_grid() {
    for held in [Held::Collapsed, Held::Laid] {
        let (items, took, first, last) = reshow(held);
        println!("{held:?} re-show: {items} mount items, {took:?} to the frame, {last}");
        // The second terminal's first size came when it first showed.
        assert!(last.starts_with(first.as_str()), "{first} then {last}");
        let reports = |s: &str| s.matches('=').count();
        assert_eq!(reports(&last), 2, "each terminal reported once: {last}");
    }
}

/// A terminal in a box that is open at a width of `0.4` cells (a tab or
/// dock not laid out yet), widened to 80 columns when `open` is pressed.
#[component]
fn Collapsing(_props: HarnessProps) -> impl IntoElement {
    let sizes = signal(Vec::<String>::new());
    let open = signal(false);
    let cell = measure_text("13px monospace", "0000000000") / 10.0;
    view()
        .child(
            view()
                .w(move || Length::from(if open.get() { cell * 80.5 } else { cell * 0.4 }))
                .h(px(18.0 * 24.5))
                .child(terminal().font_family("monospace").flex_1().on_resize(
                    move |e: &TerminalEvent| {
                        if let TerminalEvent::Resize(cols, rows) = e {
                            sizes.update(|s| s.push(format!("{cols}x{rows}")));
                        }
                    },
                )),
        )
        .child(
            view()
                .test_id("open")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || open.set(true)),
        )
        .child(text(move || format!("Sizes {}", sizes.get().join(", "))))
}

#[test]
fn a_box_smaller_than_a_cell_is_no_size_for_the_terminal() {
    let config = EngineConfig {
        viewport: Size::new(px(1200.0), px(800.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Collapsing>(|| {
            HarnessProps { cols: 80 }
        }))
    };
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("id:open").unwrap();
    app.idle(std::time::Duration::from_millis(300)).unwrap();
    assert_eq!(
        sizes_reported(&app),
        "Sizes ",
        "a collapsed box does not shrink the grid to one cell or resize the program"
    );
    app.press("id:open").unwrap();
    app.wait_for("text:Sizes 80x24").unwrap();
}

/// What the core spent laying the box out again over eight `widen` and
/// `narrow` presses, from the engine's own commit timing (not the wall time
/// to a frame): the layout phase of the commits and the whole core's time in
/// them, the longest of the commits (the press's own).
fn layout_time(app: &mut Headless) -> (std::time::Duration, std::time::Duration) {
    let monitor = std::sync::Arc::new(nsh_engine::perf::PerfMonitor::new());
    app.engine()
        .control()
        .set_perf_monitor(Some(monitor.clone()));
    app.idle(std::time::Duration::from_millis(200)).unwrap();
    // The first commits after the monitor is set are not counted (warm-up).
    for _ in 0..6 {
        app.press("id:widen").unwrap();
        app.wait_for("text:Wide true").unwrap();
        app.press("id:narrow").unwrap();
        app.wait_for("text:Wide false").unwrap();
    }
    app.idle(std::time::Duration::from_millis(200)).unwrap();
    let snapshot = monitor.snapshot();
    (snapshot.phases.layout.max, snapshot.layout.max)
}

#[test]
#[ignore = "prints timings: cargo test -p nsh-base --test base term::bench_ -- --ignored --nocapture"]
fn bench_layout_time_with_hidden_terminals() {
    for held in [Held::Collapsed, Held::Laid] {
        for tabs in [1usize, 10, 30] {
            let mut app = start_tabs(tabs, held);
            let (layout, core) = layout_time(&mut app);
            println!("{held:?} {tabs} tabs: layout phase {layout:?}, core {core:?}");
        }
    }
}
