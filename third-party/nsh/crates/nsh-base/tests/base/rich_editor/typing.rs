//! Typing and text, as ProseMirror behaves: insertion at the caret, typing
//! over selections, stored marks, mark inclusivity at mark boundaries,
//! deletion by grapheme cluster (Backspace by code point in scripts typed
//! a code point per key), UTF-16 positions, input method
//! composition, the keyboard's corrections and capitals, the placeholder,
//! read-only editors and typing over a selected atom.

use std::time::Duration;

use nsh_base::rich_editor::state::{TextSelection, TransactionOrigin};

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

/// A press on the caret leaves it where it is, with the marks set for the
/// text typed there: ProseMirror dispatches no pointer selection equal to
/// the one it has.
#[test]
fn a_press_on_the_caret_keeps_stored_marks() {
    let mut app = start(paragraphs(&["ab"]));
    focus(&mut app);
    keys(&mut app, &["end", "mod+b"]);
    // Past the line's end, on the caret: End left it at the line's end
    // (upstream), the press places it before what follows (downstream),
    // one position in the document.
    let at = char_point(&app, "ab", 2);
    app.press_at("text:ab", at).unwrap();
    see(&mut app, "Sel 3-3");
    app.type_text("id:editor", "c").unwrap();
    see(&mut app, &tree(r#"doc(paragraph("ab", bold("c")))"#));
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

/// A Tamil vowel sign is its own key: Backspace takes it and leaves the
/// consonant, as text fields on GTK, Chromium, Android and Windows do, and
/// Delete and the arrows keep to the whole cluster.
#[test]
fn backspace_takes_a_tamil_vowel_sign_and_leaves_its_consonant() {
    let mut app = start(paragraphs(&["aகி"]));
    focus(&mut app);
    keys(&mut app, &["end"]);
    see(&mut app, "Sel 4-4");
    keys(&mut app, &["left"]);
    see(&mut app, "Sel 2-2");
    keys(&mut app, &["end", "backspace"]);
    see(&mut app, &tree(r#"doc(paragraph("aக"))"#));
    see(&mut app, "Sel 3-3");
    keys(&mut app, &["backspace"]);
    see(&mut app, &tree(r#"doc(paragraph("a"))"#));
    see(&mut app, "Sel 2-2");
}

#[test]
fn delete_takes_a_tamil_cluster_whole() {
    let mut app = start(paragraphs(&["கிa"]));
    focus(&mut app);
    keys(&mut app, &["home", "delete"]);
    see(&mut app, &tree(r#"doc(paragraph("a"))"#));
    see(&mut app, "Sel 1-1");
}

/// A Malayalam conjunct (KA, virama, KA) and an Arabic letter with a
/// haraka each lose one code point per Backspace.
#[test]
fn backspace_takes_one_code_point_of_a_conjunct_and_of_a_haraka() {
    let mut app = start(paragraphs(&["ക്ക"]));
    focus(&mut app);
    keys(&mut app, &["end"]);
    see(&mut app, "Sel 4-4");
    keys(&mut app, &["backspace"]);
    see(&mut app, &tree(r#"doc(paragraph("ക്"))"#));
    keys(&mut app, &["backspace"]);
    see(&mut app, &tree(r#"doc(paragraph("ക"))"#));

    let mut app = start(paragraphs(&["بَ"]));
    focus(&mut app);
    keys(&mut app, &["end", "backspace"]);
    see(&mut app, &tree(r#"doc(paragraph("ب"))"#));
    see(&mut app, "Sel 2-2");
}

/// What a Backspace leaves of a conjunct joins the consonant after the
/// caret (Devanagari TA and its virama, then RA), so the caret is inside a
/// cluster: the next Backspace still takes one code point, the virama.
#[test]
fn backspace_takes_one_code_point_where_a_conjunct_joins_the_next_consonant() {
    let mut app = start(paragraphs(&["सत्कर"]));
    focus(&mut app);
    keys(&mut app, &["end", "left"]);
    see(&mut app, "Sel 5-5");
    keys(&mut app, &["backspace"]);
    see(&mut app, &tree(r#"doc(paragraph("सत्र"))"#));
    see(&mut app, "Sel 4-4");
    keys(&mut app, &["backspace"]);
    see(&mut app, &tree(r#"doc(paragraph("सतर"))"#));
    see(&mut app, "Sel 3-3");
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

/// A composition that fits at the end of a line, before text that wraps:
/// the caret stays with it, not at the next line's start, where the caret
/// between the same two characters is drawn otherwise.
#[test]
fn the_caret_stays_after_a_composition_at_a_lines_end() {
    // 26 letters of 20 points, then one of 120 that does not fit in 600.
    let doc = paragraphs(&[&format!("{}W", "a".repeat(26))]);
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        clock: nsh_engine::Clock::manual(std::time::SystemTime::now()),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Harness>(move || {
            HarnessProps {
                session: Some(session(doc.clone())),
            }
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.apple_keyboard = false;
    config.environment.idiom = Idiom::Desktop;
    let mut app =
        Headless::start_with_text_engine(config, || super::sizing::ProportionalWrapEngine)
            .expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    focus(&mut app);
    keys(&mut app, &["ctrl+end", "left"]);
    see(&mut app, "Sel 27-27");
    let caret = |app: &Headless| {
        let caret = app.screen().layout("id:rich-editor-caret").unwrap();
        caret.expect("a caret").bounds.origin
    };
    let start = caret_x(&mut app, "the caret at the second line's start", |x| {
        x < px(100.0)
    });
    let second_line = caret(&app).y;

    compose(&mut app, true, "i");
    see(&mut app, &format!("{}iW", "a".repeat(26)));
    caret_x(&mut app, "the caret after the composed i", |x| {
        (x - start - px(27.0 * 20.0)).0.abs() < 0.5
    });
    assert_eq!(caret(&app).y, second_line - px(20.0));

    // Composed past the line's end, it takes the caret along.
    compose(&mut app, true, "iiiii");
    see(&mut app, &format!("{}iiiiiW", "a".repeat(26)));
    caret_x(&mut app, "the caret after the wrapped composition", |x| {
        (x - start - px(20.0)).0.abs() < 0.5
    });
    assert_eq!(caret(&app).y, second_line);

    // Without a composition, the caret is at the next line's start again.
    compose(&mut app, false, "");
    caret_x(
        &mut app,
        "the caret at the second line's start again",
        |x| (x - start).0.abs() < 0.5,
    );
    assert_eq!(caret(&app).y, second_line);
    see(&mut app, "Sel 27-27");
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

/// A held Delete at the end of a line longer than the sink holds (the last
/// `SINK_CONTEXT` bytes before the caret): each deletion leaves the sink
/// shorter than the context, which still reaches further back, and the sink
/// is not set again until the platform deleted all it held, as setting its
/// text ends the repeat (Gboard's on Android, UIKit's on iOS).
#[test]
fn a_held_delete_keeps_the_sink_of_a_long_line() {
    let line: String = (0..200u8).map(|i| char::from(b'a' + i % 26)).collect();
    for (os, apple_keyboard) in [(Os::Android, false), (Os::Ios, true)] {
        let mut app = start_on(paragraphs(&[&line]), os, apple_keyboard);
        focus(&mut app);
        keys(&mut app, &["end"]);
        see(&mut app, "Sel 201-201");
        let held = line[72..].to_owned();
        assert_eq!(sink(&app).as_deref(), Some(held.as_str()), "{os:?}");
        // A character at a time, then a word: the platform keeps its text.
        for cut in [199, 198, 190] {
            sink_text(&mut app, &line[72..cut]);
            see(&mut app, &doc(&line[..cut]));
            assert_eq!(sink(&app).as_deref(), Some(held.as_str()), "{os:?}");
        }
        // Once it holds nothing, the sink is set to the text before the
        // caret again.
        sink_text(&mut app, "");
        see(&mut app, &doc(&line[..72]));
        assert_eq!(sink(&app).as_deref(), Some(&line[..72]), "{os:?}");
    }
}

/// On iOS a transaction the app dispatches through the session (a toolbar
/// button inserting text at the caret) refills the sink with the text
/// before the caret: UIKit's next Delete acts on what the sink holds, so a
/// stale sink would delete in text the document no longer has there
/// (#4854).
#[test]
fn on_ios_an_app_transaction_refills_the_sink() {
    let made = session(paragraphs(&[""]));
    let app_session = made.clone();
    let mut app = start_session(move || made.clone(), Os::Ios, true, Idiom::Desktop);
    focus(&mut app);
    sink_text(&mut app, "a");
    sink_text(&mut app, "ab");
    sink_text(&mut app, "abc");
    see(&mut app, &doc("abc"));
    see(&mut app, "Sel 4-4");
    // The app inserts `/` at the caret, as a toolbar button does.
    let state = app_session.state();
    let mut tr = state.tr();
    tr.insert_text("/", None, None);
    app_session.dispatch(tr).unwrap();
    see(&mut app, &doc("abc/"));
    see(&mut app, "Sel 5-5");
    app.wait(Duration::from_millis(50)).unwrap();
    assert_eq!(sink(&app).as_deref(), Some("abc/"));
    // UIKit's Delete takes the last character of what the sink holds: the
    // `/`, then the `c`.
    sink_text(&mut app, "abc");
    see(&mut app, &doc("abc"));
    see(&mut app, "Sel 4-4");
    sink_text(&mut app, "ab");
    see(&mut app, &doc("ab"));
    see(&mut app, "Sel 3-3");
    // Typing goes on at the caret.
    sink_text(&mut app, "abd");
    see(&mut app, &doc("abd"));
    // A caret the app moves elsewhere also refills it.
    let state = app_session.state();
    let mut tr = state.tr();
    let at = state.doc().resolve(2).unwrap();
    tr.set_selection(TextSelection::new(at.clone(), at).into());
    app_session.dispatch(tr).unwrap();
    see(&mut app, "Sel 2-2");
    app.wait(Duration::from_millis(50)).unwrap();
    assert_eq!(sink(&app).as_deref(), Some("a"));
    sink_text(&mut app, "");
    see(&mut app, &doc("bd"));
    see(&mut app, "Sel 1-1");
}

/// The app's transaction leaves a composition alone: the sink holds the
/// input method's text until it commits, which goes in at the caret.
#[test]
fn on_ios_an_app_transaction_leaves_a_composition() {
    let made = session(paragraphs(&["x"]));
    let app_session = made.clone();
    let mut app = start_session(move || made.clone(), Os::Ios, true, Idiom::Desktop);
    focus(&mut app);
    keys(&mut app, &["right"]);
    see(&mut app, "Sel 2-2");
    assert_eq!(sink(&app).as_deref(), Some("x"));
    compose(&mut app, true, "ni");
    sink_text(&mut app, "xni");
    // The app inserts text before it, as a sync of a remote edit might.
    let state = app_session.state();
    let mut tr = state.tr();
    tr.insert_text("/", Some(1), Some(1));
    app_session.dispatch(tr).unwrap();
    see(&mut app, &doc("/x"));
    app.wait(Duration::from_millis(50)).unwrap();
    // Not set to the text before the caret ("/x") while composing.
    assert_eq!(sink(&app).as_deref(), Some("x"));
    sink_text(&mut app, "x你");
    compose(&mut app, false, "");
    see(&mut app, &doc("/x你"));
}

/// The editor's caret following the sink's (Gboard's space bar) is the
/// view's own move: the sink keeps the text the platform moves through,
/// though it is no longer the text before the caret's last
/// `SINK_CONTEXT` bytes (#4854 refills only the app's changes).
#[test]
fn on_android_a_followed_caret_keeps_a_long_sink() {
    let line: String = (0..200u8).map(|i| char::from(b'a' + i % 26)).collect();
    let held = line[72..].to_owned();
    let mut app = start_on(paragraphs(&[&line]), Os::Android, false);
    focus(&mut app);
    keys(&mut app, &["end"]);
    see(&mut app, "Sel 201-201");
    assert_eq!(sink(&app).as_deref(), Some(held.as_str()));
    sink_caret(&mut app, 120);
    see(&mut app, "Sel 193-193");
    app.wait(Duration::from_millis(50)).unwrap();
    assert_eq!(sink(&app).as_deref(), Some(held.as_str()));
}

/// An app that answers the view's own caret move with a transaction (a
/// listener inserting text at the caret) changes the text before the
/// caret: the sink is set to it.
#[test]
fn on_ios_an_app_answering_a_followed_caret_refills_the_sink() {
    let made = session(paragraphs(&["ab"]));
    let answer = made.clone();
    made.subscribe(Arc::new(move |state| {
        let s = state.selection();
        if s.empty() && s.head() == 2 && doc_text(state.doc()) == "ab" {
            let mut tr = state.tr();
            tr.insert_text("/", None, None);
            answer.dispatch(tr).unwrap();
        }
    }));
    let mut app = start_session(move || made.clone(), Os::Ios, true, Idiom::Desktop);
    focus(&mut app);
    keys(&mut app, &["end"]);
    see(&mut app, "Sel 3-3");
    assert_eq!(sink(&app).as_deref(), Some("ab"));
    sink_caret(&mut app, 1);
    see(&mut app, &doc("a/b"));
    see(&mut app, "Sel 3-3");
    app.wait(Duration::from_millis(50)).unwrap();
    assert_eq!(sink(&app).as_deref(), Some("a/"));
}

/// A session whose listener puts a space before an "@" typed right after a
/// word, its caret at the end of "ab".
fn spacing_session(os: Os) -> Headless {
    let made = session(paragraphs(&["ab"]));
    let answer = made.clone();
    made.subscribe(Arc::new(move |state| {
        if doc_text(state.doc()).starts_with("ab@") {
            let mut tr = state.tr();
            tr.insert_text(" ", Some(3), None);
            answer.dispatch(tr).unwrap();
        }
    }));
    let mut app = start_session(move || made.clone(), os, true, Idiom::Desktop);
    focus(&mut app);
    keys(&mut app, &["end"]);
    see(&mut app, "Sel 3-3");
    app
}

/// The orders the platforms report an edit of the sink in, whether the
/// edit's caret comes before its text: UIKit and AppKit report it first,
/// Android and GPUI after.
const EDIT_ORDERS: [(Os, bool); 4] = [
    (Os::Ios, true),
    (Os::MacOs, true),
    (Os::Android, false),
    (Os::MacOs, false),
];

/// An edit of the sink to `text` with its caret at the end, as a platform
/// that reports the caret first (`caret_first`) or after the text does.
fn sink_edit(app: &mut Headless, text: &str, caret_first: bool) {
    let at = u32::try_from(text.encode_utf16().count()).unwrap();
    if caret_first {
        sink_caret_then_text(app, at, text);
    } else {
        sink_text(app, text);
        sink_caret(app, at);
    }
    app.wait(Duration::from_millis(100)).unwrap();
}

/// An app that answers typing with a transaction (a listener that puts a
/// space before an "@") sets the sink to a longer text while the platform
/// still edits the one it held. The caret the platform reports after such
/// an edit is that edit's: read in the text the sink was set to since, it
/// would be a move back, and the editor's caret would step back before the
/// letter just typed.
#[test]
fn typing_an_app_answers_leaves_the_caret_after_it() {
    for (os, caret_first) in EDIT_ORDERS {
        let mut app = spacing_session(os);
        sink_edit(&mut app, "ab@", caret_first);
        see(&mut app, &doc("ab @"));
        see(&mut app, "Sel 5-5");
        // Typed before "ab @" reached the platform.
        sink_edit(&mut app, "ab@c", caret_first);
        see(&mut app, &doc("ab @c"));
        see(&mut app, "Sel 6-6");
        assert_eq!(sink(&app).as_deref(), Some("ab @c"));
    }
}

/// The caret the user then moves to where that edit left it, in the text the
/// app set, is followed, whether the edit's caret came before its text or
/// after it, and whether the platform reports the caret of the text set
/// (UIKit, AppKit, Android) or not (GPUI).
#[test]
fn a_caret_moved_to_where_an_answered_edit_left_it_is_followed() {
    for (os, caret_first) in EDIT_ORDERS {
        for reports_set_text in [true, false] {
            let mut app = spacing_session(os);
            sink_edit(&mut app, "ab@", caret_first);
            see(&mut app, &doc("ab @"));
            if reports_set_text {
                sink_caret(&mut app, 4);
            }
            see(&mut app, "Sel 5-5");
            sink_caret(&mut app, 3);
            app.wait(Duration::from_millis(100)).unwrap();
            see(&mut app, "Sel 4-4");
        }
    }
}

/// A deletion the platform makes in the sink is replayed as the Backspaces
/// that take what it took, here one per grapheme: on iOS the sink holds
/// the text before the caret, where UIKit deletes a skin-toned emoji or a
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

/// Where the platform deletes in the sink (an on-screen keyboard), the
/// editor takes what the platform took of a cluster typed a code point per
/// key: a Tamil letter's vowel sign, or the letter with it.
#[test]
fn a_deletion_in_the_sink_takes_what_the_platform_took_of_a_tamil_cluster() {
    for os in [Os::Ios, Os::Android, Os::MacOs] {
        let mut app = start_on(paragraphs(&["aகி"]), os, os != Os::Android);
        focus(&mut app);
        keys(&mut app, &["right", "right"]);
        see(&mut app, "Sel 4-4");
        assert_eq!(sink(&app).as_deref(), Some("aகி"), "{os:?}");
        sink_text(&mut app, "aக");
        see(&mut app, &doc("aக"));
        see(&mut app, "Sel 3-3");
        sink_text(&mut app, "a");
        see(&mut app, &doc("a"));
        see(&mut app, "Sel 2-2");

        let mut app = start_on(paragraphs(&["aகி"]), os, os != Os::Android);
        focus(&mut app);
        keys(&mut app, &["right", "right"]);
        sink_text(&mut app, "a");
        see(&mut app, &doc("a"));
        see(&mut app, "Sel 2-2");
    }
}

/// Elsewhere the sink holds what was typed since it was emptied, and a
/// keyboard may delete there without a key (Chrome's on Android).
#[test]
fn a_deletion_of_typed_text_takes_what_the_platform_took_of_a_tamil_cluster() {
    for os in [Os::Windows, Os::Linux, Os::Web] {
        for left in ["கிக", "கி"] {
            let mut app = start_on(paragraphs(&["a"]), os, false);
            focus(&mut app);
            keys(&mut app, &["end"]);
            sink_text(&mut app, "கிகி");
            see(&mut app, &doc("aகிகி"));
            sink_text(&mut app, left);
            see(&mut app, &doc(&format!("a{left}")));
        }
    }
}

/// The sink can start inside a cluster of the document: on macOS it holds
/// the last few bytes before the caret. The Backspaces replayed are
/// counted in the document's text, where each is judged: a vowel sign
/// whose letter the sink does not hold goes alone, and two Thai marks on a
/// dotted circle take the circle with them and no more.
#[test]
fn a_deletion_in_a_sink_that_starts_inside_a_cluster_is_counted_in_the_document() {
    let mut app = start_on(paragraphs(&["கிக"]), Os::MacOs, true);
    focus(&mut app);
    keys(&mut app, &["right", "right"]);
    see(&mut app, "Sel 4-4");
    assert_eq!(sink(&app).as_deref(), Some("ிக"));
    sink_text(&mut app, "ி");
    see(&mut app, &doc("கி"));
    sink_text(&mut app, "");
    see(&mut app, &doc("க"));
    see(&mut app, "Sel 2-2");

    let mut app = start_on(paragraphs(&["x\u{25cc}\u{e34}\u{e49}"]), Os::MacOs, true);
    focus(&mut app);
    keys(&mut app, &["right", "right"]);
    see(&mut app, "Sel 5-5");
    assert_eq!(sink(&app).as_deref(), Some("\u{e34}\u{e49}"));
    sink_text(&mut app, "");
    see(&mut app, &doc("x"));
    see(&mut app, "Sel 2-2");
}

/// Elsewhere the sink holds only what was typed since it was emptied, and
/// that can be marks whose letter the document holds: they are counted in
/// the document there too. Two Tamil signs typed after a Latin letter go
/// with the letter, as one cluster and no more; a zero width non-joiner
/// and a virama typed after KA are two code points of its cluster, and KA
/// stays.
#[test]
fn a_deletion_of_typed_marks_is_counted_with_the_letter_the_document_holds() {
    let mut app = start_on(paragraphs(&["ba"]), Os::Windows, false);
    focus(&mut app);
    keys(&mut app, &["end"]);
    sink_text(&mut app, "\u{bbf}\u{bbe}");
    see(&mut app, &doc("ba\u{bbf}\u{bbe}"));
    sink_text(&mut app, "");
    see(&mut app, &doc("b"));
    see(&mut app, "Sel 2-2");

    let mut app = start_on(paragraphs(&["x\u{915}"]), Os::Windows, false);
    focus(&mut app);
    keys(&mut app, &["end"]);
    sink_text(&mut app, "\u{200c}\u{94d}");
    see(&mut app, &doc("x\u{915}\u{200c}\u{94d}"));
    sink_text(&mut app, "");
    see(&mut app, &doc("x\u{915}"));
    see(&mut app, "Sel 3-3");
}

/// UIKit says which range it deletes before the text without it.
#[test]
fn on_ios_an_announced_deletion_takes_the_range_of_a_malayalam_conjunct() {
    let mut app = start_on(paragraphs(&["aക്ക"]), Os::Ios, true);
    focus(&mut app);
    keys(&mut app, &["right", "right"]);
    see(&mut app, "Sel 5-5");
    sink_delete(&mut app, 3, 4, "aക്");
    see(&mut app, &doc("aക്"));
    see(&mut app, "Sel 4-4");
    sink_delete(&mut app, 1, 3, "a");
    see(&mut app, &doc("a"));
    see(&mut app, "Sel 2-2");
}

/// On iOS the sink holds the last `SINK_CONTEXT` bytes before the caret,
/// and at the end of a longer line it can start inside a cluster: here
/// with two Thai marks whose dotted circle is before it. A held Delete
/// that reaches them takes both, as UIKit says with their range. Counted
/// in the document's text that is one Backspace, which takes the circle
/// with its marks and no more.
#[test]
fn on_ios_an_announced_deletion_is_counted_in_the_document_the_sink_starts_inside() {
    let line = format!("x\u{25cc}\u{e34}\u{e49}{}", "a".repeat(122));
    let mut app = start_on(paragraphs(&[&line]), Os::Ios, true);
    focus(&mut app);
    keys(&mut app, &["end"]);
    see(&mut app, "Sel 127-127");
    let held = line[4..].to_owned();
    assert_eq!(sink(&app).as_deref(), Some(held.as_str()));
    // The word, which leaves the platform its two marks.
    sink_delete(&mut app, 2, 124, "\u{e34}\u{e49}");
    see(&mut app, &doc("x\u{25cc}\u{e34}\u{e49}"));
    see(&mut app, "Sel 5-5");
    assert_eq!(sink(&app).as_deref(), Some(held.as_str()));
    sink_delete(&mut app, 0, 2, "");
    see(&mut app, &doc("x"));
    see(&mut app, "Sel 2-2");
}

/// A Backspace key, on every platform.
#[test]
fn a_backspace_key_takes_a_tamil_vowel_sign_on_every_platform() {
    for os in [
        Os::Ios,
        Os::Android,
        Os::MacOs,
        Os::Windows,
        Os::Linux,
        Os::Web,
    ] {
        let mut app = start_on(paragraphs(&["aகி"]), os, matches!(os, Os::Ios | Os::MacOs));
        focus(&mut app);
        keys(&mut app, &["right", "right"]);
        see(&mut app, "Sel 4-4");
        keys(&mut app, &["backspace"]);
        see(&mut app, &doc("aக"));
        see(&mut app, "Sel 3-3");
    }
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

#[test]
fn on_macos_retyping_a_deleted_candidate_commits_the_whole_word() {
    let mut app = start_on(paragraphs(&[""]), Os::MacOs, true);
    focus(&mut app);
    sink_text(&mut app, "阿斯顿");
    keys(&mut app, &["backspace", "backspace", "backspace"]);
    see(&mut app, &tree("doc(paragraph)"));

    composition_event(&mut app, true, "a's'd", Some(0));
    sink_text(&mut app, "阿斯顿");
    compose(&mut app, false, "");
    see(&mut app, &doc("阿斯顿"));
}

#[test]
fn on_macos_composition_after_a_pending_clear_keeps_the_native_prefix_out_of_the_doc() {
    let mut app = start_on(paragraphs(&[""]), Os::MacOs, true);
    focus(&mut app);
    sink_text(&mut app, "😀");
    keys(&mut app, &["backspace"]);
    see(&mut app, &tree("doc(paragraph)"));

    composition_event(&mut app, true, "ni", Some(2));
    sink_text(&mut app, "😀你");
    compose(&mut app, false, "");
    see(&mut app, &doc("你"));
}

#[test]
fn on_macos_a_partial_commit_does_not_restore_a_deleted_prefix() {
    let mut app = start_on(paragraphs(&[""]), Os::MacOs, true);
    focus(&mut app);
    sink_text(&mut app, "😀");
    keys(&mut app, &["backspace"]);
    see(&mut app, &tree("doc(paragraph)"));

    composition_event(&mut app, true, "ni'hao'shi'jie", Some(2));
    composition_event(&mut app, true, "shi'jie", Some(4));
    sink_text(&mut app, "😀你好shi'jie");
    sink_text(&mut app, "😀你好世界");
    compose(&mut app, false, "");
    see(&mut app, &doc("你好世界"));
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

/// On macOS a collaborator's edit before the caret sets the sink to the new
/// text before it ("one "), and AppKit may type the next keys into the text
/// it held before ("") without taking that value. Each key's caret comes a
/// turn before its text and reads as a move back in the value set ("t|" is
/// offset 1, inside "one "): it waits for the text, which types the key at
/// the editor's caret. Followed at once, the caret would step back into
/// "one" and the rest of the keys would land there ("onwo e tThe", #6450).
#[test]
fn on_macos_typing_after_a_remote_edit_before_the_caret_stays_at_the_caret() {
    let made = session(paragraphs(&["The"]));
    let app_session = made.clone();
    let mut app = start_session(move || made.clone(), Os::MacOs, true, Idiom::Desktop);
    focus(&mut app);
    see(&mut app, "Sel 1-1");
    assert_eq!(sink(&app).as_deref(), Some(""));
    // A collaborator inserts "one " at the caret.
    let state = app_session.state();
    let mut tr = state.tr();
    tr.insert_text("one ", None, None);
    tr.set_origin(TransactionOrigin::Remote("peer".into()));
    app_session.dispatch(tr).unwrap();
    see(&mut app, &doc("one The"));
    see(&mut app, "Sel 5-5");
    // AppKit keeps typing into the text it held, reporting each key's caret
    // a turn before its text.
    for (i, typed) in ["t", "tw", "two", "two "].iter().enumerate() {
        sink_caret_then_later_text(&mut app, i as u32 + 1, typed);
    }
    see(&mut app, &doc("one two The"));
    see(&mut app, "Sel 9-9");
}

/// On macOS the 8-byte sink context trims a three-character CJK line ("一二三",
/// 9 UTF-8 bytes) to "二三" when the caret moves there. A Backspace then sets
/// the sink to "一二", but if the next character arrives before that update
/// applies, the platform reports "二三四" extending the intermediate "二三"
/// context rather than the initial empty sink.
#[test]
fn on_macos_backspace_then_text_after_caret_move_preserves_cjk_text() {
    let mut app = start_on(paragraphs(&["一二三"]), Os::MacOs, true);
    focus(&mut app);
    keys(&mut app, &["end"]);
    see(&mut app, "Sel 4-4");
    assert_eq!(sink(&app).as_deref(), Some("二三"));

    keys(&mut app, &["backspace"]);
    see(&mut app, &doc("一二"));
    sink_text(&mut app, "二三四");
    see(&mut app, &doc("一二四"));
}

/// Same repeated `empty_sink` race when the sink held non-empty text before
/// the caret moved onto "一二三": falling back to `set = "一二"` against
/// "二三四" would delete "一二" and leave "二三四" instead of "一二四".
#[test]
fn on_macos_backspace_then_text_after_prior_edit_preserves_cjk_text() {
    let mut app = start_on(paragraphs(&["你好", "一二三"]), Os::MacOs, true);
    focus(&mut app);
    sink_text(&mut app, "！");
    see(&mut app, &doc("！你好|一二三"));
    keys(&mut app, &["down", "end"]);
    assert_eq!(sink(&app).as_deref(), Some("二三"));

    keys(&mut app, &["backspace"]);
    see(&mut app, &doc("！你好|一二"));
    sink_text(&mut app, "二三四");
    see(&mut app, &doc("！你好|一二四"));
}

/// On macOS, CGEvent-based input methods and text expanders (such as OpenKey,
/// EVKey, GoTiengViet, Espanso, and Raycast Snippets) post synthetic
/// Backspaces (consumed by the keymap) followed immediately by replacement
/// Unicode text. When a prior edit triggered an 8-byte context refill
/// ("ake sủ") that the platform already applied before the next Backspace
/// reset the sink to "make s", the replacement extends "ake sủ" ("ake sủuẻ")
/// and must not diff against "make s" (which would delete "make s" and
/// resurrect the deleted character).
#[test]
fn on_macos_cgevent_ime_backspace_then_text_across_context_refill_preserves_prefix() {
    let mut app = start_on(paragraphs(&[""]), Os::MacOs, true);
    focus(&mut app);
    sink_text(&mut app, "make su");
    see(&mut app, &doc("make su"));

    // Typing 'r': Backspace consumed by keymap, then 'ủ' arrives before empty_sink applies.
    keys(&mut app, &["backspace"]);
    sink_text(&mut app, "make suủ");
    see(&mut app, &doc("make sủ"));
    // "make sủ" is 9 UTF-8 bytes; macOS context refill trims the sink to its last 8 bytes.
    assert_eq!(sink(&app).as_deref(), Some("ake sủ"));

    // Typing 'e': Backspace deletes 'ủ' (doc -> "make s", 6 bytes), then 'uẻ' lands
    // in the platform sink that already applied the "ake sủ" refill.
    keys(&mut app, &["backspace"]);
    sink_text(&mut app, "ake sủuẻ");
    see(&mut app, &doc("make suẻ"));
    assert_eq!(sink(&app).as_deref(), Some("ke suẻ"));

    // Typing ' ': 3 Backspaces restore "sure " while the platform still holds "ke suẻ".
    keys(&mut app, &["backspace", "backspace", "backspace"]);
    sink_text(&mut app, "ke suẻsure");
    see(&mut app, &doc("make sure"));
    sink_text(&mut app, "ke suẻsure ");
    see(&mut app, &doc("make sure "));
}

/// Companion to the CGEvent IME test above: if the second Backspace +
/// replacement arrives before the platform even applied the "ake sủ" refill,
/// the sink still extends "make suủ" and must also produce "make suẻ".
#[test]
fn on_macos_cgevent_ime_when_platform_drops_intermediate_refill() {
    let mut app = start_on(paragraphs(&[""]), Os::MacOs, true);
    focus(&mut app);
    sink_text(&mut app, "make su");
    keys(&mut app, &["backspace"]);
    sink_text(&mut app, "make suủ");
    see(&mut app, &doc("make sủ"));

    // Platform never applied "ake sủ" refill; 'uẻ' appends to "make suủ".
    keys(&mut app, &["backspace"]);
    sink_text(&mut app, "make suủuẻ");
    see(&mut app, &doc("make suẻ"));
}

// The keyboard's corrections and capitals.

/// The harness's editor with the app's `auto_correct` and
/// `auto_capitalize`, when it sets them.
#[derive(Clone, PartialEq, Props)]
struct CorrectedProps {
    session: Option<EditorSession>,
    auto_correct: Option<bool>,
    auto_capitalize: Option<AutoCapitalize>,
}

#[component]
fn Corrected(props: CorrectedProps) -> impl IntoElement {
    let session = props.session.clone().expect("a session");
    let read = {
        let session = session.clone();
        move || {
            let state = session.state();
            let s = state.selection();
            (state.doc().to_string(), format!("{}-{}", s.from(), s.to()))
        }
    };
    let shown = signal(read());
    let (on_change, on_select) = (read.clone(), read);
    let mut editor = rich_editor()
        .editor(session)
        .size_full()
        .on_change(move |_: &_| shown.set(on_change()))
        .on_selection_change(move |_: &_| shown.set(on_select()));
    if let Some(on) = props.auto_correct {
        editor = editor.auto_correct(on);
    }
    if let Some(mode) = props.auto_capitalize {
        editor = editor.auto_capitalize(mode);
    }
    view()
        .child(
            view()
                .test_id("editor")
                .w(px(600.0))
                .h(px(400.0))
                .child(editor),
        )
        .child(text(move || format!("Tree {}", shown.get().0)))
        .child(text(move || format!("Sel {}", shown.get().1)))
        .child(text("Ready"))
}

/// What the sink last asked the keyboard for: corrections, and capitals.
type Asks = std::sync::Arc<std::sync::Mutex<Option<(bool, AutoCapitalize)>>>;

/// [`Corrected`] of `doc` on `os`, and what its sink asks the keyboard for
/// as it is configured.
fn start_corrected(
    doc: Value,
    os: Os,
    auto_correct: Option<bool>,
    auto_capitalize: Option<AutoCapitalize>,
) -> (Headless, Asks) {
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Corrected>(move || {
            CorrectedProps {
                session: Some(session(doc.clone())),
                auto_correct,
                auto_capitalize,
            }
        }))
    };
    config.environment.os = os;
    config.environment.apple_keyboard = matches!(os, Os::Ios | Os::MacOs);
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    let asks = Asks::default();
    let seen = asks.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let nsh_core::MountItem::Input { config, .. } = item {
                *seen.lock().unwrap() = Some((config.auto_correct, config.auto_capitalize));
            }
        }
    });
    app.first_render().unwrap();
    app.wait_for("text:Ready").unwrap();
    (app, asks)
}

/// What the sink asks the keyboard for once the editor has settled.
fn asks(app: &mut Headless, seen: &Asks) -> (bool, AutoCapitalize) {
    app.wait(Duration::from_millis(50)).unwrap();
    seen.lock().unwrap().expect("the sink is configured")
}

/// UIKit corrects a word in the sink as a replacement: the key press first,
/// with the replacement as its key and the range of the sink's text it
/// replaces (UTF-16), then the sink's text with it. Sent to every node, as
/// [`compose`] is.
fn sink_correct(app: &mut Headless, start: u32, end: u32, replacement: &str, text: &str) {
    sink_replacing(app, start, end, replacement);
    sink_text(app, text);
}

/// The key press UIKit reports for a replacement it is about to make in the
/// sink, before the replacement's caret and text: the replacement as its
/// key, with the range of the sink's text it replaces (UTF-16). Sent to
/// every node, as [`compose`] is.
fn sink_replacing(app: &mut Headless, start: u32, end: u32, replacement: &str) {
    for id in 1..4096 {
        app.engine().control().dispatch_event(
            id,
            EventKind::KeyPress,
            EventPayload::Map(vec![
                ("key", PayloadValue::Str(replacement.to_owned())),
                ("start", PayloadValue::Number(f64::from(start))),
                ("end", PayloadValue::Number(f64::from(end))),
            ]),
        );
    }
}

/// In a code block the keyboard neither corrects nor capitalizes, whatever
/// the app asks: its text is typed as is. The sink asks again as the caret
/// leaves it.
#[test]
fn a_code_blocks_text_is_typed_as_is() {
    let doc = json!({"type": "doc", "content": [
        {"type": "paragraph", "content": [{"type": "text", "text": "Notes"}]},
        {"type": "codeBlock", "content": [{"type": "text", "text": "let x"}]},
    ]});
    let (mut app, seen) =
        start_corrected(doc, Os::Ios, Some(true), Some(AutoCapitalize::Sentences));
    focus(&mut app);
    see(&mut app, "Sel 1-1");
    assert_eq!(asks(&mut app, &seen), (true, AutoCapitalize::Sentences));
    keys(&mut app, &["end", "right"]);
    see(&mut app, "Sel 8-8");
    assert_eq!(asks(&mut app, &seen), (false, AutoCapitalize::None));
    keys(&mut app, &["left"]);
    see(&mut app, "Sel 6-6");
    assert_eq!(asks(&mut app, &seen), (true, AutoCapitalize::Sentences));
}

/// A word the keyboard corrects whole keeps its marks: a bold word stays
/// bold, after other text and at its textblock's start. Replayed as
/// Backspaces and typing, the correction would take the marks of the text
/// before it, or none in the emptied textblock. The replacement's key
/// press, with its range, deletes nothing itself (only a Backspace's
/// range is a deletion).
#[test]
fn a_corrected_word_keeps_its_marks() {
    let (mut app, _) = start_corrected(
        text_doc(json!([plain("x "), bold("hte")])),
        Os::Ios,
        Some(true),
        None,
    );
    focus(&mut app);
    keys(&mut app, &["end"]);
    see(&mut app, "Sel 6-6");
    assert_eq!(sink(&app).as_deref(), Some("x hte"));
    sink_correct(&mut app, 2, 5, "the", "x the");
    see(&mut app, &tree(r#"doc(paragraph("x ", bold("the")))"#));
    see(&mut app, "Sel 6-6");

    let (mut app, _) = start_corrected(text_doc(json!([bold("i")])), Os::Ios, Some(true), None);
    focus(&mut app);
    keys(&mut app, &["end"]);
    see(&mut app, "Sel 2-2");
    sink_correct(&mut app, 0, 1, "I", "I");
    see(&mut app, &tree(r#"doc(paragraph(bold("I")))"#));
    see(&mut app, "Sel 2-2");
}

/// A textblock's first word corrected whole ("hte" to "the") is replaced,
/// bold as it was, though the sink's new text shares nothing with its old
/// one from the start: UIKit says what it replaces, and the text it
/// reports bears that out. Read from the texts alone, the new word would
/// be typed after the old one, into the text the sink held before the
/// caret came there (nothing).
#[test]
fn a_first_word_corrected_whole_keeps_its_marks() {
    let (mut app, _) = start_corrected(text_doc(json!([bold("hte")])), Os::Ios, Some(true), None);
    focus(&mut app);
    keys(&mut app, &["end"]);
    see(&mut app, "Sel 4-4");
    assert_eq!(sink(&app).as_deref(), Some("hte"));
    sink_correct(&mut app, 0, 3, "the", "the");
    see(&mut app, &tree(r#"doc(paragraph(bold("the")))"#));
    see(&mut app, "Sel 4-4");
}

/// A correction of the word after a caret the keyboard's trackpad moved
/// (the sink's own caret, at the word's start) keeps the word's marks too,
/// and the caret stands after the new text, where the sink's own caret
/// stands for it and where typing the change would leave it.
#[test]
fn a_word_corrected_after_a_moved_caret_keeps_its_marks() {
    let (mut app, _) = start_corrected(
        text_doc(json!([plain("x "), bold("hte")])),
        Os::Ios,
        Some(true),
        None,
    );
    focus(&mut app);
    keys(&mut app, &["end"]);
    see(&mut app, "Sel 6-6");
    sink_caret(&mut app, 2);
    see(&mut app, "Sel 3-3");
    // The sink reads "ht" deleted after its caret and "th" typed there.
    sink_correct(&mut app, 2, 5, "the", "x the");
    see(&mut app, &tree(r#"doc(paragraph("x ", bold("the")))"#));
    see(&mut app, "Sel 5-5");
}

/// UIKit reports a correction's caret, after the new word, before the
/// word's text, which the engine can take a turn later. For a correction
/// that shortens the word ("helllo" to "hello") that caret falls inside the
/// old word: followed as a move back, the change read at the moved caret
/// would leave the caret before the word's last letter. The word keeps its
/// marks, the caret stays after it, and the next character goes in there.
#[test]
fn a_correction_that_shortens_a_word_leaves_the_caret_after_it() {
    let (mut app, _) = start_corrected(
        text_doc(json!([plain("x "), bold("helllo")])),
        Os::Ios,
        Some(true),
        None,
    );
    focus(&mut app);
    keys(&mut app, &["end"]);
    see(&mut app, "Sel 9-9");
    assert_eq!(sink(&app).as_deref(), Some("x helllo"));
    // UIKit's order: the replacement, the caret after it (a turn passes),
    // then the text.
    sink_replacing(&mut app, 2, 8, "hello");
    sink_caret(&mut app, 7);
    sink_text(&mut app, "x hello");
    see(&mut app, &tree(r#"doc(paragraph("x ", bold("hello")))"#));
    see(&mut app, "Sel 8-8");
    sink_text(&mut app, "x hellos");
    see(&mut app, &tree(r#"doc(paragraph("x ", bold("hellos")))"#));
    see(&mut app, "Sel 9-9");
}

/// A correction iOS announced whose caret and text never came holds its
/// caret only until the editor follows another: the trackpad then taking
/// the sink's caret to where the correction's would be, after the new
/// word, takes the editor's caret there too.
#[test]
fn a_followed_caret_ends_an_announced_correction() {
    let (mut app, _) = start_corrected(
        text_doc(json!([plain("x helllo")])),
        Os::Ios,
        Some(true),
        None,
    );
    focus(&mut app);
    keys(&mut app, &["end"]);
    see(&mut app, "Sel 9-9");
    assert_eq!(sink(&app).as_deref(), Some("x helllo"));
    // "helllo" to "hello", and nothing after it.
    sink_replacing(&mut app, 2, 8, "hello");
    sink_caret(&mut app, 3);
    see(&mut app, "Sel 4-4");
    // Where the correction's caret would be: after "x hell".
    sink_caret(&mut app, 7);
    see(&mut app, "Sel 8-8");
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
    keys(&mut app, &["tab"]);
    assert!(app.type_text("id:editor", "xyz").is_err());
    keys(&mut app, &["end", "backspace", "enter"]);
    assert!(app.type_text("id:editor", "q").is_err());
    app.wait(Duration::from_millis(200)).unwrap();
    see(&mut app, &doc("ab"));
    see(&mut app, "Types paragraph");
}

#[test]
fn a_read_only_editor_reports_typed_text_once_without_changing_it() {
    let mut app = start_configured(paragraphs(&["ab"]), None, false);
    // The hidden native input is read-only so normal typing is blocked at the
    // platform boundary; a direct sink change event still reports once without
    // modifying the document.
    assert!(app.type_text("id:editor", "x").is_err());
    sink_text(&mut app, "x");
    see(&mut app, "Heard 1");
    app.wait(Duration::from_millis(200)).unwrap();
    see(&mut app, "Heard 1");
    see(&mut app, &doc("ab"));
}

#[test]
fn a_read_only_editor_reports_no_deleting() {
    let mut app = start_configured(paragraphs(&["ab"]), None, false);
    sink_text(&mut app, "x");
    see(&mut app, "Heard 1");
    sink_text(&mut app, "");
    app.wait(Duration::from_millis(200)).unwrap();
    see(&mut app, "Heard 1");
    see(&mut app, &doc("ab"));
}

#[test]
fn a_read_only_editor_reports_an_input_methods_commit_once() {
    let mut app = start_configured(paragraphs(&["ab"]), None, false);
    keys(&mut app, &["tab"]);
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
    keys(&mut app, &["tab", "end"]);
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
        let heard = signal(0usize);
        let composing = signal(false);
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
                        .accessibility_label("ReactiveSink")
                        .editable(move || ready.get())
                        .size_full()
                        .on_composition_change(move |c: &bool| composing.set(*c))
                        .on_readonly_input(move || heard.update(|n| *n += 1))
                        .on_change(move |_: &_| {
                            doc_shown.set(doc_text(on_change_session.state().doc()));
                        }),
                ),
            )
            .child(text(move || format!("Comp {}", composing.get())))
            .child(text(move || format!("Heard {}", heard.get())))
            .child(text(move || format!("Doc {:?}", doc_shown.get())))
    }

    let sess = session(paragraphs(&["ab"]));
    let sess_for_test = sess.clone();
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<ReactiveEditable>(
            move || ReactiveEditableProps {
                session: Some(sess.clone()),
            },
        ))
    };
    config.environment.os = Os::Linux;
    config.environment.apple_keyboard = false;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for(&format!("text:{}", doc("ab"))).unwrap();

    // With editable(false), the mounted sink is read-only and rejects typing.
    app.wait_until("sink starts readonly", Duration::from_secs(5), |s| {
        s.enabled("label:ReactiveSink") == Ok(false)
    })
    .unwrap();
    assert!(app.type_text("id:editor", "x").is_err());
    see(&mut app, &doc("ab"));
    see(&mut app, "Heard 0");

    // Flipping props.editable to true makes the sink writable again.
    app.press("id:enable").unwrap();
    app.wait_until("sink becomes writable", Duration::from_secs(5), |s| {
        s.enabled("label:ReactiveSink") == Ok(true)
    })
    .unwrap();
    app.type_text("id:editor", "x").unwrap();
    see(&mut app, &doc("xab"));

    // Mid-composition set_editable(false): ending the composition cleans up
    // composing state without inserting into the document, and the sink turns
    // read-only.
    compose(&mut app, true, "ni");
    sink_text(&mut app, "ni");
    see(&mut app, "Comp true");
    sess_for_test.set_editable(false);
    app.wait_until(
        "sink becomes readonly via session",
        Duration::from_secs(5),
        |s| s.enabled("label:ReactiveSink") == Ok(false),
    )
    .unwrap();
    sink_text(&mut app, "你");
    compose(&mut app, false, "");
    see(&mut app, "Comp false");
    see(&mut app, &doc("xab"));
    assert!(app.type_text("id:editor", "y").is_err());

    // session.set_editable(true) restores writing.
    sess_for_test.set_editable(true);
    app.wait_until("sink writable via session", Duration::from_secs(5), |s| {
        s.enabled("label:ReactiveSink") == Ok(true)
    })
    .unwrap();
    app.type_text("id:editor", "y").unwrap();
    see(&mut app, &doc("xyab"));
}

#[test]
fn unhandled_tab_and_shift_tab_fall_through_to_focus_navigation() {
    #[component]
    fn TabNavHarness() -> impl IntoElement {
        let sess = session(json!({"type": "doc", "content": [
            {"type": "paragraph", "content": [{"type": "text", "text": "intro"}]},
            {"type": "bulletList", "content": [
                {"type": "listItem", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "one"}]}]},
                {"type": "listItem", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "two"}]}]},
            ]}
        ]}));
        let editable = signal(true);
        let focus_log = signal(String::from("none"));
        let doc_shown = signal(sess.state().doc().to_string());
        let on_change_sess = sess.clone();
        let before_log = focus_log;
        let after_log = focus_log;
        let editor_log = focus_log;
        on_key_with(
            "f2",
            KeyOptions {
                when: nsh_core::keymap::When::Always,
                ..Default::default()
            },
            move |_| editable.update(|v| *v = !*v),
        );
        view()
            .child(text(move || format!("Ed {}", editable.get())))
            .child(
                nsh_base::input()
                    .test_id("before")
                    .w(px(200.0))
                    .h(px(32.0))
                    .on_focus(move || before_log.set("before".into())),
            )
            .child(
                view().test_id("editor").w(px(400.0)).h(px(200.0)).child(
                    rich_editor()
                        .editor(sess)
                        .editable(move || editable.get())
                        .size_full()
                        .on_focus(move || editor_log.set("editor".into()))
                        .on_change(move |_: &_| {
                            doc_shown.set(on_change_sess.state().doc().to_string());
                        }),
                ),
            )
            .child(
                nsh_base::input()
                    .test_id("after")
                    .w(px(200.0))
                    .h(px(32.0))
                    .on_focus(move || after_log.set("after".into())),
            )
            .child(text(move || format!("Focus {}", focus_log.get())))
            .child(text(move || format!("Shape {}", doc_shown.get())))
    }

    let mut config = EngineConfig {
        viewport: Size::new(px(600.0), px(400.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<TabNavHarness>())
    };
    config.environment.os = Os::Linux;
    config.environment.apple_keyboard = false;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Focus none").unwrap();

    // In the plain paragraph, neither Tab nor Shift+Tab is handled by any
    // keymap command, so both fall through to platform focus navigation.
    app.type_text("id:editor", "").unwrap();
    see(&mut app, "Focus editor");
    keys(&mut app, &["ctrl+home"]);
    let initial_shape = r#"Shape doc(paragraph("intro"), bulletList(listItem(paragraph("one")), listItem(paragraph("two"))), paragraph)"#;
    see(&mut app, initial_shape);

    keys(&mut app, &["tab"]);
    see(&mut app, "Focus after");
    see(&mut app, initial_shape);

    keys(&mut app, &["shift+tab"]);
    see(&mut app, "Focus editor");
    keys(&mut app, &["shift+tab"]);
    see(&mut app, "Focus before");

    // In the first bullet item ("one"), sinkListItem cannot run (so Tab falls
    // through to focus navigation), while moving to the second item ("two")
    // activates sinkListItem and liftListItem.
    app.type_text("id:editor", "").unwrap();
    see(&mut app, "Focus editor");
    keys(&mut app, &["ctrl+home", "down"]);
    keys(&mut app, &["tab"]);
    see(&mut app, "Focus after");
    see(&mut app, initial_shape);

    // Return to editor and move into the second bullet item ("two"): Tab stays
    // inside the editor and nests "two" under "one", and Shift+Tab lifts it
    // back out to the outer list.
    keys(&mut app, &["shift+tab"]);
    see(&mut app, "Focus editor");
    keys(&mut app, &["down", "tab"]);
    see(&mut app, "Focus editor");
    see(
        &mut app,
        r#"Shape doc(paragraph("intro"), bulletList(listItem(paragraph("one"), bulletList(listItem(paragraph("two"))))), paragraph)"#,
    );
    keys(&mut app, &["shift+tab"]);
    see(&mut app, "Focus editor");
    see(&mut app, initial_shape);

    // When read-only, Tab falls through even while the caret is in the second
    // list item (where sinkListItem would otherwise apply).
    keys(&mut app, &["f2"]);
    see(&mut app, "Ed false");
    keys(&mut app, &["tab"]);
    see(&mut app, "Focus after");
}

#[test]
fn external_plugin_tab_handler_runs_and_falls_through_when_unhandled() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    use nsh_base::rich_editor::state::{EditorState, KeyEvent, PluginSpec, Transaction};

    struct ConditionalTab {
        capture: Arc<AtomicBool>,
        hits: Arc<AtomicUsize>,
    }

    impl PluginSpec for ConditionalTab {
        fn handle_key_down(
            &self,
            _state: &EditorState,
            event: &KeyEvent,
            _dispatch: &mut dyn FnMut(Transaction),
        ) -> bool {
            if event.key == "Tab" && !event.shift && self.capture.load(Ordering::Relaxed) {
                self.hits.fetch_add(1, Ordering::Relaxed);
                return true;
            }
            false
        }
    }

    #[component]
    fn ExternalPluginHarness() -> impl IntoElement {
        let capture = Arc::new(AtomicBool::new(true));
        let hits = Arc::new(AtomicUsize::new(0));
        let plugin = Arc::new(ConditionalTab {
            capture: capture.clone(),
            hits: hits.clone(),
        });
        let schema = schema();
        let mut plugins: Vec<nsh_base::rich_editor::state::Plugin> = vec![plugin];
        plugins.extend(nsh_base::rich_editor::extensions::starter::plugins(&schema));
        let doc = schema
            .node_from_json(&json!({"type": "doc", "content": [
                {"type": "paragraph", "content": [{"type": "text", "text": "hello"}]}
            ]}))
            .unwrap();
        let state = EditorState::create(
            nsh_base::rich_editor::state::EditorStateConfig::new(schema)
                .doc(doc)
                .plugins(plugins),
        )
        .unwrap();
        let sess = EditorSession::new(state, NodeViews::new());
        let focus_log = signal(String::from("none"));
        let hits_sig = signal(0usize);
        let editor_log = focus_log;
        let disabled_log = focus_log;
        let after_log = focus_log;
        let toggle_capture = capture.clone();
        on_key_with(
            "f2",
            KeyOptions {
                when: nsh_core::keymap::When::Always,
                ..Default::default()
            },
            move |_| {
                toggle_capture.fetch_xor(true, Ordering::Relaxed);
            },
        );
        let sync_hits = hits.clone();
        on_key_with(
            "f3",
            KeyOptions {
                when: nsh_core::keymap::When::Always,
                ..Default::default()
            },
            move |_| {
                hits_sig.set(sync_hits.load(Ordering::Relaxed));
            },
        );
        view()
            .child(
                view().test_id("editor").w(px(400.0)).h(px(120.0)).child(
                    rich_editor()
                        .editor(sess)
                        .size_full()
                        .on_focus(move || editor_log.set("editor".into())),
                ),
            )
            .child(
                view().disabled(true).child(
                    view()
                        .test_id("disabled_child")
                        .w(px(120.0))
                        .h(px(32.0))
                        .on_press(move || {})
                        .on_focus(move |_: &()| disabled_log.set("disabled".into())),
                ),
            )
            .child(text("See ").child(text("inline link").on_press(move || {})))
            .child(
                nsh_base::input()
                    .test_id("after")
                    .w(px(200.0))
                    .h(px(32.0))
                    .on_focus(move || after_log.set("after".into())),
            )
            .child(text(move || format!("Focus {}", focus_log.get())))
            .child(text(move || format!("Hits {}", hits_sig.get())))
    }

    let mut config = EngineConfig {
        viewport: Size::new(px(600.0), px(400.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<ExternalPluginHarness>())
    };
    config.environment.os = Os::Linux;
    config.environment.apple_keyboard = false;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Focus none").unwrap();

    app.type_text("id:editor", "").unwrap();
    see(&mut app, "Focus editor");

    // While the external PluginSpec returns true for Tab, it receives Tab
    // without implementing any extra hook and keeps focus in the editor.
    keys(&mut app, &["tab", "f3"]);
    see(&mut app, "Hits 1");
    see(&mut app, "Focus editor");

    // Once the plugin returns false, Tab skips both the button inside the
    // disabled container and the inline text link span (which has no native
    // view for Command::Focus) and lands directly on the next focusable control.
    keys(&mut app, &["f2", "tab"]);
    see(&mut app, "Focus after");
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

/// The key press UIKit reports for a deletion it is about to make in the
/// sink, before the deletion's caret and text: `Backspace`, with the range
/// of the sink's text it takes (UTF-16). Sent to every node, as
/// [`compose`] is.
fn sink_deleting(app: &mut Headless, start: u32, end: u32) {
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
}

/// iOS deletes in the sink as UIKit reports it, in its order: the key
/// press with the range of the sink's text the deletion takes (UTF-16,
/// `shouldChangeTextInRange:`), the sink's own caret at the range's start
/// (`textViewDidChangeSelection:`), then the sink's text without the range
/// (`textViewDidChange:`). The engine can run a turn between the caret and
/// the text, and does here. Sent to every node, as [`compose`] is.
fn sink_delete(app: &mut Headless, start: u32, end: u32, text: &str) {
    sink_deleting(app, start, end);
    // The caret, then a turn: `sink_caret` waits until the timers it
    // started without a delay have run.
    sink_caret(app, start);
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

/// A deletion iOS announced whose caret and text never came holds its
/// caret only until the editor follows another, as a correction does: the
/// trackpad then taking the sink's caret to the deletion's start takes the
/// editor's caret there too.
#[test]
fn on_ios_a_followed_caret_ends_an_announced_deletion() {
    let mut app = start_on(paragraphs(&["hello"]), Os::Ios, true);
    focus(&mut app);
    keys(&mut app, &["right"; 5]);
    see(&mut app, "Sel 6-6");
    assert_eq!(sink(&app).as_deref(), Some("hello"));
    // The "o", and nothing after it.
    sink_deleting(&mut app, 4, 5);
    sink_caret(&mut app, 1);
    see(&mut app, "Sel 2-2");
    // Where the deletion's caret would be: before the "o".
    sink_caret(&mut app, 4);
    see(&mut app, "Sel 5-5");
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

/// The keyboard's trackpad can put the sink's caret at the start of the
/// text it holds (UIKit's own floating cursor does as it starts), and the
/// editor's caret follows. A letter typed there goes in once: the caret was
/// read in the value the sink was set to, which the platform holds, not in
/// the text it held before (nothing), read against which all of "ahello"
/// was typed.
#[test]
fn on_ios_typing_where_the_trackpad_took_the_caret_to_the_sinks_start() {
    let mut app = start_on(paragraphs(&["hello"]), Os::Ios, true);
    focus(&mut app);
    keys(&mut app, &["right"; 5]);
    see(&mut app, "Sel 6-6");
    assert_eq!(sink(&app).as_deref(), Some("hello"));
    sink_caret(&mut app, 0);
    see(&mut app, "Sel 1-1");
    sink_text(&mut app, "ahello");
    see(&mut app, &doc("ahello"));
    see(&mut app, "Sel 2-2");
}

/// Gboard's space bar on Android, to the start of the text the sink holds:
/// as after iOS's trackpad, what is typed there goes in once.
#[test]
fn on_android_typing_where_the_space_bar_took_the_caret_to_the_sinks_start() {
    let mut app = start_on(paragraphs(&["hello"]), Os::Android, false);
    focus(&mut app);
    keys(&mut app, &["right"; 5]);
    see(&mut app, "Sel 6-6");
    sink_caret(&mut app, 0);
    see(&mut app, "Sel 1-1");
    sink_text(&mut app, "ahello");
    see(&mut app, &doc("ahello"));
    see(&mut app, "Sel 2-2");
}

/// The user types before the value the sink was set to arrives: the
/// platform drops the value and edits the text it held (nothing here).
/// The edit's caret comes before its text and, read in the value set, is a
/// move back, to after the "h". The editor waits for the text rather than
/// follow it: the letter goes in at the editor's caret, not after the "h",
/// and is not read against the value set with the caret there, which would
/// take "hello" with it.
#[test]
fn on_ios_typing_before_the_sinks_value_arrives_moves_no_caret() {
    let mut app = start_on(paragraphs(&["hello"]), Os::Ios, true);
    focus(&mut app);
    keys(&mut app, &["right"; 5]);
    see(&mut app, "Sel 6-6");
    assert_eq!(sink(&app).as_deref(), Some("hello"));
    sink_caret_then_later_text(&mut app, 1, "a");
    see(&mut app, &doc("helloa"));
    see(&mut app, "Sel 7-7");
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

/// Away from the editor's caret too, a deletion is as many Backspaces as
/// would take it, made at the caret: a Tamil vowel sign is one, which
/// takes the sign before the caret, and a letter with its sign two.
#[test]
fn on_ios_a_deletion_away_from_the_caret_is_as_many_keys_in_a_tamil_cluster() {
    let mut app = start_on(paragraphs(&["கிகி"]), Os::Ios, true);
    focus(&mut app);
    keys(&mut app, &["right", "right"]);
    see(&mut app, "Sel 5-5");
    sink_delete(&mut app, 1, 2, "ககி");
    see(&mut app, &doc("கிக"));
    see(&mut app, "Sel 4-4");
    assert_eq!(sink(&app).as_deref(), Some("கிக"));

    let mut app = start_on(paragraphs(&["கிகி"]), Os::Ios, true);
    focus(&mut app);
    keys(&mut app, &["right", "right"]);
    sink_delete(&mut app, 0, 2, "கி");
    see(&mut app, &doc("கி"));
    see(&mut app, "Sel 3-3");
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

/// UIKit reports the caret a deletion leaves, at its start, before the
/// deletion's text, and the engine can run a turn between them (as
/// [`sink_delete`] does): that caret is the deletion's own, not a move to
/// follow. Each Delete takes the character before the caret, "abcd|" to
/// "abc|" to "ab|", and the sink is not set again (followed, the caret
/// stepped back over the "d" first, and the Delete took the "c": "ab|d").
#[test]
fn on_ios_a_delete_takes_the_character_before_the_caret() {
    let mut app = start_on(paragraphs(&["abcd"]), Os::Ios, true);
    focus(&mut app);
    keys(&mut app, &["right"; 4]);
    see(&mut app, "Sel 5-5");
    assert_eq!(sink(&app).as_deref(), Some("abcd"));
    sink_delete(&mut app, 3, 4, "abc");
    see(&mut app, &doc("abc"));
    see(&mut app, "Sel 4-4");
    sink_delete(&mut app, 2, 3, "ab");
    see(&mut app, &doc("ab"));
    see(&mut app, "Sel 3-3");
    assert_eq!(sink(&app).as_deref(), Some("abcd"));
}

/// The same in Chinese text: "你好呀|" to "你好|" (it was "你|呀").
#[test]
fn on_ios_a_delete_takes_the_chinese_character_before_the_caret() {
    let mut app = start_on(paragraphs(&["你好呀"]), Os::Ios, true);
    focus(&mut app);
    keys(&mut app, &["right"; 3]);
    see(&mut app, "Sel 4-4");
    assert_eq!(sink(&app).as_deref(), Some("你好呀"));
    sink_delete(&mut app, 2, 3, "你好");
    see(&mut app, &doc("你好"));
    see(&mut app, "Sel 3-3");
}

/// A held Delete, each deletion UIKit repeats reported as one Delete's is:
/// it deletes back from the caret, one character after another, and the
/// sink is left as the platform holds it (setting it would end the
/// repeat). "bxcdefgh|" ends as "bx|" (a held Delete left "|xdfh").
#[test]
fn on_ios_a_held_delete_deletes_back_from_the_caret() {
    let line = "bxcdefgh";
    let mut app = start_on(paragraphs(&[line]), Os::Ios, true);
    focus(&mut app);
    keys(&mut app, &["right"; 8]);
    see(&mut app, "Sel 9-9");
    for end in (3..=8).rev() {
        let rest = &line[..end as usize - 1];
        sink_delete(&mut app, end - 1, end, rest);
        see(&mut app, &doc(rest));
        see(&mut app, &format!("Sel {end}-{end}"));
    }
    assert_eq!(sink(&app).as_deref(), Some(line));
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

/// Plugin that submits on plain hardware Enter, as chat composers do.
struct SubmitOnEnter(Signal<u64>);

impl nsh_base::rich_editor::state::PluginSpec for SubmitOnEnter {
    fn key(&self) -> nsh_base::rich_editor::state::PluginKey {
        nsh_base::rich_editor::state::PluginKey::new("test-submit-on-enter")
    }

    fn handle_key_down(
        &self,
        _state: &EditorState,
        event: &nsh_base::rich_editor::state::KeyEvent,
        _dispatch: &mut dyn FnMut(nsh_base::rich_editor::state::Transaction),
    ) -> bool {
        let plain = !(event.mod_key || event.ctrl || event.alt || event.meta || event.shift);
        if event.key == "Enter" && plain {
            self.0.update(|n| *n += 1);
            return true;
        }
        false
    }
}

/// A composer-like editor whose `draft` signal is updated in `on_change`
/// and submitted (then cleared via `set_doc_json`) when `SubmitOnEnter`
/// fires.
#[component]
fn CoalescedSubmitHarness() -> impl IntoElement {
    let r = component_ref::<nsh_base::rich_editor::view::RichEditor>();
    let draft = signal(String::new());
    let sent = signal(String::new());
    let returned = signal(0_u64);

    let schema = schema();
    let mut plugins: Vec<nsh_base::rich_editor::state::Plugin> =
        vec![Arc::new(SubmitOnEnter(returned))];
    plugins.extend(starter::plugins(&schema));
    let state =
        EditorState::create(EditorStateConfig::new(schema).plugins(plugins)).expect("editor state");
    let session = EditorSession::new(state, NodeViews::new());

    effect(move || {
        if returned.get() > 0 {
            let text = draft.get_untracked();
            sent.set(text);
            draft.set(String::new());
            if let Some(api) = r.api::<nsh_base::rich_editor::view::RichEditorApi>() {
                let _ = api.set_doc_json(paragraphs(&[""]));
            }
        }
    });

    let read = session.clone();
    view()
        .child(
            view().test_id("editor").w(px(600.0)).h(px(200.0)).child(
                rich_editor()
                    .editor(session)
                    .size_full()
                    .auto_focus(true)
                    .component_ref(&r)
                    .on_change(move |_: &_| {
                        draft.set(doc_text(read.state().doc()));
                    }),
            ),
        )
        .child(text(move || format!("Draft {:?}", draft.get())))
        .child(text(move || format!("Sent {:?}", sent.get())))
        .child(text("Ready"))
}

/// Typing characters and pressing Enter in a single coalesced burst must
/// emit `on_change` before the Enter plugin runs so trailing characters are
/// not lost (#5900).
#[test]
fn coalesced_typing_before_enter_updates_on_change_before_submit() {
    let mut config = EngineConfig::new(nsh_testing::windowed_root::<CoalescedSubmitHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(px(800.0), px(600.0));
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ready").unwrap();

    // Let the prefix settle, then type the trailing characters and Enter in one burst.
    app.type_text("id:editor", "Remove this stri").unwrap();
    see(&mut app, "Draft \"Remove this stri\"");
    app.press_keys(&["n", "g", "enter"]).unwrap();
    see(&mut app, "Sent \"Remove this string\"");
    see(&mut app, "Draft \"\"");

    // Full message + Enter in one coalesced burst.
    app.press_keys(&["h", "e", "l", "l", "o", "enter"]).unwrap();
    see(&mut app, "Sent \"hello\"");
    see(&mut app, "Draft \"\"");

    // Backspace coalesced with typing and Enter.
    app.press_keys(&["t", "e", "s", "x", "backspace", "t", "enter"])
        .unwrap();
    see(&mut app, "Sent \"test\"");
    see(&mut app, "Draft \"\"");

    // Immediate follow-up burst right after submit cleared the doc.
    app.press_keys(&["n", "e", "x", "t", "enter"]).unwrap();
    see(&mut app, "Sent \"next\"");
    see(&mut app, "Draft \"\"");
}
