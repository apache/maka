//! The terminal's own look: borders in box drawing, dim unless the app
//! colored them, no fills, shadows, outlines or rings, scroll bars, content
//! nothing for what the terminal cannot show, the state of selected, focused and disabled views, and
//! overlays over what is behind them.

use nsh_core::{AccessibilityState, BoxShadow, prelude::*};
use nsh_platform_tui::{App, AppOptions, AppView, ColorDepth, Input, MouseKind, Root};
use ratatui_core::{
    backend::TestBackend,
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
    terminal::{Terminal, TerminalOptions, Viewport},
};

use super::app::{draw_until, mouse, reversed, selected, surface};

fn row(buffer: &Buffer, y: u16, columns: std::ops::Range<u16>) -> String {
    columns.map(|x| buffer[(x, y)].symbol()).collect()
}

fn dim(buffer: &Buffer, x: u16, y: u16) -> bool {
    buffer[(x, y)].modifier.contains(Modifier::DIM)
}

fn key(name: &str) -> Input {
    Input::Key {
        key: name.into(),
        modifiers: Default::default(),
        release: false,
    }
}

/// A blank row of content: what makes a bordered box a container, which
/// the terminal layout gives its border.
fn blank_row() -> impl IntoElement {
    view().child(text(" "))
}

#[component]
fn Borders() -> impl IntoElement {
    view()
        .flex_1()
        .child(
            view()
                .absolute()
                .left(px(0.0))
                .top(px(0.0))
                .w(px(48.0))
                .h(px(48.0))
                .border_1()
                .border_t_color(nsh_core::color::rgb(0xff0000))
                .border_r_color(nsh_core::color::rgb(0x00ff00))
                .border_b_color(nsh_core::color::rgb(0x0000ff))
                .border_l_color(nsh_core::color::rgb(0xffffff))
                .py(px(16.0))
                .child(blank_row()),
        )
        // Filled as well as bordered: a surface, its fill alone (a box is
        // its line or its fill, at every depth of color).
        .child(
            view()
                .absolute()
                .left(px(96.0))
                .top(px(96.0))
                .w(px(48.0))
                .h(px(16.0))
                .border_1()
                .border_color(nsh_core::color::rgb(0xffffff))
                .bg(nsh_core::color::rgb(0x123456))
                .child(blank_row()),
        )
        .child(
            view()
                .absolute()
                .left(px(64.0))
                .top(px(0.0))
                .w(px(48.0))
                .h(px(48.0))
                .border_1()
                .border_dashed()
                .border_color(nsh_core::color::rgb(0xffffff))
                .py(px(16.0))
                .child(blank_row()),
        )
        .child(
            view()
                .absolute()
                .left(px(128.0))
                .top(px(0.0))
                .w(px(48.0))
                .h(px(48.0))
                .border_1()
                .border_dotted()
                .border_color(nsh_core::color::rgb(0xffffff))
                .py(px(16.0))
                .child(blank_row()),
        )
        .child(
            view()
                .absolute()
                .left(px(0.0))
                .top(px(96.0))
                .w(px(80.0))
                .h(px(32.0))
                .border_b(px(1.0))
                .border_color(nsh_core::color::rgb(0xffffff))
                .py(px(16.0))
                .child(blank_row()),
        )
        .child(view().absolute().top(px(176.0)).child(text("ready")))
}

#[test]
fn borders_draw_box_lines_dim_or_in_the_accent_of_each_side() {
    let (mut view, rx) = surface();
    let mut terminal = Terminal::new(TestBackend::new(24, 12)).unwrap();
    view.load(App::Rust(Root::new::<Borders>(|| ()))).unwrap();
    draw_until(&mut view, &mut terminal, &rx, "ready");
    let buffer = terminal.backend().buffer();
    // 16pt of padding above and below: a row each inside the lines.
    assert_eq!(row(buffer, 0, 0..6), "┌────┐");
    for y in 1..=3 {
        assert_eq!(row(buffer, y, 0..6), "│    │");
    }
    assert_eq!(row(buffer, 4, 0..6), "└────┘");
    assert_eq!(buffer[(2, 0)].fg, Color::Red, "top");
    assert_eq!(buffer[(5, 1)].fg, Color::Green, "right");
    assert_eq!(buffer[(2, 4)].fg, crate::ACCENT, "bottom");
    assert_eq!(buffer[(0, 1)].fg, Color::Reset, "left");
    assert!(dim(buffer, 0, 1), "a neutral side is dim");
    assert!(!dim(buffer, 2, 0), "an accent is not");
    for (x, y) in [(0, 0), (2, 0), (0, 1), (2, 1), (5, 4)] {
        assert_eq!(buffer[(x, y)].bg, Color::Reset, "no fill at {x},{y}");
    }
}

#[test]
fn a_filled_and_bordered_box_is_its_fill_alone() {
    let (mut view, rx) = surface();
    let mut terminal = Terminal::new(TestBackend::new(24, 12)).unwrap();
    view.load(App::Rust(Root::new::<Borders>(|| ()))).unwrap();
    draw_until(&mut view, &mut terminal, &rx, "ready");
    let buffer = terminal.backend().buffer();
    for y in 5..=7 {
        assert_eq!(
            row(buffer, y, 12..18),
            "      ",
            "no line: {:?}",
            row(buffer, y, 0..24)
        );
    }
    // A row's box: a small surface, its fill shown at 16 colors too.
    for (x, y) in [(12, 6), (14, 6), (17, 6)] {
        assert_ne!(buffer[(x, y)].bg, Color::Reset, "its fill at {x},{y}");
    }
}

#[test]
fn dashed_and_dotted_borders_draw_their_lines() {
    let (mut view, rx) = surface();
    let mut terminal = Terminal::new(TestBackend::new(24, 12)).unwrap();
    view.load(App::Rust(Root::new::<Borders>(|| ()))).unwrap();
    draw_until(&mut view, &mut terminal, &rx, "ready");
    let buffer = terminal.backend().buffer();
    assert_eq!(row(buffer, 0, 8..14), "┌╌╌╌╌┐");
    assert_eq!(row(buffer, 1, 8..14), "╎    ╎");
    assert_eq!(row(buffer, 0, 16..22), "┌┈┈┈┈┐");
    assert_eq!(row(buffer, 1, 16..22), "┊    ┊");
    assert_eq!(buffer[(8, 1)].bg, Color::Reset, "a box without a fill");
}

#[test]
fn a_border_on_one_side_is_only_its_line() {
    let (mut view, rx) = surface();
    let mut terminal = Terminal::new(TestBackend::new(24, 12)).unwrap();
    view.load(App::Rust(Root::new::<Borders>(|| ()))).unwrap();
    draw_until(&mut view, &mut terminal, &rx, "ready");
    let buffer = terminal.backend().buffer();
    // 16pt of padding above and below its row: three rows, then its line.
    assert_eq!(row(buffer, 8, 0..11), "           ");
    assert_eq!(row(buffer, 9, 0..11), "────────── ");
}

#[component]
fn Shadows() -> impl IntoElement {
    let drop = BoxShadow {
        offset_x: px(8.0),
        offset_y: px(16.0),
        color: nsh_core::color::rgba(0x00000080).into(),
        ..BoxShadow::default()
    };
    let soft = BoxShadow {
        blur: px(24.0),
        color: nsh_core::color::rgba(0x000000ff).into(),
        ..BoxShadow::default()
    };
    view()
        .flex_1()
        .bg(nsh_core::color::rgb(0xffffff))
        .child(
            view()
                .absolute()
                .left(px(16.0))
                .top(px(16.0))
                .w(px(32.0))
                .h(px(16.0))
                .bg(nsh_core::color::rgb(0x123456))
                .shadow([drop]),
        )
        .child(
            view()
                .absolute()
                .left(px(96.0))
                .top(px(16.0))
                .w(px(32.0))
                .h(px(16.0))
                .bg(nsh_core::color::rgb(0x123456))
                .shadow([soft]),
        )
        .child(view().absolute().top(px(80.0)).child(text("ready")))
}

#[test]
fn shadows_draw_nothing() {
    let (mut view, rx) = surface();
    let mut terminal = Terminal::new(TestBackend::new(24, 6)).unwrap();
    view.load(App::Rust(Root::new::<Shadows>(|| ()))).unwrap();
    draw_until(&mut view, &mut terminal, &rx, "ready");
    let buffer = terminal.backend().buffer();
    // The boxes are small surfaces, their fills shown at 16 colors too;
    // nothing around them: no offset, no blur.
    for y in 0..4 {
        for x in 0..20 {
            let cell = &buffer[(x, y)];
            let boxed = y == 1 && ((2..6).contains(&x) || (12..16).contains(&x));
            assert_eq!(cell.symbol(), " ", "{x},{y}");
            assert_eq!(cell.bg != Color::Reset, boxed, "{x},{y}");
        }
    }
}

#[component]
fn Outlines() -> impl IntoElement {
    view()
        .flex_1()
        .child(
            view()
                .absolute()
                .left(px(16.0))
                .top(px(16.0))
                .w(px(32.0))
                .h(px(16.0))
                .outline(px(2.0))
                .outline_color(nsh_core::color::rgb(0xff0000))
                .child(text("out")),
        )
        .child(
            view()
                .absolute()
                .left(px(96.0))
                .top(px(16.0))
                .w(px(48.0))
                .h(px(48.0))
                .border_1()
                .border_color(nsh_core::color::rgb(0xffffff))
                .ring(px(2.0))
                .ring_color(nsh_core::color::rgb(0x00ff00))
                .py(px(16.0))
                .child(blank_row()),
        )
        .child(view().absolute().top(px(96.0)).child(text("ready")))
}

#[test]
fn outlines_and_rings_draw_nothing_of_their_own() {
    let (mut view, rx) = surface();
    let mut terminal = Terminal::new(TestBackend::new(24, 12)).unwrap();
    view.load(App::Rust(Root::new::<Outlines>(|| ()))).unwrap();
    draw_until(&mut view, &mut terminal, &rx, "ready");
    let buffer = terminal.backend().buffer();
    assert_eq!(
        row(buffer, 0, 1..7),
        "      ",
        "no box around the outline's view"
    );
    assert_eq!(row(buffer, 1, 1..7), " out  ");
    assert_eq!(row(buffer, 1, 12..18), "┌────┐", "the border as it is");
    assert_eq!(buffer[(12, 1)].fg, Color::Reset);
    assert!(dim(buffer, 12, 1), "not the ring's color");
}

#[component]
fn Scrolled() -> impl IntoElement {
    view()
        .flex_1()
        .child(
            scroll()
                .absolute()
                .left(px(0.0))
                .top(px(0.0))
                .w(px(80.0))
                .h(px(32.0))
                .children(
                    ["one", "two", "three", "four"]
                        .map(|name| view().h(px(16.0)).flex_shrink_0().child(text(name))),
                ),
        )
        .child(
            scroll()
                .absolute()
                .left(px(96.0))
                .top(px(0.0))
                .w(px(80.0))
                .h(px(32.0))
                .scrollbar(false)
                .children(
                    ["five", "six", "seven"]
                        .map(|name| view().h(px(16.0)).flex_shrink_0().child(text(name))),
                ),
        )
        .child(view().absolute().top(px(48.0)).child(text("ready")))
}

#[test]
fn a_scroll_view_whose_content_overflows_shows_its_bar() {
    let (mut view, rx) = surface();
    let mut terminal = Terminal::new(TestBackend::new(24, 4)).unwrap();
    view.load(App::Rust(Root::new::<Scrolled>(|| ()))).unwrap();
    draw_until(&mut view, &mut terminal, &rx, "ready");
    let buffer = terminal.backend().buffer();
    // Half the content is in view: a thumb one Cell long at the top.
    assert_eq!(buffer[(9, 0)].symbol(), "┃");
    assert!(!dim(buffer, 9, 0), "the thumb in the default color");
    assert_eq!(buffer[(9, 1)].symbol(), "│");
    assert!(dim(buffer, 9, 1), "the track is dim");
    assert_eq!(buffer[(0, 2)].symbol(), " ", "clipped to the view");
    for y in 0..2 {
        assert_eq!(buffer[(21, y)].symbol(), " ", "the bar the app hides");
    }
}

#[component]
fn Small() -> impl IntoElement {
    let bordered = || {
        view()
            .border_1()
            .border_color(nsh_core::color::rgb(0xffffff))
    };
    view()
        .flex_1()
        .flex_row()
        .child(bordered().w(px(16.0)).h(px(32.0)).child(text("A")))
        .child(
            bordered()
                .w(px(32.0))
                .h(px(64.0))
                .rounded(px(16.0))
                .child(text("JD")),
        )
        .child(bordered().w(px(48.0)).h(px(64.0)))
        .child(text("ready"))
}

#[test]
fn tiny_boxes_and_circles_draw_no_border_and_an_empty_box_its_outline() {
    let (mut view, rx) = surface();
    let mut terminal = Terminal::new(TestBackend::new(24, 6)).unwrap();
    view.load(App::Rust(Root::new::<Small>(|| ()))).unwrap();
    draw_until(&mut view, &mut terminal, &rx, "ready");
    let buffer = terminal.backend().buffer();
    let lines = "─│┌┐└┘╭╮╰╯";
    // The tiny box (columns 0-1) and the circle (2-5) have none.
    for y in 0..6 {
        for x in 0..6 {
            assert!(
                !lines.contains(buffer[(x, y)].symbol()),
                "a border fragment at {x},{y}"
            );
        }
    }
    // The empty 6 × 4 Cells box is its outline: it waits for content.
    assert_eq!(buffer[(6, 0)].symbol(), "┌");
    assert_eq!(buffer[(11, 3)].symbol(), "┘");
    let drawn: String = buffer.content.iter().map(|cell| cell.symbol()).collect();
    assert!(drawn.contains('A') && drawn.contains("JD"), "{drawn:?}");
}

#[component]
fn Tile() -> impl IntoElement {
    view()
        .flex_1()
        .child(
            view()
                .w(px(64.0))
                .h(px(48.0))
                .border_1()
                .border_color(nsh_core::color::rgb(0xffffff))
                .py(px(16.0))
                .child(
                    view()
                        .flex_row()
                        .child(text("Until 7:00 tonight").w(px(240.0))),
                ),
        )
        .child(text("ready"))
}

#[test]
fn children_are_clipped_to_their_parents_content_box_with_an_ellipsis() {
    let (mut view, rx) = surface();
    let mut terminal = Terminal::new(TestBackend::new(24, 6)).unwrap();
    view.load(App::Rust(Root::new::<Tile>(|| ()))).unwrap();
    draw_until(&mut view, &mut terminal, &rx, "ready");
    let buffer = terminal.backend().buffer();
    let rows: Vec<String> = (0..6).map(|y| row(buffer, y, 0..12)).collect();
    assert_eq!(rows[0], "┌──────┐    ", "{rows:#?}");
    // 16pt of padding above: a blank row inside the line first.
    assert_eq!(rows[1], "│      │    ", "{rows:#?}");
    assert!(rows[2].starts_with("│Until"), "{rows:#?}");
    // The text wraps to the box (the layout shrinks it before it overflows);
    // what the box cuts off below ends the last row shown in `…`.
    let bottom = rows
        .iter()
        .position(|r| r.starts_with('└'))
        .expect("the box's bottom");
    let inside = rows[2..bottom].concat();
    assert!(
        inside.contains("tonight") || inside.contains('…'),
        "a cut text shows it was cut: {rows:#?}"
    );
    assert!(
        rows[1..bottom]
            .iter()
            .all(|r| r.chars().nth(7) == Some('│')),
        "{rows:#?}"
    );
}

#[component]
fn States() -> impl IntoElement {
    view()
        .flex_1()
        .child(
            view()
                .w(px(80.0))
                .h(px(16.0))
                .accessibility_state(selected())
                .child(text("row")),
        )
        .child(
            view()
                .w(px(80.0))
                .h(px(16.0))
                .on_press(|_: &()| {})
                .child(text("go")),
        )
        .child(
            view()
                .w(px(80.0))
                .h(px(16.0))
                // `accessibility_state` leaves `disabled` to `disabled()`.
                .disabled(true)
                .child(text("off").text_color(nsh_core::color::rgb(0xffffff))),
        )
        .child(text("ready"))
}

#[test]
fn selected_views_are_bands_focused_ones_reversed_labels_disabled_ones_dim() {
    let (mut view, rx) = surface();
    let mut terminal = Terminal::new(TestBackend::new(12, 5)).unwrap();
    view.load(App::Rust(Root::new::<States>(|| ()))).unwrap();
    draw_until(&mut view, &mut terminal, &rx, "ready");
    let buffer = terminal.backend().buffer();
    for x in 0..10 {
        assert!(reversed(buffer, x, 0), "the band's full width at {x}");
    }
    assert!(!reversed(buffer, 10, 0), "outside the selected view");
    assert!(!reversed(buffer, 0, 1), "nothing is focused yet");
    let rows: Vec<String> = (0..5).map(|y| row(buffer, y, 0..12)).collect();
    assert!(dim(buffer, 0, 2), "disabled: {rows:#?}");
    view.handle(key("Tab"));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        terminal
            .draw(|frame| view.render(frame, frame.area()))
            .unwrap();
        if reversed(terminal.backend().buffer(), 0, 1) {
            break;
        }
        assert!(rx.recv_deadline(deadline).is_ok(), "focus did not show");
    }
    let buffer = terminal.backend().buffer();
    assert!(reversed(buffer, 1, 1), "the label");
    assert!(
        !reversed(buffer, 2, 1),
        "only the label, not the view's width"
    );
}

#[component]
fn Buttons() -> impl IntoElement {
    let button = |label: &'static str, fill: u32| {
        view()
            .w(px(80.0))
            .h(px(16.0))
            .border_1()
            .border_color(nsh_core::color::rgb(0xffffff))
            .rounded(px(4.0))
            .bg(nsh_core::color::rgb(fill))
            .on_press(|_: &()| {})
            .child(text(label).text_color(nsh_core::color::rgb(0xffffff)))
    };
    view()
        .flex_1()
        .child(button("Save", 0x2563eb))
        .child(button("Cancel", 0x18181b))
        .child(text("ready"))
}

#[test]
fn controls_are_their_label_rows_and_their_fills_at_the_terminal_s_depth() {
    let (mut view, rx) = surface();
    let mut terminal = Terminal::new(TestBackend::new(12, 4)).unwrap();
    view.load(App::Rust(Root::new::<Buttons>(|| ()))).unwrap();
    draw_until(&mut view, &mut terminal, &rx, "ready");
    let buffer = terminal.backend().buffer();
    assert_eq!(
        row(buffer, 0, 0..10),
        "Save      ",
        "no border on a control"
    );
    assert_eq!(row(buffer, 1, 0..10), "Cancel    ");
    // A button's row is a small surface: without surfaces its fill at the
    // terminal's depth (here truecolor: its own color; a quiet one the
    // standard dark gray), its label read on it.
    for x in [0, 9] {
        assert_eq!(
            buffer[(x, 0)].bg,
            Color::Rgb(0x25, 0x63, 0xeb),
            "the fill's accent at {x}"
        );
        assert_eq!(buffer[(x, 1)].bg, Color::DarkGray, "a quiet fill at {x}");
    }
    assert!(!reversed(buffer, 0, 0), "distinct from focus");
    assert_ne!(
        buffer[(0, 0)].fg,
        Color::Rgb(0x25, 0x63, 0xeb),
        "the label reads on its fill"
    );
    assert_ne!(buffer[(0, 1)].fg, Color::DarkGray);
    assert_eq!(buffer[(10, 0)].bg, Color::Reset, "nothing past the button");
}

#[test]
fn an_unchanged_frame_changes_no_cell() {
    let (mut view, rx) = surface();
    let mut terminal = Terminal::new(TestBackend::new(24, 12)).unwrap();
    view.load(App::Rust(Root::new::<Borders>(|| ()))).unwrap();
    draw_until(&mut view, &mut terminal, &rx, "ready");
    let before = terminal.backend().buffer().clone();
    terminal
        .draw(|frame| view.render(frame, frame.area()))
        .unwrap();
    assert_eq!(terminal.backend().buffer(), &before);
}

#[component]
fn Popup() -> impl IntoElement {
    let anchor = element_ref();
    view()
        .flex_1()
        .child(view().w(px(8.0)).h(px(16.0)).element_ref(&anchor))
        .child(text("behind behind behind"))
        .child(text("behind behind behind"))
        .child(text("behind behind behind"))
        .child(
            overlay()
                .anchor(&anchor)
                .placement(nsh_core::overlay::Placement::Bottom)
                .align(nsh_core::overlay::Align::Start)
                .child(
                    view()
                        .w(px(80.0))
                        .h(px(32.0))
                        .bg(nsh_core::color::rgb(0x123456))
                        .label("Menu")
                        .child(text("pop")),
                ),
        )
        .child(text("ready"))
}

#[test]
fn an_overlays_box_clears_what_is_behind_it_and_is_framed_with_its_title() {
    let (mut view, rx) = surface();
    let mut terminal = Terminal::new(TestBackend::new(24, 12)).unwrap();
    view.load(App::Rust(Root::new::<Popup>(|| ()))).unwrap();
    draw_until(&mut view, &mut terminal, &rx, "pop");
    let buffer = terminal.backend().buffer();
    let rows: Vec<String> = (0..8).map(|y| row(buffer, y, 0..24)).collect();
    let y = rows.iter().position(|r| r.contains("pop")).unwrap();
    let at = rows[y].find("pop").unwrap();
    let x = rows[y][..at].chars().count() as u16;
    let y = y as u16;
    assert_eq!(row(buffer, y, x..x + 10), "pop       ", "{rows:#?}");
    // The box is its content's row; its frame stands one Cell around it,
    // over what was behind, and is placed with it: on the screen, beside
    // the anchor's row.
    assert_eq!(x, 1, "the box a Cell in, its frame on column 0: {rows:#?}");
    assert_eq!(buffer[(0, y)].symbol(), "│", "its frame's side: {rows:#?}");
    assert_eq!(
        buffer[(x + 10, y)].symbol(),
        "│",
        "a frame around the box: {rows:#?}"
    );
    assert_eq!(row(buffer, y + 1, x..x + 10), "──────────", "{rows:#?}");
    assert!(
        rows[usize::from(y) - 1].contains("Menu"),
        "its title: {rows:#?}"
    );
}

#[component]
fn Hidden() -> impl IntoElement {
    view()
        .flex_1()
        .child(view().invisible().child(text("gone")))
        .child(view().opacity(0.0).child(text("clear")))
        .child(text("ready"))
}

#[test]
fn invisible_and_fully_transparent_views_draw_nothing() {
    let (mut view, rx) = surface();
    let mut terminal = Terminal::new(TestBackend::new(12, 4)).unwrap();
    view.load(App::Rust(Root::new::<Hidden>(|| ()))).unwrap();
    draw_until(&mut view, &mut terminal, &rx, "ready");
    let contents: String = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    assert!(!contents.contains("gone"));
    assert!(!contents.contains("clear"));
}

#[component]
fn IconButton() -> impl IntoElement {
    view()
        .flex_1()
        .child(
            view().label(" More ").on_press(|_: &()| {}).child(
                canvas(Painter::new().fill_rect(0.0, 0.0, 16.0, 16.0))
                    .w(px(16.0))
                    .h(px(16.0)),
            ),
        )
        .child(text("ready"))
}

#[test]
fn an_icon_button_shows_its_accessibility_label() {
    let (mut view, rx) = surface();
    let mut terminal = Terminal::new(TestBackend::new(12, 4)).unwrap();
    view.load(App::Rust(Root::new::<IconButton>(|| ())))
        .unwrap();
    draw_until(&mut view, &mut terminal, &rx, "ready");
    let buffer = terminal.backend().buffer();
    assert_eq!(row(buffer, 0, 0..6), "More  ", "the label, trimmed");
    assert_eq!(buffer[(0, 0)].fg, Color::Reset);
    view.handle(key("Tab"));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        terminal
            .draw(|frame| view.render(frame, frame.area()))
            .unwrap();
        if reversed(terminal.backend().buffer(), 0, 0) {
            break;
        }
        assert!(rx.recv_deadline(deadline).is_ok(), "focus did not show");
    }
    assert!(
        reversed(terminal.backend().buffer(), 3, 0),
        "focused, reversed"
    );
}

#[component]
fn PhotoAlbums() -> impl IntoElement {
    let cover = view()
        .w(px(56.0))
        .h(px(48.0))
        .border_1()
        .border_color(nsh_core::color::rgb(0xffffff))
        .label("Cover")
        .on_press(|_: &()| {})
        .accessibility_state(selected())
        .child(image("missing.png").flex_1());
    scroll()
        .flex_1()
        .scrollbar(false)
        .child(text("Photos\nRecent"))
        .child(
            scroll()
                .horizontal()
                .scrollbar(false)
                .child(text("").child(cover).child(" Summer")),
        )
}

#[test]
fn a_scrolled_icon_button_draws_only_its_visible_border() {
    for depth in [ColorDepth::Ansi16, ColorDepth::Monochrome] {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut options = AppOptions::default();
        options.capabilities.colors = depth;
        options.wake = Some(std::sync::Arc::new(move || {
            let _ = tx.send(());
        }));
        options.cache = nsh_engine::CacheOptions::off();
        let mut view = AppView::new(options);
        let mut terminal = Terminal::new(TestBackend::new(8, 3)).unwrap();
        view.load(App::Rust(Root::of::<PhotoAlbums>())).unwrap();
        draw_until(&mut view, &mut terminal, &rx, "Recent");
        assert_eq!(row(terminal.backend().buffer(), 2, 0..8), "┌─────┐ ");

        view.handle(key("Tab"));
        draw_until(&mut view, &mut terminal, &rx, "Cover");
        let buffer = terminal.backend().buffer();
        assert_eq!(row(buffer, 1, 0..7), "│Cover│");
        assert!(
            buffer[(1, 1)]
                .modifier
                .contains(Modifier::BOLD | Modifier::REVERSED)
        );

        view.handle(mouse(MouseKind::Wheel { x: 1, y: 0 }, 2, 1));
        draw_until(&mut view, &mut terminal, &rx, "Summer");
        let buffer = terminal.backend().buffer();
        assert_eq!(row(buffer, 1, 0..8), "│       ");
        assert!(!reversed(buffer, 0, 1));
    }
}

#[component]
fn IconPanel() -> impl IntoElement {
    view().flex_1().child(text("财报要点")).child(
        nsh_base::dialog().child(
            view()
                .absolute()
                .top(px(0.0))
                .left(px(32.0))
                .w(px(48.0))
                .h(px(32.0))
                .bg(nsh_core::color::rgb(0x123456))
                .child(icon_button()),
        ),
    )
}

#[test]
fn an_offset_viewport_keeps_icon_labels_and_clips_wide_characters() {
    let (mut view, rx) = surface();
    let viewport = Viewport::Fixed(Rect::new(2, 4, 14, 4));
    let mut terminal =
        Terminal::with_options(TestBackend::new(16, 8), TerminalOptions { viewport }).unwrap();
    view.load(App::Rust(Root::new::<IconPanel>(|| ()))).unwrap();
    draw_until(&mut view, &mut terminal, &rx, "ready");
    assert_eq!(row(terminal.backend().buffer(), 4, 2..13), "财  │More  │");

    for (width, expected) in [(13, "上 一 页 │"), (12, "上 一   │")] {
        terminal
            .draw(|frame| {
                frame
                    .buffer_mut()
                    .set_string(9, 7, "上一页│", Style::new().bg(Color::Green));
                view.render(frame, Rect::new(2, 4, width, 4));
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        assert_eq!(row(buffer, 7, 9..16), expected);
        assert_eq!(buffer[(13, 7)].bg, Color::Green);
    }
}

#[component]
fn CrowdedIcons() -> impl IntoElement {
    let icon = |label: &'static str| {
        view().label(label).on_press(|_: &()| {}).child(
            canvas(Painter::new().fill_rect(0.0, 0.0, 16.0, 16.0))
                .w(px(16.0))
                .h(px(16.0)),
        )
    };
    view()
        .flex_1()
        .child(
            view()
                .w(px(80.0))
                .flex_row()
                .child(text("Title"))
                .child(icon("Add item"))
                .child(icon("Remove")),
        )
        .child(text("ready"))
}

#[test]
fn an_icon_button_short_of_room_keeps_its_first_word() {
    let (mut view, rx) = surface();
    let mut terminal = Terminal::new(TestBackend::new(16, 3)).unwrap();
    view.load(App::Rust(Root::new::<CrowdedIcons>(|| ())))
        .unwrap();
    draw_until(&mut view, &mut terminal, &rx, "ready");
    let buffer = terminal.backend().buffer();
    let first = row(buffer, 0, 0..16);
    assert!(first.starts_with("Title"), "{first:?}");
    // Three columns hold `Add` of `Add item` whole: a word, not `Ad…`.
    assert!(first.starts_with("TitleAdd "), "{first:?}");
}

#[component]
fn ToolbarIcons() -> impl IntoElement {
    let icon = |label: &'static str| {
        view().label(label).on_press(|_: &()| {}).child(
            canvas(Painter::new().fill_rect(0.0, 0.0, 16.0, 16.0))
                .w(px(16.0))
                .h(px(16.0)),
        )
    };
    view()
        .flex_1()
        .child(
            view()
                .flex_row()
                .gap(px(8.0))
                .child(icon("Edit folder"))
                .child(icon("Scan folder"))
                .child(icon("Parent folder")),
        )
        .child(text("ready"))
}

#[test]
fn icon_buttons_short_of_room_keep_their_first_words() {
    for (cols, words) in [
        (30, ["Edit", "Scan", "Parent"]),
        (18, ["Edit", "Scan", "Parent"]),
    ] {
        let (mut view, rx) = surface();
        let mut terminal = Terminal::new(TestBackend::new(cols, 3)).unwrap();
        view.load(App::Rust(Root::new::<ToolbarIcons>(|| ())))
            .unwrap();
        draw_until(&mut view, &mut terminal, &rx, "ready");
        let first = row(terminal.backend().buffer(), 0, 0..cols);
        for word in words {
            assert!(
                first
                    .split(|c: char| !c.is_alphanumeric())
                    .any(|w| w == word),
                "{cols} columns: {word} whole in {first:?}"
            );
        }
    }
}

#[component]
fn WideIcons() -> impl IntoElement {
    let icon = |label: &'static str| {
        view().label(label).w(px(16.0)).on_press(|_: &()| {}).child(
            canvas(Painter::new().fill_rect(0.0, 0.0, 16.0, 16.0))
                .w(px(16.0))
                .h(px(16.0)),
        )
    };
    view()
        .flex_1()
        .child(
            view()
                .flex_row()
                .gap(px(16.0))
                .child(icon("菜单"))
                .child(icon("设置")),
        )
        .child(
            view()
                .w(px(80.0))
                .flex_row()
                .child(text("标题"))
                .child(icon("打开最近的会话")),
        )
        .child(text("ready"))
}

#[test]
fn an_icon_button_lays_out_its_wide_label_whole_or_cuts_it_with_an_ellipsis() {
    let (mut view, rx) = surface();
    let mut terminal = Terminal::new(TestBackend::new(20, 4)).unwrap();
    view.load(App::Rust(Root::new::<WideIcons>(|| ()))).unwrap();
    draw_until(&mut view, &mut terminal, &rx, "ready");
    let buffer = terminal.backend().buffer();
    // A wide glyph's trailing cell reads back as a space, so compare without them.
    let first = row(buffer, 0, 0..20).replace(' ', "");
    assert!(first.starts_with("菜单"), "{first:?}");
    assert!(first.contains("设置"), "{first:?}");
    let second = row(buffer, 1, 0..20).replace(' ', "");
    assert!(second.starts_with("标题"), "{second:?}");
    assert!(
        second.contains('…'),
        "a cut wide label keeps its ellipsis: {second:?}"
    );
}

/// Cards whose whole face is one press target: a labelled control pinned
/// over the card (every inset 0) holding an empty view, and one holding
/// nothing, under an icon button beside a title.
#[component]
fn CoveredCards() -> impl IntoElement {
    let card = |title: &'static str, holds: bool| {
        let cover = view()
            .absolute()
            .top(px(0.0))
            .right(px(0.0))
            .bottom(px(0.0))
            .left(px(0.0))
            .label("Ask about the weather this week")
            .on_press(|_: &()| {});
        view()
            .p(px(12.0))
            .border_1()
            .child(text("Prompt"))
            .child(text(title))
            .child(if holds { cover.child(view()) } else { cover })
    };
    view()
        .flex_1()
        .child(card("Weather", true))
        .child(card("Travel", false))
        .child(
            view().flex_row().child(text("Title")).child(
                view()
                    .label("More")
                    .w(px(16.0))
                    .on_press(|_: &()| {})
                    .child(
                        canvas(Painter::new().fill_rect(0.0, 0.0, 16.0, 16.0))
                            .w(px(16.0))
                            .h(px(16.0)),
                    ),
            ),
        )
        .child(text("ready"))
}

#[test]
fn a_press_target_over_a_card_does_not_draw_its_label_over_the_cards_text() {
    // Only a control the layout laid out as its label (an icon button,
    // its icon left out) draws it: the empty press targets got no row of
    // their label, so their label would cover the card's own text.
    let (mut view, rx) = surface();
    let mut terminal = Terminal::new(TestBackend::new(40, 16)).unwrap();
    view.load(App::Rust(Root::new::<CoveredCards>(|| ())))
        .unwrap();
    draw_until(&mut view, &mut terminal, &rx, "ready");
    let buffer = terminal.backend().buffer();
    let screen = (0..16)
        .map(|y| row(buffer, y, 0..40))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!screen.contains("Ask about"), "{screen}");
    for title in ["Prompt", "Weather", "Travel"] {
        assert!(screen.contains(title), "{title}: {screen}");
    }
    assert!(screen.contains("TitleMore"), "{screen}");
}

#[component]
fn Disclosures() -> impl IntoElement {
    let trigger = |label: &'static str, state: AccessibilityState| {
        view()
            .h(px(16.0))
            .flex_row()
            .role(AccessibilityRole::Button)
            .accessibility_state(state)
            .on_press(|_: &()| {})
            .child(view().w(px(16.0)))
            .child(text(label))
    };
    view()
        .flex_1()
        .child(trigger(
            "Storage",
            AccessibilityState {
                expanded: Some(false),
                ..AccessibilityState::default()
            },
        ))
        .child(trigger(
            "Advanced",
            AccessibilityState {
                expanded: Some(true),
                ..AccessibilityState::default()
            },
        ))
        .child(trigger(
            "Options",
            AccessibilityState {
                expanded: Some(false),
                has_popup: true,
                ..AccessibilityState::default()
            },
        ))
        .child(text("ready"))
}

#[test]
fn a_disclosure_says_which_way_it_goes_and_a_popup_trigger_does_not() {
    let (mut view, rx) = surface();
    let mut terminal = Terminal::new(TestBackend::new(20, 5)).unwrap();
    view.load(App::Rust(Root::new::<Disclosures>(|| ())))
        .unwrap();
    draw_until(&mut view, &mut terminal, &rx, "ready");
    let buffer = terminal.backend().buffer();
    assert_eq!(row(buffer, 0, 0..9), "▸ Storage");
    assert_eq!(row(buffer, 1, 0..10), "▾ Advanced");
    assert_eq!(
        row(buffer, 2, 0..9),
        "  Options",
        "a popup's trigger has no disclosure"
    );
}

/// Two selected tabs: one plain, one whose app underlines its label.
#[component]
fn SelectedTabs() -> impl IntoElement {
    let tab = |label: &'static str, underline: bool| {
        let title = text(label);
        view()
            .w(px(80.0))
            .h(px(16.0))
            .role(nsh_core::AccessibilityRole::Tab)
            .accessibility_state(selected())
            .child(if underline { title.underline() } else { title })
    };
    view()
        .flex_1()
        .child(tab("plain", false))
        .child(tab("lined", true))
        .child(text("ready"))
}

#[test]
fn a_selected_tab_is_a_band_unless_its_app_underlines_it() {
    let (mut view, rx) = surface();
    let mut terminal = Terminal::new(TestBackend::new(12, 3)).unwrap();
    view.load(App::Rust(Root::new::<SelectedTabs>(|| ())))
        .unwrap();
    draw_until(&mut view, &mut terminal, &rx, "ready");
    let buffer = terminal.backend().buffer();
    assert!(reversed(buffer, 0, 0), "a selected tab stands out");
    assert!(
        !reversed(buffer, 0, 1),
        "an underlined tab keeps its underline alone"
    );
    assert!(buffer[(0, 1)].modifier.contains(Modifier::UNDERLINED));
}

#[component]
fn CoveredRuns() -> impl IntoElement {
    let at = |top: f32, left: f32, content: &'static str| {
        view()
            .absolute()
            .top(px(top))
            .left(px(left))
            .child(text(content))
    };
    view()
        .flex_1()
        .child(at(0.0, 0.0, "━━━━━━━━━━━━"))
        .child(at(0.0, 48.0, "●"))
        .child(at(32.0, 0.0, "abcdefghijkl"))
        .child(at(32.0, 48.0, "Z"))
        .child(at(64.0, 0.0, "ready"))
}

#[test]
fn text_covering_a_run_of_glyphs_leaves_it_whole_and_cuts_words() {
    let (mut view, rx) = surface();
    let mut terminal = Terminal::new(TestBackend::new(20, 6)).unwrap();
    view.load(App::Rust(Root::new::<CoveredRuns>(|| ())))
        .unwrap();
    draw_until(&mut view, &mut terminal, &rx, "ready");
    let buffer = terminal.backend().buffer();
    let lines: Vec<String> = (0..6).map(|y| row(buffer, y, 0..20)).collect();
    let track = lines.iter().find(|line| line.contains('●')).unwrap();
    assert!(
        !track.contains('…'),
        "a slider's track is only covered: {track:?}"
    );
    let words = lines.iter().find(|line| line.contains('Z')).unwrap();
    assert!(words.contains("…Z"), "covered words read cut: {words:?}");
}

#[component]
fn LinkedParagraph() -> impl IntoElement {
    use nsh_base::{link, text_view};

    view()
        .child(text_view().markdown(
            "[Docs](https://example.com) and [API](https://example.com/api) \
             [Top](#section) [Home](https://example.com)",
        ))
        .child(link().href("https://example.org").child(text("Site")))
        .child(overlay().top_0().left(px(24.0)).child(text("×")))
}

#[test]
fn text_view_links_wrap_only_their_visible_glyphs_in_osc_8() {
    let (mut view, rx) = surface();
    let screen = TestBackend::new(40, 4);
    let mut plain = Terminal::new(screen.clone()).unwrap();
    view.load(App::Rust(Root::new::<LinkedParagraph>(|| ())))
        .unwrap();
    draw_until(&mut view, &mut plain, &rx, "Do…× and API Top Home");

    let mut terminal = Terminal::new(view.measure_backend(screen)).unwrap();
    view.draw_terminal(&mut terminal).unwrap();
    let buffer = terminal.backend().inner().buffer();
    let linked = |x: u16, y: u16, label: &str, url: &str| {
        let (id, _) = buffer[(x, y)]
            .symbol()
            .strip_prefix("\x1b]8;id=nsh-")
            .and_then(|s| s.split_once(';'))
            .unwrap_or_else(|| panic!("expected an OSC 8 link for {label} at ({x}, {y})"));
        for (i, c) in label.chars().enumerate() {
            assert_eq!(
                buffer[(x + i as u16, y)].symbol(),
                format!("\x1b]8;id=nsh-{id};{url}\x1b\\{c}\x1b]8;;\x1b\\")
            );
        }
        id
    };
    let docs = linked(0, 0, "Do", "https://example.com");
    assert_eq!(row(buffer, 0, 2..9), "…× and ");
    linked(9, 0, "API", "https://example.com/api");
    assert_eq!(row(buffer, 0, 12..17), " Top ");
    assert_ne!(docs, linked(17, 0, "Home", "https://example.com"));
    linked(0, 1, "Site", "https://example.org");
}

#[component]
fn ColoredUnderline() -> impl IntoElement {
    view()
        .flex_1()
        .child(
            text("flagged")
                .underline()
                .text_decoration_color(nsh_core::color::rgb(0xff0000)),
        )
        .child(text("plain").underline())
}

#[test]
fn an_underline_of_its_own_color_keeps_it() {
    let (mut view, rx) = surface();
    let mut terminal = Terminal::new(TestBackend::new(20, 4)).unwrap();
    view.load(App::Rust(Root::new::<ColoredUnderline>(|| ())))
        .unwrap();
    draw_until(&mut view, &mut terminal, &rx, "plain");
    let buffer = terminal.backend().buffer();
    let flagged = &buffer[(0, 0)];
    assert_eq!(flagged.symbol(), "f");
    assert!(flagged.modifier.contains(Modifier::UNDERLINED));
    assert_ne!(
        flagged.underline_color,
        Color::Reset,
        "a diagnostic's underline keeps its color"
    );
    let plain = &buffer[(0, 1)];
    assert_eq!(plain.symbol(), "p");
    assert!(plain.modifier.contains(Modifier::UNDERLINED));
    assert_eq!(
        plain.underline_color,
        Color::Reset,
        "a plain underline takes the text's"
    );
}

#[component]
fn PaddedTrigger() -> impl IntoElement {
    view()
        .flex_1()
        .child(
            view()
                .flex_row()
                .child(
                    // A split button's chevron: a popup trigger padded each
                    // side.
                    view()
                        .label("More")
                        .px(px(8.0))
                        .accessibility_state(AccessibilityState {
                            expanded: Some(false),
                            has_popup: true,
                            ..AccessibilityState::default()
                        })
                        .on_press(|_: &()| {})
                        .child(
                            canvas(Painter::new().fill_rect(0.0, 0.0, 16.0, 16.0))
                                .w(px(16.0))
                                .h(px(16.0)),
                        ),
                )
                .child(text("Merge")),
        )
        .child(text("ready"))
}

#[test]
fn a_padded_popup_triggers_arrow_stands_in_its_middle() {
    let (mut view, rx) = surface();
    let mut terminal = Terminal::new(TestBackend::new(16, 3)).unwrap();
    view.load(App::Rust(Root::new::<PaddedTrigger>(|| ())))
        .unwrap();
    draw_until(&mut view, &mut terminal, &rx, "ready");
    let buffer = terminal.backend().buffer();
    let first = row(buffer, 0, 0..16);
    let arrow = first
        .chars()
        .position(|c| c == '▾')
        .unwrap_or_else(|| panic!("{first:?}"));
    assert!(arrow >= 1, "off the box's leading edge: {first:?}");
    assert!(first.starts_with(' '), "its padding before it: {first:?}");
    assert!(
        first.chars().nth(arrow + 1) == Some(' '),
        "and after it: {first:?}"
    );
}

/// A menu's trigger of icons only (a row of logos) beside an add button,
/// a gap apart, in a row `width` wide.
fn icon_menu_trigger(width: f32) -> impl IntoElement {
    view()
        .flex_1()
        .child(
            view()
                .w(px(width))
                .flex_row()
                .gap(px(4.0))
                .child(text("+"))
                .child(
                    view()
                        .label("Plugins")
                        .px(px(8.0))
                        .accessibility_state(AccessibilityState {
                            expanded: Some(false),
                            has_popup: true,
                            ..AccessibilityState::default()
                        })
                        .on_press(|_: &()| {})
                        .child(
                            canvas(Painter::new().fill_rect(0.0, 0.0, 16.0, 16.0))
                                .w(px(16.0))
                                .h(px(16.0)),
                        ),
                ),
        )
        .child(text("ready"))
}

#[component]
fn WideIconMenuTrigger() -> impl IntoElement {
    icon_menu_trigger(320.0)
}

#[component]
fn NarrowIconMenuTrigger() -> impl IntoElement {
    icon_menu_trigger(64.0)
}

#[test]
fn an_icon_popup_trigger_with_no_words_beside_it_shows_its_name_and_arrow() {
    for (app, expected) in [
        (Root::new::<WideIconMenuTrigger>(|| ()), "Plugins ▾"),
        // Short of room, its name is cut before the arrow.
        (Root::new::<NarrowIconMenuTrigger>(|| ()), "… ▾"),
    ] {
        let (mut view, rx) = surface();
        let mut terminal = Terminal::new(TestBackend::new(40, 3)).unwrap();
        view.load(App::Rust(app)).unwrap();
        draw_until(&mut view, &mut terminal, &rx, "ready");
        let first = row(terminal.backend().buffer(), 0, 0..40);
        assert!(first.contains(expected), "{expected}: {first:?}");
    }
}

/// Rows parted by a line on their top, filled under the pointer (a
/// list of links), in a card.
#[component]
fn HoveredRows() -> impl IntoElement {
    // A link: a control around the row its look is on.
    let row = |label: &'static str, first: bool| {
        view().on_press(|_: &()| {}).child(
            view()
                .hover(|s| s.bg(nsh_core::color::rgb(0xef4444)))
                .flex_row()
                .px(px(16.0))
                .py(px(6.0))
                .border_t(px(if first { 0.0 } else { 1.0 }))
                .border_color(nsh_core::color::rgb(0x444444))
                .child(
                    view()
                        .flex_1()
                        .child(text(label))
                        .child(text(format!("{label} note"))),
                ),
        )
    };
    view().flex_1().child(
        view()
            .border_1()
            .border_color(nsh_core::color::rgb(0x444444))
            .p(px(12.0))
            .child(row("One", true))
            .child(row("Two", false))
            .child(row("Three", false)),
    )
}

#[test]
fn a_rows_hover_fill_moves_nothing() {
    let (mut view, rx) = super::dock::surfaces();
    let mut terminal = Terminal::new(TestBackend::new(40, 16)).unwrap();
    view.load(App::Rust(Root::new::<HoveredRows>(|| ())))
        .unwrap();
    draw_until(&mut view, &mut terminal, &rx, "Three note");
    let find = |terminal: &Terminal<TestBackend>, word: &str| super::dock::find(terminal, word);
    let words = ["Two", "Two note", "Three", "Three note"];
    let before = words.map(|w| find(&terminal, w));
    let (x, y) = find(&terminal, "Two note").unwrap();
    let resting = terminal.backend().buffer()[(x, y)].bg;
    view.handle(super::app::mouse(nsh_platform_tui::MouseKind::Move, x, y));
    super::app::draw_until_true(
        &mut view,
        &mut terminal,
        &rx,
        "the hover's band",
        |terminal| {
            find(terminal, "Two note")
                .is_some_and(|(x, y)| terminal.backend().buffer()[(x, y)].bg != resting)
        },
    );
    // Whatever the hover commits after lands, and nothing more comes: a
    // row that moved off the pointer would lose its hover and come back,
    // over and over.
    let mut settled = false;
    for _ in 0..20 {
        if rx
            .recv_timeout(std::time::Duration::from_millis(300))
            .is_err()
        {
            settled = true;
            break;
        }
        terminal
            .draw(|frame| view.render(frame, frame.area()))
            .unwrap();
    }
    assert!(settled, "the hover keeps laying the rows out");
    terminal
        .draw(|frame| view.render(frame, frame.area()))
        .unwrap();
    // The band shows; the line over the row and the rows stay.
    assert_eq!(before, words.map(|w| find(&terminal, w)));
}
