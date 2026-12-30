//! Presses and shift-presses land on character edges when a mark is in a
//! larger font with inline padding (including on lines with inline
//! attachments): the editor hit tests with the text engine's layout, whose
//! padding placeholders are not document offsets.

use nsh_base::rich_editor::view::RichEditorClasses;

use super::*;

/// `ab` `cd` (inline code: a larger font, padded) `ef`: positions 1..7.
fn mixed_doc() -> Value {
    json!({"type": "doc", "content": [{"type": "paragraph", "content": [
        {"type": "text", "text": "ab"},
        {"type": "text", "text": "cd", "marks": [{"type": "code"}]},
        {"type": "text", "text": "ef"},
    ]}]})
}

/// `ab` + 80pt inline image + `cd` (padded 24px code) + `ef`: positions 1..8.
fn mixed_with_image_doc() -> Value {
    json!({"type": "doc", "content": [{"type": "paragraph", "content": [
        {"type": "text", "text": "ab"},
        {"type": "image", "attrs": {"src": "data:image/png;base64,", "width": 80, "height": 16}},
        {"type": "text", "text": "cd", "marks": [{"type": "code"}]},
        {"type": "text", "text": "ef"},
    ]}]})
}

#[derive(Clone, PartialEq, Props)]
struct MixedProps {
    session: Option<EditorSession>,
}

#[component]
fn Mixed(props: MixedProps) -> impl IntoElement {
    let session = props.session.clone().expect("a session");
    let asked = session.clone();
    let read = {
        let session = session.clone();
        move || {
            let state = session.state();
            let s = state.selection();
            format!("Sel {}-{}", s.from(), s.to())
        }
    };
    let shown = signal(read());
    let measured = signal(String::new());
    view()
        .child(
            view().test_id("editor").w(px(600.0)).h(px(400.0)).child(
                rich_editor()
                    .editor(session)
                    .classes({
                        let mut classes = RichEditorClasses::default();
                        classes.nodes = Some([("paragraph".into(), "text-[16px]".into())].into());
                        classes.marks = Some([("code".into(), "px-2 text-[24px]".into())].into());
                        classes
                    })
                    .size_full()
                    .on_selection_change(move |_: &_| shown.set(read())),
            ),
        )
        .child(
            view()
                .on_press(move || {
                    let img = asked.node_rect(3).map(|b| b.size.width.0.round());
                    let x3 = asked.coords_at_pos(3, 1).map_or(-1.0, |b| b.origin.x.0);
                    let x4 = asked.coords_at_pos(4, 1).map_or(-1.0, |b| b.origin.x.0);
                    measured.set(format!("Img {:?} gap {}", img, (x4 - x3).round()));
                })
                .child(text("Measure")),
        )
        .child(text(move || shown.get()))
        .child(text(move || measured.get()))
        .child(text("Ready"))
}

fn start_mixed_doc(doc: Value) -> Headless {
    let session = session(doc);
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Mixed>(move || {
            MixedProps {
                session: Some(session.clone()),
            }
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.apple_keyboard = false;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    app
}

/// The paragraph's laid-out text (padding placeholders and their word
/// joiners included) and its
/// headless layout (characters at `0.55 × font_size`, attachments at their
/// own widths).
fn laid(app: &Headless) -> (String, Arc<nsh_core::AttributedText>, nsh_core::TextLayout) {
    use nsh_core::TextEngine as _;
    let paragraph = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find_map(|node| {
            node.text.filter(|t| {
                t.text
                    .text
                    .replace([nsh_core::ATTACHMENT_CHAR, '\u{2060}'], "")
                    == "abcdef"
            })
        })
        .expect("the paragraph's text");
    let engine = nsh_core::ApproxTextEngine;
    let prepared = engine.prepare(&paragraph.text);
    let layout = engine.layout(&prepared, paragraph.content.size);
    (paragraph.text.text.to_string(), paragraph.text, layout)
}

/// A press at `at`, apart from the last one (not a double click).
fn press(app: &mut Headless, selector: &str, at: Point<Points>) {
    app.wait(Duration::from_millis(600)).unwrap();
    app.press_at(selector, at).unwrap();
}

/// Just after the left edge of laid-out character `k`.
fn edge(layout: &nsh_core::TextLayout, k: u32) -> Point<Points> {
    use nsh_core::{Affinity, TextEngine as _, TextPosition};
    let x = nsh_core::ApproxTextEngine
        .caret_rect(layout, TextPosition::new(k, Affinity::Downstream))
        .expect("laid-out character edge")
        .origin
        .x;
    Point::new(x + px(1.0), px(2.0))
}

#[test]
fn presses_in_a_padded_larger_mark_land_on_character_edges() {
    let mut app = start_mixed_doc(mixed_doc());
    let (text, attributed, layout) = laid(&app);
    let ph = nsh_core::ATTACHMENT_CHAR;
    // The core pads the code span with a placeholder on each side, glued to
    // its characters by a word joiner.
    assert_eq!(
        text,
        format!("ab{ph}\u{2060}cd\u{2060}{ph}ef"),
        "{attributed:?}"
    );
    // Laid-out index → document position: each placeholder and joiner
    // before it is no offset of the text.
    for (k, pos) in [(0, 1), (1, 2), (4, 3), (5, 4), (8, 5), (9, 6), (10, 7)] {
        press(&mut app, "text:abcdef", edge(&layout, k));
        see(&mut app, &format!("Sel {pos}-{pos}"));
    }
    // "d" (laid 5, after a placeholder and a joiner) to "f" (laid 9, after
    // both pads: position 6): a shift-press extends to the character edge,
    // not past the padding.
    press(&mut app, "text:abcdef", edge(&layout, 5));
    see(&mut app, "Sel 4-4");
    app.hold_keys("shift", true).unwrap();
    press(&mut app, "text:abcdef", edge(&layout, 9));
    app.hold_keys("shift", false).unwrap();
    see(&mut app, "Sel 4-6");
}

/// A paragraph with both an inline image (80pt) and a padded larger-font mark
/// stays on `TextGeometry` instead of falling back to an estimator: the image's
/// `node_rect` excludes adjacent padding spacers, and presses after both the
/// image and the spacers land on the matching character edges.
#[test]
fn presses_and_carets_stay_aligned_with_an_inline_image_and_padded_mark() {
    let mut app = start_mixed_doc(mixed_with_image_doc());
    let (text, attributed, layout) = laid(&app);
    let ph = nsh_core::ATTACHMENT_CHAR;
    // `ab` + image attachment + left pad + `cd` + right pad + `ef`, the
    // pads glued to `cd` by word joiners.
    assert_eq!(
        text,
        format!("ab{ph}{ph}\u{2060}cd\u{2060}{ph}ef"),
        "{attributed:?}"
    );
    app.press("text:Measure").unwrap();
    // Image's own box is 80pt; caret after it steps past both the 80pt image
    // and the 8pt `px-2` left spacer before `cd`.
    see(&mut app, "Img Some(80.0) gap 88");
    let selector = format!("text:ab{ph}cdef");
    for (k, pos) in [(0, 1), (1, 2), (5, 4), (6, 5), (9, 6), (10, 7), (11, 8)] {
        press(&mut app, &selector, edge(&layout, k));
        see(&mut app, &format!("Sel {pos}-{pos}"));
    }
    press(&mut app, &selector, edge(&layout, 6));
    see(&mut app, "Sel 5-5");
    app.hold_keys("shift", true).unwrap();
    press(&mut app, &selector, edge(&layout, 10));
    app.hold_keys("shift", false).unwrap();
    see(&mut app, "Sel 5-7");
}

/// A padded `details` frames its summary line inside views of its own (the
/// marker's row, then the content): the caret at the summary's start is
/// where its text is drawn, padding and holder included.
#[component]
fn PaddedDetails(props: MixedProps) -> impl IntoElement {
    let session = props.session.clone().expect("a session");
    let asked = session.clone();
    let measured = signal(String::new());
    view()
        .child(
            view().test_id("editor").w(px(600.0)).h(px(400.0)).child(
                rich_editor()
                    .editor(session)
                    .classes({
                        let mut classes = RichEditorClasses::default();
                        classes.nodes =
                            Some([("details".into(), "pl-[40px] pt-[30px]".into())].into());
                        classes
                    })
                    .size_full(),
            ),
        )
        .child(
            view()
                .on_press(move || {
                    let at = asked.coords_at_pos(2, 1).map(|b| b.origin);
                    measured.set(format!("At {:?}", at.map(|p| (p.x.0, p.y.0))));
                })
                .child(text("Measure")),
        )
        .child(text(move || measured.get()))
        .child(text("Ready"))
}

/// A padded `details` frames its summary inside its padding: the caret's
/// place at the summary's start is where its text is drawn.
#[test]
fn a_padded_details_summary_has_its_caret_on_its_text() {
    let doc = json!({"type": "doc", "content": [{"type": "details", "attrs": {"open": true}, "content": [
        {"type": "detailsSummary", "content": [{"type": "text", "text": "ab"}]},
        {"type": "detailsContent", "content": [
            {"type": "paragraph", "content": [{"type": "text", "text": "cd"}]}
        ]}
    ]}]});
    let session = session(doc);
    let config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<PaddedDetails>(
            move || MixedProps {
                session: Some(session.clone()),
            },
        ))
    };
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    let (text_at, editor_at) = {
        let s = app.screen();
        let text_at = s
            .layout_nodes()
            .into_iter()
            .find_map(|n| {
                n.text
                    .filter(|t| t.text.text.as_str() == "ab")
                    .map(|t| t.content.origin)
            })
            .expect("the summary's text");
        (
            text_at,
            s.layout("id:editor").unwrap().unwrap().bounds.origin,
        )
    };
    app.press("text:Measure").unwrap();
    let want = format!(
        "At Some(({:?}, {:?}))",
        (text_at.x - editor_at.x).0,
        (text_at.y - editor_at.y).0
    );
    app.wait_for(&format!("text:{want}")).unwrap();
}
