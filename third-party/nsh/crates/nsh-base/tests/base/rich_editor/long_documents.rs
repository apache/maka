//! A document of more blocks than an editor mounts: the ones near the
//! viewport stand between two spacers, worked out from the blocks laid out.

use std::collections::BTreeMap;

use nsh_base::{
    rich_editor::{
        state::Selection,
        view::{PartStyles, RichEditor, RichEditorApi, RichEditorScrollOptions, RichEditorStyles},
    },
    text_view::PartStyle,
};
use nsh_core::{LineHeight, PropertyValue, ScrollAlignment, StyleKey, StyleValue, element::Style};

use super::*;

/// How far apart the text is.
#[derive(Clone, Copy, PartialEq)]
struct Look {
    line_height: f32,
    gap: f32,
}

#[derive(Clone, PartialEq, Props)]
struct LongDocumentProps {
    session: Option<EditorSession>,
    line_height: f32,
    gap: f32,
    /// What a press on `restyle` changes them to.
    restyled_line_height: f32,
    restyled_gap: f32,
}

fn points(key: StyleKey, points: f32) -> PropertyValue {
    key.parse_value(StyleValue::Number(points)).unwrap()
}

/// The space above a heading.
const HEADING_MARGIN: f32 = 24.0;

/// The block a press on `jump` scrolls to, and its position: rows are 6
/// characters.
const JUMP: usize = 111;
const JUMP_POSITION: u32 = JUMP as u32 * 8;

/// The editor, a button that changes its look and one that scrolls far.
#[component]
fn LongDocument(props: LongDocumentProps) -> impl IntoElement {
    let session = props.session.clone().expect("a session");
    let look = signal(Look {
        line_height: props.line_height,
        gap: props.gap,
    });
    let restyled = Look {
        line_height: props.restyled_line_height,
        gap: props.restyled_gap,
    };
    let styles = move || {
        let look = look.get();
        let lines = LineHeight::Points(px(look.line_height));
        let mut styles = RichEditorStyles::default();
        styles.content = Some(PartStyle(
            Style::default()
                .with(StyleKey::LineHeight, PropertyValue::LineHeight(lines))
                .with(StyleKey::RowGap, points(StyleKey::RowGap, look.gap)),
        ));
        styles.nodes = Some(PartStyles(BTreeMap::from([(
            "heading".to_owned(),
            Style::default().with(
                StyleKey::MarginTop,
                points(StyleKey::MarginTop, HEADING_MARGIN),
            ),
        )])));
        styles
    };
    let editor = component_ref::<RichEditor>();
    let button = |id: &'static str| view().test_id(id).w(px(20.0)).h(px(20.0));
    view()
        .size_full()
        .child(
            view().test_id("editor").flex_1().min_h(px(0.0)).child(
                rich_editor()
                    .component_ref(&editor)
                    .editor(session)
                    .styles(styles)
                    .size_full(),
            ),
        )
        .child(
            view()
                .flex_row()
                .child(button("restyle").on_press(move || look.set(restyled)))
                .child(button("jump").on_press(move || {
                    let mut options = RichEditorScrollOptions::default();
                    options.block = Some(ScrollAlignment::Start);
                    options.animated = Some(false);
                    editor
                        .api::<RichEditorApi>()
                        .expect("the editor is mounted")
                        .scroll_to_position(JUMP_POSITION, Some(options));
                })),
        )
        .child(text("Ready"))
}

/// Opens 400 paragraphs of `text` with lines `line_height` high.
fn start(text: impl Fn(usize) -> String, pixel_ratio: f32, line_height: f32) -> Headless {
    let texts: Vec<String> = (0..400).map(text).collect();
    let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
    let look = Look {
        line_height,
        gap: 0.0,
    };
    let restyled = Look { gap: 9.0, ..look };
    open(paragraphs(&texts), pixel_ratio, look, restyled)
}

/// Opens `doc` the way apps run, at `pixel_ratio`: the scroll view culls its
/// content, which test drivers do not do otherwise.
fn open(doc: Value, pixel_ratio: f32, look: Look, restyled: Look) -> Headless {
    let captured = Arc::new(std::sync::Mutex::new(None));
    let capture = captured.clone();
    let mut config = EngineConfig {
        viewport: Size::new(px(600.0), px(300.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<LongDocument>(move || {
            let session = session(paragraphs(&["first"]));
            *capture.lock().unwrap() = Some(session.clone());
            LongDocumentProps {
                session: Some(session),
                line_height: look.line_height,
                gap: look.gap,
                restyled_line_height: restyled.line_height,
                restyled_gap: restyled.gap,
            }
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.apple_keyboard = false;
    config.environment.idiom = Idiom::Desktop;
    config.environment.pixel_ratio = pixel_ratio;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    app.engine().control().set_content_culling(true);

    let session = captured.lock().unwrap().clone().expect("session mounted");
    let state = session.state();
    let doc = state.schema().node_from_json(&doc).unwrap();
    let mut tr = state.tr();
    tr.replace_with(0, state.doc().content().size(), doc.content().clone())
        .unwrap();
    let start = Selection::at_start(tr.doc());
    tr.set_selection(start);
    session.dispatch(tr).unwrap();
    app.type_text("id:editor", "").unwrap();
    app
}

/// 400 one-line blocks, every fifth a heading with a space above it.
fn with_headings() -> Value {
    let blocks: Vec<Value> = (0..400)
        .map(|i| {
            let content = json!([{"type": "text", "text": format!("row{i:03}")}]);
            match i % 5 {
                0 => json!({"type": "heading", "attrs": {"level": 2}, "content": content}),
                _ => json!({"type": "paragraph", "content": content}),
            }
        })
        .collect();
    json!({"type": "doc", "content": blocks})
}

/// The layouts that run in half a second, half a second from now.
fn layouts_at_rest(app: &mut Headless) -> u64 {
    app.wait(Duration::from_millis(500)).unwrap();
    let before = app.work_counts().unwrap();
    app.wait(Duration::from_millis(500)).unwrap();
    app.work_counts().unwrap().since(before).layouts
}

/// The rows in view, and where each one's top is.
fn rows(app: &Headless) -> Vec<(String, f32)> {
    let nodes = app.screen().layout_nodes();
    let editor = nodes
        .iter()
        .find(|n| n.test_id.as_deref() == Some("editor"))
        .expect("the editor")
        .bounds;
    nodes
        .iter()
        .filter(|n| n.bounds.top() >= editor.top() && n.bounds.bottom() <= editor.bottom())
        .filter_map(|n| Some((n.text.as_ref()?.text.text.to_string(), n.bounds.top().0)))
        .filter(|(text, _)| text.starts_with("row"))
        .collect()
}

/// The spacers move the blocks to places where their heights round to other
/// device pixels, and are worked out from those heights: that comes to rest.
#[test]
fn a_long_document_comes_to_rest_after_a_scroll() {
    let words = "Some words that fill the line and go on to the next one. ";
    // A line is no whole number of device pixels high.
    for (pixel_ratio, line_height, repeat) in [(1.5, 20.4, 2), (1.25, 17.3, 6)] {
        let text = |i| format!("row{i:03} {}", words.repeat(repeat));
        let mut app = start(text, pixel_ratio, line_height);
        app.scroll("id:editor", px(1.0e6)).unwrap();
        let layouts = layouts_at_rest(&mut app);
        assert!(
            rows(&app).iter().all(|(text, _)| &text[..6] > "row300"),
            "scrolled far down, at {pixel_ratio}x"
        );
        assert_eq!(
            layouts, 0,
            "still laid out half a second after the scroll, at {pixel_ratio}x"
        );
    }
}

/// Scrolls by `by`, and answers how far the text moved besides.
fn shift_of_scroll(app: &mut Headless, by: f32) -> f32 {
    let before = rows(app);
    app.scroll("id:editor", px(by)).unwrap();
    app.wait(Duration::from_millis(60)).unwrap();
    let after = rows(app);
    before
        .iter()
        .find_map(|(text, was)| {
            let (_, now) = after.iter().find(|(t, _)| t == text)?;
            Some(now + by - was)
        })
        .expect("a row stays in view")
}

/// Text moves by what is scrolled, while the blocks that leave the window
/// give way to a spacer, and back up, where the spacer gives way to them:
/// also when the space between all of them changed meanwhile.
#[test]
fn scrolling_a_long_document_does_not_shift_its_text() {
    let mut app = start(|i| format!("row{i:03}"), 1.25, 18.62);
    for step in 0..50 {
        let shift = shift_of_scroll(&mut app, 100.0);
        // A device pixel, 0.8 points, is rounding.
        assert!(shift.abs() < 1.0, "step {step} shifted the text by {shift}");
    }
    let pitch = |app: &Headless| match &rows(app)[..] {
        [(_, first), (_, second), ..] => second - first,
        _ => panic!("two rows in view"),
    };
    let was = pitch(&app);
    app.press("id:restyle").unwrap();
    app.wait(Duration::from_millis(500)).unwrap();
    assert!(pitch(&app) > was + 8.0, "the rows are further apart");
    for step in 0..40 {
        let shift = shift_of_scroll(&mut app, -100.0);
        // Less than the one gap of 9 points: a group of blocks that comes
        // back has 16.
        assert!(
            shift.abs() < 9.0,
            "step {step} back up shifted the text by {shift}"
        );
    }
}

/// A text zoom or a density setting changes the lines and the space between
/// blocks at once: the space reaches the blocks that are not mounted too.
#[test]
fn a_gap_that_changes_with_the_line_height_reaches_every_block() {
    let rows: Vec<String> = (0..400).map(|i| format!("row{i:03}")).collect();
    let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
    let look = Look {
        line_height: 20.0,
        gap: 4.0,
    };
    let zoomed = Look {
        line_height: 24.0,
        gap: 12.0,
    };
    let mut app = open(paragraphs(&rows), 1.0, look, zoomed);
    for _ in 0..40 {
        app.scroll("id:editor", px(150.0)).unwrap();
        app.wait(Duration::from_millis(20)).unwrap();
    }
    app.press("id:restyle").unwrap();
    app.wait(Duration::from_millis(500)).unwrap();
    // Where the viewport is in the document, by the first row in it.
    let place = |app: &Headless| {
        let (row, top) = self::rows(app)[0].clone();
        row[3..].parse::<f32>().unwrap() * (24.0 + 12.0) - top
    };
    // Not up to the caret at the start, which the window takes in from afar.
    for step in 0..25 {
        let before = place(&app);
        app.scroll("id:editor", px(-100.0)).unwrap();
        app.wait(Duration::from_millis(60)).unwrap();
        let shift = place(&app) - before + 100.0;
        // 16 blocks come back at a time, each 4 points higher than when it
        // was measured. Without the new gap they are 12 points off.
        assert!(
            shift.abs() <= 65.0,
            "step {step} back up shifted the text by {shift}"
        );
    }
}

/// The space above a block belongs to it: a spacer that ends at a heading
/// does not hold the heading's margin as well.
#[test]
fn a_long_document_with_headings_comes_to_rest_after_a_jump() {
    let look = Look {
        line_height: 20.0,
        gap: 0.0,
    };
    for gap in [0.0, 12.0] {
        let look = Look { gap, ..look };
        let mut app = open(with_headings(), 1.0, look, look);
        app.press("id:jump").unwrap();
        let layouts = layouts_at_rest(&mut app);
        assert_eq!(rows(&app)[0].0, format!("row{JUMP}"), "with a gap of {gap}");
        assert_eq!(layouts, 0, "still laid out, with a gap of {gap}");
    }
}

/// And the text stays in place where such a spacer first appears or ends at
/// another block.
#[test]
fn headings_do_not_shift_the_text_of_a_long_document() {
    let look = Look {
        line_height: 20.0,
        gap: 12.0,
    };
    let mut app = open(with_headings(), 1.0, look, look);
    for by in [100.0, -100.0] {
        for step in 0..60 {
            let shift = shift_of_scroll(&mut app, by);
            assert!(
                shift.abs() < 1.0,
                "step {step} by {by} shifted the text by {shift}"
            );
        }
    }
}
