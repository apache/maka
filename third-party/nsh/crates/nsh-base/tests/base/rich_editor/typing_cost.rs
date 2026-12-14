//! What a key costs follows the edit and the blocks in view, not the
//! length of the document (#3950).

use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use nsh_base::rich_editor::state::{
    Decoration, DecorationSet, PluginSpec, PluginState, Transaction,
};

use super::*;

#[derive(Clone, PartialEq, Props)]
struct LeanProps {
    session: Option<EditorSession>,
}

/// An editor alone: no readout of the whole document on each change.
#[component]
fn Lean(props: LeanProps) -> impl IntoElement {
    let session = props.session.clone().expect("a session");
    view()
        .child(
            view()
                .test_id("editor")
                .w(px(600.0))
                .h(px(400.0))
                .child(rich_editor().editor(session).size_full()),
        )
        .child(text("Ready"))
}

/// A document of `n` top-level blocks: headings, paragraphs, lists,
/// quotes and code.
fn long_doc(n: usize) -> Value {
    let t = |s: String| json!([{"type": "text", "text": s}]);
    let content: Vec<Value> = (0..n)
        .map(|i| match i % 5 {
            0 => json!({"type": "heading", "attrs": {"level": 2}, "content": t(format!("Heading {i}"))}),
            1 => json!({"type": "bulletList", "content": [
                {"type": "listItem", "content": [{"type": "paragraph", "content": t(format!("item {i}"))}]},
                {"type": "listItem", "content": [{"type": "paragraph", "content": t(format!("more {i}"))}]},
            ]}),
            2 => json!({"type": "blockquote", "content": [{"type": "paragraph", "content": t(format!("quote {i}"))}]}),
            3 => json!({"type": "codeBlock", "content": t(format!("let x = {i};\nlet y = x;"))}),
            _ => json!({"type": "paragraph", "content": t(format!("Paragraph {i} with some words in it."))}),
        })
        .collect();
    json!({"type": "doc", "content": content})
}

/// An inline decoration on every top-level block, kept in the plugin's
/// state and mapped through edits, like a search highlight's.
struct Marks;

impl PluginSpec for Marks {
    fn init_state(&self, _config: &EditorStateConfig, state: &EditorState) -> Option<PluginState> {
        let attrs: BTreeMap<String, Value> = [("class".to_owned(), json!("bg-yellow-200"))]
            .into_iter()
            .collect();
        let mut decorations = Vec::new();
        let mut pos = 0;
        for i in 0..state.doc().child_count() {
            let size = state.doc().child(i).node_size();
            decorations.push(Decoration::inline(pos, pos + size, attrs.clone()));
            pos += size;
        }
        Some(Arc::new(DecorationSet::create(state.doc(), decorations)))
    }

    fn apply_state(
        &self,
        tr: &Transaction,
        value: &PluginState,
        _old: &EditorState,
        new: &EditorState,
    ) -> PluginState {
        match value.clone().downcast::<DecorationSet>() {
            Ok(set) if tr.doc_changed() => Arc::new(set.map(&tr.mapping, new.doc())),
            Ok(set) => set,
            Err(value) => value,
        }
    }

    fn decorations(&self, state: &EditorState) -> Option<DecorationSet> {
        self.key()
            .get_state::<DecorationSet>(state)
            .map(|set| (*set).clone())
    }
}

fn session_marked(doc: Value) -> EditorSession {
    let schema = schema();
    let mut plugins = markdown(Default::default());
    plugins.extend(starter::plugins(&schema));
    plugins.push(Arc::new(Marks));
    let doc = schema.node_from_json(&doc).unwrap();
    let state =
        EditorState::create(EditorStateConfig::new(schema).doc(doc).plugins(plugins)).unwrap();
    EditorSession::new(state, NodeViews::new())
}

/// The median and p95 of 20 steps `step` takes in an editor over a
/// document of `n` blocks (`marked`: with a decoration on each).
fn step_times(n: usize, marked: bool, mut step: impl FnMut(&mut Headless)) -> (Duration, Duration) {
    let doc = long_doc(n);
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(900.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Lean>(move || LeanProps {
            session: Some(if marked {
                session_marked(doc.clone())
            } else {
                session(doc.clone())
            }),
        }))
    };
    config.environment.os = Os::Linux;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ready").unwrap();
    app.type_text("id:editor", "w").unwrap();
    let mut times: Vec<Duration> = (0..20)
        .map(|_| {
            let at = Instant::now();
            step(&mut app);
            at.elapsed()
        })
        .collect();
    times.sort();
    (times[10], times[18])
}

/// The median and p95 of 20 keys typed at the start of a document of
/// `n` blocks.
fn key_times(n: usize) -> (Duration, Duration) {
    step_times(n, false, |app| app.type_text("id:editor", "x").unwrap())
}

/// Run with `--ignored --nocapture` in release for the numbers.
#[test]
#[ignore = "timing, for #3950"]
fn key_cost_by_document_length() {
    for n in [1_000, 5_000, 26_000] {
        let (p50, p95) = key_times(n);
        eprintln!("blocks {n:>6}: key p50 {p50:?} p95 {p95:?}");
    }
}

/// Run with `--ignored --nocapture` in release for the numbers: a plugin
/// keeps a decoration on every block; typing maps them, moving the caret
/// leaves them as they are.
#[test]
#[ignore = "timing, for #3950"]
fn key_cost_with_a_decoration_on_each_block() {
    for n in [1_000, 5_000, 26_000] {
        let (p50, p95) = step_times(n, true, |app| app.type_text("id:editor", "x").unwrap());
        eprintln!("blocks {n:>6}: type p50 {p50:?} p95 {p95:?}");
        let mut right = true;
        let (p50, p95) = step_times(n, true, |app| {
            app.press_key(if right { "right" } else { "left" }).unwrap();
            right = !right;
        });
        eprintln!("blocks {n:>6}: arrow p50 {p50:?} p95 {p95:?}");
    }
}

/// The caret's view: there is one, and only one.
fn caret_view(app: &Headless) -> nsh_core::NodeId {
    let carets: Vec<_> = app
        .screen()
        .layout_nodes()
        .into_iter()
        .filter(|node| node.test_id.as_deref() == Some("rich-editor-caret"))
        .collect();
    assert_eq!(carets.len(), 1, "one caret");
    carets[0].id
}

/// A key typed or an arrow pressed sends no keymap to the platform and
/// keeps the caret's view, which only moves (#5520): binding Copy again on
/// each move sent the whole key table.
#[test]
fn keys_keep_the_keymap_and_the_caret_view() {
    use std::sync::Mutex;

    use nsh_core::{MountBatch, MountItem};

    let mut app = start(paragraphs(&["Hello world"]));
    app.type_text("id:editor", "").unwrap();
    let seen: Arc<Mutex<Vec<MountItem>>> = Arc::default();
    let log = seen.clone();
    app.observe(move |_: &str, batch: &MountBatch| {
        log.lock().unwrap().extend(batch.items.iter().cloned());
    });
    app.type_text("id:editor", "a").unwrap();
    let caret = caret_view(&app);
    let x = |app: &Headless| {
        app.screen()
            .layout_nodes()
            .into_iter()
            .find(|node| node.id == caret)
            .unwrap()
            .bounds
            .origin
            .x
    };
    seen.lock().unwrap().clear();
    let before = x(&app);
    for ch in ["b", "c", "d"] {
        app.type_text("id:editor", ch).unwrap();
    }
    app.press_key("left").unwrap();
    app.press_key("right").unwrap();
    assert_eq!(caret_view(&app), caret, "the same caret view");
    assert!(x(&app) > before, "the caret moved with the text");
    let items = seen.lock().unwrap();
    let keymaps = items
        .iter()
        .filter(|item| matches!(item, MountItem::Keymap(_)))
        .count();
    let made = items
        .iter()
        .filter(|item| matches!(item, MountItem::Create { id, .. } | MountItem::Delete { id, .. } if *id == caret))
        .count();
    assert_eq!(keymaps, 0, "no keymap sent");
    assert_eq!(made, 0, "the caret view is not made again");

    // Selecting text still binds Copy again: the key stops passing through.
    drop(items);
    app.press_key("shift+left").unwrap();
    let keymaps = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|item| matches!(item, MountItem::Keymap(_)))
        .count();
    assert_eq!(keymaps, 1, "a keymap as the selection fills");
}
