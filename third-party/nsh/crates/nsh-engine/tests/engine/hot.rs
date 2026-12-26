//! End-to-end hot module replacement: bundle a small app for development,
//! edit its modules and apply the updates in place.

use std::{path::Path, time::Duration};

use crossbeam_channel::{Receiver, Sender};
use nsh_core::{
    ApproxTextEngine, EventKind, EventPayload, MountBatch, MountItem, NodeId, Size, geometry::px,
};
use nsh_engine::{Bundle, Engine, EngineConfig, HotUpdate, MountSink};

struct ChannelSink(Sender<MountBatch>, Sender<()>, Sender<String>);

impl MountSink for ChannelSink {
    fn submit(&self, batch: MountBatch) {
        let _ = self.0.send(batch);
    }

    fn hot_update_failed(&self) {
        let _ = self.1.send(());
    }

    fn report_error(&self, message: &str) {
        let _ = self.2.send(message.to_owned());
    }
}

const APP: &str = r#"
import { Image, mount, signal, Text, View } from "nsh";
import { Counter } from "./Counter";
import dot from "./dot.png";

function App() {
  const n = signal(0);
  return <View><Image src={dot} /><Text onPress={() => n.set(n() + 1)}>app {n()}</Text><Counter /></View>;
}

mount(App);
"#;

const COUNTER: &str = r#"
import { signal, Text } from "nsh";
import { greeting } from "./words";

export function Counter() {
  const c = signal(0);
  return <Text onPress={() => c.set(c() + 1)}>{greeting} {c()}</Text>;
}
"#;

const WORDS: &str = r#"export const greeting = "counter";"#;

/// The text views on screen: the latest text of each, and the tree.
#[derive(Default)]
struct Screen {
    texts: std::collections::BTreeMap<NodeId, String>,
    parents: std::collections::HashMap<NodeId, NodeId>,
}

impl Screen {
    fn apply(&mut self, batch: &MountBatch) {
        for item in &batch.items {
            match item {
                MountItem::Text { id, text, .. } => {
                    self.texts.insert(*id, text.text.clone());
                }
                MountItem::Insert { parent, child, .. } => {
                    self.parents.insert(*child, *parent);
                }
                MountItem::Remove { id } | MountItem::Delete { id } => {
                    self.parents.remove(id);
                }
                _ => {}
            }
        }
    }

    /// Texts attached to the root.
    fn shown(&self) -> Vec<(NodeId, &str)> {
        let attached = |mut id: NodeId| loop {
            if id == nsh_core::ROOT_ID {
                return true;
            }
            match self.parents.get(&id) {
                Some(&p) => id = p,
                None => return false,
            }
        };
        self.texts
            .iter()
            .filter(|(id, _)| attached(**id))
            .map(|(id, t)| (*id, t.as_str()))
            .collect()
    }

    fn find(&self, prefix: &str) -> Option<NodeId> {
        self.shown()
            .into_iter()
            .find(|(_, t)| t.starts_with(prefix))
            .map(|(id, _)| id)
    }

    fn texts(&self) -> Vec<String> {
        let mut t: Vec<String> = self
            .shown()
            .into_iter()
            .map(|(_, t)| t.to_owned())
            .collect();
        t.sort();
        t
    }
}

fn drain(rx: &Receiver<MountBatch>, screen: &mut Screen) {
    while let Ok(batch) = rx.recv_timeout(Duration::from_millis(300)) {
        screen.apply(&batch);
    }
}

fn update(dir: &Path, previous: &mut nsh_bundler::HotBundle, n: u32) -> Option<HotUpdate> {
    let next =
        nsh_bundler::bundle_hot(&dir.join("App.tsx"), &[nsh_base::registry().into()]).unwrap();
    let patch = next.patch(previous);
    *previous = next;
    match patch {
        nsh_bundler::HotPatch::Update { code, source_map } => Some(HotUpdate {
            name: format!("hot-{n}.js"),
            code,
            source_map: source_map.map(Into::into),
        }),
        other => panic!("expected an update, got {other:?}"),
    }
}

#[test]
fn edits_replace_modules_and_keep_unrelated_state() {
    let dir = std::env::temp_dir().join(format!("nsh-hot-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("App.tsx"), APP).unwrap();
    std::fs::write(dir.join("Counter.tsx"), COUNTER).unwrap();
    std::fs::write(dir.join("words.ts"), WORDS).unwrap();
    // A 1x1 PNG: asset modules are part of development bundles too.
    std::fs::write(
        dir.join("dot.png"),
        [
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, 0x49, 0x48, 0x44, 0x52,
            0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 0x1f, 0x15, 0xc4, 0x89, 0, 0, 0, 0x0d, 0x49,
            0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0, 1, 0, 0, 5, 0, 1, 0x0d, 0x0a, 0x2d, 0xb4, 0, 0,
            0, 0, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ],
    )
    .unwrap();

    let mut bundle =
        nsh_bundler::bundle_hot(&dir.join("App.tsx"), &[nsh_base::registry().into()]).unwrap();
    let (code, map) = bundle.script();
    // As `nsh dev` compiles it: without the functions' source text.
    let bytecode =
        nsh_js::compile_bytecode_with(&code, nsh_js::Strip::Source, &[nsh_base::registry().into()])
            .unwrap();
    let (tx, rx) = crossbeam_channel::unbounded();
    let (failed_tx, failed) = crossbeam_channel::unbounded();
    let (errors_tx, errors) = crossbeam_channel::unbounded();
    let config = EngineConfig {
        // SAFETY: compiled just now by this runtime.
        app: nsh_engine::App::Js(
            unsafe { Bundle::bytecode(bytecode) }.with_source_map(map.unwrap()),
        ),
        viewport: Size::new(px(390.0), px(844.0)),
        trace: false,
        content_culling: false,
        network: None,
        websocket: None,
        refuse_connections: None,
        filesystem: None,
        assets: None,
        environment: Default::default(),
        header_heights: (nsh_core::Points(44.0), nsh_core::Points(96.0)),
        limits: nsh_engine::Limits::default(),
        ui_sets: Vec::new(),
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
    };
    let engine = Engine::start(
        config,
        || ApproxTextEngine,
        ChannelSink(tx, failed_tx, errors_tx),
    )
    .unwrap();
    crate::wait_until(|| !rx.is_empty());
    let control = engine.control();
    let mut screen = Screen::default();
    drain(&rx, &mut screen);
    assert_eq!(screen.texts(), ["app 0", "counter 0"]);

    // Some state in both components.
    let press = |id| control.dispatch_event(id, EventKind::Press, EventPayload::None);
    press(screen.find("app").unwrap());
    press(screen.find("app").unwrap());
    press(screen.find("counter").unwrap());
    drain(&rx, &mut screen);
    assert_eq!(screen.texts(), ["app 2", "counter 1"]);

    // A component edit: only that component renders again.
    std::fs::write(
        dir.join("Counter.tsx"),
        COUNTER.replace("{greeting} {c()}", "{greeting}: {c()}"),
    )
    .unwrap();
    control.hot_update(update(&dir, &mut bundle, 1).unwrap());
    drain(&rx, &mut screen);
    assert_eq!(screen.texts(), ["app 2", "counter: 0"]);

    // A plain module edit reaches the components that import it.
    press(screen.find("counter").unwrap());
    std::fs::write(dir.join("words.ts"), WORDS.replace("counter", "taps")).unwrap();
    control.hot_update(update(&dir, &mut bundle, 2).unwrap());
    drain(&rx, &mut screen);
    assert_eq!(screen.texts(), ["app 2", "taps: 0"]);

    // An edit of the root component renders it again, and what it renders:
    // their own state starts afresh.
    std::fs::write(dir.join("App.tsx"), APP.replace("app {n()}", "app! {n()}")).unwrap();
    control.hot_update(update(&dir, &mut bundle, 3).unwrap());
    drain(&rx, &mut screen);
    assert_eq!(screen.texts(), ["app! 0", "taps: 0"]);

    // A component that throws reports the error and renders nothing; the
    // fix renders it again.
    let counter = COUNTER.replace("{greeting} {c()}", "{greeting}: {c()}");
    let broken = counter.replace(
        "const c = signal(0);",
        "const c = signal(0);\n  if (c() === 0) throw new Error(\"broken counter\");",
    );
    std::fs::write(dir.join("Counter.tsx"), &broken).unwrap();
    control.hot_update(update(&dir, &mut bundle, 4).unwrap());
    drain(&rx, &mut screen);
    assert_eq!(screen.texts(), ["app! 0"]);
    let error = errors.try_recv().expect("the error is reported");
    assert!(error.contains("broken counter"), "{error}");
    assert!(error.contains("Counter.tsx:"), "not symbolicated: {error}");
    std::fs::write(dir.join("Counter.tsx"), &counter).unwrap();
    control.hot_update(update(&dir, &mut bundle, 5).unwrap());
    drain(&rx, &mut screen);
    assert_eq!(screen.texts(), ["app! 0", "taps: 0"]);
    assert!(failed.try_recv().is_err(), "no update needed a reload");

    // A native module the running bundle does not import: a reload.
    std::fs::write(
        dir.join("Counter.tsx"),
        format!(
            "import {{ isAvailable }} from \"nsh/desktop\";\nconsole.log(isAvailable);\n{counter}"
        ),
    )
    .unwrap();
    let next =
        nsh_bundler::bundle_hot(&dir.join("App.tsx"), &[nsh_base::registry().into()]).unwrap();
    assert!(matches!(next.patch(&bundle), nsh_bundler::HotPatch::Reload));
    let _ = std::fs::remove_dir_all(&dir);
}

const NAV_APP: &str = r#"
import { mount, signal, Text, View } from "nsh";
import { NavPage, NavStack, createNavStack } from "nsh/base";

type Route = { name: string };
const nav = createNavStack<Route>([{ name: "home" }]);
const taps = signal(0);

function Label(props: { route: string }) {
  return <Text>label {props.route}</Text>;
}

function Local() {
  const c = signal(0);
  return <Text onPress={() => c.set(c() + 1)}>local {c()}</Text>;
}

function App() {
  return (
    <View style={{ flex: 1 }}>
    <Local />
    <NavStack state={nav} style={{ flex: 1 }}>
      {(route) => (
        <NavPage title={route.name}>
          <View>
            <Text onPress={() => nav.push({ name: `page${nav.routes().length}` })}>push {route.name}</Text>
            <Text onPress={() => taps.set(taps() + 1)}>taps {taps()}</Text>
            <Label route={route.name} />
          </View>
        </NavPage>
      )}
    </NavStack>
    </View>
  );
}

MOUNT
"#;

/// Edits of the entry keep the mounted tree, the top-level signals and the
/// navigator's screens, with `mount(App)` and with an inline function.
#[test]
fn entry_edits_keep_navigation_and_state() {
    for (n, mount) in ["mount(App);", "mount(() => <App />);"]
        .into_iter()
        .enumerate()
    {
        let app = NAV_APP.replace("MOUNT", mount);
        let dir = std::env::temp_dir().join(format!("nsh-hot-nav-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("App.tsx"), &app).unwrap();
        let sets = [nsh_base::registry()];
        let described: Vec<_> = sets.iter().map(Into::into).collect();
        let mut bundle = nsh_bundler::bundle_hot(&dir.join("App.tsx"), &described).unwrap();
        let (code, map) = bundle.script();
        let (tx, rx) = crossbeam_channel::unbounded();
        let (failed_tx, failed) = crossbeam_channel::unbounded();
        let (errors_tx, errors) = crossbeam_channel::unbounded();
        let config = EngineConfig {
            app: nsh_engine::App::Js(Bundle::source(code).with_source_map(map.unwrap())),
            viewport: Size::new(px(390.0), px(844.0)),
            trace: false,
            content_culling: false,
            network: None,
            websocket: None,
            refuse_connections: None,
            filesystem: None,
            assets: None,
            environment: Default::default(),
            header_heights: (nsh_core::Points(44.0), nsh_core::Points(96.0)),
            limits: nsh_engine::Limits::default(),
            ui_sets: sets.to_vec(),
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
        };
        let engine = Engine::start(
            config,
            || ApproxTextEngine,
            ChannelSink(tx, failed_tx, errors_tx),
        )
        .unwrap();
        crate::wait_until(|| !rx.is_empty());
        let control = engine.control();
        let mut screen = Screen::default();
        drain(&rx, &mut screen);
        assert_eq!(
            screen.texts(),
            ["label home", "local 0", "push home", "taps 0"],
            "{mount}"
        );

        // A pushed screen and a top-level signal's state.
        let press = |id| control.dispatch_event(id, EventKind::Press, EventPayload::None);
        press(screen.find("push home").unwrap());
        drain(&rx, &mut screen);
        press(screen.find("taps").unwrap());
        press(screen.find("local").unwrap());
        drain(&rx, &mut screen);
        let state = [
            "label home",
            "label page1",
            "local 1",
            "push home",
            "push page1",
            "taps 1",
            "taps 1",
        ];
        assert_eq!(screen.texts(), state, "{mount}");

        // An edit of another component of the entry: only it renders again
        // (the state of the others stays).
        let edited = app.replace("label {props.route}", "label: {props.route}");
        std::fs::write(dir.join("App.tsx"), &edited).unwrap();
        control.hot_update(update(&dir, &mut bundle, 1).unwrap());
        drain(&rx, &mut screen);
        let labelled = state.map(|t| t.replace("label ", "label: "));
        assert_eq!(screen.texts(), labelled, "{mount}");

        // An edit of the root component renders the tree again (its
        // components' own state starts afresh), from the kept navigator and
        // signal: the pushed screen stays.
        let edited = edited.replace(
            "<NavStack state={nav} style={{ flex: 1 }}>",
            "<NavStack state={nav} style={{ flex: 1, gap: 1 }}>",
        );
        std::fs::write(dir.join("App.tsx"), &edited).unwrap();
        control.hot_update(update(&dir, &mut bundle, 2).unwrap());
        drain(&rx, &mut screen);
        let fresh = labelled.map(|t| t.replace("local 1", "local 0"));
        assert_eq!(screen.texts(), fresh, "{mount}");

        // A changed initializer starts afresh.
        let edited = edited.replace("signal(0)", "signal(10)");
        std::fs::write(dir.join("App.tsx"), &edited).unwrap();
        control.hot_update(update(&dir, &mut bundle, 3).unwrap());
        drain(&rx, &mut screen);
        assert!(
            screen.texts().contains(&"taps 10".to_owned()),
            "{:?}",
            screen.texts()
        );
        assert!(
            screen.texts().contains(&"push page1".to_owned()),
            "{:?}",
            screen.texts()
        );

        assert!(failed.try_recv().is_err(), "no update needed a reload");
        assert!(errors.try_recv().is_err(), "no errors");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

const NESTED_NAV_APP: &str = r#"
import { mount, Text, View } from "nsh";
import { NavPage, NavStack, createNavStack } from "nsh/base";

const nav = createNavStack<{ name: string }>([{ name: "home" }]);

function Shell(props: { title: string; children: JSX.Element }) {
  return <NavPage title={props.title}><View>{props.children}</View></NavPage>;
}

function HomePage() {
  return <Shell title="Home"><Text>home page</Text></Shell>;
}

function App() {
  return (
    <NavStack state={nav} style={{ flex: 1 }}>
      {() => <HomePage />}
    </NavStack>
  );
}

mount(App);
"#;

/// A route's page made by a component that renders another (each a hot
/// proxy, an accessor around the next) is still the stack's own screen:
/// the stack unwraps every accessor down to the `<NavPage>`, rather than
/// putting a screen in a screen, which no platform shows.
#[test]
fn nested_hot_components_render_the_stacks_screen() {
    let dir = std::env::temp_dir().join(format!("nsh-hot-nested-nav-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("App.tsx"), NESTED_NAV_APP).unwrap();
    let sets = [nsh_base::registry()];
    let described: Vec<_> = sets.iter().map(Into::into).collect();
    let mut bundle = nsh_bundler::bundle_hot(&dir.join("App.tsx"), &described).unwrap();
    let (code, map) = bundle.script();
    let (tx, rx) = crossbeam_channel::unbounded();
    let (failed_tx, _failed) = crossbeam_channel::unbounded();
    let (errors_tx, errors) = crossbeam_channel::unbounded();
    let config = EngineConfig {
        app: nsh_engine::App::Js(Bundle::source(code).with_source_map(map.unwrap())),
        viewport: Size::new(px(390.0), px(844.0)),
        trace: false,
        content_culling: false,
        network: None,
        websocket: None,
        refuse_connections: None,
        filesystem: None,
        assets: None,
        chunk_loader: None,
        environment: Default::default(),
        header_heights: (nsh_core::Points(44.0), nsh_core::Points(96.0)),
        limits: nsh_engine::Limits::default(),
        ui_sets: sets.to_vec(),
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
        audio: None,
        windows: None,
        login_item: None,
        data_dir: None,
    };
    let engine = Engine::start(
        config,
        || ApproxTextEngine,
        ChannelSink(tx, failed_tx, errors_tx),
    )
    .unwrap();
    crate::wait_until(|| !rx.is_empty());
    let mut kinds = std::collections::HashMap::new();
    let mut parents = std::collections::HashMap::new();
    let mut screen = Screen::default();
    while let Ok(batch) = rx.recv_timeout(Duration::from_millis(300)) {
        screen.apply(&batch);
        for item in &batch.items {
            match item {
                MountItem::Create { id, kind } => {
                    kinds.insert(*id, *kind);
                }
                MountItem::Insert { parent, child, .. } => {
                    parents.insert(*child, *parent);
                }
                _ => {}
            }
        }
    }
    assert_eq!(screen.texts(), ["home page"]);
    let screens: Vec<_> = kinds
        .iter()
        .filter(|(_, k)| **k == nsh_core::ViewKind::Screen)
        .map(|(id, _)| *id)
        .collect();
    assert_eq!(screens.len(), 1, "one screen, not one in another");
    assert_eq!(
        parents.get(&screens[0]).and_then(|p| kinds.get(p)),
        Some(&nsh_core::ViewKind::Stack),
        "the page's screen is the stack's child"
    );

    // An edit of the inner component renders the screen again.
    let edited = NESTED_NAV_APP.replace(
        "<View>{props.children}</View>",
        "<View><Text>shell</Text>{props.children}</View>",
    );
    std::fs::write(dir.join("App.tsx"), edited).unwrap();
    engine
        .control()
        .hot_update(update(&dir, &mut bundle, 1).unwrap());
    drain(&rx, &mut screen);
    assert_eq!(screen.texts(), ["home page", "shell"]);
    assert!(errors.try_recv().is_err(), "no errors");
    let _ = std::fs::remove_dir_all(&dir);
}

const AWAITING_APP: &str = r#"
import { mount, signal, Text, View } from "nsh";
import { word } from "./store";

const label = await Promise.resolve("app");
const n = signal(0);

function App() {
  return (
    <View>
      <Text onPress={() => n.set(n() + 1)}>{label} {n()}</Text>
      <Text>{word}</Text>
    </View>
  );
}

mount(App);
"#;

const AWAITING_STORE: &str = r#"
await new Promise((done) => setTimeout(done, 5));
export const word = (await Promise.resolve({ word: "store" })).word;
"#;

/// Modules that await at their top level (as stores reading Rust exports
/// do) start, and edits of them and of what imports them apply in place.
#[test]
fn modules_awaiting_at_the_top_level_start_and_update() {
    let dir = std::env::temp_dir().join(format!("nsh-hot-await-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("App.tsx"), AWAITING_APP).unwrap();
    std::fs::write(dir.join("store.ts"), AWAITING_STORE).unwrap();
    let mut bundle =
        nsh_bundler::bundle_hot(&dir.join("App.tsx"), &[nsh_base::registry().into()]).unwrap();
    let (code, map) = bundle.script();
    // As `nsh dev` compiles it.
    let bytecode =
        nsh_js::compile_bytecode_with(&code, nsh_js::Strip::Source, &[nsh_base::registry().into()])
            .unwrap();
    let (tx, rx) = crossbeam_channel::unbounded();
    let (failed_tx, failed) = crossbeam_channel::unbounded();
    let (errors_tx, errors) = crossbeam_channel::unbounded();
    let config = EngineConfig {
        // SAFETY: compiled just now by this runtime.
        app: nsh_engine::App::Js(
            unsafe { Bundle::bytecode(bytecode) }.with_source_map(map.unwrap()),
        ),
        viewport: Size::new(px(390.0), px(844.0)),
        trace: false,
        content_culling: false,
        network: None,
        websocket: None,
        refuse_connections: None,
        filesystem: None,
        assets: None,
        environment: Default::default(),
        header_heights: (nsh_core::Points(44.0), nsh_core::Points(96.0)),
        limits: nsh_engine::Limits::default(),
        ui_sets: Vec::new(),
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
    };
    let engine = Engine::start(
        config,
        || ApproxTextEngine,
        ChannelSink(tx, failed_tx, errors_tx),
    )
    .unwrap();
    crate::wait_until(|| !rx.is_empty());
    let control = engine.control();
    let mut screen = Screen::default();
    drain(&rx, &mut screen);
    assert_eq!(screen.texts(), ["app 0", "store"]);
    control.dispatch_event(
        screen.find("app").unwrap(),
        EventKind::Press,
        EventPayload::None,
    );
    drain(&rx, &mut screen);
    assert_eq!(screen.texts(), ["app 1", "store"]);

    // An edit of the entry, which awaits: the tree and its signal stay.
    let app = AWAITING_APP.replace("{label} {n()}", "{label}! {n()}");
    std::fs::write(dir.join("App.tsx"), &app).unwrap();
    control.hot_update(update(&dir, &mut bundle, 1).unwrap());
    drain(&rx, &mut screen);
    assert_eq!(screen.texts(), ["app! 1", "store"]);

    // An edit of the store, which awaits: it runs again, then the entry.
    std::fs::write(
        dir.join("store.ts"),
        AWAITING_STORE.replace("\"store\"", "\"second\""),
    )
    .unwrap();
    control.hot_update(update(&dir, &mut bundle, 2).unwrap());
    drain(&rx, &mut screen);
    assert_eq!(screen.texts(), ["app! 1", "second"]);
    assert!(failed.try_recv().is_err(), "no update needed a reload");
    assert!(errors.try_recv().is_err(), "no errors");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A cycle through a module that waits for a top-level `await`: `a` waits
/// for `store` (which awaits) and `b`, and `b` imports `a` back.
const CYCLE_FILES: [(&str, &str); 4] = [
    (
        "App.tsx",
        r#"
import { mount, Text, View } from "nsh";
import { A } from "./a";
function App() {
  return <View><A /></View>;
}
mount(App);
"#,
    ),
    (
        "a.tsx",
        r#"
import { Text } from "nsh";
import { value } from "./store";
import { B } from "./b";
export const label = "A";
export function A() {
  return <Text>{`${label} ${value} `}<B /></Text>;
}
"#,
    ),
    (
        "b.tsx",
        r#"
import { Text } from "nsh";
import { label } from "./a";
export function B() {
  return <Text>{`B after ${label}`}</Text>;
}
"#,
    ),
    (
        "store.ts",
        r#"export const value: string = await Promise.resolve("ready");"#,
    ),
];

/// The engine running a hot bundle of `files`, as `nsh dev` compiles and
/// starts it, with what it mounted and the errors it reported.
fn start_hot(
    name: &str,
    files: &[(&str, &str)],
) -> (Engine, Screen, crossbeam_channel::Receiver<String>) {
    let dir = std::env::temp_dir().join(format!("nsh-hot-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (file, source) in files {
        std::fs::write(dir.join(file), source).unwrap();
    }
    let bundle =
        nsh_bundler::bundle_hot(&dir.join("App.tsx"), &[nsh_base::registry().into()]).unwrap();
    let (code, map) = bundle.script();
    let bytecode =
        nsh_js::compile_bytecode_with(&code, nsh_js::Strip::Source, &[nsh_base::registry().into()])
            .unwrap();
    let (tx, rx) = crossbeam_channel::unbounded();
    let (failed_tx, _failed) = crossbeam_channel::unbounded();
    let (errors_tx, errors) = crossbeam_channel::unbounded();
    let config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        // SAFETY: compiled just now by this runtime.
        ..EngineConfig::new(nsh_engine::App::Js(
            unsafe { Bundle::bytecode(bytecode) }.with_source_map(map.unwrap()),
        ))
    };
    let engine = Engine::start(
        config,
        || ApproxTextEngine,
        ChannelSink(tx, failed_tx, errors_tx),
    )
    .unwrap();
    // A bundle that fails reports it and may mount nothing.
    crate::wait_until(|| !rx.is_empty() || !errors.is_empty());
    let mut screen = Screen::default();
    drain(&rx, &mut screen);
    let _ = std::fs::remove_dir_all(&dir);
    (engine, screen, errors)
}

/// An import cycle through a module that awaits at its top level starts,
/// as an ES module graph does: the member still evaluating its imports
/// counts as evaluated for the one importing it back, which waits for
/// nothing more.
#[test]
fn an_import_cycle_through_a_module_that_awaits_starts() {
    let (_engine, screen, errors) = start_hot("await-cycle", &CYCLE_FILES);
    assert_eq!(screen.texts(), ["A ready B after A"]);
    assert!(errors.try_recv().is_err(), "no errors");
}

/// A helper with a component's name called directly gets all its arguments,
/// as in a release build (#7706).
#[test]
fn a_direct_call_of_a_component_keeps_its_other_arguments() {
    let (_engine, screen, errors) = start_hot(
        "direct-call",
        &[(
            "App.tsx",
            r#"
import { mount, Text } from "nsh";
function Greeting(props: { name: string }, labels: { hello: string }) {
  return <Text>{labels.hello + " " + props.name}</Text>;
}
mount(() => Greeting({ name: "Ada" }, { hello: "Hello" }));
"#,
        )],
    );
    assert_eq!(errors.try_iter().collect::<Vec<_>>(), Vec::<String>::new());
    assert_eq!(screen.texts(), ["Hello Ada"]);
}

/// Top-level capitalized functions returning components (factories and
/// higher-order components) return the component itself rather than a hot
/// memo accessor, and edits to the factory rerun its callers in place.
#[test]
fn component_factories_render_and_hot_update() {
    let speaker = r#"
import { Text } from "nsh";
export function Speaker(name: string) {
  return (props: { line: string }) => <Text>{`${name}: ${props.line}`}</Text>;
}
export const Whisper = (name: string) => (props: { line: string }) =>
  <Text>{`whisper ${name}: ${props.line}`}</Text>;
"#;
    let app = r#"
import { mount, signal, Text, View } from "nsh";
import { Speaker, Whisper } from "./Speaker";

function Note(tag: string) {
  return (props: { line: string }) => <Text>{`note ${tag}: ${props.line}`}</Text>;
}

const Mio = Speaker("Mio");
const Rin = Whisper("Rin");
const Dawn = Note("dawn");
const taps = signal(0);

mount(() => (
  <View>
    <Mio line="hello" />
    <Dawn line="quiet" />
    <Text onPress={() => taps.set(taps() + 1)}>taps {taps()}</Text>
    <Rin line="psst" />
  </View>
));
"#;
    let dir = std::env::temp_dir().join(format!("nsh-hot-factory-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Speaker.tsx"), speaker).unwrap();
    std::fs::write(dir.join("App.tsx"), app).unwrap();

    let mut bundle =
        nsh_bundler::bundle_hot(&dir.join("App.tsx"), &[nsh_base::registry().into()]).unwrap();
    let (code, map) = bundle.script();
    let bytecode =
        nsh_js::compile_bytecode_with(&code, nsh_js::Strip::Source, &[nsh_base::registry().into()])
            .unwrap();
    let (tx, rx) = crossbeam_channel::unbounded();
    let (failed_tx, failed) = crossbeam_channel::unbounded();
    let (errors_tx, errors) = crossbeam_channel::unbounded();
    let config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        // SAFETY: compiled just now by this runtime.
        ..EngineConfig::new(nsh_engine::App::Js(
            unsafe { Bundle::bytecode(bytecode) }.with_source_map(map.unwrap()),
        ))
    };
    let engine = Engine::start(
        config,
        || ApproxTextEngine,
        ChannelSink(tx, failed_tx, errors_tx),
    )
    .unwrap();
    crate::wait_until(|| !rx.is_empty() || !errors.is_empty());
    let control = engine.control();
    let mut screen = Screen::default();
    drain(&rx, &mut screen);
    assert_eq!(errors.try_iter().collect::<Vec<_>>(), Vec::<String>::new());
    assert_eq!(
        screen.texts(),
        [
            "Mio: hello",
            "note dawn: quiet",
            "taps 0",
            "whisper Rin: psst",
        ]
    );

    control.dispatch_event(
        screen.find("taps").unwrap(),
        EventKind::Press,
        EventPayload::None,
    );
    drain(&rx, &mut screen);
    assert_eq!(
        screen.texts(),
        [
            "Mio: hello",
            "note dawn: quiet",
            "taps 1",
            "whisper Rin: psst",
        ]
    );

    // Editing the exported factory module reruns its importer in place so
    // `Mio` and `Rin` are recreated with the updated implementations while
    // kept state (`taps`) stays.
    std::fs::write(
        dir.join("Speaker.tsx"),
        speaker
            .replace("whisper ${name}:", "whisper ${name} -")
            .replace("${name}: ${props.line}", "${name} says ${props.line}"),
    )
    .unwrap();
    control.hot_update(update(&dir, &mut bundle, 1).unwrap());
    drain(&rx, &mut screen);
    assert_eq!(
        screen.texts(),
        [
            "Mio says hello",
            "note dawn: quiet",
            "taps 1",
            "whisper Rin - psst",
        ]
    );

    // Editing a factory in the entry module updates the component it makes too.
    std::fs::write(
        dir.join("App.tsx"),
        app.replace("note ${tag}:", "note ${tag}!"),
    )
    .unwrap();
    control.hot_update(update(&dir, &mut bundle, 2).unwrap());
    drain(&rx, &mut screen);
    assert_eq!(
        screen.texts(),
        [
            "Mio says hello",
            "note dawn! quiet",
            "taps 1",
            "whisper Rin - psst",
        ]
    );
    assert!(failed.try_recv().is_err(), "no update needed a reload");
    assert_eq!(errors.try_iter().collect::<Vec<_>>(), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&dir);
}

/// An import that fails after its `await` fails the cycle's run: the
/// failure is reported, and nothing waits for it forever.
#[test]
fn a_failing_import_in_a_cycle_reports_its_failure() {
    let mut files = CYCLE_FILES;
    files[3].1 = "await Promise.resolve();\nthrow new Error(\"store failed\");\nexport const value = \"never\";";
    let (_engine, screen, errors) = start_hot("await-cycle-failed", &files);
    assert!(screen.texts().is_empty(), "{:?}", screen.texts());
    let error = errors.try_recv().expect("the failure is reported");
    assert!(error.contains("store failed"), "{error}");
}

/// The windows an app's entry declares: the first and another.
const WINDOWS: &str = r#"<>
    <Window id="main"><View><Text>one</Text></View></Window>
    <Window id="aside" title="Aside"><Text>aside</Text></Window>
  </>"#;

/// What a window opens with.
#[derive(Debug, PartialEq)]
struct Opened {
    id: String,
    title: Option<String>,
    title_bar: Option<nsh_core::desktop::TitleBarStyle>,
    size: Option<Size<nsh_core::Points>>,
}

/// The windows `batches` open.
fn opened(batches: &[MountBatch]) -> Vec<Opened> {
    batches
        .iter()
        .flat_map(|batch| &batch.items)
        .filter_map(|item| match item {
            MountItem::Command {
                command: nsh_core::Command::Desktop(command),
                ..
            } => match &**command {
                nsh_core::desktop::DesktopCommand::OpenWindow(open) => {
                    let options = &open.options;
                    Some(Opened {
                        id: options.id.clone(),
                        title: options.attributes.title.clone(),
                        title_bar: options.attributes.title_bar.as_ref().map(|bar| bar.style),
                        size: options.default_size,
                    })
                }
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// An update that runs the entry again opens its windows anew: the first
/// one still has `nsh.json`'s `"window"` defaults, the others open as they
/// ask (nsh#7620).
#[test]
fn entry_edits_keep_the_first_windows_launch_defaults() {
    use nsh_core::{
        desktop::TitleBarStyle,
        platform::{Idiom, Os},
    };
    // The first renders its component again in place, the second undoes the
    // earlier `mount` and mounts anew.
    for (n, mount) in [
        format!("function App() {{ return {WINDOWS}; }}\nmount(App);"),
        format!("mount(() => {WINDOWS});"),
    ]
    .into_iter()
    .enumerate()
    {
        let app = format!(
            "import {{ mount, Text, View }} from \"nsh\";\nimport {{ Window }} from \"nsh/desktop\";\n{mount}\n"
        );
        let dir = std::env::temp_dir().join(format!("nsh-hot-windows-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("App.tsx"), &app).unwrap();
        let mut bundle =
            nsh_bundler::bundle_hot(&dir.join("App.tsx"), &[nsh_base::registry().into()]).unwrap();
        let (code, map) = bundle.script();
        let (tx, rx) = crossbeam_channel::unbounded();
        let (failed_tx, _failed) = crossbeam_channel::unbounded();
        let (errors_tx, errors) = crossbeam_channel::unbounded();
        let mut config = EngineConfig {
            viewport: Size::new(px(720.0), px(540.0)),
            ..EngineConfig::new(nsh_engine::App::Js(
                Bundle::source(code)
                    .with_source_map(map.unwrap())
                    .with_main_window(Some(
                        r#"{"title":"Notes","defaultSize":{"width":900,"height":600},"titleBar":{"style":"hidden","height":44}}"#,
                    )),
            ))
        };
        config.environment.os = Os::MacOs;
        config.environment.idiom = Idiom::Desktop;
        let engine = Engine::start(
            config,
            || ApproxTextEngine,
            ChannelSink(tx, failed_tx, errors_tx),
        )
        .unwrap();
        crate::wait_until(|| !rx.is_empty());
        let batches = || {
            let mut batches = Vec::new();
            while let Ok(batch) = rx.recv_timeout(Duration::from_millis(300)) {
                batches.push(batch);
            }
            batches
        };
        let expected = [
            Opened {
                id: "main".into(),
                title: Some("Notes".into()),
                title_bar: Some(TitleBarStyle::Hidden),
                size: Some(Size::new(px(900.0), px(600.0))),
            },
            Opened {
                id: "aside".into(),
                title: Some("Aside".into()),
                title_bar: Some(TitleBarStyle::Default),
                size: None,
            },
        ];
        assert_eq!(opened(&batches()), expected, "{mount}");
        // Twice: the window that replaced the first is replaced in turn.
        for (edit, text) in [(1, "two"), (2, "three")] {
            std::fs::write(dir.join("App.tsx"), app.replace("one", text)).unwrap();
            engine
                .control()
                .hot_update(update(&dir, &mut bundle, edit).unwrap());
            assert_eq!(opened(&batches()), expected, "{mount} update {edit}");
        }
        assert_eq!(errors.try_iter().collect::<Vec<_>>(), Vec::<String>::new());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

const FORM: &str = r#"
import { mount, signal, Text, View } from "nsh";
import { Input } from "nsh/base";

const name = signal("");
const email = signal("");

function App() {
  return (
    <View>
      <Text>one</Text>
      <Input placeholder="Name" value={name()} onChange={({ value }) => name.set(value)} />
      <Input placeholder="Email" value={email()} onChange={({ value }) => email.set(value)} />
    </View>
  );
}

mount(App);
"#;

/// A form in a development bundle, its first or second input typed in.
struct Form {
    dir: std::path::PathBuf,
    bundle: nsh_bundler::HotBundle,
    updates: u32,
    engine: Engine,
    batches: Receiver<MountBatch>,
}

impl Form {
    fn start(name: &str) -> (Form, Vec<MountItem>) {
        let dir = std::env::temp_dir().join(format!("nsh-hot-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("App.tsx"), FORM).unwrap();
        let bundle =
            nsh_bundler::bundle_hot(&dir.join("App.tsx"), &[nsh_base::registry().into()]).unwrap();
        let (code, map) = bundle.script();
        let bytecode = nsh_js::compile_bytecode_with(
            &code,
            nsh_js::Strip::Source,
            &[nsh_base::registry().into()],
        )
        .unwrap();
        let (tx, batches) = crossbeam_channel::unbounded();
        let config = EngineConfig {
            viewport: Size::new(px(390.0), px(844.0)),
            // SAFETY: compiled just now by this runtime.
            ..EngineConfig::new(nsh_engine::App::Js(
                unsafe { Bundle::bytecode(bytecode) }.with_source_map(map.unwrap()),
            ))
        };
        let engine = Engine::start(
            config,
            || ApproxTextEngine,
            ChannelSink(
                tx,
                crossbeam_channel::unbounded().0,
                crossbeam_channel::unbounded().0,
            ),
        )
        .unwrap();
        let form = Form {
            dir,
            bundle,
            updates: 0,
            engine,
            batches,
        };
        let items = form.items();
        (form, items)
    }

    fn items(&self) -> Vec<MountItem> {
        let mut items = Vec::new();
        while let Ok(batch) = self.batches.recv_timeout(Duration::from_millis(300)) {
            items.extend(batch.items);
        }
        items
    }

    /// The user focuses input `id`, types `text` and puts the caret at `at`.
    fn type_in(&self, id: NodeId, text: &str, at: u32) {
        let control = self.engine.control();
        control.set_states(id, nsh_core::tailwind::state::FOCUSED);
        control.dispatch_event(
            id,
            EventKind::ChangeText,
            EventPayload::Text {
                text: text.into(),
                count: 1,
            },
        );
        let at = nsh_core::PayloadValue::Number(f64::from(at));
        control.dispatch_event(
            id,
            EventKind::SelectionChange,
            EventPayload::Map(vec![("start", at.clone()), ("end", at)]),
        );
        self.items();
    }

    /// Saves the app with `edits` made, and gives what the update mounted.
    fn save(&mut self, edits: &[(&str, &str)]) -> Vec<MountItem> {
        let patch = self.patch(edits);
        self.engine.control().hot_update(patch);
        self.items()
    }

    fn patch(&mut self, edits: &[(&str, &str)]) -> HotUpdate {
        let mut source = FORM.to_owned();
        for (from, to) in edits {
            assert!(source.contains(from), "{from}");
            source = source.replace(from, to);
        }
        std::fs::write(self.dir.join("App.tsx"), source).unwrap();
        self.updates += 1;
        update(&self.dir, &mut self.bundle, self.updates).unwrap()
    }
}

impl Drop for Form {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The inputs `items` configured, by their placeholders.
fn field(items: &[MountItem], placeholder: &str) -> NodeId {
    items
        .iter()
        .find_map(|item| match item {
            MountItem::Input { id, config } if config.placeholder == placeholder => Some(*id),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no {placeholder} in {items:?}"))
}

fn commands(items: &[MountItem]) -> Vec<(NodeId, nsh_core::Command)> {
    items
        .iter()
        .filter_map(|item| match item {
            MountItem::Command { id, command } => Some((*id, command.clone())),
            _ => None,
        })
        .collect()
}

const EMAIL: &str =
    r#"<Input placeholder="Email" value={email()} onChange={({ value }) => email.set(value)} />"#;
const NAME: &str =
    r#"<Input placeholder="Name" value={name()} onChange={({ value }) => name.set(value)} />"#;

/// An update makes the inputs of a component whose code changed again: the
/// one made in place of the input being typed in takes its focus and its
/// caret, in the batch that removes the other one, so a phone's keyboard
/// stays up (#7752).
#[test]
fn a_hot_update_keeps_the_focus_and_the_caret_of_the_input_typed_in() {
    use nsh_core::Command;
    let (mut form, items) = Form::start("focus");
    let email = field(&items, "Email");
    form.type_in(email, "abc", 2);

    let items = form.save(&[("one", "two")]);
    let made = field(&items, "Email");
    let caret = |at| Command::SetSelection { start: at, end: at };
    assert_eq!(commands(&items), [(made, Command::Focus), (made, caret(2))]);
    let at = |found: &dyn Fn(&MountItem) -> bool| items.iter().position(found).unwrap();
    let value = at(
        &|i| matches!(i, MountItem::InputValue { id, text, .. } if *id == made && text == "abc"),
    );
    let focus = at(&|i| {
        matches!(
            i,
            MountItem::Command {
                command: Command::Focus,
                ..
            }
        )
    });
    assert!(value < focus, "the caret goes into the text: {items:?}");

    // Typing goes on where it was, over as many updates as come, whatever
    // else they change.
    form.type_in(made, "abdefc", 5);
    let items = form.save(&[
        ("<Text>one</Text>", ""),
        (NAME, &format!("{NAME}<Input />")),
    ]);
    let made = field(&items, "Email");
    assert_eq!(commands(&items), [(made, Command::Focus), (made, caret(5))]);
}

/// The input being typed in is gone from the new code: no other input takes
/// its focus.
#[test]
fn a_hot_update_without_the_input_typed_in_focuses_no_other() {
    let (mut form, items) = Form::start("focus-gone");
    form.type_in(field(&items, "Name"), "abc", 3);
    let items = form.save(&[(NAME, "")]);
    field(&items, "Email");
    assert_eq!(commands(&items), []);

    // Nor does the one that comes back later.
    let items = form.save(&[(EMAIL, "")]);
    field(&items, "Name");
    assert_eq!(commands(&items), []);
}

/// With no input focused, an update focuses none.
#[test]
fn a_hot_update_focuses_no_input_on_its_own() {
    let (mut form, _) = Form::start("focus-none");
    let items = form.save(&[("one", "two")]);
    assert_eq!(commands(&items), []);
}

/// Two saves the engine takes in one turn keep the focus as one does.
#[test]
fn hot_updates_of_one_turn_keep_the_focus() {
    use nsh_core::Command;
    let (mut form, items) = Form::start("focus-twice");
    let name = field(&items, "Name");
    form.type_in(name, "abc", 3);
    let first = form.patch(&[("one", "two")]);
    let second = form.patch(&[("one", "three")]);
    let control = form.engine.control();
    control.hot_update(first);
    control.hot_update(second);
    let items = form.items();
    let focused: Vec<_> = commands(&items)
        .into_iter()
        .filter_map(|(id, command)| (command == Command::Focus).then_some(id))
        .collect();
    let made = items
        .iter()
        .rev()
        .find_map(|item| match item {
            MountItem::Input { id, config } if config.placeholder == "Name" => Some(*id),
            _ => None,
        })
        .unwrap();
    assert_eq!(focused.last(), Some(&made), "{items:?}");
}

/// The app's own word on the focus is the last one.
#[test]
fn a_hot_update_leaves_the_focus_to_the_app_that_moves_it() {
    use nsh_core::Command;
    let (mut form, items) = Form::start("focus-app");
    form.type_in(field(&items, "Name"), "abc", 3);
    let items = form.save(&[
        (
            "function App() {",
            "function App() {\n  let email_ref;\n  queueMicrotask(() => email_ref.focus());",
        ),
        (
            r#"<Input placeholder="Email""#,
            r#"<Input ref={email_ref} placeholder="Email""#,
        ),
    ]);
    assert_eq!(commands(&items), [(field(&items, "Email"), Command::Focus)]);
}
