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
fn selection_rects_follow_the_clamped_sink() {
    let mut app = start_labelled(paragraphs(&["line"; 32]), "Message");
    let y = Arc::new(std::sync::Mutex::new(None));
    let seen = y.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let nsh_core::MountItem::ViewProps { props, .. } = item
                && let Some(value) = &props.accessibility.value
                && let Some(rect) = value.text_selection_rects.first()
            {
                *seen.lock().unwrap() = Some(rect.origin.y);
            }
        }
    });

    // Once the sink reaches the top, the caret continues to move with the text.
    app.scroll("id:editor", px(80.0)).unwrap();
    let first = y.lock().unwrap().expect("caret above the viewport");
    app.scroll("id:editor", px(7.0)).unwrap();
    assert_eq!(*y.lock().unwrap(), Some(first - px(7.0)));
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

#[derive(Clone, PartialEq, Props)]
struct PlaceheldProps {
    session: Option<EditorSession>,
    label: Option<String>,
}

/// An editor with a placeholder, and the label it is given.
#[component]
fn Placeheld(props: PlaceheldProps) -> impl IntoElement {
    let session = props.session.clone().expect("a session");
    let mut editor = rich_editor()
        .editor(session)
        .size_full()
        .placeholder("Write a message");
    if let Some(label) = props.label.clone() {
        editor = editor.accessibility_label(label);
    }
    view()
        .child(view().w(px(600.0)).h(px(400.0)).child(editor))
        .child(text("Ready"))
}

/// The name of the text box of an empty editor with a placeholder.
fn placeheld_name(label: Option<&str>) -> String {
    let session = session(json!({"type": "doc", "content": [{"type": "paragraph"}]}));
    let label = label.map(str::to_owned);
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Placeheld>(move || {
            PlaceheldProps {
                session: Some(session.clone()),
                label: label.clone(),
            }
        }))
    };
    config.environment.os = Os::Linux;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    app.screen()
        .accessibility(Some("role:textbox"))
        .unwrap()
        .expect("the editor's text box")
        .name
}

#[test]
fn the_placeholder_names_an_unlabelled_text_box() {
    // Drawn in the empty paragraph, which screen readers do not reach: the
    // text box carries it, as an empty label leaves it.
    assert_eq!(placeheld_name(None), "Write a message");
    assert_eq!(placeheld_name(Some("")), "Write a message");
    // The app's label names it over the placeholder.
    assert_eq!(placeheld_name(Some("Message")), "Message");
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
fn the_value_reads_a_mention_as_shown_and_each_paragraph_on_its_line() {
    let app = start_labelled(
        json!({"type": "doc", "content": [
            {"type": "paragraph", "content": [
                {"type": "text", "text": "hi "},
                {"type": "mention", "attrs": {"id": "a", "label": "Alice"}},
                {"type": "text", "text": " see"},
            ]},
            {"type": "paragraph", "content": [{"type": "text", "text": "second"}]},
        ]}),
        "Message",
    );
    let node = app
        .screen()
        .accessibility(Some("role:textbox"))
        .unwrap()
        .expect("the editor's text box");
    // What the editor shows: the mention's `@Alice`, not a gap, and the
    // second paragraph on a line of its own, not run into the first.
    assert_eq!(node.value.as_deref(), Some("hi @Alice see\nsecond"));
}

#[test]
fn the_value_reads_an_inline_image_as_its_description() {
    let app = start_labelled(
        json!({"type": "doc", "content": [
            {"type": "paragraph", "content": [
                {"type": "text", "text": "Look at "},
                {"type": "image", "attrs": {"src": "chart.png", "alt": "Q3 revenue chart"}},
                {"type": "text", "text": " here"},
            ]},
        ]}),
        "Message",
    );
    let tree = app.screen().accessibility(None).unwrap().unwrap();
    let mut stack = vec![&tree];
    let mut announced = Vec::new();
    while let Some(node) = stack.pop() {
        if node.role.is_some() || node.label.is_some() {
            announced.push((node.role, node.value.clone()));
        }
        stack.extend(&node.children);
    }
    // The image is drawn in the paragraph's text, which screen readers do
    // not reach: the text box reads its `alt` where it stands, rather than
    // losing it with the text or announcing it a second time.
    assert_eq!(
        announced,
        [(
            Some(AccessibilityRole::Textbox),
            Some("Look at Q3 revenue chart here".to_owned())
        )]
    );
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
