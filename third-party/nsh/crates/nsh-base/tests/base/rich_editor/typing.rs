//! Typing and text, as ProseMirror behaves: insertion at the caret, typing
//! over selections, stored marks, mark inclusivity at mark boundaries,
//! deletion by grapheme cluster, UTF-16 positions, input method
//! composition, the placeholder, read-only editors and typing over a
//! selected atom.

use std::time::Duration;

use nsh_base::rich_editor::state::TextSelection;

use super::*;

fn tree(s: &str) -> String {
    format!("Tree {s}")
}

fn text_doc(content: Value) -> Value {
    json!({"type": "doc", "content": [{"type": "paragraph", "content": content}]})
}

fn bold(t: &str) -> Value {
    json!({"type": "text", "text": t, "marks": [{"type": "bold"}]})
}

fn plain(t: &str) -> Value {
    json!({"type": "text", "text": t})
}

/// Focuses the editor without typing.
fn focus(app: &mut Headless) {
    app.type_text("id:editor", "").unwrap();
}

/// What the editor's sink holds, not the document its accessibility value
/// reads.
fn sink(app: &Headless) -> Option<String> {
    app.screen()
        .input_field_text("id:editor")
        .unwrap()
        .map(str::to_owned)
}

// Inserting.

#[test]
fn typing_at_the_start_inserts_before_the_text() {
    let mut app = start(paragraphs(&["ac"]));
    focus(&mut app);
    keys(&mut app, &["home"]);
    see(&mut app, "Sel 1-1");
    app.type_text("id:editor", "x").unwrap();
    see(&mut app, &tree(r#"doc(paragraph("xac"))"#));
    see(&mut app, "Sel 2-2");
}

#[test]
fn typing_in_the_middle_inserts_at_the_caret() {
    let mut app = start(paragraphs(&["ac"]));
    focus(&mut app);
    keys(&mut app, &["home", "right"]);
    app.type_text("id:editor", "b").unwrap();
    see(&mut app, &tree(r#"doc(paragraph("abc"))"#));
    see(&mut app, "Sel 3-3");
}

#[test]
fn typing_at_the_end_appends() {
    let mut app = start(paragraphs(&["ab"]));
    focus(&mut app);
    keys(&mut app, &["end"]);
    app.type_text("id:editor", "cd").unwrap();
    see(&mut app, &tree(r#"doc(paragraph("abcd"))"#));
    see(&mut app, "Sel 5-5");
}

#[test]
fn typing_the_same_text_after_moving_the_caret_inserts_it() {
    let mut app = start(paragraphs(&[""]));
    app.type_text("id:editor", "a").unwrap();
    see(&mut app, &tree(r#"doc(paragraph("a"))"#));
    keys(&mut app, &["left"]);
    app.type_text("id:editor", "a").unwrap();
    see(&mut app, &tree(r#"doc(paragraph("aa"))"#));
}

#[test]
fn typing_the_same_text_after_backspace_inserts_it() {
    let mut app = start(paragraphs(&[""]));
    app.type_text("id:editor", "a").unwrap();
    see(&mut app, &tree(r#"doc(paragraph("a"))"#));
    keys(&mut app, &["backspace"]);
    see(&mut app, &tree("doc(paragraph)"));
    app.type_text("id:editor", "a").unwrap();
    see(&mut app, &tree(r#"doc(paragraph("a"))"#));
}

#[test]
fn typing_in_the_second_block_leaves_the_first() {
    let mut app = start(paragraphs(&["one", "two"]));
    focus(&mut app);
    keys(&mut app, &["ctrl+end"]);
    app.type_text("id:editor", "!").unwrap();
    see(
        &mut app,
        &tree(r#"doc(paragraph("one"), paragraph("two!"))"#),
    );
    see(&mut app, "Sel 10-10");
}

// Typing over a selection.

#[test]
fn typing_replaces_a_selection_in_a_block() {
    let mut app = start(paragraphs(&["abcd"]));
    focus(&mut app);
    keys(&mut app, &["home", "right", "shift+right", "shift+right"]);
    see(&mut app, "Sel 2-4");
    app.type_text("id:editor", "X").unwrap();
    see(&mut app, &tree(r#"doc(paragraph("aXd"))"#));
    see(&mut app, "Sel 3-3");
}

#[test]
fn typing_replaces_a_selection_across_blocks_and_joins_them() {
    let mut app = start(paragraphs(&["abc", "def"]));
    focus(&mut app);
    keys(&mut app, &["ctrl+home", "right"]);
    for _ in 0..5 {
        keys(&mut app, &["shift+right"]);
    }
    see(&mut app, "Sel 2-8");
    app.type_text("id:editor", "X").unwrap();
    see(&mut app, &tree(r#"doc(paragraph("aXf"))"#));
    see(&mut app, "Types paragraph");
    see(&mut app, "Sel 3-3");
}

#[test]
fn typing_over_select_all_leaves_one_paragraph() {
    let mut app = start(paragraphs(&["one", "two", "three"]));
    focus(&mut app);
    keys(&mut app, &["mod+a"]);
    app.type_text("id:editor", "x").unwrap();
    // ProseMirror: replacing an AllSelection with text fits it into the
    // default textblock.
    see(&mut app, &tree(r#"doc(paragraph("x"))"#));
    see(&mut app, "Sel 2-2");
}

#[test]
fn typed_text_over_a_bold_selection_stays_bold() {
    let mut app = start(text_doc(json!([plain("a"), bold("bc"), plain("d")])));
    focus(&mut app);
    keys(&mut app, &["home", "right", "shift+right", "shift+right"]);
    see(&mut app, "Sel 2-4");
    app.type_text("id:editor", "X").unwrap();
    // ProseMirror: insertText over a range takes the marks shared across
    // it (`marksAcross`).
    see(&mut app, &tree(r#"doc(paragraph("a", bold("X"), "d"))"#));
}

// Stored marks.

#[test]
fn mod_b_at_a_cursor_makes_the_next_text_bold() {
    let mut app = start(paragraphs(&[""]));
    app.type_text("id:editor", "a").unwrap();
    keys(&mut app, &["mod+b"]);
    app.type_text("id:editor", "b").unwrap();
    see(&mut app, &tree(r#"doc(paragraph("a", bold("b")))"#));
    see(&mut app, "Bold 1");
    see(&mut app, "Sel 3-3");
}

#[test]
fn mod_b_twice_at_a_cursor_types_plain_text() {
    let mut app = start(paragraphs(&["a"]));
    focus(&mut app);
    keys(&mut app, &["end", "mod+b", "mod+b"]);
    app.type_text("id:editor", "b").unwrap();
    see(&mut app, &tree(r#"doc(paragraph("ab"))"#));
}

#[test]
fn mod_b_inside_bold_text_types_plain_text() {
    let mut app = start(text_doc(json!([bold("ab")])));
    focus(&mut app);
    keys(&mut app, &["end", "mod+b"]);
    app.type_text("id:editor", "c").unwrap();
    see(&mut app, &tree(r#"doc(paragraph(bold("ab"), "c"))"#));
}

#[test]
fn moving_the_caret_drops_stored_marks() {
    let mut app = start(paragraphs(&["ab"]));
    focus(&mut app);
    keys(&mut app, &["end", "mod+b", "left"]);
    app.type_text("id:editor", "x").unwrap();
    // ProseMirror: a selection change clears the stored marks.
    see(&mut app, &tree(r#"doc(paragraph("axb"))"#));
    see(&mut app, "Bold 0");
}

#[test]
fn stored_marks_combine_in_schema_order() {
    let mut app = start(paragraphs(&[""]));
    focus(&mut app);
    keys(&mut app, &["mod+b", "mod+i"]);
    app.type_text("id:editor", "x").unwrap();
    // ProseMirror: marks are kept sorted by their rank in the schema
    // (link, italic, bold, code) and `toString` wraps the first outermost.
    see(&mut app, &tree(r#"doc(paragraph(italic(bold("x"))))"#));
}

// Inclusivity.

#[test]
fn typing_right_after_bold_continues_bold() {
    let mut app = start(text_doc(json!([bold("ab"), plain("c")])));
    focus(&mut app);
    keys(&mut app, &["home", "right", "right"]);
    see(&mut app, "Sel 3-3");
    app.type_text("id:editor", "x").unwrap();
    see(&mut app, &tree(r#"doc(paragraph(bold("abx"), "c"))"#));
}

#[test]
fn typing_at_the_end_of_a_bold_paragraph_continues_bold() {
    let mut app = start(text_doc(json!([bold("ab")])));
    focus(&mut app);
    keys(&mut app, &["end"]);
    app.type_text("id:editor", "c").unwrap();
    see(&mut app, &tree(r#"doc(paragraph(bold("abc")))"#));
}

#[test]
fn typing_at_the_start_of_a_bold_paragraph_is_bold() {
    let mut app = start(text_doc(json!([bold("ab")])));
    focus(&mut app);
    keys(&mut app, &["home"]);
    app.type_text("id:editor", "x").unwrap();
    // ProseMirror: at a parent's start `ResolvedPos.marks()` takes the
    // marks of the node after.
    see(&mut app, &tree(r#"doc(paragraph(bold("xab")))"#));
}

#[test]
fn typing_right_before_bold_after_plain_text_is_plain() {
    let mut app = start(text_doc(json!([plain("a"), bold("b")])));
    focus(&mut app);
    keys(&mut app, &["home", "right"]);
    app.type_text("id:editor", "x").unwrap();
    see(&mut app, &tree(r#"doc(paragraph("ax", bold("b")))"#));
}

#[test]
fn typing_at_the_end_of_a_link_is_not_linked() {
    let mut app = start(text_doc(json!([
        plain("go "),
        {"type": "text", "text": "here", "marks": [{"type": "link", "attrs": {"href": "https://a.b"}}]}
    ])));
    focus(&mut app);
    keys(&mut app, &["end"]);
    app.type_text("id:editor", "!").unwrap();
    // ProseMirror: a mark with `inclusive: false` does not extend to text
    // typed at its end.
    see(
        &mut app,
        &tree(r#"doc(paragraph("go ", link("here"), "!"))"#),
    );
}

#[test]
fn typing_inside_a_link_is_linked() {
    let mut app = start(text_doc(json!([
        {"type": "text", "text": "ab", "marks": [{"type": "link", "attrs": {"href": "https://a.b"}}]},
        plain("c")
    ])));
    focus(&mut app);
    keys(&mut app, &["home", "right"]);
    app.type_text("id:editor", "x").unwrap();
    see(&mut app, &tree(r#"doc(paragraph(link("axb"), "c"))"#));
}

// Graphemes and UTF-16.

#[test]
fn backspace_deletes_a_skin_toned_emoji_whole() {
    let mut app = start(paragraphs(&["a👍🏽b"]));
    focus(&mut app);
    keys(&mut app, &["end"]);
    // 1 + 4 + 1 UTF-16 code units.
    see(&mut app, "Sel 7-7");
    keys(&mut app, &["left"]);
    see(&mut app, "Sel 6-6");
    keys(&mut app, &["backspace"]);
    see(&mut app, &tree(r#"doc(paragraph("ab"))"#));
    see(&mut app, "Sel 2-2");
}

#[test]
fn delete_deletes_a_zwj_family_whole() {
    let mut app = start(paragraphs(&["x👨‍👩‍👧y"]));
    focus(&mut app);
    keys(&mut app, &["home", "right"]);
    see(&mut app, "Sel 2-2");
    keys(&mut app, &["delete"]);
    see(&mut app, &tree(r#"doc(paragraph("xy"))"#));
    see(&mut app, "Sel 2-2");
}

#[test]
fn arrows_step_over_a_zwj_family() {
    let mut app = start(paragraphs(&["x👨‍👩‍👧y"]));
    focus(&mut app);
    keys(&mut app, &["home", "right", "right"]);
    // 👨 ZWJ 👩 ZWJ 👧: 2 + 1 + 2 + 1 + 2 code units.
    see(&mut app, "Sel 10-10");
    keys(&mut app, &["shift+left"]);
    see(&mut app, "Sel 2-10");
}

#[test]
fn backspace_deletes_a_letter_with_its_combining_mark() {
    let mut app = start(paragraphs(&["ae\u{301}"]));
    focus(&mut app);
    keys(&mut app, &["end"]);
    see(&mut app, "Sel 4-4");
    keys(&mut app, &["backspace"]);
    see(&mut app, &tree(r#"doc(paragraph("a"))"#));
    see(&mut app, "Sel 2-2");
}

#[test]
fn backspace_deletes_one_cjk_character() {
    let mut app = start(paragraphs(&["中文字"]));
    focus(&mut app);
    keys(&mut app, &["end"]);
    see(&mut app, "Sel 4-4");
    keys(&mut app, &["backspace"]);
    see(&mut app, &tree(r#"doc(paragraph("中文"))"#));
    see(&mut app, "Sel 3-3");
}

#[test]
fn typed_cjk_counts_one_position_per_character() {
    let mut app = start(paragraphs(&[""]));
    app.type_text("id:editor", "你好").unwrap();
    see(&mut app, &tree(r#"doc(paragraph("你好"))"#));
    see(&mut app, "Sel 3-3");
}

#[test]
fn typed_astral_text_counts_utf16_code_units() {
    let mut app = start(paragraphs(&[""]));
    app.type_text("id:editor", "😀a").unwrap();
    see(&mut app, &tree(r#"doc(paragraph("😀a"))"#));
    see(&mut app, "Sel 4-4");
}

#[test]
fn backspace_at_a_paragraph_start_joins_into_the_previous() {
    let mut app = start(paragraphs(&["ab", "cd"]));
    focus(&mut app);
    keys(&mut app, &["ctrl+end", "home"]);
    see(&mut app, "Sel 5-5");
    keys(&mut app, &["backspace"]);
    see(&mut app, &tree(r#"doc(paragraph("abcd"))"#));
    see(&mut app, "Sel 3-3");
}

// Composition.

#[test]
fn composition_shows_its_text_without_changing_the_document() {
    let mut app = start(paragraphs(&["ab"]));
    focus(&mut app);
    keys(&mut app, &["end"]);
    compose(&mut app, true, "に");
    compose(&mut app, true, "にほ");
    // In the line, after the caret, in the paragraph's typography.
    see(&mut app, "abにほ");
    see(&mut app, &tree(r#"doc(paragraph("ab"))"#));
    see(&mut app, "Sel 3-3");
}

/// The drawn caret's left edge, once `done` holds for it.
fn caret_x(app: &mut Headless, what: &str, done: impl Fn(Points) -> bool) -> Points {
    let x = |s: &nsh_testing::Screen| {
        s.layout("id:rich-editor-caret")
            .ok()
            .flatten()
            .map(|l| l.bounds.origin.x)
    };
    app.wait_until(what, Duration::from_secs(5), |s| x(s).is_some_and(&done))
        .unwrap();
    x(app.screen()).unwrap()
}

#[test]
fn the_caret_shows_after_the_composition() {
    // As a native text view draws it after its marked text, where the
    // committed text leaves it.
    let mut app = start(paragraphs(&["ab"]));
    focus(&mut app);
    keys(&mut app, &["end"]);
    see(&mut app, "Sel 3-3");
    let before = caret_x(&mut app, "the caret after ab", |_| true);
    compose(&mut app, true, "にほ");
    see(&mut app, "abにほ");
    let composing = caret_x(&mut app, "the caret after にほ", |x| x > before);
    see(&mut app, "Sel 3-3");
    app.type_text("id:editor", "にほ").unwrap();
    compose(&mut app, false, "");
    see(&mut app, &tree(r#"doc(paragraph("abにほ"))"#));
    see(&mut app, "Sel 5-5");
    caret_x(&mut app, "the caret after the committed text", |x| {
        (x - composing).0.abs() < 0.5
    });
}

#[test]
fn committing_a_composition_inserts_its_text_as_one_undo_step() {
    let mut app = start(paragraphs(&["ab"]));
    focus(&mut app);
    keys(&mut app, &["end"]);
    compose(&mut app, true, "にほん");
    app.type_text("id:editor", "日本").unwrap();
    compose(&mut app, false, "");
    see(&mut app, &tree(r#"doc(paragraph("ab日本"))"#));
    see(&mut app, "Sel 5-5");
    app.wait_for_gone("text:abにほん", Duration::from_secs(5))
        .unwrap();
    keys(&mut app, &["mod+z"]);
    see(&mut app, &tree(r#"doc(paragraph("ab"))"#));
    see(&mut app, "Sel 3-3");
}

#[test]
fn a_cancelled_composition_leaves_the_document() {
    let mut app = start(paragraphs(&["ab"]));
    focus(&mut app);
    keys(&mut app, &["end"]);
    compose(&mut app, true, "にほ");
    see(&mut app, "abにほ");
    compose(&mut app, false, "");
    app.wait_for_gone("text:abにほ", Duration::from_secs(5))
        .unwrap();
    see(&mut app, &tree(r#"doc(paragraph("ab"))"#));
    see(&mut app, "Sel 3-3");
}

#[test]
fn a_composition_over_a_selection_replaces_it() {
    let mut app = start(paragraphs(&["abcd"]));
    focus(&mut app);
    keys(&mut app, &["home", "right", "shift+right", "shift+right"]);
    see(&mut app, "Sel 2-4");
    compose(&mut app, true, "か");
    app.type_text("id:editor", "火").unwrap();
    compose(&mut app, false, "");
    see(&mut app, &tree(r#"doc(paragraph("a火d"))"#));
    see(&mut app, "Sel 3-3");
}

#[test]
fn a_composition_in_the_sink_reaches_the_document_only_when_it_commits() {
    let mut app = start(paragraphs(&["ab"]));
    focus(&mut app);
    keys(&mut app, &["end"]);
    compose(&mut app, true, "n");
    sink_text(&mut app, "n");
    compose(&mut app, true, "ni");
    sink_text(&mut app, "ni");
    see(&mut app, &tree(r#"doc(paragraph("ab"))"#));
    sink_text(&mut app, "你");
    compose(&mut app, false, "");
    see(&mut app, &tree(r#"doc(paragraph("ab你"))"#));
    see(&mut app, "Sel 4-4");
    keys(&mut app, &["mod+z"]);
    see(&mut app, &tree(r#"doc(paragraph("ab"))"#));
}

#[test]
fn a_cancelled_composition_in_the_sink_leaves_the_document() {
    let mut app = start(paragraphs(&["ab"]));
    focus(&mut app);
    keys(&mut app, &["end"]);
    compose(&mut app, true, "n");
    sink_text(&mut app, "n");
    compose(&mut app, true, "ni");
    sink_text(&mut app, "ni");
    sink_text(&mut app, "");
    compose(&mut app, false, "");
    see(&mut app, &tree(r#"doc(paragraph("ab"))"#));
    see(&mut app, "Sel 3-3");
}

/// On iOS the sink holds the text before the caret, as UIKit's keyboard
/// repeats a held Delete only over text it sees there: each deletion it
/// makes there, a character or a word, is replayed as Backspaces, and the
/// sink keeps what the platform holds.
#[test]
fn on_ios_the_sink_holds_the_text_before_the_caret() {
    let mut app = start_on(paragraphs(&["one", "hi you"]), Os::Ios, true);
    focus(&mut app);
    keys(&mut app, &["right", "right", "right"]);
    see(&mut app, "Sel 4-4");
    assert_eq!(sink(&app).as_deref(), Some("one"));
    // At a block's start there is nothing before the caret.
    keys(&mut app, &["right"]);
    see(&mut app, "Sel 6-6");
    assert_eq!(sink(&app).as_deref(), Some(""));
    keys(&mut app, &["right"; 6]);
    see(&mut app, "Sel 12-12");
    assert_eq!(sink(&app).as_deref(), Some("hi you"));
    // A held Delete: a character, then a word at a time. The sink is not
    // set meanwhile (setting its text would end the repeat): it keeps what
    // the platform holds, while the screen still shows what the editor
    // last set.
    sink_text(&mut app, "hi yo");
    see(&mut app, &doc("one|hi yo"));
    see(&mut app, "Sel 11-11");
    assert_eq!(sink(&app).as_deref(), Some("hi you"));
    sink_text(&mut app, "hi ");
    see(&mut app, &doc("one|hi "));
    assert_eq!(sink(&app).as_deref(), Some("hi you"));
    sink_text(&mut app, "");
    see(&mut app, &doc("one|"));
    assert_eq!(sink(&app).as_deref(), Some("hi you"));
    // Backspace at the block's start joins the blocks: the sink holds the
    // text before the caret there.
    keys(&mut app, &["backspace"]);
    see(&mut app, &doc("one"));
    see(&mut app, "Sel 4-4");
    assert_eq!(sink(&app).as_deref(), Some("one"));
}

/// A deletion the platform makes in the sink is replayed as one Backspace
/// per grapheme it took, as each deletes one: on iOS the sink holds the
/// text before the caret, where UIKit deletes a skin-toned emoji or a
/// letter with its combining mark whole.
#[test]
fn on_ios_a_deletion_in_the_sink_takes_whole_graphemes() {
    let mut app = start_on(paragraphs(&["ae\u{301}👍🏽"]), Os::Ios, true);
    focus(&mut app);
    keys(&mut app, &["right", "right", "right"]);
    see(&mut app, "Sel 8-8");
    assert_eq!(sink(&app).as_deref(), Some("ae\u{301}👍🏽"));
    sink_text(&mut app, "ae\u{301}");
    see(&mut app, &doc("ae\u{301}"));
    see(&mut app, "Sel 4-4");
    sink_text(&mut app, "a");
    see(&mut app, &doc("a"));
    see(&mut app, "Sel 2-2");
}

/// On iOS each caret move sets the sink to the text before the caret. A
/// commit after two of them goes in whole: had the platform dropped the
/// second value, it would hold the text it last reported, not the first
/// value set.
#[test]
fn on_ios_a_commit_after_two_caret_moves_goes_in_whole() {
    let mut app = start_on(paragraphs(&["你"]), Os::Ios, true);
    focus(&mut app);
    keys(&mut app, &["right"]);
    see(&mut app, "Sel 2-2");
    assert_eq!(sink(&app).as_deref(), Some("你"));
    keys(&mut app, &["left"]);
    see(&mut app, "Sel 1-1");
    assert_eq!(sink(&app).as_deref(), Some(""));
    compose(&mut app, true, "ni");
    sink_text(&mut app, "ni");
    compose(&mut app, true, "nihao");
    sink_text(&mut app, "nihao");
    sink_text(&mut app, "你好");
    compose(&mut app, false, "");
    see(&mut app, &doc("你好你"));
    see(&mut app, "Sel 3-3");
}

/// On macOS the sink holds the end of the text before the caret, 8 bytes
/// at most and whole characters: what an input method reads to put a space
/// between Chinese and Latin text, and no more (the sink is a point wide,
/// so each character of it is a line, and the candidates open where its
/// text ends). What the input method then commits or deletes there goes
/// into the document at the caret.
#[test]
fn on_macos_the_sink_holds_the_characters_before_the_caret() {
    let mut app = start_on(paragraphs(&["one", "hello 你好"]), Os::MacOs, true);
    focus(&mut app);
    keys(&mut app, &["right", "right", "right"]);
    see(&mut app, "Sel 4-4");
    assert_eq!(sink(&app).as_deref(), Some("one"));
    // At a block's start there is nothing before the caret.
    keys(&mut app, &["right"]);
    see(&mut app, "Sel 6-6");
    assert_eq!(sink(&app).as_deref(), Some(""));
    // "hello 你好" is 12 bytes: the last 8.
    keys(&mut app, &["end"]);
    see(&mut app, "Sel 14-14");
    assert_eq!(sink(&app).as_deref(), Some("o 你好"));
    // An input method that saw "好" before the caret commits " a".
    sink_text(&mut app, "o 你好 a");
    see(&mut app, &doc("one|hello 你好 a"));
    see(&mut app, "Sel 16-16");
    sink_text(&mut app, "o 你好 ");
    see(&mut app, &doc("one|hello 你好 "));
    see(&mut app, "Sel 15-15");
}

/// The 8 bytes the macOS sink holds end at the caret and start at a
/// character's boundary: never half a character.
#[test]
fn on_macos_the_sink_holds_whole_characters() {
    let mut app = start_on(paragraphs(&["一二三四"]), Os::MacOs, true);
    focus(&mut app);
    keys(&mut app, &["end"]);
    see(&mut app, "Sel 5-5");
    assert_eq!(sink(&app).as_deref(), Some("三四"));
}

/// On macOS the sink holds the text before the caret, which the app sets
/// after each edit: the caret the platform reports for an edit is the
/// edit's own and moves nothing. Typing after a caret the app placed (no
/// key, no press) goes in where the caret is, keystroke after keystroke.
#[test]
fn on_macos_typing_after_a_caret_the_app_placed_follows_the_caret() {
    let make = || {
        let schema = schema();
        let mut plugins = markdown(Default::default());
        plugins.extend(starter::plugins(&schema));
        let doc = schema.node_from_json(&paragraphs(&["Cloud"])).unwrap();
        let selection = TextSelection::create(&doc, 6, None);
        let state = EditorState::create(
            EditorStateConfig::new(schema)
                .doc(doc)
                .selection(selection)
                .plugins(plugins),
        )
        .unwrap();
        EditorSession::new(state, NodeViews::new())
    };
    let mut app = start_session(make, Os::MacOs, true, Idiom::Desktop);
    see(&mut app, "Sel 6-6");
    app.type_text("id:editor", "协作").unwrap();
    see(&mut app, &doc("Cloud协作"));
    see(&mut app, "Sel 8-8");
    app.type_text("id:editor", "Z").unwrap();
    see(&mut app, &doc("Cloud协作Z"));
    see(&mut app, "Sel 9-9");
}

// Placeholder and read-only.

#[test]
fn the_placeholder_shows_while_the_document_is_empty() {
    let mut app = start_configured(paragraphs(&[""]), Some("Write here"), true);
    // The block reads its filler, a zero-width space, then the placeholder.
    see(&mut app, "\u{200b}Write here");
    app.type_text("id:editor", "a").unwrap();
    see(&mut app, &doc("a"));
    app.wait_for_gone("text:\u{200b}Write here", Duration::from_secs(5))
        .unwrap();
    keys(&mut app, &["backspace"]);
    see(&mut app, &doc(""));
    see(&mut app, "\u{200b}Write here");
}

#[test]
fn the_placeholder_shows_in_the_current_empty_block() {
    // Tiptap's placeholder (`showOnlyCurrent`): the empty block with the
    // caret shows it, whatever else the document holds.
    let mut app = start_configured(paragraphs(&["", ""]), Some("Write here"), true);
    see(&mut app, "Sel 1-1");
    see(&mut app, "\u{200b}Write here");
}

#[test]
fn the_placeholder_leaves_an_empty_line_blank_beside_content() {
    let mut app = start_configured(paragraphs(&["", "ab"]), Some("Write here"), true);
    see(&mut app, "Sel 1-1");
    app.wait(Duration::from_millis(100)).unwrap();
    assert!(!app.shows("\u{200b}Write here"));
}

#[test]
fn the_placeholder_hides_while_an_input_method_composes() {
    // As a native input's, though the document holds the composition only
    // once it commits.
    let mut app = start_configured(paragraphs(&[""]), Some("Write here"), true);
    focus(&mut app);
    see(&mut app, "\u{200b}Write here");
    compose(&mut app, true, "ni");
    sink_text(&mut app, "ni");
    see(&mut app, "ni");
    app.wait_for_gone("text:\u{200b}Write here", Duration::from_secs(5))
        .unwrap();
    see(&mut app, &doc(""));
    // Cancelled: the block is empty again, and shows it.
    sink_text(&mut app, "");
    compose(&mut app, false, "");
    see(&mut app, "\u{200b}Write here");
}

#[test]
fn a_read_only_editor_ignores_typing_and_deleting() {
    let mut app = start_configured(paragraphs(&["ab"]), None, false);
    let _ = app.type_text("id:editor", "xyz");
    keys(&mut app, &["end", "backspace", "enter"]);
    let _ = app.type_text("id:editor", "q");
    app.wait(Duration::from_millis(200)).unwrap();
    see(&mut app, &doc("ab"));
    see(&mut app, "Types paragraph");
}

#[test]
fn a_read_only_editor_reports_typed_text_once_without_changing_it() {
    let mut app = start_configured(paragraphs(&["ab"]), None, false);
    let _ = app.type_text("id:editor", "x");
    see(&mut app, "Heard 1");
    app.wait(Duration::from_millis(200)).unwrap();
    see(&mut app, "Heard 1");
    see(&mut app, &doc("ab"));
}

#[test]
fn a_read_only_editor_reports_no_deleting() {
    let mut app = start_configured(paragraphs(&["ab"]), None, false);
    let _ = app.type_text("id:editor", "x");
    see(&mut app, "Heard 1");
    sink_text(&mut app, "");
    app.wait(Duration::from_millis(200)).unwrap();
    see(&mut app, "Heard 1");
    see(&mut app, &doc("ab"));
}

#[test]
fn a_read_only_editor_reports_an_input_methods_commit_once() {
    let mut app = start_configured(paragraphs(&["ab"]), None, false);
    let _ = app.type_text("id:editor", "");
    compose(&mut app, true, "ni");
    sink_text(&mut app, "ni");
    see(&mut app, "Heard 0");
    sink_text(&mut app, "你");
    compose(&mut app, false, "");
    see(&mut app, "Heard 1");
    see(&mut app, &doc("ab"));
}

#[test]
fn an_editable_editor_reports_no_readonly_input() {
    let mut app = start_configured(paragraphs(&[""]), None, true);
    app.type_text("id:editor", "x").unwrap();
    see(&mut app, &doc("x"));
    app.wait(Duration::from_millis(200)).unwrap();
    see(&mut app, "Heard 0");
}

#[test]
fn a_read_only_editor_still_moves_the_caret() {
    let mut app = start_configured(paragraphs(&["ab"]), None, false);
    let _ = app.type_text("id:editor", "");
    keys(&mut app, &["end"]);
    see(&mut app, "Sel 3-3");
}

#[test]
fn reactive_editable_updates_sink_input_config() {
    #[derive(Clone, PartialEq, Props)]
    struct ReactiveEditableProps {
        session: Option<EditorSession>,
    }

    #[component]
    fn ReactiveEditable(props: ReactiveEditableProps) -> impl IntoElement {
        let session = props.session.clone().expect("a session");
        let ready = signal(false);
        let doc_shown = {
            let session = session.clone();
            signal(doc_text(session.state().doc()))
        };
        let on_change_session = session.clone();
        view()
            .child(
                view()
                    .test_id("enable")
                    .on_press(move || ready.set(true))
                    .child(text("Enable")),
            )
            .child(
                view().test_id("editor").w(px(600.0)).h(px(400.0)).child(
                    rich_editor()
                        .editor(session)
                        .editable(move || ready.get())
                        .input_read_only(true)
                        .size_full()
                        .on_change(move |_: &_| {
                            doc_shown.set(doc_text(on_change_session.state().doc()));
                        }),
                ),
            )
            .child(text(move || format!("Doc {:?}", doc_shown.get())))
    }

    let session = session(paragraphs(&["ab"]));
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<ReactiveEditable>(
            move || ReactiveEditableProps {
                session: Some(session.clone()),
            },
        ))
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for(&format!("text:{}", doc("ab"))).unwrap();

    assert!(app.type_text("id:editor", "x").is_err());
    see(&mut app, &doc("ab"));

    app.press("id:enable").unwrap();
    app.type_text("id:editor", "x").unwrap();
    see(&mut app, &doc("xab"));
}

// Atoms.

#[test]
fn typing_over_a_selected_atom_replaces_it_with_a_paragraph() {
    let mut app = start(json!({"type": "doc", "content": [
        {"type": "paragraph", "content": [{"type": "text", "text": "before"}]},
        {"type": "stock", "attrs": {"symbol": "AAPL"}}
    ]}));
    focus(&mut app);
    keys(&mut app, &["end", "right"]);
    see(&mut app, "Sel 8-9");
    app.type_text("id:editor", "x").unwrap();
    // ProseMirror: insertText over a NodeSelection of a block replaces it,
    // fitting the text into a new default textblock.
    see(
        &mut app,
        &tree(r#"doc(paragraph("before"), paragraph("x"), paragraph)"#),
    );
    see(&mut app, "Sel 10-10");
    assert!(!app.shows("Stock AAPL"));
}

#[test]
fn backspace_on_a_selected_atom_deletes_it() {
    let mut app = start(json!({"type": "doc", "content": [
        {"type": "paragraph", "content": [{"type": "text", "text": "before"}]},
        {"type": "stock", "attrs": {"symbol": "AAPL"}}
    ]}));
    focus(&mut app);
    keys(&mut app, &["end", "right"]);
    see(&mut app, "Sel 8-9");
    keys(&mut app, &["backspace"]);
    // ProseMirror: deleteSelection removes the selected node.
    see(&mut app, "Types paragraph,paragraph");
    see(&mut app, &tree(r#"doc(paragraph("before"), paragraph)"#));
}

// Helpers.

#[derive(Clone, PartialEq, Props)]
struct ConfiguredProps {
    session: Option<EditorSession>,
    placeholder: Option<String>,
    editable: bool,
}

/// The harness's editor with a placeholder and `editable`.
#[component]
fn Configured(props: ConfiguredProps) -> impl IntoElement {
    let session = props.session.clone().expect("a session");
    let read = {
        let session = session.clone();
        move || {
            let state = session.state();
            let doc = state.doc().clone();
            let types: Vec<String> = doc
                .content()
                .iter()
                .map(|n| n.ty().name().to_owned())
                .collect();
            let s = state.selection();
            (
                doc_text(&doc),
                types.join(","),
                format!("{}-{}", s.from(), s.to()),
            )
        }
    };
    let shown = signal(read());
    let heard = signal(0usize);
    let (on_change, on_select) = (read.clone(), read);
    let mut editor = rich_editor()
        .editor(session)
        .editable(props.editable)
        .size_full()
        .on_change(move |_: &_| shown.set(on_change()))
        .on_selection_change(move |_: &_| shown.set(on_select()))
        .on_readonly_input(move || heard.update(|n| *n += 1));
    if let Some(p) = props.placeholder.clone() {
        editor = editor.placeholder(SharedString::from(p));
    }
    view()
        .child(
            view()
                .test_id("editor")
                .w(px(600.0))
                .h(px(400.0))
                .child(editor),
        )
        .child(text(move || format!("Doc {:?}", shown.get().0)))
        .child(text(move || format!("Types {}", shown.get().1)))
        .child(text(move || format!("Sel {}", shown.get().2)))
        .child(text(move || format!("Heard {}", heard.get())))
}

fn start_configured(doc: Value, placeholder: Option<&str>, editable: bool) -> Headless {
    let types: Vec<&str> = doc["content"]
        .as_array()
        .map(|c| c.iter().filter_map(|n| n["type"].as_str()).collect())
        .unwrap_or_default();
    let ready = format!("text:Types {}", types.join(","));
    let session = session(doc);
    let placeholder = placeholder.map(str::to_owned);
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Configured>(move || {
            ConfiguredProps {
                session: Some(session.clone()),
                placeholder: placeholder.clone(),
                editable,
            }
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for(&ready).unwrap();
    app
}

/// iOS deletes in the sink as UIKit says it does: the key press first,
/// with the range of the sink's text the deletion takes (UTF-16), then the
/// sink's text without it. Sent to every node, as [`compose`] is.
fn sink_delete(app: &mut Headless, start: u32, end: u32, text: &str) {
    for id in 1..4096 {
        app.engine().control().dispatch_event(
            id,
            EventKind::KeyPress,
            EventPayload::Map(vec![
                ("key", PayloadValue::Str("Backspace".to_owned())),
                ("start", PayloadValue::Number(f64::from(start))),
                ("end", PayloadValue::Number(f64::from(end))),
            ]),
        );
    }
    sink_text(app, text);
}

/// On iOS the keyboard's trackpad (the space bar held) moves the sink's
/// own caret into the text it holds, and the editor's caret follows. A
/// Delete there takes the character before the caret, as UIKit says, even
/// when the one after it reads the same: "hel|lo" to "he|lo", and on.
#[test]
fn on_ios_a_delete_after_the_trackpad_takes_the_character_before_the_caret() {
    let mut app = start_on(paragraphs(&["hello"]), Os::Ios, true);
    focus(&mut app);
    keys(&mut app, &["right"; 5]);
    see(&mut app, "Sel 6-6");
    assert_eq!(sink(&app).as_deref(), Some("hello"));
    sink_caret(&mut app, 3);
    see(&mut app, "Sel 4-4");
    sink_delete(&mut app, 2, 3, "helo");
    see(&mut app, &doc("helo"));
    see(&mut app, "Sel 3-3");
    sink_delete(&mut app, 1, 2, "hlo");
    see(&mut app, &doc("hlo"));
    see(&mut app, "Sel 2-2");
}

/// On Android, Gboard's space-bar cursor control moves the input's caret
/// only through text the input holds: the sink holds the text before the
/// caret there too, and the editor's caret follows the sink's.
#[test]
fn on_android_the_space_bar_moves_the_caret_through_the_sink() {
    let mut app = start_on(paragraphs(&["hello"]), Os::Android, false);
    focus(&mut app);
    keys(&mut app, &["right"; 5]);
    see(&mut app, "Sel 6-6");
    assert_eq!(sink(&app).as_deref(), Some("hello"));
    sink_caret(&mut app, 3);
    see(&mut app, "Sel 4-4");
    sink_caret(&mut app, 4);
    see(&mut app, "Sel 5-5");
    sink_text(&mut app, "hellxo");
    see(&mut app, &doc("hellxo"));
}

/// A platform that does not say where it deleted: the text is still the
/// sink's, read at the caret the platform moved (it was read at the end of
/// the text set, and "hel|lo" became "holo").
#[test]
fn on_ios_a_deletion_without_its_range_is_read_at_the_moved_caret() {
    let mut app = start_on(paragraphs(&["hello"]), Os::Ios, true);
    focus(&mut app);
    keys(&mut app, &["right"; 5]);
    see(&mut app, "Sel 6-6");
    sink_caret(&mut app, 3);
    see(&mut app, "Sel 4-4");
    sink_text(&mut app, "helo");
    see(&mut app, &doc("helo"));
}

/// A deletion UIKit makes away from the editor's caret (the two parted)
/// is made at the editor's caret, where the user pressed Delete, and the
/// sink is set again to the text before it.
#[test]
fn on_ios_a_deletion_away_from_the_caret_is_made_at_it() {
    let mut app = start_on(paragraphs(&["hello"]), Os::Ios, true);
    focus(&mut app);
    keys(&mut app, &["right"; 5]);
    see(&mut app, "Sel 6-6");
    sink_delete(&mut app, 1, 2, "hllo");
    see(&mut app, &doc("hell"));
    see(&mut app, "Sel 5-5");
    assert_eq!(sink(&app).as_deref(), Some("hell"));
}

/// A held Delete as UIKit reports it, a character then a word at a time,
/// each with its range: Backspaces at the caret, the sink left as the
/// platform holds it (setting it would end the repeat).
#[test]
fn on_ios_a_held_delete_with_its_ranges() {
    let mut app = start_on(paragraphs(&["hi you"]), Os::Ios, true);
    focus(&mut app);
    keys(&mut app, &["right"; 6]);
    see(&mut app, "Sel 7-7");
    assert_eq!(sink(&app).as_deref(), Some("hi you"));
    sink_delete(&mut app, 5, 6, "hi yo");
    see(&mut app, &doc("hi yo"));
    sink_delete(&mut app, 3, 5, "hi ");
    see(&mut app, &doc("hi "));
    see(&mut app, "Sel 4-4");
    assert_eq!(sink(&app).as_deref(), Some("hi you"));
}

/// An editor whose ref's `setDocJson` a press on `replace` runs with an
/// empty document, as a composer clears itself after Send.
#[component]
fn ReplaceHarness() -> impl IntoElement {
    let r = component_ref::<nsh_base::rich_editor::view::RichEditor>();
    let shown = signal(String::new());
    view()
        .child(
            view().test_id("editor").w(px(600.0)).h(px(200.0)).child(
                rich_editor()
                    .editor(session(paragraphs(&[""])))
                    .size_full()
                    .component_ref(&r)
                    .on_change(move |_: &_| {
                        if let Some(api) = r.api::<nsh_base::rich_editor::view::RichEditorApi>() {
                            shown.set(doc_text(&session_doc(&api.doc_json())));
                        }
                    }),
            ),
        )
        .child(
            view()
                .test_id("replace")
                .w(px(20.0))
                .h(px(20.0))
                .on_press(move || {
                    if let Some(api) = r.api::<nsh_base::rich_editor::view::RichEditorApi>() {
                        api.set_doc_json(paragraphs(&[""])).unwrap();
                    }
                }),
        )
        .child(text(move || format!("Doc {:?}", shown.get())))
        .child(text("Ready"))
}

/// The document's JSON as a node of the test schema.
fn session_doc(json: &Value) -> Node {
    schema().node_from_json(json).unwrap()
}

/// Replacing the document from the app empties the sink: the text typed
/// before is no longer there, so an input method must not read it as the
/// context before the caret.
#[test]
fn set_doc_json_empties_the_sink() {
    let mut app = Headless::start(EngineConfig {
        viewport: Size::new(px(800.0), px(600.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<ReplaceHarness>())
    })
    .expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    app.type_text("id:editor", "first message").unwrap();
    see(&mut app, &doc("first message"));
    app.press("id:replace").unwrap();
    see(&mut app, &doc(""));
    assert_eq!(sink(&app).as_deref(), Some(""));
    app.type_text("id:editor", "second message").unwrap();
    see(&mut app, &doc("second message"));
    assert_eq!(sink(&app).as_deref(), Some("second message"));
}
