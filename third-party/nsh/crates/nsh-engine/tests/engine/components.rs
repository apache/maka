//! Rust components through the generated JS glue (the tests' own set,
//! `test/ui`): props, events, children, named slots, children placed one by
//! one, and a list of the app's rows; the runtime's modules (`Alert`), the
//! status bar of pages and dialogs and the environment (`env()` paddings
//! and margins of the safe area and the keyboard).

use std::time::Duration;

use crossbeam_channel::Receiver;
use nsh_core::{
    ApproxTextEngine, Command, EventKind, EventPayload, KeyboardAppearance, KeyboardType,
    MountBatch, MountItem, PayloadValue, Points, ROOT_ID, Size, StatusBarStyle, geometry::px,
};
use nsh_engine::{Bundle, Edges, Engine, EngineConfig, Environment};

use crate::ChannelSink;

fn start(app: &str) -> (Engine, Receiver<MountBatch>) {
    start_in(app, Environment::default())
}

/// The app, compiled by nsh and loaded as bytecode.
fn start_in(app: &str, environment: Environment) -> (Engine, Receiver<MountBatch>) {
    start_with(app, environment, None, None)
}

/// [`start_in`] with the capabilities the app declares (JSON, `nsh.json`'s
/// `capabilities` form) and an `nsh.json`.
pub(crate) fn start_with(
    app: &str,
    environment: Environment,
    capabilities: Option<&str>,
    config: Option<&str>,
) -> (Engine, Receiver<MountBatch>) {
    let (tx, rx) = crossbeam_channel::unbounded();
    let engine = Engine::start(
        app_config(app, environment, capabilities, config),
        || ApproxTextEngine,
        ChannelSink(tx),
    )
    .unwrap();
    crate::wait_until(|| !rx.is_empty());
    (engine, rx)
}

/// The engine's configuration of [`start_with`]'s app.
pub(crate) fn app_config(
    app: &str,
    environment: Environment,
    capabilities: Option<&str>,
    config: Option<&str>,
) -> EngineConfig {
    static APPS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "nsh-components-{}-{}",
        std::process::id(),
        APPS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("App.tsx");
    std::fs::write(&entry, app).unwrap();
    if let Some(config) = config {
        std::fs::write(dir.join("nsh.json"), config).unwrap();
    }
    let ui_sets = vec![nsh_base::registry(), crate::test_ui::registry()];
    // `nsh/base` with its submodules (`nsh/base/plot`).
    let described: Vec<nsh_core::element::description::SetDescription> = ui_sets
        .iter()
        .flat_map(nsh_core::element::Registry::sets)
        .map(Into::into)
        .collect();
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry,
        minify: false,
        split: false,
        ui_sets: described.clone(),
        ..Default::default()
    })
    .unwrap();
    let bytecode = nsh_js::compile_bytecode_with(&bundle.code, false, &described).unwrap();
    EngineConfig {
        // SAFETY: compiled just now by this runtime.
        app: nsh_engine::App::Js({
            let app = unsafe { Bundle::bytecode(bytecode) }
                .with_capabilities_json(capabilities)
                .unwrap();
            // Stacks and warnings name the app's lines, as in `nsh dev`.
            match bundle.source_map {
                Some(map) => app.with_source_map(map),
                None => app,
            }
        }),
        viewport: Size::new(px(390.0), px(844.0)),
        trace: false,
        content_culling: false,
        network: None,
        websocket: None,
        refuse_connections: None,
        filesystem: None,
        assets: None,
        environment,
        header_heights: (nsh_core::Points(44.0), nsh_core::Points(96.0)),
        limits: nsh_engine::Limits::default(),
        ui_sets,
        runtime: None,
        support_dir: None,
        cache: nsh_engine::CacheOptions::off(),
        storage: None,
        clock: Default::default(),
        context: Default::default(),
        pinned: Default::default(),
        clipboard: None,
        host: Default::default(),
        picker: None,
        chunk_loader: None,
        audio: None,
        windows: None,
        login_item: None,
        data_dir: None,
    }
}

fn text_ids(batch: &MountBatch, wanted: &str) -> Option<u32> {
    batch.items.iter().find_map(|i| match i {
        MountItem::Text { id, text, .. } if text.text == wanted => Some(*id),
        _ => None,
    })
}

const INSET: &str = r#"import { mount, signal, Text } from "nsh";
import { ListView } from "test/ui";

const rows = signal(["A", "B", "C"]);
setTimeout(() => rows.update((r) => [...r, "D"]), 0);

mount(() => <ListView variant="inset" each={rows()}>{(row) => <Text>{row()}</Text>}</ListView>);
"#;

#[test]
fn rows_know_whether_they_are_last() {
    let (_engine, rx) = start(INSET);
    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first frame");
    let parent_of = |batch: &MountBatch, id| {
        batch.items.iter().find_map(|i| match i {
            MountItem::Insert { parent, child, .. } if *child == id => Some(*parent),
            _ => None,
        })
    };
    let corners = |batch: &MountBatch, id| {
        batch.items.iter().find_map(|i| match i {
            MountItem::ViewStyle { id: v, style } if *v == id => Some(style.corner_radius),
            _ => None,
        })
    };
    let rounded = |c: nsh_core::Corners<Option<nsh_core::Points>>| {
        c.to_array().iter().map(|r| r.is_some()).collect::<Vec<_>>()
    };
    let wrapper = |name| parent_of(&first, text_ids(&first, name).unwrap()).unwrap();
    let (a, b, c) = (wrapper("A"), wrapper("B"), wrapper("C"));
    // The first row rounds its top corners, the last its bottom ones.
    assert_eq!(
        corners(&first, a).map(rounded),
        Some(vec![true, true, false, false])
    );
    assert_eq!(
        corners(&first, b).map(rounded),
        Some(vec![false, false, false, false])
    );
    assert_eq!(
        corners(&first, c).map(rounded),
        Some(vec![false, false, true, true])
    );

    // A row appended: C is no longer the last, D is.
    let next = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the new row");
    let d = parent_of(&next, text_ids(&next, "D").expect("D")).unwrap();
    assert_eq!(
        corners(&next, c).map(rounded),
        Some(vec![false, false, false, false])
    );
    assert_eq!(
        corners(&next, d).map(rounded),
        Some(vec![false, false, true, true])
    );
}

#[test]
fn a_stateful_component_steps_while_held() {
    a_stateful_component_steps_while_held_on(start(STEPPER));
}

fn a_stateful_component_steps_while_held_on((engine, rx): (Engine, Receiver<MountBatch>)) {
    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first frame");
    assert!(text_ids(&first, "5").is_some(), "the default value");
    // The + button: the second view listening to presses.
    let plus = first
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::PressDown) => Some(*id),
            _ => None,
        })
        .nth(1)
        .expect("the + button");
    let control = engine.control();
    control.dispatch_event(plus, EventKind::PressDown, EventPayload::None);
    // One step at once, more after the hold (400ms, then every 80ms).
    std::thread::sleep(Duration::from_millis(700));
    control.dispatch_event(plus, EventKind::PressUp, EventPayload::None);
    std::thread::sleep(Duration::from_millis(200));
    let mut shown = Vec::new();
    while let Ok(batch) = rx.recv_timeout(Duration::from_millis(100)) {
        for item in batch.items {
            if let MountItem::Text { text, .. } = item {
                shown.push(text.text.clone());
            }
        }
    }
    let value: f64 = shown
        .iter()
        .rev()
        .find_map(|t| t.parse().ok())
        .expect("the value changed");
    assert!(value >= 8.0, "held: {value}");
    let changes: u32 = shown
        .iter()
        .rev()
        .find_map(|t| t.strip_prefix("changes ")?.parse().ok())
        .unwrap();
    assert_eq!(changes as f64, value - 5.0, "one onChange per step");
    // Released: no more steps.
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
}

/// The batches until `done` holds for one. It has to hold in the end: a busy
/// machine makes a batch late, so this gives up only after 10 seconds without
/// one. [`settle`] takes what comes when nothing in particular is awaited.
pub(crate) fn until(
    rx: &Receiver<MountBatch>,
    mut done: impl FnMut(&MountBatch) -> bool,
) -> Vec<MountBatch> {
    let mut batches = Vec::new();
    while let Ok(batch) = rx.recv_timeout(Duration::from_secs(10)) {
        let stop = done(&batch);
        batches.push(batch);
        if stop {
            break;
        }
    }
    batches
}

/// The batches that still come, until none did for 500ms.
pub(crate) fn settle(rx: &Receiver<MountBatch>) -> Vec<MountBatch> {
    let mut batches = Vec::new();
    while let Ok(batch) = rx.recv_timeout(Duration::from_millis(500)) {
        batches.push(batch);
    }
    batches
}

pub(crate) fn shows(batch: &MountBatch, wanted: &str) -> bool {
    text_ids(batch, wanted).is_some()
}

#[test]
fn editor_prop_changes_do_not_write_signals_in_effects() {
    crate::logs::capture();
    let (_engine, rx) = start(
        r#"import { mount, signal, Text, View } from "nsh";
import { Editor } from "nsh/base";
console.log("editor props app starts");
const value = signal("one");
mount(() => (
  <View>
    <Editor value={value()} highlighting={false} folding={false}
      search={{ query: "two" }}
      onSearchChange={({ result }) => console.log("editor matches", result.count)} />
    <Text>{() => value() === "two" ? "Replaced" : "Ready"}</Text>
  </View>
));
setTimeout(() => value.set("two"), 0);
"#,
    );
    let batches = until(&rx, |b| shows(b, "Replaced"));
    assert!(batches.iter().any(|b| shows(b, "Replaced")));
    assert!(!crate::logs::lines_containing("editor matches 1").is_empty());
    // Only this engine's lines: the capture is shared by the whole binary.
    let warned = crate::logs::lines_containing_on_thread_of(
        "editor props app starts",
        "a signal was written in",
    );
    assert!(warned.is_empty(), "{warned:?}");
}

#[test]
fn editor_fold_calls_follow_handler_order() {
    let (_engine, rx) = start(
        r#"import { mount, signal, Text, View } from "nsh";
import { Editor, type EditorRef } from "nsh/base";

const shown = signal("waiting");
const value = signal("old");
let editor!: EditorRef;
const describe = (ranges) => ranges.map(({ startLine, endLine }) => startLine + "-" + endLine).join(" ");
mount(() => (
  <View>
    <Editor ref={editor} value={value()} />
    <Text>{shown()}</Text>
  </View>
));
setTimeout(async () => {
    value.set("fn a() {\n    if x {\n        y();\n    }\n    z();\n}\nw\n");
    editor.setFolds([{ startLine: 5, endLine: 6 }]);
    const first = editor.folds();
    editor.foldLevel(2);
    shown.set(describe(await first) + " | " + describe(await editor.folds()));
}, 0);
"#,
    );
    let batches = until(&rx, |b| shows(b, "5-6 | 1-2 5-6"));
    assert!(batches.iter().any(|b| shows(b, "5-6 | 1-2 5-6")));
}

/// `key` as pressed in the window the table's bindings belong to (a
/// binding made in the app root is app-wide).
fn find_in_any(
    keymap: &nsh_core::keymap::Keymap,
    stroke: nsh_core::keymap::Keystroke,
) -> nsh_core::keymap::KeyMatch {
    let window = keymap
        .bindings()
        .iter()
        .find_map(|binding| binding.window)
        .unwrap_or(ROOT_ID);
    keymap.find_in(window, stroke, false, false)
}

const RENAMED_ACTIONS: &str = r#"import { mount, signal, View } from "nsh";

const chinese = signal(false);
setTimeout(() => chinese.set(true), 50);

mount(() => (
  <View
    testID="row"
    style={{ width: 40, height: 40 }}
    accessibilityActions={[{ name: "delete", label: chinese() ? "删除" : "Delete" }]}
    onAccessibilityAction={() => {}}
  />
));
"#;

/// `accessibilityActions` follows its signals on the view it is mounted
/// on: the label changes, the name and the view stay (the screen reader's
/// focus with it).
#[test]
fn accessibility_actions_follow_their_signals_in_place() {
    let (_engine, rx) = start(RENAMED_ACTIONS);
    let labels = |batch: &MountBatch| -> Vec<(nsh_core::NodeId, Vec<_>)> {
        batch
            .items
            .iter()
            .filter_map(|i| match i {
                MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some("row") => {
                    Some((
                        *id,
                        props
                            .accessibility
                            .actions
                            .iter()
                            .map(|a| (a.name.to_string(), a.label.as_deref().map(str::to_owned)))
                            .collect(),
                    ))
                }
                _ => None,
            })
            .collect()
    };
    let renamed = |batch: &MountBatch| {
        labels(batch)
            .iter()
            .any(|(_, a)| a.iter().any(|(_, l)| l.as_deref() == Some("删除")))
    };
    let batches = until(&rx, renamed);
    let seen: Vec<_> = batches.iter().flat_map(labels).collect();
    let delete = |label: &str| vec![("delete".to_owned(), Some(label.to_owned()))];
    let (id, first) = seen.first().expect("the row's props").clone();
    assert_eq!(first, delete("Delete"));
    assert_eq!(seen.last(), Some(&(id, delete("删除"))), "{seen:?}");
    let created = batches
        .iter()
        .flat_map(|b| &b.items)
        .filter(|i| matches!(i, MountItem::Create { id: c, .. } if *c == id))
        .count();
    assert_eq!(created, 1, "the row was made again");
}

const KEYED_CHILDREN: &str = r#"import { mount, signal, Text } from "nsh";
import { Group } from "test/ui";

const items = signal([{ id: "a", label: "A1" }, { id: "b", label: "B1" }]);
// New objects, the same keys: the rows are kept.
setTimeout(() => items.set([{ id: "a", label: "A2" }, { id: "b", label: "B2" }]), 50);

mount(() => (
  <Group>
    <Each of={items()} key={(i: { id: string }) => i.id}>
      {(item) => <Text>{item().label}</Text>}
    </Each>
  </Group>
));
"#;

/// A component's children made by a keyed `<Each>` keep their rows when
/// the items change: the children's expression is not made again.
#[test]
fn a_components_keyed_children_keep_their_rows() {
    let (_engine, rx) = start(KEYED_CHILDREN);
    let batches = until(&rx, |b| shows(b, "A2"));
    let first = &batches[0];
    let a = text_ids(first, "A1").expect("A1 shown");
    let last = batches.last().unwrap();
    assert_eq!(
        text_ids(last, "A2"),
        Some(a),
        "the row's text is updated in place"
    );
    let deleted = batches[1..]
        .iter()
        .flat_map(|b| &b.items)
        .any(|i| matches!(i, MountItem::Delete { id } if *id % 2 == 0));
    assert!(!deleted, "no row of the app's is made again");
    let removed = batches[1..]
        .iter()
        .flat_map(|b| &b.items)
        .any(|i| matches!(i, MountItem::Remove { id } if *id % 2 == 0));
    assert!(!removed, "the moved row stays in its wrapper");
}

const ANSWERED_PICK: &str = r#"import { mount, signal } from "nsh";
import { Pick } from "test/ui";

function App() {
  const value = signal(1);
  return <Pick value={value()} onChange={({ value: next }) => value.set(next * 10)} />;
}

mount(App);
"#;

/// A Rust component's closure after the app's answer runs once the app's
/// JS handler has set the prop it answers with: it sees that value, and
/// what it changes goes out in the batch of the event's answer.
#[test]
fn a_component_hears_after_the_apps_answer_to_its_event() {
    let (engine, rx) = start(ANSWERED_PICK);
    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first frame");
    assert!(shows(&first, "pick 1"));
    let pick = first
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the pick");
    // The press asks for 2; the app answers 20.
    engine
        .control()
        .dispatch_event(pick, EventKind::Press, EventPayload::None);
    let after = until(&rx, |b| shows(b, "answered 20"));
    let answered = after.last().expect("a batch");
    assert!(
        shows(answered, "answered 20"),
        "the closure saw the app's value"
    );
    assert!(shows(answered, "pick 20"), "in the batch of the answer");
    assert!(
        !after
            .iter()
            .any(|b| shows(b, "answered 1") || shows(b, "pick 1")),
        "nothing ran before the app answered"
    );
}

const BATCHED_PICK: &str = r#"import { effect, mount, signal, untracked, Text, View } from "nsh";
import { Pick } from "test/ui";

function App() {
  const a = signal(0);
  const b = signal(0);
  const runs = signal(0);
  effect(() => {
    a();
    b();
    untracked(() => runs.update((n) => n + 1));
  });
  const write = () => {
    a.update((n) => n + 1);
    b.update((n) => n + 1);
  };
  return (
    <View>
      <Pick value={1} onChange={write} />
      <Text>{`runs ${runs()}`}</Text>
    </View>
  );
}

mount(App);
"#;

const PAIR_UPDATE: &str = r#"import { mount, signal, Text, View } from "nsh";
import { Pair, type PairRef } from "test/ui";

const n = signal(0);
const shown = signal("waiting");
let pair!: PairRef;
setTimeout(async () => {
  n.set(1);
  // A call of the pair's methods comes after the props of the update: it
  // sees what their effect wrote.
  shown.set(`method ${await pair.seen()}`);
}, 0);

mount(() => (
  <View>
    <Pair ref={pair} a={n()} b={n()} />
    <Text>{shown()}</Text>
  </View>
));
"#;

/// The props one element update changes from JS are set together, so an
/// effect reading two of them runs once for the update and never sees one
/// new and one old; a call of the component's methods after them still
/// sees what the effect wrote.
#[test]
fn a_components_props_from_one_update_apply_in_one_batch() {
    let (_engine, rx) = start(PAIR_UPDATE);
    let mut batches = until(&rx, |b| shows(b, "method (0,0)(1,1)"));
    batches.extend(settle(&rx));
    let texts: Vec<String> = batches
        .iter()
        .flat_map(|b| &b.items)
        .filter_map(|i| match i {
            MountItem::Text { text, .. } => Some(text.text.to_string()),
            _ => None,
        })
        .collect();
    assert!(
        texts.contains(&"pair (0,0)(1,1)".to_owned()),
        "the effect ran once for the update: {texts:?}"
    );
    assert!(
        !texts
            .iter()
            .any(|t| t.contains("(1,0)") || t.contains("(0,1)")),
        "the effect saw a mix of old and new: {texts:?}"
    );
    assert!(
        texts.contains(&"method (0,0)(1,1)".to_owned()),
        "the method came after the effect: {texts:?}"
    );
}

const PAIR_TWO_WRITES: &str = r#"import { mount, signal, Text, View } from "nsh";
import { Pair, type PairRef } from "test/ui";

const n = signal(0);
const shown = signal("waiting");
let pair!: PairRef;
setTimeout(async () => {
  await Promise.resolve();
  n.set(1);
  n.set(2);
  shown.set(`method ${await pair.seen()}`);
}, 0);

mount(() => (
  <View>
    <Pair ref={pair} a={n()} b={0} />
    <Text>{shown()}</Text>
  </View>
));
"#;

/// Two writes of one prop, one after the other, each reach the component:
/// the props set together are different ones.
#[test]
fn two_writes_of_one_prop_each_reach_the_component() {
    let (_engine, rx) = start(PAIR_TWO_WRITES);
    let mut batches = until(&rx, |b| shows(b, "method (0,0)(1,0)(2,0)"));
    batches.extend(settle(&rx));
    let texts: Vec<String> = batches
        .iter()
        .flat_map(|b| &b.items)
        .filter_map(|i| match i {
            MountItem::Text { text, .. } => Some(text.text.to_string()),
            _ => None,
        })
        .collect();
    assert!(
        texts.contains(&"method (0,0)(1,0)(2,0)".to_owned()),
        "the effect saw 1 and then 2: {texts:?}"
    );
}

const PAIR_TWO_UPDATES: &str = r#"import { batch, mount, signal, Text, View } from "nsh";
import { Pair, type PairRef } from "test/ui";

const n = signal(0);
const m = signal(0);
const shown = signal("waiting");
let pair!: PairRef;
setTimeout(async () => {
  await Promise.resolve();
  m.set(1);
  batch(() => {
    n.set(2);
    m.set(2);
  });
  shown.set(`method ${await pair.seen()}`);
}, 0);

mount(() => (
  <View>
    <Pair ref={pair} a={n()} b={m()} />
    <Text>{shown()}</Text>
  </View>
));
"#;

/// The props of two element updates are two batches, though the second
/// update starts with a prop the first did not set: the component never
/// sees the new `a` with the `b` of the update before.
#[test]
fn the_props_of_two_updates_are_never_one_batch() {
    let (_engine, rx) = start(PAIR_TWO_UPDATES);
    let mut batches = until(&rx, |b| shows(b, "method (0,0)(0,1)(2,2)"));
    batches.extend(settle(&rx));
    let texts: Vec<String> = batches
        .iter()
        .flat_map(|b| &b.items)
        .filter_map(|i| match i {
            MountItem::Text { text, .. } => Some(text.text.to_string()),
            _ => None,
        })
        .collect();
    assert!(
        texts.contains(&"method (0,0)(0,1)(2,2)".to_owned()),
        "the effect saw the second update whole: {texts:?}"
    );
}

/// A Rust component's event handler runs in one handler batch, as a
/// view's listener does: the effect that reads both signals it writes
/// runs once after it, not once per write (#6525).
#[test]
fn a_components_event_handler_runs_in_one_batch() {
    let (engine, rx) = start(BATCHED_PICK);
    let first = until(&rx, |b| shows(b, "runs 1"));
    let pick = first
        .iter()
        .flat_map(|b| &b.items)
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the pick");
    engine
        .control()
        .dispatch_event(pick, EventKind::Press, EventPayload::None);
    let after = until(&rx, |b| shows(b, "runs 2") || shows(b, "runs 3"));
    assert!(
        after.iter().any(|b| shows(b, "runs 2")),
        "the effect ran after the handler"
    );
    // Anything the press still sends.
    let rest = settle(&rx);
    assert!(
        !after.iter().chain(&rest).any(|b| shows(b, "runs 3")),
        "the effect ran once for both writes"
    );
}

const THROWING_PICK: &str = r#"import { mount } from "nsh";
import { Pick } from "test/ui";

mount(() => <Pick value={1} onChange={() => { throw new Error("pick-threw-6525"); }} />);
"#;

/// What a Rust component's event handler throws is reported as the app's
/// uncaught exception, with its message.
#[test]
fn a_components_event_handler_error_is_reported() {
    crate::logs::capture();
    let (engine, rx) = start(THROWING_PICK);
    let first = until(&rx, |b| shows(b, "pick 1"));
    let pick = first
        .iter()
        .flat_map(|b| &b.items)
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the pick");
    engine
        .control()
        .dispatch_event(pick, EventKind::Press, EventPayload::None);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while crate::logs::lines_containing("pick-threw-6525").is_empty()
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    let logged = crate::logs::lines_containing("pick-threw-6525");
    assert!(
        logged.iter().any(|l| l.contains("uncaught exception")),
        "{logged:?}"
    );
}

const LAZY_SHEET: &str = r#"import { mount, signal, untracked, Text } from "nsh";
import { Sheet } from "test/ui";

const open = signal(false);
const count = signal(1);
// Made when the sheet opens: shows the count of that moment.
function Content() {
  const at = untracked(() => count());
  return <Text>{`opened at ${at}`}</Text>;
}
setTimeout(() => { count.set(3); open.set(true); }, 50);
setTimeout(() => open.set(false), 150);
setTimeout(() => { count.set(5); open.set(true); }, 250);

mount(() => <Sheet open={open()}><Content /></Sheet>);
"#;

/// A sheet's content (`#[prop(lazy)]` children) is made when it opens,
/// released when it closes, and made again on the next opening.
#[test]
fn a_sheet_makes_its_content_when_it_opens() {
    let (_engine, rx) = start(LAZY_SHEET);
    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first frame");
    assert!(
        !first
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Text { .. })),
        "closed: no content"
    );
    let batches = until(&rx, |b| shows(b, "opened at 3"));
    assert!(
        batches.iter().any(|b| shows(b, "opened at 3")),
        "made on opening"
    );
    let batches = until(&rx, |b| shows(b, "opened at 5"));
    assert!(
        batches.iter().any(|b| shows(b, "opened at 5")),
        "made again"
    );
}

/// The status bar configs the app sends, until there are `count`.
fn status_bars(rx: &Receiver<MountBatch>, count: usize) -> Vec<(StatusBarStyle, bool)> {
    let mut configs = Vec::new();
    while configs.len() < count {
        // As long as `until` waits: a busy machine makes a batch late.
        let Ok(batch) = rx.recv_timeout(Duration::from_secs(10)) else {
            break;
        };
        for item in &batch.items {
            if let MountItem::Command {
                id: ROOT_ID,
                command: Command::StatusBar(c),
            } = item
            {
                configs.push((c.style, c.hidden));
            }
        }
    }
    configs
}

#[test]
fn the_topmost_page_or_dialog_decides_the_status_bar() {
    let (_engine, rx) = start(STATUS_BAR);
    // One per turn that changes it: the first page's; a pushed page over
    // it (the first page changing its own stays under it); a dialog's
    // `hidden` over the pushed page's `foreground`; closed; popped, the
    // first page's as it is now.
    assert_eq!(
        status_bars(&rx, 5),
        [
            (StatusBarStyle::Dark, false),
            (StatusBarStyle::Light, false),
            (StatusBarStyle::Light, true),
            (StatusBarStyle::Light, false),
            (StatusBarStyle::Default, false),
        ]
    );
}

#[test]
fn nsh_json_gives_the_status_bar_its_default() {
    let (_engine, rx) = start_with(
        STATUS_BAR_DEFAULT,
        Environment::default(),
        None,
        Some(r#"{ "statusBar": { "foreground": "light", "hidden": true } }"#),
    );
    // The default; a dialog showing the bar over it, field by field;
    // closed, the default again.
    assert_eq!(
        status_bars(&rx, 3),
        [
            (StatusBarStyle::Light, true),
            (StatusBarStyle::Light, false),
            (StatusBarStyle::Light, true),
        ]
    );
}

fn frame_of(batches: &[MountBatch], id: u32) -> Option<nsh_core::Bounds<nsh_core::Points>> {
    batches.iter().rev().find_map(|b| {
        b.items.iter().rev().find_map(|i| match i {
            MountItem::Frame { id: f, frame } if *f == id => Some(*frame),
            _ => None,
        })
    })
}

#[test]
fn unhandled_back_presses_go_back_natively() {
    unhandled_back_presses_go_back_natively_on(start(BACK));
}

fn unhandled_back_presses_go_back_natively_on((engine, rx): (Engine, Receiver<MountBatch>)) {
    until(&rx, |b| shows(b, "presses 0"));
    let backs = |batches: &[MountBatch]| {
        batches
            .iter()
            .flat_map(|b| &b.items)
            .filter(|i| {
                matches!(
                    i,
                    MountItem::Command {
                        id: ROOT_ID,
                        command: Command::Back
                    }
                )
            })
            .count()
    };
    let control = engine.control();
    control.dispatch_event(ROOT_ID, EventKind::BackPress, EventPayload::None);
    let first = until(&rx, |b| shows(b, "presses 1"));
    assert_eq!(backs(&first), 0, "handled");
    control.dispatch_event(ROOT_ID, EventKind::BackPress, EventPayload::None);
    let second = until(&rx, |b| backs(std::slice::from_ref(b)) > 0);
    assert_eq!(
        backs(&second),
        1,
        "not handled: the platform goes back (a stack pops, or the app exits)"
    );
}

#[test]
fn js_back_progress_listeners_follow_the_back_gesture() {
    let (engine, rx) = start(BACK_PROGRESS);
    let root_listens = |batches: &[MountBatch]| {
        batches
            .iter()
            .flat_map(|b| &b.items)
            .rev()
            .find_map(|i| match i {
                MountItem::Events {
                    id: ROOT_ID,
                    events,
                } => Some(events.contains(EventKind::BackProgress)),
                _ => None,
            })
    };
    let first = until(&rx, |b| shows(b, "step none"));
    assert_eq!(root_listens(&first), Some(true), "the root listens");
    let control = engine.control();
    let step = |phase, progress, edge| {
        nsh_core::BackProgressEvent::new(phase, nsh_core::geometry::Percentage(progress), edge)
            .payload()
    };
    use nsh_core::{BackPhase, PanEdge};
    let mut batches = Vec::new();
    for (phase, progress, shown) in [
        (BackPhase::Start, 0.0, "step start 0 left"),
        (BackPhase::Move, 0.5, "step move 0.5 left"),
        (BackPhase::End, 0.5, "step end 0.5 left"),
    ] {
        control.dispatch_event(
            ROOT_ID,
            EventKind::BackProgress,
            step(phase, progress, Some(PanEdge::Left)),
        );
        batches = until(&rx, |b| shows(b, shown));
        assert!(batches.iter().any(|b| shows(b, shown)), "{shown}");
    }
    // The listener stopped at the end: the root no longer listens.
    if root_listens(&batches).is_none() {
        batches.extend(until(&rx, |b| {
            root_listens(std::slice::from_ref(b)).is_some()
        }));
    }
    assert_eq!(root_listens(&batches), Some(false));
}

#[test]
fn a_rust_text_field_clears_after_typing() {
    a_rust_text_field_clears_after_typing_on(start(FIELD));
}

fn a_rust_text_field_clears_after_typing_on((engine, rx): (Engine, Receiver<MountBatch>)) {
    let first = until(&rx, |b| shows(b, "name Ada"));
    let input = first
        .iter()
        .flat_map(|b| &b.items)
        .find_map(|i| match i {
            MountItem::Create {
                id,
                kind: nsh_core::ViewKind::Input,
            } => Some(*id),
            _ => None,
        })
        .expect("an input");
    let control = engine.control();
    // The user types: two edits.
    for (text, count) in [("Ada G", 1), ("Ada Gr", 2)] {
        control.dispatch_event(
            input,
            EventKind::ChangeText,
            EventPayload::Text {
                text: text.into(),
                count,
            },
        );
    }
    until(&rx, |b| shows(b, "name Ada Gr"));
    // The clear button: the field sends the empty text, based on the last
    // edit (else the platform drops it as stale).
    let clear = first
        .iter()
        .flat_map(|b| &b.items)
        .filter_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .next_back()
        .expect("the clear button");
    control.dispatch_event(clear, EventKind::Press, EventPayload::None);
    let after = until(&rx, |b| shows(b, "name "));
    let value = after.iter().flat_map(|b| &b.items).find_map(|i| match i {
        MountItem::InputValue { id, text, count } if *id == input => Some((text.clone(), *count)),
        _ => None,
    });
    assert_eq!(value, Some((String::new(), 2)));
}

#[test]
fn a_sibling_coming_back_does_not_move_a_rust_input() {
    a_sibling_coming_back_does_not_move_a_rust_input_on(start(FIELD));
}

fn a_sibling_coming_back_does_not_move_a_rust_input_on(
    (engine, rx): (Engine, Receiver<MountBatch>),
) {
    let first = until(&rx, |b| shows(b, "name Ada"));
    let items = || first.iter().flat_map(|b| &b.items);
    let input = items()
        .find_map(|i| match i {
            MountItem::Create {
                id,
                kind: nsh_core::ViewKind::Input,
            } => Some(*id),
            _ => None,
        })
        .expect("an input");
    let clear = items()
        .filter_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .next_back()
        .expect("the clear button");
    let control = engine.control();
    control.dispatch_event(clear, EventKind::Press, EventPayload::None);
    until(&rx, |b| shows(b, "name "));
    control.dispatch_event(
        input,
        EventKind::ChangeText,
        EventPayload::Text {
            text: "x".into(),
            count: 1,
        },
    );
    let after = until(&rx, |b| shows(b, "name x"));
    let inserts: Vec<_> = after
        .iter()
        .flat_map(|b| &b.items)
        .filter_map(|i| match i {
            MountItem::Insert { child, before, .. } => Some((*child, *before)),
            _ => None,
        })
        .collect();
    assert!(
        inserts.iter().all(|&(child, _)| child != input),
        "{inserts:?}"
    );
    // The new clear button goes after the input, at the end.
    assert!(
        inserts.iter().any(|&(_, before)| before.is_none()),
        "{inserts:?}"
    );
}

// --- Through the native modules ------------------------------------------------

const CARD: &str = r#"import { mount, signal, Text } from "nsh";
import { Button, Card } from "test/ui";

function App() {
  const titled = signal(true);
  return (
    <Card
      header={<If when={titled()}><Text>Title</Text></If>}
      footer={<Button title="Hide title" onPress={() => titled.set(false)} />}
    >
      <Text>Body</Text>
    </Card>
  );
}

mount(App);
"#;

#[test]
fn slots_children_and_events() {
    let (engine, rx) = start(CARD);
    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first frame");
    for wanted in ["Title", "Body", "Hide title"] {
        assert!(text_ids(&first, wanted).is_some(), "{wanted} rendered");
    }
    let parent_of = |id| {
        first.items.iter().find_map(|i| match i {
            MountItem::Insert { parent, child, .. } if *child == id => Some(*parent),
            _ => None,
        })
    };
    let frame = |id| {
        first.items.iter().find_map(|i| match i {
            MountItem::Frame { id: f, frame } if *f == id => Some(*frame),
            _ => None,
        })
    };
    let title_parent = parent_of(text_ids(&first, "Title").unwrap()).unwrap();
    let body_parent = parent_of(text_ids(&first, "Body").unwrap()).unwrap();
    assert!(frame(title_parent).unwrap().origin.y.0 < frame(body_parent).unwrap().origin.y.0);
    let button = first
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("a pressable button");
    engine
        .control()
        .dispatch_event(button, EventKind::Press, EventPayload::None);
    let batch = rx.recv_timeout(Duration::from_secs(5)).expect("a batch");
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Remove { id } if *id == title_parent)),
        "{:?}",
        batch.items
    );
}

const SLOT_LAYOUT: &str = r#"import { mount, Text, View } from "nsh";
import { Field } from "test/ui";

mount(() => (
  <View>
    <Field label={<Text style={{ flex: 1 }}>Grow</Text>} />
    <Field label={<Text style={{ marginLeft: "auto" }}>End</Text>} />
    <Field label={<Text style={{ alignSelf: "flex-end" }}>Low</Text>} />
    <Field label={<Text style={{ width: "50%" }}>Half</Text>} />
    <Field label={<><Text>One</Text><Text>Two</Text></>} hint={<Text style={{ flex: 1 }}>Hint</Text>} />
  </View>
));
"#;

/// The app's element in a slot the component places as it is lays out as
/// an item of the component's layout, as its own child would (`Field`'s
/// label in a 300 × 40 row before a 50 × 20 control): `flex: 1` grows
/// along the row, `marginLeft: "auto"` pushes it to the control,
/// `alignSelf` aligns it in the row, a percentage is of the row. Its holder
/// takes its box and it sits at the holder's origin. A slot the component
/// styles (`hint`, padded) and a slot of several elements stay boxes of
/// their own, laid out as columns.
#[test]
fn slot_content_lays_out_in_the_components_layout() {
    let (_engine, rx) = start(SLOT_LAYOUT);
    let mut batches = vec![
        rx.recv_timeout(Duration::from_secs(5))
            .expect("first frame"),
    ];
    while let Ok(batch) = rx.recv_timeout(Duration::from_millis(200)) {
        batches.push(batch);
    }
    let id = |wanted| {
        batches
            .iter()
            .find_map(|b| text_ids(b, wanted))
            .unwrap_or_else(|| panic!("{wanted} rendered"))
    };
    let parent_of = |child| {
        batches
            .iter()
            .find_map(|b| {
                b.items.iter().find_map(|i| match i {
                    MountItem::Insert {
                        parent, child: c, ..
                    } if *c == child => Some(*parent),
                    _ => None,
                })
            })
            .expect("inserted")
    };
    let frame = |id| frame_of(&batches, id).expect("a frame");
    // (x, y, width, height) of the holder of `wanted`, and its own frame.
    let boxes = |wanted| {
        let text = id(wanted);
        let b = |f: nsh_core::Bounds<Points>| {
            (f.origin.x.0, f.origin.y.0, f.size.width.0, f.size.height.0)
        };
        (b(frame(parent_of(text))), b(frame(text)))
    };

    let (holder, text) = boxes("Grow");
    assert_eq!((holder.0, holder.2), (0.0, 250.0), "grows to the control");
    assert_eq!((text.0, text.1, text.2), (0.0, 0.0, 250.0));
    let close = |a: f32, b: f32| (a - b).abs() < 0.01;
    let (holder, text) = boxes("End");
    assert!(holder.0 > 0.0, "{holder:?}");
    assert!(
        close(holder.0 + holder.2, 250.0),
        "pushed to the control: {holder:?}"
    );
    assert_eq!((text.0, text.1), (0.0, 0.0));
    let (holder, _) = boxes("Low");
    assert!(
        close(holder.1 + holder.3, 40.0),
        "at the row's bottom: {holder:?}"
    );
    let (holder, text) = boxes("Half");
    assert_eq!((holder.2, text.2), (150.0, 150.0), "half the row");

    // Several elements: a column of their own.
    let (one, _) = boxes("One");
    let (two, _) = boxes("Two");
    assert_eq!(one, two, "one holder");
    let (one, two) = (frame(id("One")), frame(id("Two")));
    assert_eq!(two.origin.y.0, one.origin.y.0 + one.size.height.0);
    // Styled by the component: its padded box, after the control.
    let (holder, text) = boxes("Hint");
    let label = one.size.width.0.max(two.size.width.0);
    assert!(
        close(holder.0, label + 50.0),
        "after the control: {holder:?}"
    );
    assert_eq!(text.0, 8.0, "in the holder's padding");
}

const METHODS: &str = r#"import { mount, signal, Text, View } from "nsh";
import { Stepper, type StepperRef } from "test/ui";

const shown = signal("waiting");
let stepper!: StepperRef;
setTimeout(async () => {
  let refused = "";
  // A method returning nothing is a plain call: `undefined`, and a wrong
  // argument throws in the call.
  try { (stepper.setValue as any)("x"); refused = "no throw"; } catch (e) { refused = `${e.name}: ${e.message}`; }
  const set = stepper.setValue(42.4);
  if (set !== undefined) refused = `returned ${set}`;
  // One returning a value is a promise, settled after the call before it ran.
  const value = await stepper.value();
  shown.set(`got ${value} | ${refused}`);
}, 0);

mount(() => (
  <View>
    <Stepper ref={stepper} defaultValue={1} max={50} />
    <Text>{shown()}</Text>
  </View>
));
"#;

#[test]
fn calls_of_a_components_methods() {
    let (_engine, rx) = start(METHODS);
    let mut shown = Vec::new();
    while let Ok(batch) = rx.recv_timeout(Duration::from_millis(500)) {
        for item in batch.items {
            if let MountItem::Text { text, .. } = item {
                shown.push(text.text.clone());
            }
        }
        if shown.iter().any(|t| t.starts_with("got")) {
            break;
        }
    }
    assert!(shown.contains(&"42".to_owned()), "{shown:?}");
    // A wrong argument's error names the component.
    assert!(
        shown.contains(
            &"got 42 | TypeError: Stepper.setValue: `value`: expected a number, got \"x\""
                .to_owned()
        ),
        "{shown:?}"
    );
}

const ALERT: &str = r#"import { mount, signal, Text } from "nsh";
import { AlertDialog } from "nsh/base";

const shown = signal("waiting");
setTimeout(async () => {
  const { action: a } = await AlertDialog.show({
    title: "Delete the photo?",
    description: "It is gone then.",
    actions: [
      { label: "Cancel", role: "cancel", id: "cancel" },
      { label: "Delete", role: "destructive", id: "delete" },
    ],
  });
  const { action: b } = await AlertDialog.show({
    presentation: "actionSheet",
    actions: [{ label: "Share", id: "share" }, { label: "Copy", id: "copy" }],
  });
  const { action: c } = await AlertDialog.show({ actions: [{ label: "OK", id: "ok" }], closeOnEscape: true });
  let d = "resolved";
  try {
    await AlertDialog.show({ actions: [] });
  } catch (e) {
    d = "rejected";
  }
  shown.set(`answers ${a} ${b} ${c} ${d}`);
}, 0);

mount(() => <Text>{shown()}</Text>);
"#;

/// `AlertDialog.show` resolves with `{ action }`: the chosen action's id,
/// or null when it closed without one.
#[test]
fn alert_dialogs_resolve_with_the_action_chosen() {
    let (engine, rx) = start(ALERT);
    let next_dialog = || {
        let mut dialog = None;
        until(&rx, |batch| {
            dialog = dialog.take().or_else(|| {
                batch.items.iter().find_map(|i| match i {
                    MountItem::Command {
                        id: ROOT_ID,
                        command: Command::Dialog(d),
                    } => Some(d.clone()),
                    _ => None,
                })
            });
            dialog.is_some()
        });
        dialog.expect("a dialog")
    };
    let answer = |dialog: &nsh_core::AlertDialogRequest, index: f64| {
        engine.control().dispatch_event(
            ROOT_ID,
            EventKind::Dialog,
            EventPayload::Map(vec![
                ("id", PayloadValue::Number(dialog.id as f64)),
                ("index", PayloadValue::Number(index)),
            ]),
        );
    };
    let alert = next_dialog();
    assert_eq!(alert.title.as_deref(), Some("Delete the photo?"));
    assert_eq!(alert.message.as_deref(), Some("It is gone then."));
    assert!(!alert.sheet && !alert.cancelable);
    assert_eq!(
        alert.buttons[1].style,
        nsh_core::DialogButtonStyle::Destructive
    );
    answer(&alert, 1.0);
    let sheet = next_dialog();
    assert!(sheet.sheet && sheet.cancelable);
    answer(&sheet, 0.0);
    let ok = next_dialog();
    assert!(ok.cancelable);
    answer(&ok, -1.0);
    let batches = until(&rx, |b| shows(b, "answers delete share null rejected"));
    assert!(
        batches
            .iter()
            .any(|b| shows(b, "answers delete share null rejected"))
    );
}

const SAFE_AREA: &str = r#"import { mount, Text, View } from "nsh";
import { safeArea } from "nsh";

mount(() => (
  <View style={{ flex: 1, marginBottom: "env(keyboard-inset-height)" }}>
    <View
      style={{
        flex: 1,
        padding: 4,
        paddingTop: "calc(env(safe-area-inset-top) + 4px)",
        paddingBottom: "calc(env(safe-area-inset-bottom) + 4px)",
      }}
    >
      <Text>inside</Text>
      <Text>{`top ${safeArea().top}`}</Text>
    </View>
  </View>
));
"#;

#[test]
fn safe_area_and_keyboard_env_insets() {
    let environment = Environment {
        window: Size::new(px(390.0), px(844.0)),
        safe_area: Edges {
            top: Points(47.0),
            right: Points(10.0),
            bottom: Points(34.0),
            left: Points(10.0),
        },
        ..Default::default()
    };
    let (engine, rx) = start_in(SAFE_AREA, environment);
    let first = until(&rx, |b| shows(b, "inside"));
    let text = first
        .iter()
        .find_map(|b| text_ids(b, "inside"))
        .expect("the text");
    let frame = frame_of(&first, text).expect("laid out");
    assert_eq!((frame.origin.x.0, frame.origin.y.0), (4.0, 51.0));
    assert!(
        first.iter().any(|b| shows(b, "top 47")),
        "the environment's accessor"
    );
    engine.control().set_environment(Environment {
        keyboard_height: px(300.0),
        safe_area: Edges {
            top: Points(20.0),
            ..environment.safe_area
        },
        ..environment
    });
    let after = until(&rx, |b| shows(b, "top 20"));
    assert!(
        after.iter().any(|b| shows(b, "top 20")),
        "the accessor follows"
    );
    assert!(
        after.iter().flat_map(|b| &b.items).any(
            |i| matches!(i, MountItem::Frame { frame, .. } if frame.size.height.0 == 844.0 - 300.0)
        ),
        "the view above the keyboard"
    );
}

const RUNTIME_MODULES: &str = r#"import { mount, signal, Text } from "nsh";
import { reduceMotion, setAccessibilityFocus } from "nsh";
import { platform } from "nsh";
import { Image } from "nsh";

const shown = signal("waiting");
let note: unknown;
setTimeout(async () => {
  setAccessibilityFocus(note);
  const size = await Image.getSize("https://example.com/a.png");
  let failed = "no";
  try {
    await Image.getSize("https://example.com/missing.png");
  } catch (e) {
    failed = String((e as Error).message);
  }
  shown.set(`${size.width}x${size.height} ${failed} ${platform.os} ${reduceMotion()}`);
}, 0);

mount(() => <Text ref={note}>{shown()}</Text>);
"#;

#[test]
fn runtime_modules() {
    let (engine, rx) = start(RUNTIME_MODULES);
    let note = rx
        .recv_timeout(Duration::from_secs(5))
        .ok()
        .and_then(|b| text_ids(&b, "waiting"))
        .expect("first frame");
    let mut focused = None;
    let mut requests = Vec::new();
    let control = engine.control();
    until(&rx, |batch| {
        for item in &batch.items {
            match item {
                MountItem::Command {
                    id,
                    command: Command::AccessibilityFocus,
                } => focused = Some(*id),
                MountItem::Command {
                    id: ROOT_ID,
                    command: Command::ImageInfo { id, uri },
                } => {
                    requests.push(uri.clone());
                    let payload = if requests.len() == 1 {
                        vec![
                            ("id", PayloadValue::Number(*id as f64)),
                            ("width", PayloadValue::Number(640.0)),
                            ("height", PayloadValue::Number(480.0)),
                        ]
                    } else {
                        vec![
                            ("id", PayloadValue::Number(*id as f64)),
                            ("error", PayloadValue::Str("not found".into())),
                        ]
                    };
                    control.dispatch_event(
                        ROOT_ID,
                        EventKind::ImageInfo,
                        EventPayload::Map(payload),
                    );
                }
                _ => {}
            }
        }
        shows(batch, "640x480 not found ios false")
    });
    assert_eq!(focused, Some(note));
}

const IMAGE_DENIED: &str = r#"import { mount, signal, Text } from "nsh";
import { Image } from "nsh";

const shown = signal("waiting");
const settled = (p: Promise<unknown>) =>
  p.then(
    () => "ok",
    (e) => [e.name, e.code, e.permission, e.resource].join(" "),
  );
setTimeout(async () => {
  const results = await Promise.all([
    settled(Image.getSize("https://evil.io/a.png")),
    settled(Image.prefetch("https://evil.io/b.png")),
  ]);
  shown.set(results.join(" | "));
}, 0);

mount(() => <Text>{shown()}</Text>);
"#;

#[test]
fn image_loads_stay_within_the_capabilities() {
    let (_engine, rx) = start_with(
        IMAGE_DENIED,
        Environment::default(),
        Some(r#"{ "network": { "hosts": ["example.com"] } }"#),
        None,
    );
    let wanted = "Error ERR_ACCESS_DENIED network https://evil.io/a.png | \
                  Error ERR_ACCESS_DENIED network https://evil.io/b.png";
    let mut asked = false;
    let batches = until(&rx, |batch| {
        asked |= batch.items.iter().any(|i| {
            matches!(
                i,
                MountItem::Command {
                    command: Command::ImageInfo { .. },
                    ..
                }
            )
        });
        shows(batch, wanted)
    });
    assert!(batches.iter().any(|b| shows(b, wanted)));
    assert!(!asked, "a refused image load reached the platform");
}

const IMAGE_IN_A_TERMINAL: &str = r#"import { mount, signal, Text } from "nsh";
import { Image } from "nsh";

const shown = signal("waiting");
const settled = (p: Promise<unknown>) => p.then(() => "ok", (e) => `${e.name} ${e.code}`);
setTimeout(async () => {
  const results = await Promise.all([
    settled(Image.getSize("https://example.com/a.png")),
    settled(Image.prefetch("https://example.com/b.png")),
  ]);
  shown.set(results.join(" | "));
}, 0);

mount(() => <Text>{shown()}</Text>);
"#;

/// A terminal draws images: `Image.getSize` and `prefetch` ask it, as they
/// ask every platform.
#[test]
fn image_queries_reach_a_terminal() {
    let (_engine, rx) = start_in(
        IMAGE_IN_A_TERMINAL,
        Environment {
            idiom: nsh_engine::Idiom::Terminal,
            ..Environment::default()
        },
    );
    let asked = |batch: &MountBatch| {
        batch
            .items
            .iter()
            .filter(|i| {
                matches!(
                    i,
                    MountItem::Command {
                        command: Command::ImageInfo { .. },
                        ..
                    }
                )
            })
            .count()
    };
    let mut count = 0;
    until(&rx, |batch| {
        count += asked(batch);
        count == 2
    });
}

const MEASURE: &str = r#"import { mount, signal, Scroll, Text, View, type ViewRef } from "nsh";

const shown = signal("waiting");
let box!: ViewRef;
let ghost!: ViewRef;
const detached = <View ref={(n: ViewRef) => (ghost = n)} />;
setTimeout(async () => {
  const m = (await box.measure())!;
  const none = await ghost.measure();
  const b = m.bounds;
  shown.set(`at ${b.origin.x},${b.origin.y} ${b.size.width}x${b.size.height} page ${m.pagePosition.x},${m.pagePosition.y} ${none}`);
}, 0);

mount(() => (
  <View>
    <Text>{shown()}</Text>
    <Scroll
      style={{ marginTop: 50, height: 300 }}
      onScroll={async () => shown.set(`scrolled ${(await box.measure())!.pagePosition.y}`)}
    >
      <View style={{ padding: 20, height: 1000 }}>
        <View ref={box} style={{ marginTop: 500, height: 30 }} />
      </View>
    </Scroll>
  </View>
));
void detached;
"#;

const MEASURE_IN_SEQUENCE: &str = r#"import { mount, signal, View, Text, type ViewRef } from "nsh";

const shown = signal("waiting");
const boxes: ViewRef[] = [];
setTimeout(async () => {
  let answered = 0;
  for (let i = 0; i < 40; i++) {
    if (await boxes[0].measure()) answered++;
  }
  const all = await Promise.all(boxes.map((b) => b.measure()));
  shown.set(`sequence ${answered} all ${all.filter((m) => m).length}`);
}, 0);

mount(() => (
  <View>
    <Text>{shown()}</Text>
    {[0, 1, 2, 3, 4].map((i) => (
      <View ref={(n: ViewRef) => (boxes[i] = n)} style={{ width: 30, height: 16 }} />
    ))}
  </View>
));
"#;

/// `ref.measure()` awaited one after another in an otherwise idle app
/// answers every call: an answer that queues the next call past a turn's
/// rounds runs in a turn of its own, without waiting for another event
/// (#4762). Awaiting them all at once still answers in one go.
#[test]
fn measure_awaited_in_sequence_answers_every_call() {
    let (_engine, rx) = start(MEASURE_IN_SEQUENCE);
    let batches = until(&rx, |batch| {
        batch.items.iter().any(
            |i| matches!(i, MountItem::Text { text, .. } if text.text.starts_with("sequence ")),
        )
    });
    assert!(
        batches.iter().any(|b| shows(b, "sequence 40 all 5")),
        "the calls were not all answered"
    );
}

/// `ref.measure()` answers after layout, with the frame in the parent and
/// the position in the root view, following the scroll view's offset.
#[test]
fn measure_reports_frames_and_page_positions() {
    let (engine, rx) = start(MEASURE);
    let mut scroll = None;
    let batches = until(&rx, |batch| {
        for item in &batch.items {
            if let MountItem::Create {
                id,
                kind: nsh_core::ViewKind::Scroll,
            } = item
            {
                scroll = Some(*id);
            }
        }
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Text { text, .. } if text.text.starts_with("at ")))
    });
    let shown: Vec<_> = batches
        .iter()
        .flat_map(|b| &b.items)
        .filter_map(|i| match i {
            MountItem::Text { text, .. } => Some(text.text.to_string()),
            _ => None,
        })
        .collect();
    // The text above the scroll view is one line (17 points with the approximate text engine) tall.
    assert!(
        shown
            .iter()
            .any(|t| t == "at 20,520 350x30 page 20,587 null"),
        "{shown:?}"
    );
    engine.control().scroll(
        scroll.expect("scroll view"),
        nsh_core::geometry::point(nsh_core::geometry::px(0.0), nsh_core::geometry::px(400.0)),
        0,
    );
    let after = until(&rx, |b| shows(b, "scrolled 187"));
    assert!(after.iter().any(|b| shows(b, "scrolled 187")));
}

const CLIPBOARD: &str = r#"import { mount, signal, Text } from "nsh";
import { Clipboard } from "nsh";

const shown = signal("waiting");
setTimeout(async () => {
  const before = await Clipboard.hasText();
  const written = await Clipboard.writeText("copied");
  const has = await Clipboard.hasText();
  const text = await Clipboard.readText();
  shown.set(`${before} ${has} ${text} ${written}`);
}, 0);

mount(() => <Text>{shown()}</Text>);
"#;

/// A platform's clipboard: answers the core's reads from what it set.
fn serve_clipboard(engine: &Engine, rx: &Receiver<MountBatch>, wanted: &str) -> Vec<Command> {
    let control = engine.control();
    let mut board: Option<String> = None;
    let mut commands = Vec::new();
    until(rx, |batch| {
        for item in &batch.items {
            let MountItem::Command {
                id: ROOT_ID,
                command,
            } = item
            else {
                continue;
            };
            match command {
                Command::SetClipboard(text) => board = Some(text.clone()),
                Command::ReadClipboard { id, has_only } => {
                    let mut payload = vec![
                        ("id", PayloadValue::Number(*id as f64)),
                        ("has", PayloadValue::Bool(board.is_some())),
                    ];
                    if let (false, Some(text)) = (has_only, &board) {
                        payload.push(("text", PayloadValue::Str(text.clone())));
                    }
                    control.dispatch_event(
                        ROOT_ID,
                        EventKind::Clipboard,
                        EventPayload::Map(payload),
                    );
                }
                _ => continue,
            }
            commands.push(command.clone());
        }
        shows(batch, wanted)
    });
    commands
}

const CLIPBOARD_HTML: &str = r#"import { mount, signal, Text } from "nsh";
import { Clipboard } from "nsh";

const shown = signal("waiting");
setTimeout(async () => {
  await Clipboard.write({ text: "a b", html: "<p>a <b>b</b></p>" });
  await Clipboard.write({ text: "plain" });
  shown.set("written");
}, 0);

mount(() => <Text>{shown()}</Text>);
"#;

/// `Clipboard.write` sends the item, every format in one command, with
/// its HTML or without.
#[test]
fn the_clipboard_takes_text_with_its_html() {
    let (engine, rx) = start(CLIPBOARD_HTML);
    let mut commands = Vec::new();
    until(&rx, |batch| {
        for item in &batch.items {
            if let MountItem::Command {
                id: ROOT_ID,
                command,
            } = item
            {
                commands.push(command.clone());
            }
        }
        shows(batch, "written")
    });
    drop(engine);
    let written: Vec<_> = commands
        .into_iter()
        .filter_map(|c| match c {
            Command::SetClipboardItem(item) => Some((item.text, item.html)),
            _ => None,
        })
        .collect();
    assert_eq!(
        written,
        [
            ("a b".to_owned(), Some("<p>a <b>b</b></p>".to_owned())),
            ("plain".to_owned(), None),
        ]
    );
}

#[test]
fn the_clipboard_round_trips_through_the_platform() {
    let (engine, rx) = start(CLIPBOARD);
    let commands = serve_clipboard(&engine, &rx, "false true copied requested");
    assert_eq!(
        commands,
        [
            Command::ReadClipboard {
                id: 1,
                has_only: true
            },
            Command::SetClipboard("copied".into()),
            Command::ReadClipboard {
                id: 2,
                has_only: true
            },
            Command::ReadClipboard {
                id: 3,
                has_only: false
            },
        ]
    );
}

/// Every clipboard function, as each settles: `ok` or the error's class,
/// `code`, `permission` and `resource`.
const HAPTICS: &str = r#"import { mount, signal, Text } from "nsh";
import { Haptics } from "nsh/mobile";

const refused = signal("none");
setTimeout(() => {
  Haptics.selection();
  Haptics.impact();
  Haptics.impact("rigid");
  Haptics.notification("error");
  Haptics.notification();
  try {
    Haptics.notification("loud" as never);
  } catch (e) {
    refused.set((e as Error).name);
  }
}, 0);

mount(() => <Text>{`refused ${refused()}`}</Text>);
"#;

/// `Haptics` of `nsh/mobile` asks the platform for each haptic, in order
/// (a notification without a kind is a success); a name it does not know
/// throws.
#[test]
fn haptics_reach_the_platform() {
    let (_engine, rx) = start(HAPTICS);
    let mut played = Vec::new();
    until(&rx, |batch| {
        for item in &batch.items {
            if let MountItem::Command {
                id: ROOT_ID,
                command: Command::Haptic(haptic),
            } = item
            {
                played.push(*haptic);
            }
        }
        shows(batch, "refused TypeError")
    });
    use nsh_core::{Haptic, HapticImpact, HapticNotification};
    assert_eq!(
        played,
        [
            Haptic::Selection,
            Haptic::Impact(HapticImpact::Medium),
            Haptic::Impact(HapticImpact::Rigid),
            Haptic::Notification(HapticNotification::Error),
            Haptic::Notification(HapticNotification::Success),
        ]
    );
}

const CLIPBOARD_DENIED: &str = r#"import { mount, signal, Text } from "nsh";
import { Clipboard } from "nsh";

const shown = signal("waiting");
const settled = (p: Promise<unknown>) =>
  p.then(
    () => "ok",
    (e) => [e.name, e.code, e.permission, JSON.stringify(e.resource)].join(" "),
  );
setTimeout(async () => {
  const results = await Promise.all([
    settled(Clipboard.writeText("copied")),
    settled(Clipboard.readText()),
    settled(Clipboard.hasText()),
    settled(Clipboard.writeImage("data:image/png;base64,aGk=")),
    settled(Clipboard.readImage()),
    settled(Clipboard.hasImage()),
    settled(Clipboard.readFiles()),
  ]);
  shown.set(results.join(" | "));
}, 0);

mount(() => <Text>{shown()}</Text>);
"#;

#[test]
fn the_clipboard_needs_its_capability() {
    let (_engine, rx) = start_with(CLIPBOARD_DENIED, Environment::default(), Some("{}"), None);
    // Every call rejects, and nothing reaches the platform.
    let wanted = [r#"Error ERR_ACCESS_DENIED clipboard """#; 7].join(" | ");
    let mut commands = 0;
    let batches = until(&rx, |batch| {
        commands += batch
            .items
            .iter()
            .filter(|i| {
                matches!(
                    i,
                    MountItem::Command {
                        id: ROOT_ID,
                        command: Command::SetClipboard(_)
                            | Command::ReadClipboard { .. }
                            | Command::SetClipboardImage(_)
                            | Command::ReadClipboardImage { .. }
                            | Command::ReadClipboardFiles { .. },
                    }
                )
            })
            .count();
        shows(batch, &wanted)
    });
    assert!(batches.iter().any(|b| shows(b, &wanted)), "{wanted}");
    assert_eq!(commands, 0, "a refused call reached the platform");
    let (engine, rx) = start_with(
        CLIPBOARD,
        Environment::default(),
        Some(r#"{ "clipboard": true }"#),
        None,
    );
    serve_clipboard(&engine, &rx, "false true copied requested");
}

const CLIPBOARD_IMAGE: &str = r#"import { mount, signal, Text } from "nsh";
import { Clipboard } from "nsh";

const shown = signal("waiting");
setTimeout(async () => {
  const before = await Clipboard.hasImage();
  Clipboard.writeImage("data:image/png;base64,aGk=");
  const image = await Clipboard.readImage();
  const bytes = new Uint8Array(await (await fetch(image!.url)).arrayBuffer());
  const files = await Clipboard.readFiles();
  shown.set(`${before} ${image!.size.width}x${image!.size.height} ${bytes.join(",")} ${files.join(" ")}`);
}, 0);

mount(() => <Text>{shown()}</Text>);
"#;

#[test]
fn clipboard_images_and_files_reach_js() {
    let (engine, rx) = start(CLIPBOARD_IMAGE);
    let control = engine.control();
    let mut board: Option<String> = None;
    let mut commands = Vec::new();
    until(&rx, |batch| {
        for item in &batch.items {
            let MountItem::Command {
                id: ROOT_ID,
                command,
            } = item
            else {
                continue;
            };
            let payload = match command {
                Command::SetClipboardImage(uri) => {
                    board = Some(uri.clone());
                    None
                }
                Command::ReadClipboardImage { id, has_only } => {
                    let mut payload = vec![
                        ("id", PayloadValue::Number(*id as f64)),
                        ("has", PayloadValue::Bool(board.is_some())),
                    ];
                    if let (false, Some(uri)) = (has_only, &board) {
                        payload.push(("uri", PayloadValue::Str(uri.clone())));
                        payload.push(("width", PayloadValue::Number(2.0)));
                        payload.push(("height", PayloadValue::Number(1.0)));
                    }
                    Some(payload)
                }
                Command::ReadClipboardFiles { id } => Some(vec![
                    ("id", PayloadValue::Number(*id as f64)),
                    ("has", PayloadValue::Bool(true)),
                    (
                        "files",
                        PayloadValue::Str("file:///tmp/a%20b.txt\nfile:///tmp/c/".into()),
                    ),
                ]),
                _ => continue,
            };
            if let Some(payload) = payload {
                control.dispatch_event(ROOT_ID, EventKind::Clipboard, EventPayload::Map(payload));
            }
            commands.push(command.clone());
        }
        shows(
            batch,
            "false 2x1 104,105 file:///tmp/a%20b.txt file:///tmp/c/",
        )
    });
    assert_eq!(
        commands,
        [
            Command::ReadClipboardImage {
                id: 1,
                has_only: true
            },
            Command::SetClipboardImage("data:image/png;base64,aGk=".into()),
            Command::ReadClipboardImage {
                id: 2,
                has_only: false
            },
            Command::ReadClipboardFiles { id: 3 },
        ]
    );
}

/// The image functions, as each settles: `ok` and the value, or the
/// error's class and `code`.
const CLIPBOARD_IMAGE_TEXT_ONLY: &str = r#"import { mount, signal, Text } from "nsh";
import { Clipboard } from "nsh";

const shown = signal("waiting");
const settled = (p: Promise<unknown>) =>
  p.then(
    (value) => `ok ${value}`,
    (e) => `${e.name} ${e.code}`,
  );
setTimeout(async () => {
  const results = await Promise.all([
    settled(Clipboard.writeImage("data:image/png;base64,aGk=")),
    settled(Clipboard.readImage()),
    settled(Clipboard.hasImage()),
  ]);
  shown.set(results.join(" | "));
}, 0);

mount(() => <Text>{shown()}</Text>);
"#;

/// A platform built outside NSH that says so
/// (`Environment::clipboard_images`) holds text only on the clipboard.
#[test]
fn clipboard_images_are_unavailable_where_the_clipboard_holds_text_only() {
    {
        let (os, platform, clipboard_images) =
            (nsh_engine::Os::Ios, Some("miniprogram"), Some(false));
        let (_engine, rx) = start_in(
            CLIPBOARD_IMAGE_TEXT_ONLY,
            Environment {
                os,
                platform,
                clipboard_images,
                ..Environment::default()
            },
        );
        // Writing and reading reject, `hasImage` answers no; nothing reaches
        // the platform.
        let wanted = "Error ERR_FEATURE_UNAVAILABLE_ON_PLATFORM | Error ERR_FEATURE_UNAVAILABLE_ON_PLATFORM | ok false";
        let mut commands = 0;
        let batches = until(&rx, |batch| {
            commands += batch
                .items
                .iter()
                .filter(|i| {
                    matches!(
                        i,
                        MountItem::Command {
                            id: ROOT_ID,
                            command: Command::SetClipboardImage(_)
                                | Command::ReadClipboardImage { .. },
                        }
                    )
                })
                .count();
            shows(batch, wanted)
        });
        assert!(batches.iter().any(|b| shows(b, wanted)), "{os:?} {wanted}");
        assert_eq!(commands, 0, "an image call reached the platform on {os:?}");
    }
}

/// Android's backend reads and writes clipboard images (`ClipboardReads.java`):
/// its image calls reach the platform.
#[test]
fn android_clipboard_images_reach_the_platform() {
    let (_engine, rx) = start_in(
        CLIPBOARD_IMAGE_TEXT_ONLY,
        Environment {
            os: nsh_engine::Os::Android,
            ..Environment::default()
        },
    );
    let (mut wrote, mut read) = (false, false);
    until(&rx, |batch| {
        for item in &batch.items {
            match item {
                MountItem::Command {
                    id: ROOT_ID,
                    command: Command::SetClipboardImage(_),
                } => wrote = true,
                MountItem::Command {
                    id: ROOT_ID,
                    command: Command::ReadClipboardImage { .. },
                } => read = true,
                _ => {}
            }
        }
        wrote && read
    });
    assert!(wrote && read, "writeImage {wrote}, readImage {read}");
}

const CLIPBOARD_REFUSED: &str = r#"import { mount, signal, Text } from "nsh";
import { Clipboard } from "nsh";

const shown = signal("waiting");
setTimeout(async () => {
  const read = () =>
    Clipboard.readText().then(
      (text) => `resolved "${text}"`,
      (e) => `${e.name} ${e.code} ${e.permission}`,
    );
  const refused = await read();
  const empty = await read();
  shown.set(`${refused} | ${empty}`);
}, 0);

mount(() => <Text>{shown()}</Text>);
"#;

#[test]
fn clipboard_text_the_person_refuses_rejects() {
    // iOS's paste prompt answered with Don't Allow Paste: the board holds
    // text, none was read. Then an empty board, which still reads "".
    let (engine, rx) = start(CLIPBOARD_REFUSED);
    let control = engine.control();
    let wanted = r#"Error ERR_ACCESS_DENIED clipboard | resolved """#;
    let mut reads = 0;
    let batches = until(&rx, |batch| {
        for item in &batch.items {
            if let MountItem::Command {
                id: ROOT_ID,
                command:
                    Command::ReadClipboard {
                        id,
                        has_only: false,
                    },
            } = item
            {
                reads += 1;
                let mut payload = vec![
                    ("id", PayloadValue::Number(*id as f64)),
                    ("has", PayloadValue::Bool(false)),
                ];
                if reads == 1 {
                    payload.push(("denied", PayloadValue::Bool(true)));
                }
                control.dispatch_event(ROOT_ID, EventKind::Clipboard, EventPayload::Map(payload));
            }
        }
        shows(batch, wanted)
    });
    assert!(batches.iter().any(|b| shows(b, wanted)), "{wanted}");
    assert_eq!(reads, 2);
}

const CLIPBOARD_IMAGE_TOO_LARGE: &str = r#"import { mount, signal, Text } from "nsh";
import { Clipboard } from "nsh";

const shown = signal("waiting");
setTimeout(async () => {
  const has = await Clipboard.hasImage();
  const read = await Clipboard.readImage().then(
    () => "resolved",
    (e) => `${e.name} ${e.code} ${e.message}`,
  );
  shown.set(`${has} ${read}`);
}, 0);

mount(() => <Text>{shown()}</Text>);
"#;

#[test]
fn clipboard_images_over_the_limit_reject() {
    let (engine, rx) = start(CLIPBOARD_IMAGE_TOO_LARGE);
    let control = engine.control();
    // A 50 MiB image: the platform answers its size, not its bytes.
    let size = 50 << 20;
    let wanted = format!(
        "true Error ERR_NSH_QUOTA_EXCEEDED Clipboard.readImage: the clipboard's image is {size} bytes (50 MB), over the 48 MB an app reads"
    );
    let batches = until(&rx, |batch| {
        for item in &batch.items {
            if let MountItem::Command {
                id: ROOT_ID,
                command: Command::ReadClipboardImage { id, has_only },
            } = item
            {
                let mut payload = vec![
                    ("id", PayloadValue::Number(*id as f64)),
                    ("has", PayloadValue::Bool(true)),
                ];
                if !has_only {
                    payload.push(("tooLarge", PayloadValue::Number(size as f64)));
                }
                control.dispatch_event(ROOT_ID, EventKind::Clipboard, EventPayload::Map(payload));
            }
        }
        shows(batch, &wanted)
    });
    assert!(batches.iter().any(|b| shows(b, &wanted)), "{wanted}");
}

const PICKER: &str = r#"import { mount, signal, Text } from "nsh";
import { Picker } from "nsh";

const shown = signal("");
setTimeout(async () => {
  const images = await Picker.pickImages({ multiple: true, limit: 3, maxDimension: 1024 });
  const [{ file, size }] = images;
  const bytes = await file.bytes();
  const url = URL.createObjectURL(file);
  shown.set(
    `${images.length} ${file instanceof File} ${file.name} ${file.type} ${file.size} ${size.width}x${size.height} ${bytes.slice(1, 4).join(",")} ${url.startsWith("blob:")} ${file.lastModified}`,
  );
}, 0);

mount(() => <Text>{shown()}</Text>);
"#;

#[test]
fn picked_images_reach_js_as_files() {
    let (engine, rx) = start(PICKER);
    let control = engine.control();
    let mut asked = None;
    until(&rx, |batch| {
        for item in &batch.items {
            if let MountItem::Command {
                id: ROOT_ID,
                command: Command::PickImages { id, request },
            } = item
            {
                asked = Some(*request);
                let mut file = nsh_core::picker::PickedFile::new(
                    "IMG_0042.HEIC",
                    "image/jpeg",
                    nsh_core::ImageData::new(vec![0xff, 0xd8, 0xff, 0xe0, 0, 0]),
                );
                file.size = Size::new(
                    nsh_core::geometry::DevicePixels(1024),
                    nsh_core::geometry::DevicePixels(768),
                );
                file.last_modified = Some(
                    std::time::UNIX_EPOCH + std::time::Duration::from_millis(1_700_000_000_000),
                );
                control.dispatch_event(
                    ROOT_ID,
                    EventKind::Pick,
                    EventPayload::Picked {
                        id: *id,
                        files: vec![file],
                    },
                );
            }
        }
        shows(
            batch,
            "1 true IMG_0042.jpg image/jpeg 6 1024x768 216,255,224 true 1700000000000",
        )
    });
    let asked = asked.expect("a pick");
    assert_eq!(asked.limit, 3);
    assert_eq!(
        asked.max_dimension,
        Some(nsh_core::geometry::DevicePixels(1024))
    );
}

const FILE_PICKER: &str = r#"import { mount, signal, Text } from "nsh";
import { Picker } from "nsh";

const shown = signal("");
setTimeout(async () => {
  const files = await Picker.pickFiles({
    multiple: true,
    limit: 2,
    filters: [{ name: "Documents", extensions: [".PDF", "*.md"] }],
  });
  const [{ file }] = files;
  const text = await file.text();
  const url = URL.createObjectURL(file);
  shown.set(
    `${files.length} ${file instanceof File} ${file.name} ${file.type} ${file.size} ${text} ${url.startsWith("blob:")}`,
  );
}, 0);

mount(() => <Text>{shown()}</Text>);
"#;

#[test]
fn picked_files_reach_js_with_their_names_and_bytes() {
    let (engine, rx) = start(FILE_PICKER);
    let control = engine.control();
    let mut asked = None;
    until(&rx, |batch| {
        for item in &batch.items {
            if let MountItem::Command {
                id: ROOT_ID,
                command: Command::PickFiles { id, request },
            } = item
            {
                asked = Some(request.clone());
                let mut file = nsh_core::picker::PickedFile::default();
                file.name = "/tmp/report.final.pdf".into();
                file.data = nsh_core::ImageData::new(b"%PDF".to_vec());
                control.dispatch_event(
                    ROOT_ID,
                    EventKind::Pick,
                    EventPayload::Picked {
                        id: *id,
                        files: vec![file.clone(), file.clone(), file],
                    },
                );
            }
        }
        shows(batch, "2 true report.final.pdf application/pdf 4 %PDF true")
    });
    let asked = asked.expect("a pick");
    assert_eq!(asked.limit, 2);
    assert_eq!(asked.filters[0].name, "Documents");
    assert_eq!(asked.filters[0].extensions, ["pdf", "md"]);
}

const FILE_PICKER_LIMIT: &str = r#"import { mount, signal, Text } from "nsh";
import { Picker } from "nsh";

const shown = signal("");
setTimeout(async () => {
  const refused = await Picker.pickFiles({ maxSize: -1 }).catch((e) => e.name);
  const files = await Picker.pickFiles({ multiple: true, maxSize: 4 });
  shown.set(
    `${refused} ` +
      files.map((f) => `${f.name}:${f.type}:${f.size}:${f.status}:${f.file === null ? "none" : f.file.size}`).join(" "),
  );
}, 0);

mount(() => <Text>{shown()}</Text>);
"#;

#[test]
fn picked_files_past_the_apps_limit_reach_js_unread() {
    let (engine, rx) = start(FILE_PICKER_LIMIT);
    let control = engine.control();
    let mut asked = None;
    until(&rx, |batch| {
        for item in &batch.items {
            if let MountItem::Command {
                id: ROOT_ID,
                command: Command::PickFiles { id, request },
            } = item
            {
                asked = Some(request.clone());
                let read = |name: &str, bytes: &[u8]| {
                    let mut file = nsh_core::picker::PickedFile::default();
                    file.name = name.into();
                    file.data = nsh_core::ImageData::new(bytes.to_vec());
                    file
                };
                // Read, read but past the limit (a platform that could not
                // tell its size first), and not read.
                let files = vec![
                    read("a.txt", b"abcd"),
                    read("b.txt", b"abcde"),
                    nsh_core::picker::PickedFile::too_large("clip.mp4", "", 400_000_000),
                ];
                control.dispatch_event(
                    ROOT_ID,
                    EventKind::Pick,
                    EventPayload::Picked { id: *id, files },
                );
            }
        }
        shows(
            batch,
            "RangeError a.txt:text/plain:4:read:4 b.txt:text/plain:5:tooLarge:none \
             clip.mp4:video/mp4:400000000:tooLarge:none",
        )
    });
    assert_eq!(asked.expect("a pick").max_size, Some(4));
}

const FILE_DIALOG_APP: &str = r#"import { mount, signal, Text } from "nsh";
import { FileDialog } from "nsh/desktop";
import { readdir, readFile, writeFile } from "fs/promises";

const shown = signal("");
setTimeout(async () => {
  const out: string[] = [];
  const before = await readdir(globalThis.FOLDER).then(() => "read", (e) => e.code);
  out.push(`before:${before}`);
  const cancelled = await FileDialog.openFolder();
  out.push(`cancelled:${cancelled}`);
  const empty = await FileDialog.openFolder();
  out.push(`empty:${empty ? (await readdir(empty)).length : "null"}`);
  const folder = await FileDialog.openFolder();
  const names = folder ? await readdir(folder) : [];
  const deep = folder ? await readFile(`${folder}/sub/deep.txt`, "utf8") : "";
  out.push(`big:${names.length}:${deep}`);
  const outside = await readFile(`${folder}/../secret.txt`, "utf8").then(() => "read", (e) => e.code);
  out.push(`outside:${outside}`);
  const pickedFiles = await FileDialog.openFiles();
  const fileContents = await Promise.all(pickedFiles.map((p) => readFile(p, "utf8")));
  out.push(`files:${fileContents.join(",")}`);
  const savedCancelled = await FileDialog.saveFile({ fileName: "Export.md" });
  out.push(`saveCancel:${savedCancelled}`);
  const savePath = await FileDialog.saveFile({ fileName: "Export.md" });
  if (savePath) {
    await writeFile(savePath, "saved-content");
    const roundTrip = await readFile(savePath, "utf8");
    out.push(`saved:${roundTrip}`);
    const siblingWrite = await writeFile(`${savePath}.other`, "no").then(() => "wrote", (e) => e.code);
    out.push(`sibling:${siblingWrite}`);
  }
  const refused = await FileDialog.openFile({ filters: [{ name: "None", extensions: [] }] }).catch((e) => e.name);
  const relative = await FileDialog.openFolder({ directory: "docs" }).catch((e) => e.name);
  out.push(`${refused} ${relative}`);
  shown.set(out.join(" "));
}, 0);

mount(() => <Text>{shown()}</Text>);
"#;

/// `FileDialog` on a desktop: `openFolder` returns `null` when cancelled,
/// grants read access below a picked folder (empty or large) while keeping
/// siblings out of reach; `openFiles` grants exact file reads; `saveFile`
/// grants exact write + read access to the chosen destination path while
/// keeping sibling writes out of reach.
#[test]
fn file_dialog_grants_picked_and_saved_paths() {
    let dir = std::env::temp_dir().join(format!("nsh-file-dialog-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let empty = dir.join("empty");
    let big = dir.join("big");
    let save_dir = dir.join("export");
    std::fs::create_dir_all(&empty).unwrap();
    std::fs::create_dir_all(big.join("sub")).unwrap();
    std::fs::create_dir_all(&save_dir).unwrap();
    for i in 0..500 {
        std::fs::write(big.join(format!("f{i}.txt")), "x").unwrap();
    }
    std::fs::write(big.join("sub/deep.txt"), "deep").unwrap();
    std::fs::write(dir.join("secret.txt"), "no").unwrap();
    let note_a = dir.join("a.txt");
    let note_b = dir.join("b.txt");
    std::fs::write(&note_a, "alpha").unwrap();
    std::fs::write(&note_b, "beta").unwrap();
    let save_target = save_dir.join("Export.md");
    let app = FILE_DIALOG_APP.replace(
        "globalThis.FOLDER",
        &format!("{:?}", big.display().to_string()),
    );
    let (engine, rx) = start_with(
        &app,
        Environment {
            os: nsh_engine::Os::Linux,
            file_requests: true,
            ..Environment::default()
        },
        Some(r#"{ "picker": true }"#),
        None,
    );
    let control = engine.control();
    let mut answers = vec![
        vec![],
        vec![empty.clone()],
        vec![big.clone()],
        vec![note_a.clone(), note_b.clone()],
        vec![],
        vec![save_target.clone()],
    ]
    .into_iter();
    let mut open_requests = Vec::new();
    let mut save_requests = 0usize;
    let wanted = "before:ERR_ACCESS_DENIED cancelled:null empty:0 big:501:deep outside:ERR_ACCESS_DENIED files:alpha,beta saveCancel:null saved:saved-content sibling:ERR_ACCESS_DENIED RangeError TypeError";
    let batches = until(&rx, |batch| {
        for item in &batch.items {
            if let MountItem::Command {
                id: ROOT_ID,
                command: Command::FileRequest { id, request },
            } = item
            {
                match request.as_ref() {
                    nsh_core::file_dialog::FileRequest::OpenDialog(dialog) => {
                        open_requests.push((dialog.kind, dialog.multiple));
                    }
                    nsh_core::file_dialog::FileRequest::SaveDialog(_) => {
                        save_requests += 1;
                    }
                    _ => {}
                }
                control.dispatch_event(
                    ROOT_ID,
                    EventKind::FileRequest,
                    EventPayload::file_answer(*id, answers.next().unwrap_or_default()),
                );
            }
        }
        shows(batch, wanted)
    });
    assert!(batches.iter().any(|b| shows(b, wanted)), "{batches:?}");
    assert_eq!(
        open_requests,
        [
            (nsh_core::file_dialog::OpenDialogKind::Folders, false),
            (nsh_core::file_dialog::OpenDialogKind::Folders, false),
            (nsh_core::file_dialog::OpenDialogKind::Folders, false),
            (nsh_core::file_dialog::OpenDialogKind::Files, true),
        ]
    );
    assert_eq!(save_requests, 2);
    assert_eq!(
        std::fs::read_to_string(&save_target).unwrap(),
        "saved-content"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `FileDialog` is desktop-only: iOS, Android and the web reject every
/// method at once without asking the platform.
#[test]
fn file_dialog_is_desktop_only() {
    const APP: &str = r#"import { mount, signal, Text } from "nsh";
import { FileDialog } from "nsh/desktop";
const shown = signal("");
setTimeout(async () => {
  const results = await Promise.all([
    FileDialog.openFile().then(() => "ok", (e) => e.code),
    FileDialog.openFiles().then(() => "ok", (e) => e.code),
    FileDialog.openFolder().then(() => "ok", (e) => e.code),
    FileDialog.openFolders().then(() => "ok", (e) => e.code),
    FileDialog.saveFile().then(() => "ok", (e) => e.code),
  ]);
  shown.set(results.join(" "));
}, 0);
mount(() => <Text>{shown()}</Text>);
"#;
    let wanted = "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM ERR_FEATURE_UNAVAILABLE_ON_PLATFORM ERR_FEATURE_UNAVAILABLE_ON_PLATFORM ERR_FEATURE_UNAVAILABLE_ON_PLATFORM ERR_FEATURE_UNAVAILABLE_ON_PLATFORM";
    for os in [
        nsh_engine::Os::Ios,
        nsh_engine::Os::Android,
        nsh_engine::Os::Web,
    ] {
        let (_engine, rx) = start_in(
            APP,
            Environment {
                os,
                file_requests: os != nsh_engine::Os::Web,
                ..Environment::default()
            },
        );
        let batches = until(&rx, |batch| {
            for item in &batch.items {
                if let MountItem::Command {
                    id: ROOT_ID,
                    command: Command::FileRequest { .. },
                } = item
                {
                    panic!("{os:?}: FileDialog must not send FileRequest off desktops");
                }
            }
            shows(batch, wanted)
        });
        assert!(
            batches.iter().any(|b| shows(b, wanted)),
            "{os:?} {batches:?}"
        );
    }
}

const PASTE_LIMIT: &str = r#"import { mount, signal, Text, View } from "nsh";
import { Input } from "nsh/base";

const shown = signal("");

mount(() => (
  <View>
    <Input
      testID="field"
      pasteMaxSize={4}
      onPaste={(e) =>
        shown.set(
          `read ${e.files.map((f) => `${f.name}:${f.size}`).join(",")} ` +
            `unread ${e.tooLarge.map((f) => `${f.name}:${f.type}:${f.size}`).join(",")}`,
        )
      }
    />
    <Text>{shown()}</Text>
  </View>
));
"#;

#[test]
fn pasted_files_past_the_inputs_limit_reach_js_unread() {
    let (engine, rx) = start(PASTE_LIMIT);
    let control = engine.control();
    let mut field = None;
    let mut config = None;
    until(&rx, |batch| {
        for item in &batch.items {
            if let MountItem::Input { id, config: c } = item {
                field = Some(*id);
                config = Some(c.clone());
            }
        }
        field.is_some()
    });
    let field = field.expect("the field");
    // The platform reads up to the limit before it reads a file.
    assert_eq!(config.expect("its config").paste_max_size, Some(4));
    let mut paste = nsh_core::PasteEvent::new("");
    // Read, read but past the limit (a platform that could not tell its
    // size first), and not read.
    paste.files = vec![
        nsh_core::PastedFile::new("a.txt", "text/plain", b"abcd".to_vec()),
        nsh_core::PastedFile::new("b.txt", "text/plain", b"abcde".to_vec()),
    ];
    paste.too_large = vec![nsh_core::PastedFile::too_large(
        "clip.mp4",
        "video/mp4",
        400_000_000,
    )];
    control.dispatch_event(
        field,
        EventKind::Paste,
        EventPayload::Paste(Box::new(paste)),
    );
    let wanted = "read a.txt:4 unread clip.mp4:video/mp4:400000000,b.txt:text/plain:5";
    let batches = until(&rx, |batch| shows(batch, wanted));
    assert!(batches.iter().any(|b| shows(b, wanted)), "{wanted}");
}

const PICK: &str = r#"import { mount, signal, Text } from "nsh";
import { Picker } from "nsh";

const shown = signal("waiting");
setTimeout(() => {
  Picker.pickImages().then(
    (images) => shown.set(`picked ${images.length}`),
    (e) => shown.set(`rejected ${e.name} ${e.code} ${e.permission}`),
  );
}, 0);

mount(() => <Text>{shown()}</Text>);
"#;

#[test]
fn the_picker_needs_its_capability() {
    let (_engine, rx) = start_with(PICK, Environment::default(), Some("{}"), None);
    let wanted = "rejected Error ERR_ACCESS_DENIED picker";
    let mut asked = false;
    let batches = until(&rx, |batch| {
        asked |= batch.items.iter().any(|i| {
            matches!(
                i,
                MountItem::Command {
                    command: Command::PickImages { .. },
                    ..
                }
            )
        });
        shows(batch, wanted)
    });
    assert!(batches.iter().any(|b| shows(b, wanted)));
    assert!(!asked, "a refused pick reached the platform");
}

#[test]
fn a_cancelled_pick_resolves_empty() {
    let (engine, rx) = start_with(
        PICK,
        Environment::default(),
        Some(r#"{ "picker": true }"#),
        None,
    );
    let control = engine.control();
    let batches = until(&rx, |batch| {
        for item in &batch.items {
            if let MountItem::Command {
                id: ROOT_ID,
                command: Command::PickImages { id, .. },
            } = item
            {
                control.dispatch_event(
                    ROOT_ID,
                    EventKind::Pick,
                    EventPayload::Picked {
                        id: *id,
                        files: Vec::new(),
                    },
                );
            }
        }
        shows(batch, "picked 0")
    });
    assert!(batches.iter().any(|b| shows(b, "picked 0")));
}

const INPUT_TRAITS: &str = r##"import { mount, Text } from "nsh";
import { Input } from "nsh/base";

mount(() => (
  <>
    <Input keyboardType="numeric" ios={{ keyboardAppearance: "dark" }} />
    <Input
      keyboardType="numbers-and-punctuation"
      masked
      readonly
      multiline
      style={{ placeholderColor: "#00ff00", selectionColor: "#0000ff" }}
    />
    <Input class="placeholder:text-white selection:bg-black" />
    <Text style={{ userSelect: "text", selectionColor: "#ff0000" }}>Pick me</Text>
  </>
));
"##;

#[test]
fn inputs_and_selectable_text_carry_their_traits() {
    let (_engine, rx) = start(INPUT_TRAITS);
    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first frame");
    let inputs: Vec<_> = first
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Input { config, .. } => Some(config.clone()),
            _ => None,
        })
        .collect();
    let traits: Vec<_> = inputs
        .iter()
        .map(|c| (c.keyboard, c.keyboard_appearance))
        .collect();
    assert_eq!(
        traits,
        [
            (KeyboardType::Numeric, KeyboardAppearance::Dark),
            (
                KeyboardType::NumbersAndPunctuation,
                KeyboardAppearance::Default
            ),
            (KeyboardType::Default, KeyboardAppearance::Default),
        ]
    );
    let c = &inputs[1];
    assert!(c.secure && !c.editable && c.multiline);
    assert_eq!(c.placeholder_color, nsh_core::Color::parse("#00ff00"));
    assert_eq!(c.selection_color, nsh_core::Color::parse("#0000ff"));
    assert!(!inputs[0].secure && inputs[0].editable && inputs[0].placeholder_color.is_none());
    assert_eq!(
        inputs[2].placeholder_color,
        nsh_core::Color::parse("#ffffff")
    );
    assert_eq!(inputs[2].selection_color, nsh_core::Color::parse("#000000"));
    let text = first
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Text { text, .. } if text.text == "Pick me" => Some(text.clone()),
            _ => None,
        })
        .expect("the text");
    assert!(text.is_selectable());
    assert_eq!(
        text.selection_color,
        Some(nsh_core::Color::rgba(255, 0, 0, 255))
    );
}

const ROWS: &str = r#"import { mount, Text } from "nsh";
import { Group, ListView } from "test/ui";

const rows = Array.from({ length: 100 }, (_, i) => ({ id: i, label: `Row ${i}` }));

mount(() => (
  <ListView
    each={rows}
    header={() => (
      <Group>
        <Text>First</Text>
        <Text>Second</Text>
      </Group>
    )}
  >
    {(row) => <Text>{row().label}</Text>}
  </ListView>
));
"#;

#[test]
fn components_place_the_apps_children_and_rows() {
    let (_engine, rx) = start(ROWS);
    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first frame");
    let parent_of = |id| {
        first.items.iter().find_map(|i| match i {
            MountItem::Insert { parent, child, .. } if *child == id => Some(*parent),
            _ => None,
        })
    };
    let frame = |id| {
        first.items.iter().find_map(|i| match i {
            MountItem::Frame { id: f, frame } if *f == id => Some(*frame),
            _ => None,
        })
    };
    let top_border = |id| {
        first.items.iter().any(|i| {
            matches!(i, MountItem::ViewStyle { id: v, style } if *v == id && style.borders.widths.top.0 == 1.0)
        })
    };
    let a = parent_of(text_ids(&first, "First").expect("First")).unwrap();
    let b = parent_of(text_ids(&first, "Second").expect("Second")).unwrap();
    assert!(a % 2 == 1 && b % 2 == 1 && a != b);
    assert!(!top_border(a) && top_border(b));
    let row0 = parent_of(text_ids(&first, "Row 0").expect("Row 0")).unwrap();
    let row1 = parent_of(text_ids(&first, "Row 1").expect("Row 1")).unwrap();
    assert!(row0 % 2 == 1 && row1 % 2 == 1);
    assert_eq!(
        frame(text_ids(&first, "Row 0").unwrap()).map(|f| f.origin.x.0),
        Some(16.0)
    );
    assert!(!top_border(row0) && top_border(row1));
    assert!(text_ids(&first, "Row 99").is_none());
}

const STEPPER: &str = r#"import { mount, signal, Text, View } from "nsh";
import { Stepper } from "test/ui";

const changes = signal(0);
mount(() => (
  <View>
    <Stepper defaultValue={5} min={0} max={100} onChange={() => changes.update((c) => c + 1)} />
    <Text>{`changes ${changes()}`}</Text>
  </View>
));
"#;

const STATUS_BAR: &str = r##"import { signal, mount, View } from "nsh";
import { Dialog, NavPage, NavStack, createNavStack } from "nsh/base";

type Route = { name: string };
const nav = createNavStack<Route>([{ name: "home" }]);
const home = signal<"auto" | "dark">("dark");
const open = signal(false);
// Each step waits for the one before it: timers of their own come due
// together on a busy machine and run in one turn.
const steps = [
  () => nav.push({ name: "detail" }),
  () => home.set("auto"),
  () => open.set(true),
  () => open.set(false),
  () => nav.pop(),
];
const next = () => {
  steps.shift()?.();
  if (steps.length) setTimeout(next, 30);
};
setTimeout(next, 30);

mount(() => (
  <View style={{ flex: 1 }}>
    <NavStack state={nav} style={{ flex: 1 }}>
      {(route) => (
        <NavPage
          title={route.name}
          statusBar={route.name === "home" ? { foreground: home() } : { foreground: "light" }}
        >
          <View />
        </NavPage>
      )}
    </NavStack>
    <Dialog open={open()} statusBar={{ hidden: true }}>
      <View />
    </Dialog>
  </View>
));
"##;

const STATUS_BAR_DEFAULT: &str = r##"import { signal, mount, View } from "nsh";
import { Dialog } from "nsh/base";

const open = signal(false);
setTimeout(() => {
  open.set(true);
  setTimeout(() => open.set(false), 30);
}, 30);

mount(() => (
  <View>
    <Dialog open={open()} statusBar={{ hidden: false }}>
      <View />
    </Dialog>
  </View>
));
"##;

const ORIENTATIONS: &str = r##"import { signal, mount, View } from "nsh";
import { NavPage, NavStack, createNavStack } from "nsh/base";

type Route = { name: string };
const a = createNavStack<Route>([{ name: "home" }]);
const b = createNavStack<Route>([{ name: "more" }]);
const tab = signal<"a" | "b">("b");
const steps = [
  () => b.push({ name: "viewer" }),
  () => tab.set("a"),
  () => tab.set("b"),
  () => b.pop(),
];
let step = 0;

const page = (route: Route) => (
  <NavPage
    title={route.name}
    android={{
      supportedOrientations:
        route.name === "home" ? ["portrait"] : route.name === "viewer" ? ["landscape"] : undefined,
    }}
  >
    <View />
  </NavPage>
);

mount(() => (
  <View style={{ flex: 1 }}>
    <View onPress={() => steps[step++]()} />
    <View style={{ flex: 1, display: tab() === "a" ? "flex" : "none" }}>
      <NavStack state={a} style={{ flex: 1 }}>{page}</NavStack>
    </View>
    <View style={{ flex: 1, display: tab() === "b" ? "flex" : "none" }}>
      <NavStack state={b} style={{ flex: 1 }}>{page}</NavStack>
    </View>
  </View>
));
"##;

/// A page's `supportedOrientations` decide while it is the most recently
/// shown one with a setting that is displayed: a page kept in a tab that
/// is not shown (`display: none`) does not.
#[test]
fn the_page_shown_decides_the_orientations() {
    use nsh_core::{ModalConfig as M, platform::Os};

    let (engine, rx) = start_in(
        ORIENTATIONS,
        Environment {
            os: Os::Android,
            ..Environment::default()
        },
    );
    let orientation = |item: &MountItem| match item {
        MountItem::Command {
            id: ROOT_ID,
            command: Command::Orientations(bits),
        } => Some(*bits),
        _ => None,
    };
    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first frame");
    let next = first
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the step trigger");
    assert_eq!(
        first.items.iter().find_map(orientation),
        None,
        "the hidden page does not set portrait"
    );

    // Wait for each native command before taking the next step; wall-clock
    // timers can become due together and coalesce into one commit.
    let landscape = M::LANDSCAPE_LEFT | M::LANDSCAPE_RIGHT;
    for expected in [landscape, M::PORTRAIT, landscape, 0] {
        engine
            .control()
            .dispatch_event(next, EventKind::Press, EventPayload::None);
        let batches = until(&rx, |batch| {
            batch.items.iter().any(|item| orientation(item).is_some())
        });
        let sent: Vec<_> = batches
            .iter()
            .flat_map(|batch| &batch.items)
            .filter_map(orientation)
            .collect();
        assert_eq!(sent, [expected]);
    }
}

const BACK: &str = r#"import { mount, signal, Text } from "nsh";
import { BackHandler } from "nsh/mobile";

const presses = signal(0);
BackHandler.on("press", () => {
  presses.update((p) => p + 1);
  // The first press is handled, the second one leaves the app.
  return presses() === 1;
});

mount(() => <Text>{`presses ${presses()}`}</Text>);
"#;

const BACK_PROGRESS: &str = r#"import { mount, signal, Text } from "nsh";
import { BackHandler } from "nsh/mobile";

const step = signal("none");
const stop = BackHandler.on("progress", (e) => {
  step.set(`${e.phase} ${e.progress} ${e.edge ?? "-"}`);
  if (e.phase === "end") stop();
});

mount(() => <Text>{`step ${step()}`}</Text>);
"#;

const FIELD: &str = r#"import { mount, signal, Text, View } from "nsh";
import { TextField } from "test/ui";

const name = signal("Ada");
mount(() => (
  <View>
    <TextField value={name()} onChange={({ value }: { value: string }) => name.set(value)} />
    <Text>{`name ${name()}`}</Text>
  </View>
));
"#;

const APPEARANCE: &str = r#"import { mount, Text, View } from "nsh";
import { colorScheme, setColorScheme } from "nsh";

setTimeout(() => setColorScheme("light"), 20);

mount(() => (
  <View class="bg-white dark:bg-black">
    <Text>{`scheme ${colorScheme()}`}</Text>
  </View>
));
"#;

#[test]
fn the_apps_appearance_overrides_the_systems() {
    let (_engine, rx) = start_with(
        APPEARANCE,
        Environment::default(),
        None,
        Some(r#"{ "appearance": "dark" }"#),
    );
    let background = |batches: &[MountBatch]| {
        batches
            .iter()
            .flat_map(|b| &b.items)
            .rev()
            .find_map(|i| match i {
                MountItem::ViewStyle { style, .. } if style.background_color.0 & 0xff == 0xff => {
                    Some(style.background_color)
                }
                _ => None,
            })
    };
    // Dark from the start, though the system is light.
    let first = until(&rx, |b| shows(b, "scheme dark"));
    assert!(first.iter().any(|b| shows(b, "scheme dark")));
    assert_eq!(background(&first), Some(nsh_core::Color(0x0000_00ff)));
    assert!(first.iter().flat_map(|b| &b.items).any(|i| matches!(
        i,
        MountItem::Appearance {
            appearance: nsh_core::platform::Appearance::Dark
        }
    )));
    // `setColorScheme` switches at once.
    let later = until(&rx, |b| shows(b, "scheme light"));
    assert!(later.iter().any(|b| shows(b, "scheme light")), "{later:?}");
    assert_eq!(background(&later), Some(nsh_core::Color(0xffff_ffff)));
}

const ACCENT: &str = r#"import { accentColor, mount, setColorScheme, Text } from "nsh";

setTimeout(() => setColorScheme("light"), 20);

mount(() => <Text>{`accent ${accentColor()}`}</Text>);
"#;

#[test]
fn the_accent_color_is_the_shade_of_the_appearance_shown() {
    let accent = Environment {
        accent_color: Some(nsh_core::element::AdaptiveColor::rgb(0x005fb8, 0x60cdff)),
        ..Environment::default()
    };
    let (_engine, rx) = start_with(ACCENT, accent, None, Some(r#"{ "appearance": "dark" }"#));
    // The app's dark appearance over the system's light, then light again.
    let first = until(&rx, |b| shows(b, "accent #60CDFF"));
    assert!(
        first.iter().any(|b| shows(b, "accent #60CDFF")),
        "{first:?}"
    );
    let later = until(&rx, |b| shows(b, "accent #005FB8"));
    assert!(
        later.iter().any(|b| shows(b, "accent #005FB8")),
        "{later:?}"
    );
    // A system without one.
    let (_engine, rx) = start_with(ACCENT, Environment::default(), None, None);
    let none = until(&rx, |b| shows(b, "accent null"));
    assert!(none.iter().any(|b| shows(b, "accent null")), "{none:?}");
}

const RUST_APPEARANCE: &str = r#"import { accentColor, colorScheme, mount, Text, View } from "nsh";
import { ThemeToggle } from "test/ui";

mount(() => (
  <View>
    <ThemeToggle />
    <Text>{`js ${colorScheme()} ${accentColor()}`}</Text>
  </View>
));
"#;

#[test]
fn rust_set_color_scheme_updates_js_color_scheme_and_accent() {
    let accent = Environment {
        color_scheme: nsh_core::platform::ColorScheme::Dark,
        accent_color: Some(nsh_core::element::AdaptiveColor::rgb(0x005fb8, 0x60cdff)),
        ..Environment::default()
    };
    let (engine, rx) = start_with(RUST_APPEARANCE, accent, None, None);
    let first = until(&rx, |b| shows(b, "js dark #60CDFF"));
    let toggle = first
        .iter()
        .flat_map(|b| &b.items)
        .find_map(|item| match item {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("ThemeToggle button");
    engine
        .control()
        .dispatch_event(toggle, EventKind::Press, EventPayload::None);
    let after_light = until(&rx, |b| shows(b, "js light #005FB8"));
    assert!(
        after_light.iter().any(|b| shows(b, "js light #005FB8")),
        "{after_light:?}"
    );
    engine
        .control()
        .dispatch_event(toggle, EventKind::Press, EventPayload::None);
    let after_dark = until(&rx, |b| shows(b, "js dark #60CDFF"));
    assert!(
        after_dark.iter().any(|b| shows(b, "js dark #60CDFF")),
        "{after_dark:?}"
    );
}

const FONT_SCALE: &str = r#"import { colorScheme, fontScale, mount, setFontScale, signal, Text, View } from "nsh";

const refused = [0, -1, NaN, Infinity, 1e300, "large", null].map((scale) => {
  try {
    setFontScale(scale as number);
    return "taken";
  } catch (e) {
    return (e as Error).name;
  }
});
const steps = [1.3, "system"] as const;
const step = signal(0);

mount(() => (
  <View
    onPress={() => {
      setFontScale(steps[step()]);
      step.set(step() + 1);
    }}
  >
    <Text>{`scale ${fontScale()} ${colorScheme()}`}</Text>
    <Text>Sample</Text>
    <Text>{`refused ${refused.join(" ")}`}</Text>
  </View>
));
"#;

/// The app's text size holds whatever the platform reports until it
/// follows the system's again.
#[test]
fn the_apps_font_scale_overrides_the_systems() {
    let (engine, rx) = start(FONT_SCALE);
    // The size `Sample` was last laid out at.
    let sample = |batches: &[MountBatch]| {
        batches
            .iter()
            .flat_map(|b| &b.items)
            .rev()
            .find_map(|i| match i {
                MountItem::Text { text, .. } if text.text == "Sample" => {
                    Some(text.spans[0].style.font_size.0)
                }
                _ => None,
            })
    };
    let first = until(&rx, |b| shows(b, "scale 1 light"));
    assert!(first.iter().any(|b| shows(b, "scale 1 light")), "{first:?}");
    let refused = "refused TypeError TypeError TypeError TypeError TypeError TypeError TypeError";
    assert!(first.iter().any(|b| shows(b, refused)), "{first:?}");
    let size = sample(&first).expect("Sample laid out");
    let press = first
        .iter()
        .flat_map(|b| &b.items)
        .find_map(|item| match item {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the press target");

    // `setFontScale(1.3)`: `fontScale()` and the text follow at once.
    engine
        .control()
        .dispatch_event(press, EventKind::Press, EventPayload::None);
    let larger = until(&rx, |b| shows(b, "scale 1.3 light"));
    assert!(
        larger.iter().any(|b| shows(b, "scale 1.3 light")),
        "{larger:?}"
    );
    let scaled = sample(&larger).expect("Sample laid out again");
    assert!((scaled - size * 1.3).abs() < 0.01, "{size} -> {scaled}");

    // The system's text size changes: the app's holds.
    engine.control().set_environment(Environment {
        font_scale: 2.0,
        color_scheme: nsh_core::platform::ColorScheme::Dark,
        ..Environment::default()
    });
    let held = until(&rx, |b| shows(b, "scale 1.3 dark"));
    assert!(held.iter().any(|b| shows(b, "scale 1.3 dark")), "{held:?}");
    assert!(
        sample(&held).is_none_or(|s| s == scaled),
        "{scaled} -> {:?}",
        sample(&held)
    );

    // `setFontScale("system")`: the system's again.
    engine
        .control()
        .dispatch_event(press, EventKind::Press, EventPayload::None);
    let system = until(&rx, |b| shows(b, "scale 2 dark"));
    assert!(
        system.iter().any(|b| shows(b, "scale 2 dark")),
        "{system:?}"
    );
    assert_eq!(sample(&system), Some(size * 2.0));
}

const TOKENS: &str = r#"import { mount, Text, token } from "nsh";

mount(() => (
  <Text>{`up ${token("up")} radius ${token("radius")} font ${token("font-sans")} primary ${token("primary") !== undefined}`}</Text>
));
"#;

#[test]
fn token_reads_the_apps_theme_in_the_appearance_shown() {
    let shown = |appearance: &str| {
        let config = format!(
            r##"{{ "appearance": "{appearance}", "theme": {{ "cssVars": {{
                "theme": {{ "font-sans": "Inter, sans-serif", "radius": "0.5rem" }},
                "light": {{ "up": "#00ff00" }}, "dark": {{ "up": "#004400" }} }} }} }}"##
        );
        let (_engine, rx) = start_with(TOKENS, Environment::default(), None, Some(&config));
        let up = if appearance == "dark" {
            "#004400ff"
        } else {
            "#00ff00ff"
        };
        let wanted = format!("up {up} radius 8 font Inter, sans-serif primary true");
        let batches = until(&rx, |b| shows(b, &wanted));
        assert!(batches.iter().any(|b| shows(b, &wanted)), "{batches:?}");
    };
    shown("light");
    shown("dark");
}

const MENU: &str = r#"import { mount, signal, Text } from "nsh";
import { Menu, Window } from "nsh/desktop";

const chosen = signal("none");
Menu.setApplicationMenu([
  false,
  {
    label: "File",
    submenu: [
      { label: "New", shortcut: "mod+n", onSelect: () => chosen.set("new") },
      { type: "separator" },
      { role: "quit" },
    ],
  },
]);

Menu.popup([{ label: "Copy link", onSelect: () => chosen.set("copied") }]).then(() =>
  chosen.set(`${chosen()} closed`),
);

mount(() => <Window id="main"><Text>{chosen()}</Text></Window>);
"#;

const MENU_ICONS: &str = r#"import { mount, Text } from "nsh";
import { Menu, Window } from "nsh/desktop";

const svg = "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg'/%3E";
const url = URL.createObjectURL(new Blob(["<svg/>"], { type: "image/svg+xml" }));
Menu.setApplicationMenu([
  {
    label: "File",
    icon: svg,
    submenu: [
      { label: "New", icon: svg },
      { label: "Logo", icon: { url: "asset:/logo.png", size: { width: 16, height: 16 }, scales: [1, 2] } },
      { label: "Blob", icon: url },
      { label: "Remote", icon: "https://example.com/a.png" },
      { label: "Empty", icon: "" },
      { label: "None" },
    ],
  },
]);

let wrong = "accepted";
try {
  Menu.setApplicationMenu([{ label: "File", submenu: [{ label: "Bad", icon: 12 }] }]);
} catch (e) {
  wrong = e.message;
}

mount(() => <Window id="main"><Text>{wrong}</Text></Window>);
"#;

const MENU_CYCLES: &str = r#"import { mount, Text } from "nsh";
import { Menu, Tray, Window } from "nsh/desktop";

function attempt(items: unknown, set = (items: unknown) => Menu.setApplicationMenu(items as never)) {
  try {
    set(items);
    return "accepted";
  } catch (e) {
    const message = (e as Error).message;
    return message.includes("cannot be read") ? "too many" : message;
  }
}
// A menu that is its own submenu.
const own: any[] = [{ label: "Again", submenu: null }];
own[0].submenu = own;
// Three levels of 1000 items sharing their submenus: no cycle, but 10 ** 9
// items to read without a total.
const leaves = new Array(1000).fill({ label: "Leaf" });
const middle = new Array(1000).fill({ label: "Middle", submenu: leaves });
const wide = new Array(1000).fill({ label: "Top", submenu: middle });
const results = [
  `sparse:${attempt(new Array(2 ** 32 - 1))}`,
  `own:${attempt(own)}`,
  `wide:${attempt(wide)}`,
  `fine:${attempt([{ label: "File", submenu: [{ label: "Open", submenu: [{ label: "Recent" }] }] }])}`,
  `tray:${attempt(new Array(2 ** 20 + 1).fill({ text: "a" }), (title) => Tray.set({ title } as never))}`,
];
mount(() => <Window id="main"><Text>{results.join(" ")}</Text></Window>);
"#;

/// Menus are read natively, where neither the time budget nor the
/// interpreter's stack limit applies: one that says it has billions of
/// items, one that is its own submenu (which overflowed the engine
/// thread's stack) and one whose shared submenus hold 10^9 items in all
/// are refused, and a menu nested as menus are is accepted. So is a
/// tray's title read: one of more than 2^20 runs is refused.
#[test]
fn menus_too_long_or_nested_in_themselves_are_refused() {
    let (_engine, rx) = start_in(
        MENU_CYCLES,
        Environment {
            os: nsh_engine::Os::MacOs,
            ..Environment::default()
        },
    );
    let expected = "sparse:too many own:nsh/desktop: submenus nested too deeply \
                    wide:too many fine:accepted tray:too many";
    // The app reads a million items before its first frame, longer than
    // `until`'s wait between frames on a loaded machine.
    let first = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("first frame");
    assert!(shows(&first, expected), "{first:?}");
}

/// An item's `icon` reaches the platform as `<Image>`'s `src` does: a `data:`
/// URI or a blob's bytes in hand under a short key, an imported image with its
/// size and scales; nothing for an empty string, and a throw for what is no
/// image.
#[test]
fn menu_icons_reach_the_platform_as_image_sources() {
    use nsh_core::{
        ImageScales,
        desktop::{DesktopCommand, MenuItem},
    };

    let (_engine, rx) = start_in(
        MENU_ICONS,
        Environment {
            os: nsh_engine::Os::MacOs,
            ..Environment::default()
        },
    );
    let mut menu = None;
    let batches = until(&rx, |batch| {
        for item in &batch.items {
            if let MountItem::Command {
                id: ROOT_ID,
                command: Command::Desktop(command),
            } = item
                && let DesktopCommand::SetMenu(Some(items)) = &**command
            {
                menu = Some(items.clone());
            }
        }
        shows(
            batch,
            "nsh/desktop: an item's `icon` is a URL or an imported image",
        )
    });
    assert!(
        batches.iter().any(|b| shows(
            b,
            "nsh/desktop: an item's `icon` is a URL or an imported image"
        )),
        "{batches:?}"
    );
    let menu = menu.expect("the menu");
    let [MenuItem::Submenu { icon, items, .. }] = &*menu else {
        panic!("a submenu: {menu:?}");
    };
    let inline = icon.as_ref().expect("the submenu's icon");
    assert_eq!(
        &*inline.data.as_ref().expect("its bytes").to_vec(),
        b"<svg xmlns='http://www.w3.org/2000/svg'/>"
    );
    assert!(
        inline.uri.starts_with("data:image/svg+xml;nsh-key="),
        "{}",
        inline.uri
    );
    let icons: Vec<_> = items
        .iter()
        .map(|item| match item {
            MenuItem::Action(action) => action.icon.clone(),
            other => panic!("an action: {other:?}"),
        })
        .collect();
    assert_eq!(
        icons[0].as_ref().map(|icon| &*icon.uri),
        Some(&*inline.uri),
        "the same image, the same key"
    );
    let logo = icons[1].as_ref().expect("the imported image");
    assert_eq!(&*logo.uri, "asset:/logo.png");
    assert_eq!(
        logo.size,
        Some(nsh_core::geometry::size(
            nsh_core::Points(16.0),
            nsh_core::Points(16.0)
        ))
    );
    assert_eq!(logo.scales, [1.0, 2.0].into_iter().collect::<ImageScales>());
    assert_eq!(logo.data, None);
    let blob = icons[2].as_ref().expect("the blob's URL");
    assert!(
        blob.uri.starts_with("data:image/svg+xml;nsh-key="),
        "{}",
        blob.uri
    );
    assert_eq!(&*blob.data.as_ref().expect("its bytes").to_vec(), b"<svg/>");
    assert_eq!(
        &*icons[3].as_ref().expect("the URL").uri,
        "https://example.com/a.png"
    );
    assert_eq!(icons[4], None, "an empty URL is no image");
    assert_eq!(icons[5], None);
}

/// `Menu.setApplicationMenu` reaches the platform as items with ids and
/// shortcuts (a role's by default), and the platform's `onMenu` calls the
/// chosen item's function; mobile platforms get nothing.
#[test]
fn menus_reach_the_platform_and_call_back() {
    use nsh_core::desktop::{DesktopCommand, Key, MenuAction, MenuItem, MenuRole, Shortcut};

    let (engine, rx) = start_in(
        MENU,
        Environment {
            os: nsh_engine::Os::Windows,
            ..Environment::default()
        },
    );
    let mut menu = None;
    until(&rx, |batch| {
        for item in &batch.items {
            if let MountItem::Command {
                id: ROOT_ID,
                command: Command::Desktop(command),
            } = item
                && let DesktopCommand::SetMenu(Some(items)) = &**command
            {
                menu = Some(items.clone());
            }
        }
        shows(batch, "none")
    });
    let menu = menu.expect("the menu");
    let new = MenuAction {
        id: 1,
        label: "New".into(),
        shortcut: Some(Shortcut {
            ctrl: true,
            ..Shortcut::key(Key::Char('n'))
        }),
        enabled: true,
        checked: None,
        role: None,
        when: nsh_core::keymap::When::Always,
        icon: None,
        symbol: None,
        destructive: false,
        subtitle: None,
    };
    let quit = MenuAction {
        id: 0,
        label: String::new(),
        shortcut: MenuRole::Quit.shortcut(false),
        enabled: true,
        checked: None,
        role: Some(MenuRole::Quit),
        when: nsh_core::keymap::When::Always,
        icon: None,
        symbol: None,
        destructive: false,
        subtitle: None,
    };
    assert_eq!(
        &*menu,
        [MenuItem::Submenu {
            label: "File".into(),
            enabled: true,
            items: vec![
                MenuItem::Action(new),
                MenuItem::Separator,
                MenuItem::Action(quit)
            ],
            icon: None,
            symbol: None,
            inline: false,
        }]
    );
    engine.control().dispatch_event(
        ROOT_ID,
        EventKind::Menu,
        EventPayload::Map(vec![("id", PayloadValue::Number(1.0))]),
    );
    assert!(
        until(&rx, |batch| shows(batch, "new"))
            .iter()
            .any(|b| shows(b, "new"))
    );

    // A context menu: its item, then its promise once it closes.
    let control = engine.control();
    control.dispatch_event(
        ROOT_ID,
        EventKind::Menu,
        EventPayload::Map(vec![("id", PayloadValue::Number(2.0))]),
    );
    control.dispatch_event(
        ROOT_ID,
        EventKind::Menu,
        EventPayload::Map(vec![
            ("id", PayloadValue::Number(0.0)),
            ("closed", PayloadValue::Bool(true)),
        ]),
    );
    assert!(
        until(&rx, |batch| shows(batch, "copied closed"))
            .iter()
            .any(|b| shows(b, "copied closed"))
    );

    // On a phone, nothing is sent.
    let (_engine, rx) = start(MENU);
    let batches = settle(&rx);
    assert!(!batches.iter().flat_map(|b| &b.items).any(|i| matches!(
        i,
        MountItem::Command {
            command: Command::Desktop(_),
            ..
        }
    )));
}

const DOCK_MENU: &str = r#"import { mount, signal, Text } from "nsh";
import { Menu, Window } from "nsh/desktop";

const chosen = signal("none");
Menu.setDockMenu([
  { label: "New Window", onSelect: () => chosen.set("new window") },
  false,
  { label: "Clear", onSelect: () => (Menu.setDockMenu(null), chosen.set("cleared")) },
]);

mount(() => <Window id="main"><Text>{chosen()}</Text></Window>);
"#;

/// `Menu.setDockMenu` reaches macOS as items with ids, whose choice calls
/// their function; `null` removes it; the other platforms get nothing.
#[test]
fn dock_menu_reaches_macos_and_calls_back() {
    use nsh_core::desktop::{DesktopCommand, MenuItem};

    let (engine, rx) = start_in(
        DOCK_MENU,
        Environment {
            os: nsh_engine::Os::MacOs,
            ..Environment::default()
        },
    );
    let mut menu = None;
    until(&rx, |batch| {
        for item in &batch.items {
            if let MountItem::Command {
                id: ROOT_ID,
                command: Command::Desktop(command),
            } = item
                && let DesktopCommand::SetDockMenu(Some(items)) = &**command
            {
                menu = Some(items.clone());
            }
        }
        shows(batch, "none")
    });
    let menu = menu.expect("the Dock menu");
    let ids: Vec<(String, u32)> = menu
        .iter()
        .filter_map(|item| match item {
            MenuItem::Action(a) => Some((a.label.clone(), a.id)),
            _ => None,
        })
        .collect();
    assert_eq!(
        ids.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>(),
        ["New Window", "Clear"],
        "{menu:?}"
    );
    assert!(ids.iter().all(|(_, id)| *id != 0));
    let control = engine.control();
    control.dispatch_event(
        ROOT_ID,
        EventKind::Menu,
        EventPayload::Map(vec![("id", PayloadValue::Number(ids[0].1 as f64))]),
    );
    assert!(
        until(&rx, |batch| shows(batch, "new window"))
            .iter()
            .any(|b| shows(b, "new window"))
    );
    control.dispatch_event(
        ROOT_ID,
        EventKind::Menu,
        EventPayload::Map(vec![("id", PayloadValue::Number(ids[1].1 as f64))]),
    );
    let batches = until(&rx, |batch| shows(batch, "cleared"));
    assert!(batches.iter().flat_map(|b| &b.items).any(|i| matches!(
        i,
        MountItem::Command {
            command: Command::Desktop(command),
            ..
        } if matches!(**command, DesktopCommand::SetDockMenu(None))
    )));

    // Windows has no Dock menu: nothing is sent.
    let (_engine, rx) = start_in(
        DOCK_MENU,
        Environment {
            os: nsh_engine::Os::Windows,
            ..Environment::default()
        },
    );
    let batches = until(&rx, |batch| shows(batch, "none"));
    assert!(!batches.iter().flat_map(|b| &b.items).any(|i| matches!(
        i,
        MountItem::Command {
            command: Command::Desktop(command),
            ..
        } if matches!(**command, DesktopCommand::SetDockMenu(_))
    )));
}

const TRAY: &str = r#"import { mount, signal, Text } from "nsh";
import { Tray, Window } from "nsh/desktop";

const log = signal([]);
const add = (entry) => log.set([...log(), entry]);
const where = ({ bounds }) =>
  bounds === null ? "null" : `${bounds.origin.x},${bounds.origin.y} ${bounds.size.width}x${bounds.size.height}`;
Tray.set({
  menu: [{ label: "Loading" }],
  onMenuOpen: (...args) => {
    if (args.length !== 0) throw new Error("expected no arguments");
    Tray.set(mail);
  },
});
const mail = {
  tooltip: "Mail",
  menu: [{ label: "Open", onSelect: (...args) => add(`open ${args.length}`) }],
  onClick: (event) => {
    add(where(event));
    // Set again from its own click, with a click that takes no event.
    if (event.bounds === null) {
      Tray.set({
        onClick: () => add("replaced"),
        menu: [{ label: "Remove", onSelect: () => (Tray.set(null), add("removed")) }],
      });
    }
  },
};

mount(() => <Window id="main"><Text>{log().join(" | ") || "none"}</Text></Window>);
"#;

/// A tray click reaches `onClick` with the icon's frame the platform
/// reports, `null` without one; the tray's menu items still get no
/// argument, and a tray set again answers only its own click.
#[test]
fn tray_clicks_report_the_icons_bounds() {
    use nsh_core::{
        desktop::{DesktopCommand, MenuItem, Tray},
        geometry::{Bounds, point, size},
    };

    // The trays the platform is told to show, in order (`None`: removed).
    fn trays(batches: &[MountBatch]) -> Vec<Option<Tray>> {
        batches
            .iter()
            .flat_map(|b| &b.items)
            .filter_map(|item| match item {
                MountItem::Command {
                    id: ROOT_ID,
                    command: Command::Desktop(command),
                } => match &**command {
                    DesktopCommand::SetTray(tray) => Some(tray.clone()),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    }
    fn item(tray: &Tray, label: &str) -> u32 {
        tray.menu
            .iter()
            .find_map(|item| match item {
                MenuItem::Action(action) if action.label == label => Some(action.id),
                _ => None,
            })
            .expect(label)
    }

    let (engine, rx) = start_in(
        TRAY,
        Environment {
            os: nsh_engine::Os::MacOs,
            ..Environment::default()
        },
    );
    let wait = |text: &str| {
        let batches = until(&rx, |batch| shows(batch, text));
        assert!(
            batches.iter().any(|b| shows(b, text)),
            "{text}: {batches:?}"
        );
        batches
    };
    let control = engine.control();
    let click = |id: u32, bounds: Option<Bounds<Points>>| {
        let mut payload = vec![("id", PayloadValue::Number(f64::from(id)))];
        if let Some(bounds) = bounds {
            payload.push(("bounds", PayloadValue::Bounds(bounds)));
        }
        control.dispatch_event(ROOT_ID, EventKind::Menu, EventPayload::Map(payload));
    };
    let frame = Bounds::new(
        point(Points(1200.0), Points(0.0)),
        size(Points(30.0), Points(24.0)),
    );

    let set = trays(&wait("none"));
    let [Some(initial)] = &set[..] else {
        panic!("one tray: {set:?}");
    };
    assert_ne!(initial.menu_open, 0);
    // The popup continuation must see the tray installed by the hook,
    // even when that is the only command and no view changed.
    let (tx, ready) = std::sync::mpsc::channel();
    assert!(control.prepare_tray_menu(initial.menu_open, move || tx.send(()).unwrap()));
    ready
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    let updated = trays(&rx.try_iter().collect::<Vec<_>>());
    let [Some(first)] = &updated[..] else {
        panic!("updated tray before popup: {updated:?}");
    };
    assert_eq!(first.menu_open, 0);
    assert_ne!(first.click, 0);
    click(first.click, Some(frame));
    wait("1200,0 30x24");
    click(item(first, "Open"), None);
    wait("1200,0 30x24 | open 0");
    click(first.click, None);
    let set_again = trays(&wait("1200,0 30x24 | open 0 | null"));
    let [Some(second)] = &set_again[..] else {
        panic!("the tray set again: {set_again:?}");
    };
    assert_ne!(second.click, first.click);
    // The replaced tray's click still runs once, for a click queued against
    // it before the tray was set again (#4667).
    click(first.click, None);
    wait("1200,0 30x24 | open 0 | null | null");
    click(second.click, Some(frame));
    wait("1200,0 30x24 | open 0 | null | null | replaced");
    click(item(second, "Remove"), None);
    let removed = wait("1200,0 30x24 | open 0 | null | null | replaced | removed");
    assert_eq!(trays(&removed), [None]);
}

const TRAY_TITLE: &str = r##"import { mount, signal, Text } from "nsh";
import { Tray, Window } from "nsh/desktop";

const log = signal([]);
Tray.set({ tooltip: "Quotes", title: [{ text: "AAPL " }, { text: "228.00 +1.33%", color: "#d92d20" }], titlePlacement: "left", onClick: () => log.set([...log(), "click"]) });

const errors = [];
for (const title of ["AAPL", [{ color: "#d92d20" }], [{ text: 228 }], [{ text: "AAPL", color: "not a color" }]]) {
  try {
    Tray.set({ title, onClick: () => log.set([...log(), "wrong click"]) });
  } catch (e) {
    errors.push(e instanceof TypeError);
  }
}
try {
  Tray.set({ title: [{ text: "AAPL" }], titlePlacement: "top", onClick: () => log.set([...log(), "wrong click"]) });
} catch (e) {
  errors.push(e instanceof TypeError);
}

mount(() => <Window id="main"><Text>{`errors ${errors.join(",")} ${log().join(",")}`}</Text></Window>);
"##;

/// A tray's title reaches the platform as its runs, each with its color
/// (`None` for the panel's text color), and the side it shows on; a title of another shape, a run
/// without its text, a text that is not a string, a color that is not one or
/// a `titlePlacement` other than `"right"` and `"left"` throws a `TypeError` and changes nothing: the tray shown keeps its click.
#[test]
fn tray_titles_reach_the_platform_with_their_colors() {
    use nsh_core::{EventKind, EventPayload, PayloadValue, color::Hsla, desktop::DesktopCommand};

    let (engine, rx) = start_in(
        TRAY_TITLE,
        Environment {
            os: nsh_engine::Os::MacOs,
            ..Environment::default()
        },
    );
    let batches = until(&rx, |batch| {
        shows(batch, "errors true,true,true,true,true ")
    });
    let trays: Vec<_> = batches
        .iter()
        .flat_map(|b| &b.items)
        .filter_map(|item| match item {
            MountItem::Command {
                id: ROOT_ID,
                command: Command::Desktop(command),
            } => match &**command {
                DesktopCommand::SetTray(tray) => Some(tray.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    let [Some(tray)] = &trays[..] else {
        panic!("only the valid tray is set: {trays:?}");
    };
    let runs: Vec<_> = tray
        .title
        .iter()
        .map(|run| (run.text.as_str(), run.color))
        .collect();
    let red: Hsla = "#d92d20".parse().unwrap();
    assert_eq!(runs, [("AAPL ", None), ("228.00 +1.33%", Some(red))]);
    assert_eq!(
        tray.title_placement,
        nsh_core::desktop::TrayTitlePlacement::Left
    );

    // The failed sets left the first tray's click in place.
    engine.control().dispatch_event(
        ROOT_ID,
        EventKind::Menu,
        EventPayload::Map(vec![("id", PayloadValue::Number(f64::from(tray.click)))]),
    );
    let clicked = until(&rx, |batch| {
        shows(batch, "errors true,true,true,true,true click")
    });
    assert!(
        clicked
            .iter()
            .any(|b| shows(b, "errors true,true,true,true,true click")),
        "{clicked:?}"
    );
}

const QUIT: &str = r#"import { mount, Text } from "nsh";
import { Application } from "nsh/desktop";

Application.quit();
Application.restart();
mount(() => <Text>{`quit ${typeof Application.quit} ${typeof Application.restart}`}</Text>);
"#;

/// `Application.quit()` reaches the platform as the root's quit command, which it
/// carries out as its quit menu role; `Application.restart()` as the root's
/// restart command.
#[test]
fn app_quit_reaches_the_platform() {
    use nsh_core::desktop::DesktopCommand;

    let (_engine, rx) = start_in(
        QUIT,
        Environment {
            os: nsh_engine::Os::MacOs,
            ..Environment::default()
        },
    );
    let batches = until(&rx, |batch| shows(batch, "quit function function"));
    for expected in [DesktopCommand::Quit, DesktopCommand::Restart] {
        assert!(
            batches.iter().flat_map(|b| &b.items).any(|item| matches!(
                item,
                MountItem::Command {
                    id: ROOT_ID,
                    command: Command::Desktop(command),
                } if **command == expected
            )),
            "{expected:?}: {batches:?}"
        );
    }
}

const QUIT_REQUEST: &str = r#"import { mount, signal, Text } from "nsh";
import { Application } from "nsh/desktop";

Application.setQuitRequestOptions({ system: true });
const requests = signal(0);
const stop = Application.on("quitRequest", () => {
  requests.set(requests() + 1);
  if (requests() === 1) {
    Application.cancelQuitRequest();
  } else if (requests() === 2) {
    Application.setQuitRequestOptions({});
    stop();
    Application.quit();
  }
});
mount(() => <Text>{`requests ${requests()}`}</Text>);
"#;

/// While the app listens to `quitRequest`, the platform's quit requests go
/// to it: the first one only reaches the listener and nothing quits; the
/// app quits when it decides to, and once it stops listening quit
/// requests quit again.
#[test]
fn quit_requests_reach_the_app_and_it_decides() {
    use nsh_core::desktop::{DesktopCommand, WindowEvent};

    let (engine, rx) = start_in(
        QUIT_REQUEST,
        Environment {
            os: nsh_engine::Os::Linux,
            ..Environment::default()
        },
    );
    let app_commands = |batches: &[MountBatch]| -> Vec<DesktopCommand> {
        batches
            .iter()
            .flat_map(|b| &b.items)
            .filter_map(|item| match item {
                MountItem::Command {
                    id: ROOT_ID,
                    command: Command::Desktop(command),
                } => Some((**command).clone()),
                _ => None,
            })
            .collect()
    };
    let first = until(&rx, |b| {
        app_commands(std::slice::from_ref(b)).contains(&DesktopCommand::SetQuitOnRequest(false))
    });
    assert!(
        !app_commands(&first).contains(&DesktopCommand::Quit),
        "{first:?}"
    );
    let mut options = nsh_core::desktop::QuitRequestOptions::default();
    options.system = true;
    assert!(
        app_commands(&first).contains(&DesktopCommand::SetQuitRequestOptions(options)),
        "the omitted mainWindowClose defaults to false: {first:?}"
    );
    let request = || {
        engine.control().dispatch_event(
            ROOT_ID,
            EventKind::Window,
            EventPayload::Window(Box::new(WindowEvent::QuitRequest)),
        );
    };
    request();
    let heard = until(&rx, |b| shows(b, "requests 1"));
    assert!(
        !app_commands(&heard).contains(&DesktopCommand::Quit),
        "the app decides: {heard:?}"
    );
    assert!(app_commands(&heard).contains(&DesktopCommand::CancelQuitRequest));
    request();
    let quit = until(&rx, |b| {
        app_commands(std::slice::from_ref(b)).contains(&DesktopCommand::Quit)
    });
    let commands = app_commands(&quit);
    assert!(
        commands.contains(&DesktopCommand::SetQuitOnRequest(true)),
        "no listener left: {commands:?}"
    );
    assert!(commands.contains(&DesktopCommand::SetQuitRequestOptions(Default::default())));
}

const QUIT_AT_ONCE: &str = r#"import { mount, signal, Text } from "nsh";
import { Application, Window } from "nsh/desktop";

const saved = signal(false);
const quits = signal(0);
Application.on("quitRequest", () => {
  if (saved()) Application.quit();
  else saved.set(true);
});
Application.on("quit", () => quits.set(quits() + 1));
mount(() => <Window id="main"><Text>{`saved ${saved()} quits ${quits()}`}</Text></Window>);
"#;

/// On a [`nsh_engine::LocalEngine`] (the web's), the pump that takes a quit
/// request runs the app's TS listener and carries its answer: a host that
/// must decide before it returns (a page leaving) learns whether the app
/// quit. Granting the request does not end the app (the page may still
/// stay); [`nsh_engine::LocalEngine::start_quit`], as the page goes, runs
/// the app's `quit` listeners in that call, once.
#[test]
fn a_local_engine_answers_a_quit_request_within_the_pump_that_takes_it() {
    use nsh_core::desktop::{DesktopCommand, WindowEvent};

    let (tx, rx) = crossbeam_channel::unbounded();
    let mut engine = nsh_engine::LocalEngine::start(
        app_config(
            QUIT_AT_ONCE,
            Environment {
                os: nsh_engine::Os::Linux,
                ..Environment::default()
            },
            None,
            None,
        ),
        ApproxTextEngine,
        ChannelSink(tx),
    )
    .expect("the app starts");
    let app_commands = |batches: &[MountBatch]| -> Vec<DesktopCommand> {
        batches
            .iter()
            .flat_map(|b| &b.items)
            .filter_map(|item| match item {
                MountItem::Command {
                    id: ROOT_ID,
                    command: Command::Desktop(command),
                } => Some((**command).clone()),
                _ => None,
            })
            .collect()
    };
    // The listener is added by a task of the core: a pump or two.
    let mut listening = false;
    for _ in 0..4 {
        engine.pump();
        let batches: Vec<MountBatch> = rx.try_iter().collect();
        if app_commands(&batches).contains(&DesktopCommand::SetQuitOnRequest(false)) {
            listening = true;
            break;
        }
    }
    assert!(listening, "the app listens to quit requests");
    let request = |engine: &mut nsh_engine::LocalEngine<ApproxTextEngine>| {
        engine.control().dispatch_event(
            ROOT_ID,
            EventKind::Window,
            EventPayload::Window(Box::new(WindowEvent::QuitRequest)),
        );
        engine.pump();
        rx.try_iter().collect::<Vec<MountBatch>>()
    };
    let kept = request(&mut engine);
    assert!(
        kept.iter().any(|b| shows(b, "saved true quits 0")),
        "the listener ran: {kept:?}"
    );
    assert!(
        !app_commands(&kept).contains(&DesktopCommand::Quit),
        "the app keeps running: {kept:?}"
    );
    let quit = request(&mut engine);
    assert!(
        app_commands(&quit).contains(&DesktopCommand::Quit),
        "the app quit within the pump: {quit:?}"
    );
    assert!(
        !quit.iter().any(|b| shows(b, "saved true quits 1")),
        "granting the request does not end the app: {quit:?}"
    );
    engine.start_quit();
    let after: Vec<MountBatch> = rx.try_iter().collect();
    assert!(
        after.iter().any(|b| shows(b, "saved true quits 1")),
        "its quit listener ran: {after:?}"
    );
    // The app ends once.
    engine.start_quit();
    engine.pump();
    let again: Vec<MountBatch> = rx.try_iter().collect();
    assert!(
        !again.iter().any(|b| shows(b, "saved true quits 2")),
        "its quit listener ran again: {again:?}"
    );
}

const WINDOW: &str = r#"import { mount, Text } from "nsh";
import { Menu, Window, currentWindow } from "nsh/desktop";
import os from "os";

Menu.setApplicationMenu([{ label: "File", submenu: [{ role: "quit" }] }]);
Menu.popup([{ label: "Copy link", onSelect: () => {} }]);
let home: string;
try {
  home = typeof os.homedir();
} catch (e) {
  home = (e as Error & { code?: string }).code ?? "thrown";
}

function App() {
  const win = currentWindow();
  win.set({ title: "Spoofed" });
  win.minimize();
  return <Text>{`home ${home}`}</Text>;
}

mount(() => <Window id="main"><App /></Window>);
"#;

/// The main window, the application menu and `os.homedir()` are granted by
/// `application` and `homeDir`, which apps without a declaration keep;
/// context menus, in the app's own view, need neither.
#[test]
fn the_application_and_the_home_directory_are_capabilities() {
    use nsh_core::desktop::{DesktopCommand, WindowRequest};

    let run = |capabilities: Option<&str>, home: &str| {
        let environment = Environment {
            os: nsh_engine::Os::MacOs,
            ..Environment::default()
        };
        let (_engine, rx) = start_with(WINDOW, environment, capabilities, None);
        let batches = until(&rx, |batch| shows(batch, home));
        assert!(
            batches.iter().any(|b| shows(b, home)),
            "{capabilities:?}: no {home:?}"
        );
        let mut window = None;
        let mut seen = Vec::new();
        for item in batches.into_iter().flat_map(|b| b.items) {
            let MountItem::Command {
                id,
                command: Command::Desktop(command),
            } = item
            else {
                continue;
            };
            match *command {
                DesktopCommand::OpenWindow(_) => window = Some(id),
                DesktopCommand::SetAttributes(attributes) if Some(id) == window => {
                    if attributes.title.is_some() {
                        seen.push("title");
                    }
                }
                DesktopCommand::Request(WindowRequest::Minimize) if Some(id) == window => {
                    seen.push("minimize");
                }
                DesktopCommand::SetMenu(_) => seen.push("menu"),
                DesktopCommand::PopupMenu { .. } => seen.push("popup"),
                _ => {}
            }
        }
        seen.sort_unstable();
        seen
    };
    let all = ["menu", "minimize", "popup", "title"];
    // A window, without the application's menu or the home directory:
    // the window's own title and requests work, the menu is refused and
    // `os.homedir()` throws `ERR_ACCESS_DENIED`.
    assert_eq!(
        run(Some(r#"{ "windows": true }"#), "home ERR_ACCESS_DENIED"),
        ["minimize", "popup", "title"]
    );
    // Declared with them.
    assert_eq!(
        run(
            Some(r#"{ "windows": true, "application": true, "homeDir": true }"#),
            "home string"
        ),
        all
    );
    // Not declared: as before.
    assert_eq!(run(None, "home string"), all);
}

/// German's data stands for what the bundle of an app listing it carries.
const LOCALE: &str = r#"import { mount, Text } from "nsh";
import { fontScale, locale } from "nsh";
import { i18n } from "nsh:rt";

i18n(JSON.stringify({ languages: { de: GERMAN } }));

mount(() => (
  <Text>{`${locale()} ${new Intl.NumberFormat().format(1234.5)} ${fontScale()}`}</Text>
));
"#;

#[test]
fn locale_and_font_scale_follow_the_environment() {
    let app = LOCALE.replace("GERMAN", nsh_i18n::language_data("de").unwrap());
    let (engine, rx) = start(&app);
    let first = until(&rx, |b| shows(b, "en-US 1,234.5 1"));
    assert!(first.iter().any(|b| shows(b, "en-US 1,234.5 1")));
    // What an embedding app sets in place of the system's.
    let mut environment = Environment::default();
    nsh_engine::HostEnvironment {
        locale: nsh_engine::Locale::parse("de-DE"),
        font_scale: Some(1.5),
        ..nsh_engine::HostEnvironment::default()
    }
    .apply(&mut environment);
    engine.control().set_environment(environment);
    let after = until(&rx, |b| shows(b, "de-DE 1.234,5 1.5"));
    assert!(after.iter().any(|b| shows(b, "de-DE 1.234,5 1.5")));
}

/// An app that shows itself in Urdu, whatever the user's language.
const URDU: &str = r#"import { mount, Text, View } from "nsh";
import { setLocale } from "nsh/i18n";

setLocale("ur-IN");

mount(() => (
  <View style={{ flexDirection: "row" }}>
    <Text>urdu</Text>
  </View>
));
"#;

#[test]
fn set_locale_lays_a_js_app_out_in_its_languages_direction() {
    let (_engine, rx) = start(URDU);
    // The user's English would lay it out left to right; Urdu's direction
    // reaches the root.
    let batches = until(&rx, |b| {
        b.items
            .iter()
            .any(|item| matches!(item, MountItem::LayoutDirection { rtl: true }))
    });
    let last = batches
        .iter()
        .flat_map(|b| &b.items)
        .filter_map(|item| match item {
            MountItem::LayoutDirection { rtl } => Some(*rtl),
            _ => None,
        })
        .next_back();
    assert_eq!(last, Some(true));
}

/// Persian's data, as the bundle of an app listing it carries it: numbers
/// and dates in its own digits, which `resolvedOptions()` names. The date
/// is written in UTC, so the test holds in every machine's zone.
const PERSIAN: &str = r#"import { mount, Text } from "nsh";
import { locale } from "nsh";
import { i18n } from "nsh:rt";

i18n(JSON.stringify({ languages: { fa: PERSIAN } }));

const date = new Date(Date.UTC(2026, 9, 16));

mount(() => (
  <Text>{`${locale()} ${new Intl.NumberFormat().resolvedOptions().numberingSystem} ${new Intl.NumberFormat().format(1234.5)} ${new Intl.DateTimeFormat("fa", { year: "numeric", month: "numeric", day: "numeric", timeZone: "UTC" }).format(date)}`}</Text>
));
"#;

#[test]
fn persian_data_writes_its_own_digits() {
    let app = PERSIAN.replace("PERSIAN", nsh_i18n::language_data("fa").unwrap());
    let (engine, rx) = start(&app);
    // The device's language is not Persian's: Latin digits, as before.
    let first = until(&rx, |b| shows(b, "en-US latn 1,234.5 ۲۰۲۶/۱۰/۱۶"));
    assert!(
        first
            .iter()
            .any(|b| shows(b, "en-US latn 1,234.5 ۲۰۲۶/۱۰/۱۶"))
    );
    let mut environment = Environment::default();
    nsh_engine::HostEnvironment {
        locale: nsh_engine::Locale::parse("fa-IR"),
        font_scale: None,
        font_weight_offset: None,
        ui_scale: None,
    }
    .apply(&mut environment);
    engine.control().set_environment(environment);
    let after = until(&rx, |b| shows(b, "fa-IR arabext ۱٬۲۳۴٫۵ ۲۰۲۶/۱۰/۱۶"));
    assert!(
        after
            .iter()
            .any(|b| shows(b, "fa-IR arabext ۱٬۲۳۴٫۵ ۲۰۲۶/۱۰/۱۶"))
    );
}

const BASE_BUTTON: &str = r#"import { mount, signal, Text } from "nsh";
import { Button } from "nsh/base";

function App() {
  const count = signal(0);
  return (
    <Button selected={count() > 0} onPress={() => count.update((n) => n + 1)}>
      <Text>{`Pressed ${count()}`}</Text>
    </Button>
  );
}

mount(App);
"#;

/// `nsh/base`'s `Button` has behavior and no look: a press target with the
/// button role and the app's content, no style of its own.
#[test]
fn a_base_button_has_behavior_and_no_look() {
    let (engine, rx) = start(BASE_BUTTON);
    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first frame");
    assert!(text_ids(&first, "Pressed 0").is_some());
    let button = first
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("a pressable button");
    assert!(
        !first
            .items
            .iter()
            .any(|i| matches!(i, MountItem::ViewStyle { id, .. } if *id == button)),
        "no style of its own: {:?}",
        first.items
    );
    let props = |batch: &MountBatch| {
        batch.items.iter().find_map(|i| match i {
            MountItem::ViewProps { id, props } if *id == button => Some(props.clone()),
            _ => None,
        })
    };
    let first_props = props(&first).expect("its props");
    assert_eq!(
        first_props.accessibility.role,
        nsh_core::AccessibilityRole::Button
    );
    assert!(!first_props.accessibility.state.selected);
    engine
        .control()
        .dispatch_event(button, EventKind::Press, EventPayload::None);
    let after = until(&rx, |b| shows(b, "Pressed 1"));
    let selected = after.iter().rev().find_map(props).expect("new props");
    assert!(
        selected.accessibility.state.selected,
        "selected follows the app"
    );
}

const BASE_PLATFORM_HOST_PROPS: &str = r#"import { mount, Text } from "nsh";
import { Button } from "nsh/base";

mount(() => (
  <Button testID="save" android={{ ripple: { borderless: true } }}>
    <Text>Save</Text>
  </Button>
));
"#;

/// A component's host takes the platform-only props of a view: a `Button`
/// ripples on Android and is left as it was elsewhere.
#[test]
fn a_component_host_takes_the_platform_props_of_a_view() {
    let ripple = |os| {
        let (_engine, rx) = start_in(
            BASE_PLATFORM_HOST_PROPS,
            Environment {
                os,
                ..Environment::default()
            },
        );
        let first = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("first frame");
        first
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::ViewProps { props, .. } if props.test_id.as_deref() == Some("save") => {
                    Some(props.ripple)
                }
                _ => None,
            })
            .expect("the button's view")
    };
    assert!(ripple(nsh_engine::Os::Android).is_some_and(|r| r.borderless));
    assert!(ripple(nsh_engine::Os::Ios).is_none());
}

const BASE_ACCESSIBILITY_HOST_PROPS: &str = r#"import { mount, signal, Text, View, type ViewRef } from "nsh";
import { Button, Collapsible } from "nsh/base";

function App() {
  const error = signal<ViewRef>();
  const list = signal<ViewRef>();
  return (
    <View>
      <Button
        testID="button"
        accessibilityControls={error() && list() ? [error()!, list()!] : []}
        accessibilityDescription="Deletes the draft"
        accessibilityLevel={2}
      >
        <Text>Delete</Text>
      </Button>
      <Collapsible
        testID="details"
        accessible
        role="region"
        accessibilityLabel="Details"
        accessibilityHint="Shows the details"
        accessibilityState={{ expanded: true }}
        accessibilityValue={{ text: "three" }}
        accessibilityElementsHidden={false}
        accessibilityLiveRegion="polite"
        accessibilityActions={[{ name: "activate" }]}
        accessibilityActiveDescendant={error() ?? null}
        accessibilityControls={list() ?? null}
        accessibilityDescribedBy={error() ?? null}
        onAccessibilityAction={() => {}}
      >
        <Text>Details</Text>
      </Collapsible>
      <Collapsible
        testID="hidden"
        importantForAccessibility="no-hide-descendants"
      >
        <Text>Hidden details</Text>
      </Collapsible>
      <View testID="error" ref={error}><Text>Enter a name</Text></View>
      <View testID="list" ref={list}><Text>List</Text></View>
    </View>
  );
}

mount(App);
"#;

/// A component's host takes a view's accessibility props, as its classes
/// and mouse events: the app labels a control the component's own props
/// leave out, and the host is the view screen readers reach.
#[test]
fn a_component_host_takes_the_accessibility_props_of_a_view() {
    use nsh_core::{AccessibilityRole, LiveRegion};
    let (_engine, rx) = start(BASE_ACCESSIBILITY_HOST_PROPS);
    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first frame");
    let view = |test_id: &str| {
        first
            .items
            .iter()
            .rev()
            .find_map(|i| match i {
                MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some(test_id) => {
                    Some((*id, props.clone()))
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("{test_id}"))
    };
    let (_, button) = view("button");
    assert_eq!(
        button.accessibility.controls,
        [view("error").0, view("list").0]
    );
    assert_eq!(
        button.accessibility.description.as_deref(),
        Some("Deletes the draft")
    );
    assert_eq!(button.accessibility.level, Some(2));
    let (details, props) = view("details");
    let accessibility = &props.accessibility;
    assert_eq!(accessibility.role, AccessibilityRole::Region);
    assert_eq!(accessibility.label.as_deref(), Some("Details"));
    assert_eq!(accessibility.hint.as_deref(), Some("Shows the details"));
    assert_eq!(
        accessibility.state.expanded,
        Some(true),
        "the state the app set"
    );
    assert_eq!(
        accessibility.value.as_ref().and_then(|v| v.text.as_deref()),
        Some("three")
    );
    assert_eq!(accessibility.live_region, LiveRegion::Polite);
    assert_eq!(accessibility.actions.len(), 1);
    assert_eq!(accessibility.actions[0].name.as_ref(), "activate");
    assert!(
        accessibility.active_descendant.is_some(),
        "the ref the app passed names the view"
    );
    assert_eq!(accessibility.controls, [view("list").0]);
    assert!(accessibility.described_by.is_some());
    assert_eq!(
        accessibility.accessible,
        Some(true),
        "the `accessible` host prop"
    );
    let (_, hidden) = view("hidden");
    assert_eq!(
        hidden.accessibility.accessible,
        Some(false),
        "importantForAccessibility=\"no-hide-descendants\""
    );
    assert!(hidden.accessibility.hidden);
    assert!(
        first.items.iter().any(|i| matches!(
            i,
            MountItem::Events { id, events }
                if *id == details && events.contains(EventKind::AccessibilityAction)
        )),
        "the host hears the actions assistive technologies perform"
    );
}

#[test]
fn disclosure_and_invalid_accessibility_controls_in_tsx() {
    let view_in = |batches: &[MountBatch], name: &str| {
        batches
            .iter()
            .flat_map(|b| &b.items)
            .rev()
            .find_map(|i| match i {
                MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some(name) => {
                    Some((*id, props.accessibility.controls.clone()))
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("{name}"))
    };
    let wait = |rx: &Receiver<MountBatch>, b: &mut Vec<MountBatch>, want| {
        let end = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let res = view_in(b, "projects");
            if res.1.len() == want || std::time::Instant::now() >= end {
                return res;
            }
            if let Ok(next) = rx.recv_timeout(Duration::from_millis(200)) {
                b.push(next);
            }
        }
    };
    let if_rows = r#"<If when={open()}><View testID="design" ref={design}/><View testID="docs" ref={docs}/></If>"#;
    let list_rows = r#"<List each={open() ? ["design", "docs"] : []} keyExtractor={(r) => r} estimatedItemSize={40} style={{ height: 200 }}>
      {(row) => { const c = signal<ViewRef>(); effect(() => { const el = c(); if (el) { if (row() === "design") design.set(el); else docs.set(el); } }); return <View testID={row()} ref={c}><Text>{row()}</Text></View>; }}
    </List>"#;
    let cases = [
        (format!(r#"import {{ effect, List, mount, signal, Text, View, type ViewRef }} from "nsh";
function App() {{ const open = signal(true), design = signal<ViewRef>(), docs = signal<ViewRef>();
  return <View style={{{{ flex: 1 }}}}><View role="button" testID="projects" onPress={{() => open.set(!open())}} accessibilityControls={{[design(), docs()].filter((r): r is ViewRef => r != null)}}><Text>{{open() ? "Expanded" : "Collapsed"}}</Text></View>{if_rows}</View>; }}
mount(App);"#), vec![("Collapsed", &[][..]), ("Expanded", &["design", "docs"])]),
        (format!(r#"import {{ effect, List, mount, signal, Text, View, type ViewRef }} from "nsh";
function App() {{ const open = signal(true), design = signal<ViewRef>(), docs = signal<ViewRef>();
  return <View style={{{{ flex: 1 }}}}><View role="button" testID="projects" onPress={{() => open.set(!open())}} accessibilityControls={{[design(), docs()].filter((r): r is ViewRef => r != null)}}><Text>{{open() ? "Expanded" : "Collapsed"}}</Text></View>{list_rows}</View>; }}
mount(App);"#), vec![("Collapsed", &[][..]), ("Expanded", &["design", "docs"])]),
        (r#"import { mount, signal, Text, View, type ViewRef } from "nsh";
function App() { const steps = ["mixed", "partial", "empty"] as const; const idx = signal(0), design = signal<ViewRef>(), docs = signal<ViewRef>();
  const controls = () => idx() === 0 ? [design(), "bad", docs()] : idx() === 1 ? [docs(), null] : ["bad"];
  return <View><View role="button" testID="projects" onPress={() => idx.set(idx() + 1)} accessibilityControls={controls() as readonly ViewRef[]}><Text>{steps[idx()]}</Text></View><View testID="design" ref={design}/><View testID="docs" ref={docs}/></View>; }
mount(App);"#.into(), vec![("partial", &["docs"][..]), ("empty", &[])]),
    ];
    for (src, steps) in cases {
        let (engine, rx) = start(&src);
        let mut batches = vec![
            rx.recv_timeout(Duration::from_secs(5))
                .expect("first frame"),
        ];
        let (id, initial) = wait(&rx, &mut batches, 2);
        assert_eq!(
            initial,
            [view_in(&batches, "design").0, view_in(&batches, "docs").0]
        );
        for (label, want) in steps {
            engine
                .control()
                .dispatch_event(id, EventKind::Press, EventPayload::None);
            batches.extend(until(&rx, |b| shows(b, label)));
            let (_, got) = wait(&rx, &mut batches, want.len());
            let expected: Vec<_> = want.iter().map(|n| view_in(&batches, n).0).collect();
            assert_eq!(got, expected);
        }
    }
}

#[test]
fn reparenting_controlled_target_into_culled_scroll_branch_in_tsx() {
    let src = r#"import { mount, Scroll, signal, Text, View } from "nsh";
function App() {
  const pinned = signal(true);
  const panel = <View testID="panel"><Text>Details</Text></View>;
  return (
    <View style={{ height: 200 }}>
      <View
        role="button"
        testID="ctrl"
        accessibilityControls={[panel]}
        onPress={() => pinned.set(false)}
      >
        <Text>{pinned() ? "Pinned" : "Moved"}</Text>
      </View>
      {pinned() ? panel : null}
      <Scroll style={{ height: 100 }}>
        <View style={{ height: 2000 }} />
        <View style={{ height: 50 }}>{!pinned() ? panel : null}</View>
      </Scroll>
    </View>
  );
}
mount(App);"#;
    let latest_controls = |batches: &[MountBatch], name: &str| {
        batches
            .iter()
            .flat_map(|b| &b.items)
            .rev()
            .find_map(|i| match i {
                MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some(name) => {
                    Some((*id, props.accessibility.controls.clone()))
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing ViewProps for {name}"))
    };
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut cfg = app_config(src, Environment::default(), None, None);
    cfg.content_culling = true;
    let engine = Engine::start(cfg, || ApproxTextEngine, ChannelSink(tx)).unwrap();
    let mut batches = vec![
        rx.recv_timeout(Duration::from_secs(5))
            .expect("first frame"),
    ];
    batches.extend(settle(&rx));
    let (ctrl_id, initial_controls) = latest_controls(&batches, "ctrl");
    let (panel_id, _) = latest_controls(&batches, "panel");
    assert_eq!(initial_controls, vec![panel_id]);

    let pre_len = batches.len();
    engine
        .control()
        .dispatch_event(ctrl_id, EventKind::Press, EventPayload::None);
    batches.extend(until(&rx, |b| shows(b, "Moved")));
    let delta: Vec<_> = batches[pre_len..].iter().flat_map(|b| &b.items).collect();
    assert!(
        delta
            .iter()
            .any(|i| matches!(i, MountItem::Remove { id } if *id == panel_id))
    );
    assert!(
        !delta
            .iter()
            .any(|i| matches!(i, MountItem::Insert { child, .. } if *child == panel_id))
    );
    let (_, after_move_controls) = latest_controls(&batches, "ctrl");
    assert_eq!(after_move_controls.as_slice(), &[] as &[u32]);
}

#[test]
fn hidden_dialog_target_is_excluded_from_accessibility_controls() {
    let src = r#"import { mount, signal, Text, View, type ViewRef } from "nsh";
import { Dialog } from "nsh/base";

function App() {
  const shown = signal(true);
  const dialogBody = signal<ViewRef>();
  return (
    <View style={{ flex: 1 }}>
      <View
        role="button"
        testID="ctrl"
        accessibilityControls={dialogBody() ? [dialogBody()!] : []}
        onPress={() => shown.set(!shown())}
      >
        <Text>{shown() ? "Shown" : "Hidden"}</Text>
      </View>
      <View style={{ display: shown() ? "flex" : "none" }}>
        <Dialog open={true}>
          <View testID="dialog-body" ref={dialogBody}>
            <Text>Dialog content</Text>
          </View>
        </Dialog>
      </View>
    </View>
  );
}
mount(App);"#;
    let latest_controls = |batches: &[MountBatch], name: &str| {
        batches
            .iter()
            .flat_map(|b| &b.items)
            .rev()
            .find_map(|i| match i {
                MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some(name) => {
                    Some((*id, props.accessibility.controls.clone()))
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing ViewProps for {name}"))
    };
    let (engine, rx) = start(src);
    let mut batches = vec![
        rx.recv_timeout(Duration::from_secs(5))
            .expect("first frame"),
    ];
    batches.extend(settle(&rx));
    let (ctrl_id, initial_controls) = latest_controls(&batches, "ctrl");
    let (body_id, _) = latest_controls(&batches, "dialog-body");
    assert_eq!(initial_controls, vec![body_id]);

    engine
        .control()
        .dispatch_event(ctrl_id, EventKind::Press, EventPayload::None);
    batches.extend(until(&rx, |b| shows(b, "Hidden")));
    assert_eq!(latest_controls(&batches, "ctrl").1, Vec::<u32>::new());

    engine
        .control()
        .dispatch_event(ctrl_id, EventKind::Press, EventPayload::None);
    batches.extend(until(&rx, |b| shows(b, "Shown")));
    assert_eq!(latest_controls(&batches, "ctrl").1, vec![body_id]);
}

const BASE_FOCUSABLE_HOST: &str = r#"import { mount, Text, View } from "nsh";
import { Button, Switch } from "nsh/base";

function App() {
  return (
    <View>
      <Button testID="skipped" focusable={false}>
        <Text>Pointer only</Text>
      </Button>
      <Switch testID="switch" focusable={false} />
      <Button testID="stop">
        <Text>Stop</Text>
      </Button>
    </View>
  );
}

mount(App);
"#;

/// `focusable` on a component goes on its host, the view Tab stops at, as
/// on a view: false leaves a pressable component to the pointer, and a
/// component given none keeps its own.
#[test]
fn a_component_host_takes_focusable() {
    let (_engine, rx) = start(BASE_FOCUSABLE_HOST);
    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first frame");
    let focusable = |test_id: &str| {
        first
            .items
            .iter()
            .rev()
            .find_map(|i| match i {
                MountItem::ViewProps { props, .. } if props.test_id.as_deref() == Some(test_id) => {
                    Some(props.focusable)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("{test_id}"))
    };
    assert_eq!(focusable("skipped"), Some(false));
    assert_eq!(focusable("switch"), Some(false));
    assert_eq!(focusable("stop"), None);
}

const BASE_SWITCH: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Switch } from "nsh/base";

function App() {
  const on = signal(false);
  const changes = signal<boolean[]>([]);
  const parts = {
    trackClass: "w-[20px] checked:bg-[#00ff00]",
    thumbClass: "w-[10px] checked:translate-x-[6px] disabled:opacity-50 active:w-[14px]",
  };
  return (
    <View>
      <Switch
        testID="wifi"
        checked={on()}
        checkedStyle={{ backgroundColor: "#0000ff" }}
        onChange={({ checked: next }) => {
          changes.set([...changes(), next]);
          on.set(next);
        }}
        {...parts}
      >
        <Text>Wi-Fi</Text>
      </Switch>
      <Switch
        testID="locked"
        checked
        accessibilityLabel="Locked"
        onChange={({ checked: next }) => changes.set([...changes(), next])}
        {...parts}
      />
      <Switch testID="off" checked disabled {...parts} />
      <Text>{`Changes: ${changes().join(",")}`}</Text>
    </View>
  );
}

mount(App);
"##;

/// `nsh/base`'s `Switch`: the switch role and its value for screen readers
/// on its root alone, presses reporting the next value while the app owns
/// it, and the track and thumb styled by the switch's state.
#[test]
fn a_base_switch_reports_the_next_value_and_styles_its_parts() {
    use nsh_core::{AccessibilityRole, Checked, ViewProps};
    let (engine, rx) = start(BASE_SWITCH);
    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first frame");
    assert!(shows(&first, "Changes: "));
    let view_props = |batch: &MountBatch, view| {
        batch.items.iter().rev().find_map(|i| match i {
            MountItem::ViewProps { id, props } if *id == view => Some(props.clone()),
            _ => None,
        })
    };
    let root = |test_id: &str| {
        first
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some(test_id) => {
                    Some(*id)
                }
                _ => None,
            })
            .expect(test_id)
    };
    // The view inside `parent` (a part; the label is text).
    let child = |parent: u32| {
        let views: Vec<u32> = first
            .items
            .iter()
            .filter_map(|i| match i {
                MountItem::Create {
                    id,
                    kind: nsh_core::ViewKind::View,
                } => Some(*id),
                _ => None,
            })
            .collect();
        first
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::Insert {
                    parent: p, child, ..
                } if *p == parent && views.contains(child) => Some(*child),
                _ => None,
            })
            .expect("a part")
    };
    let (wifi, locked, off) = (root("wifi"), root("locked"), root("off"));
    let (track, thumb) = (child(wifi), child(child(wifi)));
    let style = |batches: &[MountBatch], view| {
        batches
            .iter()
            .rev()
            .flat_map(|b| b.items.iter().rev())
            .find_map(|i| match i {
                MountItem::ViewStyle { id, style } if *id == view => Some(style.clone()),
                _ => None,
            })
            .unwrap_or_default()
    };
    let state = |props: &ViewProps| props.accessibility.state;

    // The root is the switch for screen readers; its parts are no
    // accessibility elements.
    let props = view_props(&first, wifi).unwrap();
    assert_eq!(props.accessibility.role, AccessibilityRole::Switch);
    assert_eq!(state(&props).checked, Some(Checked::False));
    assert!(view_props(&first, track).is_none());
    assert!(view_props(&first, thumb).is_none());
    assert_eq!(
        view_props(&first, locked)
            .unwrap()
            .accessibility
            .label
            .as_deref(),
        Some("Locked")
    );
    let unchecked = std::slice::from_ref(&first);
    assert!(style(unchecked, thumb).transform.ops().is_empty());

    // Held down (wherever on it): the parts' `active:` follows the
    // switch's press as the platform reports it, until it is released.
    let thumb_width = |b: &MountBatch| {
        b.items.iter().rev().find_map(|i| match i {
            MountItem::Frame { id, frame } if *id == thumb => Some(frame.size.width.0),
            _ => None,
        })
    };
    assert_eq!(thumb_width(&first), Some(10.0));
    assert!(first.items.iter().any(|i| matches!(
        i,
        MountItem::TrackStates { id, states }
            if *id == wifi && states & nsh_core::tailwind::state::PRESSED != 0
    )));
    engine
        .control()
        .set_states(wifi, nsh_core::tailwind::state::PRESSED);
    let held = until(&rx, |b| thumb_width(b) == Some(14.0));
    assert!(held.iter().any(|b| thumb_width(b) == Some(14.0)));
    engine.control().set_states(wifi, 0);
    let released = until(&rx, |b| thumb_width(b) == Some(10.0));
    assert!(released.iter().any(|b| thumb_width(b) == Some(10.0)));

    // A press reports the next value; the app sets it, so the switch, its
    // `checkedStyle` and its parts' `checked:` classes follow.
    engine
        .control()
        .dispatch_event(wifi, EventKind::Press, EventPayload::None);
    let after = until(&rx, |b| shows(b, "Changes: true"));
    let props = after
        .iter()
        .rev()
        .find_map(|b| view_props(b, wifi))
        .unwrap();
    assert_eq!(state(&props).checked, Some(Checked::True));
    assert_eq!(style(&after, wifi).background_color.0, 0x0000_ffff);
    assert_eq!(style(&after, track).background_color.0, 0x00ff_00ff);
    assert_eq!(style(&after, thumb).transform.ops()[0].value, 6.0);
    assert!(after.iter().all(|b| view_props(b, thumb).is_none()));

    // The value is the app's: a switch it keeps checked reports `false`
    // and stays checked.
    engine
        .control()
        .dispatch_event(locked, EventKind::Press, EventPayload::None);
    let after = until(&rx, |b| shows(b, "Changes: true,false"));
    assert!(after.iter().any(|b| shows(b, "Changes: true,false")));
    assert!(after.iter().all(|b| view_props(b, locked).is_none()));

    // Disabled: no presses, dimmed for screen readers, and its parts take
    // `disabled:` over `checked:`.
    let disabled = view_props(&first, off).unwrap();
    assert!(state(&disabled).disabled);
    assert_eq!(state(&disabled).checked, Some(Checked::True));
    assert!(!first.items.iter().any(|i| matches!(
        i,
        MountItem::Events { id, events } if *id == off && events.contains(EventKind::Press)
    )));
    let off_thumb = child(child(off));
    let thumb_style = style(unchecked, off_thumb);
    assert_eq!(thumb_style.opacity, 0.5);
    assert_eq!(thumb_style.transform.ops()[0].value, 6.0);
    assert!(view_props(&first, off_thumb).is_none());
}

const BASE_CHECKBOX: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Checkbox } from "nsh/base";

function App() {
  const all = signal(false);
  const some = signal(true);
  const changes = signal<boolean[]>([]);
  const parts = {
    indicatorClass:
      "w-[20px] checked:bg-[#00ff00] indeterminate:bg-[#ff0000] disabled:opacity-50",
  };
  return (
    <View>
      <Checkbox
        testID="all"
        checked={all()}
        indeterminate={some() && !all()}
        checkedStyle={{ backgroundColor: "#0000ff" }}
        indeterminateStyle={{ backgroundColor: "#ffff00" }}
        onChange={({ checked: next }) => {
          changes.set([...changes(), next]);
          all.set(next);
        }}
        indicator={<Text>{all() ? "✓" : "-"}</Text>}
        {...parts}
      >
        <Text>All</Text>
      </Checkbox>
      <Checkbox
        testID="kept"
        checked
        accessibilityLabel="Kept"
        onChange={({ checked: next }) => changes.set([...changes(), next])}
        {...parts}
      />
      <Checkbox testID="off" checked disabled role="menuitem" {...parts} />
      <Text>{`Changes: ${changes().join(",")}`}</Text>
    </View>
  );
}

mount(App);
"##;

/// `nsh/base`'s `Checkbox`: the checkbox role and its value (mixed
/// included) for screen readers on its root alone, presses reporting the
/// next value while the app owns it, and the indicator styled by the
/// checkbox's state with the app's mark inside.
#[test]
fn a_base_checkbox_reports_the_next_value_and_styles_its_indicator() {
    use nsh_core::{AccessibilityRole, Checked, ViewProps};
    let (engine, rx) = start(BASE_CHECKBOX);
    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first frame");
    assert!(shows(&first, "Changes: "));
    assert!(shows(&first, "-"), "the app's mark in the indicator");
    let view_props = |batch: &MountBatch, view| {
        batch.items.iter().rev().find_map(|i| match i {
            MountItem::ViewProps { id, props } if *id == view => Some(props.clone()),
            _ => None,
        })
    };
    let root = |test_id: &str| {
        first
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some(test_id) => {
                    Some(*id)
                }
                _ => None,
            })
            .expect(test_id)
    };
    // The first view inside `parent`: the indicator.
    let indicator = |parent: u32| {
        let views: Vec<u32> = first
            .items
            .iter()
            .filter_map(|i| match i {
                MountItem::Create {
                    id,
                    kind: nsh_core::ViewKind::View,
                } => Some(*id),
                _ => None,
            })
            .collect();
        first
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::Insert {
                    parent: p, child, ..
                } if *p == parent && views.contains(child) => Some(*child),
                _ => None,
            })
            .expect("the indicator")
    };
    let (all, kept, off) = (root("all"), root("kept"), root("off"));
    let mark = indicator(all);
    let style = |batches: &[MountBatch], view| {
        batches
            .iter()
            .rev()
            .flat_map(|b| b.items.iter().rev())
            .find_map(|i| match i {
                MountItem::ViewStyle { id, style } if *id == view => Some(style.clone()),
                _ => None,
            })
            .unwrap_or_default()
    };
    let state = |props: &ViewProps| props.accessibility.state;

    // Indeterminate: mixed for screen readers on the root alone;
    // `indeterminateStyle` on the root, `indeterminate:` on the indicator.
    let props = view_props(&first, all).unwrap();
    assert_eq!(props.accessibility.role, AccessibilityRole::Checkbox);
    assert_eq!(state(&props).checked, Some(Checked::Mixed));
    assert!(view_props(&first, mark).is_none());
    let mixed = std::slice::from_ref(&first);
    assert_eq!(style(mixed, all).background_color.0, 0xffff_00ff);
    assert_eq!(style(mixed, mark).background_color.0, 0xff00_00ff);
    assert_eq!(
        view_props(&first, kept)
            .unwrap()
            .accessibility
            .label
            .as_deref(),
        Some("Kept")
    );

    // A press from indeterminate asks for checked; the app sets it, so the
    // checkbox, its `checkedStyle`, the indicator's `checked:` classes and
    // the app's mark follow.
    engine
        .control()
        .dispatch_event(all, EventKind::Press, EventPayload::None);
    let after = until(&rx, |b| shows(b, "Changes: true"));
    let props = after.iter().rev().find_map(|b| view_props(b, all)).unwrap();
    assert_eq!(state(&props).checked, Some(Checked::True));
    assert_eq!(style(&after, all).background_color.0, 0x0000_ffff);
    assert_eq!(style(&after, mark).background_color.0, 0x00ff_00ff);
    assert!(after.iter().any(|b| shows(b, "✓")));
    assert!(after.iter().all(|b| view_props(b, mark).is_none()));

    // From checked it asks for unchecked; the app's value stays the
    // value: a checkbox it keeps checked stays checked.
    engine
        .control()
        .dispatch_event(kept, EventKind::Press, EventPayload::None);
    let after = until(&rx, |b| shows(b, "Changes: true,false"));
    assert!(after.iter().all(|b| view_props(b, kept).is_none()));

    // Disabled: no presses, dimmed for screen readers, its own role, and
    // its indicator takes `disabled:` with `checked:`.
    let disabled = view_props(&first, off).unwrap();
    assert!(state(&disabled).disabled);
    assert_eq!(state(&disabled).checked, Some(Checked::True));
    assert_eq!(disabled.accessibility.role, AccessibilityRole::Menuitem);
    assert!(!first.items.iter().any(|i| matches!(
        i,
        MountItem::Events { id, events } if *id == off && events.contains(EventKind::Press)
    )));
    let off_mark = style(mixed, indicator(off));
    assert_eq!(off_mark.opacity, 0.5);
    assert_eq!(off_mark.background_color.0, 0x00ff_00ff);
}

const BASE_RADIO: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Radio, RadioGroup } from "nsh/base";

function App() {
  const plan = signal("a");
  const changes = signal<string[]>([]);
  const radio = (value: string, label: string, disabled = false) => (
    <Radio
      testID={value}
      checked={plan() === value}
      disabled={disabled}
      accessibilityLabel={label}
      class="group flex-row disabled:opacity-50"
      checkedStyle={{ backgroundColor: "#0000ff" }}
      onChange={({ checked: next }) => {
        changes.set([...changes(), `${value}:${next}`]);
        plan.set(value);
      }}
    >
      <View class="w-[20px] group-checked:bg-[#00ff00]" />
      <Text>{label}</Text>
    </Radio>
  );
  return (
    <View>
      <RadioGroup testID="plans" class="flex-row" accessibilityLabel="Plan">
        {radio("a", "Basic")}
        {radio("b", "Pro")}
        {radio("c", "Team", true)}
      </RadioGroup>
      <Text>{`Changes: ${changes().join(",")}`}</Text>
    </View>
  );
}

mount(App);
"##;

/// `nsh/base`'s `Radio` in a `RadioGroup`: the radio group role and the
/// app's name on the group, the radio role and its checked state on each radio alone, a
/// press on an unchecked radio asking for `true` while the app owns which
/// one is checked, a checked or disabled radio reporting nothing, and the
/// app's dot inside following the radio with `group-checked:`.
#[test]
fn a_base_radio_asks_to_be_checked_and_its_group_holds_no_value() {
    use nsh_core::{AccessibilityRole, Checked, ViewProps};
    let (engine, rx) = start(BASE_RADIO);
    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first frame");
    assert!(shows(&first, "Changes: "));
    let view_props = |batch: &MountBatch, view| {
        batch.items.iter().rev().find_map(|i| match i {
            MountItem::ViewProps { id, props } if *id == view => Some(props.clone()),
            _ => None,
        })
    };
    let root = |test_id: &str| {
        first
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some(test_id) => {
                    Some(*id)
                }
                _ => None,
            })
            .expect(test_id)
    };
    // The first view inside `parent`: the app's dot.
    let dot = |parent: u32| {
        let views: Vec<u32> = first
            .items
            .iter()
            .filter_map(|i| match i {
                MountItem::Create {
                    id,
                    kind: nsh_core::ViewKind::View,
                } => Some(*id),
                _ => None,
            })
            .collect();
        first
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::Insert {
                    parent: p, child, ..
                } if *p == parent && views.contains(child) => Some(*child),
                _ => None,
            })
            .expect("the dot")
    };
    let style = |batches: &[MountBatch], view| {
        batches
            .iter()
            .rev()
            .flat_map(|b| b.items.iter().rev())
            .find_map(|i| match i {
                MountItem::ViewStyle { id, style } if *id == view => Some(style.clone()),
                _ => None,
            })
            .unwrap_or_default()
    };
    let state = |props: &ViewProps| props.accessibility.state;
    let (plans, a, b, c) = (root("plans"), root("a"), root("b"), root("c"));
    let (dot_a, dot_b) = (dot(a), dot(b));
    let initial = std::slice::from_ref(&first);

    // The group: a radio group for screen readers, named by the app
    // (`accessibilityLabel`) and laid out by it.
    let group = view_props(&first, plans).unwrap();
    assert_eq!(group.accessibility.role, AccessibilityRole::Radiogroup);
    assert_eq!(group.accessibility.label.as_deref(), Some("Plan"));

    // The checked radio: checked and selected for screen readers, its
    // `checkedStyle`, and the app's dot `group-checked:`.
    let props = view_props(&first, a).unwrap();
    assert_eq!(props.accessibility.role, AccessibilityRole::Radio);
    assert_eq!(props.accessibility.label.as_deref(), Some("Basic"));
    assert_eq!(state(&props).checked, Some(Checked::True));
    assert!(state(&props).selected);
    assert_eq!(style(initial, a).background_color.0, 0x0000_ffff);
    assert_eq!(style(initial, dot_a).background_color.0, 0x00ff_00ff);
    let props = view_props(&first, b).unwrap();
    assert_eq!(state(&props).checked, Some(Checked::False));
    assert!(!state(&props).selected);
    assert_eq!(style(initial, dot_b).background_color.0, 0);
    // The dot is a part of the radio, no second element.
    assert!(view_props(&first, dot_a).is_none());

    // A press on an unchecked radio asks for `true`; the app checks it and
    // unchecks the other, and the styles follow.
    engine
        .control()
        .dispatch_event(b, EventKind::Press, EventPayload::None);
    let after = until(&rx, |b| shows(b, "Changes: b:true"));
    assert!(after.iter().any(|batch| shows(batch, "Changes: b:true")));
    let now = |view| after.iter().rev().find_map(|batch| view_props(batch, view));
    assert_eq!(state(&now(b).unwrap()).checked, Some(Checked::True));
    assert_eq!(state(&now(a).unwrap()).checked, Some(Checked::False));
    assert_eq!(style(&after, b).background_color.0, 0x0000_ffff);
    assert_eq!(style(&after, dot_b).background_color.0, 0x00ff_00ff);
    assert_eq!(style(&after, dot_a).background_color.0, 0);

    // A checked radio cannot uncheck itself: a press on it reports
    // nothing, so the next change the app sees is `a`'s.
    engine
        .control()
        .dispatch_event(b, EventKind::Press, EventPayload::None);
    engine
        .control()
        .dispatch_event(a, EventKind::Press, EventPayload::None);
    let after = until(&rx, |batch| shows(batch, "Changes: b:true,a:true"));
    assert!(
        after
            .iter()
            .any(|batch| shows(batch, "Changes: b:true,a:true"))
    );

    // Disabled: no presses, dimmed for screen readers.
    let disabled = view_props(&first, c).unwrap();
    assert!(state(&disabled).disabled);
    assert_eq!(state(&disabled).checked, Some(Checked::False));
    assert!(!first.items.iter().any(|i| matches!(
        i,
        MountItem::Events { id, events } if *id == c && events.contains(EventKind::Press)
    )));
    assert_eq!(style(initial, c).opacity, 0.5);
}

const BASE_TABS: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Tab, Tabs } from "nsh/base";

function App() {
  const current = signal("a");
  const presses = signal<string[]>([]);
  const tab = (value: string, label: string, disabled = false) => (
    <Tab
      testID={value}
      selected={current() === value}
      disabled={disabled}
      accessibilityLabel={label}
      class="group flex-row disabled:opacity-50"
      selectedStyle={{ backgroundColor: "#0000ff" }}
      onPress={() => {
        presses.set([...presses(), value]);
        current.set(value);
      }}
    >
      <View class="w-[20px] group-selected:bg-[#00ff00]" />
      <Text>{label}</Text>
    </Tab>
  );
  return (
    <View>
      <Tabs testID="sections" class="flex-row" accessibilityLabel="Sections">
        {tab("a", "Overview")}
        {tab("b", "Activity")}
        {tab("c", "Billing", true)}
      </Tabs>
      <Text>{`Presses: ${presses().join(",")}`}</Text>
    </View>
  );
}

mount(App);
"##;

/// `nsh/base`'s `Tab` in `Tabs`: the tab list role and the app's name on
/// the list, the tab role and its selected state on each tab alone, a
/// press reported with `onPress` (the selected tab's too) while the app
/// owns which tab is selected, a disabled tab reporting nothing, and the
/// app's content inside following the tab with `group-selected:`.
#[test]
fn a_base_tab_reports_presses_and_its_list_holds_no_value() {
    use nsh_core::{AccessibilityRole, ViewProps};
    let (engine, rx) = start(BASE_TABS);
    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first frame");
    assert!(shows(&first, "Presses: "));
    let view_props = |batch: &MountBatch, view| {
        batch.items.iter().rev().find_map(|i| match i {
            MountItem::ViewProps { id, props } if *id == view => Some(props.clone()),
            _ => None,
        })
    };
    let root = |test_id: &str| {
        first
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some(test_id) => {
                    Some(*id)
                }
                _ => None,
            })
            .expect(test_id)
    };
    // The first view inside `parent`: the app's marker.
    let marker = |parent: u32| {
        let views: Vec<u32> = first
            .items
            .iter()
            .filter_map(|i| match i {
                MountItem::Create {
                    id,
                    kind: nsh_core::ViewKind::View,
                } => Some(*id),
                _ => None,
            })
            .collect();
        first
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::Insert {
                    parent: p, child, ..
                } if *p == parent && views.contains(child) => Some(*child),
                _ => None,
            })
            .expect("the marker")
    };
    let style = |batches: &[MountBatch], view| {
        batches
            .iter()
            .rev()
            .flat_map(|b| b.items.iter().rev())
            .find_map(|i| match i {
                MountItem::ViewStyle { id, style } if *id == view => Some(style.clone()),
                _ => None,
            })
            .unwrap_or_default()
    };
    let state = |props: &ViewProps| props.accessibility.state;
    let (sections, a, b, c) = (root("sections"), root("a"), root("b"), root("c"));
    let (marker_a, marker_b) = (marker(a), marker(b));
    let initial = std::slice::from_ref(&first);

    // The list: a tab list for screen readers, named by the app
    // (`accessibilityLabel`) and laid out by it; with no `orientation` it
    // reports none, and both pairs of arrows move.
    let list = view_props(&first, sections).unwrap();
    assert_eq!(list.accessibility.role, AccessibilityRole::Tablist);
    assert_eq!(list.accessibility.label.as_deref(), Some("Sections"));
    assert_eq!(
        list.accessibility.orientation, None,
        "a list with no orientation reports none"
    );

    // The selected tab: selected for screen readers, its `selectedStyle`,
    // and the app's marker `group-selected:`.
    let props = view_props(&first, a).unwrap();
    assert_eq!(props.accessibility.role, AccessibilityRole::Tab);
    assert_eq!(props.accessibility.label.as_deref(), Some("Overview"));
    assert!(state(&props).selected);
    assert_eq!(state(&props).checked, None);
    assert_eq!(style(initial, a).background_color.0, 0x0000_ffff);
    assert_eq!(style(initial, marker_a).background_color.0, 0x00ff_00ff);
    let props = view_props(&first, b).unwrap();
    assert_eq!(props.accessibility.role, AccessibilityRole::Tab);
    assert!(!state(&props).selected);
    assert_eq!(style(initial, b).background_color.0, 0);
    assert_eq!(style(initial, marker_b).background_color.0, 0);
    // The marker is a part of the tab, no second element.
    assert!(view_props(&first, marker_a).is_none());

    // A press reports `onPress`; the app selects the tab and deselects the
    // other, and the styles follow.
    engine
        .control()
        .dispatch_event(b, EventKind::Press, EventPayload::None);
    let after = until(&rx, |batch| shows(batch, "Presses: b"));
    let now = |view| after.iter().rev().find_map(|batch| view_props(batch, view));
    assert!(state(&now(b).unwrap()).selected);
    assert!(!state(&now(a).unwrap()).selected);
    assert_eq!(style(&after, b).background_color.0, 0x0000_ffff);
    assert_eq!(style(&after, marker_b).background_color.0, 0x00ff_00ff);
    assert_eq!(style(&after, a).background_color.0, 0);
    assert_eq!(style(&after, marker_a).background_color.0, 0);

    // The selected tab reports its presses too (the app may scroll its
    // content to the top).
    engine
        .control()
        .dispatch_event(b, EventKind::Press, EventPayload::None);
    let after = until(&rx, |batch| shows(batch, "Presses: b,b"));
    assert!(after.iter().any(|batch| shows(batch, "Presses: b,b")));

    // Disabled: no presses, dimmed for screen readers.
    let disabled = view_props(&first, c).unwrap();
    assert!(state(&disabled).disabled);
    assert!(!state(&disabled).selected);
    assert!(!first.items.iter().any(|i| matches!(
        i,
        MountItem::Events { id, events } if *id == c && events.contains(EventKind::Press)
    )));
    assert_eq!(style(initial, c).opacity, 0.5);
}

const BASE_ROVING: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Radio, RadioGroup, Tab, Tabs } from "nsh/base";
import { Window } from "nsh/desktop";

function App() {
  const current = signal("b");
  const plan = signal("");
  const log = signal<string[]>([]);
  const say = (s: string) => log.set([...log(), s]);
  const tab = (value: string, disabled = false) => (
    <Tab
      testID={value}
      selected={current() === value}
      disabled={disabled}
      onPress={() => {
        say(`tab ${value}`);
        current.set(value);
      }}
    >
      <Text>{value}</Text>
    </Tab>
  );
  const radio = (value: string, disabled = false) => (
    <Radio
      testID={value}
      checked={plan() === value}
      disabled={disabled}
      onChange={({ checked: next }) => {
        say(`radio ${value}:${next}`);
        plan.set(value);
      }}
    >
      <Text>{value}</Text>
    </Radio>
  );
  return (
    <View>
      <Tabs testID="sections" orientation="horizontal" class="flex-row">
        {tab("a")}
        {tab("b")}
        {tab("c", true)}
        {tab("d")}
      </Tabs>
      <RadioGroup>
        {radio("x")}
        {radio("y", true)}
        {radio("z")}
      </RadioGroup>
      <Text>{`Log: ${log().join(",")}`}</Text>
    </View>
  );
}

mount(() => <Window id="main"><App /></Window>);
"##;

/// `nsh/base`'s `Tabs` and `RadioGroup` as WAI-ARIA's roving focus: only
/// the selected tab (the first enabled radio while none is checked) is a
/// stop of the keyboard focus; while an item has the focus the group binds
/// its arrow keys, which make the next enabled item the stop, focus it and
/// activate it (a tab's `onPress`, a radio's `onChange(true)`), around the
/// ends; the bindings go when the focus leaves.
#[test]
fn base_tabs_and_radio_groups_rove_the_keyboard_focus() {
    use std::sync::Arc;

    use nsh_core::keymap::{KeyMatch, Keymap, Keystroke};

    let (engine, rx) = start_in(
        BASE_ROVING,
        Environment {
            os: nsh_engine::Os::MacOs,
            ..Environment::default()
        },
    );
    let mut batches = until(&rx, |batch| shows(batch, "Log: "));
    let id = |batches: &[MountBatch], test_id: &str| {
        batches
            .iter()
            .flat_map(|b| b.items.iter())
            .find_map(|i| match i {
                MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some(test_id) => {
                    Some(*id)
                }
                _ => None,
            })
            .expect(test_id)
    };
    let [sections, a, b, c, d, x, y, z] =
        ["sections", "a", "b", "c", "d", "x", "y", "z"].map(|t| id(&batches, t));
    let list = batches
        .iter()
        .flat_map(|b| b.items.iter())
        .find_map(|i| match i {
            MountItem::ViewProps { id, props } if *id == sections => Some(props.clone()),
            _ => None,
        })
        .expect("the list's props");
    assert_eq!(
        list.accessibility.orientation,
        Some(nsh_core::geometry::Axis::Horizontal),
        "the app's orientation reaches the accessibility props"
    );
    // The newest `focusable` of each view.
    let stops = |batches: &[MountBatch], views: &[u32]| -> Vec<u32> {
        views
            .iter()
            .copied()
            .filter(|&view| {
                batches
                    .iter()
                    .rev()
                    .flat_map(|b| b.items.iter().rev())
                    .find_map(|i| match i {
                        MountItem::ViewProps { id, props } if *id == view => Some(props.focusable),
                        _ => None,
                    })
                    .flatten()
                    == Some(true)
            })
            .collect()
    };
    let keymap = |batches: &[MountBatch]| -> Option<Arc<Keymap>> {
        batches
            .iter()
            .rev()
            .flat_map(|b| b.items.iter().rev())
            .find_map(|i| match i {
                MountItem::Keymap(keymap) => Some(keymap.clone()),
                _ => None,
            })
    };
    let bound = |keymap: &Keymap, keystroke: &str| {
        let stroke = Keystroke::parse(keystroke, nsh_engine::Os::MacOs).unwrap();
        match find_in_any(keymap, stroke) {
            KeyMatch::Fire(id) => Some(id),
            _ => None,
        }
    };
    let focus_calls = |batches: &[MountBatch]| -> Vec<u32> {
        batches
            .iter()
            .flat_map(|b| b.items.iter())
            .filter_map(|i| match i {
                MountItem::Command {
                    id,
                    command: Command::Focus,
                } => Some(*id),
                _ => None,
            })
            .collect()
    };
    let press = |keymap: &Keymap, keystroke: &str| {
        let id = bound(keymap, keystroke).unwrap_or_else(|| panic!("{keystroke} is not bound"));
        engine.control().dispatch_event(
            ROOT_ID,
            EventKind::KeyCommand,
            EventPayload::Value(PayloadValue::Number(f64::from(id))),
        );
    };

    // One stop per group: the selected tab; the first radio, none checked.
    assert_eq!(stops(&batches, &[a, b, c, d]), [b]);
    assert_eq!(stops(&batches, &[x, y, z]), [x]);
    // No arrow keys while the focus is elsewhere.
    assert!(keymap(&batches).is_none_or(|k| bound(&k, "right").is_none()));

    // The focus reaches the selected tab: the list's keys are bound.
    engine
        .control()
        .dispatch_event(b, EventKind::Focus, EventPayload::None);
    batches.extend(until(&rx, |batch| {
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Keymap(_)))
    }));
    let keys = keymap(&batches).expect("the list's keys");
    for keystroke in ["left", "right", "home", "end"] {
        assert!(bound(&keys, keystroke).is_some(), "{keystroke}");
    }
    // A horizontal list leaves Up and Down to the page.
    for keystroke in ["up", "down"] {
        assert!(bound(&keys, keystroke).is_none(), "{keystroke}");
    }
    // Right passes the disabled tab: d becomes the stop, gets the focus
    // and reports a press.
    press(&keys, "right");
    let after = until(&rx, |batch| shows(batch, "Log: tab d"));
    assert_eq!(focus_calls(&after), [d]);
    batches.extend(after);
    assert_eq!(stops(&batches, &[a, b, c, d]), [d]);
    // Around the end, to the first.
    press(&keys, "right");
    let after = until(&rx, |batch| shows(batch, "Log: tab d,tab a"));
    assert_eq!(focus_calls(&after), [a]);
    batches.extend(after);
    // End: the last enabled tab.
    press(&keys, "end");
    batches.extend(until(&rx, |batch| shows(batch, "Log: tab d,tab a,tab d")));
    assert_eq!(stops(&batches, &[a, b, c, d]), [d]);

    // The focus leaves the list: its keys go.
    engine
        .control()
        .dispatch_event(d, EventKind::Blur, EventPayload::None);
    batches.extend(until(&rx, |batch| {
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Keymap(_)))
    }));
    assert!(bound(&keymap(&batches).unwrap(), "right").is_none());

    // The radio group: Down past the disabled radio checks z, Down again
    // wraps to x.
    engine
        .control()
        .dispatch_event(x, EventKind::Focus, EventPayload::None);
    batches.extend(until(&rx, |batch| {
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Keymap(_)))
    }));
    let keys = keymap(&batches).expect("the group's keys");
    assert!(bound(&keys, "home").is_none(), "radio groups have no Home");
    press(&keys, "down");
    let after = until(&rx, |batch| {
        shows(batch, "Log: tab d,tab a,tab d,radio z:true")
    });
    assert_eq!(focus_calls(&after), [z]);
    batches.extend(after);
    assert_eq!(stops(&batches, &[x, y, z]), [z]);
    press(&keys, "down");
    let log = "Log: tab d,tab a,tab d,radio z:true,radio x:true";
    let after = until(&rx, |batch| shows(batch, log));
    assert!(after.iter().any(|batch| shows(batch, log)));
}

const BASE_TOGGLE: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Toggle, ToggleGroup } from "nsh/base";
import { Window } from "nsh/desktop";

function App() {
  const marks = signal<string[]>(["b"]);
  const locked = signal(false);
  const log = signal<string[]>([]);
  const toggle = (value: string, label: string, disabled = false) => (
    <Toggle
      testID={value}
      pressed={marks().includes(value)}
      disabled={disabled}
      accessibilityLabel={label}
      class="group flex-row disabled:opacity-50"
      pressedStyle={{ backgroundColor: "#0000ff" }}
      onChange={({ pressed: next }) => {
        log.set([...log(), `${value}:${next}`]);
        marks.set(next ? [...marks(), value] : marks().filter((m) => m !== value));
      }}
    >
      <View class="w-[20px] group-aria-pressed:bg-[#00ff00]" />
      <Text>{label}</Text>
    </Toggle>
  );
  return (
    <View>
      <ToggleGroup testID="marks" class="flex-row" disabled={locked()}>
        {toggle("a", "Bold")}
        {toggle("b", "Italic")}
        {toggle("c", "Strikethrough", true)}
        {toggle("d", "Underline")}
      </ToggleGroup>
      <View testID="lock" onPress={() => locked.set(!locked())} />
      <Text>{`Log: ${log().join(",")}`}</Text>
    </View>
  );
}

mount(() => <Window id="main"><App /></Window>);
"##;

/// `nsh/base`'s `Toggle` in a `ToggleGroup`: the toolbar role on the
/// group, the button role with its pressed state on each toggle alone, a
/// press asking for the other value while the app owns which are pressed,
/// `pressedStyle` and the app's mark inside following the toggle with
/// `group-aria-pressed:`, a disabled toggle (or group) reporting nothing,
/// and the toolbar's roving focus: one stop, at the pressed toggle, the
/// arrow keys moving the focus past the disabled toggle without pressing.
#[test]
fn a_base_toggle_reports_the_next_value_and_its_group_roves_without_pressing() {
    use std::sync::Arc;

    use nsh_core::{
        AccessibilityRole, Checked,
        keymap::{KeyMatch, Keymap, Keystroke},
    };

    let (engine, rx) = start_in(
        BASE_TOGGLE,
        Environment {
            os: nsh_engine::Os::MacOs,
            ..Environment::default()
        },
    );
    let mut batches = until(&rx, |batch| shows(batch, "Log: "));
    let id = |batches: &[MountBatch], test_id: &str| {
        batches
            .iter()
            .flat_map(|b| b.items.iter())
            .find_map(|i| match i {
                MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some(test_id) => {
                    Some(*id)
                }
                _ => None,
            })
            .expect(test_id)
    };
    let [group, a, b, c, d, lock] = ["marks", "a", "b", "c", "d", "lock"].map(|t| id(&batches, t));
    let props = |batches: &[MountBatch], view| {
        batches
            .iter()
            .rev()
            .flat_map(|b| b.items.iter().rev())
            .find_map(|i| match i {
                MountItem::ViewProps { id, props } if *id == view => Some(props.clone()),
                _ => None,
            })
    };
    let style = |batches: &[MountBatch], view| {
        batches
            .iter()
            .rev()
            .flat_map(|b| b.items.iter().rev())
            .find_map(|i| match i {
                MountItem::ViewStyle { id, style } if *id == view => Some(style.clone()),
                _ => None,
            })
            .unwrap_or_default()
    };
    // The first view inside `parent`: the app's mark.
    let mark = |batches: &[MountBatch], parent: u32| {
        let views: Vec<u32> = batches
            .iter()
            .flat_map(|b| b.items.iter())
            .filter_map(|i| match i {
                MountItem::Create {
                    id,
                    kind: nsh_core::ViewKind::View,
                } => Some(*id),
                _ => None,
            })
            .collect();
        batches
            .iter()
            .flat_map(|b| b.items.iter())
            .find_map(|i| match i {
                MountItem::Insert {
                    parent: p, child, ..
                } if *p == parent && views.contains(child) => Some(*child),
                _ => None,
            })
            .expect("the mark")
    };
    let pressed =
        |batches: &[MountBatch], view| props(batches, view).unwrap().accessibility.state.pressed;
    let stops = |batches: &[MountBatch], views: &[u32]| -> Vec<u32> {
        views
            .iter()
            .copied()
            .filter(|&view| props(batches, view).and_then(|p| p.focusable) == Some(true))
            .collect()
    };
    let keymap = |batches: &[MountBatch]| -> Option<Arc<Keymap>> {
        batches
            .iter()
            .rev()
            .flat_map(|b| b.items.iter().rev())
            .find_map(|i| match i {
                MountItem::Keymap(keymap) => Some(keymap.clone()),
                _ => None,
            })
    };
    let bound = |keymap: &Keymap, keystroke: &str| {
        let stroke = Keystroke::parse(keystroke, nsh_engine::Os::MacOs).unwrap();
        match find_in_any(keymap, stroke) {
            KeyMatch::Fire(id) => Some(id),
            _ => None,
        }
    };
    let focus_calls = |batches: &[MountBatch]| -> Vec<u32> {
        batches
            .iter()
            .flat_map(|b| b.items.iter())
            .filter_map(|i| match i {
                MountItem::Command {
                    id,
                    command: Command::Focus,
                } => Some(*id),
                _ => None,
            })
            .collect()
    };
    let has_keymap = |batch: &MountBatch| {
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Keymap(_)))
    };

    // The group: a toolbar for screen readers, laid out by the app.
    let toolbar = props(&batches, group).unwrap();
    assert_eq!(toolbar.accessibility.role, AccessibilityRole::Toolbar);
    assert_eq!(toolbar.accessibility.label, None);

    // Each toggle: a button with its pressed state, its `pressedStyle` and
    // the app's mark `group-aria-pressed:` while pressed.
    let italic = props(&batches, b).unwrap();
    assert_eq!(italic.accessibility.role, AccessibilityRole::Button);
    assert_eq!(italic.accessibility.label.as_deref(), Some("Italic"));
    assert_eq!(pressed(&batches, b), Some(Checked::True));
    assert_eq!(pressed(&batches, a), Some(Checked::False));
    assert_eq!(style(&batches, b).background_color.0, 0x0000_ffff);
    assert_eq!(style(&batches, a).background_color.0, 0);
    let (mark_a, mark_b) = (mark(&batches, a), mark(&batches, b));
    assert_eq!(style(&batches, mark_b).background_color.0, 0x00ff_00ff);
    assert_eq!(style(&batches, mark_a).background_color.0, 0);
    // The mark is a part of the toggle, no second element.
    assert!(props(&batches, mark_a).is_none());

    // A press asks for the other value; the app passes it back and the
    // states and styles follow, either way.
    engine
        .control()
        .dispatch_event(a, EventKind::Press, EventPayload::None);
    batches.extend(until(&rx, |batch| shows(batch, "Log: a:true")));
    assert_eq!(pressed(&batches, a), Some(Checked::True));
    assert_eq!(style(&batches, a).background_color.0, 0x0000_ffff);
    assert_eq!(style(&batches, mark_a).background_color.0, 0x00ff_00ff);
    engine
        .control()
        .dispatch_event(b, EventKind::Press, EventPayload::None);
    batches.extend(until(&rx, |batch| shows(batch, "Log: a:true,b:false")));
    assert_eq!(pressed(&batches, b), Some(Checked::False));
    assert_eq!(style(&batches, mark_b).background_color.0, 0);

    // Disabled: no presses, dimmed for screen readers.
    let disabled = props(&batches, c).unwrap();
    assert!(disabled.accessibility.state.disabled);
    assert!(
        !batches
            .iter()
            .flat_map(|b| b.items.iter())
            .any(|i| matches!(
                i,
                MountItem::Events { id, events } if *id == c && events.contains(EventKind::Press)
            ))
    );
    assert_eq!(style(&batches, c).opacity, 0.5);

    // One stop: the first pressed toggle (a, after the presses).
    assert_eq!(stops(&batches, &[a, b, c, d]), [a]);
    engine
        .control()
        .dispatch_event(a, EventKind::Focus, EventPayload::None);
    batches.extend(until(&rx, has_keymap));
    let keys = keymap(&batches).expect("the toolbar's keys");
    for keystroke in ["left", "right", "up", "down", "home", "end"] {
        assert!(bound(&keys, keystroke).is_some(), "{keystroke}");
    }
    let press = |keymap: &Keymap, keystroke: &str| {
        let id = bound(keymap, keystroke).unwrap_or_else(|| panic!("{keystroke} is not bound"));
        engine.control().dispatch_event(
            ROOT_ID,
            EventKind::KeyCommand,
            EventPayload::Value(PayloadValue::Number(f64::from(id))),
        );
    };
    // Right: b gets the focus and becomes the stop; nothing is pressed.
    press(&keys, "right");
    let after = until(&rx, |batch| {
        batch.items.iter().any(|i| {
            matches!(
                i,
                MountItem::Command {
                    command: Command::Focus,
                    ..
                }
            )
        })
    });
    assert_eq!(focus_calls(&after), [b]);
    batches.extend(after);
    assert_eq!(stops(&batches, &[a, b, c, d]), [b]);
    // Right again passes the disabled toggle.
    press(&keys, "right");
    let after = until(&rx, |batch| {
        batch.items.iter().any(|i| {
            matches!(
                i,
                MountItem::Command {
                    command: Command::Focus,
                    ..
                }
            )
        })
    });
    assert_eq!(focus_calls(&after), [d]);
    batches.extend(after);
    assert!(
        !batches
            .iter()
            .any(|batch| shows(batch, "Log: a:true,b:false,"))
    );

    // A disabled group disables every toggle.
    engine
        .control()
        .dispatch_event(lock, EventKind::Press, EventPayload::None);
    batches.extend(until(&rx, |batch| {
        batch.items.iter().any(|i| {
            matches!(
                i,
                MountItem::ViewProps { id, props } if *id == a && props.accessibility.state.disabled
            )
        })
    }));
    for view in [a, b, d] {
        assert!(props(&batches, view).unwrap().accessibility.state.disabled);
    }
    assert!(stops(&batches, &[a, b, c, d]).is_empty());
}

const BASE_COLLAPSIBLE: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Collapsible } from "nsh/base";

function App() {
  const open = signal(false);
  const count = signal(0);
  return (
    <View>
      <Collapsible
        testID="region"
        open={open()}
        class="gap-[4px]"
        content={<Text>{`Details ${count()}`}</Text>}
      >
        <View
          testID="trigger"
          role="button"
          accessibilityState={{ expanded: open() }}
          onPress={() => open.set(!open())}
        >
          <Text>Summary</Text>
        </View>
      </Collapsible>
      <View testID="bump" onPress={() => count.set(count() + 1)} />
    </View>
  );
}

mount(App);
"##;

/// `nsh/base`'s `Collapsible`: its children always, its `content` after
/// them only while the app's `open` holds, made once and kept, so what is in
/// it keeps its state and follows the app while collapsed; the trigger is
/// the app's, with the expanded state it gives screen readers.
#[test]
fn a_base_collapsible_places_its_content_while_open() {
    let (engine, rx) = start(BASE_COLLAPSIBLE);
    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first frame");
    assert!(shows(&first, "Summary"));
    assert!(
        !first
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Text { text, .. } if text.text.starts_with("Details"))),
        "collapsed: no content"
    );
    let by_test_id = |test_id: &str| {
        first
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some(test_id) => {
                    Some(*id)
                }
                _ => None,
            })
            .expect(test_id)
    };
    let (region, trigger, bump) = (
        by_test_id("region"),
        by_test_id("trigger"),
        by_test_id("bump"),
    );
    let expanded = |batches: &[MountBatch]| {
        batches
            .iter()
            .rev()
            .flat_map(|b| b.items.iter().rev())
            .find_map(|i| match i {
                MountItem::ViewProps { id, props } if *id == trigger => {
                    Some(props.accessibility.state.expanded)
                }
                _ => None,
            })
            .flatten()
    };
    assert_eq!(expanded(std::slice::from_ref(&first)), Some(false));
    // The region itself is no element of its own for screen readers: the
    // trigger is.
    let region_props = first
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::ViewProps { id, props } if *id == region => Some(props.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        region_props.accessibility.role,
        nsh_core::AccessibilityRole::None
    );
    let press = |view| {
        engine
            .control()
            .dispatch_event(view, EventKind::Press, EventPayload::None)
    };

    // Open: the content after the children, in the region.
    press(trigger);
    let opened = until(&rx, |b| shows(b, "Details 0"));
    let text = opened
        .iter()
        .find_map(|b| text_ids(b, "Details 0"))
        .expect("the content shows");
    assert_eq!(expanded(&opened), Some(true));
    let parent_of = |batches: &[MountBatch], child: u32| {
        batches
            .iter()
            .flat_map(|b| b.items.iter())
            .find_map(|i| match i {
                MountItem::Insert {
                    parent, child: c, ..
                } if *c == child => Some(*parent),
                _ => None,
            })
    };
    // The text is in the slot's holder, the holder in the region.
    let holder = parent_of(&opened, text).expect("the holder");
    assert_eq!(parent_of(&opened, holder), Some(region));

    // Collapse: the content leaves the tree and is kept.
    press(trigger);
    let closed = until(&rx, |b| {
        b.items
            .iter()
            .any(|i| matches!(i, MountItem::Remove { id } if *id == holder))
    });
    assert_eq!(expanded(&closed), Some(false));
    assert!(
        !closed
            .iter()
            .flat_map(|b| b.items.iter())
            .any(|i| matches!(i, MountItem::Delete { id } if *id == holder || *id == text)),
        "kept, not released"
    );

    // While collapsed, it follows the app; open again, it is back as it is.
    press(bump);
    press(trigger);
    let reopened = until(&rx, |b| {
        b.items.iter().any(
            |i| matches!(i, MountItem::Insert { parent, child, .. } if *parent == region && *child == holder),
        )
    });
    assert_eq!(expanded(&reopened), Some(true));
    let all: Vec<&MountBatch> = closed.iter().chain(reopened.iter()).collect();
    assert!(
        all.iter().any(|b| shows(b, "Details 1")),
        "the content followed the app"
    );
}

const BASE_ACCORDION: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Accordion, AccordionHeader, AccordionItem, AccordionPanel, AccordionTrigger } from "nsh/base";

function App() {
  const open = signal<string[]>(["a"]);
  const heard = signal<string[]>([]);
  const item = (value: string, title: string, disabled = false) => (
    <AccordionItem testID={`item-${value}`} value={value} disabled={disabled}>
      <AccordionHeader testID={`header-${value}`} level={2}>
        <AccordionTrigger
          testID={`trigger-${value}`}
          class="group bg-white aria-expanded:bg-black"
          expandedStyle={{ opacity: 0.5 }}
        >
          <Text>{title}</Text>
          <View class="w-[10px] group-aria-expanded:bg-[#00ff00]" />
        </AccordionTrigger>
      </AccordionHeader>
      <AccordionPanel testID={`panel-${value}`} accessibilityLabel={title}>
        <Text>{`${title} details`}</Text>
      </AccordionPanel>
    </AccordionItem>
  );
  return (
    <View>
      <Accordion
        testID="faq"
        value={open()}
        onChange={({ value }) => {
          heard.set([...heard(), value.join("+") || "none"]);
          open.set(value);
        }}
      >
        {item("a", "Shipping")}
        {item("b", "Returns")}
        {item("c", "Billing", true)}
      </Accordion>
      <Text>{`Heard: ${heard().join(",")}`}</Text>
    </View>
  );
}

mount(App);
"##;

/// `nsh/base`'s `Accordion` from TSX: a group of level-2 headings around
/// buttons that say whether their item is expanded (styled
/// `aria-expanded:`, `expandedStyle` and `group-aria-expanded:` while it
/// is), regions named by the app; a press reports the next `value` as one
/// object (`onChange({ value })`), one item open at a time; a disabled
/// item's trigger takes no presses.
#[test]
fn a_base_accordion_reports_its_value_and_says_what_is_expanded() {
    use nsh_core::{AccessibilityRole, ViewProps};
    let (engine, rx) = start(BASE_ACCORDION);
    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first frame");
    assert!(shows(&first, "Shipping details"));
    assert!(!shows(&first, "Returns details"));
    let id = |test_id: &str| {
        first
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some(test_id) => {
                    Some(*id)
                }
                _ => None,
            })
            .expect(test_id)
    };
    let props_in = |batches: &[MountBatch], view| -> Option<ViewProps> {
        batches
            .iter()
            .rev()
            .flat_map(|b| b.items.iter().rev())
            .find_map(|i| match i {
                MountItem::ViewProps { id, props } if *id == view => Some((**props).clone()),
                _ => None,
            })
    };
    let style = |batches: &[MountBatch], view| {
        batches
            .iter()
            .rev()
            .flat_map(|b| b.items.iter().rev())
            .find_map(|i| match i {
                MountItem::ViewStyle { id, style } if *id == view => Some(style.clone()),
                _ => None,
            })
            .unwrap_or_default()
    };
    let initial = std::slice::from_ref(&first);
    let props = |view| props_in(initial, view).expect("props");

    // The roles: a group, headings of level 2, buttons, regions.
    assert_eq!(
        props(id("faq")).accessibility.role,
        AccessibilityRole::Group
    );
    let header = props(id("header-a"));
    assert_eq!(header.accessibility.role, AccessibilityRole::Header);
    assert_eq!(header.accessibility.level, Some(2));
    let (a, b, c) = (id("trigger-a"), id("trigger-b"), id("trigger-c"));
    let trigger = props(a);
    assert_eq!(trigger.accessibility.role, AccessibilityRole::Button);
    assert_eq!(trigger.accessibility.state.expanded, Some(true));
    assert_eq!(props(b).accessibility.state.expanded, Some(false));
    let panel = props(id("panel-a"));
    assert_eq!(panel.accessibility.role, AccessibilityRole::Region);
    assert_eq!(panel.accessibility.label.as_deref(), Some("Shipping"));
    // The open trigger's look: `aria-expanded:` and `expandedStyle`.
    assert_eq!(style(initial, a).background_color.0, 0x0000_00ff);
    assert_eq!(style(initial, a).opacity, 0.5);
    assert_eq!(style(initial, b).background_color.0, 0xffff_ffff);
    // Disabled: no presses, dimmed for screen readers.
    assert!(props(c).accessibility.state.disabled);
    assert!(!first.items.iter().any(|i| matches!(
        i,
        MountItem::Events { id, events } if *id == c && events.contains(EventKind::Press)
    )));

    // Another item: it replaces the open one.
    engine
        .control()
        .dispatch_event(b, EventKind::Press, EventPayload::None);
    let after = until(&rx, |batch| shows(batch, "Heard: b"));
    assert!(after.iter().any(|batch| shows(batch, "Returns details")));
    let now = |view| props_in(&after, view).expect("props");
    assert_eq!(now(b).accessibility.state.expanded, Some(true));
    assert_eq!(now(a).accessibility.state.expanded, Some(false));
    assert_eq!(style(&after, b).background_color.0, 0x0000_00ff);
    assert_eq!(style(&after, a).background_color.0, 0xffff_ffff);

    // The open item's trigger closes it: an empty value.
    engine
        .control()
        .dispatch_event(b, EventKind::Press, EventPayload::None);
    let after = until(&rx, |batch| shows(batch, "Heard: b,none"));
    assert_eq!(
        props_in(&after, b)
            .expect("props")
            .accessibility
            .state
            .expanded,
        Some(false)
    );
}

const SLOT_TRIGGERS: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Menu, MenuItem } from "nsh/base";
import { Disclosure } from "test/ui";

function App() {
  const locked = signal(false);
  const presses = signal(0);
  return (
    <View>
      <Menu
        trigger={
          <View testID="menu" accessibilityLabel="File menu">
            <Text>File</Text>
          </View>
        }
      >
        <MenuItem>
          <Text>Open</Text>
        </MenuItem>
      </Menu>
      <Disclosure
        disabled={locked()}
        trigger={
          <View
            testID="toggle"
            class="w-[40px] h-[20px] bg-[#ffffff] active:bg-[#ff0000] focus:bg-[#00ff00] disabled:opacity-50"
            onPress={() => presses.set(presses() + 1)}
          >
            <Text>Toggle</Text>
          </View>
        }
      />
      <View testID="lock" onPress={() => locked.set(!locked())} />
      <Text>{`Presses: ${presses()}`}</Text>
    </View>
  );
}

mount(App);
"##;

/// A Rust component's props on a slot a TSX app fills go to the app's
/// element in it, live: `Menu`'s trigger says whether the menu is expanded
/// as it opens and closes (its binding was read once), and a trigger the
/// component makes a button takes its presses (the app's `onPress` too),
/// its role, focus and `disabled` itself, so the app's own `active:`,
/// `focus:` and `disabled:` classes on it follow them.
#[test]
fn a_slots_props_are_the_apps_elements_own_and_live() {
    use nsh_core::{AccessibilityRole, ViewProps, tailwind::state};
    let (engine, rx) = start(SLOT_TRIGGERS);
    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first frame");
    assert!(shows(&first, "Presses: 0"));
    let by_test_id = |test_id: &str| {
        first
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some(test_id) => {
                    Some(*id)
                }
                _ => None,
            })
            .expect(test_id)
    };
    let (menu, toggle, lock) = (by_test_id("menu"), by_test_id("toggle"), by_test_id("lock"));
    let props = |batches: &[MountBatch], view| -> Option<ViewProps> {
        batches
            .iter()
            .rev()
            .flat_map(|b| b.items.iter().rev())
            .find_map(|i| match i {
                MountItem::ViewProps { id, props } if *id == view => Some((**props).clone()),
                _ => None,
            })
    };
    let expanded = |batches: &[MountBatch], view| {
        props(batches, view).and_then(|p| p.accessibility.state.expanded)
    };
    let listens = |batches: &[MountBatch], view| {
        batches
            .iter()
            .rev()
            .flat_map(|b| b.items.iter().rev())
            .find_map(|i| match i {
                MountItem::Events { id, events } if *id == view => {
                    Some(events.contains(EventKind::Press))
                }
                _ => None,
            })
    };
    let style = |batches: &[MountBatch], view| {
        batches
            .iter()
            .rev()
            .flat_map(|b| b.items.iter().rev())
            .find_map(|i| match i {
                MountItem::ViewStyle { id, style } if *id == view => Some(style.clone()),
                _ => None,
            })
            .unwrap_or_default()
    };
    let press = |view| {
        engine
            .control()
            .dispatch_event(view, EventKind::Press, EventPayload::None)
    };
    let initial = std::slice::from_ref(&first);

    // `Menu`'s trigger: the app's element, with its label, listening to
    // presses, collapsed.
    let trigger = props(initial, menu).unwrap();
    assert_eq!(trigger.accessibility.label.as_deref(), Some("File menu"));
    assert_eq!(trigger.accessibility.state.expanded, Some(false));
    assert_eq!(listens(initial, menu), Some(true));
    // It opens and closes, and says so each time.
    press(menu);
    let opened = until(&rx, |b| {
        expanded(std::slice::from_ref(b), menu) == Some(true)
    });
    assert_eq!(expanded(&opened, menu), Some(true));
    press(menu);
    let closed = until(&rx, |b| {
        expanded(std::slice::from_ref(b), menu) == Some(false)
    });
    assert_eq!(expanded(&closed, menu), Some(false));

    // The disclosure's trigger: a focusable button, collapsed, listening
    // to presses (the component's and the app's).
    let trigger = props(initial, toggle).unwrap();
    assert_eq!(trigger.accessibility.role, AccessibilityRole::Button);
    assert_eq!(trigger.focusable, Some(true));
    assert_eq!(trigger.accessibility.state.expanded, Some(false));
    assert_eq!(listens(initial, toggle), Some(true));
    assert_eq!(style(initial, toggle).background_color.0, 0xffff_ffff);
    // A press: the component's listener and the app's both run.
    press(toggle);
    let after = until(&rx, |b| shows(b, "Presses: 1"));
    assert_eq!(expanded(&after, toggle), Some(true));
    // Pressed and focused: its own classes.
    engine.control().set_states(toggle, state::PRESSED);
    let pressed = until(&rx, |b| {
        style(std::slice::from_ref(b), toggle).background_color.0 == 0xff00_00ff
    });
    assert_eq!(style(&pressed, toggle).background_color.0, 0xff00_00ff);
    engine.control().set_states(toggle, state::FOCUSED);
    let focused = until(&rx, |b| {
        style(std::slice::from_ref(b), toggle).background_color.0 == 0x00ff_00ff
    });
    assert_eq!(style(&focused, toggle).background_color.0, 0x00ff_00ff);
    engine.control().set_states(toggle, 0);
    // Disabled by the component: its `disabled:` classes, no presses
    // mounted, disabled for screen readers.
    press(lock);
    let locked = until(&rx, |b| {
        props(std::slice::from_ref(b), toggle).is_some_and(|p| p.accessibility.state.disabled)
    });
    assert_eq!(style(&locked, toggle).opacity, 0.5);
    assert_eq!(listens(&locked, toggle), Some(false));
}

const POPUP_EVENTS: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Menu, MenuItem, Popover } from "nsh/base";
import { Window } from "nsh/desktop";

function App() {
  const heard = signal<string[]>([]);
  const hear = (what: string) => heard.set([...heard(), what]);
  return (
    <View>
      <Menu
        onOpenChange={({ open, reason }) => hear(`menu ${open} ${reason}`)}
        onOpen={() => hear("menu open")}
        onClose={() => hear("menu close")}
        trigger={
          <View testID="menu">
            <Text>File</Text>
          </View>
        }
      >
        <MenuItem>
          <Text>New</Text>
        </MenuItem>
      </Menu>
      <Popover
        onOpenChange={({ open, reason }) => hear(`popover ${open} ${reason}`)}
        onOpen={() => hear("popover open")}
        onClose={() => hear("popover close")}
        trigger={
          <View testID="popover">
            <Text>Details</Text>
          </View>
        }
      >
        <Text>Body</Text>
      </Popover>
      <Text>{`Heard: ${heard().join(", ")}`}</Text>
    </View>
  );
}

mount(() => <Window id="main"><App /></Window>);
"##;

const EXPANDED_TRIGGER: &str = r##"import { mount, Text, View } from "nsh";
import { Popover } from "nsh/base";
import { Window } from "nsh/desktop";

mount(() => (
  <Window id="main">
    <Popover
    trigger={
      <View
        testID="trigger"
        class="bg-white aria-expanded:bg-black"
        expandedStyle={{ opacity: 0.5 }}
      >
        <Text>Details</Text>
      </View>
    }
  >
    <Text>Body</Text>
  </Popover>
  </Window>
));
"##;

/// A popover's trigger takes its `aria-expanded:` classes and its
/// `expandedStyle` while the popover is open, and drops them when it
/// closes: the core follows the expanded state the popover sets.
#[test]
fn a_popovers_trigger_is_styled_while_open() {
    let (engine, rx) = start_in(
        EXPANDED_TRIGGER,
        Environment {
            os: nsh_engine::Os::Windows,
            ..Environment::default()
        },
    );
    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first frame");
    let trigger = first
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some("trigger") => {
                Some(*id)
            }
            _ => None,
        })
        .expect("the trigger");
    let style = |batches: &[MountBatch]| {
        batches
            .iter()
            .rev()
            .flat_map(|b| b.items.iter().rev())
            .find_map(|i| match i {
                MountItem::ViewStyle { id, style } if *id == trigger => Some(style.clone()),
                _ => None,
            })
    };
    let closed = style(std::slice::from_ref(&first)).expect("styled");
    assert_eq!(closed.background_color.0, 0xffff_ffff);
    assert_eq!(closed.opacity, 1.0);
    let press = || {
        engine
            .control()
            .dispatch_event(trigger, EventKind::Press, EventPayload::None)
    };
    press();
    let opened = until(&rx, |b| shows(b, "Body"));
    let open = style(&opened).expect("restyled");
    assert_eq!(open.background_color.0, 0x0000_00ff);
    assert_eq!(open.opacity, 0.5);
    press();
    let closed = until(&rx, |b| {
        style(std::slice::from_ref(b)).is_some_and(|s| s.opacity == 1.0)
    });
    assert_eq!(style(&closed).unwrap().background_color.0, 0xffff_ffff);
}

const TOGGLE: &str = r##"import { mount, signal, Text, View } from "nsh";

const bold = signal(false);

mount(() => (
  <View role="toolbar">
    <View role="group" accessibilityLabel="Text style">
      <View
        testID="bold"
        role="button"
        accessibilityState={{ pressed: bold() }}
        class="bg-white aria-pressed:bg-black"
        pressedStyle={{ opacity: 0.5 }}
        onPress={() => bold.set(!bold())}
      >
        <Text>{bold() ? "Bold on" : "Bold off"}</Text>
      </View>
    </View>
    <View testID="heading" role="header" accessibilityLevel={2}>
      <Text>Details</Text>
    </View>
    <View testID="pages" role="navigation">
      <View testID="page" role="link" accessibilityState={{ current: "page" }} />
    </View>
    <View testID="item" role="treeitem" accessibilityLevel={0} />
  </View>
));
"##;

/// A toggle button's `aria-pressed:` classes and `pressedStyle` follow its
/// `accessibilityState.pressed`, which the platform gets with the new
/// roles, a heading's level and a page's current state; a level that is
/// no whole number from 1 is none.
#[test]
fn a_toggle_is_styled_while_pressed() {
    use nsh_core::{AccessibilityCurrent, AccessibilityRole, Checked};
    let (engine, rx) = start(TOGGLE);
    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first frame");
    let props = |batches: &[MountBatch], test_id: &str| {
        batches
            .iter()
            .rev()
            .flat_map(|b| b.items.iter().rev())
            .find_map(|i| match i {
                MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some(test_id) => {
                    Some((*id, props.accessibility.clone()))
                }
                _ => None,
            })
            .expect(test_id)
    };
    let first = std::slice::from_ref(&first);
    let (bold, a) = props(first, "bold");
    assert_eq!(a.role, AccessibilityRole::Button);
    assert_eq!(a.state.pressed, Some(Checked::False));
    let (_, heading) = props(first, "heading");
    assert_eq!(
        (heading.role, heading.level),
        (AccessibilityRole::Header, Some(2))
    );
    assert_eq!(props(first, "pages").1.role, AccessibilityRole::Navigation);
    let (_, page) = props(first, "page");
    assert_eq!(page.state.current, Some(AccessibilityCurrent::Page));
    let (_, item) = props(first, "item");
    assert_eq!((item.role, item.level), (AccessibilityRole::TreeItem, None));
    let style = |batches: &[MountBatch]| {
        batches
            .iter()
            .rev()
            .flat_map(|b| b.items.iter().rev())
            .find_map(|i| match i {
                MountItem::ViewStyle { id, style } if *id == bold => Some(style.clone()),
                _ => None,
            })
    };
    let off = style(first).expect("styled");
    assert_eq!(off.background_color.0, 0xffff_ffff);
    assert_eq!(off.opacity, 1.0);
    // The core sets the state: the platform is not asked to report it.
    assert!(!first.iter().flat_map(|b| &b.items).any(|i| matches!(
        i,
        MountItem::TrackStates { id, states }
            if *id == bold && states & nsh_core::tailwind::state::ARIA_PRESSED != 0
    )));
    let press = || {
        engine
            .control()
            .dispatch_event(bold, EventKind::Press, EventPayload::None)
    };
    press();
    let pressed = until(&rx, |b| shows(b, "Bold on"));
    assert_eq!(props(&pressed, "bold").1.state.pressed, Some(Checked::True));
    let on = style(&pressed).expect("restyled");
    assert_eq!(on.background_color.0, 0x0000_00ff);
    assert_eq!(on.opacity, 0.5);
    press();
    let released = until(&rx, |b| shows(b, "Bold off"));
    let off = style(&released).expect("restyled");
    assert_eq!(off.background_color.0, 0xffff_ffff);
    assert_eq!(off.opacity, 1.0);
}

const DESCRIBED: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Dialog } from "nsh/base";

const hint = signal<string | undefined>("Letters and digits only");
setTimeout(() => hint.set(undefined), 30);

mount(() => (
  <View>
    <View testID="field" accessibilityLabel="Name" accessibilityDescription={hint()}>
      <Text>{hint() ? "described" : "plain"}</Text>
    </View>
    <Dialog role="alertdialog" accessibilityLabel="Delete file?" accessibilityDescription="This can't be undone.">
      <Text>Delete file?</Text>
    </Dialog>
  </View>
));
"##;

/// `accessibilityDescription` reaches the platform on a view, follows the
/// app's state, and names what a `Dialog` is about beside its title.
#[test]
fn a_description_reaches_the_platform() {
    use nsh_core::{Accessibility, AccessibilityRole};
    let (_engine, rx) = start(DESCRIBED);
    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first frame");
    let find = |batches: &[MountBatch], want: &dyn Fn(&Accessibility, Option<&str>) -> bool| {
        batches
            .iter()
            .rev()
            .flat_map(|b| b.items.iter().rev())
            .find_map(|i| match i {
                MountItem::ViewProps { props, .. }
                    if want(&props.accessibility, props.test_id.as_deref()) =>
                {
                    Some(props.accessibility.clone())
                }
                _ => None,
            })
    };
    let first = std::slice::from_ref(&first);
    let field = find(first, &|_, id| id == Some("field")).expect("field");
    assert_eq!(
        field.description.as_deref(),
        Some("Letters and digits only")
    );
    let dialog = find(first, &|a, _| a.role == AccessibilityRole::AlertDialog).expect("dialog");
    assert_eq!(dialog.label.as_deref(), Some("Delete file?"));
    assert_eq!(dialog.description.as_deref(), Some("This can't be undone."));
    let later = until(&rx, |b| shows(b, "plain"));
    let field = find(&later, &|_, id| id == Some("field")).expect("field again");
    assert_eq!(field.description, None);
    assert_eq!(field.label.as_deref(), Some("Name"));
}

/// A popup reports a change of its open state before its lifecycle
/// follows it: `onOpenChange`, then `onOpen` / `onClose` once it is all
/// there or all gone, also where that is at once (no motion).
fn popups_report_their_open_change_first(environment: Environment) {
    let (engine, rx) = start_in(POPUP_EVENTS, environment);
    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first frame");
    let by_test_id = |test_id: &str| {
        first
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some(test_id) => {
                    Some(*id)
                }
                _ => None,
            })
            .expect(test_id)
    };
    let (menu, popover) = (by_test_id("menu"), by_test_id("popover"));
    let press = |view| {
        engine
            .control()
            .dispatch_event(view, EventKind::Press, EventPayload::None)
    };
    let mut heard = vec![];
    for (view, name) in [(menu, "menu"), (popover, "popover")] {
        for (open, life) in [(true, "open"), (false, "close")] {
            heard.push(format!("{name} {open} triggerPress"));
            heard.push(format!("{name} {life}"));
            let wanted = format!("Heard: {}", heard.join(", "));
            press(view);
            // No platform here reports a sheet's motion end, so on touch
            // screens its lifecycle follows the 2 s fallback cap: wait past
            // it rather than for 500 ms of quiet.
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            let mut batches = vec![];
            while let Ok(batch) = rx.recv_deadline(deadline) {
                let done = shows(&batch, &wanted);
                batches.push(batch);
                if done {
                    break;
                }
            }
            assert!(
                batches.iter().any(|b| shows(b, &wanted)),
                "{wanted}: {:?}",
                batches
                    .iter()
                    .flat_map(|b| b.items.iter())
                    .filter_map(|i| match i {
                        MountItem::Text { text, .. } if text.text.starts_with("Heard") => {
                            Some(text.text.clone())
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            );
        }
    }
}

/// On the desktops a menu's popup has no motion: it is open and gone in
/// the turn that changes it.
#[test]
fn popups_report_their_open_change_first_on_the_desktops() {
    popups_report_their_open_change_first(Environment {
        os: nsh_engine::Os::Windows,
        ..Environment::default()
    });
}

/// On touch screens a menu is a sheet that comes in and goes: its
/// lifecycle follows the motion, after the change.
#[test]
fn popups_report_their_open_change_first_on_touch_screens() {
    popups_report_their_open_change_first(Environment::default());
}

const POPUP_LOOKS: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Popover } from "nsh/base";
import { Window } from "nsh/desktop";

function App() {
  const life = signal<string[]>([]);
  const side = signal("none");
  return (
    <View>
      <Popover
        popupClass="transition-opacity duration-200"
        popupStartingClass="opacity-0"
        popupEndingStyle={{ opacity: 0.5 }}
        onOpen={() => life.set([...life(), "open"])}
        onClose={() => life.set([...life(), "close"])}
        onPosition={({ placement, bounds, available }) =>
          side.set(`${placement} ${bounds.size.height} ${available.height > 0}`)}
        trigger={
          <View testID="trigger">
            <Text>Details</Text>
          </View>
        }
      >
        <Text style={{ height: 40 }}>Body</Text>
      </Popover>
      <Text>{`Life: ${life().join(" ")}`}</Text>
      <Text>{`Side: ${side()}`}</Text>
    </View>
  );
}

mount(() => <Window id="main"><App /></Window>);
"##;

/// A popover's states' looks and placement from TSX: made with its
/// starting class, its look from its first frame on, kept with its ending
/// style through its transition's 200 ms once closed (`onClose` after);
/// `onPosition` says the side it went on, its frame and its room.
#[test]
fn a_popovers_looks_follow_its_presence_from_tsx() {
    let (engine, rx) = start_in(
        POPUP_LOOKS,
        Environment {
            os: nsh_engine::Os::Windows,
            ..Environment::default()
        },
    );
    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first frame");
    let trigger = first
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some("trigger") => {
                Some(*id)
            }
            _ => None,
        })
        .expect("the trigger");
    let press = || {
        engine
            .control()
            .dispatch_event(trigger, EventKind::Press, EventPayload::None)
    };
    // The popup is the view the body's text is inserted into.
    let popup_of = |batches: &[MountBatch]| {
        batches.iter().find_map(|b| {
            let body = text_ids(b, "Body")?;
            b.items.iter().find_map(|i| match i {
                MountItem::Insert { parent, child, .. } if *child == body => Some(*parent),
                _ => None,
            })
        })
    };
    let opacities = |batches: &[MountBatch], popup: u32| -> Vec<f32> {
        batches
            .iter()
            .flat_map(|b| b.items.iter())
            .filter_map(|i| match i {
                MountItem::ViewStyle { id, style } if *id == popup => Some(style.opacity),
                _ => None,
            })
            .collect()
    };
    press();
    let mut opened = until(&rx, |b| shows(b, "Side: bottom 40 true"));
    let popup = popup_of(&opened).expect("the popup");
    assert_eq!(
        opacities(&opened, popup).first(),
        Some(&0.0),
        "made with its starting class"
    );
    if opacities(&opened, popup).last() != Some(&1.0) {
        opened = until(&rx, |b| {
            opacities(std::slice::from_ref(b), popup).last() == Some(&1.0)
        });
        assert_eq!(
            opacities(&opened, popup).last(),
            Some(&1.0),
            "its look after its first frame"
        );
    }
    press();
    let closing = until(&rx, |b| {
        opacities(std::slice::from_ref(b), popup).last() == Some(&0.5)
    });
    assert_eq!(
        opacities(&closing, popup).last(),
        Some(&0.5),
        "kept with its ending style"
    );
    assert!(!closing.iter().any(|b| shows(b, "Life: open close")));
    let closed = until(&rx, |b| shows(b, "Life: open close"));
    assert!(
        closed.iter().any(|b| shows(b, "Life: open close")),
        "closed after its exit"
    );
}

const POPOVER_TRIGGER_BOX: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Popover } from "nsh/base";
import { Window } from "nsh/desktop";

function App() {
  const at = signal("At: none");
  return (
    <View style={{ paddingTop: 100 }}>
      <Popover
        defaultOpen
        onPosition={({ bounds }) =>
          at.set(`At: ${bounds.origin.x},${bounds.origin.y} ${bounds.size.width}x${bounds.size.height}`)}
        trigger={
          <View style={{ minHeight: 30, paddingHorizontal: 10, justifyContent: "center" }}>
            <View style={{ width: 50, height: 10 }} />
          </View>
        }
      >
        <View style={{ width: 40, height: 20 }} />
      </Popover>
      <Text style={{ position: "absolute", top: 0 }}>{at()}</Text>
    </View>
  );
}

mount(() => <Window id="main" defaultSize={{ width: 390, height: 844 }}><App /></Window>);
"##;

/// A TSX popover is placed against its trigger's own box, as a Rust
/// app's: the trigger here is as wide as the window (the popover's column
/// stretches it) and 30 points tall (its minimum height) around a 50 × 10
/// box, so the popup is centered below all of it (at 175, 130), not below
/// the box around the trigger's children and their padding (at 15, 120).
#[test]
fn a_tsx_popover_is_placed_against_its_triggers_own_box() {
    let (_engine, rx) = start_in(
        POPOVER_TRIGGER_BOX,
        Environment {
            os: nsh_engine::Os::Windows,
            ..Environment::default()
        },
    );
    let batches = until(&rx, |b| shows(b, "At: 175,130 40x20"));
    let last = batches
        .iter()
        .flat_map(|b| b.items.iter())
        .filter_map(|i| match i {
            MountItem::Text { text, .. } if text.text.starts_with("At: ") => {
                Some(text.text.clone())
            }
            _ => None,
        })
        .next_back();
    assert_eq!(last.as_deref(), Some("At: 175,130 40x20"));
}

const BASE_PROGRESS: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Progress } from "nsh/base";

function App() {
  const value = signal(40);
  const loading = signal(false);
  return (
    <View>
      <Progress
        testID="download"
        value={value()}
        indeterminate={loading()}
        accessibilityLabel="Downloading"
        class="w-[200px]"
        trackClass="h-[4px]"
        indicatorClass={loading() ? "h-full w-[50px]" : "h-full"}
        indicatorStyle={{ backgroundColor: "#00ff00" }}
      >
        <Text>{`${value()}%`}</Text>
      </Progress>
      <View testID="more" onPress={() => value.set(value() + 80)} />
      <View testID="loading" onPress={() => loading.set(!loading())} />
    </View>
  );
}

mount(App);
"##;

/// `nsh/base`'s `Progress`: the progress bar role and its range for
/// screen readers on its root alone, the value the app owns (clamped to
/// 0 to 100) as the indicator's share of the track and as the value
/// screen readers say, and no value while indeterminate, when the
/// indicator's width is the app's.
#[test]
fn a_base_progress_shows_the_apps_value_in_its_indicator() {
    use nsh_core::{AccessibilityRole, AccessibilityValue};
    let (engine, rx) = start(BASE_PROGRESS);
    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first frame");
    assert!(shows(&first, "40%"));
    let by_test_id = |test_id: &str| {
        first
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some(test_id) => {
                    Some(*id)
                }
                _ => None,
            })
            .expect(test_id)
    };
    let (root, more, loading) = (
        by_test_id("download"),
        by_test_id("more"),
        by_test_id("loading"),
    );
    // The view inside `parent` (a part; the value is text).
    let child = |parent: u32| {
        let views: Vec<u32> = first
            .items
            .iter()
            .filter_map(|i| match i {
                MountItem::Create {
                    id,
                    kind: nsh_core::ViewKind::View,
                } => Some(*id),
                _ => None,
            })
            .collect();
        first
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::Insert {
                    parent: p, child, ..
                } if *p == parent && views.contains(child) => Some(*child),
                _ => None,
            })
            .expect("a part")
    };
    let (track, indicator) = (child(root), child(child(root)));
    let value = |batches: &[MountBatch]| {
        batches
            .iter()
            .rev()
            .flat_map(|b| b.items.iter().rev())
            .find_map(|i| match i {
                MountItem::ViewProps { id, props } if *id == root => {
                    Some(props.accessibility.value.clone())
                }
                _ => None,
            })
            .flatten()
    };
    let range = |now| AccessibilityValue {
        min: Some(0.0),
        max: Some(100.0),
        now,
        text: None,
        ..Default::default()
    };
    let width = |batches: &[MountBatch]| frame_of(batches, indicator).map(|f| f.size.width.0);

    // One element for screen readers, the progress bar with its range and
    // value; its parts are none.
    let props = first
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::ViewProps { id, props } if *id == root => Some(props.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(props.accessibility.role, AccessibilityRole::Progressbar);
    assert_eq!(props.accessibility.accessible, Some(true));
    assert_eq!(props.accessibility.label.as_deref(), Some("Downloading"));
    let first = std::slice::from_ref(&first);
    assert_eq!(value(first), Some(range(Some(40.0))));
    assert!(first.iter().all(|b| !b.items.iter().any(
        |i| matches!(i, MountItem::ViewProps { id, .. } if *id == track || *id == indicator)
    )));
    // The indicator is the value's share of the track, in the app's look.
    assert_eq!(width(first), Some(80.0));
    assert_eq!(
        first
            .iter()
            .flat_map(|b| b.items.iter())
            .find_map(|i| match i {
                MountItem::ViewStyle { id, style } if *id == indicator => {
                    Some(style.background_color.0)
                }
                _ => None,
            }),
        Some(0x00ff_00ff)
    );

    let press = |view| {
        engine
            .control()
            .dispatch_event(view, EventKind::Press, EventPayload::None)
    };
    // Past 100: held to the range.
    press(more);
    let after = until(&rx, |b| shows(b, "120%"));
    assert_eq!(value(&after), Some(range(Some(100.0))));
    assert_eq!(width(&after), Some(200.0));

    // Indeterminate: the range without a value, the app's width.
    press(loading);
    let after = until(&rx, |b| {
        frame_of(std::slice::from_ref(b), indicator).is_some()
    });
    assert_eq!(value(&after), Some(range(None)));
    assert_eq!(width(&after), Some(50.0));
}

const BASE_SLIDER: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Slider } from "nsh/base";

function App() {
  const price = signal<[number, number]>([20, 60]);
  const ended = signal("none");
  return (
    <View>
      <Slider
        testID="price"
        value={price()}
        onChange={({ value: next }) => price.set(next as [number, number])}
        onChangeEnd={({ value: next }) => ended.set(`end ${next}`)}
        accessibilityLabel="Maximum price"
        startAccessibilityLabel="Minimum price"
        class="w-[200px]"
        trackClass="h-[20px] justify-center"
        indicatorClass="h-[4px]"
        rangeStyle={{ backgroundColor: "#00ff00" }}
        thumbClass="w-[10px] h-[10px]"
      />
      <Text>{`Price ${price()[0]}-${price()[1]}`}</Text>
      <Text>{ended()}</Text>
    </View>
  );
}

mount(App);
"##;

/// `nsh/base`'s `Slider` with a range: each thumb is an adjustable element
/// of its own with its label and value (the start's up to the end, the
/// end's from the start), the range and the thumbs placed by the values
/// along the indicator, a press on the track moving the nearer thumb there
/// (one change, then its end), and a screen reader's increment stepping a
/// thumb.
#[test]
fn a_base_slider_moves_the_nearer_thumb_and_tells_screen_readers_each_value() {
    use nsh_core::{AccessibilityRole, AccessibilityValue, TouchEvent, TouchPhase, TouchPoint};
    let (engine, rx) = start(BASE_SLIDER);
    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first frame");
    assert!(shows(&first, "Price 20-60"));
    let thumbs: Vec<u32> = first
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::ViewProps { id, props }
                if props.accessibility.role == AccessibilityRole::Adjustable =>
            {
                Some(*id)
            }
            _ => None,
        })
        .collect();
    assert_eq!(thumbs.len(), 2, "a thumb each");
    let props_of = |batches: &[MountBatch], thumb: u32| {
        batches
            .iter()
            .rev()
            .flat_map(|b| b.items.iter().rev())
            .find_map(|i| match i {
                MountItem::ViewProps { id, props } if *id == thumb => Some(props.clone()),
                _ => None,
            })
            .expect("the thumb's props")
    };
    let first = std::slice::from_ref(&first);
    let label = |thumb| {
        props_of(first, thumb)
            .accessibility
            .label
            .as_deref()
            .map(str::to_owned)
    };
    let (start_thumb, end_thumb) = match label(thumbs[0]).as_deref() {
        Some("Minimum price") => (thumbs[0], thumbs[1]),
        _ => (thumbs[1], thumbs[0]),
    };
    assert_eq!(label(start_thumb).as_deref(), Some("Minimum price"));
    assert_eq!(label(end_thumb).as_deref(), Some("Maximum price"));
    let value = |min: f32, max: f32, now: f32| AccessibilityValue {
        min: Some(min),
        max: Some(max),
        now: Some(now),
        text: Some(format!("{now}").into()),
        ..Default::default()
    };
    assert_eq!(
        props_of(first, start_thumb).accessibility.value,
        Some(value(0.0, 60.0, 20.0))
    );
    assert_eq!(
        props_of(first, end_thumb).accessibility.value,
        Some(value(20.0, 100.0, 60.0))
    );
    // The thumbs at 20% and 60% of the indicator, the range between them.
    assert_eq!(
        frame_of(first, start_thumb).map(|f| f.origin.x.0),
        Some(40.0)
    );
    assert_eq!(
        frame_of(first, end_thumb).map(|f| f.origin.x.0),
        Some(120.0)
    );
    let range = first[0]
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::ViewStyle { id, style } if style.background_color.0 == 0x00ff_00ff => {
                Some(*id)
            }
            _ => None,
        })
        .expect("the range");
    let range_frame = frame_of(first, range).expect("the range's frame");
    assert_eq!(
        (range_frame.origin.x.0, range_frame.size.width.0),
        (40.0, 80.0)
    );

    // The track: around the indicator, which holds the thumbs.
    let parent = |child: u32| {
        first[0]
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::Insert {
                    parent, child: c, ..
                } if *c == child => Some(*parent),
                _ => None,
            })
            .expect("a parent")
    };
    let track = parent(parent(end_thumb));
    // A press at 75% of the track: nearer the end's thumb (the middle of
    // the two is at 40%), which jumps there.
    let touch = |phase| {
        EventPayload::Touch(Box::new(TouchEvent {
            phase,
            timestamp: 0.0,
            modifiers: Default::default(),
            activated: None,
            points: vec![TouchPoint {
                id: 1,
                target: track,
                path: if phase == TouchPhase::Start {
                    vec![track]
                } else {
                    Vec::new()
                },
                page: nsh_core::geometry::point(px(150.0), px(10.0)),
                location: nsh_core::geometry::point(px(150.0), px(10.0)),
                changed: true,
                pointer_type: nsh_core::PointerType::Touch,
                pressure: 0.5,
                tilt_x: 0.0,
                tilt_y: 0.0,
                coalesced: Vec::new(),
                eraser: false,
                barrel: false,
            }],
        }))
    };
    engine
        .control()
        .dispatch_event(ROOT_ID, EventKind::Touch, touch(TouchPhase::Start));
    engine
        .control()
        .dispatch_event(ROOT_ID, EventKind::Touch, touch(TouchPhase::End));
    let after = until(&rx, |b| shows(b, "end 20,75"));
    assert!(after.iter().any(|b| shows(b, "Price 20-75")));
    assert_eq!(
        props_of(&after, end_thumb).accessibility.value,
        Some(value(20.0, 100.0, 75.0))
    );
    assert_eq!(
        props_of(&after, start_thumb).accessibility.value,
        Some(value(0.0, 75.0, 20.0))
    );

    // A screen reader's increment on the start's thumb: one step.
    engine.control().dispatch_event(
        start_thumb,
        EventKind::AccessibilityAction,
        EventPayload::Map(vec![("actionName", PayloadValue::Str("increment".into()))]),
    );
    let after = until(&rx, |b| shows(b, "end 21,75"));
    assert!(after.iter().any(|b| shows(b, "Price 21-75")));
}

const BASE_SLIDER_THUMBS: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Slider } from "nsh/base";

function App() {
  const price = signal<[number, number]>([20, 60]);
  return (
    <View>
      <Slider
        value={price()}
        onChange={({ value: next }) => price.set(next as [number, number])}
        accessibilityLabel="Maximum price"
        startAccessibilityLabel="Minimum price"
        class="w-[200px]"
        trackClass="h-[20px] justify-center"
        indicatorClass="h-[4px]"
        thumbClass="w-[10px] h-[10px]"
        renderThumb={({ start }) => (
          <Text class="absolute bottom-[12px]">{`${start ? "Low" : "High"} ${price()[start ? 0 : 1]}`}</Text>
        )}
      />
    </View>
  );
}

mount(App);
"##;

/// `nsh/base`'s `Slider` drawing content in each thumb with the app's
/// `renderThumb`: told which thumb it is (`{ start }`), the content is
/// placed in that thumb, and follows the app's value in place, with no
/// view made again.
#[test]
fn a_base_slider_draws_the_apps_content_in_each_thumb() {
    use nsh_core::AccessibilityRole;
    let (engine, rx) = start(BASE_SLIDER_THUMBS);
    let (mut low_seen, mut high_seen) = (false, false);
    let batches = until(&rx, |b| {
        low_seen |= shows(b, "Low 20");
        high_seen |= shows(b, "High 60");
        low_seen && high_seen
    });
    let text = |wanted: &str| {
        batches
            .iter()
            .find_map(|b| text_ids(b, wanted))
            .unwrap_or_else(|| panic!("{wanted} shown"))
    };
    let (low, high) = (text("Low 20"), text("High 60"));
    let items: Vec<&MountItem> = batches.iter().flat_map(|b| b.items.iter()).collect();
    let thumb_of = |label: &str| {
        items
            .iter()
            .find_map(|i| match i {
                MountItem::ViewProps { id, props }
                    if props.accessibility.role == AccessibilityRole::Adjustable
                        && props.accessibility.label.as_deref() == Some(label) =>
                {
                    Some(*id)
                }
                _ => None,
            })
            .expect("a thumb")
    };
    let (start_thumb, end_thumb) = (thumb_of("Minimum price"), thumb_of("Maximum price"));
    // Each text is inside its own thumb.
    let inside = |mut node: u32, thumb: u32| {
        while let Some(parent) = items.iter().find_map(|i| match i {
            MountItem::Insert { parent, child, .. } if *child == node => Some(*parent),
            _ => None,
        }) {
            if parent == thumb {
                return true;
            }
            node = parent;
        }
        false
    };
    assert!(inside(low, start_thumb) && !inside(low, end_thumb));
    assert!(inside(high, end_thumb) && !inside(high, start_thumb));
    // Hidden from screen readers, so the thumb is never named by its
    // content's text: the view holding it, inside the thumb.
    let hidden = |mut node: u32, thumb: u32| {
        while node != thumb {
            if items.iter().any(|i| {
                matches!(i, MountItem::ViewProps { id, props }
                    if *id == node && props.accessibility.hidden)
            }) {
                return true;
            }
            match items.iter().find_map(|i| match i {
                MountItem::Insert { parent, child, .. } if *child == node => Some(*parent),
                _ => None,
            }) {
                Some(parent) => node = parent,
                None => return false,
            }
        }
        false
    };
    assert!(hidden(low, start_thumb) && hidden(high, end_thumb));

    // A step of the start's thumb: its content shows the new value in
    // place, nothing drawn again.
    engine.control().dispatch_event(
        start_thumb,
        EventKind::AccessibilityAction,
        EventPayload::Map(vec![("actionName", PayloadValue::Str("increment".into()))]),
    );
    let after = until(&rx, |b| shows(b, "Low 21"));
    assert_eq!(after.iter().find_map(|b| text_ids(b, "Low 21")), Some(low));
    assert!(
        !after
            .iter()
            .flat_map(|b| b.items.iter())
            .any(|i| matches!(i, MountItem::Create { .. })),
        "no view made again"
    );
}

const BASE_SLIDER_TENS: &str = r##"import { mount, signal, View } from "nsh";
import { Slider } from "nsh/base";

function App() {
  const volume = signal(40);
  return (
    <View>
      <Slider
        value={volume()}
        onChange={({ value: next }) => volume.set(Math.round((next as number) / 10) * 10)}
        accessibilityLabel="Volume"
        class="w-[200px]"
        trackClass="h-[20px] justify-center"
        indicatorClass="h-[4px]"
        thumbClass="w-[10px] h-[10px]"
      />
    </View>
  );
}

mount(App);
"##;

/// `nsh/base`'s `Slider` in a TSX app that rounds what it is given to tens,
/// a turn at a time: with the drag's last move and its release handled in
/// one turn, the thumb shows the move's value until the app has answered
/// it, then the app's answer, and never the app's answer to an earlier move
/// (its frame and the value screen readers get, which go out on every change
/// while one runs).
#[test]
fn a_base_sliders_drag_ends_on_the_apps_answer_to_its_last_move() {
    use nsh_core::{AccessibilityRole, TouchEvent, TouchPhase, TouchPoint};
    let environment = Environment {
        screen_reader: true,
        ..Environment::default()
    };
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut engine = nsh_engine::LocalEngine::start(
        app_config(BASE_SLIDER_TENS, environment, None, None),
        ApproxTextEngine,
        ChannelSink(tx),
    )
    .expect("the app starts");
    engine.pump();
    let first: Vec<MountBatch> = rx.try_iter().collect();
    let thumb = first
        .iter()
        .flat_map(|b| b.items.iter())
        .find_map(|i| match i {
            MountItem::ViewProps { id, props }
                if props.accessibility.role == AccessibilityRole::Adjustable =>
            {
                Some(*id)
            }
            _ => None,
        })
        .expect("the thumb");
    assert_eq!(frame_of(&first, thumb).map(|f| f.origin.x.0), Some(80.0));
    let parent = |child: u32| {
        first
            .iter()
            .flat_map(|b| b.items.iter())
            .find_map(|i| match i {
                MountItem::Insert {
                    parent, child: c, ..
                } if *c == child => Some(*parent),
                _ => None,
            })
            .expect("a parent")
    };
    let track = parent(parent(thumb));
    let touch = |phase, x: f32, timestamp| {
        let at = nsh_core::geometry::point(px(x), px(10.0));
        EventPayload::Touch(Box::new(TouchEvent {
            phase,
            timestamp,
            modifiers: Default::default(),
            activated: None,
            points: vec![TouchPoint {
                id: 1,
                target: track,
                path: if phase == TouchPhase::Start {
                    vec![track]
                } else {
                    Vec::new()
                },
                page: at,
                location: at,
                changed: true,
                pointer_type: nsh_core::PointerType::Touch,
                pressure: 0.5,
                tilt_x: 0.0,
                tilt_y: 0.0,
                coalesced: Vec::new(),
                eraser: false,
                barrel: false,
            }],
        }))
    };
    // What the thumb was sent, in order: where its frame starts and the
    // value screen readers get.
    let sent = |batches: &[MountBatch]| {
        let mut lefts = Vec::new();
        let mut said = Vec::new();
        for item in batches.iter().flat_map(|b| b.items.iter()) {
            match item {
                MountItem::Frame { id, frame } if *id == thumb => lefts.push(frame.origin.x.0),
                MountItem::ViewProps { id, props } if *id == thumb => {
                    said.push(props.accessibility.value.as_ref().and_then(|v| v.now));
                }
                _ => {}
            }
        }
        (lefts, said)
    };
    let control = engine.control();

    // A press at 54% of the track: the thumb shows 54 at once, and keeps it
    // while the drag goes on although the app answered 50.
    control.dispatch_event(
        ROOT_ID,
        EventKind::Touch,
        touch(TouchPhase::Start, 108.0, 0.0),
    );
    engine.pump();
    let pressed: Vec<MountBatch> = rx.try_iter().collect();
    let (lefts, said) = sent(&pressed);
    assert_eq!(lefts.last(), Some(&108.0));
    assert_eq!(said.last(), Some(&Some(54.0)));

    // A move to 64% and the release, in one turn: 64 shows until the app
    // has answered it with 60, then 60; never the 50 it answered before.
    control.dispatch_event(
        ROOT_ID,
        EventKind::Touch,
        touch(TouchPhase::Move, 128.0, 16.0),
    );
    control.dispatch_event(
        ROOT_ID,
        EventKind::Touch,
        touch(TouchPhase::End, 128.0, 32.0),
    );
    engine.pump();
    let released: Vec<MountBatch> = rx.try_iter().collect();
    let (lefts, said) = sent(&released);
    assert!(
        !lefts.contains(&100.0),
        "the thumb went back to 50: {lefts:?}"
    );
    assert!(
        !said.contains(&Some(50.0)),
        "screen readers heard 50 again: {said:?}"
    );
    assert_eq!(lefts.last(), Some(&120.0));
    assert!(said.contains(&Some(64.0)), "{said:?}");
    assert_eq!(said.last(), Some(&Some(60.0)));
}

const BASE_SELECT: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Select } from "nsh/base";

const items = [
  { value: "apple", title: "Apple" },
  { value: "rice", title: "Rice", group: "Grains" },
  { value: "kale", title: "Kale", disabled: true },
];

function App() {
  const value = signal<string | null>(null);
  const changes = signal<string[]>([]);
  return (
    <View>
      <Select
        items={items}
        value={value()}
        onChange={({ value: next }) => {
          changes.set([...changes(), next]);
          value.set(next);
        }}
        accessibilityLabel="Controlled"
        trigger={<View><Text>Pick</Text></View>}
        renderItem={(item) => <Text>{`${item.title}!`}</Text>}
        renderGroup={(group) => <Text>{`[${group.title}]`}</Text>}
      />
      <Select
        items={items}
        defaultValue="rice"
        accessibilityLabel="Own"
        trigger={<View accessibilityState={{ invalid: true }}><Text>Own</Text></View>}
      />
      <Text>{`Changes: ${changes().join(",")}`}</Text>
    </View>
  );
}

mount(App);
"##;

/// `nsh/base`'s `Select` through its JS face: `value={null}` is nothing
/// chosen (the app's), a left-out `value` the select's own from
/// `defaultValue`; the items' objects, the app's `renderItem` and
/// `renderGroup`, and `onChange` with the chosen value; the app's
/// `invalid` on its trigger kept beside the select's own states.
#[test]
fn a_base_select_reads_null_as_nothing_chosen_and_renders_the_apps_rows() {
    use nsh_core::{AccessibilityRole, ViewProps};
    let (engine, rx) = start(BASE_SELECT);
    let props = |batches: &[MountBatch], label: &str, role: AccessibilityRole| {
        batches
            .iter()
            .rev()
            .flat_map(|b| b.items.iter().rev())
            .find_map(|i| match i {
                MountItem::ViewProps { id, props }
                    if props.accessibility.role == role
                        && props.accessibility.label.as_deref() == Some(label) =>
                {
                    Some((*id, (**props).clone()))
                }
                _ => None,
            })
    };
    let chosen = |p: &ViewProps| {
        p.accessibility
            .value
            .as_ref()
            .and_then(|v| v.text.as_deref().map(str::to_owned))
    };
    let (mut own, mut controlled) = (false, false);
    let first = until(&rx, |b| {
        let b = std::slice::from_ref(b);
        own |= props(b, "Own", AccessibilityRole::Combobox).is_some();
        controlled |= props(b, "Controlled", AccessibilityRole::Combobox).is_some();
        own && controlled
    });
    assert!(first.iter().any(|b| shows(b, "Changes: ")));
    let first = &first[..];
    let (controlled, trigger) = props(first, "Controlled", AccessibilityRole::Combobox).unwrap();
    assert_eq!(chosen(&trigger), None, "null: nothing chosen");
    assert_eq!(trigger.accessibility.state.expanded, Some(false));
    let (_, own) = props(first, "Own", AccessibilityRole::Combobox).unwrap();
    assert_eq!(
        chosen(&own).as_deref(),
        Some("Rice"),
        "its own, from defaultValue"
    );
    let state = own.accessibility.state;
    assert!(state.invalid, "the app's invalid state");
    assert!(
        state.has_popup && state.expanded == Some(false),
        "{state:?}"
    );
    assert!(!trigger.accessibility.state.invalid);

    // The list, its rows drawn by the app.
    engine
        .control()
        .dispatch_event(controlled, EventKind::Press, EventPayload::None);
    let opened = until(&rx, |b| shows(b, "Apple!"));
    assert!(opened.iter().any(|b| shows(b, "[Grains]")));
    let (apple, _) = props(&opened, "Apple", AccessibilityRole::Option).expect("an option");
    let (_, kale) = props(&opened, "Kale", AccessibilityRole::Option).expect("an option");
    assert!(kale.accessibility.state.disabled);

    // A choice: `onChange` with its value; the app's value follows.
    engine
        .control()
        .dispatch_event(apple, EventKind::Press, EventPayload::None);
    let chose = until(&rx, |b| {
        props(
            std::slice::from_ref(b),
            "Controlled",
            AccessibilityRole::Combobox,
        )
        .is_some_and(|(_, p)| chosen(&p).as_deref() == Some("Apple"))
    });
    assert!(chose.iter().any(|b| shows(b, "Changes: apple")));
    let (_, trigger) = props(&chose, "Controlled", AccessibilityRole::Combobox).unwrap();
    assert_eq!(chosen(&trigger).as_deref(), Some("Apple"));
}

const BASE_COMBOBOX: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Combobox } from "nsh/base";

const tags = [
  { value: "rust", title: "Rust" },
  { value: "go", title: "Go" },
  { value: "swift", title: "Swift" },
];

function App() {
  const value = signal<string[]>(["go"]);
  const confirmed = signal("none");
  return (
    <View>
      <Combobox
        items={tags}
        multiple
        value={value()}
        onChange={({ value: next }) => value.set(next)}
        onConfirm={({ value: next }) => confirmed.set(next.join(","))}
        accessibilityLabel="Tags"
        triggerButton={<View accessibilityLabel="Toggle"><Text>Pick</Text></View>}
        renderItem={(item) => <Text>{`${item.title}!`}</Text>}
        footer={<Text>Footer</Text>}
      />
      <Text>{`Value: ${value().join(",")}`}</Text>
      <Text>{`Confirmed: ${confirmed()}`}</Text>
    </View>
  );
}

mount(App);
"##;

/// `nsh/base`'s `Combobox` through its JS face: an array value the app
/// owns, toggled by presses with `multiple` while the list stays open (the
/// app's rows and footer in it), `onChange({ value })` with the array and
/// `onConfirm({ value })` once it closes; screen readers hear the selected
/// titles.
#[test]
fn a_base_combobox_toggles_the_apps_array_and_confirms_it_on_close() {
    use nsh_core::AccessibilityRole;
    let (engine, rx) = start(BASE_COMBOBOX);
    let find = |batches: &[MountBatch], label: &str, role: AccessibilityRole| {
        batches
            .iter()
            .rev()
            .flat_map(|b| b.items.iter().rev())
            .find_map(|i| match i {
                MountItem::ViewProps { id, props }
                    if props.accessibility.role == role
                        && props.accessibility.label.as_deref() == Some(label) =>
                {
                    Some((*id, (**props).clone()))
                }
                _ => None,
            })
    };
    let first = until(&rx, |b| {
        find(std::slice::from_ref(b), "Tags", AccessibilityRole::Combobox).is_some()
    });
    let (_, props) = find(&first, "Tags", AccessibilityRole::Combobox).unwrap();
    assert_eq!(
        props
            .accessibility
            .value
            .and_then(|v| v.text.map(|t| t.to_string()))
            .as_deref(),
        Some("Go")
    );

    // The trigger button opens the list.
    let (button, _) = find(&first, "Toggle", AccessibilityRole::Button).expect("the button");
    engine
        .control()
        .dispatch_event(button, EventKind::Press, EventPayload::None);
    let opened = until(&rx, |b| shows(b, "Swift!"));
    // The rows draw what the items are; the selection is the option's state.
    let (_, go) = find(&opened, "Go", AccessibilityRole::Option).expect("an option");
    assert!(go.accessibility.state.selected);
    assert!(opened.iter().any(|b| shows(b, "Footer")));
    let (swift, _) = find(&opened, "Swift", AccessibilityRole::Option).expect("an option");

    // A press toggles Swift in; the list stays open.
    engine
        .control()
        .dispatch_event(swift, EventKind::Press, EventPayload::None);
    let toggled = until(&rx, |b| shows(b, "Value: go,swift"));
    let selected = |batches: &[MountBatch], label: &str| {
        find(batches, label, AccessibilityRole::Option)
            .is_some_and(|(_, p)| p.accessibility.state.selected)
    };
    assert!(selected(&toggled, "Swift"));
    assert!(!toggled.iter().any(|b| shows(b, "Confirmed: go,swift")));

    // Closing confirms the array.
    engine
        .control()
        .dispatch_event(button, EventKind::Press, EventPayload::None);
    until(&rx, |b| shows(b, "Confirmed: go,swift"));
}

const BASE_DATE_PICKER: &str = r##"import { mount, signal, Text, View } from "nsh";
import { DatePicker } from "nsh/base";

function App() {
  const value = signal<string | null>("2026-10-10");
  const range = signal<[string | null, string | null] | null>(null);
  return (
    <View>
      <DatePicker
        value={value()}
        onChange={({ value: next }) => value.set(next as string | null)}
        disabledMatcher={(date) => date.endsWith("-14")}
        accessibilityLabel="Due"
        trigger={<View><Text>Pick</Text></View>}
        renderItem={(item) => <Text>{item.kind === "day" ? `${item.date}` : `${item.kind}`}</Text>}
      />
      <DatePicker
        range
        value={range()}
        onChange={({ value: next }) => range.set(next as [string | null, string | null])}
        presets={[{ label: "Week", value: ["2026-10-19", "2026-10-25"] }]}
        accessibilityLabel="Trip"
        trigger={<View><Text>Trip</Text></View>}
      />
      <Text>{`Value: ${value()}`}</Text>
      <Text>{`Range: ${JSON.stringify(range())}`}</Text>
    </View>
  );
}

mount(App);
"##;

/// `nsh/base`'s `DatePicker` through its JS face: an ISO date the app owns
/// (`onChange({ value })` with the string), the app's function of a date
/// disabling days in the next turn, `renderItem` drawing the day's date
/// and the selected day its button's state; a range picker's preset reporting `[start, end]`.
#[test]
fn a_base_date_picker_reports_iso_dates_and_asks_the_apps_matcher() {
    use nsh_core::AccessibilityRole;
    let (engine, rx) = start(BASE_DATE_PICKER);
    let find = |batches: &[MountBatch], label: &str, role: AccessibilityRole| {
        batches
            .iter()
            .rev()
            .flat_map(|b| b.items.iter().rev())
            .find_map(|i| match i {
                MountItem::ViewProps { id, props }
                    if props.accessibility.role == role
                        && props.accessibility.label.as_deref() == Some(label) =>
                {
                    Some((*id, (**props).clone()))
                }
                _ => None,
            })
    };
    let first = until(&rx, |b| {
        find(std::slice::from_ref(b), "Trip", AccessibilityRole::Combobox).is_some()
    });
    let (due, props) = find(&first, "Due", AccessibilityRole::Combobox).unwrap();
    assert_eq!(
        props
            .accessibility
            .value
            .and_then(|v| v.text.map(|t| t.to_string()))
            .as_deref(),
        Some("2026/10/10")
    );
    let (trip, _) = find(&first, "Trip", AccessibilityRole::Combobox).unwrap();

    engine
        .control()
        .dispatch_event(due, EventKind::Press, EventPayload::None);
    let opened = until(&rx, |b| {
        find(
            std::slice::from_ref(b),
            "2026-10-10",
            AccessibilityRole::Button,
        )
        .is_some_and(|(_, p)| p.accessibility.state.selected)
    });
    // The app's function disables the 14th, a turn later.
    let disabled = until(&rx, |b| {
        find(
            std::slice::from_ref(b),
            "2026-10-14",
            AccessibilityRole::Button,
        )
        .is_some_and(|(_, p)| p.accessibility.state.disabled)
    });
    let (fifteenth, _) = find(&opened, "2026-10-15", AccessibilityRole::Button)
        .or_else(|| find(&disabled, "2026-10-15", AccessibilityRole::Button))
        .expect("a day");
    engine
        .control()
        .dispatch_event(fifteenth, EventKind::Press, EventPayload::None);
    until(&rx, |b| shows(b, "Value: 2026-10-15"));

    engine
        .control()
        .dispatch_event(trip, EventKind::Press, EventPayload::None);
    let open = until(&rx, |b| {
        find(std::slice::from_ref(b), "Week", AccessibilityRole::Button).is_some()
    });
    let (week, _) = find(&open, "Week", AccessibilityRole::Button).unwrap();
    engine
        .control()
        .dispatch_event(week, EventKind::Press, EventPayload::None);
    until(&rx, |b| shows(b, r#"Range: ["2026-10-19","2026-10-25"]"#));
}

const BASE_CALENDAR_MATCHER: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Calendar } from "nsh/base";

function App() {
  const asked = signal(0);
  return (
    <View>
      <Calendar
        defaultValue="2026-10-10"
        numberOfMonths={2}
        previousAccessibilityLabel="Previous"
        nextAccessibilityLabel="Next"
        disabledMatcher={(date) => {
          asked.set(asked() + 1);
          return date.endsWith("-14");
        }}
      />
      <Text>{`Asked: ${asked()}`}</Text>
    </View>
  );
}

mount(App);
"##;

/// `Calendar`'s JS `disabledMatcher` is asked about each shown date once,
/// in one JS turn: a turn of the months asks only about the days it
/// brings, and a turn back asks nothing (its answers stay).
#[test]
fn a_calendars_js_matcher_is_asked_once_per_date() {
    use nsh_core::AccessibilityRole;
    let (engine, rx) = start(BASE_CALENDAR_MATCHER);
    let button = |batches: &[MountBatch], label: &str| {
        batches
            .iter()
            .flat_map(|b| b.items.iter())
            .find_map(|i| match i {
                MountItem::ViewProps { id, props }
                    if props.accessibility.role == AccessibilityRole::Button
                        && props.accessibility.label.as_deref() == Some(label) =>
                {
                    Some(*id)
                }
                _ => None,
            })
    };
    let asked = |batches: &[MountBatch]| {
        batches
            .iter()
            .flat_map(|b| b.items.iter())
            .filter_map(|i| match i {
                MountItem::Text { text, .. } => {
                    text.text.strip_prefix("Asked: ").map(str::to_owned)
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    // October 2026 (September 27 to October 31) and November (November 1
    // to December 5): 70 days, asked in one turn.
    let first = until(&rx, |b| shows(b, "Asked: 70"));
    assert_eq!(asked(&first).last().map(String::as_str), Some("70"));
    let next = button(&first, "Next").expect("Next");
    let previous = button(&first, "Previous").expect("Previous");

    // November and December (November 29 to January 2): only December 6
    // to January 2 are new.
    engine
        .control()
        .dispatch_event(next, EventKind::Press, EventPayload::None);
    let turned = until(&rx, |b| shows(b, "Asked: 98"));
    assert_eq!(
        asked(&turned),
        ["98"],
        "a turn asks only about the days it brings, in one turn"
    );

    // Back to October and November: every day was answered.
    engine
        .control()
        .dispatch_event(previous, EventKind::Press, EventPayload::None);
    let back = settle(&rx);
    assert!(!back.is_empty(), "the months turned back");
    assert_eq!(
        asked(&back),
        Vec::<String>::new(),
        "a turn back asks nothing"
    );
}

const BASE_EDITOR_LINE_NUMBERS: &str = r##"import { computed, mount, signal, Text, View } from "nsh";
import { Editor } from "nsh/base";

let asked = 0;
const names = ["north", "east", "south"];

function App() {
  const caret = signal(0);
  const count = signal(0);
  const text = signal("one\ntwo\nthree");
  const numbers = computed(() => {
    const at = caret();
    return (line: number) => (line === at ? "here" : names[line]);
  });
  const long = (line: number) => {
    asked += 1;
    return `no. ${line}`;
  };
  return (
    <View>
      <View style={{ width: 400, height: 100 }}>
        <Editor value={text()} lineNumbers={numbers()} style={{ flex: 1 }} />
      </View>
      <View style={{ width: 400, height: 100 }}>
        <Editor value={text()} lineNumbers={(line) => (line === 2 ? "a wide text" : `${"ab"[line]}.`)} style={{ flex: 1 }} />
      </View>
      <View style={{ width: 400, height: 100 }}>
        <Editor defaultValue={"line\n".repeat(9999)} lineNumbers={long} style={{ flex: 1 }} />
      </View>
      <View testID="move" onPress={() => caret.set(2)} />
      <View testID="shorten" onPress={() => text.set("one\ntwo")} />
      <View testID="count" onPress={() => count.set(asked)} />
      <Text>{`Asked: ${count()}`}</Text>
    </View>
  );
}

mount(App);
"##;

/// `Editor`'s JS `lineNumbers` function gives the texts of the lines in and
/// around the view, not of each line. A function a `computed` makes again
/// as the caret moves is asked again, its texts replacing the last one's,
/// and a line that goes no longer holds the gutter wide.
#[test]
fn an_editors_js_line_numbers_show_and_follow_a_new_function() {
    let (engine, rx) = start(BASE_EDITOR_LINE_NUMBERS);
    let press = |id| {
        engine
            .control()
            .dispatch_event(id, EventKind::Press, EventPayload::None);
    };
    // The gutter's texts, whichever batch each came in.
    let texts = |batches: &[MountBatch]| {
        let mut texts = std::collections::HashMap::new();
        for item in batches.iter().flat_map(|b| b.items.iter()) {
            match item {
                MountItem::Text { id, text, .. } => {
                    texts.insert(*id, text.text.to_string());
                }
                MountItem::Delete { id, .. } => {
                    texts.remove(id);
                }
                _ => {}
            }
        }
        texts
    };
    let named = |batches: &[MountBatch]| {
        let mut texts: Vec<String> = texts(batches).into_values().collect();
        texts.retain(|t| ["here", "north", "east", "south"].contains(&t.as_str()));
        texts.sort();
        texts
    };
    let mut all = until(&rx, |b| shows(b, "no. 2"));
    all.extend(settle(&rx));
    assert_eq!(named(&all), ["east", "here", "south"]);
    press(test_view(&all, "move"));
    all.extend(until(&rx, |b| shows(b, "north")));
    all.extend(settle(&rx));
    assert_eq!(named(&all), ["east", "here", "north"]);

    let width = |batches: &[MountBatch], text: &str| {
        let texts = texts(batches);
        let id = texts.iter().find(|(_, t)| *t == text).expect(text).0;
        frame_of(batches, *id).expect("a frame").size.width
    };
    let wide = width(&all, "a.");
    press(test_view(&all, "shorten"));
    all.extend(settle(&rx));
    let narrow = width(&all, "a.");
    assert!(narrow < wide / 3.0, "{narrow:?} of {wide:?}");

    press(test_view(&all, "count"));
    let counted = settle(&rx);
    let asked = texts(&counted)
        .into_values()
        .find_map(|t| t.strip_prefix("Asked: ")?.parse::<u32>().ok())
        .expect("a count");
    assert!((1..300).contains(&asked), "asked {asked} times");
}

const BASE_EDITOR_RELATIVE_LINE_NUMBERS: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Editor } from "nsh/base";

let asked = 0;

function App() {
  const caret = signal(0);
  const other = signal(0);
  const count = signal(0);
  const shown = signal(true);
  const relative = (at: number) => (line: number) => {
    asked += 1;
    return line === at ? `at ${line}` : `${Math.abs(line - at)} off`;
  };
  return (
    <View>
      <If when={shown()}>
        <View style={{ width: 400, height: 200 }}>
          <Editor value={"one\ntwo\nthree\nfour"} lineNumbers={relative(caret())} style={{ flex: 1 }} />
        </View>
      </If>
      <View testID="move" onPress={() => caret.update((at) => at + 1)} />
      <View testID="other" onPress={() => other.update((n) => n + 1)} />
      <View testID="hide" onPress={() => shown.set(false)} />
      <View testID="count" onPress={() => count.set(asked)} />
      <Text>{`Asked: ${count()}`}</Text>
      <Text>{`Other: ${other()}`}</Text>
    </View>
  );
}

mount(App);
"##;

/// A TSX `lineNumbers` made from a signal is another function as it changes,
/// asked once about each line; not for another signal, nor once the editor
/// is gone.
#[test]
fn an_editors_js_line_numbers_made_from_a_signal_follow_it() {
    let (engine, rx) = start(BASE_EDITOR_RELATIVE_LINE_NUMBERS);
    let mut all = until(&rx, |b| shows(b, "at 0") && shows(b, "3 off"));
    all.extend(settle(&rx));
    let press = |all: &mut Vec<MountBatch>, name: &str| {
        let id = test_view(all, name);
        engine
            .control()
            .dispatch_event(id, EventKind::Press, EventPayload::None);
        let before = all.len();
        all.extend(settle(&rx));
        let mut texts: Vec<String> = all[before..]
            .iter()
            .flat_map(|b| b.items.iter())
            .filter_map(|item| match item {
                MountItem::Text { text, .. } => Some(text.text.to_string()),
                _ => None,
            })
            .collect();
        texts.sort();
        texts
    };
    let asked = |all: &mut Vec<MountBatch>| {
        press(all, "count")
            .iter()
            .find_map(|t| t.strip_prefix("Asked: ")?.parse::<u32>().ok())
    };
    assert_eq!(asked(&mut all), Some(4), "each line once");
    // Lines 0, 1 and 3 have other texts; line 2 is one off again, not two.
    let moved = press(&mut all, "move");
    assert_eq!(moved, ["1 off", "1 off", "2 off", "at 1"]);
    assert_eq!(asked(&mut all), Some(8), "each line once more");
    let moved = press(&mut all, "move");
    assert_eq!(moved, ["1 off", "1 off", "2 off", "at 2"]);
    assert_eq!(asked(&mut all), Some(12));
    assert_eq!(press(&mut all, "other"), ["Other: 1"]);
    assert_eq!(asked(&mut all), None, "the count is as it was");
    press(&mut all, "hide");
    press(&mut all, "move");
    assert_eq!(
        asked(&mut all),
        None,
        "nobody asks for an editor that is gone"
    );
}

/// Another line count or another function has texts to come, which a JS
/// function gives a turn later: the gutter does not narrow for the batch
/// between, moving the text left and back.
#[test]
fn an_editors_gutter_waits_for_the_js_line_numbers_to_narrow() {
    let (engine, rx) = start(
        r#"import { mount, signal, View } from "nsh";
import { Editor } from "nsh/base";

const text = signal("one\n".repeat(9998) + "end");
const mark = signal("-");
const numbers = (mark: string) => (line: number) => `${line + 1}${mark}`;

mount(() => (
  <View>
    <View style={{ width: 400, height: 100 }}>
      <Editor value={text()} lineNumbers={numbers(mark())} style={{ flex: 1 }} />
    </View>
    <View testID="add" onPress={() => text.set("one\n".repeat(9999) + "end")} />
    <View testID="mark" onPress={() => mark.set("+")} />
    <View testID="cut" onPress={() => text.set("one\ntwo")} />
  </View>
));
"#,
    );
    let mut all = until(&rx, |b| shows(b, "1-"));
    all.extend(settle(&rx));
    let first = all
        .iter()
        .flat_map(|b| b.items.iter())
        .filter_map(|item| match item {
            MountItem::Text { id, text, .. } if text.text.as_str() == "1-" => Some(*id),
            _ => None,
        })
        .next_back()
        .expect("the first line's number");
    let wide = frame_of(&all, first).expect("a frame").size.width;
    // The widths the first line's number has after a press, batch by batch.
    let widths = |name: &str| -> Vec<f32> {
        engine.control().dispatch_event(
            test_view(&all, name),
            EventKind::Press,
            EventPayload::None,
        );
        let batches = settle(&rx);
        let widths = batches
            .iter()
            .filter_map(|b| frame_of(std::slice::from_ref(b), first));
        widths.map(|frame| frame.size.width.0).collect()
    };
    // 9 999 lines and then 10 000: a character more, and never less.
    let added = widths("add");
    assert!(!added.is_empty(), "the gutter widens");
    assert!(added.iter().all(|w| *w > wide.0), "{added:?} from {wide:?}");
    assert_eq!(widths("mark"), Vec::<f32>::new(), "as wide as before");
    let cut = widths("cut");
    assert!(cut.last().is_some_and(|w| *w < wide.0 / 1.5), "{cut:?}");
    assert_eq!(cut.len(), 1, "narrower at once, not in steps");
}

/// A line the function throws for has no text, and the log says why.
#[test]
fn an_editors_js_line_numbers_that_throw_are_logged() {
    crate::logs::capture();
    let (_engine, rx) = start(
        r#"import { mount, View } from "nsh";
import { Editor } from "nsh/base";

function numbers(line: number) {
  if (line === 1) throw new Error("no second line");
  return `no. ${line}`;
}

mount(() => (
  <View style={{ width: 400, height: 100 }}>
    <Editor defaultValue={"one\ntwo\nthree"} lineNumbers={numbers} style={{ flex: 1 }} />
  </View>
));
"#,
    );
    until(&rx, |b| shows(b, "no. 0") && shows(b, "no. 2"));
    let logged = crate::logs::wait_for("no second line");
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert!(logged[0].contains("line 1"), "{logged:?}");
}

const BASE_SELECT_DESKTOP: &str = r##"import { mount, Text, View } from "nsh";
import { Select } from "nsh/base";
import { Window } from "nsh/desktop";

const items = [
  { value: "apple", title: "Apple" },
  { value: "rice", title: "Rice" },
];

mount(() => (
  <Window id="main" defaultSize={{ width: 800, height: 600 }}>
    <View style={{ paddingTop: 100, paddingLeft: 40 }}>
      <Select
        items={items}
        defaultOpen
        accessibilityLabel="Food"
        trigger={
          <View testID="trigger" style={{ width: 120, height: 30 }}>
            <Text>Pick</Text>
          </View>
        }
      />
    </View>
  </Window>
));
"##;

/// On a desktop, a TSX `Select`'s trigger is the app's element: the
/// combobox, and what the popup is placed against and as wide as (its
/// slot's view lays it out through, taking its box); open at first (`defaultOpen`),
/// the popup shows its rows once the trigger is laid out.
#[test]
fn a_base_select_on_a_desktop_places_its_popup_at_the_apps_trigger() {
    use nsh_core::AccessibilityRole;
    let (_engine, rx) = start_in(
        BASE_SELECT_DESKTOP,
        Environment {
            os: nsh_engine::Os::MacOs,
            idiom: nsh_engine::Idiom::Desktop,
            ..Environment::default()
        },
    );
    let mut all = until(&rx, |b| shows(b, "Apple"));
    all.extend(settle(&rx));
    let trigger = test_view(&all, "trigger");
    let role_of = |id: u32| {
        all.iter()
            .flat_map(|b| b.items.iter())
            .filter_map(|i| match i {
                MountItem::ViewProps { id: v, props } if *v == id => Some(props.accessibility.role),
                _ => None,
            })
            .next_back()
    };
    assert_eq!(role_of(trigger), Some(AccessibilityRole::Combobox));
    let list = all
        .iter()
        .flat_map(|b| b.items.iter())
        .find_map(|i| match i {
            MountItem::ViewProps { id, props }
                if props.accessibility.role == AccessibilityRole::Listbox =>
            {
                Some(*id)
            }
            _ => None,
        })
        .expect("the list");
    let popup = all
        .iter()
        .flat_map(|b| b.items.iter())
        .find_map(|i| match i {
            MountItem::Insert { parent, child, .. } if *child == list => Some(*parent),
            _ => None,
        })
        .expect("the popup");
    let frame = frame_of(&all, popup).expect("placed");
    // Below the trigger (120 × 30 at 40, 100), at its start, as wide.
    assert_eq!(
        frame_of(&all, trigger).map(|f| f.size.width),
        Some(px(120.0))
    );
    assert_eq!(frame.origin.x, px(40.0), "{frame:?}");
    assert_eq!(frame.origin.y, px(130.0), "{frame:?}");
    assert_eq!(frame.size.width, px(120.0), "{frame:?}");
}

const BASE_NUMBER_INPUT: &str = r##"import { mount, signal, Text, View } from "nsh";
import { NumberInput } from "nsh/base";

function App() {
  const quantity = signal<number | null>(2);
  return (
    <View>
      <NumberInput
        value={quantity()}
        onChange={({ value }) => quantity.set(value)}
        min={0}
        max={10}
        step={0.5}
        accessibilityLabel="Quantity"
        decrementButton={<Text>Less</Text>}
        incrementButton={<Text>More</Text>}
        class="flex-row"
        inputClass="w-[100px] h-[30px]"
        incrementButtonClass="size-[30px]"
        decrementButtonClass="size-[30px]"
      />
      <Text>{`Quantity ${quantity()}`}</Text>
    </View>
  );
}

mount(App);
"##;

/// `nsh/base`'s `NumberInput` from TSX: its field is a spin button for
/// screen readers with its label and value, whose increment steps it (the
/// field's text follows the app's value); an edit that is no number goes
/// back natively, one that is reaches the app; the step buttons, hidden
/// from screen readers and no stops of Tab, step it too.
#[test]
fn a_base_number_input_steps_its_field_and_refuses_text_that_is_no_number() {
    use nsh_core::{AccessibilityRole, AccessibilityValue};
    let (engine, rx) = start(BASE_NUMBER_INPUT);
    let first = until(&rx, |b| shows(b, "Quantity 2"));
    let items = || first.iter().flat_map(|b| &b.items);
    let field = items()
        .find_map(|i| match i {
            MountItem::Create {
                id,
                kind: nsh_core::ViewKind::Input,
            } => Some(*id),
            _ => None,
        })
        .expect("the field");
    let props_of = |batches: &[MountBatch], view: u32| {
        batches
            .iter()
            .rev()
            .flat_map(|b| b.items.iter().rev())
            .find_map(|i| match i {
                MountItem::ViewProps { id, props } if *id == view => Some(props.clone()),
                _ => None,
            })
    };
    let props = props_of(&first, field).expect("the field's props");
    assert_eq!(props.accessibility.role, AccessibilityRole::Spinbutton);
    assert_eq!(props.accessibility.label.as_deref(), Some("Quantity"));
    let value = |now: f32| AccessibilityValue {
        min: Some(0.0),
        max: Some(10.0),
        now: Some(now),
        text: Some(format!("{now}").into()),
        ..Default::default()
    };
    assert_eq!(props.accessibility.value, Some(value(2.0)));
    let text_of = |batches: &[MountBatch]| {
        batches
            .iter()
            .flat_map(|b| &b.items)
            .filter_map(|i| match i {
                MountItem::InputValue { id, text, count } if *id == field => {
                    Some((text.clone(), *count))
                }
                _ => None,
            })
            .next_back()
    };
    assert_eq!(text_of(&first).map(|(t, _)| t).as_deref(), Some("2"));
    let control = engine.control();

    // A screen reader's increment: a step, which the app takes.
    control.dispatch_event(
        field,
        EventKind::AccessibilityAction,
        EventPayload::Map(vec![("actionName", PayloadValue::Str("increment".into()))]),
    );
    let after = until(&rx, |b| shows(b, "Quantity 2.5"));
    assert_eq!(text_of(&after).map(|(t, _)| t).as_deref(), Some("2.5"));
    assert_eq!(
        props_of(&after, field).and_then(|p| p.accessibility.value),
        Some(value(2.5))
    );

    // A letter: the field goes back to its number, based on that edit.
    control.dispatch_event(
        field,
        EventKind::ChangeText,
        EventPayload::Text {
            text: "2.5a".into(),
            count: 1,
        },
    );
    let after = until(&rx, |b| text_of(std::slice::from_ref(b)).is_some());
    assert_eq!(text_of(&after), Some(("2.5".to_owned(), 1)));
    // A number: the app hears it, and nothing goes back.
    control.dispatch_event(
        field,
        EventKind::ChangeText,
        EventPayload::Text {
            text: "7".into(),
            count: 2,
        },
    );
    let after = until(&rx, |b| shows(b, "Quantity 7"));
    assert_eq!(text_of(&after), None);

    // The step buttons: hidden from screen readers, no Tab stops; the
    // increment (after the field) steps.
    let buttons: Vec<u32> = items()
        .filter_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(buttons.len(), 2, "a button each way");
    for &button in &buttons {
        let props = props_of(&first, button).expect("the button's props");
        assert!(props.accessibility.hidden);
        assert_eq!(props.focusable, Some(false));
    }
    control.dispatch_event(buttons[1], EventKind::Press, EventPayload::None);
    let after = until(&rx, |b| shows(b, "Quantity 7.5"));
    assert_eq!(text_of(&after).map(|(t, _)| t).as_deref(), Some("7.5"));
}

const BASE_OTP_INPUT: &str = r##"import { mount, signal, Text, View } from "nsh";
import { OtpInput } from "nsh/base";

function App() {
  const code = signal("");
  const completes = signal<string[]>([]);
  return (
    <View>
      <OtpInput
        testID="otp"
        length={4}
        groups={2}
        value={code()}
        onChange={({ value }) => code.set(value)}
        onComplete={({ value }) => completes.set([...completes(), value])}
        accessibilityLabel="Code"
        class="flex-row w-[200px] h-[40px]"
        groupClass="flex-row"
        cellClass="w-[40px] h-[40px] opacity-50 focus:opacity-100"
        caretClass="w-[2px] h-[20px]"
      />
      <Text>{`Code: ${code()}`}</Text>
      <Text>{`Completes: ${completes().join(",")}`}</Text>
    </View>
  );
}

mount(App);
"##;

/// `nsh/base`'s `OtpInput`: one native field over the cells, set up for
/// one-time codes, the only element screen readers get; the cell that
/// takes the next digit `focus:` while the field has the focus, with the
/// caret in it; the app's code in the cells, `onComplete` once full.
#[test]
fn a_base_otp_input_types_into_one_field_over_its_cells() {
    use nsh_core::{AutoFill, ViewKind};
    let (engine, rx) = start(BASE_OTP_INPUT);
    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first frame");
    assert!(shows(&first, "Code: "));
    let created = |kind: ViewKind| -> Vec<u32> {
        first
            .items
            .iter()
            .filter_map(|i| match i {
                MountItem::Create { id, kind: k } if *k == kind => Some(*id),
                _ => None,
            })
            .collect()
    };
    let children = |parent: u32| -> Vec<u32> {
        let views = created(ViewKind::View);
        first
            .items
            .iter()
            .filter_map(|i| match i {
                MountItem::Insert {
                    parent: p, child, ..
                } if *p == parent && views.contains(child) => Some(*child),
                _ => None,
            })
            .collect()
    };
    let props_of = |id: u32| {
        first.items.iter().find_map(|i| match i {
            MountItem::ViewProps { id: v, props } if *v == id => Some(props.clone()),
            _ => None,
        })
    };
    let root = first
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some("otp") => {
                Some(*id)
            }
            _ => None,
        })
        .expect("the input's root");

    // The field: over the whole input, set up for a code, named for screen
    // readers.
    let [field] = created(ViewKind::Input)[..] else {
        panic!("one field");
    };
    let config = first
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Input { id, config } if *id == field => Some(config.clone()),
            _ => None,
        })
        .expect("the field's config");
    assert_eq!(config.keyboard, nsh_core::KeyboardType::Number);
    assert_eq!(config.auto_fill, AutoFill::OneTimeCode);
    assert!(config.caret_hidden);
    assert!(!config.auto_correct);
    assert!(!config.secure);
    assert_eq!(
        props_of(field).unwrap().accessibility.label.as_deref(),
        Some("Code")
    );
    let all = std::slice::from_ref(&first);
    let frame = |id| frame_of(all, id).expect("a frame");
    assert_eq!(frame(field).size, frame(root).size);
    assert_eq!(
        frame(field).origin,
        nsh_core::geometry::point(px(0.0), px(0.0))
    );

    // Two groups of two cells, hidden from screen readers.
    // In the order they are laid out, left to right (the batch inserts
    // siblings in an order of its own).
    let in_row = |mut views: Vec<u32>| {
        views.sort_by(|a, b| frame(*a).origin.x.0.total_cmp(&frame(*b).origin.x.0));
        views
    };
    let groups = in_row(children(root));
    assert_eq!(groups.len(), 2);
    for group in &groups {
        assert!(props_of(*group).unwrap().accessibility.hidden);
    }
    let cells: Vec<u32> = groups.iter().flat_map(|g| in_row(children(*g))).collect();
    assert_eq!(cells.len(), 4);
    assert!(frame(groups[1]).origin.x > frame(groups[0]).origin.x);
    let opacity = |batches: &[MountBatch], cell: u32| {
        batches
            .iter()
            .rev()
            .flat_map(|b| b.items.iter().rev())
            .find_map(|i| match i {
                MountItem::ViewStyle { id, style } if *id == cell => Some(style.opacity),
                _ => None,
            })
    };
    for cell in &cells {
        assert_eq!(opacity(all, *cell), Some(0.5));
    }

    // The focus: the first cell is `focus:`, with the caret in it.
    engine
        .control()
        .dispatch_event(field, EventKind::Focus, EventPayload::None);
    let after = until(&rx, |b| {
        opacity(std::slice::from_ref(b), cells[0]).is_some()
    });
    assert_eq!(opacity(&after, cells[0]), Some(1.0));
    assert!(after.iter().flat_map(|b| b.items.iter()).any(|i| matches!(
        i,
        MountItem::Insert { parent, .. } if *parent == cells[0]
    )));

    // Typing: the app's code fills the cells; the next cell is `focus:`.
    let edit = |text: &str, count: u32| {
        engine.control().dispatch_event(
            field,
            EventKind::ChangeText,
            EventPayload::Text {
                text: text.into(),
                count,
            },
        )
    };
    edit("1２", 1);
    let after = until(&rx, |b| shows(b, "Code: 12"));
    assert!(after.iter().any(|b| shows(b, "1")));
    assert!(after.iter().any(|b| shows(b, "2")));
    assert_eq!(opacity(&after, cells[0]), Some(0.5));
    assert_eq!(opacity(&after, cells[2]), Some(1.0));
    // The full-width digit goes back to the field as an ASCII one.
    assert!(after.iter().flat_map(|b| b.items.iter()).any(|i| matches!(
        i,
        MountItem::InputValue { id, text, .. } if *id == field && text == "12"
    )));

    // Full: reported once, the last cell `focus:`.
    edit("1234", 2);
    let after = until(&rx, |b| shows(b, "Completes: 1234"));
    assert!(after.iter().any(|b| shows(b, "Code: 1234")));
    assert_eq!(opacity(&after, cells[3]), Some(1.0));
}

const TAB_BAR: &str = r##"import { mount, signal } from "nsh";
import { Icon, TabBar } from "nsh/mobile";

const selected = signal(0);

function App() {
  return (
    <TabBar
      items={[
        { title: "Records", icon: "list.bullet", selectedIcon: "list.bullet.circle.fill" },
        { title: "Stats", icon: <Icon symbol="chart.bar" svg="<svg viewBox='0 0 24 24'><path d='M4 4h16v16H4z'/></svg>" />, selectedIcon: <Icon symbol="chart.bar.fill" svg="<svg viewBox='0 0 24 24'><path d='M2 2h20v20H2z'/></svg>" />, badge: "3" },
        { title: "Search", icon: <Icon symbol="magnifyingglass" />, selectedIcon: <Icon svg="<svg viewBox='0 0 24 24'><path d='M2 2h20v20H2z'/></svg>" /> },
        { title: "Brain", badge: "" },
      ]}
      selectedIndex={selected()}
      onChange={({ index }: { index: number }) => selected.set(index)}
    />
  );
}

mount(App);
"##;

fn is_tab_bar(item: &MountItem) -> bool {
    matches!(item, MountItem::Component { name, .. }
        if &**name == nsh_core::platform::TAB_BAR_COMPONENT)
}

/// `nsh/mobile`'s `TabBar` is the system's component on iOS and Android,
/// given the tabs as the app wrote them, including SVG icons, selected
/// icons and badges; a tab without a selected icon sends none.
#[test]
fn the_tab_bar_is_the_systems_component_on_ios_and_android() {
    use nsh_core::platform::Os;

    for os in [Os::Ios, Os::Android] {
        let (_engine, rx) = start_in(
            TAB_BAR,
            Environment {
                os,
                ..Environment::default()
            },
        );
        let batches = until(&rx, |batch| batch.items.iter().any(is_tab_bar));
        let props = batches.iter().find_map(|batch| {
            batch.items.iter().find_map(|i| match i {
                MountItem::ComponentProps { props, .. } => Some(props.clone()),
                _ => None,
            })
        });
        let props = props.expect("its props reach it");
        let value = |key: &str| {
            props
                .iter()
                .find(|(name, _)| &**name == key)
                .and_then(|(_, value)| value.clone())
        };
        assert_eq!(
            value("items"),
            Some(serde_json::json!([
                { "title": "Records", "icon": "list.bullet", "selectedIcon": "list.bullet.circle.fill" },
                {
                    "title": "Stats",
                    "icon": "chart.bar",
                    "svg": "<svg viewBox='0 0 24 24'><path d='M4 4h16v16H4z'/></svg>",
                    "selectedIcon": "chart.bar.fill",
                    "selectedSvg": "<svg viewBox='0 0 24 24'><path d='M2 2h20v20H2z'/></svg>",
                    "badge": "3",
                },
                {
                    "title": "Search",
                    "icon": "magnifyingglass",
                    "selectedSvg": "<svg viewBox='0 0 24 24'><path d='M2 2h20v20H2z'/></svg>",
                },
                { "title": "Brain", "badge": "" },
            ])),
            "{os:?}"
        );
        assert_eq!(value("selectedIndex"), Some(serde_json::json!(0)), "{os:?}");
        // Labels show unless the app hides them.
        assert_eq!(
            value("labelVisibility"),
            Some(serde_json::json!("visible")),
            "{os:?}"
        );
    }
}

/// `labelVisibility="hidden"` reaches the system's bar as its name, which the
/// platforms read to show the icons alone; the tabs keep their titles.
#[test]
fn a_tab_bar_can_hide_its_labels() {
    let (_engine, rx) = start_in(
        r##"import { mount } from "nsh";
import { TabBar } from "nsh/mobile";

mount(() => (
  <TabBar items={[{ title: "Records", icon: "list.bullet" }]} labelVisibility="hidden" />
));
"##,
        Environment {
            os: nsh_core::platform::Os::Ios,
            ..Environment::default()
        },
    );
    let batches = until(&rx, |batch| batch.items.iter().any(is_tab_bar));
    let props = batches
        .iter()
        .find_map(|batch| {
            batch.items.iter().find_map(|i| match i {
                MountItem::ComponentProps { props, .. } => Some(props.clone()),
                _ => None,
            })
        })
        .expect("its props reach it");
    let value = |key: &str| {
        props
            .iter()
            .find(|(name, _)| &**name == key)
            .and_then(|(_, value)| value.clone())
    };
    assert_eq!(value("labelVisibility"), Some(serde_json::json!("hidden")));
    assert_eq!(
        value("items"),
        Some(serde_json::json!([{ "title": "Records", "icon": "list.bullet" }]))
    );
}

/// Choosing a tab sends the bar only its new `selectedIndex`: the tabs,
/// whose selected icons the bar swaps in itself, are not sent again, so the
/// platforms keep their items.
#[test]
fn choosing_a_tab_sends_only_the_selection() {
    use nsh_core::platform::Os;

    let props_named = |batches: &[MountBatch], key: &str| {
        batches
            .iter()
            .flat_map(|batch| &batch.items)
            .filter_map(|item| match item {
                MountItem::ComponentProps { props, .. } => Some(props),
                _ => None,
            })
            .flatten()
            .filter(|(name, _)| &**name == key)
            .map(|(_, value)| value.clone())
            .collect::<Vec<_>>()
    };
    for os in [Os::Ios, Os::Android] {
        let (engine, rx) = start_in(
            TAB_BAR,
            Environment {
                os,
                ..Environment::default()
            },
        );
        let batches = until(&rx, |batch| batch.items.iter().any(is_tab_bar));
        let bar = batches
            .iter()
            .flat_map(|batch| &batch.items)
            .find_map(|item| match item {
                MountItem::Component { id, .. } if is_tab_bar(item) => Some(*id),
                _ => None,
            })
            .expect("the system bar");
        engine.control().dispatch_event(
            bar,
            EventKind::NativeEvent,
            EventPayload::Native {
                name: "change".into(),
                data: serde_json::json!(1),
            },
        );
        let updates = until(&rx, |batch| {
            props_named(std::slice::from_ref(batch), "selectedIndex")
                == [Some(serde_json::json!(1))]
        });
        assert!(props_named(&updates, "items").is_empty(), "{os:?}");
    }
}

/// The bar's own view is what takes a press: its container passes one on.
/// A bar out of sight (`hidden`, or hidden by a pushed page's
/// `hidesBottomBarWhenPushed`) leaves the strip it had, and a control the
/// app draws there hears the press.
#[test]
fn the_tab_bars_container_takes_no_press_of_its_own() {
    use nsh_core::platform::Os;

    for os in [Os::Ios, Os::Android] {
        let (_engine, rx) = start_in(
            TAB_BAR,
            Environment {
                os,
                ..Environment::default()
            },
        );
        let batches = until(&rx, |batch| batch.items.iter().any(is_tab_bar));
        let container = batches
            .iter()
            .flat_map(|batch| &batch.items)
            .find_map(|item| match item {
                MountItem::Component { id, .. } if is_tab_bar(item) => Some(*id),
                _ => None,
            })
            .expect("the system bar's container");
        let props = batches
            .iter()
            .flat_map(|batch| &batch.items)
            .filter_map(|item| match item {
                MountItem::ViewProps { id, props } if *id == container => Some(props),
                _ => None,
            })
            .next_back()
            .expect("the container's box-none reaches the platform");
        assert_eq!(
            props.pointer_events,
            nsh_core::PointerEvents::BoxNone,
            "{os:?}"
        );
    }
}

/// The bar's selected tab takes the theme's `primary`, as the platforms
/// read one color: the light value, then the dark one when the appearance
/// turns dark.
#[test]
fn the_tab_bar_takes_the_themes_primary_color() {
    use nsh_core::platform::{ColorScheme, Os};

    let theme = r##"{ "theme": { "cssVars": {
        "light": { "primary": "#26251E" }, "dark": { "primary": "#EDECE6" } } } }"##;
    let tint = |batches: &[MountBatch]| {
        batches
            .iter()
            .flat_map(|batch| &batch.items)
            .filter_map(|item| match item {
                MountItem::ComponentProps { props, .. } => Some(props),
                _ => None,
            })
            .flatten()
            .rfind(|(name, _)| &**name == "tint")
            .and_then(|(_, value)| value.clone())
    };
    for os in [Os::Ios, Os::Android] {
        let environment = Environment {
            os,
            ..Environment::default()
        };
        let (engine, rx) = start_with(TAB_BAR, environment, None, Some(theme));
        let batches = until(&rx, |batch| batch.items.iter().any(is_tab_bar));
        assert_eq!(tint(&batches), Some(serde_json::json!("#26251E")), "{os:?}");
        engine.control().set_environment(Environment {
            color_scheme: ColorScheme::Dark,
            ..environment
        });
        let dark = until(&rx, |batch| {
            tint(std::slice::from_ref(batch)) == Some(serde_json::json!("#EDECE6"))
        });
        assert_eq!(tint(&dark), Some(serde_json::json!("#EDECE6")), "{os:?}");
    }
}

/// On Android the bar takes the theme's `background`, the pages' color, as
/// one color for the appearance shown; iOS keeps the system's material and
/// gets no such prop.
#[test]
fn the_android_tab_bar_takes_the_themes_background_color() {
    use nsh_core::platform::{ColorScheme, Os};

    let theme = r##"{ "theme": { "cssVars": {
        "light": { "background": "#F2F2F2" }, "dark": { "background": "#141414" } } } }"##;
    let background = |batches: &[MountBatch]| {
        batches
            .iter()
            .flat_map(|batch| &batch.items)
            .filter_map(|item| match item {
                MountItem::ComponentProps { props, .. } => Some(props),
                _ => None,
            })
            .flatten()
            .rfind(|(name, _)| &**name == "background")
            .map(|(_, value)| value.clone())
    };
    let environment = Environment {
        os: Os::Android,
        ..Environment::default()
    };
    let (engine, rx) = start_with(TAB_BAR, environment, None, Some(theme));
    let batches = until(&rx, |batch| batch.items.iter().any(is_tab_bar));
    assert_eq!(
        background(&batches),
        Some(Some(serde_json::json!("#F2F2F2")))
    );
    engine.control().set_environment(Environment {
        color_scheme: ColorScheme::Dark,
        ..environment
    });
    let dark = until(&rx, |batch| {
        background(std::slice::from_ref(batch)) == Some(Some(serde_json::json!("#141414")))
    });
    assert_eq!(background(&dark), Some(Some(serde_json::json!("#141414"))));

    let environment = Environment {
        os: Os::Ios,
        ..Environment::default()
    };
    let (_engine, rx) = start_with(TAB_BAR, environment, None, Some(theme));
    let batches = until(&rx, |batch| batch.items.iter().any(is_tab_bar));
    assert_eq!(background(&batches), None);
}

/// A `TabBar`'s background color (`class`, `style`) is its element's view
/// style, as any element's, which Android's bar takes as its own color: the
/// app gives it the color of the page shown and changes it with the page,
/// here only on Android (`android:`).
#[test]
fn the_tab_bars_background_follows_its_class() {
    use nsh_core::platform::Os;

    let app = r#"import { mount, signal, Text, View } from "nsh";
import { TabBar } from "nsh/mobile";
const selected = signal(0);
mount(() => <View>
  <TabBar items={[{ title: "Chats" }, { title: "Me" }]} selectedIndex={selected()}
    class={selected() === 0 ? "android:bg-[#f2f2f2]" : "android:bg-[#ffffff]"}
    onChange={({ index }) => selected.set(index)} />
  <Text>{`Selected: ${selected()}`}</Text>
</View>);
"#;
    let background = |batches: &[MountBatch], bar: nsh_core::NodeId| {
        batches
            .iter()
            .flat_map(|batch| &batch.items)
            .filter_map(|item| match item {
                MountItem::ViewStyle { id, style } if *id == bar => Some(style.background_color.0),
                _ => None,
            })
            .next_back()
    };
    let bar_of = |batches: &[MountBatch]| {
        batches
            .iter()
            .flat_map(|batch| &batch.items)
            .find_map(|item| match item {
                MountItem::Component { id, .. } if is_tab_bar(item) => Some(*id),
                _ => None,
            })
            .expect("the system bar")
    };
    let environment = |os| Environment {
        os,
        ..Environment::default()
    };

    let (engine, rx) = start_in(app, environment(Os::Android));
    let initial = until(&rx, |batch| shows(batch, "Selected: 0"));
    let bar = bar_of(&initial);
    assert_eq!(background(&initial, bar), Some(0xf2f2_f2ff));
    engine.control().dispatch_event(
        bar,
        EventKind::NativeEvent,
        EventPayload::Native {
            name: "change".into(),
            data: serde_json::json!(1),
        },
    );
    let updates = until(&rx, |batch| shows(batch, "Selected: 1"));
    assert_eq!(background(&updates, bar), Some(0xffff_ffff));

    let (_engine, rx) = start_in(app, environment(Os::Ios));
    let initial = until(&rx, |batch| shows(batch, "Selected: 0"));
    let bar = bar_of(&initial);
    assert_eq!(background(&initial, bar).unwrap_or(0), 0);
}

/// Where the system has no tab bar it renders nothing: no component at all;
/// `isAvailable` tells which platforms `nsh/mobile` serves.
#[test]
fn the_tab_bar_renders_nothing_on_the_desktops_and_the_web() {
    use nsh_core::platform::Os;

    let app = TAB_BAR
        .replace("mount, signal", "mount, signal, Text")
        .replace(
            "import { Icon, TabBar }",
            "import { Window } from \"nsh/desktop\";\nimport { Icon, TabBar, isAvailable }",
        )
        .replace(
            "mount(App);",
            "mount(() => <Window id=\"main\"><App /><Text>{`Ready: ${isAvailable}`}</Text></Window>);",
        );
    for (os, available) in [(Os::Ios, true), (Os::Android, true)] {
        let (_engine, rx) = start_in(
            &app,
            Environment {
                os,
                ..Environment::default()
            },
        );
        let ready = format!("Ready: {available}");
        let batches = until(&rx, |batch| shows(batch, &ready));
        assert!(batches.iter().any(|batch| shows(batch, &ready)), "{os:?}");
    }
    for os in [Os::MacOs, Os::Windows, Os::Linux, Os::Web] {
        let (_engine, rx) = start_in(
            &app,
            Environment {
                os,
                ..Environment::default()
            },
        );
        let batches = until(&rx, |batch| shows(batch, "Ready: false"));
        assert!(
            batches.iter().any(|batch| shows(batch, "Ready: false")),
            "{os:?}"
        );
        let platform = batches
            .iter()
            .any(|batch| batch.items.iter().any(is_tab_bar));
        assert!(!platform, "no system bar on {os:?}, no component");
    }
    // A platform built outside NSH on iOS or Android without the system's
    // tab bar: nothing mounts, and `isAvailable` sends the app to `Tabs`.
    for os in [Os::Ios, Os::Android] {
        let (_engine, rx) = start_in(
            &app,
            Environment {
                os,
                platform: Some("miniprogram"),
                tab_bar: false,
                ..Environment::default()
            },
        );
        let batches = until(&rx, |batch| shows(batch, "Ready: false"));
        assert!(
            batches.iter().any(|batch| shows(batch, "Ready: false")),
            "{os:?}"
        );
        let platform = batches
            .iter()
            .any(|batch| batch.items.iter().any(is_tab_bar));
        assert!(
            !platform,
            "no system bar on miniprogram ({os:?}), no component"
        );
    }
}

/// The user's choice reaches `onChange` as the index, and reactive updates
/// reach the same bar; `selectedIndex` removed is its default, 0.
#[test]
fn the_tab_bar_reports_the_users_choice_and_follows_its_props() {
    let app = r#"import { mount, signal, Text, View } from "nsh";
import { TabBar } from "nsh/mobile";
const selected = signal<number | undefined>(0);
const items = signal([{ title: "Records" }, { title: "Stats" }]);
mount(() => <View>
  <TabBar items={items()} selectedIndex={selected()}
    onChange={({ index }) => {
      selected.set(index);
      items.set([{ title: "Records" }, { title: "Statistics" }]);
    }} />
  <Text>{`Selected: ${selected()}`}</Text>
  <Text onPress={() => selected.set(undefined)}>Reset</Text>
</View>);
"#;
    let (engine, rx) = start(app);
    let initial = until(&rx, |batch| shows(batch, "Selected: 0"));
    let bar = initial
        .iter()
        .flat_map(|batch| &batch.items)
        .find_map(|item| match item {
            MountItem::Component { id, .. } if is_tab_bar(item) => Some(*id),
            _ => None,
        })
        .expect("the system bar");
    engine.control().dispatch_event(
        bar,
        EventKind::NativeEvent,
        EventPayload::Native {
            name: "change".into(),
            data: serde_json::json!(1),
        },
    );
    let updates = until(&rx, |batch| shows(batch, "Selected: 1"));
    assert!(updates.iter().any(|batch| shows(batch, "Selected: 1")));
    let props: Vec<_> = updates
        .iter()
        .flat_map(|batch| &batch.items)
        .filter_map(|item| match item {
            MountItem::ComponentProps { id, props } if *id == bar => Some(props),
            _ => None,
        })
        .flatten()
        .collect();
    assert!(
        props
            .iter()
            .any(|(name, value)| &**name == "selectedIndex"
                && *value == Some(serde_json::json!(1)))
    );
    assert!(props.iter().any(|(name, value)| &**name == "items"
        && *value == Some(serde_json::json!([{ "title": "Records" }, { "title": "Statistics" }]))));
    let reset = initial
        .iter()
        .find_map(|batch| text_ids(batch, "Reset"))
        .expect("reset text");
    engine
        .control()
        .dispatch_event(reset, EventKind::Press, EventPayload::None);
    let reset = until(&rx, |batch| shows(batch, "Selected: undefined"));
    assert!(reset.iter().any(|batch| batch.items.iter().any(|item| {
        matches!(item, MountItem::ComponentProps { id, props } if *id == bar
            && props.iter().any(|(name, value)| &**name == "selectedIndex"
                && *value == Some(serde_json::json!(0))))
    })));
}

const BASE_PLOT: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Area, Grid, Line, Plot } from "nsh/base/plot";

type Row = { t: number; price: number; avg?: number; name: string };

function App() {
  const rows = signal<Row[]>([
    { t: 0, price: 10, avg: 15, name: "a" },
    { t: 1, price: 20, avg: 15, name: "b" },
    { t: 2, price: 30, name: "c" },
  ]);
  const hovered = signal<number | null>(null);
  return (
    <View>
      <Plot
        testID="plot"
        data={rows()}
        y="price"
        yScale={{ type: "linear", domain: [0, 40] }}
        accessibilityLabel="Price"
        class="w-[200px] h-[100px] stroke-[#ff0000]"
        style={{ color: "#0000ff" }}
        onHoverChange={({ index }) => hovered.set(index)}
      >
        <Grid y={[0, 20, 40]} class="stroke-[#00ff00]" style={{ strokeDasharray: "2 2" }} />
        <Area class="fill-[#0000ff]/50" curve="linear" />
        <Line curve="linear" class="stroke-2" />
        <Line y="avg" curve="stepAfter" class="stroke-current" />
      </Plot>
      <Text>{`hover ${hovered()}`}</Text>
      <View testID="more" onPress={() => rows.set([...rows(), { t: 3, price: 40, name: "d" }])} />
    </View>
  );
}

mount(App);
"##;

/// `nsh/base/plot`: a `Plot` of rows with its marks, each a canvas drawn
/// natively from the rows' fields by the plot's scales, painting with the
/// paint properties it inherits (`stroke-*` on the plot, `fill-*` and
/// `strokeDasharray` on a mark, `currentColor` where none is set); one
/// element for screen readers; the row nearest the pointer reported when
/// it changes; new rows drawn again in one batch.
#[test]
fn a_base_plot_draws_its_marks_from_the_rows() {
    use nsh_core::{
        AccessibilityRole, Color,
        canvas::{CanvasOp, Num, Paint, PathOp},
    };
    let (engine, rx) = start(BASE_PLOT);
    // The marks draw once the plot has its size.
    let drawings = |batches: &[MountBatch]| {
        batches
            .iter()
            .flat_map(|b| b.items.iter())
            .filter_map(|i| match i {
                MountItem::Canvas { id, drawing } => Some((*id, drawing.clone())),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let points = |ops: &[CanvasOp]| {
        ops.iter()
            .filter_map(|op| match op {
                CanvasOp::Path(PathOp::MoveTo(Num::Const(x), Num::Const(y)))
                | CanvasOp::Path(PathOp::LineTo(Num::Const(x), Num::Const(y))) => Some((*x, *y)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let mut batches = Vec::new();
    while let Ok(batch) = rx.recv_timeout(Duration::from_millis(500)) {
        let done = drawings(std::slice::from_ref(&batch))
            .iter()
            .any(|(_, d)| points(&d.ops).len() > 3);
        batches.push(batch);
        if done {
            break;
        }
    }
    assert!(shows(&batches[0], "hover null"));
    // The latest drawing of each canvas, in the order JS made the marks,
    // in the plot's coordinates (each canvas reaches 8 points past it).
    assert_eq!(plot_bleeds(&batches), [8.0; 4]);
    let latest = plot_drawings(&batches);
    let [(_, grid), (_, area), (line, price), (_, avg)] = &latest[..] else {
        panic!("four marks: {latest:?}")
    };
    let (red, blue, green) = (Color(0xff00_00ff), Color(0x0000_ffff), Color(0x00ff_00ff));
    // The grid: its own stroke and dashes, a line across at each value
    // (on the middle of a pixel row), 40 at the top.
    assert_eq!(grid.ops[0], CanvasOp::StrokeStyle(Paint::Color(green)));
    assert_eq!(grid.ops[2], CanvasOp::LineDash([px(2.0), px(2.0)].into()));
    assert_eq!(
        points(&grid.ops),
        [
            (0.0, 100.5),
            (200.0, 100.5),
            (0.0, 50.5),
            (200.0, 50.5),
            (0.0, 0.5),
            (200.0, 0.5)
        ]
    );
    // The area: its fill, the price line and down to the bottom edge.
    assert_eq!(
        area.ops[0],
        CanvasOp::FillStyle(Paint::Color(Color(0x0000_ff80)))
    );
    assert_eq!(
        &points(&area.ops)[..5],
        [
            (0.0, 75.0),
            (100.0, 50.0),
            (200.0, 25.0),
            (200.0, 100.0),
            (0.0, 100.0)
        ]
    );
    // The lines: the plot's stroke inherited, its own width; the second
    // the plot's text color (`stroke-current`), steps through the rows
    // with an `avg`.
    assert_eq!(price.ops[0], CanvasOp::StrokeStyle(Paint::Color(red)));
    assert_eq!(price.ops[1], CanvasOp::LineWidth(Num::Const(2.0)));
    assert_eq!(
        points(&price.ops),
        [(0.0, 75.0), (100.0, 50.0), (200.0, 25.0)]
    );
    assert_eq!(avg.ops[0], CanvasOp::StrokeStyle(Paint::Color(blue)));
    assert_eq!(
        points(&avg.ops),
        [(0.0, 62.5), (100.0, 62.5), (100.0, 62.5)]
    );
    // The area's top edge: the plot's stroke, inherited as CSS does.
    assert!(area.ops.contains(&CanvasOp::StrokeStyle(Paint::Color(red))));

    // One element for screen readers: the image, with the app's label.
    let plot = batches
        .iter()
        .flat_map(|b| b.items.iter())
        .find_map(|i| match i {
            MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some("plot") => {
                Some((*id, props.clone()))
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(plot.1.accessibility.role, AccessibilityRole::Image);
    assert_eq!(plot.1.accessibility.accessible, Some(true));
    assert_eq!(plot.1.accessibility.label.as_deref(), Some("Price"));

    // The pointer: the nearest row, once per change, none once it leaves.
    let hover = |x: f32| {
        engine.control().dispatch_event(
            plot.0,
            EventKind::MouseMove,
            EventPayload::Mouse(nsh_core::MouseEvent::new(
                nsh_core::geometry::point(px(x), px(10.0)),
                nsh_core::geometry::point(px(x), px(10.0)),
                Default::default(),
                None,
            )),
        )
    };
    hover(90.0);
    until(&rx, |b| shows(b, "hover 1"));
    hover(160.0);
    until(&rx, |b| shows(b, "hover 2"));
    engine.control().dispatch_event(
        plot.0,
        EventKind::MouseLeave,
        EventPayload::Mouse(nsh_core::MouseEvent::default()),
    );
    until(&rx, |b| shows(b, "hover null"));

    // New rows: the marks drawn again, in one batch, nothing for the grid
    // whose lines stay.
    let more = batches
        .iter()
        .flat_map(|b| b.items.iter())
        .find_map(|i| match i {
            MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some("more") => {
                Some(*id)
            }
            _ => None,
        })
        .unwrap();
    engine
        .control()
        .dispatch_event(more, EventKind::Press, EventPayload::None);
    let after = until(&rx, |b| !drawings(std::slice::from_ref(b)).is_empty());
    let redrawn = drawings(&after[after.len() - 1..]);
    assert_eq!(redrawn.len(), 3, "the area and the lines: {redrawn:?}");
    let (_, price) = redrawn.iter().find(|(id, _)| id == line).unwrap();
    assert_eq!(
        points(&price.ops),
        [
            (0.0, 75.0),
            (66.666664, 50.0),
            (133.33333, 25.0),
            (200.0, 0.0)
        ]
    );
}
/// The latest drawing of each plot mark's canvas in `batches`, in the
/// order the marks were made, in the plot's coordinates: without the
/// translation by the canvas's bleed past the plot ([`plot_bleeds`]).
fn plot_drawings(batches: &[MountBatch]) -> Vec<(u32, std::sync::Arc<nsh_core::canvas::Drawing>)> {
    use nsh_core::canvas::CanvasOp;
    plot_canvases(batches)
        .into_iter()
        .map(|(id, d)| {
            let mut d = (*d).clone();
            if matches!(d.ops.first(), Some(CanvasOp::Translate(..))) {
                d.ops.remove(0);
            }
            (id, std::sync::Arc::new(d))
        })
        .collect()
}

/// How far each plot mark's canvas reaches past the plot (its drawing's
/// first translation), in the order the marks were made.
fn plot_bleeds(batches: &[MountBatch]) -> Vec<f32> {
    use nsh_core::canvas::{CanvasOp, Num};
    plot_canvases(batches)
        .iter()
        .filter_map(|(_, d)| match d.ops.first() {
            Some(CanvasOp::Translate(Num::Const(x), Num::Const(y))) if x == y => Some(*x),
            _ => None,
        })
        .collect()
}

fn plot_canvases(batches: &[MountBatch]) -> Vec<(u32, std::sync::Arc<nsh_core::canvas::Drawing>)> {
    let mut latest: Vec<(u32, std::sync::Arc<nsh_core::canvas::Drawing>)> = Vec::new();
    for item in batches.iter().flat_map(|b| b.items.iter()) {
        if let MountItem::Canvas { id, drawing } = item {
            match latest.iter_mut().find(|(i, _)| i == id) {
                Some(entry) => entry.1 = drawing.clone(),
                None => latest.push((*id, drawing.clone())),
            }
        }
    }
    latest.sort_by_key(|(id, _)| *id);
    latest
}

/// The points a drawing's path goes through (its moves, lines and the
/// ends of its curves).
fn path_points(ops: &[nsh_core::canvas::CanvasOp]) -> Vec<(f32, f32)> {
    use nsh_core::canvas::{CanvasOp, Num, PathOp};
    ops.iter()
        .filter_map(|op| match op {
            CanvasOp::Path(PathOp::MoveTo(Num::Const(x), Num::Const(y)))
            | CanvasOp::Path(PathOp::LineTo(Num::Const(x), Num::Const(y))) => Some((*x, *y)),
            CanvasOp::Path(PathOp::CubicTo(n)) => match (n[4], n[5]) {
                (Num::Const(x), Num::Const(y)) => Some((x, y)),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// The view whose `testID` is `test_id`.
fn test_view(batches: &[MountBatch], test_id: &str) -> u32 {
    batches
        .iter()
        .flat_map(|b| b.items.iter())
        .find_map(|i| match i {
            MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some(test_id) => {
                Some(*id)
            }
            _ => None,
        })
        .expect(test_id)
}

/// Batches until one holds a drawing that `done` accepts.
fn until_drawn(
    rx: &Receiver<MountBatch>,
    done: impl Fn(&nsh_core::canvas::Drawing) -> bool,
) -> Vec<MountBatch> {
    until(rx, |b| {
        b.items
            .iter()
            .any(|i| matches!(i, MountItem::Canvas { drawing, .. } if done(drawing)))
    })
}

const BASE_PLOT_SHAPES: &str = r##"import { mount, signal, View } from "nsh";
import { Area, Grid, Line, Plot } from "nsh/base/plot";

type Row = { t: number; v: number | null };

function App() {
  const width = signal(200);
  const rows: Row[] = [
    { t: 0, v: -10 },
    { t: 1, v: null },
    { t: 2, v: 10 },
    { t: 3, v: 30 },
  ];
  return (
    <View>
      {/* The default curve, a gap and negatives; a function of each row. */}
      <Plot testID="curved" data={rows} y="v" style={{ width: width(), height: 100 }}>
        <Line />
        <Line y={(d: Row) => d.v ?? 0} />
      </Plot>
      {/* Rows of a mark's own, on a linear x scale. */}
      <Plot data={rows} x="t" y="v" xScale={{ type: "linear", domain: [0, 4] }} yScale={{ type: "linear", domain: [-10, 30] }} style={{ width: 200, height: 100 }}>
        <Line data={[{ at: 1, w: 30 }, { at: 3, w: -10 }]} x="at" y="w" curve="linear" />
      </Plot>
      {/* No rows, one row, all equal values. */}
      <Plot data={[]} y="v" style={{ width: 200, height: 100 }}><Line /></Plot>
      <Plot data={[{ v: 5 }]} y="v" style={{ width: 200, height: 100 }}><Line /></Plot>
      <Plot data={[{ v: 5 }, { v: 5 }]} y="v" style={{ width: 200, height: 100 }}><Area /></Plot>
      {/* currentColor follows the appearance. */}
      <Plot data={[{ v: 1 }, { v: 2 }]} y="v" class="text-black dark:text-white" style={{ width: 200, height: 100 }}>
        <Grid y={[1, 2]} />
        {/* A theme's chart token, a series' color. */}
        <Grid y={[1]} class="stroke-chart-1" />
      </Plot>
      <View testID="wider" onPress={() => width.set(400)} style={{ height: 20 }} />
    </View>
  );
}

mount(App);
"##;

/// `nsh/base/plot`'s marks over the edges of their data: the default
/// curve (`natural`, a smooth one), rows without a value skipped as
/// `gpui-base` skips them, negatives, the app's function of a row (called
/// in the next turn), rows of a mark's own, no rows, one row, a domain of
/// one value, a resize, and `currentColor` following the appearance.
#[test]
fn base_plot_marks_draw_the_edges_of_their_data() {
    use nsh_core::canvas::{CanvasOp, Paint, PathOp};
    let environment = Environment {
        color_scheme: nsh_core::platform::ColorScheme::Dark,
        ..Environment::default()
    };
    let (engine, rx) = start_in(BASE_PLOT_SHAPES, environment);
    // The function's values come a turn after the rows.
    let batches = until_drawn(&rx, |d| {
        path_points(&d.ops)
            == [
                (0.0, 100.0),
                (66.666664, 75.0),
                (133.33333, 50.0),
                (200.0, 0.0),
            ]
    });
    // Every mark's canvas reaches past the plot by the strokes' room (8
    // points), so a line through the domain's highest or lowest value
    // draws whole; these curves swing no further than their points.
    assert_eq!(plot_bleeds(&batches), [8.0; 8]);
    let marks = plot_drawings(&batches);
    let [
        (_, curved),
        _,
        (_, own),
        (_, empty),
        (_, one),
        (_, equal),
        (_, grid),
        (_, chart),
    ] = &marks[..]
    else {
        panic!("eight marks: {marks:?}")
    };
    // The default curve: cubic segments through the rows with a value
    // (-10, 10, 30 over the extent -10 to 30; the gap skipped).
    assert!(
        curved
            .ops
            .iter()
            .any(|op| matches!(op, CanvasOp::Path(PathOp::CubicTo(_))))
    );
    assert_eq!(
        path_points(&curved.ops),
        [(0.0, 100.0), (133.33333, 50.0), (200.0, 0.0)]
    );
    // A mark's own rows on the plot's linear x scale.
    assert_eq!(path_points(&own.ops), [(50.0, 0.0), (150.0, 100.0)]);
    // No rows: no path. One row: a move to the middle, as `gpui-base`'s.
    assert!(path_points(&empty.ops).is_empty());
    assert_eq!(path_points(&one.ops), [(100.0, 50.0)]);
    // All equal: the middle of the plot.
    assert_eq!(path_points(&equal.ops)[..2], [(0.0, 50.0), (200.0, 50.0)]);
    // Dark: the grid's `currentColor` is the plot's dark text color.
    assert_eq!(
        grid.ops[0],
        CanvasOp::StrokeStyle(Paint::Color(nsh_core::Color(0xffff_ffff)))
    ); // `stroke-chart-1`: the theme's first chart color (dark), opaque.
    let CanvasOp::StrokeStyle(Paint::Color(c)) = chart.ops[0] else {
        panic!("{:?}", chart.ops[0])
    };
    assert!(c.0 & 0xff == 0xff && c != nsh_core::Color(0xffff_ffff));

    // Wider: the marks drawn again for the new width.
    let wider = test_view(&batches, "wider");
    engine
        .control()
        .dispatch_event(wider, EventKind::Press, EventPayload::None);
    let after = until_drawn(&rx, |d| path_points(&d.ops).last() == Some(&(400.0, 0.0)));
    assert!(!plot_drawings(&after).is_empty());
}

const BASE_PLOT_BAND: &str = r##"import { mount, View } from "nsh";
import { Area, Plot } from "nsh/base/plot";

type Day = { hi: number; lo: number | null };

function App() {
  const days: Day[] = [
    { hi: 30, lo: 10 },
    { hi: 40, lo: 20 },
    { hi: 30, lo: null },
    { hi: 20, lo: 0 },
  ];
  return (
    <View>
      {/* A band: the bottom edge a field of each row, a row without one skipped. */}
      <Plot data={days} y="hi" style={{ width: 200, height: 100 }}>
        <Area y0="lo" curve="linear" />
      </Plot>
      {/* A number: a constant baseline. */}
      <Plot data={[{ v: 10 }, { v: 20 }]} y="v" style={{ width: 200, height: 100 }}>
        <Area y0={0} curve="linear" />
      </Plot>
      {/* A function of each row, with steps. */}
      <Plot data={[{ hi: 20 }, { hi: 50 }]} style={{ width: 200, height: 100 }}>
        <Area y1="hi" y0={(d: { hi: number }) => d.hi - 10} curve="stepAfter" />
      </Plot>
    </View>
  );
}

mount(App);
"##;

/// `Area`'s `y0` of each row (d3's `area().y0(accessor)`): the bottom edge
/// goes back through those values with the area's curve, a row without one
/// is skipped on both edges, and the values widen the y domain; a number
/// is still a constant baseline in the domain.
#[test]
fn a_base_plot_area_with_a_y0_of_each_row_is_a_band() {
    let (_engine, rx) = start(BASE_PLOT_BAND);
    // The function's values come a turn after the rows.
    let steps = [
        (0.0, 75.0),
        (200.0, 75.0),
        (200.0, 0.0),
        (200.0, 25.0),
        (200.0, 100.0),
        (0.0, 100.0),
    ];
    let batches = until_drawn(&rx, |d| path_points(&d.ops).starts_with(&steps));
    let latest = plot_drawings(&batches);
    let [(_, band), (_, base), (_, stepped)] = &latest[..] else {
        panic!("three areas: {latest:?}")
    };
    // The domain is 0 (the lowest `lo`) to 40: the top edge through `hi`,
    // then back through `lo` from the last row, the third row (no `lo`)
    // on neither edge.
    assert_eq!(
        path_points(&band.ops)[..6],
        [
            (0.0, 25.0),
            (66.666664, 0.0),
            (200.0, 50.0),
            (200.0, 100.0),
            (66.666664, 50.0),
            (0.0, 75.0)
        ]
    );
    // A number: down to its value, 0, which the domain takes in.
    assert_eq!(
        path_points(&base.ops)[..4],
        [(0.0, 50.0), (200.0, 0.0), (200.0, 100.0), (0.0, 100.0)]
    );
    // The function's: 10 to 50, the bottom edge stepping as the top one.
    assert_eq!(path_points(&stepped.ops)[..6], steps);
}

const BASE_PLOT_MOTION: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Line, Plot } from "nsh/base/plot";

function App() {
  const hovered = signal<number | null>(null);
  return (
    <View>
      <Plot
        testID="plot"
        data={[{ v: 1 }, { v: 2 }, { v: 3 }]}
        y="v"
        appearGeneration={1}
        motion={{ appear: { duration: 300 }, enter: { duration: 120 }, exit: { duration: 80 }, pointer: { stiffness: 300, damping: 30 } }}
        accessibilityValue={{ text: hovered() == null ? undefined : `row ${hovered()}` }}
        crossLineClass="w-px bg-[#999999]"
        dotClass="size-2 rounded-full bg-[#3366ff]"
        tooltipContent={<Text>tip</Text>}
        onHoverChange={({ index }) => hovered.set(index)}
        style={{ width: 200, height: 100 }}
      >
        <Line dot dotClass="size-1" />
      </Plot>
      <Text>{`hover ${hovered()}`}</Text>
    </View>
  );
}

mount(App);
"##;

/// `Plot`'s motion (`gpui-base`'s `PlotMotion`), natively: the marks draw
/// in over `motion.appear` behind a clip the platform's animator moves;
/// the hover's parts (cross line, a dot per mark, the tooltip) take the
/// first row the pointer comes over at once and fade in over `enter`,
/// glide to the next on the pointer spring, and fade out over `exit`; the
/// app's value for screen readers follows; no mark is drawn again for the
/// pointer. With reduced motion, everything is complete at once.
#[test]
fn base_plot_moves_natively_with_its_motion() {
    use nsh_core::{
        animation::{AnimationOp, Driver},
        canvas::CanvasOp,
    };
    let (engine, rx) = start(BASE_PLOT_MOTION);
    let batches = until_drawn(&rx, |d| {
        d.ops.iter().any(|op| matches!(op, CanvasOp::Clip(..)))
    });
    let timings = |batches: &[MountBatch]| -> Vec<(f32, f32)> {
        batches
            .iter()
            .flat_map(|b| b.items.iter())
            .filter_map(|i| match i {
                MountItem::Animation(AnimationOp::Start {
                    driver:
                        Driver::Timing {
                            to, duration_ms, ..
                        },
                    ..
                }) => Some((*to, *duration_ms)),
                _ => None,
            })
            .collect()
    };
    let springs = |batches: &[MountBatch]| {
        batches
            .iter()
            .flat_map(|b| b.items.iter())
            .filter(|i| {
                matches!(
                    i,
                    MountItem::Animation(AnimationOp::Start {
                        driver: Driver::Spring { .. },
                        ..
                    })
                )
            })
            .count()
    };
    // The appear: 0 to 1 over 300 ms, the line clipped to it (a slot the
    // animator moves) and its dots in.
    // The appear starts in the turn after the first drawing (an async
    // task of the plot's), so wait for its timing too.
    let mut batches = batches;
    if !timings(&batches).contains(&(1.0, 300.0)) {
        batches.extend(until(&rx, |b| {
            timings(std::slice::from_ref(b)).contains(&(1.0, 300.0))
        }));
    }
    assert!(timings(&batches).contains(&(1.0, 300.0)));
    let line = plot_drawings(&batches);
    assert!(!line[0].1.slots.is_empty());
    assert!(shows(&batches[0], "hover null"));

    let plot = test_view(&batches, "plot");
    let hover = |x: f32| {
        engine.control().dispatch_event(
            plot,
            EventKind::MouseMove,
            EventPayload::Mouse(nsh_core::MouseEvent::new(
                nsh_core::geometry::point(px(x), px(10.0)),
                nsh_core::geometry::point(px(x), px(10.0)),
                Default::default(),
                None,
            )),
        )
    };
    // Entering: the parts placed at once, then faded in over 120 ms; the
    // app's value for screen readers follows; no mark drawn again.
    hover(90.0);
    let entered = until(&rx, |b| shows(b, "hover 1"));
    assert!(timings(&entered).contains(&(1.0, 120.0)));
    assert_eq!(springs(&entered), 0);
    assert!(plot_drawings(&entered).is_empty());
    assert!(entered.iter().flat_map(|b| b.items.iter()).any(|i| matches!(
        i,
        MountItem::ViewProps { id, props } if *id == plot
            && props.accessibility.value.as_ref().and_then(|v| v.text.as_deref()) == Some("row 1")
    )));
    // Over the plot: the next row under the pointer in the same frame, with
    // no spring (the pointer spring is the keys'), and no mark drawn again.
    hover(190.0);
    let moved = until(&rx, |b| shows(b, "hover 2"));
    assert_eq!(springs(&moved), 0);
    assert!(plot_drawings(&moved).is_empty());
    // Leaving: faded out over 80 ms.
    engine.control().dispatch_event(
        plot,
        EventKind::MouseLeave,
        EventPayload::Mouse(nsh_core::MouseEvent::default()),
    );
    let left = until(&rx, |b| shows(b, "hover null"));
    assert!(timings(&left).contains(&(0.0, 80.0)));

    // Reduced motion: no appear, no clip.
    let environment = Environment {
        reduce_motion: true,
        ..Environment::default()
    };
    let (_engine, rx) = start_in(BASE_PLOT_MOTION, environment);
    let mut batches = until(&rx, |b| shows(b, "hover null"));
    batches.extend(settle(&rx));
    assert!(!timings(&batches).contains(&(1.0, 300.0)));
    assert!(
        plot_drawings(&batches)
            .iter()
            .all(|(_, d)| !d.ops.iter().any(|op| matches!(op, CanvasOp::Clip(..))))
    );
}

const BASE_PLOT_PARTS: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Area, Line, Plot } from "nsh/base/plot";

function App() {
  const hovered = signal<number | null>(null);
  const placement = signal<"top" | "pointer">("top");
  return (
    <View>
      <Plot
        testID="plot"
        data={[{ v: 10, w: 5 }, { v: 20, w: 15 }, { v: 30, w: 35 }]}
        y="v"
        yScale={{ type: "linear", domain: [0, 40] }}
        dotClass="size-2"
        dotStyle={{ backgroundColor: "#ffffff" }}
        tooltipContent={<View testID="tip" style={{ width: 60, height: 20 }} />}
        tooltipPlacement={placement()}
        tooltipOffset={8}
        onHoverChange={({ index }) => hovered.set(index)}
        style={{ width: 200, height: 100 }}
      >
        <Area curve="linear" backgroundClass="bg-linear-to-b from-[#ff0000] to-transparent" hoverDotClass="hidden" />
        <Line curve="linear" hoverDotStyle={{ backgroundColor: "#ff0000" }} />
        <Line y="w" curve="linear" />
      </Plot>
      <Text>{`hover ${hovered()} ${placement()}`}</Text>
      <View testID="pointer" onPress={() => placement.set("pointer")} style={{ height: 20 }} />
    </View>
  );
}

mount(App);
"##;

/// The parts `gpui-base`'s plot gives each mark and its tooltip: a mark's
/// own hover dot (`hoverDotStyle`, the plot's `dotStyle` for the marks
/// that set none), an area's background (a CSS gradient over the box
/// around its shape, shown inside the shape only, its `fill` then none),
/// and the tooltip's placement (`tooltipPlacement`, `tooltipOffset`): the
/// layout puts it on a side of a point the animator moves and keeps
/// inside the plot.
#[test]
fn base_plot_marks_have_parts_of_their_own_and_the_tooltip_stays_inside() {
    use nsh_core::{
        Color,
        animation::Animator,
        canvas::{CanvasOp, GradientShape, Paint},
        geometry::point,
    };
    let (engine, rx) = start(BASE_PLOT_PARTS);
    let mut all = until_drawn(&rx, |d| {
        d.ops
            .iter()
            .any(|op| matches!(op, CanvasOp::FillStyle(Paint::Gradient(_))))
    });
    all.extend(settle(&rx));

    // The area's background: the gradient from its highest point (25) to
    // its baseline (100), filling its shape; the canvas's view draws no
    // background, and the area's `fill` is none.
    let drawings = plot_drawings(&all);
    let (background, gradient) = drawings
        .iter()
        .find_map(|(id, d)| {
            d.ops.iter().find_map(|op| match op {
                CanvasOp::FillStyle(Paint::Gradient(g)) => Some((*id, g.clone())),
                _ => None,
            })
        })
        .expect("a gradient");
    assert_eq!(
        gradient.shape,
        GradientShape::Linear {
            start: point(px(100.0), px(25.0)),
            end: point(px(100.0), px(100.0)),
        }
    );
    assert_eq!(gradient.stops[0].1, Color(0xff00_00ff));
    let style = all
        .iter()
        .flat_map(|b| b.items.iter())
        .filter_map(|i| match i {
            MountItem::ViewStyle { id, style } if *id == background => Some(style.clone()),
            _ => None,
        })
        .next_back()
        .unwrap();
    assert!(style.background_color.is_transparent());
    assert!(
        style
            .effects
            .as_deref()
            .is_none_or(|e| e.background_images.is_empty())
    );
    assert!(drawings.iter().any(|(id, d)| *id != background
        && d.ops.first() == Some(&CanvasOp::FillStyle(Paint::Color(Color::TRANSPARENT)))));

    // The hover's dots: the first line's its own, the other line's the
    // plot's (the area's is hidden).
    let backgrounds = |all: &[MountBatch], color: Color| {
        let mut ids: Vec<u32> = all
            .iter()
            .flat_map(|b| b.items.iter())
            .filter_map(|i| match i {
                MountItem::ViewStyle { id, style } if style.background_color == color => Some(*id),
                _ => None,
            })
            .collect();
        ids.sort();
        ids.dedup();
        ids.len()
    };
    assert_eq!(backgrounds(&all, Color(0xff00_00ff)), 1);
    assert!(backgrounds(&all, Color(0xffff_ffff)) >= 1);

    let plot = test_view(&all, "plot");
    let hover = |x: f32, y: f32| {
        engine.control().dispatch_event(
            plot,
            EventKind::MouseMove,
            EventPayload::Mouse(nsh_core::MouseEvent::new(
                point(px(x), px(y)),
                point(px(x), px(y)),
                Default::default(),
                None,
            )),
        )
    };
    // The tooltip: the view around the app's content, and the point it is
    // placed by around that; where the layout puts the one and the
    // animator the other.
    let tip = test_view(&all, "tip");
    let parent = |all: &[MountBatch], child: u32| {
        all.iter()
            .flat_map(|b| b.items.iter())
            .find_map(|i| match i {
                MountItem::Insert {
                    parent, child: c, ..
                } if *c == child => Some(*parent),
                _ => None,
            })
            .unwrap()
    };
    // The tooltip's content sits in its slot's view, inside the box its
    // margins place, inside the point the animator moves.
    let (holder, point_view) = {
        let holder = parent(&all, parent(&all, tip));
        (holder, parent(&all, holder))
    };
    let placed = |all: &[MountBatch]| {
        let frame = all
            .iter()
            .flat_map(|b| b.items.iter())
            .filter_map(|i| match i {
                MountItem::Frame { id, frame } if *id == holder => Some(*frame),
                _ => None,
            })
            .next_back()
            .unwrap();
        let mut animator = Animator::default();
        for item in all.iter().flat_map(|b| b.items.iter()) {
            animator.apply(item);
        }
        let mut moved = (f32::NAN, f32::NAN);
        animator.write(
            |id| (id == point_view).then_some(id),
            |_, values, _| {
                moved = (
                    values.transform[0].unwrap_or(f32::NAN),
                    values.transform[1].unwrap_or(f32::NAN),
                )
            },
        );
        (
            (frame.origin.x.0, frame.origin.y.0),
            (frame.size.width.0, frame.size.height.0),
            moved,
        )
    };
    let near = |(x, y): (f32, f32), (wx, wy): (f32, f32)| {
        assert!(
            (x - wx).abs() < 0.01 && (y - wy).abs() < 0.01,
            "({x}, {y}) is not ({wx}, {wy})"
        );
    };

    // `"top"`: centered on the cross line at the last row (200), kept
    // inside the right edge (140 + 60), its offset below the top.
    hover(190.0, 10.0);
    all.extend(until(&rx, |b| shows(b, "hover 2 top")));
    all.extend(settle(&rx));
    let (at, size, moved) = placed(&all);
    near(at, (0.0, 8.0));
    near(size, (60.0, 20.0));
    near(moved, (140.0, 0.0));

    // `"pointer"`: in the lower right, left of the cross line and above
    // the pointer, its offset from both.
    let pointer = test_view(&all, "pointer");
    engine
        .control()
        .dispatch_event(pointer, EventKind::Press, EventPayload::None);
    all.extend(until(&rx, |b| shows(b, "hover 2 pointer")));
    hover(190.0, 80.0);
    all.extend(settle(&rx));
    let (at, _, moved) = placed(&all);
    near(at, (-68.0, -28.0));
    near(moved, (200.0, 80.0));
    // In the upper left: right of the cross line, below the pointer.
    hover(10.0, 10.0);
    all.extend(until(&rx, |b| shows(b, "hover 0 pointer")));
    all.extend(settle(&rx));
    let (at, _, moved) = placed(&all);
    near(at, (8.0, 8.0));
    near(moved, (0.0, 10.0));
}
const BASE_PLOT_PIE: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Arc, Pie, Plot } from "nsh/base/plot";

type Row = { name: string; share: number };
const FILLS: Record<string, string> = { a: "fill-[#ff0000]", b: "fill-[#00ff00]", c: "fill-[#0000ff]" };

function App() {
  const hovered = signal<number | null>(null);
  const rows: Row[] = [
    { name: "a", share: 1 },
    { name: "b", share: 1 },
    { name: "none", share: 0 },
    { name: "c", share: 2 },
  ];
  return (
    <View>
      <Plot
        testID="plot"
        data={rows}
        accessibilityLabel="Shares"
        onHoverChange={({ index }) => hovered.set(index)}
        style={{ width: 200, height: 100 }}
      >
        <Arc innerRadius="50%" class="fill-[#999999]" />
        <Pie
          value="share"
          innerRadius="50%"
          padAngle={0.1}
          hoverLift={6}
          hoverDim={0.4}
          sliceClass={(d: Row) => FILLS[d.name]}
          sliceStyle={{ stroke: "#ffffff", strokeWidth: 2 }}
        />
        <Arc startAngle={-Math.PI / 2} endAngle={Math.PI / 2} innerRadius={10} outerRadius={20} />
      </Plot>
      <Text>{`hover ${hovered()}`}</Text>
    </View>
  );
}

mount(App);
"##;

/// An arc of a drawing: its center, radius (`None`: an animated one),
/// start and end (`NaN`: animated) and whether it turns counterclockwise.
type DrawnArc = ((f32, f32), Option<f32>, (f32, f32), bool);

/// The arcs of a drawing, in order.
fn drawn_arcs(ops: &[nsh_core::canvas::CanvasOp]) -> Vec<DrawnArc> {
    use nsh_core::canvas::{CanvasOp, Num, PathOp};
    let n = |n: &Num| match n {
        Num::Const(n) => Some(*n),
        _ => None,
    };
    ops.iter()
        .filter_map(|op| match op {
            CanvasOp::Path(PathOp::Arc {
                x,
                y,
                radius,
                start,
                end,
                ccw,
            }) => Some((
                (n(x)?, n(y)?),
                n(radius),
                (n(start).unwrap_or(f32::NAN), n(end).unwrap_or(f32::NAN)),
                *ccw,
            )),
            _ => None,
        })
        .collect()
}

/// Whether the arcs `got` are `want`, their angles to 1e-4.
fn same_arcs(got: &[DrawnArc], want: &[DrawnArc]) -> bool {
    let near = |a: f32, b: f32| (a - b).abs() < 1e-4;
    got.len() == want.len()
        && got.iter().zip(want).all(|(g, w)| {
            g.0 == w.0 && g.1 == w.1 && near(g.2.0, w.2.0) && near(g.2.1, w.2.1) && g.3 == w.3
        })
}

/// `nsh/base/plot`'s `Pie` and `Arc` (`gpui-base`'s `Pie` and `Arc`): a
/// canvas per slice, each its share of the turn from 12 o'clock, a row
/// worth nothing without one, the pad as wide at the hole as at the rim,
/// each slice painted with its own classes (a function of its row) and
/// the pie's style; an arc between two angles. The pointer over the pie
/// finds the slice under it (none in the hole or outside), the slice
/// grows by `hoverLift` and the others fade by `hoverDim` on the
/// animator, and no slice is drawn again for the pointer.
#[test]
fn base_plot_pie_draws_a_slice_per_row_and_follows_the_pointer() {
    use std::f32::consts::{FRAC_PI_2, PI};

    use nsh_core::{
        Color,
        animation::{AnimationValue, Animator},
        canvas::{CanvasOp, FillRule, Paint},
        geometry::point,
    };
    let (engine, rx) = start(BASE_PLOT_PIE);
    // The slices' classes come a turn after the rows.
    let mut all = until_drawn(&rx, |d| {
        d.ops
            .contains(&CanvasOp::FillStyle(Paint::Color(Color(0x0000_ffff))))
    });
    all.extend(settle(&rx));
    let drawings = plot_drawings(&all);
    // The ring and the gauge (made with the plot), and the slices (made
    // once the rows' values are read), in the order of their rows.
    let rim = |d: &nsh_core::canvas::Drawing| drawn_arcs(&d.ops).first().and_then(|a| a.1);
    let ring = drawings.iter().find(|(_, d)| rim(d) == Some(50.0));
    let gauge = drawings.iter().find(|(_, d)| rim(d) == Some(20.0));
    let slices: Vec<_> = drawings.iter().filter(|(_, d)| rim(d).is_none()).collect();
    let (Some((_, ring)), Some((_, gauge)), [(s0, a), (s1, b), (s3, c)]) =
        (ring, gauge, &slices[..])
    else {
        panic!("a ring, three slices and a gauge: {drawings:?}")
    };
    // The slices reach past the plot by the strokes' room and their lift.
    let mut bleeds = plot_bleeds(&all);
    bleeds.sort_by(f32::total_cmp);
    assert_eq!(bleeds, [8.0, 8.0, 14.0, 14.0, 14.0]);
    // A ring at the plot's center, the largest circle it holds (50) down
    // to the hole (50%: 25); its own fill.
    assert!(same_arcs(
        &drawn_arcs(&ring.ops),
        &[
            (
                (100.0, 50.0),
                Some(50.0),
                (-FRAC_PI_2, 3.0 * FRAC_PI_2),
                false
            ),
            (
                (100.0, 50.0),
                Some(25.0),
                (3.0 * FRAC_PI_2, -FRAC_PI_2),
                true
            ),
        ]
    ));
    assert_eq!(
        ring.ops[0],
        CanvasOp::FillStyle(Paint::Color(Color(0x9999_99ff)))
    );
    // The first slice: a quarter from 12 o'clock (1 of 1 + 1 + 2), its rim
    // animated (the lift), the pad 0.1 wide at the rim (0.05 each side)
    // and the gap as wide at the hole: its edges half the gap's width
    // (`50 * sin(0.05)`) from the radials there too.
    let inner = (50.0 * 0.05f32.sin() / 25.0).asin();
    assert!(
        same_arcs(
            &drawn_arcs(&a.ops),
            &[
                ((100.0, 50.0), None, (-FRAC_PI_2 + 0.05, -0.05), false),
                (
                    (100.0, 50.0),
                    Some(25.0),
                    (-inner, -FRAC_PI_2 + inner),
                    true
                ),
            ]
        ),
        "{:?}",
        drawn_arcs(&a.ops)
    );
    assert!((drawn_arcs(&b.ops)[0].2.0 - 0.05).abs() < 1e-4);
    // The last row's slice: the half after the empty row, which has none.
    let last = drawn_arcs(&c.ops)[0].2;
    assert!((last.0 - (FRAC_PI_2 + 0.05)).abs() < 1e-4, "{last:?}");
    assert!((last.1 - (3.0 * FRAC_PI_2 - 0.05)).abs() < 1e-4, "{last:?}");
    // Each slice's fill its row's, its stroke the pie's.
    let fill = |d: &nsh_core::canvas::Drawing| {
        d.ops.iter().find_map(|op| match op {
            CanvasOp::FillStyle(Paint::Color(c)) => Some(*c),
            _ => None,
        })
    };
    assert_eq!(fill(a), Some(Color(0xff00_00ff)));
    assert_eq!(fill(b), Some(Color(0x00ff_00ff)));
    assert_eq!(fill(c), Some(Color(0x0000_ffff)));
    assert!(
        a.ops
            .contains(&CanvasOp::StrokeStyle(Paint::Color(Color(0xffff_ffff))))
    );
    assert!(a.ops.contains(&CanvasOp::Fill(None, FillRule::NonZero)));
    // The gauge: the upper half, from 9 o'clock, between 10 and 20.
    assert!(same_arcs(
        &drawn_arcs(&gauge.ops),
        &[
            ((100.0, 50.0), Some(20.0), (-PI, 0.0), false),
            ((100.0, 50.0), Some(10.0), (0.0, -PI), true),
        ]
    ));

    let plot = test_view(&all, "plot");
    let hover = |x: f32, y: f32| {
        engine.control().dispatch_event(
            plot,
            EventKind::MouseMove,
            EventPayload::Mouse(nsh_core::MouseEvent::new(
                point(px(x), px(y)),
                point(px(x), px(y)),
                Default::default(),
                None,
            )),
        )
    };
    // What the animator shows of a slice: its opacity and its rim.
    let shown = |all: &[MountBatch], slice: u32| {
        let mut animator = Animator::default();
        for item in all.iter().flat_map(|b| b.items.iter()) {
            animator.apply(item);
        }
        let mut out = (f32::NAN, f32::NAN);
        animator.write(
            |id| (id == slice).then_some(id),
            |_, values, args| {
                out.0 = values.opacity.unwrap_or(f32::NAN);
                if let Some((_, AnimationValue::Number(r))) = args.first() {
                    out.1 = *r;
                }
            },
        );
        out
    };
    // To the animator's float precision.
    let is = |(o, r): (f32, f32), (wo, wr): (f32, f32)| {
        assert!(
            (o - wo).abs() < 1e-5 && (r - wr).abs() < 1e-4,
            "({o}, {r}) is not ({wo}, {wr})"
        )
    };
    is(shown(&all, *s0), (1.0, 50.0));
    // Upper right: the first row's slice; it grows, the others fade.
    hover(130.0, 30.0);
    let over = until(&rx, |b| shows(b, "hover 0"));
    assert!(plot_drawings(&over).is_empty(), "no slice drawn again");
    all.extend(over);
    all.extend(settle(&rx));
    is(shown(&all, *s0), (1.0, 56.0));
    is(shown(&all, *s1), (0.6, 50.0));
    // Lower left: the last row's.
    hover(70.0, 70.0);
    all.extend(until(&rx, |b| shows(b, "hover 3")));
    all.extend(settle(&rx));
    is(shown(&all, *s0), (0.6, 50.0));
    is(shown(&all, *s3), (1.0, 56.0));
    // In the hole: none; back on a slice; outside the ring: none.
    hover(100.0, 50.0);
    all.extend(until(&rx, |b| shows(b, "hover null")));
    hover(130.0, 30.0);
    all.extend(until(&rx, |b| shows(b, "hover 0")));
    hover(195.0, 5.0);
    all.extend(until(&rx, |b| shows(b, "hover null")));
    all.extend(settle(&rx));
    // Gone: every slice whole again.
    is(shown(&all, *s0), (1.0, 50.0));
    is(shown(&all, *s3), (1.0, 50.0));
}

const BASE_PLOT_PIE_MOTION: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Pie, Plot } from "nsh/base/plot";

function App() {
  const hovered = signal<number | null>(null);
  return (
    <View>
      <Plot
        testID="plot"
        data={[{ v: 1 }, { v: 3 }]}
        y="v"
        appearGeneration={1}
        motion={{ appear: { duration: 300 }, enter: { duration: 120 }, pointer: { stiffness: 300, damping: 30 } }}
        onHoverChange={({ index }) => hovered.set(index)}
        style={{ width: 100, height: 100 }}
      >
        <Pie hoverLift={4} />
      </Plot>
      <Text>{`hover ${hovered()}`}</Text>
    </View>
  );
}

mount(App);
"##;

/// A pie's motion (`gpui-component`'s pie): the ring sweeps in from its
/// first slice over the plot's appear, its angles animated values the
/// platform moves; the slice under the pointer lifts on the pointer
/// spring. With reduced motion the ring is whole at once.
#[test]
fn base_plot_pie_sweeps_in_and_lifts_on_the_pointer_spring() {
    use nsh_core::{
        animation::{AnimationOp, Driver},
        geometry::point,
    };
    let (engine, rx) = start(BASE_PLOT_PIE_MOTION);
    // Sweeping: the slices' angles are animated values.
    let mut all = until_drawn(&rx, |d| {
        drawn_arcs(&d.ops).first().is_some_and(|a| a.2.0.is_nan())
    });
    let appear = |b: &MountBatch| {
        b.items.iter().any(|i| {
            matches!(
                i,
                MountItem::Animation(AnimationOp::Start {
                    driver: Driver::Timing { duration_ms, .. },
                    ..
                }) if *duration_ms == 300.0
            )
        })
    };
    if !all.iter().any(appear) {
        all.extend(until(&rx, appear));
    }
    let plot = test_view(&all, "plot");
    // The second row's slice, past 3 o'clock: it lifts on the spring.
    engine.control().dispatch_event(
        plot,
        EventKind::MouseMove,
        EventPayload::Mouse(nsh_core::MouseEvent::new(
            point(px(30.0), px(60.0)),
            point(px(30.0), px(60.0)),
            Default::default(),
            None,
        )),
    );
    let mut over = until(&rx, |b| shows(b, "hover 1"));
    over.extend(settle(&rx));
    assert!(over.iter().flat_map(|b| b.items.iter()).any(|i| matches!(
        i,
        MountItem::Animation(AnimationOp::Start {
            driver: Driver::Spring { .. },
            ..
        })
    )));

    // Reduced motion: whole at once, no sweep.
    let environment = Environment {
        reduce_motion: true,
        ..Environment::default()
    };
    let (_engine, rx) = start_in(BASE_PLOT_PIE_MOTION, environment);
    let mut all = until(&rx, |b| shows(b, "hover null"));
    all.extend(settle(&rx));
    let drawings = plot_drawings(&all);
    assert_eq!(drawings.len(), 2);
    assert!(drawings.iter().all(|(_, d)| {
        let arcs = drawn_arcs(&d.ops);
        !arcs.is_empty() && arcs.iter().all(|a| !a.2.0.is_nan())
    }));
}

const BASE_PLOT_PIE_UPDATE: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Arc, Pie, Plot } from "nsh/base/plot";

function App() {
  const donut = signal(true);
  setTimeout(() => donut.set(false), 50);
  return (
    <View>
      <Plot
        testID="plot"
        data={[{ v: 1 }, { v: 3 }]}
        y="v"
        motion={{ update: { duration: 250 } }}
        style={{ width: 100, height: 100 }}
      >
        <Arc innerRadius={donut() ? "50%" : 0} />
        <Pie innerRadius={donut() ? "50%" : 0} padAngle={0.1} />
      </Plot>
      <Text>{donut() ? "donut" : "pie"}</Text>
    </View>
  );
}

mount(App);
"##;

/// A donut turning into a pie (`motion.update`): the hole closes over the
/// update's timing, its radius an animated value the platform moves, while
/// the slices' angles stay put. With reduced motion the pie shows at once.
#[test]
fn base_plot_pie_radii_move_with_the_update_motion() {
    use nsh_core::animation::{AnimationOp, Driver};
    let updates = |b: &MountBatch| {
        b.items.iter().any(|i| {
            matches!(
                i,
                MountItem::Animation(AnimationOp::Start {
                    driver: Driver::Timing { duration_ms, .. },
                    ..
                }) if *duration_ms == 250.0
            )
        })
    };
    // The inner edges of the drawings after the switch: each animated.
    let inner_edges = |all: &[MountBatch]| -> Vec<DrawnArc> {
        plot_drawings(all)
            .iter()
            .map(|(_, d)| *drawn_arcs(&d.ops).last().expect("an inner edge"))
            .collect()
    };

    let (_engine, rx) = start(BASE_PLOT_PIE_UPDATE);
    let mut all = until(&rx, |b| shows(b, "pie"));
    all.extend(settle(&rx));
    assert!(all.iter().any(updates), "the hole closes over the update");
    let switched = all.iter().position(|b| shows(b, "pie")).unwrap();
    let edges = inner_edges(&all[switched..]);
    // The ring and both slices.
    assert_eq!(edges.len(), 3, "{edges:?}");
    assert!(edges.iter().all(|e| e.1.is_none() && e.3), "{edges:?}");
    // The slices' outer edges keep their angles.
    let rims: Vec<_> = plot_drawings(&all[switched..])
        .iter()
        .map(|(_, d)| drawn_arcs(&d.ops)[0])
        .collect();
    assert!(
        rims.iter().all(|a| !a.2.0.is_nan() && a.1.is_some()),
        "{rims:?}"
    );

    // Reduced motion: the pie at once, its slices meeting short of the
    // center.
    let environment = Environment {
        reduce_motion: true,
        ..Environment::default()
    };
    let (_engine, rx) = start_in(BASE_PLOT_PIE_UPDATE, environment);
    let mut all = until(&rx, |b| shows(b, "pie"));
    all.extend(settle(&rx));
    assert!(!all.iter().any(updates));
    let switched = all.iter().position(|b| shows(b, "pie")).unwrap();
    let edges = inner_edges(&all[switched..]);
    assert!(edges.iter().all(|e| e.1.is_some()), "{edges:?}");
}

const BASE_PLOT_ARC_CORNERS: &str = r##"import { mount, Text, View } from "nsh";
import { Arc, Plot } from "nsh/base/plot";

function App() {
  return (
    <View>
      <Plot testID="plot" data={[{ v: 1 }]} y="v" style={{ width: 100, height: 100 }}>
        <Arc endAngle={Math.PI / 2} innerRadius={30} outerRadius={50} cornerRadius={20} />
        <Arc endAngle={0.2} innerRadius={30} outerRadius={50} cornerRadius={10} />
        <Arc innerRadius={30} outerRadius={50} cornerRadius={10} />
      </Plot>
      <Text>ready</Text>
    </View>
  );
}

mount(App);
"##;

/// `cornerRadius` (d3's `arc.cornerRadius`): an arc's corners are circles
/// touching its edges and the rim or the hole, at most half the ring's
/// thickness (round caps: the corners at the rim and at the hole are one
/// circle) and, on a short arc, only as large as its angle leaves room
/// for, the two corners meeting on its middle. A whole ring has none.
#[test]
fn base_plot_arc_corners_are_rounded_and_clamped() {
    use std::f32::consts::{FRAC_PI_2, PI};
    let (_engine, rx) = start(BASE_PLOT_ARC_CORNERS);
    let mut all = until(&rx, |b| shows(b, "ready"));
    all.extend(settle(&rx));
    let drawings = plot_drawings(&all);
    let arcs: Vec<Vec<DrawnArc>> = drawings.iter().map(|(_, d)| drawn_arcs(&d.ops)).collect();
    let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
    let at = |arc: &DrawnArc, x: f32, y: f32| near(arc.0.0, x) && near(arc.0.1, y);
    // The quarter from 12 o'clock: corners of 10 (half of 50 - 30, not
    // 20), their centers on the ring's middle, 40 out.
    let quarter = arcs
        .iter()
        .find(|a| a.len() == 6 && a[1].1 == Some(50.0) && !near(a[1].2.0, a[1].2.1))
        .unwrap_or_else(|| panic!("a rounded quarter: {arcs:?}"));
    let a = (10.0f32 / 40.0).asin();
    assert!(
        at(&quarter[0], 50.0 + 40.0 * a.sin(), 50.0 - 40.0 * a.cos()),
        "{quarter:?}"
    );
    assert_eq!(quarter[0].1, Some(10.0));
    assert!(near(quarter[0].2.0, -PI) && near(quarter[0].2.1, -FRAC_PI_2 + a));
    // The rim between the corners, then the hole's edge back.
    assert!(near(quarter[1].2.0, a - FRAC_PI_2) && near(quarter[1].2.1, -a));
    assert_eq!((quarter[4].1, quarter[4].3), (Some(30.0), true));
    assert!(near(quarter[4].2.0, -a) && near(quarter[4].2.1, a - FRAC_PI_2));
    // Round caps: the corners at the rim and at the hole are one circle.
    assert!(at(&quarter[3], quarter[2].0.0, quarter[2].0.1));
    assert!(at(&quarter[5], quarter[0].0.0, quarter[0].0.1));
    // A short arc (0.2): the corners only as large as its angle leaves
    // room for, meeting on its middle, the rim between them none.
    let half = 0.1f32.sin();
    let short = arcs
        .iter()
        .find(|a| a.len() == 6 && a[1].1 == Some(50.0) && near(a[1].2.0, a[1].2.1))
        .unwrap_or_else(|| panic!("a short rounded arc: {arcs:?}"));
    assert!(
        near(short[0].1.unwrap(), 50.0 * half / (1.0 + half)),
        "{short:?}"
    );
    assert!(
        near(short[3].1.unwrap(), 30.0 * half / (1.0 - half)),
        "{short:?}"
    );
    // The whole ring: no corners, its two edges only.
    assert!(
        arcs.iter().any(|a| a.len() == 2 && a[0].1 == Some(50.0)),
        "{arcs:?}"
    );
}

const BASE_PLOT_SANKEY: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Plot, Sankey } from "nsh/base/plot";

type Stage = { name: string };
const FILLS = ["fill-[#ff0000]", "fill-[#00ff00]", "fill-[#0000ff]"];

function App() {
  const hovered = signal<number | null>(null);
  const two: Stage[] = [{ name: "a" }, { name: "b" }];
  return (
    <View>
      {/* A fan-out of 36 and 12 from one node, the layout's first
          placement (no relaxation). */}
      <Plot
        testID="plot"
        data={[{ name: "a" }, { name: "b" }, { name: "c" }]}
        onHoverChange={({ index }) => hovered.set(index)}
        style={{ width: 200, height: 104 }}
      >
        <Sankey
          links={[
            { source: 0, target: 1, value: 36 },
            { source: 0, target: 2, value: 12 },
          ]}
          nodeWidth={10}
          iterations={0}
          nodeCornerRadius={2}
          nodeClass={(_: Stage, i: number) => FILLS[i]}
          linkClass="fill-[#999999]"
        />
      </Plot>
      {/* A cycle, a row the plot does not have, an index that is none:
          nothing drawn. */}
      <Plot data={two} style={{ width: 200, height: 100 }}>
        <Sankey links={[{ source: 0, target: 1, value: 1 }, { source: 1, target: 0, value: 1 }]} />
      </Plot>
      <Plot data={two} style={{ width: 200, height: 100 }}>
        <Sankey links={[{ source: 0, target: 5, value: 1 }]} />
      </Plot>
      <Plot data={two} style={{ width: 200, height: 100 }}>
        <Sankey links={[{ source: 0.5, target: 1, value: 1 }]} />
      </Plot>
      {/* Appearing (for long): its nodes and ribbon clipped from the
          leading edge. */}
      <Plot data={two} appearGeneration={1} motion={{ appear: { duration: 100000 } }} style={{ width: 200, height: 100 }}>
        <Sankey links={[{ source: 0, target: 1, value: 1 }]} linkBackgroundClass="bg-linear-to-r from-[#ff0000] to-[#0000ff]" />
      </Plot>
      <Text>{`hover ${hovered()}`}</Text>
    </View>
  );
}

mount(App);
"##;

/// `nsh/base/plot`'s `Sankey` (`gpui-base`'s sankey layout,
/// `gpui-component`'s `SankeyChart` painting): the plot's rows are its
/// nodes, a canvas each, placed in columns as d3-sankey places them, and a
/// ribbon per link from its source's right edge to its target's left edge,
/// as wide at each end as its share of that side, its curves' control
/// points at the middle. Each node takes its row's classes, each ribbon
/// the links'. Links that make a cycle or name no row draw nothing; with
/// the plot's appear everything clips from the leading edge, and a
/// background shows inside the ribbon.
#[test]
fn base_plot_sankey_layout() {
    use nsh_core::{
        Color,
        canvas::{CanvasOp, GradientShape, Num, Paint, PathOp},
        geometry::point,
    };
    let (_engine, rx) = start(BASE_PLOT_SANKEY);
    // The nodes' classes come a turn after the rows.
    let mut all = until_drawn(&rx, |d| {
        d.ops
            .contains(&CanvasOp::FillStyle(Paint::Color(Color(0x0000_ffff))))
    });
    all.extend(settle(&rx));
    let clipped =
        |d: &nsh_core::canvas::Drawing| d.ops.iter().any(|op| matches!(op, CanvasOp::Clip(..)));
    let raw = plot_canvases(&all);
    let drawings = plot_drawings(&all);
    // Only the first plot and the appearing one draw: three nodes and two
    // ribbons, two nodes, a ribbon and its background.
    let (appearing, fan): (Vec<_>, Vec<_>) = drawings.iter().partition(|(_, d)| clipped(d));
    assert_eq!((fan.len(), appearing.len()), (5, 4), "{drawings:?}");
    let rect = |d: &nsh_core::canvas::Drawing| {
        d.ops.iter().find_map(|op| match op {
            CanvasOp::Path(PathOp::RoundRect(r, corners)) => Some((*r, *corners)),
            _ => None,
        })
    };
    let fill = |d: &nsh_core::canvas::Drawing| {
        d.ops.iter().find_map(|op| match op {
            CanvasOp::FillStyle(Paint::Color(c)) => Some(*c),
            _ => None,
        })
    };
    let c = Num::Const;
    // The nodes: 10 wide, a column at each end (190 = 200 - 10); the
    // source 96 tall (48 at 2 a unit: the crowded column's 104 less one
    // gap of 8, over 48), centered; its targets 72 and 24 tall, 8 apart.
    // Corners of 2; each its row's fill.
    let mut nodes: Vec<_> = fan
        .iter()
        .filter_map(|(id, d)| Some((*id, rect(d)?, fill(d))))
        .collect();
    let at = |n: &Num| match n {
        Num::Const(v) => *v,
        _ => f32::NAN,
    };
    nodes.sort_by(|a, b| {
        (at(&a.1.0[0]), at(&a.1.0[1]))
            .partial_cmp(&(at(&b.1.0[0]), at(&b.1.0[1])))
            .unwrap()
    });
    let shapes: Vec<_> = nodes.iter().map(|(_, (r, _), f)| (*r, *f)).collect();
    assert_eq!(
        shapes,
        [
            ([c(0.0), c(4.0), c(10.0), c(96.0)], Some(Color(0xff00_00ff))),
            (
                [c(190.0), c(0.0), c(10.0), c(72.0)],
                Some(Color(0x00ff_00ff))
            ),
            (
                [c(190.0), c(80.0), c(10.0), c(24.0)],
                Some(Color(0x0000_ffff))
            ),
        ]
    );
    assert_eq!(nodes[0].1.1, [c(2.0); 4]);
    // The ribbons: from the source's right edge to each target's left
    // edge, 72 and 24 wide at both ends, stacked in the source in its
    // targets' order; the links' fill.
    let mut ribbons: Vec<_> = fan
        .iter()
        .filter(|(_, d)| rect(d).is_none())
        .map(|(id, d)| (*id, path_points(&d.ops), fill(d)))
        .collect();
    ribbons.sort_by(|a, b| a.1[0].1.total_cmp(&b.1[0].1));
    assert_eq!(
        ribbons.iter().map(|r| (&r.1[..], r.2)).collect::<Vec<_>>(),
        [
            (
                &[(10.0, 4.0), (190.0, 0.0), (190.0, 72.0), (10.0, 76.0)][..],
                Some(Color(0x9999_99ff))
            ),
            (
                &[(10.0, 76.0), (190.0, 80.0), (190.0, 104.0), (10.0, 100.0)][..],
                Some(Color(0x9999_99ff))
            ),
        ]
    );
    // `sankeyLinkHorizontal`: the control points at the horizontal middle,
    // level with each end.
    let (_, first) = fan.iter().find(|(id, _)| *id == ribbons[0].0).unwrap();
    let cubic = first.ops.iter().find_map(|op| match op {
        CanvasOp::Path(PathOp::CubicTo(n)) => Some(*n),
        _ => None,
    });
    assert_eq!(
        cubic,
        Some([c(100.0), c(4.0), c(100.0), c(0.0), c(190.0), c(0.0)])
    );
    // A ribbon reaches past the plot by the strokes' room and half its
    // least width (1), a node by the strokes' room.
    let bleed = |id: u32| {
        raw.iter()
            .find(|(i, _)| *i == id)
            .and_then(|(_, d)| match d.ops.first() {
                Some(CanvasOp::Translate(Num::Const(x), _)) => Some(*x),
                _ => None,
            })
    };
    assert_eq!(bleed(ribbons[0].0), Some(9.0));
    assert_eq!(bleed(nodes[0].0), Some(8.0));
    // Appearing: its ribbon's background part fills the ribbon with the
    // app's gradient across its box, from the source's right edge (24, the
    // default node width) to the target's left edge.
    let gradient = appearing
        .iter()
        .find_map(|(_, d)| {
            d.ops.iter().find_map(|op| match op {
                CanvasOp::FillStyle(Paint::Gradient(g)) => Some(g.clone()),
                _ => None,
            })
        })
        .unwrap_or_else(|| panic!("a gradient: {appearing:?}"));
    assert_eq!(
        gradient.shape,
        GradientShape::Linear {
            start: point(px(24.0), px(50.0)),
            end: point(px(176.0), px(50.0)),
        }
    );
    assert_eq!(gradient.stops[0].1, Color(0xff00_00ff));
}

const BASE_PLOT_SANKEY_HOVER: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Plot, Sankey } from "nsh/base/plot";
import { Window } from "nsh/desktop";

type Stage = { name: string };

function App() {
  const hovered = signal<number | null>(null);
  return (
    <View>
      <Plot
        testID="plot"
        data={[{ name: "a" }, { name: "b" }, { name: "c" }]}
        onHoverChange={({ index }) => hovered.set(index)}
        style={{ width: 200, height: 104 }}
      >
        <Sankey
          links={[
            { source: 0, target: 1, value: 36 },
            { source: 0, target: 2, value: 12 },
          ]}
          nodeWidth={10}
          iterations={0}
          hoverDim={0.5}
          nodeLabel={(d: Stage) => d.name}
          valueLabel={(_: Stage, value: number) => `v${value}`}
          nodeLabelStyle={{ width: 30, height: 40 }}
        />
      </Plot>
      <Text>{`hover ${hovered()}`}</Text>
    </View>
  );
}

mount(() => <Window id="main"><App /></Window>);
"##;

/// A `Sankey`'s node hover, keys and labels (`gpui-component`'s
/// `SankeyChart`): the pointer over a node reports its row, and the links
/// not attached to it fade by `hoverDim` on the animator, none drawn
/// again; off the nodes, none. The keys step through the nodes. Each
/// node's label (its value over its name) is a point with no size beside
/// it: left of the first column's nodes, right of the last's, at their
/// middles, kept inside the plot's top and bottom.
#[test]
fn base_plot_sankey_hovers_its_nodes_and_labels_them() {
    use nsh_core::{
        animation::Animator,
        canvas::{CanvasOp, PathOp},
        geometry::{point, size},
        keymap::{KeyMatch, Keymap, Keystroke},
        platform::Os,
    };
    let environment = Environment {
        os: Os::MacOs,
        ..Environment::default()
    };
    let (engine, rx) = start_in(BASE_PLOT_SANKEY_HOVER, environment);
    // The labels' texts come a turn after the rows and the links.
    let mut all = until(&rx, |b| shows(b, "v12"));
    all.extend(settle(&rx));
    let id_of = |text: &str| {
        all.iter()
            .find_map(|b| text_ids(b, text))
            .unwrap_or_else(|| panic!("{text}"))
    };
    let parent = |all: &[MountBatch], id: u32| {
        all.iter()
            .flat_map(|b| b.items.iter())
            .find_map(|i| match i {
                MountItem::Insert { parent, child, .. } if *child == id => Some(*parent),
                _ => None,
            })
            .expect("a parent")
    };
    let frame = |id: u32| frame_of(&all, id).expect("laid out");
    let bounds = |x: f32, y: f32, w: f32, h: f32| {
        nsh_core::Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    };
    // Each label's value over its name, in a box of the app's 30 by 40:
    // the first column's left of its node (0) at its middle (52); the
    // last's right of theirs (200), at 36, and at 84 rather than 92, the
    // box kept inside the plot's bottom (104).
    for (name, value, at, content) in [
        ("a", "v48", (0.0, 52.0), (-30.0, -20.0)),
        ("b", "v36", (200.0, 36.0), (0.0, -20.0)),
        ("c", "v12", (200.0, 84.0), (0.0, -20.0)),
    ] {
        let lines = parent(&all, id_of(name));
        assert_eq!(parent(&all, id_of(value)), lines);
        let anchor = parent(&all, lines);
        assert_eq!(frame(anchor), bounds(at.0, at.1, 0.0, 0.0), "{name}");
        assert_eq!(
            frame(lines),
            bounds(content.0, content.1, 30.0, 40.0),
            "{name}"
        );
    }

    let plot = test_view(&all, "plot");
    let hover = |x: f32, y: f32| {
        engine.control().dispatch_event(
            plot,
            EventKind::MouseMove,
            EventPayload::Mouse(nsh_core::MouseEvent::new(
                point(px(x), px(y)),
                point(px(x), px(y)),
                Default::default(),
                None,
            )),
        )
    };
    // The ribbons, by where they start: to `b`, then to `c`.
    let mut ribbons: Vec<_> = plot_drawings(&all)
        .into_iter()
        .filter(|(_, d)| {
            d.ops
                .iter()
                .any(|op| matches!(op, CanvasOp::Path(PathOp::CubicTo(_))))
        })
        .map(|(id, d)| (id, path_points(&d.ops)[0].1))
        .collect();
    ribbons.sort_by(|a, b| a.1.total_cmp(&b.1));
    let [(to_b, _), (to_c, _)] = ribbons[..] else {
        panic!("two ribbons: {ribbons:?}")
    };
    let opacity = |all: &[MountBatch], view: u32| {
        let mut animator = Animator::default();
        for item in all.iter().flat_map(|b| b.items.iter()) {
            animator.apply(item);
        }
        let mut out = f32::NAN;
        animator.write(
            |id| (id == view).then_some(id),
            |_, values, _| out = values.opacity.unwrap_or(f32::NAN),
        );
        out
    };
    let near = |a: f32, b: f32| (a - b).abs() < 1e-5;
    assert!(near(opacity(&all, to_c), 1.0));
    // Over `a`: both its links stay.
    hover(5.0, 50.0);
    let over = until(&rx, |b| shows(b, "hover 0"));
    assert!(plot_drawings(&over).is_empty(), "nothing drawn again");
    all.extend(over);
    all.extend(settle(&rx));
    assert!(near(opacity(&all, to_b), 1.0) && near(opacity(&all, to_c), 1.0));
    // Over `b`: the link to `c` fades by half.
    hover(195.0, 30.0);
    all.extend(until(&rx, |b| shows(b, "hover 1")));
    all.extend(settle(&rx));
    assert!(near(opacity(&all, to_b), 1.0), "{}", opacity(&all, to_b));
    assert!(near(opacity(&all, to_c), 0.5), "{}", opacity(&all, to_c));
    // Over a ribbon, between the nodes: none.
    hover(100.0, 50.0);
    all.extend(until(&rx, |b| shows(b, "hover null")));
    engine.control().dispatch_event(
        plot,
        EventKind::MouseLeave,
        EventPayload::Mouse(nsh_core::MouseEvent::default()),
    );
    all.extend(settle(&rx));

    // The keys step through the nodes in the rows' order.
    let keymap = |all: &[MountBatch]| -> Option<std::sync::Arc<Keymap>> {
        all.iter()
            .flat_map(|b| b.items.iter())
            .filter_map(|i| match i {
                MountItem::Keymap(k) => Some(k.clone()),
                _ => None,
            })
            .next_back()
    };
    let press = |all: &[MountBatch], key: &str| {
        let found = keymap(all).map_or(KeyMatch::None, |k| {
            find_in_any(&k, Keystroke::parse(key, Os::MacOs).unwrap())
        });
        let KeyMatch::Fire(id) = found else {
            panic!("{key} is not bound")
        };
        engine.control().dispatch_event(
            ROOT_ID,
            EventKind::KeyCommand,
            EventPayload::Value(PayloadValue::Number(f64::from(id))),
        );
    };
    engine
        .control()
        .dispatch_event(plot, EventKind::Focus, EventPayload::None);
    all.extend(until(&rx, |b| {
        b.items.iter().any(|i| matches!(i, MountItem::Keymap(_)))
    }));
    press(&all, "right");
    all.extend(until(&rx, |b| shows(b, "hover 0")));
    press(&all, "right");
    all.extend(until(&rx, |b| shows(b, "hover 1")));
    press(&all, "end");
    all.extend(until(&rx, |b| shows(b, "hover 2")));
    all.extend(settle(&rx));
    press(&all, "escape");
    all.extend(until(&rx, |b| shows(b, "hover null")));
}

const BASE_PLOT_SANKEY_UPDATE: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Plot, Sankey } from "nsh/base/plot";

function App() {
  const late = signal(false);
  setTimeout(() => late.set(true), 50);
  const motion = { update: { duration: 200, easing: "linear" as const } };
  return (
    <View>
      {/* The same two links, reordered, 12 and 36 rather than 36 and 12. */}
      <Plot data={[{ n: 0 }, { n: 1 }, { n: 2 }]} motion={motion} style={{ width: 200, height: 104 }}>
        <Sankey
          links={
            late()
              ? [{ source: 0, target: 2, value: 36 }, { source: 0, target: 1, value: 12 }]
              : [{ source: 0, target: 1, value: 36 }, { source: 0, target: 2, value: 12 }]
          }
          nodeWidth={10}
          iterations={0}
        />
      </Plot>
      {/* A node and a link new to it. */}
      <Plot data={late() ? [{ n: 0 }, { n: 1 }, { n: 2 }] : [{ n: 0 }, { n: 1 }]} motion={motion} style={{ width: 200, height: 100 }}>
        <Sankey
          links={late() ? [{ source: 0, target: 1, value: 1 }, { source: 0, target: 2, value: 1 }] : [{ source: 0, target: 1, value: 1 }]}
          nodeWidth={10}
          iterations={0}
        />
      </Plot>
      <Text>{late() ? "late" : "early"}</Text>
    </View>
  );
}

mount(App);
"##;

/// A `Sankey` moving to new flows (`motion.update`, d3's transitions of a
/// sankey's attributes): each node and ribbon keeps its canvas (links are
/// told apart by source and target, so a reordered one is the same
/// ribbon) and every number of it moves from the old layout to the new
/// on the animator, half-way at half the time; a node new to it grows
/// from its middle, a link new to it from its least width. With reduced
/// motion the new layout shows at once.
#[test]
fn base_plot_sankey_moves_to_new_flows() {
    use nsh_core::{
        animation::{AnimationOp, Driver},
        canvas::{CanvasOp, Num, PathOp},
    };
    let updates = |b: &MountBatch| {
        b.items.iter().any(|i| {
            matches!(
                i,
                MountItem::Animation(AnimationOp::Start {
                    driver: Driver::Timing { duration_ms, .. },
                    ..
                }) if *duration_ms == 200.0
            )
        })
    };
    // On a manual clock: the first layouts are drawn before the app's 50 ms
    // timer switches the flows, however slow the machine is.
    let mut config = app_config(BASE_PLOT_SANKEY_UPDATE, Environment::default(), None, None);
    config.clock = nsh_engine::Clock::manual(std::time::SystemTime::now());
    let (tx, rx) = crossbeam_channel::unbounded();
    let engine = Engine::start(config, || ApproxTextEngine, ChannelSink(tx)).unwrap();
    let advance = |ms: u64| {
        let (done, moved) = crossbeam_channel::bounded(1);
        engine
            .control()
            .advance_clock(Duration::from_millis(ms), move || {
                let _ = done.send(());
            });
        moved.recv_timeout(Duration::from_secs(10)).unwrap();
    };
    advance(20);
    let mut all = settle(&rx);
    assert!(!all.iter().any(|b| shows(b, "late")), "not switched yet");
    advance(40);
    all.extend(until(&rx, |b| shows(b, "late")));
    advance(300);
    all.extend(settle(&rx));
    assert!(all.iter().any(updates), "the flows move over the update");
    let switched = all.iter().position(|b| shows(b, "late")).unwrap();
    let before = plot_drawings(&all[..switched]);
    let after = plot_drawings(&all[switched..]);
    // Only the second plot's new node and link are new canvases.
    let new: Vec<_> = after
        .iter()
        .filter(|(id, _)| !before.iter().any(|(b, _)| b == id))
        .collect();
    assert_eq!(new.len(), 2, "{new:?}");
    let latest = plot_drawings(&all);
    let drawing = |id: u32| &latest.iter().find(|(i, _)| *i == id).unwrap().1;
    // A number of a drawing at the update's start, half-way and end.
    let at = |id: u32, n: Num| match n {
        Num::Slot(slot) => slot_at(&all, id, slot, &[1.0, 1.1, 1.2]),
        Num::Const(c) => vec![c; 3],
    };
    let near = |got: Vec<f32>, want: [f32; 3]| {
        assert!(
            got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-3),
            "{got:?} is not {want:?}"
        )
    };
    let rect_of = |d: &nsh_core::canvas::Drawing| {
        d.ops.iter().find_map(|op| match op {
            CanvasOp::Path(PathOp::Rect(r)) => Some(*r),
            _ => None,
        })
    };
    let rect = |id: u32| rect_of(drawing(id));
    let ends = |id: u32| {
        let ops = &drawing(id).ops;
        let line = ops.iter().find_map(|op| match op {
            CanvasOp::Path(PathOp::LineTo(_, y)) => Some(*y),
            _ => None,
        });
        let last = ops.iter().rev().find_map(|op| match op {
            CanvasOp::Path(PathOp::CubicTo(n)) => Some(n[5]),
            _ => None,
        });
        (line.unwrap(), last.unwrap())
    };
    // The first plot's ribbon to `b`, by where it was: its bottom edge
    // from 72 to 24 at the target, from 76 to 28 at the source.
    let to_b = before
        .iter()
        .find(|(_, d)| {
            path_points(&d.ops) == [(10.0, 4.0), (190.0, 0.0), (190.0, 72.0), (10.0, 76.0)]
        })
        .map(|(id, _)| *id)
        .expect("the ribbon to b");
    let (t_bottom, s_bottom) = ends(to_b);
    near(at(to_b, t_bottom), [72.0, 48.0, 24.0]);
    near(at(to_b, s_bottom), [76.0, 52.0, 28.0]);
    // Its node `c`: from 80, 24 tall to 32, 72 tall.
    // (Where it was before the change: its drawing then.)
    let c = before
        .iter()
        .find(|(_, d)| rect_of(d).is_some_and(|r| r[1] == Num::Const(80.0)))
        .map(|(id, _)| *id)
        .expect("node c");
    let r = rect(c).unwrap();
    near(at(c, r[1]), [80.0, 56.0, 32.0]);
    near(at(c, r[3]), [24.0, 48.0, 72.0]);
    // The second plot's new node grows from its middle (77) to 54..100;
    // its new ribbon from a point thick (72.5) to 50 at its source's top.
    let node = new.iter().find(|(id, _)| rect(*id).is_some()).unwrap().0;
    let ribbon = new.iter().find(|(id, _)| rect(*id).is_none()).unwrap().0;
    let r = rect(node).unwrap();
    near(at(node, r[1]), [77.0, 65.5, 54.0]);
    near(at(node, r[3]), [0.0, 23.0, 46.0]);
    let start = drawing(ribbon).ops.iter().find_map(|op| match op {
        CanvasOp::Path(PathOp::MoveTo(_, y)) => Some(*y),
        _ => None,
    });
    near(at(ribbon, start.unwrap()), [72.5, 61.25, 50.0]);

    // Reduced motion: the new flows at once.
    let environment = Environment {
        reduce_motion: true,
        ..Environment::default()
    };
    let (_engine, rx) = start_in(BASE_PLOT_SANKEY_UPDATE, environment);
    let mut all = until(&rx, |b| shows(b, "late"));
    all.extend(settle(&rx));
    assert!(!all.iter().any(updates));
}

const BASE_PLOT_SANKEY_RETARGET: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Plot, Sankey } from "nsh/base/plot";

function App() {
  const step = signal(0);
  setTimeout(() => step.set(1), 50);
  setTimeout(() => step.set(2), 150);
  const flows = [
    [36, 12],
    [12, 36],
    [30, 18],
  ];
  return (
    <View>
      <Plot data={[{ n: 0 }, { n: 1 }, { n: 2 }]} motion={{ update: { duration: 1000 } }} style={{ width: 200, height: 104 }}>
        <Sankey
          links={[
            { source: 0, target: 1, value: flows[step()][0] },
            { source: 0, target: 2, value: flows[step()][1] },
          ]}
          nodeWidth={10}
          iterations={0}
        />
      </Plot>
      <Text>{`step ${step()}`}</Text>
    </View>
  );
}

mount(App);
"##;

/// New flows while a `Sankey` moves (`motion.update`): the move stops, the
/// animator is asked how far it had gone, and the next move starts from
/// the layout drawn there, not from the first move's target, as a pie's
/// does.
#[test]
fn base_plot_sankey_moves_on_from_where_it_is_drawn() {
    use nsh_core::{
        animation::{AnimationOp, Finished},
        canvas::{CanvasOp, Num, PathOp},
    };
    let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
    let reads = |all: &[MountBatch]| -> Vec<u32> {
        all.iter()
            .flat_map(|b| b.items.iter())
            .filter_map(|i| match i {
                MountItem::Animation(AnimationOp::Read { request, .. }) => Some(*request),
                _ => None,
            })
            .collect()
    };
    let (engine, rx) = start(BASE_PLOT_SANKEY_RETARGET);
    let mut all = until(&rx, |b| shows(b, "step 2"));
    if reads(&all).is_empty() {
        all.extend(until(&rx, |b| {
            b.items
                .iter()
                .any(|i| matches!(i, MountItem::Animation(AnimationOp::Read { .. })))
        }));
    }
    // One move, and it asks where it is.
    let asked = reads(&all);
    assert_eq!(asked.len(), 1, "{asked:?}");
    // Halfway, as the platform answers: node `c` drawn from 80, 24 tall
    // halfway to 32, 72 tall, so at 56, 48 tall.
    engine.control().animations_finished(
        asked
            .iter()
            .map(|&request| Finished {
                animation: request,
                finished: true,
                value: Some(0.5),
            })
            .collect(),
    );
    let answered = all.len();
    all.extend(settle(&rx));
    // From there, not from the first move's target (32, 72 tall), to the
    // last flows' 68, 36 tall.
    let c = plot_drawings(&all[answered..])
        .into_iter()
        .find_map(|(id, d)| {
            d.ops.iter().find_map(|op| match op {
                CanvasOp::Path(PathOp::Rect([_, Num::Slot(y), _, Num::Slot(h)])) => {
                    Some((id, *y, *h))
                }
                _ => None,
            })
        });
    let Some((c, y, h)) = c else {
        panic!("node c, moving: {:?}", plot_drawings(&all[answered..]))
    };
    let ys = slot_at(&all, c, y, &[1.0, 3.0]);
    assert!(near(ys[0], 56.0) && near(ys[1], 68.0), "{ys:?}");
    let hs = slot_at(&all, c, h, &[1.0, 3.0]);
    assert!(near(hs[0], 48.0) && near(hs[1], 36.0), "{hs:?}");
}

const BASE_PLOT_ARC_TWEEN: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Arc, Pie, Plot } from "nsh/base/plot";

function App() {
  const late = signal(false);
  setTimeout(() => late.set(true), 50);
  return (
    <View>
      <Plot
        testID="plot"
        data={late() ? [{ v: 1 }, { v: 1 }] : [{ v: 1 }, { v: 3 }]}
        y="v"
        motion={{ update: { duration: 250 } }}
        style={{ width: 100, height: 100 }}
      >
        <Arc endAngle={late() ? Math.PI : Math.PI / 2} innerRadius={30} outerRadius={50} cornerRadius={10} />
        <Pie innerRadius={10} outerRadius={20} />
      </Plot>
      <Text>{late() ? "late" : "early"}</Text>
    </View>
  );
}

mount(App);
"##;

/// The end of the rim (the first arc of its radius `rim`) of each plot
/// drawing that has one: a constant, or the slot the animator moves.
fn rim_ends(batches: &[MountBatch], rim: f32) -> Vec<(u32, nsh_core::canvas::Num)> {
    use nsh_core::canvas::{CanvasOp, Num, PathOp};
    plot_drawings(batches)
        .iter()
        .filter_map(|(id, d)| {
            d.ops.iter().find_map(|op| match op {
                CanvasOp::Path(PathOp::Arc {
                    x: Num::Const(50.0),
                    radius: Num::Const(r),
                    end,
                    ..
                }) if *r == rim => Some((*id, *end)),
                _ => None,
            })
        })
        .collect()
}

/// The value of slot `slot` of view `view`'s drawing at each of `times`
/// (seconds; the animations start at the first), with every animation of
/// `all`.
fn slot_at(all: &[MountBatch], view: u32, slot: u16, times: &[f64]) -> Vec<f32> {
    use nsh_core::animation::{AnimationValue, Animator};
    let mut animator = Animator::default();
    for item in all.iter().flat_map(|b| b.items.iter()) {
        animator.apply(item);
    }
    times
        .iter()
        .map(|&t| {
            animator.tick(t);
            let mut out = f32::NAN;
            animator.write(
                |id| (id == view).then_some(id),
                |_, _, args| {
                    if let Some((_, AnimationValue::Number(n))) = args.iter().find(|a| a.0 == slot)
                    {
                        out = *n;
                    }
                },
            );
            out
        })
        .collect()
}

/// An arc's and a pie's angles changing (`motion.update`, d3's
/// `arcTween`): the angles move, not the outline, from the old ones to the
/// new over the update's timing, the arc's round corners with them; a
/// pie's slices move to their new shares. With reduced motion the new
/// angles show at once.
#[test]
fn base_plot_arc_and_pie_angles_move_with_the_update_motion() {
    use std::f32::consts::FRAC_PI_2;

    use nsh_core::{
        animation::{AnimationOp, Driver},
        canvas::Num,
    };
    let updates = |b: &MountBatch| {
        b.items.iter().any(|i| {
            matches!(
                i,
                MountItem::Animation(AnimationOp::Start {
                    driver: Driver::Timing { duration_ms, .. },
                    ..
                }) if *duration_ms == 250.0
            )
        })
    };
    let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
    // The rounded arc's rim ends `a` before its end: from a quarter to a
    // half from 12 o'clock (0 and `PI / 2` on the canvas, less `a`).
    let a = (10.0f32 / 40.0).asin();

    let (_engine, rx) = start(BASE_PLOT_ARC_TWEEN);
    let mut all = until(&rx, |b| shows(b, "late"));
    all.extend(settle(&rx));
    assert!(all.iter().any(updates), "the angles move over the update");
    let switched = all.iter().position(|b| shows(b, "late")).unwrap();
    let arc = rim_ends(&all[switched..], 40.0 + 10.0);
    let [(arc, Num::Slot(end))] = arc[..] else {
        panic!("the arc's rim, its end animated: {arc:?}")
    };
    let ends = slot_at(&all, arc, end, &[1.0, 1.125, 1.3]);
    assert!(near(ends[0], -a), "{ends:?}");
    assert!(
        ends[1] > -a + 0.1 && ends[1] < FRAC_PI_2 - a - 0.1,
        "{ends:?}"
    );
    assert!(near(ends[2], FRAC_PI_2 - a), "{ends:?}");
    // The pie's first slice: from a quarter (its rim ending at 3 o'clock,
    // the canvas's 0) to a half (6 o'clock).
    let slices = rim_ends(&all[switched..], 20.0);
    let (first, Num::Slot(end)) = slices[0] else {
        panic!("the first slice's rim, its end animated: {slices:?}")
    };
    let ends = slot_at(&all, first, end, &[1.0, 1.3]);
    assert!(near(ends[0], 0.0) && near(ends[1], FRAC_PI_2), "{ends:?}");

    // Reduced motion: the new angles at once.
    let environment = Environment {
        reduce_motion: true,
        ..Environment::default()
    };
    let (_engine, rx) = start_in(BASE_PLOT_ARC_TWEEN, environment);
    let mut all = until(&rx, |b| shows(b, "late"));
    all.extend(settle(&rx));
    assert!(!all.iter().any(updates));
    let arc = rim_ends(&all, 50.0);
    assert!(
        matches!(arc[..], [(_, Num::Const(end))] if near(end, FRAC_PI_2 - a)),
        "{arc:?}"
    );
    let slices = rim_ends(&all, 20.0);
    assert!(
        matches!(slices[0], (_, Num::Const(end)) if near(end, FRAC_PI_2)),
        "{slices:?}"
    );
    // The second slice ends at 12 o'clock again.
    assert!(
        matches!(slices[1], (_, Num::Const(end)) if near(end, 3.0 * FRAC_PI_2)),
        "{slices:?}"
    );
}

const BASE_PLOT_RADAR: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Plot, RadialGrid, RadialLine } from "nsh/base/plot";

type Row = { a: number; b: number };

function App() {
  const hovered = signal<number | null>(null);
  const more = signal(false);
  const rows = (): Row[] => [
    { a: 10, b: 5 },
    { a: more() ? 10 : 5, b: 10 },
    { a: 10, b: 5 },
    { a: 0, b: 10 },
  ];
  return (
    <View>
      <Plot
        testID="plot"
        data={rows()}
        yScale={{ type: "linear", domain: [0, 10] }}
        motion={{ update: { duration: 250 } }}
        onHoverChange={({ index }) => hovered.set(index)}
        style={{ width: 200, height: 100 }}
      >
        <RadialGrid rings={[5, 10]} spokes class="stroke-[#00ff00]" />
        <RadialLine radius="a" closed class="fill-[#ff000080] stroke-[#ff0000]" />
        <RadialLine radius="b" innerRadius={10} outerRadius="80%" curve="natural" hoverDotClass="size-2" />
      </Plot>
      <Text>{`hover ${hovered()}`}</Text>
      <View testID="more" onPress={() => more.set(true)} style={{ height: 20 }} />
    </View>
  );
}

mount(App);
"##;

/// The ops of a radial line's drawing from its stroke on: its line, after
/// its area.
fn line_ops(ops: &[nsh_core::canvas::CanvasOp]) -> &[nsh_core::canvas::CanvasOp] {
    use nsh_core::canvas::CanvasOp;
    let at = ops
        .iter()
        .position(|op| matches!(op, CanvasOp::StrokeStyle(_)))
        .expect("a stroke");
    &ops[at..]
}

/// `nsh/base/plot`'s `RadialLine` and `RadialGrid` (`gpui-base`'s
/// `RadialLine`, d3's `lineRadial` / `areaRadial`), a radar: the rows
/// evenly round the turn from 12 o'clock, each as far out as the y scale
/// puts its value between the radii (the center to the largest circle
/// the plot holds by default); `closed` back to the first point, its area
/// filled; a smooth open line from an inner radius; the grid's polygon
/// rings at values of the y scale and a spoke per row. The pointer finds
/// the row nearest by angle within a line's outer radius, the line's
/// hover dot on that row's point, and new values move the points over
/// `motion.update`.
#[test]
fn base_plot_radial_line_draws_a_radar_and_follows_the_pointer_by_angle() {
    use nsh_core::{
        Color,
        animation::Animator,
        canvas::{CanvasOp, Num, Paint, PathOp},
        geometry::point,
    };
    let near = |got: &[(f32, f32)], want: &[(f32, f32)]| {
        assert!(
            got.len() == want.len()
                && got
                    .iter()
                    .zip(want)
                    .all(|(a, b)| (a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3),
            "{got:?} is not {want:?}"
        )
    };
    let (engine, rx) = start(BASE_PLOT_RADAR);
    let mut all = until_drawn(&rx, |d| {
        d.ops
            .iter()
            .filter(|op| matches!(op, CanvasOp::Path(PathOp::CubicTo(_))))
            .count()
            >= 3
    });
    all.extend(settle(&rx));
    assert_eq!(plot_bleeds(&all), [8.0; 3]);
    // The marks by their paint: the grid's green stroke, the closed
    // line's red fill, and the smooth line.
    let latest = plot_drawings(&all);
    let paints = |d: &nsh_core::canvas::Drawing, op: &CanvasOp| d.ops.contains(op);
    let green = CanvasOp::StrokeStyle(Paint::Color(Color(0x00ff_00ff)));
    let red = CanvasOp::FillStyle(Paint::Color(Color(0xff00_0080)));
    let pick = |keep: &dyn Fn(&nsh_core::canvas::Drawing) -> bool| {
        latest.iter().filter(|(_, d)| keep(d)).collect::<Vec<_>>()
    };
    let grids = pick(&|d| paints(d, &green));
    let closed = pick(&|d| paints(d, &red));
    let smooth = pick(&|d| !paints(d, &green) && !paints(d, &red));
    let ([(_, grid)], [(a_id, a)], [(_, b)]) = (&grids[..], &closed[..], &smooth[..]) else {
        panic!("a grid and two lines: {latest:?}")
    };
    // The grid: rings at 5 and 10 of 0 to 10 (25 and 50 out from the
    // center, 100 by 50), squares through the four rows' angles, and a
    // spoke out from the center at each.
    assert_eq!(
        grid.ops[0],
        CanvasOp::StrokeStyle(Paint::Color(Color(0x00ff_00ff)))
    );
    let rings = path_points(&grid.ops);
    near(
        &rings[..8],
        &[
            (100.0, 25.0),
            (125.0, 50.0),
            (100.0, 75.0),
            (75.0, 50.0),
            (100.0, 0.0),
            (150.0, 50.0),
            (100.0, 100.0),
            (50.0, 50.0),
        ],
    );
    near(&rings[8..10], &[(100.0, 50.0), (100.0, 0.0)]);
    assert_eq!(rings.len(), 16);
    // The closed line: its fill, then its stroke from 12 o'clock round
    // (10, 5, 10 and 0 of 0 to 10) and back to its first point.
    assert_eq!(
        a.ops[0],
        CanvasOp::FillStyle(Paint::Color(Color(0xff00_0080)))
    );
    let line = line_ops(&a.ops);
    assert_eq!(
        line[0],
        CanvasOp::StrokeStyle(Paint::Color(Color(0xff00_00ff)))
    );
    near(
        &path_points(line),
        &[
            (100.0, 0.0),
            (125.0, 50.0),
            (100.0, 100.0),
            (100.0, 50.0),
            (100.0, 0.0),
        ],
    );
    assert!(line.contains(&CanvasOp::Path(PathOp::Close)));
    assert!(
        a.ops
            .contains(&CanvasOp::Fill(None, nsh_core::canvas::FillRule::NonZero))
    );
    // The smooth one: from 10 out (5 of 0 to 10 at 25) to 40 (80% of 50),
    // a cubic to each next row, open.
    let line = line_ops(&b.ops);
    near(
        &path_points(line),
        &[(100.0, 25.0), (140.0, 50.0), (100.0, 75.0), (60.0, 50.0)],
    );
    assert!(!line.contains(&CanvasOp::Path(PathOp::Close)));

    let plot = test_view(&all, "plot");
    let hover = |x: f32, y: f32| {
        engine.control().dispatch_event(
            plot,
            EventKind::MouseMove,
            EventPayload::Mouse(nsh_core::MouseEvent::new(
                point(px(x), px(y)),
                point(px(x), px(y)),
                Default::default(),
                None,
            )),
        )
    };
    // Where the animator puts the views it moves: their bound translations
    // (a hover dot's come after the half-size ones that center it, so
    // they are its transform list's third and fourth entries).
    let moved = |all: &[MountBatch]| {
        let mut animator = Animator::default();
        for item in all.iter().flat_map(|b| b.items.iter()) {
            animator.apply(item);
        }
        let mut out = Vec::new();
        animator.write(Some, |_, values, _| {
            if let [x, y] = values
                .transform
                .iter()
                .flatten()
                .copied()
                .collect::<Vec<_>>()[..]
            {
                out.push((x, y));
            }
        });
        out
    };
    // Near 12 o'clock, past the smooth line's outer radius but within the
    // closed one's: the first row.
    hover(110.0, 10.0);
    all.extend(until(&rx, |b| shows(b, "hover 0")));
    // Near 3 o'clock: the second row, the smooth line's hover dot on its
    // point there.
    hover(140.0, 55.0);
    all.extend(until(&rx, |b| shows(b, "hover 1")));
    all.extend(settle(&rx));
    let dots = moved(&all);
    assert!(
        dots.iter()
            .any(|(x, y)| (x - 140.0).abs() < 1e-3 && (y - 50.0).abs() < 1e-3),
        "{dots:?}"
    );
    // Below 9 o'clock, nearer it than 6: the last row.
    hover(70.0, 60.0);
    all.extend(until(&rx, |b| shows(b, "hover 3")));
    // Outside every line's outer radius: none.
    hover(195.0, 5.0);
    all.extend(until(&rx, |b| shows(b, "hover null")));

    // A new value: the closed line's second point moves from 25 out to
    // 50 at 3 o'clock over the update, on the animator.
    let more = test_view(&all, "more");
    engine
        .control()
        .dispatch_event(more, EventKind::Press, EventPayload::None);
    let redrawn = until_drawn(&rx, |d| {
        d.ops
            .iter()
            .any(|op| matches!(op, CanvasOp::Path(PathOp::LineTo(Num::Slot(_), _))))
    });
    all.extend(redrawn);
    all.extend(settle(&rx));
    let drawn = plot_drawings(&all);
    let (_, a) = drawn.iter().find(|(id, _)| id == a_id).unwrap();
    // The first point that moves: the second row's, at 3 o'clock.
    let slot = line_ops(&a.ops)
        .iter()
        .find_map(|op| match op {
            CanvasOp::Path(PathOp::LineTo(Num::Slot(x), _)) => Some(*x),
            _ => None,
        })
        .expect("the moving point");
    let xs = slot_at(&all, *a_id, slot, &[1.0, 1.125, 1.3]);
    assert!((xs[0] - 125.0).abs() < 1e-3, "{xs:?}");
    assert!(xs[1] > 126.0 && xs[1] < 149.0, "{xs:?}");
    assert!((xs[2] - 150.0).abs() < 1e-3, "{xs:?}");
}

const BASE_PLOT_RADAR_APPEAR: &str = r##"import { mount, View } from "nsh";
import { Plot, RadialLine } from "nsh/base/plot";

function App() {
  return (
    <View>
      <Plot
        data={[{ v: 2 }, { v: 1 }, { v: 2 }]}
        y="v"
        appearGeneration={1}
        motion={{ appear: { duration: 300 } }}
        style={{ width: 100, height: 100 }}
      >
        <RadialLine closed />
      </Plot>
    </View>
  );
}

mount(App);
"##;

/// A radial line grows out of its inner radius as the plot appears
/// (`gpui-component`'s radar), its points animated values on the
/// platform's animator: the first, at 12 o'clock, from the center up to
/// the plot's top edge (the y domain 0 to 2, the plot's own extent).
#[test]
fn base_plot_radial_line_grows_out_as_the_plot_appears() {
    use nsh_core::canvas::{CanvasOp, Num, PathOp};
    let (_engine, rx) = start(BASE_PLOT_RADAR_APPEAR);
    let mut all = until_drawn(&rx, |d| {
        d.ops
            .iter()
            .any(|op| matches!(op, CanvasOp::Path(PathOp::MoveTo(_, Num::Slot(_)))))
    });
    all.extend(settle(&rx));
    let drawn = plot_drawings(&all);
    let (id, line) = &drawn[0];
    let slot = line_ops(&line.ops)
        .iter()
        .find_map(|op| match op {
            CanvasOp::Path(PathOp::MoveTo(Num::Const(x), Num::Slot(y))) if *x == 50.0 => Some(*y),
            _ => None,
        })
        .expect("its first point, moving up");
    let ys = slot_at(&all, *id, slot, &[1.0, 1.15, 1.3]);
    assert!((ys[0] - 50.0).abs() < 1e-3, "{ys:?}");
    assert!(ys[1] > 1.0 && ys[1] < 49.0, "{ys:?}");
    assert!(ys[2].abs() < 1e-3, "{ys:?}");
}

const BASE_PLOT_ARC_RETARGET: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Arc, Pie, Plot } from "nsh/base/plot";

function App() {
  const step = signal(0);
  setTimeout(() => step.set(1), 50);
  setTimeout(() => step.set(2), 150);
  const ends = [Math.PI / 2, Math.PI, 1.5 * Math.PI];
  const rows = [
    [{ v: 1 }, { v: 3 }],
    [{ v: 1 }, { v: 1 }],
    [{ v: 3 }, { v: 1 }],
  ];
  return (
    <View>
      <Plot
        testID="plot"
        data={rows[step()]}
        y="v"
        motion={{ update: { duration: 1000 } }}
        style={{ width: 100, height: 100 }}
      >
        <Arc endAngle={ends[step()]} innerRadius={30} outerRadius={50} />
        <Pie innerRadius={10} outerRadius={20} />
      </Plot>
      <Text>{`step ${step()}`}</Text>
    </View>
  );
}

mount(App);
"##;

/// The angles changing again while they move (`motion.update`): the move
/// stops, the animator is asked how far it had gone, and the next move
/// starts from the angles drawn there, not from the first move's target;
/// the arc's and the pie's alike.
#[test]
fn base_plot_arc_and_pie_move_on_from_the_angles_drawn() {
    use std::f32::consts::{FRAC_PI_4, PI};

    use nsh_core::{
        animation::{AnimationOp, Finished},
        canvas::Num,
    };
    let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
    let reads = |all: &[MountBatch]| -> Vec<u32> {
        all.iter()
            .flat_map(|b| b.items.iter())
            .filter_map(|i| match i {
                MountItem::Animation(AnimationOp::Read { request, .. }) => Some(*request),
                _ => None,
            })
            .collect()
    };

    let (engine, rx) = start(BASE_PLOT_ARC_RETARGET);
    let mut all = until(&rx, |b| shows(b, "step 2"));
    if reads(&all).len() < 2 {
        all.extend(until(&rx, |b| {
            b.items
                .iter()
                .any(|i| matches!(i, MountItem::Animation(AnimationOp::Read { .. })))
        }));
    }
    // The arc's move and the pie's: each asks where it is.
    let asked = reads(&all);
    assert_eq!(asked.len(), 2, "{asked:?}");
    // Halfway, as the platform answers: the first moves draw a quarter
    // turn and a half (3 o'clock to 6 o'clock) three quarters round.
    engine.control().animations_finished(
        asked
            .iter()
            .map(|&request| Finished {
                animation: request,
                finished: true,
                value: Some(0.5),
            })
            .collect(),
    );
    let answered = all.len();
    all.extend(settle(&rx));
    // From there (the canvas's `PI / 4`, 12 o'clock its `-PI / 2`), not
    // from the first move's target (its `PI / 2`), to three quarters.
    let arc = rim_ends(&all[answered..], 50.0);
    let [(arc, Num::Slot(end))] = arc[..] else {
        panic!("the arc's rim, its end animated: {arc:?}")
    };
    let ends = slot_at(&all, arc, end, &[1.0, 3.0]);
    assert!(near(ends[0], FRAC_PI_4) && near(ends[1], PI), "{ends:?}");
    let slices = rim_ends(&all[answered..], 20.0);
    let (first, Num::Slot(end)) = slices[0] else {
        panic!("the first slice's rim, its end animated: {slices:?}")
    };
    let ends = slot_at(&all, first, end, &[1.0, 3.0]);
    assert!(near(ends[0], FRAC_PI_4) && near(ends[1], PI), "{ends:?}");
}

const BASE_PLOT_PIE_LABELS: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Pie, Plot } from "nsh/base/plot";

type Row = { v: number; n: string };

function App() {
  const late = signal(false);
  const rows = (): Row[] =>
    late()
      ? [{ v: 1, n: "a" }, { v: 1, n: "b" }, { v: 0, n: "c" }]
      : [{ v: 1, n: "a" }, { v: 3, n: "b" }, { v: 0, n: "c" }];
  return (
    <View>
      <Plot data={rows()} y="v" motion={{ update: { duration: 250 } }} style={{ width: 100, height: 100 }}>
        <Pie
          outerRadius={40}
          label={(d: Row) => d.n}
          labelGap={10}
          labelClass="h-[10px] w-[20px]"
          labelLineClass={(_: Row, i: number) => (i === 0 ? "stroke-[#ff0000]" : "stroke-[#0000ff]")}
        />
      </Plot>
      <Plot data={[{ v: 1 }, { v: 3 }]} y="v" style={{ width: 100, height: 100 }}>
        <Pie outerRadius={40} label="v" hoverLift={6} labelLineStyle={{ stroke: "#00ff00" }} />
      </Plot>
      <Text onPress={() => late.set(true)}>{late() ? "late" : "early"}</Text>
    </View>
  );
}

mount(App);
"##;

/// A pie's labels (`gpui-component`'s `PieChart::label`): a text per
/// slice whose text is not empty, outside the ring toward the slice's
/// middle, `labelGap` past the rim, then across to that radius on the
/// slice's side, the text after the line's end on the right half and
/// before it on the left; the leader line, the app's `labelLine` part,
/// from the rim to there, each in its own classes. The lines lift with
/// their slices (`hoverLift`) and move with them over `motion.update`.
#[test]
fn base_plot_pie_labels_sit_outside_the_ring_with_leader_lines() {
    use std::f32::consts::FRAC_1_SQRT_2;

    use nsh_core::{
        Color,
        canvas::{CanvasOp, Num, Paint, PathOp},
    };
    let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
    // The leader lines of the plots' drawings: the view and the drawing
    // of the one stroked in `color`.
    let line = |all: &[MountBatch], color: u32| {
        plot_drawings(all)
            .into_iter()
            .find(|(_, d)| {
                drawn_arcs(&d.ops).is_empty()
                    && d.ops
                        .contains(&CanvasOp::StrokeStyle(Paint::Color(Color(color))))
            })
            .unwrap_or_else(|| panic!("a line stroked in {color:#x}"))
    };
    let starts = |d: &nsh_core::canvas::Drawing| {
        d.ops.iter().find_map(|op| match op {
            CanvasOp::Path(PathOp::MoveTo(x, y)) => Some((*x, *y)),
            _ => None,
        })
    };

    let (engine, rx) = start(BASE_PLOT_PIE_LABELS);
    // The values change once the first ones are drawn: a timer in the app
    // comes due before that on a busy machine.
    let mut all = until_drawn(&rx, |d| {
        d.ops
            .contains(&CanvasOp::StrokeStyle(Paint::Color(Color(0xff00_00ff))))
    });
    all.extend(settle(&rx));
    let change = all
        .iter()
        .flat_map(|b| &b.items)
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the text to press");
    engine
        .control()
        .dispatch_event(change, EventKind::Press, EventPayload::None);
    let late = all.len();
    all.extend(until(&rx, |b| shows(b, "late")));
    all.extend(settle(&rx));
    let before = &all[..late];
    // Slice `a`, 12 to 3 o'clock: its middle up and right, the rim 40 out,
    // the elbow 50, then across to 50 right of the center. Slice `b`, the
    // rest: down and left, across to 50 left of it.
    let (r, e) = (40.0 * FRAC_1_SQRT_2, 50.0 * FRAC_1_SQRT_2);
    let same = |got: Vec<(f32, f32)>, want: [(f32, f32); 3]| {
        got.len() == 3
            && got
                .iter()
                .zip(want)
                .all(|(g, w)| near(g.0, w.0) && near(g.1, w.1))
    };
    let (_, a) = line(before, 0xff00_00ff);
    let got = path_points(&a.ops);
    assert!(
        same(
            got.clone(),
            [
                (50.0 + r, 50.0 - r),
                (50.0 + e, 50.0 - e),
                (100.0, 50.0 - e)
            ]
        ),
        "{got:?}"
    );
    let (_, b) = line(before, 0x0000_ffff);
    let got = path_points(&b.ops);
    assert!(
        same(
            got.clone(),
            [(50.0 - r, 50.0 + r), (50.0 - e, 50.0 + e), (0.0, 50.0 + e)]
        ),
        "{got:?}"
    );
    // The texts at the lines' ends, centered on them: after the end on the
    // right, before it on the left. Row `c` has no slice, so no label.
    let parent_of = |child: u32| {
        all.iter()
            .flat_map(|b| b.items.iter())
            .find_map(|i| match i {
                MountItem::Insert {
                    parent, child: c, ..
                } if *c == child => Some(*parent),
                _ => None,
            })
            .unwrap()
    };
    // Each view's last frame in `batches`.
    let frame_in = |batches: &[MountBatch], id: u32| {
        let f = frame_of(batches, id).expect("a frame");
        (f.origin.x.0, f.origin.y.0, f.size.width.0, f.size.height.0)
    };
    // Before the values change: after it, the labels rest at the new
    // places.
    let frame = |id: u32| frame_in(before, id);
    let label = |text: &str| all.iter().find_map(|b| text_ids(b, text)).expect(text);
    // Layout rounds frames to whole points.
    let close = |(x, y, w, h): (f32, f32, f32, f32), want: (f32, f32, f32, f32)| {
        (x - want.0).abs() <= 0.5
            && (y - want.1).abs() <= 0.5
            && (w - want.2).abs() <= 0.5
            && (h - want.3).abs() <= 0.5
    };
    let (a, b) = (label("a"), label("b"));
    assert!(
        close(frame(parent_of(a)), (100.0, 50.0 - e, 0.0, 0.0)),
        "{:?}",
        frame(parent_of(a))
    );
    assert!(close(frame(a), (0.0, -5.0, 20.0, 10.0)), "{:?}", frame(a));
    assert!(
        close(frame(parent_of(b)), (0.0, 50.0 + e, 0.0, 0.0)),
        "{:?}",
        frame(parent_of(b))
    );
    assert!(close(frame(b), (-20.0, -5.0, 20.0, 10.0)), "{:?}", frame(b));
    // Once `a` is half the pie, its label rests at 3 o'clock (the animator
    // moving it there from where it was).
    let rest = frame_in(&all, parent_of(a));
    assert!(close(rest, (100.0, 50.0, 0.0, 0.0)), "{rest:?}");
    assert!(!all.iter().any(|b| shows(b, "c")));

    // With `hoverLift`, the line moves out with its slice: the animator
    // places it, at rest where it is without one.
    let (lifted, l) = line(&all, 0x00ff_00ff);
    let Some((Num::Slot(x), Num::Slot(y))) = starts(&l) else {
        panic!("the lifted line's start animated: {:?}", l.ops)
    };
    let at = [
        slot_at(&all, lifted, x, &[1.0])[0],
        slot_at(&all, lifted, y, &[1.0])[0],
    ];
    assert!(near(at[0], 50.0 + r) && near(at[1], 50.0 - r), "{at:?}");

    // The values change (`motion.update`): slice `a` grows to half the
    // pie, its line moving with it to 3 o'clock.
    let (moved, a) = line(&all[late..], 0xff00_00ff);
    let Some((Num::Slot(x), _)) = starts(&a) else {
        panic!("the line's start animated: {:?}", a.ops)
    };
    let xs = slot_at(&all, moved, x, &[1.0, 1.3]);
    assert!(near(xs[0], 50.0 + r) && near(xs[1], 90.0), "{xs:?}");
}

const BASE_PLOT_BARS: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Bar, Plot } from "nsh/base/plot";

type Row = { m: string; a: number; b: number; c: number | null };

function App() {
  const hovered = signal<number | null>(null);
  const rows: Row[] = [
    { m: "Jan", a: 10, b: 20, c: 5 },
    { m: "Feb", a: 30, b: 10, c: null },
    { m: "Mar", a: -10, b: 0, c: 15 },
  ];
  return (
    <View>
      <Plot
        testID="bars"
        data={rows}
        xScale={{ type: "band", paddingInner: 0.25, paddingOuter: 0.125 }}
        yScale={{ type: "linear", domain: [-20, 60] }}
        crossLineClass="w-full bg-[#eeeeee]"
        onHoverChange={({ index }) => hovered.set(index)}
        style={{ width: 300, height: 80 }}
      >
        <Bar value="a" class="fill-[#ff0000]" cornerRadii={{ topLeft: 2, topRight: 2 }} inactiveOpacity={0.4} label="a" />
        <Bar value="b" stack="s" class="fill-[#00ff00]" />
        <Bar value="c" stack="s" label={(d: Row) => `${d.c}%`} />
      </Plot>
      {/* Bars across: bands down the y axis, values along x. */}
      <Plot data={rows} yScale={{ type: "band" }} style={{ width: 100, height: 60 }}>
        <Bar value="b" />
      </Plot>
      <Text>{`hover ${hovered()}`}</Text>
    </View>
  );
}

mount(App);
"##;

/// The rectangles a drawing fills (its `rect` and `roundRect` subpaths
/// with constant numbers).
fn bar_rects(ops: &[nsh_core::canvas::CanvasOp]) -> Vec<[f32; 4]> {
    use nsh_core::canvas::{CanvasOp, Num, PathOp};
    ops.iter()
        .filter_map(|op| match op {
            CanvasOp::Path(PathOp::Rect(r) | PathOp::RoundRect(r, _)) => match r {
                [Num::Const(x), Num::Const(y), Num::Const(w), Num::Const(h)] => {
                    Some([*x, *y, *w, *h])
                }
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// `nsh/base/plot`'s `Bar` (`gpui-base`'s `Bar` on a `ScaleBand`, its
/// `Stack`): a bar per row in the row's band, bars outside a stack side by
/// side, a stack's bars piled from its base (a missing value adding
/// nothing), negatives growing down, the app's corners and paint; bars
/// across on a band y scale; a label at each bar's end, from a field or
/// the app's function; the hover finds the band under the pointer, the
/// cross line as wide as the band, and draws no bar again.
#[test]
fn base_plot_bars_stand_in_bands_and_stack() {
    use nsh_core::{
        Color,
        canvas::{CanvasOp, Num, Paint, PathOp},
    };
    let (engine, rx) = start(BASE_PLOT_BARS);
    let mut all = until_drawn(&rx, |d| {
        bar_rects(&d.ops).contains(&[0.0, 20.0, 50.0, 20.0])
    });
    // The labels' function answers a turn later.
    all.extend(settle(&rx));
    assert_eq!(plot_bleeds(&all), [8.0; 4]);
    let marks = plot_drawings(&all);
    let [(_, a), (_, b), (_, c), (_, across)] = &marks[..] else {
        panic!("four bars: {marks:?}")
    };
    // Three bands of 75, 100 apart (`paddingInner` 0.25 of a step, half
    // that at each end), two places of 37.5 in each: `a`, and the stack
    // `s`. The y scale: 60 - value.
    assert_eq!(
        a.ops[0],
        CanvasOp::FillStyle(Paint::Color(Color(0xff00_00ff)))
    );
    assert_eq!(
        bar_rects(&a.ops),
        [
            [12.5, 50.0, 37.5, 10.0],
            [112.5, 30.0, 37.5, 30.0],
            [212.5, 60.0, 37.5, 10.0]
        ]
    );
    // Its corners, top left and top right; it fades with the hover.
    let (two, none) = (Num::Const(2.0), Num::Const(0.0));
    assert!(a.ops.contains(&CanvasOp::Path(PathOp::RoundRect(
        [
            Num::Const(12.5),
            Num::Const(50.0),
            Num::Const(37.5),
            Num::Const(10.0)
        ],
        [two, two, none, none]
    ))));
    assert!(
        a.ops
            .iter()
            .any(|op| matches!(op, CanvasOp::GlobalAlpha(Num::Slot(_))))
    );
    // The stack: `b` from 0, `c` from where `b` ends; no bar where a value
    // is 0 or missing. Square corners: plain rectangles.
    assert_eq!(
        bar_rects(&b.ops),
        [[50.0, 40.0, 37.5, 20.0], [150.0, 50.0, 37.5, 10.0]]
    );
    assert!(b.ops.iter().all(|op| !matches!(
        op,
        CanvasOp::GlobalAlpha(_) | CanvasOp::Path(PathOp::RoundRect(..))
    )));
    assert_eq!(
        bar_rects(&c.ops),
        [[50.0, 35.0, 37.5, 5.0], [250.0, 45.0, 37.5, 15.0]]
    );
    // Across: bands of 20 down the plot, values along x (0 to 20 over 100).
    assert_eq!(
        bar_rects(&across.ops),
        [[0.0, 0.0, 100.0, 20.0], [0.0, 20.0, 50.0, 20.0]]
    );

    // The labels: at each bar's end, centered on the bar; above an upright
    // bar, below one growing down.
    let parent_of = |all: &[MountBatch], child: u32| {
        all.iter()
            .flat_map(|b| b.items.iter())
            .find_map(|i| match i {
                MountItem::Insert {
                    parent, child: c, ..
                } if *c == child => Some(*parent),
                _ => None,
            })
            .unwrap()
    };
    let frame_of = |all: &[MountBatch], id: u32| {
        all.iter()
            .flat_map(|b| b.items.iter())
            .filter_map(|i| match i {
                MountItem::Frame { id: f, frame } if *f == id => Some(*frame),
                _ => None,
            })
            .next_back()
            .unwrap()
    };
    let label_at = |text: &str| {
        let id = all.iter().find_map(|b| text_ids(b, text)).expect(text);
        let f = frame_of(&all, parent_of(&all, id));
        (f.origin.x.0, f.origin.y.0)
    };
    // Layout rounds frames to whole points.
    let near = |text: &str, (x, y): (f32, f32)| {
        let (lx, ly) = label_at(text);
        assert!(
            (lx - x).abs() <= 0.5 && (ly - y).abs() <= 0.5,
            "{text} at ({lx}, {ly}), not ({x}, {y})"
        );
    };
    near("10", (31.25, 50.0));
    near("30", (131.25, 30.0));
    near("-10", (231.25, 70.0));
    near("5%", (68.75, 35.0));
    near("15%", (268.75, 45.0));
    assert!(!all.iter().any(|b| shows(b, "null%")));

    // The hover: the band under the pointer; the cross line as wide as it.
    let plot = test_view(&all, "bars");
    engine.control().dispatch_event(
        plot,
        EventKind::MouseMove,
        EventPayload::Mouse(nsh_core::MouseEvent::new(
            nsh_core::geometry::point(px(160.0), px(10.0)),
            nsh_core::geometry::point(px(160.0), px(10.0)),
            Default::default(),
            None,
        )),
    );
    let hovered = until(&rx, |b| shows(b, "hover 1"));
    assert!(plot_drawings(&hovered).is_empty());
    all.extend(hovered);
    all.extend(settle(&rx));
    let line = all
        .iter()
        .flat_map(|b| b.items.iter())
        .find_map(|i| match i {
            MountItem::ViewStyle { id, style } if style.background_color == Color(0xeeee_eeff) => {
                Some(*id)
            }
            _ => None,
        })
        .expect("the cross line");
    assert_eq!(frame_of(&all, parent_of(&all, line)).size.width.0, 75.0);
}

const BASE_PLOT_BAR_MOTION: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Bar, Plot } from "nsh/base/plot";

function App() {
  const hovered = signal<number | null>(null);
  return (
    <View>
      <Plot
        testID="plot"
        data={[{ v: 1 }, { v: 2 }, { v: 3 }]}
        y="v"
        xScale={{ type: "band" }}
        appearGeneration={1}
        motion={{ appear: { duration: 300, easing: "easeOut" }, enter: { duration: 120 }, pointer: { stiffness: 300, damping: 30 } }}
        onHoverChange={({ index }) => hovered.set(index)}
        style={{ width: 300, height: 100 }}
      >
        <Bar stagger={0.5} inactiveOpacity={0.3} label="v" />
      </Plot>
      <Text>{`hover ${hovered()}`}</Text>
    </View>
  );
}

mount(App);
"##;

/// `Bar`'s motion, natively: with the plot's appear its bars grow out of
/// their base, one after another (`stagger`, `gpui-base`'s
/// `PlotAppear::staggered`), their ends values the platform's animator
/// moves over a linear time each bar eases; the bars of other rows fade
/// with the hover, and the pointer draws no bar again. With reduced
/// motion they are whole at once.
#[test]
fn base_plot_bars_grow_and_fade_natively() {
    use nsh_core::{
        animation::{AnimationOp, Driver, Easing},
        canvas::{CanvasOp, Num, PathOp},
    };
    let grows = |d: &nsh_core::canvas::Drawing| {
        d.ops.iter().any(|op| {
            matches!(
                op,
                CanvasOp::Path(PathOp::Rect([
                    Num::Const(_),
                    Num::Slot(_),
                    Num::Const(_),
                    Num::Slot(_)
                ]))
            )
        })
    };
    let (engine, rx) = start(BASE_PLOT_BAR_MOTION);
    let mut batches = until_drawn(&rx, grows);
    batches.extend(settle(&rx));
    // The appear's time: linear over 300 ms, each bar easing its slice.
    assert!(
        batches
            .iter()
            .flat_map(|b| b.items.iter())
            .any(|i| matches!(
                i,
                MountItem::Animation(AnimationOp::Start {
                    driver: Driver::Timing {
                        to,
                        duration_ms,
                        easing: Easing::Linear,
                        ..
                    },
                    ..
                }) if *to == 1.0 && *duration_ms == 300.0
            ))
    );
    assert!(batches.iter().any(|b| shows(b, "3")));

    let plot = test_view(&batches, "plot");
    engine.control().dispatch_event(
        plot,
        EventKind::MouseMove,
        EventPayload::Mouse(nsh_core::MouseEvent::new(
            nsh_core::geometry::point(px(150.0), px(10.0)),
            nsh_core::geometry::point(px(150.0), px(10.0)),
            Default::default(),
            None,
        )),
    );
    let entered = until(&rx, |b| shows(b, "hover 1"));
    assert!(plot_drawings(&entered).is_empty());

    // Reduced motion: whole at once.
    let environment = Environment {
        reduce_motion: true,
        ..Environment::default()
    };
    let (_engine, rx) = start_in(BASE_PLOT_BAR_MOTION, environment);
    let mut batches = until(&rx, |b| shows(b, "hover null"));
    batches.extend(settle(&rx));
    let drawings = plot_drawings(&batches);
    assert!(drawings.iter().all(|(_, d)| !grows(d)));
    assert_eq!(bar_rects(&drawings[0].1.ops).len(), 3);
}

const BASE_PLOT_RANGES: &str = r##"import { mount, View } from "nsh";
import { Bar, Plot, Rule } from "nsh/base/plot";

type Candle = { o: number | null; c: number; l: number; h: number };

function App() {
  const candles: Candle[] = [
    { o: 20, c: 40, l: 10, h: 50 },
    { o: 40, c: 30, l: 25, h: 75 },
    { o: null, c: 50, l: 45, h: 55 },
  ];
  return (
    <View>
      {/* Candles: bodies from the open to the close, wicks from the low to the high. */}
      <Plot data={candles} xScale={{ type: "band" }} yScale={{ type: "linear", domain: [0, 100] }} style={{ width: 300, height: 100 }}>
        <Bar value="c" base="o" />
        <Rule value="h" base={(d: Candle) => d.l} class="stroke-[#0000ff]" inactiveOpacity={0.3} />
      </Plot>
      {/* Lollipops' stems on a point scale, from 0, which counts in the domain. */}
      <Plot data={[{ v: 10 }, { v: 30 }]} y="v" style={{ width: 100, height: 30 }}>
        <Rule />
      </Plot>
    </View>
  );
}

mount(App);
"##;

/// `Bar`'s `base` per row and `Rule`: a candle's body spans its row's open
/// to its close, a row without a base has none; a rule strokes a line per
/// row from its base (the app's function, answered a turn later) to its
/// value in the middle of the row's band, in the app's stroke, fading with
/// the hover; on a point scale at the rows' places, from 0, which counts in
/// the domain.
#[test]
fn base_plot_bars_and_rules_span_a_base_per_row() {
    use nsh_core::{
        Color,
        canvas::{CanvasOp, Num, Paint},
    };
    let (_engine, rx) = start(BASE_PLOT_RANGES);
    let mut all = until_drawn(&rx, |d| path_points(&d.ops).contains(&(250.0, 45.0)));
    all.extend(settle(&rx));
    let marks = plot_drawings(&all);
    let [(_, body), (_, wick), (_, stem)] = &marks[..] else {
        panic!("a bar and two rules: {marks:?}")
    };
    // Three bands of 100; the y scale puts a value at 100 - value.
    assert_eq!(
        bar_rects(&body.ops),
        [[0.0, 60.0, 100.0, 20.0], [100.0, 60.0, 100.0, 10.0]]
    );
    assert_eq!(
        path_points(&wick.ops),
        [
            (50.0, 90.0),
            (50.0, 50.0),
            (150.0, 75.0),
            (150.0, 25.0),
            (250.0, 55.0),
            (250.0, 45.0)
        ]
    );
    assert!(
        wick.ops
            .contains(&CanvasOp::StrokeStyle(Paint::Color(Color(0x0000_ffff))))
    );
    assert!(
        wick.ops
            .iter()
            .any(|op| matches!(op, CanvasOp::GlobalAlpha(Num::Slot(_))))
    );
    // The stems: 0 to 30 over 30 points.
    assert_eq!(
        path_points(&stem.ops),
        [(0.0, 30.0), (0.0, 20.0), (100.0, 30.0), (100.0, 0.0)]
    );
}

const BASE_PLOT_DOTS: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Dot, Plot } from "nsh/base/plot";

type Holding = { risk: number; ret: number | null; cap: number; sector: string };

function App() {
  const hovered = signal<number | null>(null);
  const rows: Holding[] = [
    { risk: 10, ret: 20, cap: 100, sector: "tech" },
    { risk: 30, ret: 40, cap: 400, sector: "energy" },
    { risk: 20, ret: null, cap: 50, sector: "tech" },
  ];
  return (
    <View>
      {/* A bubble chart: area in proportion to the cap, color by sector. */}
      <Plot
        testID="bubbles"
        data={rows}
        x="risk"
        xScale={{ type: "linear", domain: [0, 40] }}
        yScale={{ type: "linear", domain: [0, 100] }}
        colorScale={{ type: "ordinal", domain: ["tech", "energy"], range: ["#ff0000", "#00ff00"] }}
        onHoverChange={({ index }) => hovered.set(index)}
        style={{ width: 400, height: 100 }}
      >
        <Dot value="ret" r="cap" rScale={{ type: "sqrt", range: [0, 20] }} color="sector" inactiveOpacity={0.2} hoverDotClass="bg-[#0000ff]" />
      </Plot>
      <Text>{`hover ${hovered()}`}</Text>
      {/* A dot plot across a band y scale, one radius for every dot. */}
      <Plot data={[{ v: 10 }, { v: 30 }]} y="v" yScale={{ type: "band" }} xScale={{ type: "linear", domain: [0, 40] }} style={{ width: 400, height: 100 }}>
        <Dot r={5} />
      </Plot>
    </View>
  );
}

mount(App);
"##;

/// `Dot`: a dot per row at its `x` and value, a row without a value
/// skipped; radii from a field through a square root scale (area in
/// proportion), the bigger dot drawn first; fills from the plot's
/// `colorScale`; the pointer finds the dot under it or nearest within the
/// reach and the hover dot is as big as that dot; across a band y scale,
/// the dots sit in the bands' middles with their values along x.
#[test]
fn base_plot_dots_place_size_and_hover() {
    use nsh_core::{
        Color,
        canvas::{CanvasOp, Num, Paint},
    };
    let (engine, rx) = start(BASE_PLOT_DOTS);
    let mut all = until_drawn(&rx, |d| !drawn_arcs(&d.ops).is_empty());
    all.extend(settle(&rx));
    let marks = plot_drawings(&all);
    let [(_, bubbles), (_, across)] = &marks[..] else {
        panic!("two dot marks: {marks:?}")
    };
    let full = (0.0, std::f32::consts::TAU);
    // The energy holding's cap is the largest (radius 20), drawn first; the
    // tech one's a quarter of it: half the radius.
    assert!(
        same_arcs(
            &drawn_arcs(&bubbles.ops),
            &[
                ((300.0, 60.0), Some(20.0), full, false),
                ((100.0, 80.0), Some(10.0), full, false),
            ]
        ),
        "{:?}",
        drawn_arcs(&bubbles.ops)
    );
    let fills: Vec<_> = bubbles
        .ops
        .iter()
        .filter_map(|op| match op {
            CanvasOp::FillStyle(Paint::Color(c)) => Some(*c),
            _ => None,
        })
        .collect();
    assert_eq!(fills, [Color(0x00ff_00ff), Color(0xff00_00ff)]);
    // The others fade with the hover: an alpha the animator reads.
    assert!(
        bubbles
            .ops
            .iter()
            .any(|op| matches!(op, CanvasOp::GlobalAlpha(Num::Slot(_))))
    );
    // Across: the bands' middles down the plot, the values along x.
    assert!(
        same_arcs(
            &drawn_arcs(&across.ops),
            &[
                ((100.0, 25.0), Some(5.0), full, false),
                ((300.0, 75.0), Some(5.0), full, false),
            ]
        ),
        "{:?}",
        drawn_arcs(&across.ops)
    );

    let plot = test_view(&all, "bubbles");
    let hover = |x: f32, y: f32| {
        engine.control().dispatch_event(
            plot,
            EventKind::MouseMove,
            EventPayload::Mouse(nsh_core::MouseEvent::new(
                nsh_core::geometry::point(px(x), px(y)),
                nsh_core::geometry::point(px(x), px(y)),
                Default::default(),
                None,
            )),
        )
    };
    // Inside the big bubble, far from its center.
    hover(285.0, 70.0);
    all.extend(until(&rx, |b| shows(b, "hover 1")));
    all.extend(settle(&rx));
    let dot = all
        .iter()
        .flat_map(|b| b.items.iter())
        .find_map(|i| match i {
            MountItem::ViewStyle { id, style } if style.background_color == Color(0x0000_ffff) => {
                Some(*id)
            }
            _ => None,
        })
        .expect("the hover dot");
    let size = frame_of(&all, dot).expect("laid out").size;
    assert_eq!((size.width.0, size.height.0), (40.0, 40.0));
    // Past the small one's edge, within the reach.
    hover(115.0, 80.0);
    all.extend(until(&rx, |b| shows(b, "hover 0")));
    all.extend(settle(&rx));
    let size = frame_of(&all, dot).expect("resized").size;
    assert_eq!(size.width.0, 20.0);
    // Far from both.
    hover(200.0, 10.0);
    until(&rx, |b| shows(b, "hover null"));
}

const BASE_PLOT_CELLS: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Cell, Plot, PlotAxis } from "nsh/base/plot";

type Month = { year: string; month: string; ret: number | null };

function App() {
  const hovered = signal<number | null>(null);
  const rows: Month[] = [
    { year: "2024", month: "Jan", ret: -10 },
    { year: "2024", month: "Feb", ret: 0 },
    { year: "2024", month: "Mar", ret: 10 },
    { year: "2023", month: "Jan", ret: 5 },
    { year: "2023", month: "Mar", ret: null },
  ];
  return (
    <View>
      {/* Months from the x scale's domain (Feb 2023 has no row), years in
          the order the cells meet them; a ramp about 0. */}
      <Plot
        testID="calendar"
        data={rows}
        xScale={{ type: "band", domain: ["Jan", "Feb", "Mar"] }}
        yScale={{ type: "band" }}
        colorScale={{ type: "diverging", domain: [-10, 10], range: ["#990000", "#ffffff", "#006600"] }}
        onHoverChange={({ index }) => hovered.set(index)}
        style={{ width: 300, height: 200 }}
      >
        <Cell x="month" y="year" value="ret" inactiveOpacity={0.3} label="ret" labelClass="data-dark:bg-[#0000ff]" hoverCellClass="bg-[#00ffff]" />
        <PlotAxis placement="left" />
        <PlotAxis placement="top" />
      </Plot>
      <Text>{`hover ${hovered()}`}</Text>
    </View>
  );
}

mount(App);
"##;

/// `Cell`: a rectangle per row in the bands of its two categories (the
/// x scale's domain, the y scale's from the cells in the order met), its
/// color its value's along the plot's diverging ramp, a row without a
/// value having none; the axes write the bands' categories; a label in
/// each cell, `data-dark` on the dark ones; the pointer finds the cell
/// under it and the hover cell is as big as it.
#[test]
fn base_plot_cells_place_color_and_hover() {
    use nsh_core::{
        Color,
        canvas::{CanvasOp, Paint},
    };
    let (engine, rx) = start(BASE_PLOT_CELLS);
    let mut all = until_drawn(&rx, |d| !bar_rects(&d.ops).is_empty());
    all.extend(settle(&rx));
    let marks = plot_drawings(&all);
    let [(_, cells)] = &marks[..] else {
        panic!("one cell mark: {marks:?}")
    };
    assert_eq!(
        bar_rects(&cells.ops),
        [
            [0.0, 0.0, 100.0, 100.0],
            [100.0, 0.0, 100.0, 100.0],
            [200.0, 0.0, 100.0, 100.0],
            [0.0, 100.0, 100.0, 100.0],
        ]
    );
    let fills: Vec<_> = cells
        .ops
        .iter()
        .filter_map(|op| match op {
            CanvasOp::FillStyle(Paint::Color(c)) => Some(*c),
            _ => None,
        })
        .collect();
    // -10, 0 and 10 at the ramp's ends and middle; 5 halfway from white to
    // green, mixed in OKLab.
    assert_eq!(
        fills[..3],
        [Color(0x9900_00ff), Color(0xffff_ffff), Color(0x0066_00ff)]
    );
    let mid = nsh_core::Hsla::from(Color(0xffff_ffff)).mix_oklab(Color(0x0066_00ff).into(), 0.5);
    assert_eq!(fills[3], Color::from(mid));
    // The axes' labels: the categories.
    for text in ["Jan", "Feb", "Mar", "2024", "2023"] {
        assert!(all.iter().any(|b| shows(b, text)), "{text}");
    }
    // The dark red and green cells' labels are light on them: their
    // `data-dark:` class applies; the white and pale ones' do not.
    let blue = all
        .iter()
        .flat_map(|b| b.items.iter())
        .filter(|i| matches!(i, MountItem::ViewStyle { style, .. } if style.background_color == Color(0x0000_ffff)))
        .count();
    assert_eq!(blue, 2, "the red and green cells' labels");

    let plot = test_view(&all, "calendar");
    let hover = |x: f32, y: f32| {
        engine.control().dispatch_event(
            plot,
            EventKind::MouseMove,
            EventPayload::Mouse(nsh_core::MouseEvent::new(
                nsh_core::geometry::point(px(x), px(y)),
                nsh_core::geometry::point(px(x), px(y)),
                Default::default(),
                None,
            )),
        )
    };
    hover(150.0, 50.0);
    all.extend(until(&rx, |b| shows(b, "hover 1")));
    all.extend(settle(&rx));
    let cell = all
        .iter()
        .flat_map(|b| b.items.iter())
        .find_map(|i| match i {
            MountItem::ViewStyle { id, style } if style.background_color == Color(0x00ff_ffff) => {
                Some(*id)
            }
            _ => None,
        })
        .expect("the hover cell");
    let size = frame_of(&all, cell).expect("laid out").size;
    assert_eq!((size.width.0, size.height.0), (100.0, 100.0));
    hover(50.0, 150.0);
    all.extend(until(&rx, |b| shows(b, "hover 3")));
    // Feb 2023 has no cell: the nearest within the gap's reach is none.
    hover(150.0, 150.0);
    until(&rx, |b| shows(b, "hover null"));
}

const BASE_PLOT_COLOR_SCALE: &str = r##"import { mount, View } from "nsh";
import { Area, Bar, Line, Pie, Plot } from "nsh/base/plot";

type Row = { region: string; v: number };

const rows: Row[] = [
  { region: "EU", v: 1 },
  { region: "US", v: 2 },
  { region: "APAC", v: 3 },
  { region: "EU", v: 4 },
  { region: "LATAM", v: 5 },
];

function App() {
  return (
    <View>
      {/* The domain's order, the categories past it in the order met, the
          range repeating; the last slice's class over its color. */}
      <Plot data={rows} colorScale={{ type: "ordinal", domain: ["US", "EU"], range: ["#ff0000", "#00ff00", "#0000ff"] }} style={{ width: 200, height: 100 }}>
        <Pie value="v" color="region" sliceClass={(_, i) => (i === 4 ? "fill-[#999999]" : "")} />
      </Plot>
      {/* Bars by the app's function of a row; a style over the scale. */}
      <Plot data={rows} y="v" xScale={{ type: "band" }} colorScale={{ type: "ordinal", domain: ["low", "high"], range: ["#ff0000", "#00ff00"] }} style={{ width: 200, height: 100 }}>
        <Bar color={(d: Row) => (d.v > 2 ? "high" : "low")} />
        <Bar color="region" style={{ fill: "#999999" }} />
      </Plot>
      {/* A series' first row: rows of its own outside the domain take
          `unknown`; without a color, `currentColor` (the plot's text). */}
      <Plot data={rows} y="v" class="text-[#333333]" colorScale={{ type: "ordinal", domain: ["EU"], range: ["#00ff00"], unknown: "#0000ff" }} style={{ width: 200, height: 100 }}>
        <Line data={[{ region: "US", v: 1 }, { region: "US", v: 2 }]} color="region" />
        <Line color="region" />
        <Line />
        <Area color="region" />
      </Plot>
    </View>
  );
}

mount(App);
"##;

/// A plot's `colorScale` (`gpui-base`'s `ScaleOrdinal`, d3's
/// `scaleOrdinal`) colors its marks by the category their `color` reads
/// of each row (a field, or the app's function a turn later): a pie's
/// slices and the bars by their rows, a line and an area by their first
/// row. The domain's categories take the range in order, the others the
/// next colors as they are met (d3's implicit domain) or `unknown`; the
/// range repeats. The color is the paint where nothing sets one: the
/// app's classes and styles win.
#[test]
fn base_plot_colors_marks_through_an_ordinal_scale() {
    use nsh_core::{
        Color,
        canvas::{CanvasOp, Paint},
    };
    let (red, green, blue, gray) = (
        Color(0xff00_00ff),
        Color(0x00ff_00ff),
        Color(0x0000_ffff),
        Color(0x9999_99ff),
    );
    let (_engine, rx) = start(BASE_PLOT_COLOR_SCALE);
    // The bars' function answers a turn after the rows.
    let mut all = until_drawn(&rx, |d| {
        !bar_rects(&d.ops).is_empty()
            && d.ops
                .contains(&CanvasOp::FillStyle(Paint::Color(Color(0x00ff_00ff))))
    });
    all.extend(settle(&rx));
    let drawings = plot_drawings(&all);
    let fills = |d: &nsh_core::canvas::Drawing| -> Vec<Color> {
        d.ops
            .iter()
            .filter_map(|op| match op {
                CanvasOp::FillStyle(Paint::Color(c)) => Some(*c),
                _ => None,
            })
            .collect()
    };
    let stroke = |d: &nsh_core::canvas::Drawing| {
        d.ops.iter().find_map(|op| match op {
            CanvasOp::StrokeStyle(Paint::Color(c)) => Some(*c),
            _ => None,
        })
    };

    // The slices, in the rows' order: EU (the domain's second), US (its
    // first), APAC and LATAM met after it (the third color, then the
    // first again), the last one's class over its color.
    let slices: Vec<_> = drawings
        .iter()
        .filter(|(_, d)| !drawn_arcs(&d.ops).is_empty())
        .map(|(_, d)| fills(d))
        .collect();
    assert_eq!(
        slices,
        [vec![green], vec![red], vec![blue], vec![green], vec![gray]]
    );

    // Each bar its row's color; the style's fill over every one.
    let bars: Vec<_> = drawings
        .iter()
        .filter(|(_, d)| !bar_rects(&d.ops).is_empty())
        .collect();
    let [(_, by_value), (_, styled)] = &bars[..] else {
        panic!("two bars: {bars:?}")
    };
    assert_eq!(fills(by_value), [red, red, green, green, green]);
    assert_eq!(fills(styled), [gray; 5]);

    // A line of its own rows (US: unknown), one of the plot's (EU first),
    // one without a color; the area of the plot's rows.
    let lines: Vec<_> = drawings
        .iter()
        .filter(|(_, d)| {
            d.ops.iter().any(|op| matches!(op, CanvasOp::Stroke(_)))
                && !d.ops.iter().any(|op| matches!(op, CanvasOp::Fill(..)))
        })
        .filter_map(|(_, d)| stroke(d))
        .collect();
    let [own, plots, plain] = lines[..] else {
        panic!("three lines: {lines:?}")
    };
    assert_eq!((own, plots), (blue, green));
    assert_eq!(plain, Color(0x3333_33ff));
    let area = drawings
        .iter()
        .find(|(_, d)| {
            drawn_arcs(&d.ops).is_empty()
                && bar_rects(&d.ops).is_empty()
                && d.ops.iter().any(|op| matches!(op, CanvasOp::Fill(..)))
        })
        .map(|(_, d)| fills(d));
    assert_eq!(area, Some(vec![green]));
}

const BASE_PLOT_AXIS: &str = r##"import { mount, signal, View } from "nsh";
import { Bar, Line, Plot, PlotAxis } from "nsh/base/plot";

const MONTHS = ["Jan", "Feb", "Mar", "Apr"];

function App() {
  const domain = signal<[number, number]>([0, 100]);
  return (
    <View style={{ padding: 40, gap: 40 }}>
      <Plot testID="linear" data={[{ v: 0 }, { v: 100 }]} y="v" yScale={{ type: "linear", domain: domain() }} style={{ width: 200, height: 100 }}>
        <Line />
        <PlotAxis placement="left" ticks={5} labelStyle={{ width: 20, height: 10 }} tickClass="w-[4px] h-px" tickStyle={{ backgroundColor: "#ff0000" }} />
        <PlotAxis placement="right" labelPlacement="inside" tickValues={[0, 50]} format={(v) => `${v}%`} labelStyle={{ width: 20, height: 10 }} />
        <PlotAxis tickValues={[0, 1]} format={(v, i) => `r${v}#${i}`} labelStyle={{ width: 30, height: 10 }} lineClass="h-px" lineStyle={{ backgroundColor: "#00ff00" }} />
      </Plot>
      <Plot testID="band" data={[{ v: 1 }, { v: 2 }, { v: 3 }, { v: 4 }]} y="v" xScale={{ type: "band" }} style={{ width: 200, height: 100 }}>
        <Bar />
        <PlotAxis format={(v) => MONTHS[v]} labelStyle={{ width: 20, height: 10 }} />
        <PlotAxis placement="top" ticks={2} format={(v) => `top ${MONTHS[v]}`} labelStyle={{ width: 40, height: 10 }} />
      </Plot>
      <View testID="domain" onPress={() => domain.set([0, 10])} style={{ height: 20 }} />
    </View>
  );
}

mount(App);
"##;

/// `nsh/base/plot`'s `PlotAxis` (`gpui-base`'s `PlotAxis`, d3's axes): the
/// ticks of the scale its edge carries (d3's nice values on a linear
/// scale, about `ticks` of them; every band, or `ticks` of them spread
/// from the first to the last; the app's `tickValues`, those outside the
/// domain dropped), each labeled with the app's `format(value, index)`
/// (d3's default text without one) and laid out by the plot's layout:
/// centered on its tick along the edge, the first and last kept within
/// the plot's ends, past the edge or (`labelPlacement="inside"`) above
/// its grid line inside it; its tick marks and line on the labels' side
/// of the edge. A new domain writes the labels again.
#[test]
fn base_plot_axis_labels_the_ticks_of_its_scale() {
    use nsh_core::Color;
    let (engine, rx) = start(BASE_PLOT_AXIS);
    let mut all = until(&rx, |b| shows(b, "top Apr"));
    all.extend(settle(&rx));
    let parent_of = |all: &[MountBatch], child: u32| {
        all.iter()
            .flat_map(|b| b.items.iter())
            .find_map(|i| match i {
                MountItem::Insert {
                    parent, child: c, ..
                } if *c == child => Some(*parent),
                _ => None,
            })
            .unwrap()
    };
    // A view's frame in the plot `plot`'s coordinates.
    let within = |all: &[MountBatch], id: u32, plot: u32| {
        let f = frame_of(all, id).unwrap();
        let (mut x, mut y) = (f.origin.x.0, f.origin.y.0);
        let mut at = parent_of(all, id);
        while at != plot {
            let f = frame_of(all, at).unwrap();
            x += f.origin.x.0;
            y += f.origin.y.0;
            at = parent_of(all, at);
        }
        (x, y, f.size.width.0, f.size.height.0)
    };
    let label = |all: &[MountBatch], text: &str, plot: &str| {
        let id = all
            .iter()
            .rev()
            .find_map(|b| text_ids(b, text))
            .expect(text);
        let (x, y, ..) = within(all, id, test_view(all, plot));
        (x, y)
    };
    let near = |all: &[MountBatch], text: &str, plot: &str, (x, y): (f32, f32)| {
        let (lx, ly) = label(all, text, plot);
        assert!(
            (lx - x).abs() <= 0.5 && (ly - y).abs() <= 0.5,
            "{text} at ({lx}, {ly}), not ({x}, {y})"
        );
    };

    // Left, outside: d3's ticks of 0 to 100, about 5 (a step of 20),
    // written as d3 writes them; each right of the edge's left, centered
    // on its tick; the plot keeps half a label (5) inside its top and
    // bottom edges, so the ends' labels sit on their ticks within it (the
    // scale over 90, from 95 up to 5).
    near(&all, "100", "linear", (-20.0, 0.0));
    near(&all, "80", "linear", (-20.0, 18.0));
    near(&all, "60", "linear", (-20.0, 36.0));
    near(&all, "40", "linear", (-20.0, 54.0));
    near(&all, "20", "linear", (-20.0, 72.0));
    near(&all, "0", "linear", (-20.0, 90.0));
    // Its tick marks: one per tick, from the edge toward the labels.
    let red = all
        .iter()
        .flat_map(|b| b.items.iter())
        .filter_map(|i| match i {
            MountItem::ViewStyle { id, style } if style.background_color == Color(0xff00_00ff) => {
                Some(*id)
            }
            _ => None,
        })
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(red.len(), 6);
    let linear = test_view(&all, "linear");
    for &tick in &red {
        let (x, _, w, h) = within(&all, tick, linear);
        assert_eq!((x, w, h), (-4.0, 4.0, 1.0));
    }
    // Right, inside: the app's values and texts, above each grid line,
    // against the right edge.
    near(&all, "0%", "linear", (180.0, 85.0));
    near(&all, "50%", "linear", (180.0, 40.0));
    // Bottom: the app's function of each value and index, the first and
    // last labels kept within the plot's ends; the line along the edge.
    near(&all, "r0#0", "linear", (0.0, 100.0));
    near(&all, "r1#1", "linear", (170.0, 100.0));
    let green = all
        .iter()
        .flat_map(|b| b.items.iter())
        .find_map(|i| match i {
            MountItem::ViewStyle { id, style } if style.background_color == Color(0x00ff_00ff) => {
                Some(*id)
            }
            _ => None,
        })
        .expect("the line");
    assert_eq!(within(&all, green, linear), (0.0, 100.0, 200.0, 1.0));

    // A band scale: every band's middle (25, 75, 125, 175); on top, 2 of
    // them, the first and the last, above the edge.
    near(&all, "Jan", "band", (15.0, 100.0));
    near(&all, "Feb", "band", (65.0, 100.0));
    near(&all, "Mar", "band", (115.0, 100.0));
    near(&all, "Apr", "band", (165.0, 100.0));
    near(&all, "top Jan", "band", (5.0, -10.0));
    near(&all, "top Apr", "band", (155.0, -10.0));
    assert!(!all.iter().any(|b| shows(b, "top Feb")));

    // A new domain: d3's ticks of 0 to 10, the right axis' 50 outside it.
    let domain = test_view(&all, "domain");
    engine
        .control()
        .dispatch_event(domain, EventKind::Press, EventPayload::None);
    all.extend(until(&rx, |b| shows(b, "10")));
    all.extend(settle(&rx));
    near(&all, "10", "linear", (-20.0, 0.0));
    near(&all, "4", "linear", (-20.0, 54.0));
    near(&all, "0%", "linear", (180.0, 85.0));
}

const BASE_PLOT_DUAL_AXES: &str = r##"import { mount, signal, View } from "nsh";
import { Bar, Dot, Grid, Line, Plot, PlotAxis } from "nsh/base/plot";

const rows = [{ v: 100, p: 12 }, { v: 200, p: 27 }];

function App() {
  const top = signal(40);
  return (
    <View>
      {/* The app's domains: the line on the second scale, which moves alone. */}
      <Plot data={rows} xScale={{ type: "band" }} yScale={{ type: "linear", domain: [0, 200] }} y2Scale={{ type: "linear", domain: [0, top()] }} motion={{ update: { duration: 200 } }} style={{ width: 300, height: 100 }}>
        <Bar value="v" />
        <Line y="p" scale="y2" curve="linear" />
        <Dot value="p" scale="y2" />
      </Plot>
      {/* Automatic domains, aligned: two steps of 100 on y, two of 10 on y2. */}
      <Plot data={rows} xScale={{ type: "band" }} style={{ width: 300, height: 100 }}>
        <Grid />
        <Bar value="v" />
        <Line y="p" scale="y2" curve="linear" />
        <PlotAxis placement="right" scale="y2" format={(v) => `p${v}`} labelStyle={{ width: 20, height: 10 }} />
      </Plot>
      {/* Not aligned: each scale the extent of its values. */}
      <Plot data={rows} xScale={{ type: "band" }} alignTicks={false} style={{ width: 300, height: 100 }}>
        <Bar value="v" />
        <Line y="p" scale="y2" curve="linear" />
      </Plot>
      <View testID="top" onPress={() => top.set(80)} style={{ height: 20 }} />
    </View>
  );
}

mount(App);
"##;

/// A dual-axis plot (`y2Scale`, a mark's `scale`): bars on the y scale and
/// a line on the second one, each placed by its own domain; with automatic
/// domains the two are widened to the same nice steps (`alignTicks`), which
/// the second scale's axis labels and a `Grid` without values follows; not
/// aligned, each is its values' extent. A new domain of the second scale
/// moves its marks alone.
#[test]
fn base_plot_marks_go_on_a_second_y_scale() {
    use nsh_core::canvas::CanvasOp;
    let (engine, rx) = start(BASE_PLOT_DUAL_AXES);
    let mut all = until(&rx, |b| shows(b, "p30"));
    all.extend(settle(&rx));
    let marks = plot_drawings(&all);
    let [
        (_, bars),
        (line_id, line),
        (_, dots),
        (_, grid),
        (_, aligned_bars),
        (_, aligned),
        (_, own_bars),
        (_, own),
    ] = &marks[..]
    else {
        panic!("eight marks: {marks:?}")
    };
    // Bands of 150; 0 to 200 over 100 points on y, and over 90 inside the
    // insets of the axis's labels (5, half their height).
    for b in [bars, own_bars] {
        assert_eq!(
            bar_rects(&b.ops),
            [[0.0, 50.0, 150.0, 50.0], [150.0, 0.0, 150.0, 100.0]]
        );
    }
    assert_eq!(
        bar_rects(&aligned_bars.ops),
        [[0.0, 50.0, 150.0, 45.0], [150.0, 5.0, 150.0, 90.0]]
    );
    // 12 and 27 of 0 to 40.
    assert_eq!(path_points(&line.ops), [(75.0, 70.0), (225.0, 32.5)]);
    let centers: Vec<_> = drawn_arcs(&dots.ops).iter().map(|a| a.0).collect();
    assert_eq!(centers, [(75.0, 70.0), (225.0, 32.5)]);
    // Aligned: 10 to 30, two steps as y's 0 to 200.
    assert_eq!(path_points(&aligned.ops), [(75.0, 86.0), (225.0, 18.5)]);
    for text in ["p10", "p20", "p30"] {
        assert!(all.iter().any(|b| shows(b, text)), "{text}");
    }
    assert!(!all.iter().any(|b| shows(b, "p15")));
    // A line at each of y's three ticks, across the plot.
    let lines = path_points(&grid.ops);
    assert_eq!(lines.len(), 6, "{lines:?}");
    assert!(lines.iter().all(|(x, _)| *x == 0.0 || *x == 300.0));
    // Not aligned: 12 to 27.
    assert_eq!(path_points(&own.ops), [(75.0, 100.0), (225.0, 0.0)]);

    // The second scale's new domain moves the line through the transform;
    // the bars stay.
    let top = test_view(&all, "top");
    engine
        .control()
        .dispatch_event(top, EventKind::Press, EventPayload::None);
    let after = until(&rx, |b| {
        b.items.iter().any(|i| {
            matches!(i, MountItem::Canvas { id, drawing } if id == line_id
                && drawing.ops.iter().any(|op| matches!(op, CanvasOp::Transform(_))))
        })
    });
    let redrawn = plot_canvases(&after);
    assert!(
        !redrawn.iter().any(|(id, d)| id != line_id
            && !bar_rects(&d.ops).is_empty()
            && d.ops.iter().any(|op| matches!(op, CanvasOp::Transform(_)))),
        "the bars, on the first scale, stay"
    );
}

const NAMED_CARD: &str = r#"import { mount, signal, Text } from "nsh";
import { Card } from "test/ui";

const id = signal<string | undefined>("a");
setTimeout(() => id.set("b"), 20);
setTimeout(() => id.set(undefined), 60);

mount(() => (
  <Card testID={id()}>
    <Text>card</Text>
  </Card>
));
"#;

/// A TSX app's `testID` on a Rust component names its root, follows the
/// app's changes and goes when the app removes it: the core's record of
/// the id a Rust view gives a component does not send it back.
#[test]
fn a_tsx_test_id_on_a_rust_component_follows_the_app() {
    let (_engine, rx) = start(NAMED_CARD);
    // The test ids of the card's node, each time its props went.
    let mut card = None;
    let mut sent: Vec<Option<String>> = Vec::new();
    for batch in settle(&rx) {
        for item in &batch.items {
            if let MountItem::ViewProps { id, props } = item {
                if card.is_none() && props.test_id.as_deref() == Some("a") {
                    card = Some(*id);
                }
                if card == Some(*id) {
                    sent.push(props.test_id.as_deref().map(str::to_owned));
                }
            }
        }
    }
    assert_eq!(sent, [Some("a".into()), Some("b".into()), None]);
}

const BASE_PLOT_DOMAIN_UPDATE: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Line, Plot } from "nsh/base/plot";

const ROWS = [{ t: 0, v: 0 }, { t: 1, v: 50 }, { t: 2, v: 100 }];

function App() {
  const top = signal(100);
  setTimeout(() => top.set(200), 50);
  return (
    <View>
      <Plot
        data={ROWS}
        x="t"
        y="v"
        xScale={{ type: "linear", domain: [0, top() / 50] }}
        yScale={{ type: "linear", domain: [0, top()] }}
        motion={{ update: { duration: 200, easing: "linear" } }}
        style={{ width: 200, height: 100 }}
      >
        <Line curve="linear" />
      </Plot>
      <Plot
        data={ROWS}
        x="t"
        y="v"
        xScale={{ type: "linear", domain: [0, top() / 50] }}
        yScale={{ type: "linear", domain: [0, top()] }}
        style={{ width: 200, height: 100 }}
      >
        <Line curve="linear" />
      </Plot>
      <Text>{`top ${top()}`}</Text>
    </View>
  );
}

mount(App);
"##;

/// A scale's domain changing (`motion.update`), as d3 transitions it: the
/// marks are recorded once on the new scales, through a transform the
/// platform's animator moves from the old domains to the new ones, so a
/// point is where the interpolated domains put it (between its old place
/// and its new one halfway through) and ends at its new place. Without an
/// `update` timing, and with reduced motion, the new domain shows at once.
#[test]
fn base_plot_domains_move_with_the_update_motion() {
    use nsh_core::{
        animation::{AnimationOp, Animator, Driver},
        canvas::{CanvasOp, Num},
    };
    let moves = |item: &MountItem| {
        matches!(
            item,
            MountItem::Animation(AnimationOp::Start {
                driver: Driver::Timing { duration_ms, .. },
                ..
            }) if *duration_ms == 200.0
        )
    };
    let transform = |d: &nsh_core::canvas::Drawing| {
        d.ops.iter().find_map(|op| match op {
            CanvasOp::Transform(m) => Some(*m),
            _ => None,
        })
    };

    let (_engine, rx) = start(BASE_PLOT_DOMAIN_UPDATE);
    let mut all = until(&rx, |b| shows(b, "top 200"));
    all.extend(settle(&rx));
    let switched = all.iter().position(|b| shows(b, "top 200")).unwrap();
    // The batches up to the move's start and its drawing through the
    // transform (the move's end draws without one, once the platform
    // reports it).
    let mut animator = Animator::default();
    let mut moving = None;
    let mut started = false;
    for batch in &all {
        for item in &batch.items {
            animator.apply(item);
            started |= moves(item);
        }
        if let Some(drawn) = plot_drawings(std::slice::from_ref(batch))
            .into_iter()
            .find(|(_, d)| transform(d).is_some())
        {
            moving = Some(drawn);
        }
        if started && moving.is_some() {
            break;
        }
    }
    let (moving_id, drawing) = moving.expect("a mark drawn through the move");
    // Its points on the new scales: x over 0 to 4, y over 0 to 200.
    assert_eq!(
        path_points(&drawing.ops),
        [(0.0, 100.0), (50.0, 75.0), (100.0, 50.0)]
    );
    let m = transform(&drawing).unwrap();
    let shown = |animator: &Animator, (x, y): (f32, f32)| {
        let n = |n: Num| match n {
            Num::Const(c) => c,
            Num::Slot(s) => animator.value(drawing.slots[s as usize]),
        };
        (
            n(m[0]) * x + n(m[2]) * y + n(m[4]),
            n(m[1]) * x + n(m[3]) * y + n(m[5]),
        )
    };
    let near = |(x, y): (f32, f32), (wx, wy): (f32, f32)| {
        assert!(
            (x - wx).abs() < 0.01 && (y - wy).abs() < 0.01,
            "({x}, {y}) is not ({wx}, {wy})"
        );
    };
    // At the start, the old domains: the middle row at x 1 of 2 and y 50
    // of 100.
    animator.tick(0.0);
    near(shown(&animator, (50.0, 75.0)), (100.0, 50.0));
    near(shown(&animator, (0.0, 100.0)), (0.0, 100.0));
    // Halfway, the domains 0 to 3 and 0 to 150: between the two places.
    animator.tick(0.1);
    near(
        shown(&animator, (50.0, 75.0)),
        (200.0 / 3.0, 100.0 - 100.0 / 3.0),
    );
    near(shown(&animator, (100.0, 50.0)), (400.0 / 3.0, 100.0 / 3.0));
    // At the end, the new places.
    animator.tick(0.25);
    near(shown(&animator, (50.0, 75.0)), (50.0, 75.0));
    near(shown(&animator, (100.0, 50.0)), (100.0, 50.0));

    // Without `update`: the new places at once, no transform.
    let still: Vec<_> = plot_drawings(&all[switched..])
        .into_iter()
        .filter(|(id, _)| *id != moving_id)
        .collect();
    assert!(!still.is_empty());
    assert!(still.iter().all(|(_, d)| transform(d).is_none()));
    assert!(
        still
            .iter()
            .any(|(_, d)| path_points(&d.ops) == [(0.0, 100.0), (50.0, 75.0), (100.0, 50.0)])
    );

    // Reduced motion: no move, no transform.
    let environment = Environment {
        reduce_motion: true,
        ..Environment::default()
    };
    let (_engine, rx) = start_in(BASE_PLOT_DOMAIN_UPDATE, environment);
    let mut all = until(&rx, |b| shows(b, "top 200"));
    all.extend(settle(&rx));
    assert!(!all.iter().flat_map(|b| b.items.iter()).any(moves));
    assert!(
        plot_drawings(&all)
            .iter()
            .all(|(_, d)| transform(d).is_none())
    );
}

const BASE_PLOT_AXIS_GLIDE: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Line, Plot, PlotAxis } from "nsh/base/plot";

function App() {
  const top = signal(2);
  setTimeout(() => top.set(4), 50);
  return (
    <View>
      <Plot
        data={[{ t: 0, v: 0 }, { t: 2, v: 1 }]}
        x="t"
        y="v"
        xScale={{ type: "linear", domain: [0, top()] }}
        motion={{ update: { duration: 200, easing: "linear" } }}
        style={{ width: 200, height: 100 }}
      >
        <Line curve="linear" />
        <PlotAxis tickValues={[2]} labelStyle={{ width: 20, height: 10 }} />
      </Plot>
      <Text>{`top ${top()}`}</Text>
    </View>
  );
}

mount(App);
"##;

/// A `PlotAxis` glides with its domain (`motion.update`), as d3's axis
/// transitions: a tick is laid out at its place on the new scale and
/// moved from where the old domain put it. The tick at 2 of 0 to 4 sits
/// at 100 of 200; it starts 100 further on, at 2 of 0 to 2, and ends in
/// its place.
#[test]
fn base_plot_axis_moves_with_the_domain() {
    use nsh_core::animation::Animator;
    let (_engine, rx) = start(BASE_PLOT_AXIS_GLIDE);
    let mut all = until(&rx, |b| shows(b, "top 4"));
    all.extend(settle(&rx));
    let mut animator = Animator::default();
    for item in all.iter().flat_map(|b| b.items.iter()) {
        animator.apply(item);
    }
    let moved = |animator: &mut Animator, t: f64| {
        animator.tick(t);
        let mut out = Vec::new();
        animator.write(Some, |_, values, _| {
            out.extend(values.transform.iter().flatten().copied())
        });
        out
    };
    let start = moved(&mut animator, 0.0);
    assert!(start.iter().any(|&x| (x - 100.0).abs() < 0.01), "{start:?}");
    let end = moved(&mut animator, 0.25);
    assert!(end.iter().all(|&x| x.abs() < 0.01), "{end:?}");
}

const BASE_PLOT_LABEL: &str = r##"import { mount, View } from "nsh";
import { Bar, Line, Plot, PlotLabel } from "nsh/base/plot";

const SIZE = "w-[20px] h-[10px]";

function App() {
  return (
    <View style={{ padding: 40, gap: 40 }}>
      <Plot testID="point" data={[{ v: 0 }, { v: 50 }, { v: 100 }]} y="v" style={{ width: 200, height: 100 }}>
        <Line />
        <PlotLabel
          class="text-xs"
          texts={[
            { text: "left", x: 1, y: 50, class: SIZE },
            { text: "center", x: 1, y: 50, align: "center", class: SIZE },
            { text: "right", x: 1, y: 50, align: "right", style: { width: 20, height: 10 } },
            { text: "between", x: 0.5, y: 100, class: SIZE },
          ]}
        />
      </Plot>
      <Plot
        testID="band"
        data={[{ v: 1 }, { v: 2 }, { v: 3 }, { v: 4 }]}
        y="v"
        xScale={{ type: "band" }}
        yScale={{ type: "linear", domain: [0, 4] }}
        style={{ width: 200, height: 100 }}
      >
        <Bar />
        <PlotLabel texts={[{ text: "band", x: 2, y: 2, align: "center", class: SIZE }]} />
      </Plot>
    </View>
  );
}

mount(App);
"##;

/// The views of `all` up from `id` to `top`, their frames summed: where
/// `id` is in `top`'s coordinates.
fn frame_within(all: &[MountBatch], id: u32, top: u32) -> (f32, f32) {
    let parent_of = |child: u32| {
        all.iter()
            .flat_map(|b| b.items.iter())
            .find_map(|i| match i {
                MountItem::Insert {
                    parent, child: c, ..
                } if *c == child => Some(*parent),
                _ => None,
            })
            .unwrap()
    };
    let (mut x, mut y) = (0.0, 0.0);
    let mut at = id;
    while at != top {
        let f = frame_of(all, at).unwrap();
        x += f.origin.x.0;
        y += f.origin.y.0;
        at = parent_of(at);
    }
    (x, y)
}

/// `nsh/base/plot`'s `PlotLabel` (`gpui-base`'s `PlotLabel(Vec<Text>)`):
/// each text at its `x` and `y`, values of the plot's scales (a row's
/// index, or a fraction between two, on a point scale; the middle of a
/// band on a band scale; a value on a linear one), its box's top edge on
/// the point, and `align` starting it there (the default), centering it
/// on it or ending it there, as `gpui-base` paints a text at its origin.
#[test]
fn base_plot_label_writes_texts_at_values_of_the_scales() {
    let (_engine, rx) = start(BASE_PLOT_LABEL);
    let mut all = until(&rx, |b| shows(b, "band"));
    all.extend(settle(&rx));
    let near = |text: &str, plot: &str, (x, y): (f32, f32)| {
        let id = all
            .iter()
            .rev()
            .find_map(|b| text_ids(b, text))
            .expect(text);
        let (lx, ly) = frame_within(&all, id, test_view(&all, plot));
        assert!(
            (lx - x).abs() <= 0.5 && (ly - y).abs() <= 0.5,
            "{text} at ({lx}, {ly}), not ({x}, {y})"
        );
    };
    // Row 1 of 3 is the middle of the plot's width, 50 of 0 to 100 the
    // middle of its height.
    near("left", "point", (100.0, 50.0));
    near("center", "point", (90.0, 50.0));
    near("right", "point", (80.0, 50.0));
    near("between", "point", (50.0, 0.0));
    // Band 2's middle (125 of 200, four bands).
    near("band", "band", (115.0, 50.0));
}

const BASE_PLOT_LABEL_GLIDE: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Line, Plot, PlotLabel } from "nsh/base/plot";

function App() {
  const top = signal(2);
  setTimeout(() => top.set(4), 50);
  return (
    <View>
      <Plot
        testID="plot"
        data={[{ t: 0, v: 0 }, { t: 2, v: 1 }]}
        x="t"
        y="v"
        xScale={{ type: "linear", domain: [0, top()] }}
        motion={{ update: { duration: 200, easing: "linear" } }}
        style={{ width: 200, height: 100 }}
      >
        <Line curve="linear" />
        <PlotLabel texts={[{ text: "glide", x: 2, y: 1, style: { width: 20, height: 10 } }]} />
      </Plot>
      <Text>{`top ${top()}`}</Text>
    </View>
  );
}

mount(App);
"##;

/// A `PlotLabel` glides with its plot's domain (`motion.update`), as the
/// marks and the axes do: the text is laid out at its place on the new
/// scale (2 of 0 to 4: 100 of 200) and moved from where the old domain put
/// it (2 of 0 to 2: 100 further on) to there, on the platform's animator.
#[test]
fn base_plot_label_moves_with_the_domain() {
    use nsh_core::animation::Animator;
    let (_engine, rx) = start(BASE_PLOT_LABEL_GLIDE);
    let mut all = until(&rx, |b| shows(b, "top 4"));
    all.extend(settle(&rx));
    let text = all
        .iter()
        .rev()
        .find_map(|b| text_ids(b, "glide"))
        .expect("glide");
    assert_eq!(
        frame_within(&all, text, test_view(&all, "plot")),
        (100.0, 0.0)
    );
    let anchor = all
        .iter()
        .flat_map(|b| b.items.iter())
        .find_map(|i| match i {
            MountItem::Insert { parent, child, .. } if *child == text => Some(*parent),
            _ => None,
        })
        .unwrap();
    let mut animator = Animator::default();
    for item in all.iter().flat_map(|b| b.items.iter()) {
        animator.apply(item);
    }
    let moved = |animator: &mut Animator, t: f64| {
        animator.tick(t);
        let mut out = (f32::NAN, f32::NAN);
        animator.write(
            |id| (id == anchor).then_some(id),
            |_, values, _| {
                out = (
                    values.transform[0].unwrap_or(f32::NAN),
                    values.transform[1].unwrap_or(f32::NAN),
                )
            },
        );
        out
    };
    let (x, y) = moved(&mut animator, 0.0);
    assert!((x - 100.0).abs() < 0.01 && y.abs() < 0.01, "({x}, {y})");
    let (x, y) = moved(&mut animator, 0.25);
    assert!(x.abs() < 0.01 && y.abs() < 0.01, "({x}, {y})");
}

const BASE_PLOT_APPEAR_SCOPE: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Line, Plot, PlotAppearScope } from "nsh/base/plot";

function App() {
  const shown = signal(true);
  const key = signal("a");
  const scope = signal(1);
  const rows = [{ v: 1 }, { v: 2 }, { v: 3 }];
  return (
    <View>
      <PlotAppearScope id={scope()}>
        <If when={shown()}>
          <Plot data={rows} y="v" interactive={false} appearGeneration={`row ${key()}`} motion={{ appear: { duration: 300 } }} style={{ width: 100, height: 40 }}>
            <Line />
          </Plot>
        </If>
      </PlotAppearScope>
      {/* Outside a scope: made again, it draws in again. */}
      <If when={shown()}>
        <Plot data={rows} y="v" interactive={false} appearGeneration={1} motion={{ appear: { duration: 200 } }} style={{ width: 100, height: 40 }}>
          <Line />
        </Plot>
      </If>
      <Text>{`state ${shown()} ${key()} ${scope()}`}</Text>
      <View testID="toggle" onPress={() => shown.set(!shown())} style={{ height: 20 }} />
      <View testID="key" onPress={() => key.set(key() === "a" ? "b" : "a")} style={{ height: 20 }} />
      <View testID="rename" onPress={() => scope.set(scope() + 1)} style={{ height: 20 }} />
    </View>
  );
}

mount(App);
"##;

/// `PlotAppearScope` (`gpui-base`'s): a plot made again inside it (a row
/// a list brings back) whose generation finished there shows whole at
/// once and starts no appear, where one outside a scope draws in again;
/// a new generation replays, one taken away before it finished draws in
/// again, a plot's last generation is forgotten once it finishes another,
/// and a new `id` draws the scope's plots in afresh while they stay.
#[test]
fn base_plot_appear_scope_remembers_the_appears_that_finished() {
    use nsh_core::{
        animation::{AnimationOp, Driver, Finished},
        canvas::CanvasOp,
    };
    // The last appear of `ms` started (its time, 0 to 1).
    let started = |batches: &[MountBatch], ms: f32| {
        batches
            .iter()
            .rev()
            .flat_map(|b| b.items.iter().rev())
            .find_map(|i| match i {
                MountItem::Animation(AnimationOp::Start {
                    animation,
                    driver:
                        Driver::Timing {
                            to, duration_ms, ..
                        },
                    ..
                }) if *to == 1.0 && *duration_ms == ms => Some(*animation),
                _ => None,
            })
    };
    let clipped = |batches: &[MountBatch]| {
        plot_drawings(batches)
            .iter()
            .filter(|(_, d)| d.ops.iter().any(|op| matches!(op, CanvasOp::Clip(..))))
            .count()
    };
    let (engine, rx) = start(BASE_PLOT_APPEAR_SCOPE);
    let settled = |batches: &mut Vec<MountBatch>| batches.extend(settle(&rx));
    let mut first = until(&rx, |b| shows(b, "state true a 1"));
    settled(&mut first);
    let (Some(inside), Some(outside)) = (started(&first, 300.0), started(&first, 200.0)) else {
        panic!("both plots draw in")
    };
    let finish = |animations: &[u32]| {
        engine.control().animations_finished(
            animations
                .iter()
                .map(|&animation| Finished::new(animation, true))
                .collect(),
        );
        settle(&rx)
    };
    let done = finish(&[inside, outside]);
    assert_eq!(plot_drawings(&done).len(), 2);
    assert_eq!(clipped(&done), 0);

    let press = |id: &str| {
        engine
            .control()
            .dispatch_event(test_view(&first, id), EventKind::Press, EventPayload::None)
    };
    let after = |id: &str, state: &str| {
        press(id);
        let mut batches = until(&rx, |b| shows(b, state));
        settled(&mut batches);
        batches
    };
    // Made again: whole at once inside the scope, drawn in again outside.
    after("toggle", "state false a 1");
    let back = after("toggle", "state true a 1");
    assert_eq!(started(&back, 300.0), None);
    let Some(outside) = started(&back, 200.0) else {
        panic!("the plot outside the scope draws in again")
    };
    assert_eq!(clipped(&back), 1);
    finish(&[outside]);

    // A new generation replays, the other plot stays.
    let replayed = after("key", "state true b 1");
    assert!(started(&replayed, 300.0).is_some());
    assert_eq!(started(&replayed, 200.0), None);
    // Taken away before it finished: drawn in again from the start.
    after("toggle", "state false b 1");
    let back = after("toggle", "state true b 1");
    let (Some(inside), Some(outside)) = (started(&back, 300.0), started(&back, 200.0)) else {
        panic!("an unfinished appear replays")
    };
    finish(&[inside, outside]);
    // Its last generation was forgotten when this one finished.
    let again = after("key", "state true a 1");
    let Some(inside) = started(&again, 300.0) else {
        panic!("going back replays")
    };
    finish(&[inside]);
    after("toggle", "state false a 1");
    let back = after("toggle", "state true a 1");
    let Some(outside) = started(&back, 200.0) else {
        panic!("the plot outside the scope draws in again")
    };
    assert_eq!(started(&back, 300.0), None);
    finish(&[outside]);

    // A new id forgets: the plot in the scope draws in again where it is.
    let renamed = after("rename", "state true a 2");
    assert!(started(&renamed, 300.0).is_some());
    assert_eq!(started(&renamed, 200.0), None);
}

const BASE_PLOT_KEYS: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Line, Pie, Plot } from "nsh/base/plot";
import { Window } from "nsh/desktop";

function App() {
  const hovered = signal<number | null>(null);
  const slice = signal<number | null>(null);
  return (
    <View>
      <Plot
        testID="plot"
        data={[{ v: 1 }, { v: 2 }, { v: 3 }, { v: 4 }]}
        y="v"
        accessibilityValue={{ text: hovered() == null ? undefined : `row ${hovered()}` }}
        tooltipContent={<Text>tip</Text>}
        tooltipPlacement="pointer"
        onHoverChange={({ index }) => hovered.set(index)}
        style={{ width: 300, height: 100 }}
      >
        <Line />
      </Plot>
      <Plot testID="spark" data={[{ v: 1 }, { v: 2 }]} y="v" interactive={false} style={{ width: 100, height: 20 }}>
        <Line />
      </Plot>
      <Plot testID="pie" data={[{ v: 1 }, { v: 0 }, { v: 2 }]} onHoverChange={({ index }) => slice.set(index)} style={{ width: 100, height: 100 }}>
        <Pie value="v" />
      </Plot>
      <Text>{`hover ${hovered()}`}</Text>
      <Text>{`slice ${slice()}`}</Text>
    </View>
  );
}

mount(() => <Window id="main"><App /></Window>);
"##;

/// `Plot`'s keyboard: an interactive plot is a stop of the keyboard focus
/// that takes no presses and offers screen readers increment and
/// decrement, a sparkline neither; its keys are bound only
/// while it has the focus: Right / Left start at the first / last row and
/// step through them, End / Home jump to the ends, Escape (bound only
/// while a row is hovered) clears the hover, and the app's value for
/// screen readers follows, as the pointer's hover does. Leaving the focus
/// unbinds them and clears the hover. Over a pie the keys step through
/// its slices, skipping a row with none.
#[test]
fn a_base_plot_moves_its_hover_with_the_keys_while_focused() {
    use nsh_core::{
        EventMask,
        keymap::{KeyMatch, Keymap, Keystroke},
        platform::Os,
    };
    let environment = Environment {
        os: Os::MacOs,
        ..Environment::default()
    };
    let (engine, rx) = start_in(BASE_PLOT_KEYS, environment);
    let mut all = until(&rx, |b| shows(b, "hover null"));
    all.extend(settle(&rx));
    let (plot, spark) = (test_view(&all, "plot"), test_view(&all, "spark"));
    let props = |all: &[MountBatch], id: u32| {
        all.iter()
            .flat_map(|b| b.items.iter())
            .filter_map(|i| match i {
                MountItem::ViewProps { id: v, props } if *v == id => Some(props.clone()),
                _ => None,
            })
            .next_back()
            .unwrap()
    };
    let listens = |all: &[MountBatch], id: u32, kind: EventKind| {
        all.iter()
            .flat_map(|b| b.items.iter())
            .filter_map(|i| match i {
                MountItem::Events { id: v, events } if *v == id => Some(*events),
                _ => None,
            })
            .next_back()
            .is_some_and(|events: EventMask| events.contains(kind))
    };
    assert!(!listens(&all, plot, EventKind::Press));
    assert!(listens(&all, plot, EventKind::Focus));
    assert_eq!(props(&all, plot).focusable, Some(true));
    let actions = props(&all, plot)
        .accessibility
        .actions
        .iter()
        .map(|a| a.name.to_string())
        .collect::<Vec<_>>();
    assert_eq!(actions, ["increment", "decrement"]);
    assert!(!listens(&all, spark, EventKind::Press));
    assert_eq!(props(&all, spark).focusable, None);
    assert!(props(&all, spark).accessibility.actions.is_empty());

    let keymap = |all: &[MountBatch]| -> Option<std::sync::Arc<Keymap>> {
        all.iter()
            .flat_map(|b| b.items.iter())
            .filter_map(|i| match i {
                MountItem::Keymap(k) => Some(k.clone()),
                _ => None,
            })
            .next_back()
    };
    let found = |all: &[MountBatch], key: &str| match keymap(all) {
        Some(k) => find_in_any(&k, Keystroke::parse(key, Os::MacOs).unwrap()),
        None => KeyMatch::None,
    };
    let bound = |all: &[MountBatch], key: &str| matches!(found(all, key), KeyMatch::Fire(_));
    let press = |all: &[MountBatch], key: &str| {
        let KeyMatch::Fire(id) = found(all, key) else {
            panic!("{key} is not bound")
        };
        engine.control().dispatch_event(
            ROOT_ID,
            EventKind::KeyCommand,
            EventPayload::Value(PayloadValue::Number(f64::from(id))),
        );
    };
    // Unfocused, the arrow keys are not the plot's.
    assert!(!bound(&all, "right"));
    engine
        .control()
        .dispatch_event(plot, EventKind::Focus, EventPayload::None);
    all.extend(until(&rx, |b| {
        b.items.iter().any(|i| matches!(i, MountItem::Keymap(_)))
    }));
    for key in ["left", "right", "home", "end"] {
        assert!(bound(&all, key), "{key}");
    }
    assert!(!bound(&all, "escape"));

    press(&all, "right");
    all.extend(until(&rx, |b| shows(b, "hover 0")));
    press(&all, "right");
    all.extend(until(&rx, |b| shows(b, "hover 1")));
    press(&all, "end");
    all.extend(until(&rx, |b| shows(b, "hover 3")));
    // At the last row, Right stays there.
    press(&all, "right");
    press(&all, "home");
    all.extend(until(&rx, |b| shows(b, "hover 0")));
    all.extend(settle(&rx));
    assert_eq!(
        props(&all, plot)
            .accessibility
            .value
            .and_then(|v| v.text)
            .as_deref(),
        Some("row 0")
    );
    // A row hovered: Escape clears it, then Left starts at the last row.
    press(&all, "escape");
    all.extend(until(&rx, |b| shows(b, "hover null")));
    all.extend(settle(&rx));
    assert!(!bound(&all, "escape"));
    press(&all, "left");
    all.extend(until(&rx, |b| shows(b, "hover 3")));

    // A screen reader's decrement and increment step as Left and Right do.
    let action = |name: &str| {
        engine.control().dispatch_event(
            plot,
            EventKind::AccessibilityAction,
            EventPayload::Map(vec![("actionName", PayloadValue::Str(name.into()))]),
        )
    };
    action("decrement");
    all.extend(until(&rx, |b| shows(b, "hover 2")));
    action("increment");
    all.extend(until(&rx, |b| shows(b, "hover 3")));

    // Leaving the focus: the keys are unbound and their hover goes.
    engine
        .control()
        .dispatch_event(plot, EventKind::Blur, EventPayload::None);
    all.extend(until(&rx, |b| shows(b, "hover null")));
    all.extend(settle(&rx));
    assert!(!bound(&all, "right"));

    // A pie: its slices in the rows' order, the row without one skipped.
    let pie = test_view(&all, "pie");
    engine
        .control()
        .dispatch_event(pie, EventKind::Focus, EventPayload::None);
    all.extend(until(&rx, |b| {
        b.items.iter().any(|i| matches!(i, MountItem::Keymap(_)))
    }));
    press(&all, "right");
    all.extend(until(&rx, |b| shows(b, "slice 0")));
    press(&all, "right");
    all.extend(until(&rx, |b| shows(b, "slice 2")));
    press(&all, "left");
    all.extend(until(&rx, |b| shows(b, "slice 0")));
}

const BASE_PLOT_REVERSE: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Area, Bar, Grid, Line, Plot, PlotAxis } from "nsh/base/plot";
import { Window } from "nsh/desktop";

function App() {
  const hovered = signal<number | null>(null);
  return (
    <View style={{ padding: 40, gap: 40 }}>
      {/* A reversed y: bars hang from the top edge, the area too. */}
      <Plot testID="down" data={[{ v: 10 }, { v: 30 }]} y="v" xScale={{ type: "band" }} yScale={{ type: "linear", domain: [0, 40], reverse: true }} style={{ width: 200, height: 80 }}>
        <Bar />
        <Area curve="linear" />
        <Grid y={[10]} />
        <PlotAxis placement="left" tickValues={[0, 40]} format={(v) => `y${v}`} labelStyle={{ width: 20, height: 10 }} />
      </Plot>
      {/* Bars across from the right edge: a reversed x. */}
      <Plot data={[{ v: 10 }, { v: 30 }]} y="v" yScale={{ type: "band" }} xScale={{ type: "linear", domain: [0, 40], reverse: true }} style={{ width: 200, height: 80 }}>
        <Bar />
      </Plot>
      {/* Bands from the right edge. */}
      <Plot
        testID="rows"
        data={[{ v: 1 }, { v: 2 }, { v: 3 }]}
        y="v"
        xScale={{ type: "band", reverse: true }}
        onHoverChange={({ index }) => hovered.set(index)}
        style={{ width: 300, height: 100 }}
      >
        <Bar />
        <Grid x={[0.5]} />
        <PlotAxis format={(v) => `r${v}`} labelStyle={{ width: 20, height: 10 }} />
      </Plot>
      {/* Points from the right edge, drawing in from there. */}
      <Plot data={[{ v: 1 }, { v: 2 }]} y="v" xScale={{ type: "point", reverse: true }} appearGeneration={1} motion={{ appear: { duration: 10000 } }} style={{ width: 100, height: 50 }}>
        <Line curve="linear" />
      </Plot>
      <Text>{`hover ${hovered()}`}</Text>
    </View>
  );
}

mount(() => <Window id="main"><App /></Window>);
"##;

/// A scale's `reverse` (visx's option, d3's range written backwards;
/// `gpui-base`'s `BarAlignment::Top` and `Right`): on a reversed linear y
/// the domain's smallest value is at the top edge, so bars and an area
/// grow down from it; on a reversed x the first row and the smallest
/// value are at the right edge, bars across grow leftward from it, and
/// the marks draw in from there. The grid, the axes' ticks, the hover's
/// nearest row and the arrow keys follow the scale: Left and Right move
/// to the row on their side of the screen, Home / End and screen
/// readers' increment keep the rows' order.
#[test]
fn base_plot_reversed_scales_run_from_the_other_edge() {
    use nsh_core::{
        keymap::{KeyMatch, Keymap, Keystroke},
        platform::Os,
    };
    let environment = Environment {
        os: Os::MacOs,
        ..Environment::default()
    };
    let (engine, rx) = start_in(BASE_PLOT_REVERSE, environment);
    let mut all = until_drawn(&rx, |d| path_points(&d.ops).first() == Some(&(108.0, -8.0)));
    all.extend(until(&rx, |b| shows(b, "r2")));
    all.extend(settle(&rx));
    let marks = plot_drawings(&all);
    let [
        (_, down),
        (_, area),
        (_, grid),
        (_, across),
        (_, rows),
        (_, row_grid),
        (_, line),
    ] = &marks[..]
    else {
        panic!("seven marks: {marks:?}")
    };
    // A reversed y (0 to 40 from the top, over 70 between the axis's
    // insets of 5, half its labels): bars from 0 near the top edge down to
    // their values; the area from there to its line.
    assert_eq!(
        bar_rects(&down.ops),
        [[0.0, 5.0, 100.0, 17.5], [100.0, 5.0, 100.0, 52.5]]
    );
    assert_eq!(
        path_points(&area.ops)[..4],
        [(50.0, 22.5), (150.0, 57.5), (150.0, 5.0), (50.0, 5.0)]
    );
    // The grid line at 10, 22.5 down (on the middle of a device pixel).
    let at = path_points(&grid.ops);
    assert!(
        at.len() == 2 && at.iter().all(|&(_, y)| (y - 22.5).abs() <= 0.5),
        "{at:?}"
    );
    // A reversed x (0 to 40 over 200, from the right): bars across grow
    // leftward from the right edge.
    assert_eq!(
        bar_rects(&across.ops),
        [[150.0, 0.0, 50.0, 40.0], [50.0, 40.0, 150.0, 40.0]]
    );
    // Reversed bands: the first row's at the right edge; the grid line
    // between the first two bands at 200.
    let starts = bar_rects(&rows.ops)
        .iter()
        .map(|r| (r[0], r[2]))
        .collect::<Vec<_>>();
    assert_eq!(starts, [(200.0, 100.0), (100.0, 100.0), (0.0, 100.0)]);
    let at = path_points(&row_grid.ops);
    assert!(
        at.len() == 2 && at.iter().all(|&(x, _)| (x - 200.0).abs() <= 0.5),
        "{at:?}"
    );
    // Points from the right edge, revealed from there (the appear's clip
    // starts past the right edge, by the canvas's bleed).
    assert_eq!(
        path_points(&line.ops),
        [(108.0, -8.0), (108.0, 58.0), (100.0, 50.0), (0.0, 0.0)]
    );

    // The axes' ticks: the y scale's 0 at the top, its 40 at the bottom;
    // the rows from the right.
    let parent_of = |all: &[MountBatch], child: u32| {
        all.iter()
            .flat_map(|b| b.items.iter())
            .find_map(|i| match i {
                MountItem::Insert {
                    parent, child: c, ..
                } if *c == child => Some(*parent),
                _ => None,
            })
            .unwrap()
    };
    let near = |all: &[MountBatch], text: &str, plot: &str, (x, y): (f32, f32)| {
        let id = all
            .iter()
            .rev()
            .find_map(|b| text_ids(b, text))
            .expect(text);
        let plot = test_view(all, plot);
        let f = frame_of(all, id).unwrap();
        let (mut lx, mut ly) = (f.origin.x.0, f.origin.y.0);
        let mut at = parent_of(all, id);
        while at != plot {
            let f = frame_of(all, at).unwrap();
            lx += f.origin.x.0;
            ly += f.origin.y.0;
            at = parent_of(all, at);
        }
        assert!(
            (lx - x).abs() <= 0.5 && (ly - y).abs() <= 0.5,
            "{text} at ({lx}, {ly}), not ({x}, {y})"
        );
    };
    near(&all, "y0", "down", (-20.0, 0.0));
    near(&all, "y40", "down", (-20.0, 70.0));
    near(&all, "r0", "rows", (240.0, 100.0));
    near(&all, "r1", "rows", (140.0, 100.0));
    near(&all, "r2", "rows", (40.0, 100.0));

    // The hover: the row nearest to the pointer, the last one at the left.
    let plot = test_view(&all, "rows");
    engine.control().dispatch_event(
        plot,
        EventKind::MouseMove,
        EventPayload::Mouse(nsh_core::MouseEvent::new(
            nsh_core::geometry::point(px(60.0), px(50.0)),
            nsh_core::geometry::point(px(60.0), px(50.0)),
            Default::default(),
            None,
        )),
    );
    all.extend(until(&rx, |b| shows(b, "hover 2")));

    // The keys: Right moves right on the screen, to the row before; Left
    // to the row after; Home to the first row; increment to the next.
    let keymap = |all: &[MountBatch]| -> Option<std::sync::Arc<Keymap>> {
        all.iter()
            .flat_map(|b| b.items.iter())
            .filter_map(|i| match i {
                MountItem::Keymap(k) => Some(k.clone()),
                _ => None,
            })
            .next_back()
    };
    let press = |all: &[MountBatch], key: &str| {
        let found = match keymap(all) {
            Some(k) => find_in_any(&k, Keystroke::parse(key, Os::MacOs).unwrap()),
            None => KeyMatch::None,
        };
        let KeyMatch::Fire(id) = found else {
            panic!("{key} is not bound")
        };
        engine.control().dispatch_event(
            ROOT_ID,
            EventKind::KeyCommand,
            EventPayload::Value(PayloadValue::Number(f64::from(id))),
        );
    };
    engine
        .control()
        .dispatch_event(plot, EventKind::Focus, EventPayload::None);
    all.extend(until(&rx, |b| {
        b.items.iter().any(|i| matches!(i, MountItem::Keymap(_)))
    }));
    press(&all, "right");
    all.extend(until(&rx, |b| shows(b, "hover 1")));
    press(&all, "home");
    all.extend(until(&rx, |b| shows(b, "hover 0")));
    press(&all, "left");
    all.extend(until(&rx, |b| shows(b, "hover 1")));
    engine.control().dispatch_event(
        plot,
        EventKind::AccessibilityAction,
        EventPayload::Map(vec![("actionName", PayloadValue::Str("increment".into()))]),
    );
    all.extend(until(&rx, |b| shows(b, "hover 2")));
}

const BASE_PLOT_TREEMAP: &str = r##"import { mount, signal, Text, View } from "nsh";
import { Plot, Treemap } from "nsh/base/plot";
import { Window } from "nsh/desktop";

type Node = { id: string; parent?: string; name: string; cap?: number };

const rows: Node[] = [
  { id: "tech", name: "Tech" },
  { id: "fin", name: "Finance" },
  { id: "AAPL", parent: "tech", name: "Apple", cap: 60 },
  { id: "MSFT", parent: "tech", name: "Microsoft", cap: 20 },
  { id: "JPM", parent: "fin", name: "JPMorgan", cap: 20 },
  { id: "ZERO", parent: "fin", name: "Zero", cap: 0 },
  { id: "LOSS", parent: "fin", name: "Loss", cap: -5 },
];

function App() {
  const hovered = signal<number | null>(null);
  return (
    <View>
      <Plot
        testID="plot"
        data={rows}
        onHoverChange={({ index }) => hovered.set(index)}
        style={{ width: 300, height: 100 }}
      >
        <Treemap
          id="id"
          parent="parent"
          value="cap"
          paddingInner={[2, 1]}
          paddingTop={20}
          label="name"
          valueLabel={(_: Node, value: number) => `v${value}`}
          groupLabel="name"
          inactiveOpacity={0.4}
          hoverClass="outline-2"
        />
      </Plot>
      <Text>{`hover ${hovered()}`}</Text>
    </View>
  );
}

mount(() => <Window id="main"><App /></Window>);
"##;

/// `nsh/base/plot`'s `Treemap` (d3's `treemap` of a `stratify`
/// hierarchy, squarified): the leaves' areas follow their values, a
/// group's is its leaves' sum, the gaps run between siblings only, a leaf
/// of 0 or below 0 takes no area, and the bands at the groups' tops hold
/// their names. The pointer finds the leaf under it, and the group in its
/// band; the arrows step to the leaf beside on the screen.
#[test]
fn base_plot_treemap_lays_out_hovers_and_steps() {
    use nsh_core::{
        canvas::{CanvasOp, Num, PathOp},
        geometry::point,
        keymap::{KeyMatch, Keymap, Keystroke},
        platform::Os,
    };
    let environment = Environment {
        os: Os::MacOs,
        ..Environment::default()
    };
    let (engine, rx) = start_in(BASE_PLOT_TREEMAP, environment);
    let mut all = until(&rx, |b| shows(b, "v60"));
    all.extend(settle(&rx));
    // One canvas of leaves: Apple, Microsoft and JPMorgan, none for the
    // leaves of 0 and below.
    let rects: Vec<[f32; 4]> = plot_drawings(&all)
        .iter()
        .flat_map(|(_, d)| d.ops.iter())
        .filter_map(|op| match op {
            CanvasOp::Path(PathOp::Rect(r)) => Some(r.map(|n| match n {
                Num::Const(v) => v,
                _ => f32::NAN,
            })),
            _ => None,
        })
        .collect();
    assert_eq!(rects.len(), 3, "{rects:?}");
    // Tech (80) on the left, Finance (20) right of a 2-point gap; each
    // group's band of 20 above its leaves.
    let area = |r: &[f32; 4]| r[2] * r[3];
    let total: f32 = rects.iter().map(area).sum();
    assert!(rects.iter().all(|r| r[1] >= 20.0), "{rects:?}");
    let apple = rects
        .iter()
        .copied()
        .fold([0.0; 4], |a, r| match area(&r) > area(&a) {
            true => r,
            false => a,
        });
    assert_eq!((apple[0], apple[1]), (0.0, 20.0), "{rects:?}");
    assert!(total > 0.0 && area(&apple) / total > 0.55, "{rects:?}");
    for text in ["Tech", "Finance", "Apple", "Microsoft", "JPMorgan", "v60"] {
        assert!(all.iter().any(|b| text_ids(b, text).is_some()), "{text}");
    }
    assert!(!all.iter().any(|b| text_ids(b, "Zero").is_some()));

    let plot = test_view(&all, "plot");
    let hover = |x: f32, y: f32| {
        engine.control().dispatch_event(
            plot,
            EventKind::MouseMove,
            EventPayload::Mouse(nsh_core::MouseEvent::new(
                point(px(x), px(y)),
                point(px(x), px(y)),
                Default::default(),
                None,
            )),
        )
    };
    // In Tech's band: the group; over Apple: its row.
    hover(10.0, 5.0);
    all.extend(until(&rx, |b| shows(b, "hover 0")));
    hover(apple[0] + 5.0, apple[1] + 5.0);
    all.extend(until(&rx, |b| shows(b, "hover 2")));
    engine.control().dispatch_event(
        plot,
        EventKind::MouseLeave,
        EventPayload::Mouse(nsh_core::MouseEvent::default()),
    );
    all.extend(until(&rx, |b| shows(b, "hover null")));

    // The keys: Home to the first leaf (Apple), Right to the leaf beside
    // it, End to the last.
    let keymap = |all: &[MountBatch]| -> Option<std::sync::Arc<Keymap>> {
        all.iter()
            .flat_map(|b| b.items.iter())
            .filter_map(|i| match i {
                MountItem::Keymap(k) => Some(k.clone()),
                _ => None,
            })
            .next_back()
    };
    let press = |all: &[MountBatch], key: &str| {
        let found = keymap(all).map_or(KeyMatch::None, |k| {
            find_in_any(&k, Keystroke::parse(key, Os::MacOs).unwrap())
        });
        let KeyMatch::Fire(id) = found else {
            panic!("{key} is not bound")
        };
        engine.control().dispatch_event(
            ROOT_ID,
            EventKind::KeyCommand,
            EventPayload::Value(PayloadValue::Number(f64::from(id))),
        );
    };
    engine
        .control()
        .dispatch_event(plot, EventKind::Focus, EventPayload::None);
    all.extend(until(&rx, |b| {
        b.items.iter().any(|i| matches!(i, MountItem::Keymap(_)))
    }));
    press(&all, "home");
    all.extend(until(&rx, |b| shows(b, "hover 2")));
    press(&all, "end");
    all.extend(until(&rx, |b| shows(b, "hover 4")));
    press(&all, "left");
    all.extend(until(&rx, |b| shows(b, "hover 2") || shows(b, "hover 3")));
}

fn is_component(item: &MountItem, component: &str) -> bool {
    matches!(item, MountItem::Component { name, .. } if &**name == component)
}

/// The first id of `component` mounted in `batches`.
fn component_id(batches: &[MountBatch], component: &str) -> Option<u32> {
    batches
        .iter()
        .flat_map(|batch| &batch.items)
        .find_map(|item| match item {
            MountItem::Component { id, name } if &**name == component => Some(*id),
            _ => None,
        })
}

/// The values the props of element `id` last took in `batches`.
fn component_prop(batches: &[MountBatch], id: u32, key: &str) -> Option<serde_json::Value> {
    batches
        .iter()
        .flat_map(|batch| &batch.items)
        .filter_map(|item| match item {
            MountItem::ComponentProps { id: c, props } if *c == id => Some(props),
            _ => None,
        })
        .flatten()
        .rfind(|(name, _)| &**name == key)
        .and_then(|(_, value)| value.clone())
}

const MENU_BUTTON: &str = r#"import { mount, signal, Text, View } from "nsh";
import { MenuButton } from "nsh/base";
import { Window } from "nsh/desktop";
const chosen = signal("none");
const dark = signal(false);
const unread = signal(false);
mount(() => <Window id="main"><View>
  <MenuButton accessibilityLabel="Account" title="me@example.com"
    accessibilityHint={dark() ? undefined : "Choose an appearance"}
    items={[
      { id: "settings", label: "Settings", icon: "gearshape" },
      { id: "unread", label: "Unread", checked: unread(), closeOnSelect: false },
      { id: "", label: "Appearance", inline: true, singleSelection: true, items: [
        { id: "light", label: "Light", checked: !dark() },
        { id: "dark", label: "Dark", checked: dark() },
      ] },
    ]}
    onSelect={({ id }) => {
      chosen.set(id);
      if (id === "dark") dark.set(true);
      if (id === "unread") unread.set(!unread());
    }}>
    <Text>Account</Text>
  </MenuButton>
  <Text>{`Chosen: ${chosen()}`}</Text>
</View></Window>);
"#;

/// `nsh/base`'s `MenuButton` covers its content with the system's button on
/// iOS and Android: the menu's items, title and label reach it as data, a
/// chosen item comes back as `onSelect({ id })`, and the new checks reach
/// the same button. A section of one choice says so, and an item that keeps
/// the menu open, whose choice is reported alike.
#[test]
fn the_menu_button_gives_the_mobile_systems_their_menu_and_reports_the_choice() {
    use nsh_core::platform::{MENU_BUTTON_COMPONENT, Os};

    for os in [Os::Ios, Os::Android] {
        let (engine, rx) = start_in(
            MENU_BUTTON,
            Environment {
                os,
                ..Environment::default()
            },
        );
        let initial = until(&rx, |batch| shows(batch, "Chosen: none"));
        assert!(
            initial.iter().any(|batch| shows(batch, "Account")),
            "the content shows"
        );
        let button = component_id(&initial, MENU_BUTTON_COMPONENT).expect("the system's button");
        let menu = |unread: bool, dark: bool| {
            serde_json::json!([
                { "id": "settings", "label": "Settings", "icon": "gearshape" },
                { "id": "unread", "label": "Unread", "checked": unread, "closeOnSelect": false },
                { "id": "", "label": "Appearance", "inline": true, "singleSelection": true, "items": [
                    { "id": "light", "label": "Light", "checked": !dark },
                    { "id": "dark", "label": "Dark", "checked": dark },
                ] },
            ])
        };
        assert_eq!(
            component_prop(&initial, button, "items"),
            Some(menu(false, false))
        );
        assert_eq!(
            component_prop(&initial, button, "title"),
            Some(serde_json::json!("me@example.com"))
        );
        assert_eq!(
            component_prop(&initial, button, "accessibilityLabel"),
            Some(serde_json::json!("Account"))
        );
        assert_eq!(
            component_prop(&initial, button, "accessibilityHint"),
            Some(serde_json::json!("Choose an appearance"))
        );
        let choose = |event: &str, id: &str| {
            engine.control().dispatch_event(
                button,
                EventKind::NativeEvent,
                EventPayload::Native {
                    name: event.into(),
                    data: serde_json::json!(id),
                },
            );
        };
        choose("selectOpen", "unread");
        let updates = until(&rx, |batch| shows(batch, "Chosen: unread"));
        assert_eq!(
            component_prop(&updates, button, "items"),
            Some(menu(true, false))
        );
        choose("select", "dark");
        let updates = until(&rx, |batch| shows(batch, "Chosen: dark"));
        assert_eq!(
            component_prop(&updates, button, "items"),
            Some(menu(true, true))
        );
        assert_eq!(
            component_prop(&updates, button, "accessibilityHint"),
            Some(serde_json::Value::Null)
        );
    }
}

/// On the desktops the content is a button of its own (the items show as
/// the platform's context menu when it is pressed): no system component.
#[test]
fn the_menu_button_is_a_plain_button_on_the_desktops() {
    use nsh_core::platform::{MENU_BUTTON_COMPONENT, Os};

    let os = Os::MacOs;
    let (_engine, rx) = start_in(
        MENU_BUTTON,
        Environment {
            os,
            ..Environment::default()
        },
    );
    let batches = until(&rx, |batch| shows(batch, "Chosen: none"));
    assert!(
        batches.iter().any(|batch| shows(batch, "Account")),
        "{os:?}"
    );
    assert!(
        !batches.iter().any(|b| b
            .items
            .iter()
            .any(|i| is_component(i, MENU_BUTTON_COMPONENT))),
        "{os:?}"
    );
}

const SYSTEM_CONTEXT_MENU: &str = r#"import { mount, signal, Text, View } from "nsh";
import { ContextMenu, MenuItem } from "nsh/base";
import { Window } from "nsh/desktop";
const chosen = signal("none");
const pinned = signal(false);
mount(() => <Window id="main"><View>
  <ContextMenu title="Notes.txt"
    items={[
      { id: "pin", label: "Pin", icon: "pin", checked: pinned() },
      { id: "", label: "", inline: true, items: [
        { id: "delete", label: "Delete", icon: "trash", destructive: true },
      ] },
    ]}
    onOpenChange={({ open, reason }) => chosen.set(`${open} ${reason}`)}
    onSelect={({ id }) => { chosen.set(id); if (id === "pin") pinned.set(true); }}
    trigger={<View><Text>Note row</Text></View>}>
    <MenuItem><Text>Drawn pin</Text></MenuItem>
  </ContextMenu>
  <Text>{`Chosen: ${chosen()}`}</Text>
</View></Window>);
"#;

/// `nsh/base`'s `ContextMenu` given `items` is the system's context menu on
/// iOS and Android: the items and title reach its component as data, its openings and
/// the chosen item come back as `onOpenChange` and `onSelect({ id })`, and
/// the new checks reach the same component.
#[test]
fn a_context_menu_with_items_gives_the_mobile_systems_their_menu_and_reports_the_choice() {
    use nsh_core::platform::{CONTEXT_MENU_COMPONENT, Os};

    for os in [Os::Ios, Os::Android] {
        let (engine, rx) = start_in(
            SYSTEM_CONTEXT_MENU,
            Environment {
                os,
                ..Environment::default()
            },
        );
        let initial = until(&rx, |batch| shows(batch, "Chosen: none"));
        assert!(
            initial.iter().any(|batch| shows(batch, "Note row")),
            "the trigger shows"
        );
        let menu = component_id(&initial, CONTEXT_MENU_COMPONENT).expect("the system's menu");
        let items = |pinned: bool| {
            serde_json::json!([
                { "id": "pin", "label": "Pin", "icon": "pin", "checked": pinned },
                { "id": "", "label": "", "inline": true, "items": [
                    { "id": "delete", "label": "Delete", "icon": "trash", "destructive": true },
                ] },
            ])
        };
        assert_eq!(component_prop(&initial, menu, "items"), Some(items(false)));
        assert_eq!(
            component_prop(&initial, menu, "title"),
            Some(serde_json::json!("Notes.txt"))
        );
        let native = |name: &str, data: serde_json::Value| {
            engine.control().dispatch_event(
                menu,
                EventKind::NativeEvent,
                EventPayload::Native {
                    name: name.into(),
                    data,
                },
            );
        };
        native("open", serde_json::json!("touch"));
        until(&rx, |batch| shows(batch, "Chosen: true longPress"));
        native("select", serde_json::json!("pin"));
        let updates = until(&rx, |batch| shows(batch, "Chosen: pin"));
        assert_eq!(component_prop(&updates, menu, "items"), Some(items(true)));
    }
}

/// On the desktops a context menu's items are not used: its children are
/// the menu, and no system component is made.
#[test]
fn a_context_menu_draws_its_children_on_the_desktops() {
    use nsh_core::platform::{CONTEXT_MENU_COMPONENT, Os};

    let os = Os::MacOs;
    let (_engine, rx) = start_in(
        SYSTEM_CONTEXT_MENU,
        Environment {
            os,
            ..Environment::default()
        },
    );
    let batches = until(&rx, |batch| shows(batch, "Chosen: none"));
    assert!(
        batches.iter().any(|batch| shows(batch, "Note row")),
        "{os:?}"
    );
    assert!(
        !batches.iter().any(|b| b
            .items
            .iter()
            .any(|i| is_component(i, CONTEXT_MENU_COMPONENT))),
        "{os:?}"
    );
}

const ORDERED: &str = r#"import { mount, signal, Text, View } from "nsh";
import { Button } from "nsh/base";

function App() {
  const log = signal<string[]>([]);
  const note = (s: string) => log.update((l) => [...l, s]);
  return (
    <View>
      <View
        testID="hold"
        style={{ height: 20 }}
        onPress={() => {
          // Busy, so the next inputs reach the engine in one batch.
          const until = Date.now() + 300;
          while (Date.now() < until) {}
          note("hold");
        }}
      />
      <Button title="Press" onPress={() => note("button")} />
      <View testID="after" style={{ height: 20 }} onPress={() => note("after")} />
      <Text>{"log " + log().join("|")}</Text>
    </View>
  );
}

mount(App);
"#;

/// A Rust component's event and a plain view's that come after it in the
/// same batch of input reach JS in the order they happened (#4256).
#[test]
fn a_components_event_reaches_js_before_a_later_plain_event_in_one_batch() {
    let (engine, rx) = start(ORDERED);
    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first frame");
    let test_id = |wanted: &str| {
        first
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some(wanted) => {
                    Some(*id)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("{wanted} is mounted"))
    };
    let (hold, after) = (test_id("hold"), test_id("after"));
    let button = first
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events }
                if events.contains(EventKind::Press) && *id != hold && *id != after =>
            {
                Some(*id)
            }
            _ => None,
        })
        .expect("the button");
    let control = engine.control();
    control.dispatch_event(hold, EventKind::Press, EventPayload::None);
    // JS is busy in the hold's handler: both presses wait in one batch.
    std::thread::sleep(Duration::from_millis(100));
    control.dispatch_event(button, EventKind::Press, EventPayload::None);
    control.dispatch_event(after, EventKind::Press, EventPayload::None);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut last = String::new();
    while last.matches('|').count() < 2 {
        let batch = rx.recv_deadline(deadline).expect("the three presses' log");
        if let Some(text) = batch.items.iter().find_map(|i| match i {
            MountItem::Text { text, .. } if text.text.starts_with("log ") => Some(&text.text),
            _ => None,
        }) {
            last = text.clone();
        }
    }
    assert_eq!(last, "log hold|button|after");
}

const BASE_BUTTON_FOCUS: &str = r#"import { mount, signal, Text, View } from "nsh";
import { Button } from "nsh/base";

function App() {
  const log = signal<string[]>([]);
  const note = (s: string) => log.update((l) => [...l, s]);
  return (
    <View>
      <Button testID="save" onFocusIn={() => note("in")} onFocusOut={() => note("out")}>
        <Text>Save</Text>
      </Button>
      <View testID="c" focusable style={{ height: 20 }} />
      <Text>{"log " + log().join("|")}</Text>
    </View>
  );
}

mount(App);
"#;

/// A Rust component's host hears `onFocusIn` / `onFocusOut` as a view
/// does: the app acts on the keyboard focus reaching the control itself.
#[test]
fn a_component_host_hears_the_focus_come_in_and_leave() {
    let (engine, rx) = start(BASE_BUTTON_FOCUS);
    let first = until(&rx, |b| shows(b, "log "));
    let id = |wanted: &str| -> nsh_core::NodeId {
        first
            .iter()
            .flat_map(|b| &b.items)
            .find_map(|i| match i {
                MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some(wanted) => {
                    Some(*id)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("{wanted} is mounted"))
    };
    let (save, c) = (id("save"), id("c"));
    let control = engine.control();
    control.set_states(save, nsh_core::tailwind::state::FOCUSED);
    control.dispatch_event(save, EventKind::Focus, EventPayload::None);
    assert!(shows(
        until(&rx, |b| shows(b, "log in")).last().unwrap(),
        "log in"
    ));
    control.set_states(save, 0);
    control.dispatch_event(save, EventKind::Blur, EventPayload::None);
    control.set_states(c, nsh_core::tailwind::state::FOCUSED);
    control.dispatch_event(c, EventKind::Focus, EventPayload::None);
    assert!(shows(
        until(&rx, |b| shows(b, "log in|out")).last().unwrap(),
        "log in|out"
    ));
}

const BUTTON_STATE: &str = r##"import { mount, signal, Text } from "nsh";
import { Button } from "nsh/base";

const on = signal(false);

mount(() => (
  <Button
    testID="bold"
    selected={on()}
    accessibilityState={{ pressed: on() }}
    onPress={() => on.set(!on())}
  >
    <Text>{on() ? "Bold on" : "Bold off"}</Text>
  </Button>
));
"##;

/// A `Button`'s own `accessibilityState` (a toggle's `pressed`) stays
/// beside its `selected` prop when either changes: binding the props'
/// state alone dropped the app's (#5896).
#[test]
fn a_buttons_own_state_is_kept_beside_its_props() {
    use nsh_core::Checked;
    let (engine, rx) = start(BUTTON_STATE);
    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first frame");
    let state = |batches: &[MountBatch]| {
        batches
            .iter()
            .rev()
            .flat_map(|b| b.items.iter().rev())
            .find_map(|i| match i {
                MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some("bold") => {
                    Some((*id, props.accessibility.state))
                }
                _ => None,
            })
            .expect("bold")
    };
    let (bold, s) = state(std::slice::from_ref(&first));
    assert_eq!((s.selected, s.pressed), (false, Some(Checked::False)));
    let press = || {
        engine
            .control()
            .dispatch_event(bold, EventKind::Press, EventPayload::None)
    };
    press();
    let pressed = until(&rx, |b| shows(b, "Bold on"));
    let (_, s) = state(&pressed);
    assert_eq!((s.selected, s.pressed), (true, Some(Checked::True)));
    press();
    let released = until(&rx, |b| shows(b, "Bold off"));
    let (_, s) = state(&released);
    assert_eq!((s.selected, s.pressed), (false, Some(Checked::False)));
}

const POPUP_PLATFORM: &str = r##"import { mount, Text, View } from "nsh";
import { Menu, MenuItem, Popover, Select } from "nsh/base";
import { Window } from "nsh/desktop";

const macos = { backdrop: { material: "menu", blending: "behindWindow" } } as const;
const windows = { backdrop: { material: "blur" } } as const;

function App() {
  return (
    <View style={{ gap: 8 }}>
      <Popover
        open
        popupMacos={macos}
        popupWindows={windows}
        trigger={<View><Text>PopoverTrigger</Text></View>}
      >
        <Text>PopoverBody</Text>
      </Popover>
      <Select
        open
        items={[{ value: "kiwi", title: "Kiwi" }]}
        popupMacos={macos}
        popupWindows={windows}
        trigger={<View style={{ height: 30, width: 100 }}><Text>SelectTrigger</Text></View>}
      />
      <Menu
        open
        popupMacos={macos}
        popupWindows={windows}
        trigger={<View><Text>MenuTrigger</Text></View>}
      >
        <MenuItem><Text>MenuBody</Text></MenuItem>
      </Menu>
      <Popover open trigger={<View><Text>PlainTrigger</Text></View>}>
        <Text>PlainBody</Text>
      </Popover>
    </View>
  );
}

mount(() => <Window id="main"><App /></Window>);
"##;

/// `popupMacos` and `popupWindows` from TSX reach the view a base popup
/// builds, as a view's `macos={{ backdrop }}` and `windows={{ backdrop }}`
/// do: a popover's popup, a select's list and a menu's popup; a popup
/// without them has none.
#[test]
fn base_popups_take_platform_view_props_from_tsx() {
    use nsh_core::{
        MacOsBackdrop, MacOsBackdropBlending, MacOsBackdropMaterial, NodeId, WindowsBackdrop,
    };
    let (_engine, rx) = start_in(
        POPUP_PLATFORM,
        Environment {
            os: nsh_engine::Os::Windows,
            ..Environment::default()
        },
    );
    let wanted = ["PopoverBody", "Kiwi", "MenuBody", "PlainBody"];
    let mut seen: Vec<MountBatch> = Vec::new();
    let all_shown = |seen: &[MountBatch]| wanted.iter().all(|w| seen.iter().any(|b| shows(b, w)));
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !all_shown(&seen) && std::time::Instant::now() < deadline {
        if let Ok(batch) = rx.recv_timeout(Duration::from_millis(500)) {
            seen.push(batch);
        }
    }
    // A little more for the styles mounted after the texts.
    seen.extend(settle(&rx));
    let parents = |child: NodeId| -> Vec<NodeId> {
        seen.iter()
            .flat_map(|b| b.items.iter())
            .filter_map(|i| match i {
                MountItem::Insert {
                    parent, child: c, ..
                } if *c == child => Some(*parent),
                _ => None,
            })
            .collect()
    };
    let style_of = |id: NodeId| {
        seen.iter()
            .flat_map(|b| b.items.iter())
            .filter_map(|i| match i {
                MountItem::ViewStyle { id: v, style } if *v == id => Some(style.clone()),
                _ => None,
            })
            .next_back()
    };
    // The popup: the nearest view above the text whose style has a
    // backdrop (the rows sit in the base's own views inside it).
    let backdrops_above = |text: &str| {
        let id = seen
            .iter()
            .find_map(|b| text_ids(b, text))
            .unwrap_or_else(|| panic!("{text} is shown"));
        let mut at = vec![id];
        for _ in 0..12 {
            let mut next = Vec::new();
            for node in at {
                for parent in parents(node) {
                    if let Some(style) = style_of(parent)
                        && (style.macos_backdrop.is_some() || style.windows_backdrop.is_some())
                    {
                        return (style.macos_backdrop, style.windows_backdrop);
                    }
                    next.push(parent);
                }
            }
            at = next;
        }
        (None, None)
    };
    let mut macos = MacOsBackdrop::default();
    macos.material = MacOsBackdropMaterial::Menu;
    macos.blending = MacOsBackdropBlending::BehindWindow;
    for text in ["PopoverBody", "Kiwi", "MenuBody"] {
        assert_eq!(
            backdrops_above(text),
            (Some(macos), Some(WindowsBackdrop::default())),
            "{text}'s popup takes both"
        );
    }
    assert_eq!(
        backdrops_above("PlainBody"),
        (None, None),
        "none given, none taken"
    );
}

#[cfg(debug_assertions)]
#[test]
fn signal_writes_in_effects_name_the_app_source_line() {
    crate::logs::capture();
    let (_engine, rx) = start(
        r#"import { effect, mount, signal, Text } from "nsh";
console.log("effect write site app starts");
const source = signal("one");
const copy = signal("");
effect(() => copy.set(source()));
mount(() => <Text>{() => copy() === "two" ? "Copied" : "Ready"}</Text>);
setTimeout(() => source.set("two"), 0);
"#,
    );
    until(&rx, |b| shows(b, "Copied"));
    let warned = crate::logs::lines_containing_on_thread_of(
        "effect write site app starts",
        "a signal was written in",
    );
    assert_eq!(warned.len(), 1, "{warned:?}");
    // The bundle's location is mapped back to the app's file and line.
    assert!(warned[0].contains(".tsx:5:"), "{warned:?}");
}
