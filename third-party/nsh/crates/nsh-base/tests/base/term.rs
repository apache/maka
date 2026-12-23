//! `Terminal`: sizing, keyboard focus, the cursor and the palette.

use std::time::Duration;

use nsh_base::{Terminal, TerminalAnsi, TerminalApi, TerminalEvent, TerminalPalette, terminal};
use nsh_core::{Color, EventKind, EventPayload, Size, ViewKind, element::measure_text, prelude::*};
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

#[test]
fn blinking_updates_only_the_cursor_and_stops_after_ten_idle_seconds_on_linux() {
    #[component]
    fn Shell() -> impl IntoElement {
        view()
            .w(px(400.0))
            .h(px(90.0))
            .child(terminal().accessibility_label("Shell").flex_1())
    }

    let mut config = EngineConfig::new(nsh_testing::windowed_root::<Shell>());
    config.clock = nsh_engine::Clock::manual(std::time::SystemTime::now());
    config.environment.os = nsh_core::platform::Os::Linux;
    let mut app = Headless::start(config).unwrap();
    app.wait_for("label:Shell").unwrap();
    app.type_text("label:Shell", "a").unwrap();
    app.run_for(Duration::from_millis(100)).unwrap();
    let items = count_items(&mut app);
    app.run_for(Duration::from_millis(1100)).unwrap();
    assert_eq!(items.lock().unwrap().get("ViewStyle"), Some(&2));
    assert_eq!(total(&items), 2);
    app.run_for(Duration::from_secs(9)).unwrap();
    let idle = total(&items);
    app.run_for(Duration::from_secs(2)).unwrap();
    assert_eq!(total(&items), idle);
    app.press_key("left").unwrap();
    let resumed = total(&items);
    app.run_for(Duration::from_millis(600)).unwrap();
    assert_eq!(total(&items), resumed + 1);
}

/// The terminal starts in a collapsed box. Observe focus on the box so
/// removing the input is also visible to the test.
#[component]
fn OptionsHarness() -> impl IntoElement {
    let field = component_ref::<Terminal>();
    let api = move || field.api::<TerminalApi>().unwrap();
    let area = element_ref();
    let other = element_ref();
    let focused = signal(false);
    area.on_focus_in(move || focused.set(true));
    area.on_focus_out(move || focused.set(false));
    let open = signal(false);
    let read_only = signal(false);
    let blink = signal(true);
    let sent = signal(String::new());
    let mut palette = TerminalPalette::default();
    palette.foreground = Some(Color(0x1234_56ff).into());
    palette.background = Some(Color(0x1020_30ff).into());
    let mut ansi = TerminalAnsi::default();
    for (index, color) in ansi.0.iter_mut().enumerate() {
        *color = Color::rgba(index as u8, 0x60, 0x80, 0xff).into();
    }
    palette.ansi = Some(ansi);
    let button = |id: &'static str| view().test_id(id).size(px(20.0));
    view()
        .child(
            view()
                .element_ref(&area)
                .test_id("box")
                .w(px(400.0))
                .h(move || if open.get() { px(90.0) } else { px(0.0) })
                .child(
                    terminal()
                        .component_ref(&field)
                        .accessibility_label("Shell")
                        .read_only(move || read_only.get())
                        .cursor_blink(move || blink.get())
                        .palette(Some(palette))
                        .on_data(move |data: &SharedString| sent.update(|s| s.push_str(data)))
                        .flex_1(),
                ),
        )
        .child(button("open").on_press(move || open.set(true)))
        .child(button("focus").on_press(move || api().focus()))
        .child(
            button("other")
                .element_ref(&other)
                .focusable(true)
                .on_press(move || other.focus()),
        )
        .child(button("toggle").on_press(move || read_only.update(|v| *v = !*v)))
        .child(button("edit").on_press(move || {
            read_only.set(false);
            api().focus();
        }))
        .child(button("blink").on_press(move || blink.update(|v| *v = !*v)))
        .child(button("move").on_press(move || api().write_bytes(b"\x1b[C")))
        .child(button("query").on_press(move || api().write_bytes(b"\x1b[6n")))
        .child(button("launch").on_press(move || {
            let term = api();
            term.write_bytes(b"$ pwd\r\n/work\r\n$ hx main.rs\r\n");
            term.write_bytes(b"\x1b[?1049h\x1b[Hmain.rs\r\nfn ");
            term.write_bytes(b"\x1b[>1u\x1b[=1;1umain() {}");
            term.write_bytes(b"\x1b[?2;1;0S\x1b[>6n\x1b[=6n\x1b[6n");
        }))
        .child(button("quit").on_press(move || {
            api().write_bytes(b"\x1b[?1049l\x1b[<u$ ls\x1b[6n");
        }))
        .child(button("history").on_press(move || {
            api().write((0..30).map(|i| format!("line{i}\r\n")).collect());
        }))
        .child(button("colors").on_press(move || {
            let mut output = String::from("default\r\n");
            for (code, label) in (30..=37).chain(90..=97).zip('A'..='P') {
                output.push_str(&format!("\x1b[{code}m{label}"));
            }
            output.push_str("\r\n\x1b[38;5;196mcube\r\n\x1b[38;2;1;2;3mrgb\r\n\x1b[0;7minverse");
            api().write(output);
        }))
        .child(text(move || {
            if focused.get() {
                "focused"
            } else {
                "unfocused"
            }
        }))
        .child(text(move || {
            format!("Sent [{}]", sent.get().replace('\x1b', "<ESC>"))
        }))
}

fn start_options() -> Headless {
    let mut config = EngineConfig::new(nsh_testing::windowed_root::<OptionsHarness>());
    config.viewport = Size::new(px(650.0), px(600.0));
    config.clock = nsh_engine::Clock::manual(std::time::SystemTime::now());
    config.environment.os = nsh_core::platform::Os::Linux;
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:open").unwrap();
    app
}

#[test]
fn full_screen_program_queries_preserve_the_display_and_shell_prompt() {
    let mut app = start_options();
    app.press("id:open").unwrap();
    app.press("id:launch").unwrap();
    app.wait_for("text:fn main() {}").unwrap();
    assert!(app.shows("main.rs"));
    assert!(!app.shows("$ hx main.rs"));
    assert!(app.shows("Sent [<ESC>[2;13R]"));

    app.press("id:quit").unwrap();
    app.wait_for("text:$ ls").unwrap();
    assert!(app.shows("$ pwd"));
    assert!(app.shows("/work"));
    assert!(app.shows("$ hx main.rs"));
    assert!(!app.shows("fn main() {}"));
    assert!(app.shows("Sent [<ESC>[2;13R<ESC>[4;5R]"));
}

#[test]
fn cursor_follows_focus_input_movement_blink_preferences_and_read_only() {
    let mut app = start_options();
    app.press("id:open").unwrap();
    let cursor = app.screen().id("id:terminal-cursor").unwrap();
    let style = |app: &Headless| {
        app.screen()
            .view_style("id:terminal-cursor")
            .unwrap()
            .unwrap()
    };
    let hidden = |app: &Headless| {
        app.screen()
            .layout_nodes()
            .into_iter()
            .find(|n| n.id == cursor)
            .unwrap()
            .hidden
    };
    let tick = |app: &mut Headless| app.run_for(Duration::from_millis(550)).unwrap();
    let outline = style(&app);
    assert_eq!(outline.border_widths, [px(1.0); 4]);
    assert_eq!(outline.border_colors, [0x1234_5699; 4]);
    assert_eq!(outline.background_color, None);
    app.press("id:focus").unwrap();
    app.wait_for("text:focused").unwrap();
    assert_eq!(style(&app).background_color, Some(0x1234_5699));
    assert_eq!(style(&app).border_widths, [px(0.0); 4]);
    tick(&mut app);
    assert!(hidden(&app));
    app.type_text("label:Shell", "x").unwrap();
    assert!(!hidden(&app));
    tick(&mut app);
    assert!(hidden(&app));
    app.press_key("left").unwrap();
    assert!(!hidden(&app));
    tick(&mut app);
    assert!(hidden(&app));
    let mut paste = PasteEvent::default();
    paste.text = "hello".into();
    app.paste("label:Shell", &paste).unwrap();
    assert!(!hidden(&app));
    tick(&mut app);
    assert!(hidden(&app));
    app.press("id:move").unwrap();
    assert!(!hidden(&app));
    tick(&mut app);
    assert!(hidden(&app));
    app.press("id:blink").unwrap();
    assert!(!hidden(&app));
    tick(&mut app);
    assert!(!hidden(&app));
    app.press("id:blink").unwrap();
    tick(&mut app);
    assert!(hidden(&app));
    app.set_environment("reduced motion", |env| env.reduce_motion = true)
        .unwrap();
    assert!(!hidden(&app));
    tick(&mut app);
    assert!(!hidden(&app));
    app.set_environment("motion", |env| env.reduce_motion = false)
        .unwrap();
    tick(&mut app);
    assert!(hidden(&app));
    app.press("id:other").unwrap();
    app.wait_for("text:unfocused").unwrap();
    assert_eq!(style(&app), outline);
    tick(&mut app);
    assert!(!hidden(&app));
    app.press("id:focus").unwrap();
    app.wait_for("text:focused").unwrap();
    app.press("id:toggle").unwrap();
    app.wait_for("text:unfocused").unwrap();
    assert!(!app.screen().layout_nodes().iter().any(|n| n.id == cursor));
}

#[test]
fn focus_waits_for_layout_and_for_the_input_to_mount_again() {
    let mut app = start_options();
    app.press("id:focus").unwrap();
    app.wait_for("text:unfocused").unwrap();
    app.press("id:open").unwrap();
    app.wait_for("text:focused").unwrap();
    app.press("id:toggle").unwrap();
    app.wait_for("text:unfocused").unwrap();
    app.press("id:edit").unwrap();
    app.wait_for("text:focused").unwrap();
    app.press_key("left").unwrap();
    app.wait_for("text:Sent [<ESC>[D]").unwrap();
}

#[test]
fn read_only_cancels_focus_blocks_input_and_keeps_replies_and_selectable_history() {
    let mut app = start_options();
    app.press("id:focus").unwrap();
    app.press("id:toggle").unwrap();
    app.press("id:open").unwrap();
    app.press("id:focus").unwrap();
    app.press("id:toggle").unwrap();
    app.wait_for("text:unfocused").unwrap();
    app.press_key("left").unwrap();
    app.wait_for("text:Sent []").unwrap();
    app.press("id:focus").unwrap();
    app.wait_for("text:focused").unwrap();
    let old = app.screen().id("label:Shell").unwrap();
    app.press("id:toggle").unwrap();
    app.wait_for("text:unfocused").unwrap();
    assert!(
        !app.screen()
            .layout_nodes()
            .iter()
            .any(|n| n.kind == ViewKind::Input)
    );
    // A final edit from the old input can arrive after the switch.
    app.engine().control().dispatch_event(
        old,
        EventKind::ChangeText,
        EventPayload::Text {
            text: "late".into(),
            count: 1,
        },
    );
    app.press("id:focus").unwrap();
    app.press_key("ctrl+left").unwrap();
    assert!(app.type_text("label:Shell", "x").is_err());
    let mut paste = PasteEvent::default();
    paste.text = "blocked".into();
    assert!(app.paste("label:Shell", &paste).is_err());
    app.press("id:query").unwrap();
    app.wait_for("text:Sent [<ESC>[1;1R]").unwrap();

    app.press("id:history").unwrap();
    let visible = |row: &'static str| {
        move |screen: &nsh_testing::Screen| {
            screen
                .layout(row)
                .unwrap()
                .is_some_and(|layout| (0.0..90.0).contains(&layout.bounds.origin.y.0))
        }
    };
    app.wait_until("last line", Duration::from_secs(3), visible("text:line29"))
        .unwrap();
    assert!(!visible("text:line24")(app.screen()));
    app.wheel("id:box", point(px(0.0), px(-90.0))).unwrap();
    app.wait_until(
        "scrolled up",
        Duration::from_secs(3),
        visible("text:line24"),
    )
    .unwrap();
    assert_eq!(app.screen().in_selectable_view("text:line24"), Ok(true));
    let row = app
        .screen()
        .layout_nodes()
        .into_iter()
        .filter_map(|node| node.text)
        .find(|t| t.text.text.as_str() == "line24")
        .unwrap();
    assert_eq!(row.text.copied_text(0..6), "line24");
}

#[test]
fn palette_overrides_defaults_and_the_sixteen_ansi_colors_only() {
    let mut app = start_options();
    app.press("id:open").unwrap();
    app.press("id:colors").unwrap();
    app.wait_for("text:default").unwrap();
    let screen = app.screen();
    let color = |label: &str| screen.span_style(&format!("text:{label}")).unwrap().color;
    assert_eq!(color("default"), Color(0x1234_56ff));
    let rows = screen
        .layout_nodes()
        .into_iter()
        .find(|n| n.kind == ViewKind::Scroll)
        .unwrap();
    let style = screen
        .view_style(&format!("view:{}", rows.id))
        .unwrap()
        .unwrap();
    assert_eq!(style.background_color, Some(0x1020_30ff));
    assert_eq!(color("inverse"), Color(0x1020_30ff));
    for (index, label) in ('A'..='P').enumerate() {
        assert_eq!(
            color(&label.to_string()),
            Color::rgba(index as u8, 0x60, 0x80, 0xff)
        );
    }
    assert_eq!(color("cube"), Color(0xff00_00ff));
    assert_eq!(color("rgb"), Color(0x0102_03ff));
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

/// A terminal in a box 80 of its 13px cells wide whose font grows to 16px
/// at 50 ms and whose rows to 24 at 60 ms, each in its own turn (two
/// controls, as an app's settings change them), and whose box then narrows
/// to 60 of those cells at 400 ms. The sizes it reported are named: the
/// first `start`, the grid of the new font `font`, then `narrow`.
#[component]
fn Restyled(_props: HarnessProps) -> impl IntoElement {
    let sizes = signal(Vec::<String>::new());
    let font_size = signal(Points(13.0));
    let line_height = signal(Points(18.0));
    let cell = measure_text("13px monospace", "0000000000") / 10.0;
    let font_cell = measure_text("16px monospace", "0000000000") / 10.0;
    let rows = (18.0f32 * 24.5 / 24.0).floor() as u32;
    let grid = move |w: Points| ((w.0 / font_cell.0).floor() as u32, rows);
    let (font, narrow) = (grid(cell * 80.5), grid(cell * 60.5));
    let width = signal(cell * 80.5);
    let _font = set_timeout(std::time::Duration::from_millis(50), move || {
        font_size.set(Points(16.0))
    });
    let _rows = set_timeout(std::time::Duration::from_millis(60), move || {
        line_height.set(Points(24.0))
    });
    let _narrow = set_timeout(std::time::Duration::from_millis(400), move || {
        width.set(cell * 60.5)
    });
    view()
        .child(
            view()
                .w(move || Length::from(width.get()))
                .h(px(18.0 * 24.5))
                .child(
                    terminal()
                        .font_family("monospace")
                        .font_size(move || font_size.get())
                        .line_height(move || line_height.get())
                        .flex_1()
                        .on_resize(move |e: &TerminalEvent| {
                            if let TerminalEvent::Resize(cols, rows) = e {
                                let name = match (*cols, *rows) {
                                    (80, 24) => "start".to_owned(),
                                    size if size == font => "font".to_owned(),
                                    size if size == narrow => "narrow".to_owned(),
                                    _ => format!("{cols}x{rows}"),
                                };
                                sizes.update(|s| s.push(name));
                            }
                        }),
                ),
        )
        .child(text(move || format!("Sizes {}", sizes.get().join(", "))))
}

/// A font change sizes the grid again through the terminal's own effect;
/// the wait for the size to settle is the terminal's, so the effect
/// running again for the second change (the rows after the font) does not
/// cancel it, which left the size pending for good: no resize for the
/// font, nor for any later layout (issue #6210).
#[test]
fn a_font_change_in_two_steps_resizes_the_terminal_and_later_layouts_still_do() {
    let config = EngineConfig {
        viewport: Size::new(px(1200.0), px(800.0)),
        clock: nsh_engine::Clock::manual(std::time::SystemTime::now()),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Restyled>(|| {
            HarnessProps { cols: 80 }
        }))
    };
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Sizes start").unwrap();
    app.run_for(std::time::Duration::from_millis(300)).unwrap();
    app.wait_for("text:Sizes start, font").unwrap();
    app.run_for(std::time::Duration::from_millis(400)).unwrap();
    app.wait_for("text:Sizes start, font, narrow").unwrap();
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

#[test]
fn external_emulator_screen_size_places_cursor_and_input_on_actual_rows() {
    use nsh_base::{
        TerminalCursor, TerminalEmulator, TerminalEmulatorEvent, TerminalEmulatorFactory,
        TerminalLine, TerminalRun, TerminalSize, TerminalStyle,
    };

    struct RemoteScreen {
        lines: &'static [&'static str],
        rows: u16,
        cursor: TerminalCursor,
    }

    impl TerminalEmulator for RemoteScreen {
        fn feed(&mut self, _: &[u8]) {}
        fn resize(&mut self, _: TerminalSize) {}
        fn screen_size(&self) -> Option<TerminalSize> {
            Some(TerminalSize::new(24, self.rows))
        }
        fn line_count(&self) -> usize {
            self.lines.len()
        }
        fn line(&self, index: usize) -> TerminalLine {
            let Some(&text) = self.lines.get(index) else {
                return TerminalLine::default();
            };
            TerminalLine::new(vec![TerminalRun::new(text, TerminalStyle::default())])
        }
        fn cursor(&self) -> Option<TerminalCursor> {
            Some(self.cursor)
        }
        fn take_events(&mut self) -> Vec<TerminalEmulatorEvent> {
            Vec::new()
        }
    }

    #[derive(Clone, PartialEq, Props)]
    struct RemoteProps {
        scrollback: bool,
        cursor_row: u16,
    }

    #[component]
    fn Remote(props: RemoteProps) -> impl IntoElement {
        let mut cursor = TerminalCursor::default();
        cursor.row = props.cursor_row;
        let lines: &'static [&'static str] = if props.scrollback {
            &["history", "top", "bottom"]
        } else {
            &["row0", "row1"]
        };
        provide_context(TerminalEmulatorFactory::new(move |_, _| {
            Box::new(RemoteScreen {
                lines,
                rows: 2,
                cursor,
            })
        }));
        view().w(px(400.0)).h(px(90.0)).child(terminal().flex_1())
    }

    // With scrollback (3 lines, 2 screen rows) inside a 5-row box: cursor and IME
    // input sit on the first screen row (y = 54), not shifted up by the 5-row layout.
    let mut app = Headless::start(EngineConfig::new(
        nsh_testing::windowed_root_with::<Remote>(|| RemoteProps {
            scrollback: true,
            cursor_row: 0,
        }),
    ))
    .unwrap();
    app.wait_for("text:top").unwrap();
    app.wait_for("id:terminal-cursor").unwrap();
    let input = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.kind == ViewKind::Input)
        .unwrap();
    let top = app.screen().layout("text:top").unwrap().unwrap().bounds;
    let cursor = app
        .screen()
        .layout("id:terminal-cursor")
        .unwrap()
        .unwrap()
        .bounds;
    assert_eq!(
        input.bounds.origin.y,
        px(54.0),
        "two screen rows (90 - 2 * 18), not the five requested by layout"
    );
    assert!(
        cursor.origin.y.0 <= top.origin.y.0 + 1.0
            && cursor.origin.y.0 + cursor.size.height.0 > top.origin.y.0,
        "cursor must sit on the first screen row: {cursor:?} {top:?}"
    );

    // Without scrollback (2 lines, 2 screen rows) inside a 5-row box: line_count <
    // layout rows must still show the cursor rather than hiding it via checked_sub.
    let mut app = Headless::start(EngineConfig::new(
        nsh_testing::windowed_root_with::<Remote>(|| RemoteProps {
            scrollback: false,
            cursor_row: 1,
        }),
    ))
    .unwrap();
    app.wait_for("text:row1").unwrap();
    app.wait_for("id:terminal-cursor").unwrap();
    let row1 = app.screen().layout("text:row1").unwrap().unwrap().bounds;
    let cursor = app
        .screen()
        .layout("id:terminal-cursor")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        cursor.origin.y.0 <= row1.origin.y.0 + 1.0
            && cursor.origin.y.0 + cursor.size.height.0 > row1.origin.y.0,
        "cursor must sit on row1 even when line_count < layout rows: {cursor:?} {row1:?}"
    );
}

#[test]
fn typing_or_pasting_while_scrolled_up_returns_to_bottom_and_resumes_following() {
    #[component]
    fn ScrollOnInput() -> impl IntoElement {
        let field = component_ref::<Terminal>();
        let api = move || field.api::<TerminalApi>().unwrap();
        let area = element_ref();
        let focused = signal(false);
        area.on_focus_in(move || focused.set(true));
        area.on_focus_out(move || focused.set(false));
        let sized = signal(false);
        let next = signal(0usize);
        let read_only = signal(false);
        let sent = signal(String::new());
        let button = |id: &'static str| view().test_id(id).size(px(20.0));
        view()
            .child(
                view()
                    .element_ref(&area)
                    .test_id("box")
                    .w(px(400.0))
                    .h(px(90.0))
                    .child(
                        terminal()
                            .component_ref(&field)
                            .accessibility_label("Shell")
                            .read_only(move || read_only.get())
                            .on_data(move |data: &SharedString| sent.update(|s| s.push_str(data)))
                            .on_resize(move |_: &TerminalEvent| sized.set(true))
                            .flex_1(),
                    ),
            )
            .child(button("seed").on_press(move || {
                api().write((0..30).map(|i| format!("line{i}\r\n")).collect());
            }))
            .child(button("append").on_press(move || {
                let n = next.get_untracked();
                next.set(n + 1);
                api().write(format!("next{n}\r\n"));
            }))
            .child(button("query").on_press(move || api().write_bytes(b"\x1b[6n")))
            .child(button("focus").on_press(move || api().focus()))
            .child(button("toggle").on_press(move || read_only.update(|v| *v = !*v)))
            .child(text(move || {
                format!(
                    "Ready {} {}",
                    if sized.get() { "sized" } else { "pending" },
                    if focused.get() {
                        "focused"
                    } else {
                        "unfocused"
                    }
                )
            }))
            .child(text(move || {
                format!("Sent [{}]", sent.get().replace('\x1b', "<ESC>"))
            }))
    }

    let mut config = EngineConfig::new(nsh_testing::windowed_root::<ScrollOnInput>());
    config.viewport = Size::new(px(650.0), px(600.0));
    config.clock = nsh_engine::Clock::manual(std::time::SystemTime::now());
    config.environment.os = nsh_core::platform::Os::Linux;
    let mut app = Headless::start(config).unwrap();
    // Wait for the initial 24 -> 5 row resize and focus to settle before
    // seeding scrollback, so the opening shrink does not race with the first write.
    app.wait_for("text:Ready sized unfocused").unwrap();
    app.press("id:focus").unwrap();
    app.wait_for("text:Ready sized focused").unwrap();
    app.press("id:seed").unwrap();

    let visible = |row: &'static str| {
        move |screen: &nsh_testing::Screen| {
            screen
                .layout(row)
                .unwrap()
                .is_some_and(|layout| (0.0..90.0).contains(&layout.bounds.origin.y.0))
        }
    };
    app.wait_until("at bottom", Duration::from_secs(10), visible("text:line29"))
        .unwrap();

    // Scroll up into history: output, query replies, and focusing must not yank back.
    app.wheel("id:box", point(px(0.0), px(-180.0))).unwrap();
    app.wait_until(
        "scrolled up",
        Duration::from_secs(10),
        visible("text:line20"),
    )
    .unwrap();
    assert!(!visible("text:line29")(app.screen()));

    app.press("id:append").unwrap();
    app.press("id:query").unwrap();
    app.press("id:focus").unwrap();
    app.wait_for("text:Sent [<ESC>[5;1R]").unwrap();
    app.idle(Duration::from_millis(100)).unwrap();
    assert!(visible("text:line20")(app.screen()));
    assert!(!visible("text:next0")(app.screen()));

    // Pressing Enter while scrolled up jumps to the bottom and resumes following.
    app.press_key("enter").unwrap();
    app.wait_until(
        "enter jumps to bottom",
        Duration::from_secs(10),
        visible("text:next0"),
    )
    .unwrap();
    app.press("id:append").unwrap();
    app.wait_until(
        "follows after enter",
        Duration::from_secs(10),
        visible("text:next1"),
    )
    .unwrap();

    // Typing a character while scrolled up jumps back to the bottom.
    app.wheel("id:box", point(px(0.0), px(-180.0))).unwrap();
    app.wait_until(
        "scrolled up again",
        Duration::from_secs(10),
        visible("text:line20"),
    )
    .unwrap();
    app.type_text("label:Shell", "ls").unwrap();
    app.wait_until(
        "typing jumps to bottom",
        Duration::from_secs(10),
        visible("text:next1"),
    )
    .unwrap();

    // Pasting while scrolled up jumps back to the bottom.
    app.wheel("id:box", point(px(0.0), px(-180.0))).unwrap();
    app.wait_until(
        "scrolled up for paste",
        Duration::from_secs(10),
        visible("text:line20"),
    )
    .unwrap();
    let mut paste = PasteEvent::default();
    paste.text = "echo hi".into();
    app.paste("label:Shell", &paste).unwrap();
    app.wait_until(
        "paste jumps to bottom",
        Duration::from_secs(10),
        visible("text:next1"),
    )
    .unwrap();

    // Starting IME composition while scrolled up jumps back to the bottom.
    app.wheel("id:box", point(px(0.0), px(-180.0))).unwrap();
    app.wait_until(
        "scrolled up for ime",
        Duration::from_secs(10),
        visible("text:line20"),
    )
    .unwrap();
    let input_id = app.screen().id("label:Shell").unwrap();
    app.engine().control().dispatch_event(
        input_id,
        EventKind::CompositionChange,
        EventPayload::Map(vec![
            ("composing", nsh_core::PayloadValue::Bool(true)),
            ("text", nsh_core::PayloadValue::Str("ni".into())),
        ]),
    );
    app.wait_until(
        "ime jumps to bottom",
        Duration::from_secs(10),
        visible("text:next1"),
    )
    .unwrap();
    app.engine().control().dispatch_event(
        input_id,
        EventKind::CompositionChange,
        EventPayload::Map(vec![
            ("composing", nsh_core::PayloadValue::Bool(false)),
            ("text", nsh_core::PayloadValue::Str(String::new())),
        ]),
    );

    // Read-only mode ignores input and stays at the scrolled position.
    app.wheel("id:box", point(px(0.0), px(-180.0))).unwrap();
    app.wait_until(
        "scrolled up for read-only",
        Duration::from_secs(10),
        visible("text:line20"),
    )
    .unwrap();
    app.press("id:toggle").unwrap();
    app.press_key("enter").unwrap();
    app.idle(Duration::from_millis(100)).unwrap();
    assert!(visible("text:line20")(app.screen()));
    assert!(!visible("text:next1")(app.screen()));
}
