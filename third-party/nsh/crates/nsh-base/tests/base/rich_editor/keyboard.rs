//! The editor's box getting shorter — the software keyboard lifted over the
//! page, a window resized — keeps the caret in view: what showed at the
//! bottom before would otherwise be hidden behind the keyboard.

use nsh_testing::Screen;

use super::*;

fn many_paragraphs(lines: usize) -> Value {
    let texts: Vec<String> = (0..lines).map(|i| format!("line {i}")).collect();
    let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
    paragraphs(&texts)
}

#[derive(Clone, PartialEq, Props)]
struct KeyboardProps {
    session: Option<EditorSession>,
}

/// A page kept above the software keyboard (`pb_keyboard`): the editor takes
/// the room left.
#[component]
fn KeyboardPage(props: KeyboardProps) -> impl IntoElement {
    let session = props.session.clone().expect("a session");
    view()
        .w(px(300.0))
        .h(px(400.0))
        .pb_keyboard()
        .child(
            view()
                .test_id("editor")
                .w(px(300.0))
                .flex_1()
                .child(rich_editor().editor(session).size_full()),
        )
        .child(text("Ready"))
}

#[test]
fn the_caret_stays_in_view_when_the_keyboard_lifts_the_page() {
    let schema = schema();
    let doc = schema.node_from_json(&many_paragraphs(40)).unwrap();
    let state = EditorState::create(
        EditorStateConfig::new(schema.clone())
            .doc(doc)
            .plugins(starter::plugins(&schema)),
    )
    .unwrap();
    let session = EditorSession::new(state, NodeViews::new());
    let mounted = session.clone();
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<KeyboardPage>(move || {
            KeyboardProps {
                session: Some(mounted.clone()),
            }
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ready").unwrap();

    let end_in_view = |screen: &Screen| {
        let editor = screen
            .layout_nodes()
            .into_iter()
            .find(|n| n.test_id.as_deref() == Some("editor"))
            .expect("editor node")
            .bounds;
        screen.layout_nodes().into_iter().any(|n| {
            n.text.as_ref().is_some_and(|t| t.text.text == "line 39")
                && n.bounds.top() >= editor.top() - px(0.5)
                && n.bounds.bottom() <= editor.bottom() + px(0.5)
        })
    };

    // Typing at the end takes the caret there and the view with it.
    app.type_text("id:editor", "").unwrap();
    keys(&mut app, &["ctrl+end"]);
    app.wait_until("the end in view", Duration::from_secs(5), |s| {
        end_in_view(s)
    })
    .expect("the end of the document is scrolled into view");

    // The keyboard comes up 200 points: the page makes room and the editor's
    // box is that much shorter.
    app.set_environment("keyboard", |e| {
        e.keyboard_height = px(200.0);
        e.keyboard_duration = 0.0;
    })
    .unwrap();
    app.wait_until("the end still in view", Duration::from_secs(5), |s| {
        end_in_view(s)
    })
    .expect("the caret stays above the keyboard when the page makes room for it");
}
