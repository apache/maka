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
