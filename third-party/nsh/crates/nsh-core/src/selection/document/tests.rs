use super::*;
use crate::geometry::bounds;

/// The rows of a document that are mounted, each line cut into parts:
/// characters are 10 wide and rows 20 high.
struct Rows {
    document: SelectionDocument,
    texts: Vec<(u32, String, bool, Bounds<Points>)>,
}

fn document(lines: &[&str]) -> SelectionDocument {
    let mut text = String::new();
    let lines = lines
        .iter()
        .enumerate()
        .map(|(i, line)| {
            let start = text.len() as u32;
            text.push_str(line);
            DocumentLine {
                // Ids have gaps: rows that show no code.
                id: i as u32 * 2,
                key: i as u32,
                source: 0,
                start,
                end: text.len() as u32,
            }
        })
        .collect();
    SelectionDocument::new(vec![text.into()], lines)
}

/// Lines `mounted` of `document`, in parts of `wrap` characters.
fn rows(document: &SelectionDocument, mounted: Range<usize>, wrap: usize) -> Rows {
    let mut texts = Vec::new();
    for i in mounted {
        let chars: Vec<char> = document.line(i).chars().collect();
        let parts: Vec<String> = match chars.is_empty() {
            true => vec![String::new()],
            false => chars.chunks(wrap).map(|c| c.iter().collect()).collect(),
        };
        for (n, part) in parts.into_iter().enumerate() {
            let top = (i * 100 + n * 20) as f32;
            let width = part.chars().count() as f32 * 10.0;
            let frame = bounds(
                point(Points(0.0), Points(top)),
                size(Points(width), Points(20.0)),
            );
            texts.push((document.0.lines[i].id, part, n > 0, frame));
        }
    }
    Rows {
        document: document.clone(),
        texts,
    }
}

impl SelectionTexts for Rows {
    fn len(&self) -> usize {
        self.texts.len()
    }
    fn content(&self, i: usize) -> &str {
        &self.texts[i].1
    }
    fn frame(&self, i: usize) -> Bounds<Points> {
        self.texts[i].3
    }
    fn offset_at(&self, i: usize, p: Point<Points>) -> u32 {
        ((p.x.0 / 10.0).round() as u32).min(utf16_len(&self.texts[i].1))
    }
    fn continues(&self, i: usize) -> bool {
        self.texts[i].2
    }
    fn document(&self) -> Option<SelectionDocument> {
        Some(self.document.clone())
    }
    fn document_line(&self, i: usize) -> Option<u32> {
        Some(self.texts[i].0).filter(|&id| id != FILLER)
    }
}

/// The point before character `column` of part `part` of line `line`.
fn at(line: usize, part: usize, column: usize) -> Point<Points> {
    point(
        Points(column as f32 * 10.0),
        Points((line * 100 + part * 20 + 10) as f32),
    )
}

/// The id of a mounted text that shows no line.
const FILLER: u32 = u32::MAX;

const LINES: [&str; 8] = ["zero", "one", "", "three", "four", "five", "six", "seven"];

#[test]
fn select_all_takes_the_lines_that_are_not_mounted() {
    let doc = document(&LINES);
    let shown = rows(&doc, 3..5, 80);
    let mut model = SelectionModel::new();
    assert!(model.select_all(&shown));
    assert_eq!(model.text(&shown), LINES.join("\n"));
    assert_eq!(model.start_offset(&shown), 0);
    assert_eq!(model.html(&shown), None, "part of it is not mounted");
    // The mounted texts show it whole.
    assert_eq!(model.ranges(&shown), vec![(0, 0..5), (1, 0..4)]);
    // Rows come and go, all of them too: the copy stays.
    for mounted in [5..8, 0..0, 0..2] {
        let shown = rows(&doc, mounted, 80);
        model.texts_changed(&shown);
        assert!(!model.is_empty());
        assert_eq!(model.text(&shown), LINES.join("\n"));
        assert_eq!(model.ranges(&shown).len(), shown.len());
    }
    assert!(model.clear());
    assert!(model.is_empty());
}

#[test]
fn a_drag_keeps_an_anchor_that_is_not_mounted_any_more() {
    let doc = document(&LINES);
    let mut model = SelectionModel::new();
    let shown = rows(&doc, 0..3, 80);
    model.press(&shown, at(1, 0, 1), 1, false);
    assert!(model.is_empty());
    let shown = rows(&doc, 4..7, 80);
    model.texts_changed(&shown);
    assert!(model.drag(&shown, at(5, 0, 2)));
    assert_eq!(model.text(&shown), "ne\n\nthree\nfour\nfi");
    assert_eq!(model.start_offset(&shown), 6);
    assert_eq!(model.ranges(&shown), vec![(0, 0..4), (1, 0..2)]);
    // Upward too, back past the anchor.
    let shown = rows(&doc, 0..2, 80);
    model.texts_changed(&shown);
    assert!(model.drag(&shown, at(0, 0, 2)));
    assert_eq!(model.text(&shown), "ro\no");
}

#[test]
fn a_text_that_shows_no_line_is_the_end_of_the_one_above() {
    let doc = document(&LINES);
    let mut shown = rows(&doc, 3..7, 80);
    for filler in [0, 3] {
        shown.texts[filler].0 = FILLER;
        shown.texts[filler].1.clear();
    }
    let mut model = SelectionModel::new();
    model.press(&shown, at(4, 0, 1), 1, false);
    assert!(model.drag(&shown, at(6, 0, 0)));
    assert_eq!(model.text(&shown), "our\nfive");
    // Above every line there is: the first one's start.
    assert!(model.drag(&shown, at(3, 0, 0)));
    assert_eq!(model.text(&shown), "f");
}

#[test]
fn words_and_lines_run_on_over_a_wrap() {
    let doc = document(&["alpha beta", "gamma"]);
    let shown = rows(&doc, 0..2, 3);
    let mut model = SelectionModel::new();
    model.press(&shown, at(0, 1, 1), 2, false);
    assert_eq!(model.text(&shown), "alpha");
    assert_eq!(model.ranges(&shown), vec![(0, 0..3), (1, 0..2)]);
    model.press(&shown, at(0, 1, 1), 3, false);
    assert_eq!(model.text(&shown), "alpha beta");
    // A press at the start of a part leaves the caret there.
    model.press(&shown, at(0, 2, 0), 1, false);
    assert_eq!(model.focus(), Some(TextPosition::new(2, 0)));
}

#[test]
fn keys_extend_past_what_is_mounted() {
    let doc = document(&LINES);
    let shown = rows(&doc, 3..5, 80);
    let mut model = SelectionModel::new();
    let forward = Direction::Forward;
    assert!(!model.extend(&shown, Movement::Character, forward));
    model.press(&shown, at(4, 0, 2), 1, false);
    model.extend(&shown, Movement::Line, forward);
    assert_eq!(
        model.text(&shown),
        "ur\nfi",
        "the line below is not mounted"
    );
    model.extend(&shown, Movement::LineEdge, forward);
    assert_eq!(model.text(&shown), "ur\nfive");
    model.extend(&shown, Movement::Document, forward);
    assert_eq!(model.text(&shown), "ur\nfive\nsix\nseven");
    model.extend(&shown, Movement::Character, Direction::Backward);
    assert_eq!(model.text(&shown), "ur\nfive\nsix\nseve");
    model.extend(&shown, Movement::Document, Direction::Backward);
    assert_eq!(model.text(&shown), "zero\none\n\nthree\nfo");
    assert_eq!(model.start_offset(&shown), 0);
}

#[test]
fn a_selection_follows_its_lines_into_another_document() {
    let doc = document(&LINES);
    let shown = rows(&doc, 3..6, 80);
    let mut model = SelectionModel::new();
    model.press(&shown, at(3, 0, 1), 1, false);
    model.drag(&shown, at(5, 0, 2));
    // Lines come before its own (a gap that expanded) and between them.
    let text: Arc<str> = "newthreefourfive".into();
    let line = |id, key, start, end| DocumentLine {
        id,
        key,
        source: 0,
        start,
        end,
    };
    let next = SelectionDocument::new(
        vec![Arc::clone(&text)],
        vec![
            line(0, 90, 0, 3),
            line(1, 3, 3, 8),
            line(2, 91, 0, 3),
            line(3, 4, 8, 12),
            line(4, 5, 12, 16),
        ],
    );
    let shown = rows(&next, 0..1, 80);
    // A copy before the backend tells of the change has it already.
    assert_eq!(model.text(&shown), "hree\nnew\nfour\nfi");
    model.texts_changed(&shown);
    assert_eq!(model.text(&shown), "hree\nnew\nfour\nfi");
    // One end's line is gone: so is the selection.
    let next = SelectionDocument::new(vec![text], vec![line(0, 3, 3, 8)]);
    assert!(model.texts_changed(&rows(&next, 0..1, 80)));
    assert!(model.is_empty());
}

#[test]
fn a_token_names_a_document_while_it_lives() {
    let doc = document(&LINES);
    let token = doc.token();
    assert!(token > 0);
    assert_eq!(doc.clone().token(), token);
    assert_eq!(SelectionDocument::from_token(token), Some(doc.clone()));
    drop(doc);
    assert_eq!(SelectionDocument::from_token(token), None);
    assert_eq!(SelectionDocument::from_token(0), None);
}
