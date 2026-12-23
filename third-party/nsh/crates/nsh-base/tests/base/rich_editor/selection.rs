//! Selection and navigation on a desktop: arrows by grapheme, line, word
//! and edge, Shift extending, presses (single, double, triple, on an
//! atom), drags across blocks, and edits of a selection that spans
//! blocks.
//!
//! Positions: in `paragraphs(&["ab", "cd"])` the first paragraph's text
//! is 1..3, the second's 5..7, the document's size 8.

use std::sync::{Arc, Mutex};

use nsh_base::rich_editor::{
    state::{Affinity, EditorState, EditorStateConfig, TextSelection, Transaction},
    view::{EditorSession, NodeViews},
};
use nsh_testing::DragOptions;

use super::*;

/// Focuses the editor and puts the caret at the document's start.
fn focus_start(app: &mut Headless) {
    app.type_text("id:editor", "").unwrap();
    keys(app, &["ctrl+home"]);
    see(app, "Sel 1-1");
}

#[test]
fn left_and_right_step_one_grapheme() {
    let mut app = start(paragraphs(&["abc"]));
    focus_start(&mut app);
    keys(&mut app, &["right"]);
    see(&mut app, "Sel 2-2");
    keys(&mut app, &["right", "right"]);
    see(&mut app, "Sel 4-4");
    // At the document's end the caret stays.
    keys(&mut app, &["right"]);
    see(&mut app, "Sel 4-4");
    keys(&mut app, &["left"]);
    see(&mut app, "Sel 3-3");
}

#[test]
fn a_grapheme_cluster_is_one_step() {
    // "e" + a combining acute: two UTF-16 units, one grapheme.
    let mut app = start(paragraphs(&["e\u{301}x"]));
    focus_start(&mut app);
    keys(&mut app, &["right"]);
    see(&mut app, "Sel 3-3");
    keys(&mut app, &["left"]);
    see(&mut app, "Sel 1-1");
}

#[test]
fn arrows_cross_block_boundaries_in_one_step() {
    let mut app = start(paragraphs(&["ab", "cd"]));
    focus_start(&mut app);
    keys(&mut app, &["right", "right"]);
    see(&mut app, "Sel 3-3");
    // ProseMirror: the end of one textblock to the start of the next is
    // one step (the positions between the blocks hold no cursor).
    keys(&mut app, &["right"]);
    see(&mut app, "Sel 5-5");
    keys(&mut app, &["left"]);
    see(&mut app, "Sel 3-3");
    // At the document's start the caret stays.
    keys(&mut app, &["left", "left", "left"]);
    see(&mut app, "Sel 1-1");
}

#[test]
fn up_and_down_move_between_blocks() {
    let mut app = start(paragraphs(&["abc", "def", "ghi"]));
    focus_start(&mut app);
    keys(&mut app, &["down"]);
    see(&mut app, "Sel 6-6");
    keys(&mut app, &["down"]);
    see(&mut app, "Sel 11-11");
    keys(&mut app, &["up", "up"]);
    see(&mut app, "Sel 1-1");
    // Browser: up on the first line goes to the document's start, down
    // on the last to its end.
    keys(&mut app, &["right", "up"]);
    see(&mut app, "Sel 1-1");
    keys(&mut app, &["ctrl+end", "left", "left", "down"]);
    see(&mut app, "Sel 14-14");
}

#[test]
fn up_and_down_keep_their_column() {
    let mut app = start(paragraphs(&["abc", "", "abc"]));
    focus_start(&mut app);
    keys(&mut app, &["right", "right"]);
    see(&mut app, "Sel 3-3");
    // Through an empty paragraph and back out at the same x.
    keys(&mut app, &["down"]);
    see(&mut app, "Sel 6-6");
    keys(&mut app, &["down"]);
    see(&mut app, "Sel 10-10");
}

#[test]
fn home_and_end_go_to_the_line_edges() {
    let mut app = start(paragraphs(&["abc", "defg"]));
    focus_start(&mut app);
    keys(&mut app, &["down", "right"]);
    see(&mut app, "Sel 7-7");
    keys(&mut app, &["end"]);
    see(&mut app, "Sel 10-10");
    keys(&mut app, &["home"]);
    see(&mut app, "Sel 6-6");
}

#[test]
fn ctrl_home_and_ctrl_end_go_to_the_document_edges() {
    let mut app = start(paragraphs(&["abc", "defg"]));
    app.type_text("id:editor", "").unwrap();
    keys(&mut app, &["ctrl+end"]);
    see(&mut app, "Sel 10-10");
    keys(&mut app, &["ctrl+home"]);
    see(&mut app, "Sel 1-1");
    keys(&mut app, &["ctrl+shift+end"]);
    see(&mut app, "Sel 1-10");
}

#[test]
fn ctrl_left_and_right_move_by_word() {
    let mut app = start(paragraphs(&["hello big world", "next"]));
    focus_start(&mut app);
    // Browser (Windows / Linux take word ends going right as Chrome on
    // Linux does): to the end of the next word.
    keys(&mut app, &["ctrl+right"]);
    see(&mut app, "Sel 6-6");
    keys(&mut app, &["ctrl+right"]);
    see(&mut app, "Sel 10-10");
    keys(&mut app, &["ctrl+left"]);
    see(&mut app, "Sel 7-7");
    keys(&mut app, &["ctrl+right", "ctrl+right"]);
    see(&mut app, "Sel 16-16");
    // Past the last word, into the next block.
    keys(&mut app, &["ctrl+right"]);
    see(&mut app, "Sel 18-18");
}

#[test]
fn shift_arrows_extend_from_a_fixed_anchor() {
    let mut app = start(paragraphs(&["abcd"]));
    focus_start(&mut app);
    keys(&mut app, &["right", "right"]);
    see(&mut app, "Sel 3-3");
    keys(&mut app, &["shift+left", "shift+left"]);
    see(&mut app, "Sel 1-3");
    // The anchor stays at 3: the head crosses it.
    keys(&mut app, &["shift+right", "shift+right", "shift+right"]);
    see(&mut app, "Sel 3-4");
}

#[test]
fn shift_down_extends_across_blocks() {
    let mut app = start(paragraphs(&["ab", "cd"]));
    focus_start(&mut app);
    keys(&mut app, &["shift+down"]);
    see(&mut app, "Sel 1-5");
    keys(&mut app, &["shift+end"]);
    see(&mut app, "Sel 1-7");
}

#[test]
fn left_and_right_collapse_a_range_to_its_edge() {
    let mut app = start(paragraphs(&["abcd"]));
    focus_start(&mut app);
    keys(&mut app, &["right", "shift+right", "shift+right"]);
    see(&mut app, "Sel 2-4");
    // ProseMirror / browser: a range collapses to its start or end, the
    // caret moves no further.
    keys(&mut app, &["left"]);
    see(&mut app, "Sel 2-2");
    keys(&mut app, &["shift+right", "shift+right", "right"]);
    see(&mut app, "Sel 4-4");
}

#[test]
fn mod_a_selects_everything() {
    let mut app = start(paragraphs(&["ab", "cd"]));
    focus_start(&mut app);
    keys(&mut app, &["mod+a"]);
    // An AllSelection: 0 to the document's size.
    see(&mut app, "Sel 0-8");
    app.type_text("id:editor", "x").unwrap();
    see(&mut app, &doc("x"));
    see(&mut app, "Types paragraph");
    see(&mut app, "Sel 2-2");
}

/// A paragraph, a `stock` atom, a paragraph: `ab` 1..3, the atom 4..5,
/// `cd` 6..8.
fn with_atom() -> Value {
    json!({"type": "doc", "content": [
        {"type": "paragraph", "content": [{"type": "text", "text": "ab"}]},
        {"type": "stock", "attrs": {"symbol": "AAPL"}},
        {"type": "paragraph", "content": [{"type": "text", "text": "cd"}]},
    ]})
}

#[test]
fn arrows_select_a_block_atom_and_leave_it() {
    let mut app = start(with_atom());
    focus_start(&mut app);
    keys(&mut app, &["end", "right"]);
    see(&mut app, "Sel 4-5");
    keys(&mut app, &["right"]);
    see(&mut app, "Sel 6-6");
    keys(&mut app, &["left"]);
    see(&mut app, "Sel 4-5");
    keys(&mut app, &["left"]);
    see(&mut app, "Sel 3-3");
}

#[test]
fn up_and_down_select_a_block_atom() {
    let mut app = start(with_atom());
    focus_start(&mut app);
    keys(&mut app, &["down"]);
    see(&mut app, "Sel 4-5");
    keys(&mut app, &["down"]);
    see(&mut app, "Sel 6-6");
    keys(&mut app, &["up"]);
    see(&mut app, "Sel 4-5");
    keys(&mut app, &["up"]);
    see(&mut app, "Sel 3-3");
}

#[test]
fn pressing_an_atom_selects_it() {
    let mut app = start(with_atom());
    focus_start(&mut app);
    app.press("text:Stock AAPL").unwrap();
    see(&mut app, "Sel 4-5");
    // Backspace deletes the selected atom.
    keys(&mut app, &["backspace"]);
    see(&mut app, "Types paragraph,paragraph");
}

#[test]
fn a_double_press_selects_a_word() {
    let mut app = start(paragraphs(&["hello big world"]));
    focus_start(&mut app);
    let at = Point::new(px(1.0), px(1.0));
    app.press_at("text:hello big world", at).unwrap();
    app.press_at("text:hello big world", at).unwrap();
    see(&mut app, "Sel 1-6");
}

#[test]
fn a_triple_press_selects_a_block_text() {
    let mut app = start(paragraphs(&["first", "hello big world"]));
    focus_start(&mut app);
    let at = Point::new(px(1.0), px(1.0));
    for _ in 0..3 {
        app.press_at("text:hello big world", at).unwrap();
    }
    see(&mut app, "Sel 8-23");
}

#[test]
#[ignore = "the headless drag is a finger, which presses inside a scroll view only once it rests; a mouse drag is checked in a real window"]
fn a_drag_selects_across_blocks() {
    let mut app = start(paragraphs(&["ab", "cd"]));
    focus_start(&mut app);
    // From the middle of `ab` (between a and b) far right and down: the
    // end of `cd`.
    app.drag(
        "text:ab",
        Point::new(px(300.0), px(40.0)),
        DragOptions::default(),
    )
    .unwrap();
    see(&mut app, "Sel 2-7");
}

#[test]
fn typing_replaces_a_selection_across_blocks() {
    let mut app = start(paragraphs(&["ab", "cd"]));
    focus_start(&mut app);
    keys(
        &mut app,
        &["right", "shift+right", "shift+right", "shift+right"],
    );
    see(&mut app, "Sel 2-6");
    app.type_text("id:editor", "X").unwrap();
    see(&mut app, &doc("aXd"));
    see(&mut app, "Tree doc(paragraph(\"aXd\"))");
    see(&mut app, "Sel 3-3");
}

#[test]
fn backspace_deletes_a_selection_across_blocks() {
    let mut app = start(paragraphs(&["ab", "cd", "ef"]));
    focus_start(&mut app);
    keys(&mut app, &["right", "shift+down", "shift+down"]);
    see(&mut app, "Sel 2-10");
    keys(&mut app, &["backspace"]);
    see(&mut app, &doc("af"));
    see(&mut app, "Tree doc(paragraph(\"af\"))");
    see(&mut app, "Sel 2-2");
}

/// Notes on `session` for each transaction that sets the selection whether
/// it carries prosemirror-view's `pointer` meta.
pub(super) fn note_pointer(session: &EditorSession) -> Arc<Mutex<Vec<bool>>> {
    let noted = Arc::new(Mutex::new(Vec::new()));
    let note = noted.clone();
    session.set_dispatch_transaction(Some(Arc::new(
        move |session: &EditorSession, tr: Transaction| {
            if tr.selection_set() {
                let pointer = tr.get_meta("pointer") == Some(&Value::Bool(true));
                note.lock().unwrap().push(pointer);
            }
            if let Ok((state, applied)) = session.state().apply_transaction(tr) {
                session.commit(state, &applied);
            }
        },
    )));
    noted
}

/// [`start_with`], noting for each transaction that sets the selection
/// whether it carries prosemirror-view's `pointer` meta.
pub(super) fn start_noting_pointer(
    doc: Value,
    os: Os,
    idiom: Idiom,
) -> (Headless, Arc<Mutex<Vec<bool>>>) {
    let session = session(doc);
    let noted = note_pointer(&session);
    let app = start_session(move || session.clone(), os, os == Os::Ios, idiom);
    (app, noted)
}

#[test]
fn a_press_selects_with_the_pointer_meta_and_a_key_without() {
    let (mut app, noted) =
        start_noting_pointer(paragraphs(&["ab", "cd"]), Os::Linux, Idiom::Desktop);
    app.press_at("text:cd", Point::new(px(1.0), px(1.0)))
        .unwrap();
    see(&mut app, "Sel 5-5");
    assert_eq!(noted.lock().unwrap().last(), Some(&true));
    keys(&mut app, &["right"]);
    see(&mut app, "Sel 6-6");
    assert_eq!(noted.lock().unwrap().last(), Some(&false));
}

#[test]
fn line_edge_from_non_text_selections_moves_to_line_edge() {
    let mut app = start(json!({"type": "doc", "content": [
        {"type": "paragraph", "content": [{"type": "text", "text": "before"}]},
        {"type": "stock", "attrs": {"symbol": "AAPL"}},
        {"type": "paragraph", "content": [{"type": "text", "text": "after"}]}
    ]}));
    app.type_text("id:editor", "").unwrap();

    // 1. AllSelection (Ctrl/Cmd+A): Home goes to start of first line, End to end of last line.
    keys(&mut app, &["mod+a"]);
    see(&mut app, "Sel 0-16");
    keys(&mut app, &["home"]);
    see(&mut app, "Sel 1-1");
    keys(&mut app, &["mod+a"]);
    see(&mut app, "Sel 0-16");
    keys(&mut app, &["end"]);
    see(&mut app, "Sel 15-15");

    // 2. Block NodeSelection on `stock` (8..9): Home moves to preceding line start,
    //    End moves to following line end.
    keys(&mut app, &["home", "left"]);
    see(&mut app, "Sel 8-9");
    keys(&mut app, &["home"]);
    see(&mut app, "Sel 1-1");

    keys(&mut app, &["end", "right"]);
    see(&mut app, "Sel 8-9");
    keys(&mut app, &["end"]);
    see(&mut app, "Sel 15-15");
}

#[test]
fn vertical_moves_collapse_to_the_travel_edge() {
    let mut app = start(paragraphs(&["zero", "two", "three", "four", "five"]));
    focus_start(&mut app);
    let forward = |app: &mut Headless| {
        keys(app, &["ctrl+home", "down", "shift+down", "shift+down"]);
        see(app, "Sel 7-19");
    };
    let backward = |app: &mut Headless| {
        keys(app, &["ctrl+home", "down", "down", "down"]);
        keys(app, &["shift+up", "shift+up"]);
        see(app, "Sel 7-19");
    };

    forward(&mut app);
    keys(&mut app, &["up"]);
    see(&mut app, "Sel 1-1");

    forward(&mut app);
    keys(&mut app, &["down"]);
    see(&mut app, "Sel 25-25");

    backward(&mut app);
    keys(&mut app, &["up"]);
    see(&mut app, "Sel 1-1");

    backward(&mut app);
    keys(&mut app, &["down"]);
    see(&mut app, "Sel 25-25");
}

#[test]
fn vertical_moves_use_the_collapsed_edges_x() {
    let mut app = start(paragraphs(&["0123456789", "0123456789", "0123456789"]));
    focus_start(&mut app);
    let forward = |app: &mut Headless| {
        keys(app, &["ctrl+home", "down", "right", "right"]);
        for _ in 0..4 {
            keys(app, &["shift+right"]);
        }
        see(app, "Sel 15-19");
    };
    let backward = |app: &mut Headless| {
        keys(app, &["ctrl+home", "down"]);
        for _ in 0..6 {
            keys(app, &["right"]);
        }
        for _ in 0..4 {
            keys(app, &["shift+left"]);
        }
        see(app, "Sel 15-19");
    };

    forward(&mut app);
    keys(&mut app, &["up"]);
    see(&mut app, "Sel 3-3");

    backward(&mut app);
    keys(&mut app, &["up"]);
    see(&mut app, "Sel 3-3");

    forward(&mut app);
    keys(&mut app, &["down"]);
    see(&mut app, "Sel 31-31");

    backward(&mut app);
    keys(&mut app, &["down"]);
    see(&mut app, "Sel 31-31");
}

#[test]
fn page_moves_collapse_to_the_travel_edge() {
    let texts: Vec<String> = (0..30).map(|i| format!("p{i:02}")).collect();
    let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
    let mut app = start(paragraphs(&refs));
    focus_start(&mut app);
    let forward = |app: &mut Headless| {
        keys(app, &["ctrl+home"]);
        for _ in 0..5 {
            keys(app, &["down"]);
        }
        for _ in 0..20 {
            keys(app, &["shift+down"]);
        }
        see(app, "Sel 26-126");
    };
    let backward = |app: &mut Headless| {
        keys(app, &["ctrl+home"]);
        for _ in 0..25 {
            keys(app, &["down"]);
        }
        for _ in 0..20 {
            keys(app, &["shift+up"]);
        }
        see(app, "Sel 26-126");
    };

    forward(&mut app);
    keys(&mut app, &["pageup"]);
    see(&mut app, "Sel 1-1");

    forward(&mut app);
    keys(&mut app, &["pagedown"]);
    see(&mut app, "Sel 146-146");

    backward(&mut app);
    keys(&mut app, &["pageup"]);
    see(&mut app, "Sel 1-1");

    backward(&mut app);
    keys(&mut app, &["pagedown"]);
    see(&mut app, "Sel 146-146");
}

#[test]
fn vertical_moves_at_the_first_or_last_line_collapse_to_the_edge() {
    let mut app = start(paragraphs(&["one", "two", "three"]));
    focus_start(&mut app);
    let select = |app: &mut Headless| {
        keys(app, &["ctrl+home", "right"]);
        keys(app, &["shift+down", "shift+down", "shift+right"]);
        see(app, "Sel 2-13");
    };

    select(&mut app);
    keys(&mut app, &["up"]);
    see(&mut app, "Sel 2-2");

    select(&mut app);
    keys(&mut app, &["down"]);
    see(&mut app, "Sel 13-13");
}

#[test]
fn shift_vertical_moves_keep_extending_from_the_head() {
    let mut app = start(paragraphs(&["zero", "two", "three", "four", "five"]));
    focus_start(&mut app);
    keys(&mut app, &["down", "shift+down", "shift+down"]);
    see(&mut app, "Sel 7-19");
    keys(&mut app, &["shift+up"]);
    see(&mut app, "Sel 7-12");

    keys(&mut app, &["ctrl+home", "down", "down", "down"]);
    keys(&mut app, &["shift+up", "shift+up"]);
    see(&mut app, "Sel 7-19");
    keys(&mut app, &["shift+down"]);
    see(&mut app, "Sel 12-19");
}

#[test]
fn mod_a_vertical_and_page_moves_collapse_to_text_edges() {
    let mut app = start(paragraphs(&["one", "two", "three"]));
    focus_start(&mut app);

    keys(&mut app, &["mod+a"]);
    see(&mut app, "Sel 0-17");
    keys(&mut app, &["up"]);
    see(&mut app, "Sel 1-1");

    keys(&mut app, &["mod+a"]);
    see(&mut app, "Sel 0-17");
    keys(&mut app, &["down"]);
    see(&mut app, "Sel 16-16");

    keys(&mut app, &["mod+a"]);
    see(&mut app, "Sel 0-17");
    keys(&mut app, &["pageup"]);
    see(&mut app, "Sel 1-1");

    keys(&mut app, &["mod+a"]);
    see(&mut app, "Sel 0-17");
    keys(&mut app, &["pagedown"]);
    see(&mut app, "Sel 16-16");
}

#[test]
fn page_moves_skip_block_atoms_at_document_edges() {
    let mut app = start_bare(json!({"type": "doc", "content": [
        {"type": "horizontalRule"},
        {"type": "paragraph", "content": [{"type": "text", "text": "one"}]},
        {"type": "horizontalRule"}
    ]}));
    app.type_text("id:editor", "").unwrap();

    keys(&mut app, &["mod+a", "pageup"]);
    see(&mut app, "Sel 2-2");
    keys(&mut app, &["shift+pagedown"]);
    see(&mut app, "Sel 2-5");

    keys(&mut app, &["mod+a", "pagedown"]);
    see(&mut app, "Sel 5-5");
    keys(&mut app, &["shift+pageup"]);
    see(&mut app, "Sel 2-5");
}

fn start_bare(doc: Value) -> Headless {
    start_session(
        move || {
            let schema = schema();
            let doc = schema.node_from_json(&doc).unwrap();
            let state = EditorState::create(EditorStateConfig::new(schema).doc(doc)).unwrap();
            EditorSession::new(state, NodeViews::new())
        },
        Os::Linux,
        false,
        Idiom::Desktop,
    )
}

struct WrapEngine;

struct WrapPrepared(String);

impl WrapEngine {
    fn lines(text: &str, max_width: Option<Points>) -> Vec<nsh_core::TextLine> {
        let limit = max_width.map_or(f32::INFINITY, |w| w.0);
        let mut lines = Vec::new();
        let (mut start, mut end) = (0u32, 0u32);
        let (mut x, mut y) = (0.0f32, 0.0f32);
        for ch in text.chars() {
            if x > 0.0 && x + 10.0 > limit {
                lines.push(nsh_core::TextLine {
                    start,
                    end,
                    width: px(x),
                    y: px(y),
                    height: px(20.0),
                    ascender: px(16.0),
                    descender: px(4.0),
                    ..Default::default()
                });
                start = end;
                (x, y) = (0.0, y + 20.0);
            }
            end += ch.len_utf16() as u32;
            x += 10.0;
        }
        lines.push(nsh_core::TextLine {
            start,
            end,
            width: px(x),
            y: px(y),
            height: px(20.0),
            ascender: px(16.0),
            descender: px(4.0),
            ..Default::default()
        });
        lines
    }
}

impl nsh_core::TextEngine for WrapEngine {
    type Prepared = WrapPrepared;

    fn prepare(&self, text: &nsh_core::AttributedText) -> Self::Prepared {
        WrapPrepared(text.text.clone())
    }

    fn measure(&self, prepared: &Self::Prepared, max_width: Option<Points>) -> Size<Points> {
        let lines = Self::lines(&prepared.0, max_width);
        let width = lines.iter().map(|line| line.width.0).fold(0.0, f32::max);
        Size::new(px(width), px(lines.len() as f32 * 20.0))
    }

    fn layout(&self, prepared: &Self::Prepared, size: Size<Points>) -> nsh_core::TextLayout {
        nsh_core::TextLayout(Arc::new(Self::lines(&prepared.0, Some(size.width))))
    }

    fn lines(&self, layout: &nsh_core::TextLayout) -> Vec<nsh_core::TextLine> {
        layout
            .downcast::<Vec<nsh_core::TextLine>>()
            .cloned()
            .unwrap_or_default()
    }
}

fn start_wrapping(doc: Value) -> (Headless, EditorSession) {
    let session = session(doc);
    let captured = session.clone();
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        clock: nsh_engine::Clock::manual(std::time::SystemTime::now()),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Harness>(move || {
            HarnessProps {
                session: Some(session.clone()),
            }
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.apple_keyboard = false;
    config.environment.idiom = Idiom::Desktop;
    let mut app =
        Headless::start_with_text_engine(config, || WrapEngine).expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    (app, captured)
}

#[test]
fn collapsing_a_selection_does_not_reuse_the_heads_affinity() {
    let text = "a".repeat(160);
    let (mut app, session) = start_wrapping(paragraphs(&[text.as_str()]));
    focus_start(&mut app);

    keys(&mut app, &["end"]);
    let wrap = session.state().selection().head();
    assert_eq!(session.state().selection().affinity(), Affinity::Upstream);

    keys(&mut app, &["down"]);
    let end = session.state().selection().head();
    assert_ne!(end, wrap);
    assert_eq!(session.state().selection().affinity(), Affinity::Upstream);

    let doc = session.state().doc().clone();
    let selection = TextSelection::with_affinity(
        doc.resolve(wrap).unwrap(),
        doc.resolve(end).unwrap(),
        Affinity::Upstream,
    );
    let mut tr = session.state().tr();
    tr.set_selection(selection.into());
    session.dispatch(tr).unwrap();
    see(&mut app, &format!("Sel {wrap}-{end}"));
    assert_eq!(session.state().selection().affinity(), Affinity::Upstream);

    keys(&mut app, &["up"]);
    see(&mut app, "Sel 1-1");
}
