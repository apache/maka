//! The view's ProseMirror and Tiptap features: the gap cursor (arrows reach
//! it, typing and Enter open a textblock there), exitable marks,
//! placeholders by type, task items' checkboxes and the default image.
//!
//! Positions: in `ab` + two `stock` atoms, `ab` is 1..3, the atoms 4..5 and
//! 5..6, the gap between them 5.

use nsh_base::rich_editor::{
    model::{AttrSpec, NodeSpec},
    state::Decoration,
};

use super::*;

fn focus_start(app: &mut Headless) {
    app.type_text("id:editor", "").unwrap();
    keys(app, &["ctrl+home"]);
    see(app, "Sel 1-1");
}

fn two_atoms() -> Value {
    json!({"type": "doc", "content": [
        {"type": "paragraph", "content": [{"type": "text", "text": "ab"}]},
        {"type": "stock", "attrs": {"symbol": "A"}},
        {"type": "stock", "attrs": {"symbol": "B"}},
    ]})
}

#[test]
fn arrows_reach_the_gap_between_atoms() {
    let mut app = start(two_atoms());
    focus_start(&mut app);
    keys(&mut app, &["end", "right"]);
    see(&mut app, "Sel 4-5");
    keys(&mut app, &["right"]);
    see(&mut app, "Sel 5-5");
    keys(&mut app, &["up"]);
    see(&mut app, "Sel 5-5");
    // On past the last atom: into the trailing paragraph (Tiptap's
    // trailing node), 6..8.
    keys(&mut app, &["right", "right"]);
    see(&mut app, "Sel 7-7");
    keys(&mut app, &["left"]);
    see(&mut app, "Sel 5-6");
}

#[test]
fn a_mention_shows_its_text_and_is_one_position() {
    let mut app = start(json!({"type": "doc", "content": [
        {"type": "paragraph", "content": [
            {"type": "text", "text": "hi "},
            {"type": "mention", "attrs": {"id": "a", "label": "Alice"}},
            {"type": "text", "text": "!"},
        ]},
    ]}));
    // Its `render_text`, in the line with the text around it.
    see(&mut app, "hi @Alice!");
    focus_start(&mut app);
    // `hi ` is 1..4, the mention 4..5: the caret steps over it at once.
    keys(&mut app, &["right", "right", "right"]);
    see(&mut app, "Sel 4-4");
    keys(&mut app, &["right"]);
    see(&mut app, "Sel 5-5");
}

#[test]
fn an_arrow_stops_on_a_selectable_inline_node_and_selects_it() {
    let mut app = start(json!({"type": "doc", "content": [
        {"type": "paragraph", "content": [
            {"type": "text", "text": "a"},
            {"type": "tag"},
            {"type": "text", "text": "b"},
        ]},
    ]}));
    see(&mut app, "Tag Some(2) false");
    focus_start(&mut app);
    // `a` is 1..2, the tag 2..3: the arrow that reaches it selects it, and
    // its view hears so.
    keys(&mut app, &["right", "right"]);
    see(&mut app, "Sel 2-3");
    see(&mut app, "Tag Some(2) true");
    // The next one goes on past it; back again selects it from that side.
    keys(&mut app, &["right"]);
    see(&mut app, "Sel 3-3");
    see(&mut app, "Tag Some(2) false");
    keys(&mut app, &["left"]);
    see(&mut app, "Sel 2-3");
    see(&mut app, "Tag Some(2) true");
    keys(&mut app, &["left"]);
    see(&mut app, "Sel 2-2");
    // Shift extends over it as over a character.
    keys(&mut app, &["shift+right"]);
    see(&mut app, "Sel 2-3");
    see(&mut app, "Tag Some(2) false");
}

#[test]
fn typing_at_a_gap_cursor_opens_a_paragraph() {
    let mut app = start(two_atoms());
    focus_start(&mut app);
    keys(&mut app, &["end", "right", "right"]);
    see(&mut app, "Sel 5-5");
    app.type_text("id:editor", "z").unwrap();
    see(&mut app, "Types paragraph,stock,paragraph,stock,paragraph");
    see(&mut app, &doc("ab|@|z|@|"));
}

#[test]
fn enter_at_a_gap_cursor_opens_a_paragraph() {
    let mut app = start(two_atoms());
    focus_start(&mut app);
    keys(&mut app, &["end", "right", "right"]);
    see(&mut app, "Sel 5-5");
    keys(&mut app, &["enter"]);
    see(&mut app, "Types paragraph,stock,paragraph,stock,paragraph");
    see(&mut app, "Sel 6-6");
}

/// A schema whose marks are all exitable and with a `todo` task item and
/// a `picture` image leaf.
fn feature_schema() -> Schema {
    let mut spec = inline_image_spec();
    for (_, mark) in &mut spec.marks {
        mark.exitable = true;
    }
    let mut todo = NodeSpec::default();
    todo.group = Some("block".into());
    todo.content = Some("paragraph".into());
    let mut checked = AttrSpec::default();
    checked.default = Some(json!(false));
    todo.attrs = vec![("checked".into(), checked)];
    todo.extra.insert("render".into(), json!("task"));
    spec.nodes.push(("todo".into(), todo));
    let mut picture = NodeSpec::default();
    picture.group = Some("block".into());
    picture.atom = true;
    let mut src = AttrSpec::default();
    src.default = Some(json!(""));
    let mut size = AttrSpec::default();
    size.default = Some(json!(40));
    picture.attrs = vec![
        ("src".into(), src.clone()),
        ("alt".into(), src),
        ("width".into(), size.clone()),
        ("height".into(), size),
    ];
    picture.extra.insert("render".into(), json!("image"));
    spec.nodes.push(("picture".into(), picture));
    Schema::new(spec).unwrap()
}

#[derive(Clone, PartialEq, Props)]
struct FeaturesProps {
    session: Option<EditorSession>,
    editable: bool,
    /// Classes for the `taskCheckmark` part.
    checkmark: Option<String>,
}

/// An editor with placeholders, showing the document's JSON and its count
/// of text nodes.
#[component]
fn Features(props: FeaturesProps) -> impl IntoElement {
    let session = props.session.clone().expect("a session");
    let read = {
        let session = session.clone();
        move || {
            let doc = session.state().doc().clone();
            let mut texts = 0;
            doc.descendants(&mut |n, _, _, _| {
                texts += usize::from(n.is_text());
                true
            });
            (doc.to_json().to_string(), texts, doc_text(&doc))
        }
    };
    let shown = signal(read());
    // What the session answers about the view, asked on the engine thread
    // after each change.
    let answers = signal(String::new());
    let asked = session.clone();
    let ask = move || {
        let caret = asked.coords_at_pos(asked.state().selection().head(), 1);
        let back = caret.and_then(|b| {
            asked.pos_at_coords(b.origin + nsh_core::geometry::point(px(0.0), b.size.height / 2.0))
        });
        format!(
            "Geometry {} {:?} {}",
            caret.is_some(),
            back,
            asked.is_focused()
        )
    };
    view()
        .child(
            view().test_id("editor").w(px(600.0)).h(px(400.0)).child(
                rich_editor()
                    .editor(session)
                    .editable(props.editable)
                    .placeholder("Write here")
                    .placeholders(std::collections::BTreeMap::from([(
                        "heading".to_owned(),
                        "Title".to_owned(),
                    )]))
                    .show_only_current(false)
                    // Room before the blocks for the task checkbox.
                    .classes({
                        let mut classes = nsh_base::rich_editor::view::RichEditorClasses::default();
                        classes.content = Some("pl-8".into());
                        classes.task_checkbox = Some("w-4 h-4".into());
                        classes.task_checkmark = props.checkmark.clone().map(Into::into);
                        // A code block with a background and padding of its
                        // own.
                        classes.nodes = Some(std::collections::BTreeMap::from([(
                            "codeBlock".to_owned(),
                            "bg-muted px-4 py-2".to_owned(),
                        )]));
                        classes
                    })
                    .size_full()
                    .on_change(move |_: &_| {
                        shown.set(read());
                        answers.set(ask());
                    }),
            ),
        )
        .child(text(move || format!("Json {}", shown.get().0)))
        .child(text(move || format!("Texts {}", shown.get().1)))
        .child(text(move || format!("Doc {:?}", shown.get().2)))
        .child(text(move || answers.get()))
        .child(text("Ready"))
}

fn start_features(doc: Value, editable: bool) -> Headless {
    start_features_with(doc, editable, None)
}

fn start_features_with(doc: Value, editable: bool, checkmark: Option<String>) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        // Made in the engine, so its keymaps follow the test environment's OS,
        // not the host machine's.
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Features>(move || {
            let schema = feature_schema();
            let plugins = starter::plugins(&schema);
            let doc = schema.node_from_json(&doc).unwrap();
            let state =
                EditorState::create(EditorStateConfig::new(schema).doc(doc).plugins(plugins))
                    .unwrap();
            let session = EditorSession::new(state, NodeViews::new());
            FeaturesProps {
                session: Some(session),
                editable,
                checkmark: checkmark.clone(),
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

#[test]
fn arrow_right_leaves_an_exitable_mark_at_the_block_end() {
    let mut app = start_features(
        json!({"type": "doc", "content": [{"type": "paragraph", "content": [
            {"type": "text", "text": "ab", "marks": [{"type": "bold"}]}
        ]}]}),
        true,
    );
    app.type_text("id:editor", "").unwrap();
    keys(&mut app, &["ctrl+end", "right"]);
    app.type_text("id:editor", "c").unwrap();
    see(&mut app, &doc("abc"));
    // "ab" bold and "c" plain: two texts.
    see(&mut app, "Texts 2");
}

#[test]
fn placeholders_follow_the_block_type() {
    let mut app = start_features(
        json!({"type": "doc", "content": [
            {"type": "heading", "attrs": {"level": 1}},
            {"type": "paragraph"},
        ]}),
        true,
    );
    see(&mut app, "\u{200b}Title");
    see(&mut app, "\u{200b}Write here");
}

#[test]
fn only_the_block_an_input_method_composes_in_hides_its_placeholder() {
    let mut app = start_features(
        json!({"type": "doc", "content": [
            {"type": "heading", "attrs": {"level": 1}},
            {"type": "paragraph"},
        ]}),
        true,
    );
    app.type_text("id:editor", "").unwrap();
    keys(&mut app, &["ctrl+end"]);
    see(&mut app, "\u{200b}Title");
    see(&mut app, "\u{200b}Write here");
    compose(&mut app, true, "ni");
    see(&mut app, "ni");
    app.wait_for_gone("text:\u{200b}Write here", Duration::from_secs(5))
        .unwrap();
    see(&mut app, "\u{200b}Title");
}

#[test]
fn placeholders_hide_while_read_only() {
    let mut app = start_features(
        json!({"type": "doc", "content": [{"type": "paragraph"}]}),
        false,
    );
    app.wait(std::time::Duration::from_millis(100)).unwrap();
    assert!(!app.shows("\u{200b}Write here"));
}

#[test]
fn a_task_checkbox_toggles_checked() {
    let doc = json!({"type": "doc", "content": [{"type": "todo", "content": [
        {"type": "paragraph", "content": [{"type": "text", "text": "buy"}]}
    ]}]});
    let mut app = start_features(doc.clone(), true);
    app.press("role:checkbox").unwrap();
    see_json(&mut app, "\"checked\":true");
    // Without a `taskCheckmark` part the box stays the app's alone.
    app.wait(std::time::Duration::from_millis(100)).unwrap();
    assert!(!app.shows("\u{2713}"));

    // With one, a done item's box holds the mark, and an open one's none.
    let mut app = start_features_with(doc, true, Some("text-primary".into()));
    assert!(!app.shows("\u{2713}"), "no mark while the item is open");
    app.press("role:checkbox").unwrap();
    see_json(&mut app, "\"checked\":true");
    app.wait_for("text:\u{2713}").unwrap();
    app.press("role:checkbox").unwrap();
    see_json(&mut app, "\"checked\":false");
    app.wait_until("the mark goes", std::time::Duration::from_secs(5), |s| {
        s.layout("text:\u{2713}").unwrap().is_none()
    })
    .unwrap();
}

fn see_json(app: &mut Headless, fragment: &str) {
    let selector = format!("text:/{}/", regex_escape(fragment));
    app.wait_for(&selector).unwrap();
}

fn regex_escape(s: &str) -> String {
    s.chars()
        .flat_map(|c| {
            let special = "\\.+*?()|[]{}^$/".contains(c);
            special.then_some('\\').into_iter().chain([c])
        })
        .collect()
}

#[test]
fn an_image_node_renders_an_image() {
    let mut app = start_features(
        json!({"type": "doc", "content": [
            {"type": "paragraph"},
            {"type": "picture", "attrs": {"src": "https://example.com/a.png", "alt": "A cat"}},
        ]}),
        true,
    );
    app.wait_for("label:A cat").unwrap();
}

#[test]
fn the_session_answers_where_its_view_shows_it() {
    let mut app = start_features(
        json!({"type": "doc", "content": [{"type": "paragraph", "content": [
            {"type": "text", "text": "ab"}
        ]}]}),
        true,
    );
    app.press("text:ab").unwrap();
    app.type_text("id:editor", "c").unwrap();
    // The caret's box, the position back at its left edge, and the focus.
    app.wait_for("text:/^Geometry true Some\\(\\d\\) true$/")
        .unwrap();
}

#[derive(Clone, PartialEq, Props)]
struct GeometryLifetimeProps {
    session: Option<EditorSession>,
}

#[component]
fn GeometryLifetime(props: GeometryLifetimeProps) -> impl IntoElement {
    let session = props.session.clone().expect("a session");
    let shown = signal(true);
    let answer = signal(String::new());
    let query = session.clone();
    view()
        .child(
            view()
                .test_id("query-geometry")
                .h(px(24.0))
                .on_press(move || {
                    let caret = query.coords_at_pos(1, 1);
                    let back = caret.and_then(|rect| {
                        query.pos_at_coords(
                            rect.origin + Point::new(px(0.0), rect.size.height / 2.0),
                        )
                    });
                    answer.set(format!(
                        "Live geometry {}",
                        caret.is_some()
                            && caret != Some(fallback_rect())
                            && back == Some(1)
                            && query.selection_rect() == caret
                    ));
                }),
        )
        .child(
            view()
                .test_id("toggle-geometry")
                .h(px(24.0))
                .on_press(move || {
                    answer.set(String::new());
                    shown.update(|visible| *visible = !*visible);
                }),
        )
        .child(text(move || format!("Geometry mounted {}", shown.get())))
        .child(text(move || answer.get()))
        .child(dynamic(move || {
            shown.get().then(|| {
                rich_editor()
                    .editor(session.clone())
                    .w(px(600.0))
                    .h(px(400.0))
            })
        }))
}

fn fallback_rect() -> Bounds<Points> {
    Bounds::new(
        Point::new(px(777.0), px(888.0)),
        Size::new(px(1.0), px(2.0)),
    )
}

struct FallbackGeometry;

impl nsh_base::rich_editor::view::ViewGeometry for FallbackGeometry {
    fn coords_at_pos(&self, _: usize, _: i32) -> Option<Bounds<Points>> {
        Some(fallback_rect())
    }

    fn pos_at_coords(&self, _: Point<Points>) -> Option<usize> {
        Some(99)
    }

    fn selection_rect(&self) -> Option<Bounds<Points>> {
        Some(fallback_rect())
    }
}

#[test]
fn geometry_registration_follows_real_component_disposal_and_remount() {
    let session = session(paragraphs(&["hi"]));
    let fallback = session.attach_geometry(Arc::new(FallbackGeometry));
    let held = session.clone();
    let config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<GeometryLifetime>(
            move || GeometryLifetimeProps {
                session: Some(held.clone()),
            },
        ))
    };
    let mut app = Headless::start(config).unwrap();

    for _ in 0..2 {
        see(&mut app, "Geometry mounted true");
        // The component's geometry belongs to the engine, not this test thread.
        assert_eq!(session.coords_at_pos(1, 1), None);
        assert_eq!(session.pos_at_coords(Point::default()), None);
        assert_eq!(session.selection_rect(), None);
        app.press("id:query-geometry").unwrap();
        see(&mut app, "Live geometry true");

        app.press("id:toggle-geometry").unwrap();
        see(&mut app, "Geometry mounted false");
        // Disposing the actual component unregisters its proxy, revealing the
        // previous view; a fresh component must register its own live geometry.
        assert_eq!(session.coords_at_pos(1, 1), Some(fallback_rect()));
        assert_eq!(session.pos_at_coords(Point::default()), Some(99));
        assert_eq!(session.selection_rect(), Some(fallback_rect()));
        app.press("id:toggle-geometry").unwrap();
    }

    see(&mut app, "Geometry mounted true");
    app.press("id:toggle-geometry").unwrap();
    see(&mut app, "Geometry mounted false");
    session.unsubscribe(fallback);
    assert_eq!(session.coords_at_pos(1, 1), None);
    assert_eq!(session.selection_rect(), None);
}

#[derive(Clone, PartialEq, Props)]
struct PaddedProps {
    session: Option<EditorSession>,
}

#[component]
fn Padded(props: PaddedProps) -> impl IntoElement {
    let session = props.session.clone().expect("a session");
    let sel = {
        let session = session.clone();
        move || {
            let state = session.state();
            let s = state.selection();
            format!("Sel {}-{} {}", s.from(), s.to(), session.is_focused())
        }
    };
    let shown = signal(sel());
    let (on_change, on_select, on_focus, on_blur) = (sel.clone(), sel.clone(), sel.clone(), sel);
    view()
        .child(
            view().test_id("editor").child(
                rich_editor()
                    .editor(session)
                    .w(px(300.0))
                    .min_h(px(140.0))
                    .p(px(12.0))
                    .border(px(2.0))
                    .on_change(move |_: &_| shown.set(on_change()))
                    .on_selection_change(move |_: &_| shown.set(on_select()))
                    .on_focus(move |_: &_| shown.set(on_focus()))
                    .on_blur(move |_: &_| shown.set(on_blur())),
            ),
        )
        .child(text(move || shown.get()))
        .child(text("Ready"))
}

#[test]
fn a_padded_root_keeps_the_sink_in_the_viewport_and_fills_its_height() {
    use nsh_core::ViewKind;

    let session = session(paragraphs(&["ab"]));
    let mounted = session.clone();
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Padded>(move || {
            PaddedProps {
                session: Some(mounted.clone()),
            }
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ready").unwrap();

    let nodes = app.screen().layout_nodes();
    let scroll = nodes
        .iter()
        .find(|n| n.kind == ViewKind::Scroll)
        .expect("the editor's scroll view");
    let sink = nodes
        .iter()
        .find(|n| n.kind == ViewKind::Input)
        .expect("the editor's sink");
    let content = nodes
        .iter()
        .find(|n| n.parent == scroll.id)
        .expect("the editor's content box");

    let inside = |outer: Bounds<Points>, inner: Bounds<Points>| {
        let c = Point::new(
            inner.origin.x + inner.size.width * 0.5,
            inner.origin.y + inner.size.height * 0.5,
        );
        c.x >= outer.origin.x
            && c.x <= outer.origin.x + outer.size.width
            && c.y >= outer.origin.y
            && c.y <= outer.origin.y + outer.size.height
    };

    // Border (2) + padding (12) on `root` insets the scroll viewport and
    // the sink together, so pressing the sink's center (`nsh test` on a
    // native host) hits `content` instead of the root's padding.
    assert_eq!(scroll.bounds.origin, Point::new(px(14.0), px(14.0)));
    assert_eq!(scroll.bounds.size, Size::new(px(272.0), px(112.0)));
    assert_eq!(sink.bounds.origin.x, scroll.bounds.origin.x);
    assert!(sink.bounds.origin.y >= scroll.bounds.origin.y);
    assert_eq!(content.bounds, scroll.bounds);
    assert!(inside(content.bounds, sink.bounds));

    // Typing moves the sink right from the inset viewport's origin while
    // keeping it inside `content`.
    app.type_text("id:editor", "cd").unwrap();
    see(&mut app, "Sel 3-3 true");
    let nodes = app.screen().layout_nodes();
    let moved_sink = nodes
        .iter()
        .find(|n| n.kind == ViewKind::Input)
        .expect("the editor's sink");
    assert!(moved_sink.bounds.origin.x > scroll.bounds.origin.x);
    assert!(inside(content.bounds, moved_sink.bounds));

    // Pressing in the lower blank area of a `minHeight` editor hits
    // `content` and places the caret at the end of the document (`cdab`,
    // 1..5).
    keys(&mut app, &["home"]);
    see(&mut app, "Sel 1-1 true");
    app.press_at("text:cdab", Point::new(px(265.0), px(80.0)))
        .unwrap();
    see(&mut app, "Sel 5-5 true");
}

/// The selection's boxes drawn with text `text`: the views before it in
/// its box (the text is drawn over them).
fn selection_boxes(app: &Headless, text: &str) -> (Bounds<Points>, Vec<Bounds<Points>>) {
    let nodes = app.screen().layout_nodes();
    let i = nodes
        .iter()
        .position(|n| n.text.as_ref().is_some_and(|t| t.text.text == text))
        .unwrap_or_else(|| panic!("no text {text}"));
    let boxes = nodes[..i]
        .iter()
        .filter(|n| n.parent == nodes[i].parent && n.text.is_none())
        .map(|n| n.bounds)
        .collect();
    (nodes[i].bounds, boxes)
}

#[test]
fn selection_boxes_are_drawn_in_task_items_and_code_blocks() {
    let mut app = start_features(
        json!({"type": "doc", "content": [
            {"type": "todo", "content": [
                {"type": "paragraph", "content": [{"type": "text", "text": "buy milk"}]}
            ]},
            {"type": "codeBlock", "content": [{"type": "text", "text": "let x"}]},
        ]}),
        true,
    );
    app.type_text("id:editor", "").unwrap();
    keys(&mut app, &["ctrl+a"]);
    app.wait(Duration::from_millis(100)).unwrap();
    // A code block's own background would hide boxes drawn under the
    // blocks: each textblock draws its own under its text.
    for text in ["buy milk", "let x"] {
        let (text_box, boxes) = selection_boxes(&app, text);
        assert_eq!(boxes.len(), 1, "one selection box under {text}");
        let b = boxes[0];
        // From the text's start (after a task's checkbox, inside a code
        // block's padding), on its line, covering its characters.
        assert_eq!(b.origin, text_box.origin, "{text}");
        assert_eq!(b.size.height, text_box.size.height, "{text}");
        assert!(b.size.width > px(0.0), "{text}");
    }
}

#[derive(Clone, PartialEq, Props)]
struct InlineImageProps {
    session: Option<EditorSession>,
}

/// An editor, a press that types at the start of the document, and a
/// press that shows how far apart the session puts the caret before and
/// after its inline image, and the position it finds just after the
/// image.
#[component]
fn InlineImage(props: InlineImageProps) -> impl IntoElement {
    let session = props.session.clone().expect("a session");
    let shown = signal(String::new());
    let (asked, typed) = (session.clone(), session.clone());
    view()
        .child(
            view()
                .test_id("editor")
                .w(px(600.0))
                .h(px(200.0))
                .child(rich_editor().editor(session)),
        )
        .child(
            view()
                .on_press(move || {
                    let mut tr = typed.state().tr();
                    tr.insert_text("x", Some(1), Some(1));
                    typed.dispatch(tr).unwrap();
                })
                .child(text("Type")),
        )
        .child(
            view()
                .on_press(move || {
                    let mut image = 0;
                    asked.state().doc().descendants(&mut |n, pos, _, _| {
                        if n.ty().name() == "image" {
                            image = pos;
                        }
                        true
                    });
                    let x = |pos| asked.coords_at_pos(pos, 1).map_or(-1.0, |b| b.origin.x.0);
                    let back = asked.coords_at_pos(image + 1, 1).and_then(|b| {
                        asked.pos_at_coords(b.origin + nsh_core::geometry::point(px(1.0), px(1.0)))
                    });
                    // The image's own box: where the caret before it is,
                    // as wide as the image.
                    let rect = asked
                        .node_rect(image)
                        .map(|b| ((b.origin.x.0 - x(image)).round(), b.size.width.0.round()));
                    shown.set(format!(
                        "Image {image} gap {} {:?} rect {:?}",
                        (x(image + 1) - x(image)).round(),
                        back.map(|p| p - image),
                        rect
                    ));
                })
                .child(text("Measure")),
        )
        .child(text(move || shown.get()))
        .child(text("Ready"))
}

/// An app over `doc`, with the editor and the presses of `InlineImage`.
fn inline_image_app(doc: serde_json::Value) -> Headless {
    let schema = feature_schema();
    let plugins = starter::plugins(&schema);
    let doc = schema.node_from_json(&doc).unwrap();
    let state =
        EditorState::create(EditorStateConfig::new(schema).doc(doc).plugins(plugins)).unwrap();
    let session = EditorSession::new(state, NodeViews::new());
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<InlineImage>(move || {
            InlineImageProps {
                session: Some(session.clone()),
            }
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    app
}

fn image_80() -> serde_json::Value {
    json!({"type": "image", "attrs": {"src": "data:image/png;base64,", "width": 80, "height": 16}})
}

/// The caret on either side of an inline image is as far apart as the
/// image is wide: the image's attachment character stands for its view,
/// not for a character of the font.
#[test]
fn the_caret_steps_over_an_inline_images_width() {
    // `ab` is 1..3, the image 3..4, `cd` 4..6.
    let mut app = inline_image_app(
        json!({"type": "doc", "content": [{"type": "paragraph", "content": [
            {"type": "text", "text": "ab"},
            image_80(),
            {"type": "text", "text": "cd"},
        ]}]}),
    );
    app.press("text:Measure").unwrap();
    // 80 apart, and a point just after the image is after it.
    see(&mut app, "Image 3 gap 80 Some(1) rect Some((0.0, 80.0))");
    // Typing before it in its block moves it within the block.
    app.press("text:Type").unwrap();
    app.press("text:Measure").unwrap();
    see(&mut app, "Image 4 gap 80 Some(1) rect Some((0.0, 80.0))");
}

/// An edit in an earlier block moves an inline image's position; the
/// caret still steps over its width.
#[test]
fn the_caret_steps_over_an_inline_image_moved_by_an_edit_above() {
    let mut app = inline_image_app(json!({"type": "doc", "content": [
        {"type": "paragraph", "content": [{"type": "text", "text": "xy"}]},
        {"type": "paragraph", "content": [
            {"type": "text", "text": "ab"},
            image_80(),
            {"type": "text", "text": "cd"},
        ]},
    ]}));
    app.press("text:Measure").unwrap();
    see(&mut app, "Image 7 gap 80 Some(1) rect Some((0.0, 80.0))");
    app.press("text:Type").unwrap();
    app.press("text:Measure").unwrap();
    see(&mut app, "Image 8 gap 80 Some(1) rect Some((0.0, 80.0))");
}

/// A built-in inline image, which draws no selected state, is stepped
/// over as one position: an arrow stops only on an atom a node view
/// draws, whose `selected` shows it is selected.
#[test]
fn an_arrow_steps_over_a_built_in_inline_image() {
    // `a` is 1..2, the image 2..3, `b` 3..4.
    let doc = json!({"type": "doc", "content": [{"type": "paragraph", "content": [
        {"type": "text", "text": "a"},
        image_80(),
        {"type": "text", "text": "b"},
    ]}]});
    let mut app = start(doc);
    focus_start(&mut app);
    keys(&mut app, &["right", "right"]);
    see(&mut app, "Sel 3-3");
    keys(&mut app, &["left"]);
    see(&mut app, "Sel 2-2");
}

/// An 80-point view decoration at the start of the line, before `abcd`
/// (1..5): what a plugin draws in a line with no position of its own.
struct Spacer;

impl nsh_base::rich_editor::state::PluginSpec for Spacer {
    fn decorations(
        &self,
        state: &EditorState,
    ) -> Option<nsh_base::rich_editor::state::DecorationSet> {
        let spec = [("key".to_owned(), json!("spacer"))].into_iter().collect();
        let spacer = nsh_base::rich_editor::state::Decoration::view(1, -1, |_| {
            view().w(px(80.0)).h(px(16.0))
        })
        .with_spec(spec);
        Some(nsh_base::rich_editor::state::DecorationSet::create(
            state.doc(),
            vec![spacer],
        ))
    }
}

#[derive(Clone, PartialEq, Props)]
struct WidgetLineProps {
    session: Option<EditorSession>,
}

/// An editor and a press that shows where the caret after the spacer is
/// and the position at a point just past the spacer.
#[component]
fn WidgetLine(props: WidgetLineProps) -> impl IntoElement {
    let session = props.session.clone().expect("a session");
    let shown = signal(String::new());
    let asked = session.clone();
    view()
        .child(
            view()
                .test_id("editor")
                .w(px(600.0))
                .h(px(200.0))
                .child(rich_editor().editor(session)),
        )
        .child(
            view()
                .on_press(move || {
                    let Some(after) = asked.coords_at_pos(1, 1).map(|b| b.origin) else {
                        return;
                    };
                    let past =
                        asked.pos_at_coords(after + nsh_core::geometry::point(px(1.0), px(1.0)));
                    shown.set(format!(
                        "Spacer ends at {} past {:?}",
                        after.x.0.round(),
                        past
                    ));
                })
                .child(text("Measure")),
        )
        .child(text(move || shown.get()))
        .child(text("Ready"))
}

/// A view decoration is as wide as its view where the caret and presses
/// are placed, as an inline image is: the caret after it is past its
/// width, and a point just past it is the position after it.
#[test]
fn the_caret_steps_over_a_view_decorations_width() {
    let schema = feature_schema();
    let mut plugins = starter::plugins(&schema);
    plugins.push(Arc::new(Spacer));
    let doc = schema
        .node_from_json(
            &json!({"type": "doc", "content": [{"type": "paragraph", "content": [
                {"type": "text", "text": "abcd"},
            ]}]}),
        )
        .unwrap();
    let state =
        EditorState::create(EditorStateConfig::new(schema).doc(doc).plugins(plugins)).unwrap();
    let session = EditorSession::new(state, NodeViews::new());
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<WidgetLine>(move || {
            WidgetLineProps {
                session: Some(session.clone()),
            }
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    app.press("text:Measure").unwrap();
    see(&mut app, "Spacer ends at 80 past Some(1)");
}

static CHIPS_MADE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A chip at the end of the first paragraph, handed out anew for every
/// state: what a plugin that computes its decorations does.
struct Chip;

impl nsh_base::rich_editor::state::PluginSpec for Chip {
    fn decorations(
        &self,
        state: &EditorState,
    ) -> Option<nsh_base::rich_editor::state::DecorationSet> {
        use nsh_base::rich_editor::state::{Decoration, DecorationSet};
        let end = state.doc().child(0).content().size() + 1;
        let chip = Decoration::view(end, 1, |cx| {
            CHIPS_MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let (session, get_pos) = (cx.session.clone(), cx.get_pos());
            view()
                .on_press(move || {
                    let mut tr = session.state().tr();
                    tr.insert_text("!", get_pos(), None);
                    session.dispatch(tr).unwrap();
                })
                .child(text("3 references"))
        })
        .with_spec([("key".to_owned(), json!("references"))].into());
        Some(DecorationSet::create(state.doc(), vec![chip]))
    }
}

/// A view decoration shows what its function renders, keeps it while its
/// `key` is the same, and acts on the document where it is now.
#[test]
fn a_view_decoration_is_kept_and_follows_its_place() {
    let schema = feature_schema();
    let mut plugins = starter::plugins(&schema);
    plugins.push(Arc::new(Chip));
    let doc = schema
        .node_from_json(
            &json!({"type": "doc", "content": [{"type": "paragraph", "content": [
                {"type": "text", "text": "abcd"},
            ]}]}),
        )
        .unwrap();
    let state =
        EditorState::create(EditorStateConfig::new(schema).doc(doc).plugins(plugins)).unwrap();
    let session = EditorSession::new(state, NodeViews::new());
    let shown = session.clone();
    let config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<WidgetLine>(move || {
            WidgetLineProps {
                session: Some(shown.clone()),
            }
        }))
    };
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:3 references").unwrap();
    app.press("text:3 references").unwrap();
    app.wait_for("text:/abcd!/").unwrap();
    app.press("text:3 references").unwrap();
    app.wait_for("text:/abcd!!/").unwrap();
    assert_eq!(session.state().doc().child(0).text_content(), "abcd!!");
    // An edit before it keeps it too.
    let mut tr = session.state().tr();
    tr.insert_text("Go ", Some(1), Some(1));
    session.dispatch(tr).unwrap();
    app.wait_for("text:/Go abcd!!/").unwrap();
    app.press("text:3 references").unwrap();
    app.wait_for("text:/Go abcd!!!/").unwrap();
    assert_eq!(CHIPS_MADE.load(std::sync::atomic::Ordering::Relaxed), 1);
}

#[derive(Clone, PartialEq, Props)]
struct SelectedBlockProps {
    session: Option<EditorSession>,
    /// The editor's height.
    height: f32,
    /// Where the `picture` starts.
    at: usize,
}

/// An editor with a bubble menu, a press that selects the block
/// `picture` (a node selection) and scrolls it into view, and a press
/// that shows whether the session's selection box is the picture's box.
#[component]
fn SelectedBlock(props: SelectedBlockProps) -> impl IntoElement {
    let session = props.session.clone().expect("a session");
    let shown = signal(String::new());
    let (select, asked) = (session.clone(), session.clone());
    let at = props.at;
    view()
        .child(
            view()
                .test_id("editor")
                .w(px(600.0))
                .h(px(props.height))
                .child(
                    rich_editor()
                        .editor(session)
                        .size_full()
                        .bubble_menu(view().test_id("bubble").w(px(60.0)).h(px(20.0))),
                ),
        )
        .child(
            view()
                .on_press(move || {
                    let mut tr = select.state().tr();
                    tr.set_selection(NodeSelection::create(tr.doc(), at));
                    tr.scroll_into_view();
                    select.dispatch(tr).unwrap();
                })
                .child(text("Select")),
        )
        .child(
            view()
                .on_press(move || {
                    let node = asked.node_rect(at);
                    shown.set(format!(
                        "Picture {:?} selection is it {}",
                        node.map(|b| (b.size.width.0, b.size.height.0)),
                        node.is_some() && asked.selection_rect() == node
                    ));
                })
                .child(text("Measure")),
        )
        .child(text(move || shown.get()))
        .child(text("Ready"))
}

/// The bounds of the view with test id `id`.
fn bounds_of(app: &Headless, id: &str) -> Bounds<Points> {
    app.screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.test_id.as_deref() == Some(id))
        .unwrap_or_else(|| panic!("no view {id}"))
        .bounds
}

/// A node selection of a block atom has no text and no caret: what is
/// placed by the selection (the session's `selection_rect`, the bubble
/// menu, the native input taking the keys) goes by the node's box, as
/// Tiptap's bubble menu goes by the node's DOM, not to the content's top
/// left corner.
/// An app of `SelectedBlock` over `paragraphs` one-letter paragraphs, a
/// 600 by 40 `picture` and a paragraph.
fn selected_block_app(paragraphs: usize, height: f32) -> Headless {
    let schema = feature_schema();
    let plugins = starter::plugins(&schema);
    let mut content: Vec<Value> = (0..paragraphs)
        .map(|_| json!({"type": "paragraph", "content": [{"type": "text", "text": "a"}]}))
        .collect();
    content.push(json!({"type": "picture", "attrs": {"width": 200, "height": 40}}));
    content.push(json!({"type": "paragraph", "content": [{"type": "text", "text": "d"}]}));
    let doc = schema
        .node_from_json(&json!({"type": "doc", "content": content}))
        .unwrap();
    let state =
        EditorState::create(EditorStateConfig::new(schema).doc(doc).plugins(plugins)).unwrap();
    let session = EditorSession::new(state, NodeViews::new());
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<SelectedBlock>(
            move || SelectedBlockProps {
                session: Some(session.clone()),
                height,
                at: paragraphs * 3,
            },
        ))
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    app
}

/// The view of the selected `picture`: as wide as the content, as high
/// as the image.
fn picture_bounds(app: &Headless) -> Bounds<Points> {
    app.screen()
        .layout_nodes()
        .into_iter()
        .find(|n| {
            n.text.is_none()
                && n.test_id.is_none()
                && n.bounds.size == Size::new(px(600.0), px(40.0))
        })
        .expect("the picture's view")
        .bounds
}

#[test]
fn a_selected_block_atom_places_the_bubble_menu_and_the_input_at_its_box() {
    // Three paragraphs are 0..9, the picture 9..10.
    let mut app = selected_block_app(3, 400.0);
    app.press("text:Select").unwrap();
    app.wait(Duration::from_millis(100)).unwrap();
    app.press("text:Measure").unwrap();
    // A block's box: as wide as the content, as high as the image.
    see(&mut app, "Picture Some((600.0, 40.0)) selection is it true");

    let editor = bounds_of(&app, "editor");
    let picture = picture_bounds(&app);
    assert!(
        picture.origin.y > editor.origin.y,
        "the picture is below the text"
    );
    // Above the picture by the default offset (8), centred on it.
    let bubble = bounds_of(&app, "bubble");
    assert_eq!(
        bubble.origin.y + bubble.size.height + px(8.0),
        picture.origin.y
    );
    assert_eq!(
        bubble.origin.x + bubble.size.width / 2.0,
        picture.origin.x + picture.size.width / 2.0
    );
    // The native input is on the picture, not at the editor's top, where
    // a browser would scroll the page as it focuses it.
    let input = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.kind == nsh_core::ViewKind::Input)
        .expect("the editor's input")
        .bounds;
    assert!(
        input.origin.y >= picture.origin.y
            && input.origin.y <= picture.origin.y + picture.size.height,
        "the input at {:?}, the picture at {:?}",
        input.origin,
        picture
    );
}

/// Selecting a block atom out of view scrolls it into view whole, as
/// ProseMirror scrolls a node selection's DOM node: it has no caret to
/// scroll to.
#[test]
fn a_selected_block_atom_out_of_view_is_scrolled_into_view() {
    let mut app = selected_block_app(30, 120.0);
    let editor = bounds_of(&app, "editor");
    assert!(picture_bounds(&app).origin.y > editor.origin.y + editor.size.height);
    app.press("text:Select").unwrap();
    app.wait(Duration::from_millis(200)).unwrap();
    let picture = picture_bounds(&app);
    assert!(
        picture.origin.y >= editor.origin.y
            && picture.origin.y + picture.size.height <= editor.origin.y + editor.size.height,
        "the picture at {picture:?}, the editor at {editor:?}"
    );
}

#[test]
fn range_selection_boxes_update_only_overlapped_blocks_and_clear_on_collapse() {
    let mut app = start(paragraphs(&["alpha", "bravo", "charlie"]));
    focus_start(&mut app);
    keys(&mut app, &["shift+down"]);
    app.wait(Duration::from_millis(50)).unwrap();
    assert_eq!(selection_boxes(&app, "alpha").1.len(), 1);
    assert!(selection_boxes(&app, "charlie").1.is_empty());

    keys(&mut app, &["ctrl+a"]);
    app.wait(Duration::from_millis(50)).unwrap();
    for text in ["alpha", "bravo", "charlie"] {
        let (_, boxes) = selection_boxes(&app, text);
        assert_eq!(boxes.len(), 1, "selected box under {text}");
    }

    keys(&mut app, &["left"]);
    app.wait(Duration::from_millis(50)).unwrap();
    for text in ["alpha", "bravo", "charlie"] {
        let (_, boxes) = selection_boxes(&app, text);
        assert!(boxes.is_empty(), "cleared box under {text}");
    }
}

#[derive(Clone, PartialEq, Props)]
struct PaddedMarksProps {
    session: Option<EditorSession>,
}

#[component]
fn PaddedMarks(props: PaddedMarksProps) -> impl IntoElement {
    let session = props.session.clone().expect("a session");
    let shown = signal(String::new());
    let asked = session.clone();
    let select = session.clone();
    view()
        .child(view().test_id("editor").w(px(600.0)).h(px(200.0)).child(
            rich_editor().editor(session).size_full().classes({
                let mut classes = nsh_base::rich_editor::view::RichEditorClasses::default();
                classes.marks = Some(std::collections::BTreeMap::from([(
                    "code".to_owned(),
                    "font-mono px-1.5".to_owned(),
                )]));
                classes
            }),
        ))
        .child(
            view()
                .on_press(move || {
                    let p1_start = 24usize;
                    let mut tr = select.state().tr();
                    tr.set_selection(nsh_base::rich_editor::state::TextSelection::create(
                        tr.doc(),
                        p1_start + 15,
                        Some(p1_start + 19),
                    ));
                    select.dispatch(tr).unwrap();
                })
                .child(text("Select")),
        )
        .child(
            view()
                .on_press(move || {
                    // P0: "Code mark: plain text" (start = 1)
                    // P1: "Code mark: " (1..12) + code("foo", 12..15) + " bold" (15..20)
                    // Doc offset of P1: 1 + 21 + 2 = 24
                    let p0_end_prefix = asked
                        .coords_at_pos(1 + 10, 1)
                        .map_or(-1.0, |b| b.origin.x.0);
                    let p1_start = 24usize;
                    let p1_end_prefix = asked
                        .coords_at_pos(p1_start + 10, 1)
                        .map_or(-1.0, |b| b.origin.x.0);
                    let bold_from = p1_start + 15;
                    let bold_to = p1_start + 19;
                    let bold_x0 = asked
                        .coords_at_pos(bold_from, 1)
                        .map_or(-1.0, |b| b.origin.x.0);
                    let bold_x1 = asked
                        .coords_at_pos(bold_to, 1)
                        .map_or(-1.0, |b| b.origin.x.0);
                    let sel = asked.selection_rect().unwrap_or_default();
                    let hit_after = asked.coords_at_pos(bold_from, 1).and_then(|b| {
                        asked.pos_at_coords(
                            b.origin + nsh_core::geometry::point(px(1.0), b.size.height * 0.5),
                        )
                    });
                    // Check there are no duplicate zero-advance steps across P1.
                    let mut dup = false;
                    for i in 0..19 {
                        let a = asked
                            .coords_at_pos(p1_start + i, 1)
                            .map_or(-1.0, |b| b.origin.x.0);
                        let b = asked
                            .coords_at_pos(p1_start + i + 1, 1)
                            .map_or(-1.0, |b| b.origin.x.0);
                        if (b - a).abs() < 0.01 {
                            dup = true;
                        }
                    }
                    shown.set(format!(
                        "prefix_eq={} dup={} hit={} sel_x_eq={} sel_w_eq={}",
                        (p0_end_prefix - p1_end_prefix).abs() < 0.01,
                        dup,
                        hit_after == Some(bold_from),
                        (sel.origin.x.0 - bold_x0).abs() < 0.01,
                        (sel.size.width.0 - (bold_x1 - bold_x0)).abs() < 0.01,
                    ));
                })
                .child(text("Measure")),
        )
        .child(text(move || shown.get()))
        .child(text("Ready"))
}

/// Horizontal padding on inline marks injects synthetic spacer attachments in
/// `AttributedText`. Document positions, caret coordinates, hit tests and
/// selection boxes after a padded mark must remain aligned without offset
/// drift or prefix stretching.
#[test]
fn padded_inline_marks_keep_caret_selection_and_hits_aligned() {
    let schema = feature_schema();
    let plugins = starter::plugins(&schema);
    let doc = schema
        .node_from_json(&json!({"type": "doc", "content": [
            {"type": "paragraph", "content": [
                {"type": "text", "text": "Code mark: plain text"}
            ]},
            {"type": "paragraph", "content": [
                {"type": "text", "text": "Code mark: "},
                {"type": "text", "text": "foo", "marks": [{"type": "code"}]},
                {"type": "text", "text": " bold"},
            ]},
        ]}))
        .unwrap();
    let state =
        EditorState::create(EditorStateConfig::new(schema).doc(doc).plugins(plugins)).unwrap();
    let session = EditorSession::new(state, NodeViews::new());
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<PaddedMarks>(move || {
            PaddedMarksProps {
                session: Some(session.clone()),
            }
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.apple_keyboard = false;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    app.press("text:Select").unwrap();
    app.press("text:Measure").unwrap();
    see(
        &mut app,
        "prefix_eq=true dup=false hit=true sel_x_eq=true sel_w_eq=true",
    );
}

#[test]
fn auto_focus_configures_the_caret_sink_input_on_mount() {
    #[component]
    fn AutoFocusedRich() -> impl IntoElement {
        let schema = starter::schema();
        let plugins = starter::plugins(&schema);
        let doc = schema
            .node_from_json(&json!({"type": "doc", "content": [{"type": "paragraph"}]}))
            .unwrap();
        let state =
            EditorState::create(EditorStateConfig::new(schema).doc(doc).plugins(plugins)).unwrap();
        let session = EditorSession::new(state, NodeViews::new());
        let shown = signal(String::new());
        let focused = signal(0u32);
        let read = {
            let session = session.clone();
            move || doc_text(session.state().doc())
        };
        view()
            .w(px(400.0))
            .h(px(200.0))
            .child(
                rich_editor()
                    .editor(session)
                    .auto_focus(true)
                    .on_focus(move || focused.update(|n| *n += 1))
                    .on_change(move |_: &_| shown.set(read()))
                    .size_full(),
            )
            .child(text(move || format!("Focused {}", focused.get())))
            .child(text(move || format!("Text {:?}", shown.get())))
    }

    let mut config = EngineConfig {
        viewport: Size::new(px(400.0), px(250.0)),
        clock: nsh_engine::Clock::manual(std::time::SystemTime::now()),
        ..EngineConfig::new(nsh_testing::windowed_root::<AutoFocusedRich>())
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    let auto_focused_inputs = std::sync::Arc::new(std::sync::Mutex::new(0usize));
    let seen = auto_focused_inputs.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let nsh_core::MountItem::Input { config, .. } = item
                && config.auto_focus
            {
                *seen.lock().unwrap() += 1;
            }
        }
    });
    app.first_render().unwrap();
    assert_eq!(
        *auto_focused_inputs.lock().unwrap(),
        1,
        "autoFocus should configure RichEditor's caret sink input on first mount"
    );
    app.press_key("a").unwrap();
    see(&mut app, "Text \"a\"");
    see(&mut app, "Focused 1");
}

/// A paragraph as a node view: a bullet, then its content in the slot.
struct Bulleted;

impl NodeView for Bulleted {
    fn create(&self, cx: &NodeViewCx, _node: &Node) -> AnyElement {
        view()
            .flex_row()
            .child(text("•").w(px(20.0)))
            .child(view().flex_1().children(cx.take_content()))
            .into_element()
    }

    fn editable_content_slot(&self) -> bool {
        true
    }
}

/// A paragraph as a node view with a part above its content, 40 points
/// tall while the paragraph starts with `!`. The content's box is the
/// slot's parent: the part growing moves that box, not the slot in it.
struct Headed;

impl NodeView for Headed {
    fn create(&self, cx: &NodeViewCx, _node: &Node) -> AnyElement {
        let node = cx.node();
        view()
            .child(dynamic(move || {
                let tall = node.get().text_content().starts_with('!');
                view().h(px(if tall { 40.0 } else { 0.0 })).into_element()
            }))
            .child(view().children(cx.take_content()))
            .into_element()
    }

    fn update(&self, _node: &Node, _decorations: &[Decoration]) -> bool {
        true
    }

    fn editable_content_slot(&self) -> bool {
        true
    }
}

/// An editor of paragraphs `texts` that `paragraph` renders, focused,
/// the caret at its end.
fn start_viewed(texts: &[&str], paragraph: Arc<dyn NodeView>) -> (Headless, EditorSession) {
    let schema = schema();
    let doc = schema.node_from_json(&paragraphs(texts)).unwrap();
    let state = EditorState::create(
        EditorStateConfig::new(schema.clone())
            .doc(doc)
            .plugins(starter::plugins(&schema)),
    )
    .unwrap();
    let session = EditorSession::new(state, NodeViews::new().with("paragraph", paragraph));
    let mounted = session.clone();
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Harness>(move || {
            HarnessProps {
                session: Some(mounted.clone()),
            }
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    app.type_text("id:editor", "").unwrap();
    keys(&mut app, &["ctrl+end"]);
    (app, session)
}

/// How far the sink's bottom is from text `t`'s (the sink sits on the
/// caret's line), and the top of `t`.
pub(super) fn sink_off(app: &Headless, t: &str) -> (f32, Points) {
    use nsh_core::ViewKind;

    let nodes = app.screen().layout_nodes();
    let text = nodes
        .iter()
        .find(|n| n.text.as_ref().is_some_and(|x| x.text.text == t))
        .unwrap_or_else(|| panic!("no text {t}"))
        .bounds;
    let sink = nodes
        .iter()
        .find(|n| n.kind == ViewKind::Input)
        .expect("the editor's sink")
        .bounds;
    let bottom = |b: Bounds<Points>| b.origin.y + b.size.height;
    ((bottom(sink) - bottom(text)).0.abs(), text.origin.y)
}

/// Blocks before a node view's slot leave: the block moves up, the slot
/// in it does not (its own frame reports nothing), and the caret and the
/// sink go up with it rather than stay where the text was.
#[test]
fn the_caret_follows_a_slot_whose_block_moved() {
    let (mut app, session) = start_viewed(
        &["a", "b", "c", "d", "e", "f", "g", "h"],
        Arc::new(Bulleted),
    );
    see(&mut app, "Sel 23-23");
    let (off, before) = sink_off(&app, "h");
    assert!(off < 2.0, "the sink at the bottom of h's line: {off}");

    // "a" to "e" leave: "h" moves up five lines.
    let state = session.state();
    let mut tr = state.tr();
    tr.delete(0, 15).unwrap();
    session.dispatch(tr).unwrap();
    see(&mut app, "Doc \"f|g|h\"");
    app.wait(Duration::from_millis(100)).unwrap();
    let (off, after) = sink_off(&app, "h");
    assert!(after < before, "h moved up: {before:?} -> {after:?}");
    assert!(off < 2.0, "the sink followed h: {off}");
}

/// The view's part above its slot grows: the slot moves down in the
/// block, its frame in its parent does not change, the block's size does,
/// and the caret and the sink go down with the text.
#[test]
fn the_caret_follows_a_slot_its_view_moved() {
    let (mut app, session) = start_viewed(&["a", "h"], Arc::new(Headed));
    see(&mut app, "Sel 5-5");
    let (off, before) = sink_off(&app, "h");
    assert!(off < 2.0, "the sink at the bottom of h's line: {off}");

    let state = session.state();
    let mut tr = state.tr();
    tr.insert_text("!", Some(4), Some(4));
    session.dispatch(tr).unwrap();
    see(&mut app, "Doc \"a|!h\"");
    app.wait(Duration::from_millis(100)).unwrap();
    let (off, after) = sink_off(&app, "!h");
    assert!(
        after > before + px(30.0),
        "!h went down under the part: {before:?} -> {after:?}"
    );
    assert!(off < 2.0, "the sink followed !h: {off}");
}

#[derive(Clone, PartialEq, Props)]
struct CappedViewedProps {
    session: Option<EditorSession>,
}

#[component]
fn CappedViewed(props: CappedViewedProps) -> impl IntoElement {
    let session = props.session.clone().expect("a session");
    view()
        .w(px(300.0))
        .child(
            view()
                .test_id("capped_viewed")
                .child(rich_editor().editor(session).max_h(px(60.0))),
        )
        .child(text("Ready"))
}

/// When an editable node view's header grows above its slot in a capped
/// viewport, a scroll request waits for the slot's remeasured origin so the
/// caret line scrolls into view instead of settling at the stale pre-growth y.
#[test]
fn scrolled_caret_follows_a_slot_whose_header_grew_past_viewport() {
    let schema = schema();
    let doc = schema
        .node_from_json(&paragraphs(&["a", "b", "c", "h"]))
        .unwrap();
    let state = EditorState::create(
        EditorStateConfig::new(schema.clone())
            .doc(doc)
            .plugins(starter::plugins(&schema)),
    )
    .unwrap();
    let session = EditorSession::new(state, NodeViews::new().with("paragraph", Arc::new(Headed)));
    let mounted = session.clone();
    let mut config = EngineConfig {
        viewport: Size::new(px(400.0), px(300.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<CappedViewed>(move || {
            CappedViewedProps {
                session: Some(mounted.clone()),
            }
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.apple_keyboard = false;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    let editor = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.test_id.as_deref() == Some("capped_viewed"))
        .expect("capped_viewed node")
        .bounds;

    app.type_text("id:capped_viewed", "").unwrap();
    keys(&mut app, &["ctrl+end"]);
    let text_bounds = |app: &Headless, label: &str| {
        app.screen()
            .layout_nodes()
            .into_iter()
            .find(|n| n.text.as_ref().is_some_and(|t| t.text.text == label))
            .map(|n| n.bounds)
    };
    app.wait_until(
        "h visible in capped viewport",
        Duration::from_secs(5),
        |s| {
            s.layout_nodes().into_iter().any(|n| {
                n.text.as_ref().is_some_and(|t| t.text.text == "h")
                    && n.bounds.top() >= editor.top() - px(0.5)
                    && n.bounds.bottom() <= editor.bottom() + px(0.5)
            })
        },
    )
    .expect("h scrolled into view");
    let before_h = text_bounds(&app, "h").expect("h bounds");
    assert!(before_h.bottom() <= editor.bottom() + px(0.5));

    // Insert '!' at the start of paragraph "h" with a scroll request: Headed's
    // 40pt header grows above the slot and pushes "!h" below the 60pt viewport.
    {
        let st = session.state();
        let h_start = st.doc().content().size() - 2;
        let mut tr = st.tr();
        tr.insert_text("!", Some(h_start), Some(h_start));
        tr.scroll_into_view();
        session.dispatch(tr).unwrap();
    }

    app.wait_until(
        "!h scrolled back into viewport",
        Duration::from_secs(5),
        |s| {
            s.layout_nodes().into_iter().any(|n| {
                n.text.as_ref().is_some_and(|t| t.text.text == "!h")
                    && n.bounds.top() >= editor.top() - px(0.5)
                    && n.bounds.bottom() <= editor.bottom() + px(0.5)
            })
        },
    )
    .expect("!h must scroll into capped viewport after slot header grows");
    let after_h = text_bounds(&app, "!h").expect("!h bounds");
    assert!(
        after_h.top() >= editor.top() - px(0.5) && after_h.bottom() <= editor.bottom() + px(0.5),
        "!h outside capped viewport: {after_h:?} vs {editor:?}"
    );
    app.wait(Duration::from_millis(50)).unwrap();
    let (off, _) = sink_off(&app, "!h");
    assert!(off < 2.0, "the sink followed !h: {off}");
}

/// A custom node view whose header keeps resizing on every layout keeps its
/// editable slot's origin measurement continuously in flight. Caret scrolling
/// must bound the wait to one extra display frame instead of stalling
/// indefinitely.
#[test]
fn continuous_slot_measure_does_not_stall_caret_scrolling() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct OscillatingSlot {
        active: Arc<AtomicBool>,
        flips: Arc<AtomicUsize>,
    }

    impl NodeView for OscillatingSlot {
        fn create(&self, cx: &NodeViewCx, node: &Node) -> AnyElement {
            let content = cx.take_content().expect("editable content slot");
            if node.text_content() != "osc" {
                return view().child(content).into_element();
            }
            let tall = signal(false);
            let active = self.active.clone();
            let flips = self.flips.clone();
            view()
                .flex_col()
                .on_layout(move |_: &Bounds<Points>| {
                    if active.load(Ordering::Relaxed) {
                        flips.fetch_add(1, Ordering::Relaxed);
                        tall.set(!tall.get_untracked());
                    }
                })
                .child(view().h(move || px(if tall.get() { 16.0 } else { 10.0 })))
                .child(content)
                .into_element()
        }

        fn editable_content_slot(&self) -> bool {
            true
        }
    }

    let active = Arc::new(AtomicBool::new(true));
    let flips = Arc::new(AtomicUsize::new(0));
    let schema = schema();
    let doc = schema
        .node_from_json(&paragraphs(&[
            "p0", "p1", "p2", "p3", "p4", "p5", "target", "osc",
        ]))
        .unwrap();
    let state = EditorState::create(
        EditorStateConfig::new(schema.clone())
            .doc(doc)
            .plugins(starter::plugins(&schema)),
    )
    .unwrap();
    let session = EditorSession::new(
        state,
        NodeViews::new().with(
            "paragraph",
            Arc::new(OscillatingSlot {
                active: active.clone(),
                flips: flips.clone(),
            }),
        ),
    );
    let mounted = session.clone();
    let mut config = EngineConfig {
        viewport: Size::new(px(400.0), px(300.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<CappedViewed>(move || {
            CappedViewedProps {
                session: Some(mounted.clone()),
            }
        }))
    };
    config.environment.os = Os::Linux;
    config.environment.apple_keyboard = false;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    let editor = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.test_id.as_deref() == Some("capped_viewed"))
        .expect("capped_viewed node")
        .bounds;

    // Wait until the oscillating node view is actively re-triggering layout
    // and slot measurements.
    app.wait_until("oscillating slot active", Duration::from_secs(5), |_| {
        flips.load(Ordering::Relaxed) >= 3
    })
    .expect("oscillating slot did not start");

    // Request scroll_into_view on the last paragraph while the oscillating
    // slot keeps re-measuring continuously.
    let flips_before = flips.load(Ordering::Relaxed);
    {
        let st = session.state();
        // Inside paragraph 6 ("target"), just before the oscillating "osc" block.
        let mut target_pos = 0;
        for i in 0..6 {
            target_pos += st.doc().child(i).node_size();
        }
        target_pos += 1;
        let mut tr = st.tr();
        let rp = tr.doc().resolve(target_pos).unwrap();
        tr.set_selection(nsh_base::rich_editor::state::Selection::near(&rp, 1));
        tr.scroll_into_view();
        session.dispatch(tr).unwrap();
    }

    app.wait_until(
        "target scrolled into capped viewport despite continuous slot measure",
        Duration::from_secs(5),
        |s| {
            s.layout_nodes().into_iter().any(|n| {
                n.text.as_ref().is_some_and(|t| t.text.text == "target")
                    && n.bounds.top() >= editor.top() - px(0.5)
                    && n.bounds.bottom() <= editor.bottom() + px(0.5)
            })
        },
    )
    .unwrap_or_else(|err| {
        let target_b = app
            .screen()
            .layout_nodes()
            .into_iter()
            .find(|n| n.text.as_ref().is_some_and(|t| t.text.text == "target"))
            .map(|n| n.bounds);
        panic!(
            "caret scroll stalled: err={err}, editor={editor:?}, target={target_b:?}, flips_before={flips_before}, flips_now={}",
            flips.load(Ordering::Relaxed)
        );
    });
    assert!(
        flips.load(Ordering::Relaxed) > flips_before,
        "oscillating slot should still have been measuring during scroll"
    );
    active.store(false, Ordering::Relaxed);
}

#[test]
fn replacement_decorations_conceal_and_substitute_rendered_text() {
    use nsh_base::rich_editor::state::{Decoration, DecorationSet, EditorState, PluginSpec};

    struct SyntaxMask;

    impl PluginSpec for SyntaxMask {
        fn decorations(&self, state: &EditorState) -> Option<DecorationSet> {
            // Paragraph text "- **hi**" sits at positions 1..9.
            Some(DecorationSet::create(
                state.doc(),
                vec![
                    Decoration::replace_char(1, '•'),
                    Decoration::conceal(3, 5),
                    Decoration::conceal(7, 9),
                ],
            ))
        }
    }

    let schema = starter::schema();
    let doc = schema
        .node_from_json(&json!({"type": "doc", "content": [
            {"type": "paragraph", "content": [{"type": "text", "text": "- **hi**"}]}
        ]}))
        .unwrap();
    let state = EditorState::create(
        EditorStateConfig::new(schema)
            .doc(doc)
            .plugins(vec![Arc::new(SyntaxMask)]),
    )
    .unwrap();
    let session = EditorSession::new(state, NodeViews::new());
    let held = session.clone();
    let mut app = start_session(move || held.clone(), Os::Linux, false, Idiom::Desktop);
    app.wait_for("text:• hi").unwrap();
    assert!(!app.shows("**"), "concealed markdown syntax stays hidden");
    assert_eq!(doc_text(session.state().doc()), "- **hi**");

    // Clicking on the visible text maps back into source document coordinates
    // past the replaced bullet and concealed opening syntax.
    let bounds = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.text.as_ref().is_some_and(|t| t.text.text == "• hi"))
        .expect("rendered paragraph")
        .bounds;
    app.press_at(
        "text:• hi",
        Point::new(bounds.size.width - px(1.0), px(4.0)),
    )
    .unwrap();
    app.type_text("id:editor", "!").unwrap();
    assert_eq!(doc_text(session.state().doc()), "- **hi**!");
}

/// A decoration's `style` applies as its `class` does, on inline content and
/// on a node, and over the class where both set a property. A style that
/// changes is drawn again.
#[test]
fn a_decorations_style_applies_over_its_class() {
    use nsh_base::rich_editor::state::{Decoration, DecorationSet, EditorState, PluginSpec};
    use nsh_core::Color;

    struct Look;

    impl PluginSpec for Look {
        fn decorations(&self, state: &EditorState) -> Option<DecorationSet> {
            let attrs = |list: &[(&str, &str)]| {
                list.iter()
                    .map(|(name, value)| ((*name).to_owned(), json!(value)))
                    .collect::<std::collections::BTreeMap<String, Value>>()
            };
            // The size of the styled word says how long the last block is.
            let last = state.doc().child(3).content().size();
            let styled = format!("color: #ff0000; font-size: {}px", 20 + last);
            Some(DecorationSet::create(
                state.doc(),
                vec![
                    Decoration::inline(1, 7, attrs(&[("style", &styled)])),
                    Decoration::inline(
                        7,
                        11,
                        attrs(&[
                            ("class", "text-[length:30px] text-[#0000ff]"),
                            ("style", "COLOR: #ff0000 !important; nope: 1; opacity"),
                        ]),
                    ),
                    Decoration::inline(11, 15, attrs(&[("style", "font-weight: 700")])),
                    Decoration::node(16, 22, attrs(&[("class", "text-[length:30px]")])),
                    Decoration::node(
                        22,
                        28,
                        attrs(&[
                            ("class", "text-[length:20px]"),
                            ("style", "font-size: 30px"),
                        ]),
                    ),
                ],
            ))
        }
    }

    let schema = starter::schema();
    let paragraph =
        |t: &str| json!({"type": "paragraph", "content": [{"type": "text", "text": t}]});
    let doc = schema
        .node_from_json(&json!({"type": "doc", "content": [
            {"type": "paragraph", "content": [
                {"type": "text", "text": "styledboth"},
                {"type": "text", "text": "bold", "marks": [{"type": "italic"}]},
            ]},
            paragraph("one1"),
            paragraph("two2"),
            paragraph("end4"),
        ]}))
        .unwrap();
    let state = EditorState::create(
        EditorStateConfig::new(schema)
            .doc(doc)
            .plugins(vec![Arc::new(Look)]),
    )
    .unwrap();
    let session = EditorSession::new(state, NodeViews::new());
    let held = session.clone();
    let mut app = start_session(move || held.clone(), Os::Linux, false, Idiom::Desktop);
    app.wait_for("text:styledbothbold").unwrap();
    let span = |app: &Headless, t: &str| {
        let selector = format!("id:editor >> text:{t}");
        app.screen().span_style(&selector).unwrap()
    };
    let red = Color::parse("#ff0000").unwrap();

    let styled = span(&app, "styled");
    assert_eq!((styled.color, styled.font_size), (red, px(24.0)));
    let both = span(&app, "both");
    assert_eq!((both.color, both.font_size), (red, px(30.0)));
    // Text with a mark, too.
    assert_eq!(span(&app, "bold").font_weight, 700);
    assert_eq!(span(&app, "one1").font_size, px(30.0));
    assert_eq!(span(&app, "two2").font_size, px(30.0));

    let mut tr = session.state().tr();
    tr.insert_text("!", Some(session.state().doc().content().size() - 1), None);
    session.dispatch(tr).unwrap();
    app.wait_for("text:end4!").unwrap();
    assert_eq!(span(&app, "styled").font_size, px(25.0));
}

/// Takes Escape so many times, as a suggestion list does while it shows.
struct TakesEscape(std::sync::atomic::AtomicU32);

impl nsh_base::rich_editor::state::PluginSpec for TakesEscape {
    fn handle_key_down(
        &self,
        _state: &EditorState,
        event: &nsh_base::rich_editor::state::KeyEvent,
        _dispatch: &mut dyn FnMut(nsh_base::rich_editor::state::Transaction),
    ) -> bool {
        use std::sync::atomic::Ordering::Relaxed;
        event.key == "Escape" && self.0.load(Relaxed) > 0 && self.0.fetch_sub(1, Relaxed) > 0
    }
}

/// An editor in an app that binds Escape, Control+S and Control+B.
#[component]
fn EscapePage(props: HarnessProps) -> impl IntoElement {
    let ran = signal(0);
    on_key_with(
        "escape",
        KeyOptions {
            when: nsh_core::keymap::When::Always,
            ..Default::default()
        },
        move |_| ran.update(|n| *n += 1),
    );
    let shortcuts = signal(String::new());
    for (keystroke, name) in [("ctrl+s", 's'), ("ctrl+shift+p", 'p'), ("ctrl+b", 'b')] {
        on_key_with(
            keystroke,
            KeyOptions {
                when: nsh_core::keymap::When::Always,
                ..Default::default()
            },
            move |_| shortcuts.update(|s| s.push(name)),
        );
    }
    let session = props.session.clone().expect("a session");
    let read = session.clone();
    let range = move || {
        let state = read.state();
        let s = state.selection();
        format!("Sel {}-{}", s.from(), s.to())
    };
    let shown = signal(range());
    view()
        .child(
            view().test_id("editor").w(px(600.0)).h(px(400.0)).child(
                rich_editor()
                    .editor(session)
                    .size_full()
                    .on_selection_change(move |_: &_| shown.set(range())),
            ),
        )
        .child(text(move || shown.get()))
        .child(text(move || format!("Ran {}", ran.get())))
        .child(text(move || format!("Shortcuts {}.", shortcuts.get())))
        .child(text("Ready"))
}

fn start_escape_page(taken: Option<u32>) -> Headless {
    let mut app = start_escape::<EscapePage>(taken);
    app.wait_for("text:Ready").unwrap();
    focus_start(&mut app);
    app
}

fn start_escape<C: Component<Props = HarnessProps>>(taken: Option<u32>) -> Headless {
    let props = move || {
        let schema = schema();
        let mut plugins: Vec<nsh_base::rich_editor::state::Plugin> = Vec::new();
        if let Some(times) = taken {
            plugins.push(Arc::new(TakesEscape(times.into())));
        }
        plugins.extend(starter::plugins(&schema));
        let doc = schema.node_from_json(&paragraphs(&["abc"])).unwrap();
        let state =
            EditorState::create(EditorStateConfig::new(schema).doc(doc).plugins(plugins)).unwrap();
        HarnessProps {
            session: Some(EditorSession::new(state, NodeViews::new())),
        }
    };
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<C>(props))
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    Headless::start(config).expect("the engine starts")
}

#[test]
fn escape_the_editor_has_no_use_for_reaches_the_apps_binding() {
    let mut app = start_escape_page(None);
    keys(&mut app, &["escape"]);
    see(&mut app, "Ran 1");
    // A selection collapses, and only that.
    keys(&mut app, &["ctrl+a"]);
    see(&mut app, "Sel 0-5");
    keys(&mut app, &["escape"]);
    see(&mut app, "Sel 4-4");
    see(&mut app, "Ran 1");
    keys(&mut app, &["escape"]);
    see(&mut app, "Ran 2");

    let mut app = start_escape_page(Some(1));
    keys(&mut app, &["escape", "ctrl+a"]);
    see(&mut app, "Sel 0-5");
    see(&mut app, "Ran 0");
}

/// An editor in a dialog of a window of the app's own, over one in the
/// main window with a dialog of its own.
#[component]
fn EscapeDialogPage(props: HarnessProps) -> impl IntoElement {
    let main = signal(0);
    let own = signal(0);
    let session = props.session.clone().expect("a session");
    let other = EditorSession::new(session.state(), NodeViews::new());
    // Brings the page's window to the front of the other, opened last.
    let window = nsh_core::element::desktop::current_window();
    on_key_with(
        "f6",
        KeyOptions {
            scope: nsh_core::element::KeyScope::App,
            when: nsh_core::keymap::When::Always,
            ..Default::default()
        },
        move |_| window.focus(),
    );
    let dialog = |id: &'static str, session: EditorSession, closed: Signal<i32>| {
        nsh_base::dialog()
            .on_cancel(move |_: &_| closed.update(|n| *n += 1))
            .child(
                view()
                    .test_id(id)
                    .w(px(400.0))
                    .h(px(200.0))
                    .child(rich_editor().editor(session).size_full()),
            )
    };
    view().child(dialog("main", session, main)).child(
        nsh_core::element::desktop::window()
            .id("own")
            .content(move || {
                view()
                    .child(dialog("own", other.clone(), own))
                    .child(text(move || {
                        format!("Main {} own {}", main.get(), own.get())
                    }))
            }),
    )
}

#[test]
fn escape_the_editor_has_no_use_for_closes_the_dialog_with_the_focus() {
    for (focused, closed) in [("id:main", "Main 1 own 0"), ("id:own", "Main 0 own 1")] {
        let mut app = start_escape::<EscapeDialogPage>(None);
        app.wait_for(focused).unwrap();
        if focused == "id:main" {
            keys(&mut app, &["f6"]);
        }
        app.type_text(focused, "").unwrap();
        // A selection collapses first.
        keys(&mut app, &["ctrl+a", "escape"]);
        see(&mut app, "Main 0 own 0");
        keys(&mut app, &["escape"]);
        see(&mut app, closed);
    }
}

#[test]
fn a_plugin_takes_escape_before_the_dialog() {
    let mut app = start_escape::<EscapeDialogPage>(Some(1));
    app.wait_for("id:main").unwrap();
    keys(&mut app, &["f6"]);
    app.type_text("id:main", "").unwrap();
    keys(&mut app, &["escape"]);
    see(&mut app, "Main 0 own 0");
    keys(&mut app, &["escape"]);
    see(&mut app, "Main 1 own 0");
}

/// An editor in a dialog that Escape does not close, only asks to.
#[component]
fn KeptDialogPage(props: HarnessProps) -> impl IntoElement {
    let asked = signal(0);
    let session = props.session.clone().expect("a session");
    nsh_base::dialog()
        .close_on_escape(false)
        .on_cancel(move |_: &_| asked.update(|n| *n += 1))
        .child(
            view()
                .test_id("editor")
                .w(px(400.0))
                .h(px(200.0))
                .child(rich_editor().editor(session).size_full()),
        )
        .child(text(move || format!("Asked {}", asked.get())))
}

#[test]
fn escape_in_an_editor_only_asks_a_dialog_it_does_not_close() {
    let mut app = start_escape::<KeptDialogPage>(None);
    app.wait_for("id:editor").unwrap();
    app.type_text("id:editor", "").unwrap();
    keys(&mut app, &["escape", "escape"]);
    // Still up, with what it says in it.
    see(&mut app, "Asked 2");
}

#[test]
fn shortcuts_the_editor_has_no_use_for_reach_the_apps_bindings() {
    let mut app = start_escape_page(None);
    keys(&mut app, &["ctrl+s"]);
    see(&mut app, "Shortcuts s.");
    // With a selection too, which stays.
    keys(&mut app, &["ctrl+a", "ctrl+shift+p"]);
    see(&mut app, "Shortcuts sp.");
    see(&mut app, "Sel 0-5");
    // Bold is the editor's.
    keys(&mut app, &["ctrl+b", "ctrl+s"]);
    see(&mut app, "Shortcuts sps.");
}
