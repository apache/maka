//! What a screen reader sees of a `RichEditor`: one text box with the
//! editor's label and its document's text.

use std::time::Duration;

use super::*;

#[derive(Clone, PartialEq, Props)]
struct LabelledProps {
    session: Option<EditorSession>,
    label: String,
}

#[component]
fn Labelled(props: LabelledProps) -> impl IntoElement {
    let session = props.session.clone().expect("a session");
    view()
        .child(
            view().test_id("editor").w(px(600.0)).h(px(400.0)).child(
                rich_editor()
                    .editor(session)
                    .size_full()
                    .accessibility_label(props.label.clone()),
            ),
        )
        .child(text("Ready"))
}

fn start_labelled(doc: Value, label: &str) -> Headless {
    let label = label.to_owned();
    let session = session(doc);
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Labelled>(move || {
            LabelledProps {
                session: Some(session.clone()),
                label: label.clone(),
            }
        }))
    };
    config.environment.os = Os::Linux;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    app
}

#[test]
fn the_editor_is_one_text_box() {
    let app = start_labelled(paragraphs(&["hello world"]), "Message");
    let tree = app.screen().accessibility(None).unwrap().unwrap();
    let mut stack = vec![&tree];
    let mut seen = Vec::new();
    while let Some(node) = stack.pop() {
        if node.role.is_some() || node.label.is_some() {
            seen.push(node.role);
        }
        stack.extend(&node.children);
    }
    assert_eq!(
        seen,
        vec![Some(AccessibilityRole::Textbox)],
        "one announced node, the editor's"
    );
}

#[test]
fn the_text_box_is_multiline() {
    let app = start_labelled(paragraphs(&["hello world"]), "Message");
    let node = app
        .screen()
        .accessibility(Some("role:textbox"))
        .unwrap()
        .expect("the editor's text box");
    assert!(node.multiline, "a rich text editor is multi-line");
}

#[test]
fn the_text_box_carries_the_label() {
    let app = start_labelled(paragraphs(&["hello world"]), "Message");
    let node = app
        .screen()
        .accessibility(Some("role:textbox"))
        .unwrap()
        .expect("the editor's text box");
    assert_eq!(node.label.as_deref(), Some("Message"));
    assert_eq!(node.name, "Message");
}

#[test]
fn the_value_follows_an_edit() {
    let mut app = start_labelled(paragraphs(&["hello world"]), "Message");
    let value = |app: &Headless| {
        app.screen()
            .accessibility(Some("role:textbox"))
            .unwrap()
            .and_then(|node| node.value)
    };
    assert_eq!(value(&app).as_deref(), Some("hello world"));

    app.type_text("id:editor", "").unwrap();
    keys(&mut app, &["end"]);
    app.type_text("id:editor", "!").unwrap();
    app.wait_until(
        "the text box's value to follow the edit",
        Duration::from_secs(5),
        |screen| {
            screen
                .accessibility(Some("role:textbox"))
                .unwrap()
                .and_then(|node| node.value)
                .as_deref()
                == Some("hello world!")
        },
    )
    .unwrap();
}

#[test]
fn the_visible_surface_is_not_announced_again() {
    let app = start_labelled(paragraphs(&["first block", "second block"]), "Message");
    let tree = app.screen().accessibility(None).unwrap().unwrap();
    let mut stack = vec![&tree];
    let mut announced = 0;
    while let Some(node) = stack.pop() {
        if node.role.is_some() || node.label.is_some() {
            announced += 1;
        }
        stack.extend(&node.children);
    }
    assert_eq!(announced, 1, "only the editor's text box is announced");
}
