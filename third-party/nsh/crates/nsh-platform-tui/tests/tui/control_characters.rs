//! Terminal control characters in app text never reach a Cell.

use nsh_core::{
    canvas::CanvasTextBaseline,
    geometry::{auto, relative},
    prelude::*,
};
use nsh_platform_tui::{App, Bundle, Handled, Input, Modifiers, Root};
use ratatui_core::{backend::TestBackend, terminal::Terminal};

use super::app::{draw_until, surface};

fn key(name: &str) -> Input {
    Input::Key {
        key: name.into(),
        modifiers: Modifiers::default(),
        release: false,
    }
}

fn ctrl(name: &str) -> Input {
    Input::Key {
        key: name.into(),
        modifiers: Modifiers {
            ctrl: true,
            ..Default::default()
        },
        release: false,
    }
}

fn draw(view: &mut nsh_platform_tui::AppView, terminal: &mut Terminal<TestBackend>) {
    terminal
        .draw(|frame| view.render(frame, frame.area()))
        .unwrap();
}

fn screen(terminal: &Terminal<TestBackend>) -> String {
    let buffer = terminal.backend().buffer();
    (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
                + "\n"
        })
        .collect()
}

fn assert_no_controls(terminal: &Terminal<TestBackend>) {
    let buffer = terminal.backend().buffer();
    let controls: Vec<_> = buffer
        .content
        .iter()
        .enumerate()
        .filter(|(_, cell)| cell.symbol().chars().any(char::is_control))
        .map(|(index, cell)| (index, cell.symbol().to_owned()))
        .collect();
    assert!(
        controls.is_empty(),
        "raw control characters in Cells: {controls:?}\n{}",
        screen(terminal)
    );
}

fn position_of(terminal: &Terminal<TestBackend>, symbol: &str) -> Option<(u16, u16)> {
    let buffer = terminal.backend().buffer();
    buffer
        .content
        .iter()
        .position(|cell| cell.symbol() == symbol)
        .map(|index| buffer.pos_of(index))
}

#[cfg(feature = "js")]
#[test]
fn system_dialog_text_draws_control_characters_as_blank_cells() {
    let code = nsh_bundler::compile_module(
        "App.tsx",
        r#"
        import { mount, Text } from "nsh";
        import { AlertDialog } from "nsh/base";
        setTimeout(() => {
          AlertDialog.show({
            title: "T\u001b]0;pwn\u0007X",
            description: "first line\nsecond 漢字👨‍👩‍👧‍👦 end\nthird \u009b2J\r\u007f end",
            actions: [{ label: "\u001b[31mDelete\u0000", id: "delete" }],
          });
        }, 0);
        mount(() => <Text>ready</Text>);
    "#,
        &[],
    )
    .unwrap();
    let (mut view, rx) = surface();
    let mut terminal = Terminal::new(TestBackend::new(70, 16)).unwrap();
    view.load(Bundle::source(code)).unwrap();
    draw_until(&mut view, &mut terminal, &rx, "first line");

    assert_no_controls(&terminal);
    let shown = screen(&terminal);
    let row = |text: &str| {
        shown
            .lines()
            .position(|row| row.contains(text))
            .unwrap_or_else(|| panic!("{text:?} is preserved\n{shown}"))
    };
    assert!(
        row("first line") < row("second") && row("second") < row("third"),
        "the description's line breaks wrap it\n{shown}"
    );
    let symbols: Vec<_> = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    for grapheme in ["漢", "字", "👨‍👩‍👧‍👦"] {
        assert!(
            symbols.contains(&grapheme),
            "{grapheme:?} is preserved\n{shown}"
        );
    }
    for text in ["T ]0;pwn X", "third  2J   end", "[31mDelete", "Delete  >"] {
        assert!(shown.contains(text), "{text:?} is preserved\n{shown}");
    }
}

#[cfg(feature = "js")]
#[test]
fn input_placeholders_draw_control_characters_as_blank_cells() {
    let code = nsh_bundler::compile_module(
        "App.tsx",
        r#"
        import { mount, View } from "nsh";
        import { Input } from "nsh/base";
        mount(() => <View>
          <Input placeholder={"A\u001b\u009b\r\u007fB 漢字👨‍👩‍👧‍👦"}
            style={{ width: 192, height: 16 }} />
        </View>);
    "#,
        &[],
    )
    .unwrap();
    let (mut view, rx) = surface();
    let mut terminal = Terminal::new(TestBackend::new(30, 6)).unwrap();
    view.load(Bundle::source(code)).unwrap();
    draw_until(&mut view, &mut terminal, &rx, "A");

    assert_no_controls(&terminal);
    let buffer = terminal.backend().buffer();
    let cells: Vec<_> = (0..6).map(|x| buffer[(x, 0)].symbol()).collect();
    assert_eq!(cells, ["A", " ", " ", " ", " ", "B"]);
    assert_eq!(buffer[(7, 0)].symbol(), "漢");
    assert_eq!(buffer[(9, 0)].symbol(), "字");
    assert_eq!(buffer[(11, 0)].symbol(), "👨‍👩‍👧‍👦");
}

#[cfg(feature = "js")]
#[test]
fn menu_text_draws_control_characters_as_blank_cells() {
    let code = nsh_bundler::compile_module(
        "App.tsx",
        r#"
        import { mount, Text } from "nsh";
        import { Menu } from "nsh/desktop";
        Menu.setApplicationMenu([
          { label: "F\u001bile", submenu: [
            { label: "Op\u009ben 漢字👨‍👩‍👧‍👦", onSelect: () => {} },
          ] },
        ]);
        mount(() => <Text>ready</Text>);
    "#,
        &[],
    )
    .unwrap();
    let (mut view, rx) = surface();
    let mut terminal = Terminal::new(TestBackend::new(50, 12)).unwrap();
    view.load(Bundle::source(code)).unwrap();
    draw_until(&mut view, &mut terminal, &rx, "ready");
    assert_eq!(view.handle(key("F10")), Handled::Yes);
    view.handle(key("ArrowDown"));
    draw_until(&mut view, &mut terminal, &rx, "Op");

    assert_no_controls(&terminal);
    let symbols: Vec<_> = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    let shown = screen(&terminal);
    assert!(
        shown
            .lines()
            .next()
            .is_some_and(|row| row.starts_with("  F ile")),
        "the escape keeps its blank Cell\n{shown}"
    );
    assert!(
        shown.contains("Op en 漢"),
        "the CSI keeps its blank Cell\n{shown}"
    );
    for grapheme in ["漢", "字", "👨‍👩‍👧‍👦"] {
        assert!(
            symbols.contains(&grapheme),
            "{grapheme:?} is preserved\n{shown}"
        );
    }
}

#[component]
fn CanvasLabel() -> impl IntoElement {
    view()
        .flex_1()
        .child(text("zzzzzzzz").absolute().left(px(0.0)).top(px(0.0)))
        .child(
            canvas(
                Painter::new()
                    .text_baseline(CanvasTextBaseline::Top)
                    .fill_text("a\u{1b}[31m字👨‍👩‍👧‍👦", 0.0, 0.0)
                    .stroke_text("s\u{1b}t", 0.0, 16.0),
            )
            .label("drawing")
            .absolute()
            .left(px(0.0))
            .top(px(0.0))
            .w(px(160.0))
            .h(px(32.0)),
        )
}

#[test]
fn canvas_text_draws_controls_as_blank_cells_and_preserves_unicode() {
    let (mut view, rx) = surface();
    let mut terminal = Terminal::new(TestBackend::new(24, 6)).unwrap();
    view.load(App::Rust(Root::new::<CanvasLabel>(|| ())))
        .unwrap();
    draw_until(&mut view, &mut terminal, &rx, "a");

    assert_no_controls(&terminal);
    let buffer = terminal.backend().buffer();
    let shown = screen(&terminal);
    assert_eq!(buffer[(0, 0)].symbol(), "a", "{shown}");
    assert_eq!(buffer[(1, 0)].symbol(), " ", "the escape's Cell\n{shown}");
    assert_eq!(buffer[(2, 0)].symbol(), "[", "{shown}");
    assert_eq!(buffer[(3, 0)].symbol(), "3", "{shown}");
    assert_eq!(buffer[(4, 0)].symbol(), "1", "{shown}");
    assert_eq!(buffer[(5, 0)].symbol(), "m", "{shown}");
    assert_eq!(buffer[(6, 0)].symbol(), "字", "{shown}");
    assert_eq!(buffer[(8, 0)].symbol(), "👨‍👩‍👧‍👦", "{shown}");
    assert_eq!(buffer[(0, 1)].symbol(), "s", "{shown}");
    assert_eq!(
        buffer[(1, 1)].symbol(),
        " ",
        "the stroke escape's Cell\n{shown}"
    );
    assert_eq!(buffer[(2, 1)].symbol(), "t", "{shown}");
}

#[component]
fn OverlayTitle() -> impl IntoElement {
    view().flex_1().child(text("page")).child(
        nsh_base::dialog().label("T\u{1b}[31mags\r\nX").child(
            view()
                .mx(auto())
                .mt(relative(0.12))
                .w(px(240.0))
                .bg(nsh_core::color::rgb(0x18181b))
                .child(text("Palette")),
        ),
    )
}

#[test]
fn overlay_titles_draw_control_characters_as_blank_cells() {
    let (mut view, rx) = surface();
    let mut terminal = Terminal::new(TestBackend::new(50, 12)).unwrap();
    view.load(App::Rust(Root::new::<OverlayTitle>(|| ())))
        .unwrap();
    draw_until(&mut view, &mut terminal, &rx, "Palette");

    assert_no_controls(&terminal);
    let shown = screen(&terminal);
    assert!(
        shown.contains("T [31mags"),
        "printable text is preserved\n{shown}"
    );
    let buffer = terminal.backend().buffer();
    let (x, y) = position_of(&terminal, "X").unwrap_or_else(|| panic!("X\n{shown}"));
    // `unicode-width` gives the one CRLF grapheme a width of one Cell.
    assert_eq!(buffer[(x - 1, y)].symbol(), " ", "the CRLF's Cell\n{shown}");
    assert!(
        !buffer.content.iter().any(|cell| cell.symbol() == "  "),
        "a control grapheme is single blank Cells\n{shown}"
    );
}

#[component]
fn SearchText() -> impl IntoElement {
    view().flex_1().child(text("needle"))
}

#[test]
fn search_query_draws_controls_as_blank_cells() {
    let (mut view, rx) = surface();
    let mut terminal = Terminal::new(TestBackend::new(30, 10)).unwrap();
    view.load(App::Rust(Root::new::<SearchText>(|| ())))
        .unwrap();
    draw_until(&mut view, &mut terminal, &rx, "needle");
    assert_eq!(view.handle(ctrl("s")), Handled::Yes);
    for typed in ["a", "\u{1b}", "\u{9b}", "b"] {
        assert_eq!(view.handle(key(typed)), Handled::Yes);
    }
    assert_eq!(view.handle(Input::Paste("\u{1b}漢👨‍👩‍👧‍👦".into())), Handled::Yes);
    draw(&mut view, &mut terminal);

    assert_no_controls(&terminal);
    let buffer = terminal.backend().buffer();
    let cells: Vec<_> = (0..11).map(|x| buffer[(x, 9)].symbol()).collect();
    assert_eq!(
        cells,
        ["/", "a", " ", " ", "b", " ", "漢", " ", "👨‍👩‍👧‍👦", " ", " ",]
    );
    terminal.backend_mut().assert_cursor_position((10, 9));
}
