//! Left and Right in right-to-left text: on Linux the caret goes the way
//! the key points on screen, as in `GtkTextView`; elsewhere it goes through
//! the text in its stored order.

use nsh_core::{Bounds, Point, Points, TextLayout, TextLine, TextPosition};

use super::*;

const CELL: f32 = 20.0;
const LINE: f32 = 20.0;

/// One cluster of a line: its edges, its text and its direction.
#[derive(Clone, Copy)]
struct Cell {
    x0: f32,
    x1: f32,
    start: u32,
    end: u32,
    rtl: bool,
}

impl Cell {
    /// Its two edges, each with the text offset the caret has there.
    fn edges(self) -> [(f32, u32); 2] {
        if self.rtl {
            [(self.x0, self.end), (self.x1, self.start)]
        } else {
            [(self.x0, self.start), (self.x1, self.end)]
        }
    }
}

struct BidiLayout {
    lines: Vec<TextLine>,
    /// Per line, its cells from left to right.
    cells: Vec<Vec<Cell>>,
}

/// Lays every character out 20 points wide, Arabic letters from right to
/// left, and wraps at any character and at hard breaks. The caret of an offset is where the
/// GTK backend has it (`LinuxLayout::caret_rect`): at the leftmost of the
/// nearest cluster edges.
struct BidiEngine;

fn arabic(c: char) -> bool {
    ('\u{620}'..='\u{64a}').contains(&c)
}

/// The cells of `chars` (each with its offset) as one line.
fn line_cells(chars: &[(u32, char)], base_rtl: bool) -> Vec<Cell> {
    // The direction of each character: a space between two Arabic letters
    // is theirs, any other is the paragraph's.
    let strong = |c: char| (c != ' ' && c != '\u{fffc}').then(|| arabic(c));
    let rtl = |i: usize| {
        strong(chars[i].1).unwrap_or_else(|| {
            let before = chars[..i].iter().rev().find_map(|c| strong(c.1));
            let after = chars[i..].iter().find_map(|c| strong(c.1));
            match (before, after) {
                (Some(a), Some(b)) if a == b => a,
                _ => base_rtl,
            }
        })
    };
    let mut runs: Vec<Vec<Cell>> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        // Lam and alef are one glyph.
        let two = chars[i].1 == 'ل' && chars.get(i + 1).is_some_and(|c| c.1 == 'ا');
        let last = i + usize::from(two);
        let cell = Cell {
            x0: 0.0,
            x1: 0.0,
            start: chars[i].0,
            end: chars[last].0 + chars[last].1.len_utf16() as u32,
            rtl: rtl(i),
        };
        match runs.last_mut() {
            Some(run) if run[0].rtl == cell.rtl => run.push(cell),
            _ => runs.push(vec![cell]),
        }
        i = last + 1;
    }
    if base_rtl {
        runs.reverse();
    }
    let mut out = Vec::new();
    for mut run in runs {
        if run[0].rtl {
            run.reverse();
        }
        out.extend(run);
    }
    // An atom's caret sides are those of the text at its left, else at its
    // right, whichever way it was laid out (`LinuxLayout::line_clusters`).
    let atom = |c: &Cell| {
        chars
            .iter()
            .any(|&(at, ch)| at == c.start && ch == '\u{fffc}')
    };
    for i in 0..out.len() {
        if atom(&out[i]) {
            let beside = match i {
                0 => out.iter().find(|c| !atom(c)),
                _ => out.get(i - 1),
            };
            out[i].rtl = beside.is_some_and(|c| c.rtl);
        }
    }
    for (i, cell) in out.iter_mut().enumerate() {
        cell.x0 = i as f32 * CELL;
        cell.x1 = cell.x0 + CELL;
    }
    out
}

impl nsh_core::TextEngine for BidiEngine {
    type Prepared = String;

    fn draws_colors_from_text(&self) -> bool {
        true
    }

    fn prepare(&self, text: &nsh_core::AttributedText) -> String {
        text.text.clone()
    }

    fn measure(&self, text: &String, max_width: Option<Points>) -> Size<Points> {
        let width = max_width.unwrap_or(px(f32::INFINITY));
        let layout = lay_out(text, width);
        let wide = layout.lines.iter().fold(0.0f32, |w, l| w.max(l.width.0));
        Size::new(px(wide), px(layout.lines.len() as f32 * LINE))
    }

    fn layout(&self, text: &String, size: Size<Points>) -> TextLayout {
        TextLayout(Arc::new(lay_out(text, size.width)))
    }

    fn lines(&self, layout: &TextLayout) -> Vec<TextLine> {
        layout
            .downcast::<BidiLayout>()
            .map_or_else(Vec::new, |l| l.lines.clone())
    }

    fn caret_rect(&self, layout: &TextLayout, position: TextPosition) -> Option<Bounds<Points>> {
        let l = layout.downcast::<BidiLayout>()?;
        let i = position.line(&l.lines)?;
        let mut best: Option<(u32, f32)> = None;
        for (x, offset) in l.cells[i].iter().flat_map(|c| c.edges()) {
            let d = offset.abs_diff(position.offset);
            if best.is_none_or(|b| d < b.0) {
                best = Some((d, x));
            }
        }
        Some(Bounds::new(
            Point::new(px(best.map_or(0.0, |b| b.1)), l.lines[i].y),
            Size::new(px(0.0), px(LINE)),
        ))
    }

    fn range_rects(
        &self,
        layout: &TextLayout,
        range: std::ops::Range<u32>,
        out: &mut Vec<Bounds<Points>>,
    ) {
        let Some(l) = layout.downcast::<BidiLayout>() else {
            return;
        };
        for (line, cells) in l.lines.iter().zip(&l.cells) {
            let of_range = cells.iter().filter(|c| range.contains(&c.start));
            out.extend(of_range.map(|c| {
                Bounds::new(
                    Point::new(px(c.x0), line.y),
                    Size::new(px(c.x1 - c.x0), px(LINE)),
                )
            }));
        }
    }

    fn register_font(&self, _: &[u8]) -> Result<(), String> {
        Ok(())
    }
}

fn lay_out(text: &str, width: Points) -> BidiLayout {
    let per_line = ((width.0 / CELL) as usize).max(1);
    // A row's characters, where it starts, and the direction of its
    // paragraph: that of the first letter up to a hard break.
    type Row = (Vec<(u32, char)>, u32, bool);
    let mut rows: Vec<Row> = Vec::new();
    let mut at = 0;
    for paragraph in text.split('\n') {
        let first = paragraph.chars().find(|c| c.is_alphabetic());
        let base_rtl = first.is_some_and(arabic);
        let mut row = (Vec::new(), at, base_rtl);
        for c in paragraph.chars() {
            if row.0.len() == per_line {
                rows.push(std::mem::replace(&mut row, (Vec::new(), at, base_rtl)));
            }
            row.0.push((at, c));
            at += c.len_utf16() as u32;
        }
        rows.push(row);
        at += 1;
    }
    let mut layout = BidiLayout {
        lines: Vec::new(),
        cells: Vec::new(),
    };
    for (i, (row, start, base_rtl)) in rows.into_iter().enumerate() {
        let cells = line_cells(&row, base_rtl);
        layout.lines.push(TextLine {
            start,
            end: row.last().map_or(start, |c| c.0 + c.1.len_utf16() as u32),
            y: px(i as f32 * LINE),
            width: px(cells.len() as f32 * CELL),
            height: px(LINE),
            ascender: px(16.0),
            descender: px(4.0),
            ..TextLine::default()
        });
        layout.cells.push(cells);
    }
    layout
}

#[derive(Clone, PartialEq, Props)]
struct PageProps {
    session: Option<EditorSession>,
}

#[component]
fn Page(props: PageProps) -> impl IntoElement {
    let session = props.session.clone().expect("a session");
    view()
        .child(
            view()
                .test_id("editor")
                .w(px(600.0))
                .h(px(400.0))
                .child(rich_editor().editor(session).size_full()),
        )
        .child(text("Ready"))
}

/// An editor of `doc` on `os`, focused, with its session.
fn open(doc: Value, os: Os) -> (Headless, EditorSession) {
    let mounted = Arc::new(std::sync::Mutex::new(None));
    let made = mounted.clone();
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        clock: nsh_engine::Clock::manual(std::time::SystemTime::now()),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Page>(move || {
            let session = session(doc.clone());
            *made.lock().unwrap() = Some(session.clone());
            PageProps {
                session: Some(session),
            }
        }))
    };
    config.environment.os = os;
    config.environment.apple_keyboard = os == Os::MacOs;
    config.environment.idiom = Idiom::Desktop;
    let mut app =
        Headless::start_with_text_engine(config, || BidiEngine).expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    app.type_text("id:editor", "").unwrap();
    let session = mounted.lock().unwrap().clone().expect("a session");
    (app, session)
}

/// Puts the caret at `at` (a document position), presses `key` `times`
/// times and returns the head after each press.
fn heads(
    app: &mut Headless,
    session: &EditorSession,
    at: usize,
    key: &str,
    times: usize,
) -> Vec<usize> {
    let state = session.state();
    let p = state.doc().resolve(at).unwrap();
    let mut tr = state.tr();
    tr.set_selection(nsh_base::rich_editor::state::TextSelection::new(p.clone(), p).into());
    session.dispatch(tr).unwrap();
    app.settle();
    (0..times)
        .map(|_| {
            app.press_key(key).unwrap();
            session.state().selection().head()
        })
        .collect()
}

// In the paragraphs below the text starts at document position 1, so the
// text offset 4 is position 5.
//
// `abc مرحبا بك` on screen, with the position at each place the caret has:
//
//   a b c _ ك ب _ ا ب ح ر م
//   1 2 3 4 5/13 12 11 10 9 8 7 6

#[test]
fn left_goes_left_through_arabic_after_latin() {
    let (mut app, ed) = open(paragraphs(&["abc مرحبا بك"]), Os::Linux);
    assert_eq!(
        heads(&mut app, &ed, 6, "left", 11),
        [7, 8, 9, 10, 11, 12, 13, 4, 3, 2, 1]
    );
}

#[test]
fn right_goes_right_through_arabic_after_latin() {
    let (mut app, ed) = open(paragraphs(&["abc مرحبا بك"]), Os::Linux);
    assert_eq!(
        heads(&mut app, &ed, 1, "right", 11),
        [2, 3, 4, 5, 12, 11, 10, 9, 8, 7, 6]
    );
}

#[test]
fn left_from_the_end_does_not_travel_right() {
    // `End` leaves the caret at 13, which shows at the Arabic's left edge.
    let (mut app, ed) = open(paragraphs(&["abc مرحبا بك"]), Os::Linux);
    keys(&mut app, &["end"]);
    assert_eq!(ed.state().selection().head(), 13);
    keys(&mut app, &["left"]);
    assert_eq!(ed.state().selection().head(), 4);
}

#[test]
fn the_other_platforms_keep_the_stored_order() {
    for os in [Os::Windows, Os::MacOs, Os::Web] {
        let (mut app, ed) = open(paragraphs(&["abc مرحبا بك"]), os);
        assert_eq!(
            heads(&mut app, &ed, 13, "left", 4),
            [12, 11, 10, 9],
            "{os:?}"
        );
    }
}

#[test]
fn an_arabic_paragraph_is_left_at_its_sides() {
    // Each of the three is one line; the middle reads from the right, so
    // its left side is its end and leads to the paragraph after it.
    let (mut app, ed) = open(paragraphs(&["one", "مرحبا", "two"]), Os::Linux);
    assert_eq!(
        heads(&mut app, &ed, 6, "left", 6),
        [7, 8, 9, 10, 11, 13],
        "Left goes on to the next paragraph"
    );
    assert_eq!(
        heads(&mut app, &ed, 11, "right", 6),
        [10, 9, 8, 7, 6, 4],
        "Right goes back to the paragraph before"
    );
}

#[test]
fn a_latin_paragraph_ending_in_arabic_is_left_at_its_right_side() {
    // The caret's rightmost place in the first paragraph is 6, between the
    // Arabic's first two letters, not its last position.
    let (mut app, ed) = open(paragraphs(&["abc مرحبا بك", "two"]), Os::Linux);
    assert_eq!(heads(&mut app, &ed, 7, "right", 2), [6, 15]);
}

#[test]
fn the_last_paragraphs_side_holds_the_caret() {
    let (mut app, ed) = open(paragraphs(&["abc مرحبا بك"]), Os::Linux);
    assert_eq!(heads(&mut app, &ed, 6, "right", 2), [6, 6]);
}

#[test]
fn shift_extends_the_way_the_key_points() {
    let (mut app, ed) = open(paragraphs(&["abc مرحبا بك"]), Os::Linux);
    assert_eq!(heads(&mut app, &ed, 9, "shift+left", 3), [10, 11, 12]);
    assert_eq!(ed.state().selection().anchor(), 9);
    assert_eq!(heads(&mut app, &ed, 9, "shift+right", 3), [8, 7, 6]);
    assert_eq!(ed.state().selection().anchor(), 9);
}

#[test]
fn shift_goes_on_to_the_next_paragraph() {
    let (mut app, ed) = open(paragraphs(&["مرحبا", "two"]), Os::Linux);
    assert_eq!(heads(&mut app, &ed, 5, "shift+left", 2), [6, 8]);
    assert_eq!(ed.state().selection().anchor(), 5);
}

#[test]
fn the_caret_stops_inside_a_ligature() {
    // `سلام`: lam and alef are one glyph, and the caret between them (3)
    // shows at its left edge, as after them (4).
    let (mut app, ed) = open(paragraphs(&["سلام"]), Os::Linux);
    assert_eq!(heads(&mut app, &ed, 1, "left", 4), [2, 3, 4, 5]);
    assert_eq!(heads(&mut app, &ed, 5, "right", 4), [4, 3, 2, 1]);
}

#[test]
fn a_wrapped_line_goes_on_at_the_side_the_paragraph_reads_to() {
    // 30 characters a line: the second line starts at position 31.
    let latin = format!("{}مرحبا", "a".repeat(30));
    let (mut app, ed) = open(paragraphs(&[&latin]), Os::Linux);
    // On the second line the leftmost place is 36 (after the last letter).
    assert_eq!(heads(&mut app, &ed, 30, "right", 3), [36, 35, 34]);
    assert_eq!(heads(&mut app, &ed, 35, "left", 3), [36, 30, 29]);

    let arabic = "ب".repeat(33);
    let (mut app, ed) = open(paragraphs(&[&arabic]), Os::Linux);
    assert_eq!(heads(&mut app, &ed, 29, "left", 4), [30, 31, 32, 33]);
    assert_eq!(heads(&mut app, &ed, 32, "right", 3), [31, 30, 29]);
}

#[test]
fn deleting_keeps_the_stored_order() {
    let (mut app, ed) = open(paragraphs(&["abc مرحبا بك"]), Os::Linux);
    heads(&mut app, &ed, 7, "backspace", 1);
    assert_eq!(doc_text(ed.state().doc()), "abc محبا بك");
    heads(&mut app, &ed, 6, "delete", 1);
    assert_eq!(doc_text(ed.state().doc()), "abc مبا بك");
}

#[test]
fn a_chip_in_arabic_is_selected_from_either_side() {
    // `با`, the chip at 3, `تث`: Left from 3 reaches the chip.
    let doc = json!({"type": "doc", "content": [{"type": "paragraph", "content": [
        {"type": "text", "text": "با"},
        {"type": "tag"},
        {"type": "text", "text": "تث"},
    ]}]});
    let (mut app, ed) = open(doc, Os::Linux);
    for (at, key) in [(3, "left"), (4, "right")] {
        heads(&mut app, &ed, at, key, 1);
        let state = ed.state();
        let node = state
            .selection()
            .as_node()
            .map(|_| state.selection().from());
        assert_eq!(node, Some(3), "{key} from {at}");
    }
}

#[test]
fn text_drawn_in_its_stored_order_is_walked_in_it() {
    // The default engine, like a terminal, draws Arabic from left to right.
    let mut app = start_on(paragraphs(&["one", "مرحبا", "two"]), Os::Linux, false);
    app.type_text("id:editor", "").unwrap();
    keys(&mut app, &["ctrl+home", "down", "home", "right", "right"]);
    see(&mut app, "Sel 8-8");
    keys(&mut app, &["end", "right"]);
    see(&mut app, "Sel 13-13");
    keys(&mut app, &["left", "left"]);
    see(&mut app, "Sel 10-10");
}

/// A paragraph of `lines` with hard breaks between them.
fn broken(lines: &[&str]) -> Value {
    let mut content = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            content.push(json!({"type": "hardBreak"}));
        }
        if !line.is_empty() {
            content.push(json!({"type": "text", "text": line}));
        }
    }
    json!({"type": "doc", "content": [{"type": "paragraph", "content": content}]})
}

#[test]
fn a_hard_break_leads_to_the_start_of_the_next_line() {
    // As in `GtkTextView`, where each such line is a paragraph with its own
    // direction: forward goes to its start, back to its end.
    let (mut app, ed) = open(broken(&["مرحبا", "abc"]), Os::Linux);
    assert_eq!(heads(&mut app, &ed, 5, "left", 2), [6, 7]);
    assert_eq!(heads(&mut app, &ed, 7, "right", 3), [8, 9, 10]);
    assert_eq!(heads(&mut app, &ed, 8, "left", 2), [7, 6]);
    let (mut app, ed) = open(broken(&["abc", "مرحبا"]), Os::Linux);
    assert_eq!(heads(&mut app, &ed, 3, "right", 2), [4, 5]);
    assert_eq!(heads(&mut app, &ed, 5, "left", 5), [6, 7, 8, 9, 10]);
}

#[test]
fn an_empty_line_reads_as_the_text_before_it() {
    let (mut app, ed) = open(broken(&["مرحبا", "", "سلم"]), Os::Linux);
    assert_eq!(heads(&mut app, &ed, 5, "left", 4), [6, 7, 8, 9]);
    assert_eq!(heads(&mut app, &ed, 9, "right", 4), [8, 7, 6, 5]);
}

#[test]
fn an_empty_paragraph_reads_as_the_text_before_it() {
    let (mut app, ed) = open(paragraphs(&["مرحبا", "", "سلم"]), Os::Linux);
    assert_eq!(heads(&mut app, &ed, 5, "left", 4), [6, 8, 10, 11]);
    assert_eq!(heads(&mut app, &ed, 11, "right", 4), [10, 8, 6, 5]);
    let (mut app, ed) = open(paragraphs(&["one", "", "two"]), Os::Linux);
    assert_eq!(heads(&mut app, &ed, 3, "right", 4), [4, 6, 8, 9]);
}

#[test]
fn an_empty_paragraph_after_text_in_its_stored_order_follows_it() {
    let mut app = start_on(paragraphs(&["مرحبا", "", "two"]), Os::Linux, false);
    app.type_text("id:editor", "").unwrap();
    keys(&mut app, &["ctrl+home", "end", "right", "right"]);
    see(&mut app, "Sel 10-10");
}

#[test]
fn both_ends_of_a_short_arabic_word_are_reached() {
    // `abc من def`: before the word (5) and after it (7) show at its left
    // side. Through the word the arrows go to its end, from outside to the
    // nearer one.
    let (mut app, ed) = open(paragraphs(&["abc من def"]), Os::Linux);
    assert_eq!(heads(&mut app, &ed, 6, "left", 2), [7, 4]);
    assert_eq!(heads(&mut app, &ed, 4, "right", 3), [5, 6, 8]);
}

#[test]
fn a_chip_in_arabic_is_passed() {
    // `با`, the chip at 3, `تث`.
    let doc = json!({"type": "doc", "content": [{"type": "paragraph", "content": [
        {"type": "text", "text": "با"},
        {"type": "tag"},
        {"type": "text", "text": "تث"},
    ]}]});
    let (mut app, ed) = open(doc, Os::Linux);
    // The chip, then its far side, then on. A node selection's head is its
    // end.
    assert_eq!(heads(&mut app, &ed, 3, "left", 3)[1..], [4, 5]);
    assert_eq!(heads(&mut app, &ed, 4, "right", 3)[1..], [3, 2]);
}

#[test]
fn a_chip_beside_an_arabic_run_is_selected() {
    // `abc با`, the chip at 7, ` d`. The chip takes the word's direction, so
    // the position after it (8) shows at its left side.
    let doc = json!({"type": "doc", "content": [{"type": "paragraph", "content": [
        {"type": "text", "text": "abc با"},
        {"type": "tag"},
        {"type": "text", "text": " d"},
    ]}]});
    let (mut app, ed) = open(doc, Os::Linux);
    let mut walk = |at, key| -> Vec<(bool, usize)> {
        heads(&mut app, &ed, at, key, 0);
        (0..3)
            .map(|_| {
                app.press_key(key).unwrap();
                let state = ed.state();
                let sel = state.selection();
                (sel.as_node().is_some(), sel.from())
            })
            .collect()
    };
    assert_eq!(walk(6, "right"), [(false, 8), (true, 7), (false, 9)]);
    assert_eq!(walk(9, "left"), [(true, 7), (false, 8), (false, 6)]);
}

#[test]
fn a_chip_between_the_runs_is_selected_from_both_sides() {
    // Whatever side of the chip each position shows at, going over the
    // whole line passes it once.
    for texts in [
        ["مرحبا ", "ab"],
        ["abc با", " d"],
        ["با", "ab"],
        ["ab", "با"],
    ] {
        let doc = json!({"type": "doc", "content": [{"type": "paragraph", "content": [
            {"type": "text", "text": texts[0]},
            {"type": "tag"},
            {"type": "text", "text": texts[1]},
        ]}]});
        let len = texts.concat().chars().count() + 1;
        let at = texts[0].chars().count() + 1;
        for key in ["left", "right"] {
            let (mut app, ed) = open(doc.clone(), Os::Linux);
            // From the line's other side: as far as the other key goes.
            let back = if key == "left" { "right" } else { "left" };
            heads(&mut app, &ed, at, back, len + 3);
            let mut chips = 0;
            for _ in 0..len + 3 {
                keys(&mut app, &[key]);
                let state = ed.state();
                let sel = state.selection();
                chips += usize::from(sel.as_node().is_some() && sel.from() == at);
            }
            assert_eq!(chips, 1, "{key} in {texts:?}");
        }
    }
}
