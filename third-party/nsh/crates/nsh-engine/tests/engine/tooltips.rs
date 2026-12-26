//! The element a TSX app gives as a `tooltip`, to a component or among the
//! props it spreads: built once, whatever the other props do, so a `Tooltip`
//! on screen stays and one the pointer rests for comes.

use std::{
    collections::HashMap,
    time::{Duration, SystemTime},
};

use crossbeam_channel::Receiver;
use nsh_core::{
    ApproxTextEngine, EventKind, EventPayload, MountBatch, MountItem, MouseEvent, NodeId, ROOT_ID,
    geometry::{point, px},
    keymap::Modifiers,
    time::Clock,
};
use nsh_engine::{Engine, EngineConfig, Environment, Os};

use crate::{ChannelSink, components::app_config};

/// What every app here starts with: `Hint`, a tooltip that says which one
/// of its name it is, and the signals the apps' timers write. `ticks() < 0`
/// is always false: what a prop reads changes, not its value.
const PRELUDE: &str = r#"import { mount, signal, Text, View } from "nsh";
import { Button, Tooltip } from "nsh/base";

const ticks = signal(0);
const saves = signal(0);
const on = signal(true);
const built = {};
function Hint(props) {
  const nth = (built[props.name] = (built[props.name] ?? 0) + 1);
  return <Tooltip><Text>{`${props.name} ${nth}`}</Text>{props.children}</Tooltip>;
}
"#;

/// An app on a manual clock, and what it has on screen.
struct Screen {
    engine: Engine,
    batches: Receiver<MountBatch>,
    /// The parent of each view in the tree.
    parents: HashMap<NodeId, NodeId>,
    texts: HashMap<NodeId, String>,
    /// The views with a `testID`.
    named: HashMap<String, NodeId>,
}

impl Screen {
    fn open(app: &str) -> Self {
        let desktop = Environment {
            os: Os::MacOs,
            ..Environment::default()
        };
        let config = EngineConfig {
            clock: Clock::manual(SystemTime::UNIX_EPOCH),
            ..app_config(&[PRELUDE, app].concat(), desktop, None, None)
        };
        let (tx, batches) = crossbeam_channel::unbounded();
        let engine = Engine::start(config, || ApproxTextEngine, ChannelSink(tx)).unwrap();
        let mut screen = Self {
            engine,
            batches,
            parents: HashMap::new(),
            texts: HashMap::new(),
            named: HashMap::new(),
        };
        screen.wait(0);
        screen
    }

    /// Moves the clock by `ms`, and takes in what the app drew.
    fn wait(&mut self, ms: u64) {
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.engine
            .control()
            .advance_clock(Duration::from_millis(ms), move || {
                let _ = tx.send(());
            });
        rx.recv_timeout(Duration::from_secs(10))
            .expect("the clock moved");
        while let Ok(batch) = self.batches.try_recv() {
            for item in &batch.items {
                match item {
                    MountItem::Insert { parent, child, .. } => {
                        self.parents.insert(*child, *parent);
                    }
                    MountItem::Remove { id } | MountItem::Delete { id } => {
                        self.parents.remove(id);
                    }
                    MountItem::Text { id, text, .. } => {
                        self.texts.insert(*id, text.text.clone());
                    }
                    MountItem::ViewProps { id, props } => {
                        if let Some(name) = props.test_id.as_deref() {
                            self.named.insert(name.to_owned(), *id);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// The pointer comes to the view with testID `name`, as a desktop
    /// raises it.
    fn hover(&self, name: &str) {
        self.pointer(name, EventKind::MouseEnter);
    }

    /// The pointer leaves the view with testID `name`.
    fn leave(&self, name: &str) {
        self.pointer(name, EventKind::MouseLeave);
    }

    fn pointer(&self, name: &str, kind: EventKind) {
        let at = point(px(1.0), px(1.0));
        let mouse = MouseEvent::new(at, at, Modifiers::default(), None);
        self.engine
            .control()
            .dispatch_event(self.named[name], kind, EventPayload::Mouse(mouse));
    }

    /// The texts in the root view's tree, sorted.
    fn texts(&self) -> Vec<&str> {
        let shown = |id: NodeId| {
            let mut at = id;
            while let Some(&parent) = self.parents.get(&at) {
                if parent == ROOT_ID {
                    return true;
                }
                at = parent;
            }
            false
        };
        let mut texts: Vec<&str> = self
            .texts
            .iter()
            .filter(|&(&id, _)| shown(id))
            .map(|(_, text)| &**text)
            .collect();
        texts.sort_unstable();
        texts
    }
}

#[test]
fn a_shown_tooltip_stays_when_another_prop_of_its_button_changes() {
    let mut screen = Screen::open(
        r#"
setTimeout(() => ticks.set(1), 1000);
setTimeout(() => saves.set(1), 1500);
mount(() => (
  <View>
    <Button
      testID="save"
      tooltip={<Hint name="save"><Text>{`saves ${saves()}`}</Text></Hint>}
      disabled={ticks() < 0}
    >
      <Text>Save</Text>
    </Button>
    <Text>{`ticks ${ticks()}`}</Text>
  </View>
));
"#,
    );
    screen.hover("save");
    screen.wait(600);
    assert_eq!(screen.texts(), ["Save", "save 1", "saves 0", "ticks 0"]);
    screen.wait(500);
    assert_eq!(screen.texts(), ["Save", "save 1", "saves 0", "ticks 1"]);
    // What the tooltip itself reads changes it where it is.
    screen.wait(500);
    assert_eq!(screen.texts(), ["Save", "save 1", "saves 1", "ticks 1"]);
}

#[test]
fn a_tooltip_comes_while_another_prop_of_its_button_keeps_changing() {
    let mut screen = Screen::open(
        r#"
setInterval(() => ticks.set(ticks() + 1), 100);
mount(() => (
  <Button testID="save" tooltip={<Hint name="save" />} disabled={ticks() < 0}>
    <Text>{ticks() > 0 ? "Ticking" : "Still"}</Text>
  </Button>
));
"#,
    );
    screen.hover("save");
    screen.wait(1000);
    assert_eq!(screen.texts(), ["Ticking", "save 1"]);
}

#[test]
fn a_tooltip_given_on_a_condition_goes_and_comes_with_it() {
    let mut screen = Screen::open(
        r#"
setTimeout(() => ticks.set(1), 100);
setTimeout(() => on.set(false), 1000);
setTimeout(() => on.set(true), 1500);
mount(() => (
  <Button testID="save" tooltip={on() ? <Hint name="save" /> : undefined} disabled={ticks() < 0}>
    <Text>Save</Text>
  </Button>
));
"#,
    );
    screen.wait(200);
    screen.hover("save");
    screen.wait(600);
    assert_eq!(screen.texts(), ["Save", "save 1"]);
    screen.wait(300);
    assert_eq!(screen.texts(), ["Save"]);
    screen.wait(500);
    screen.leave("save");
    screen.hover("save");
    screen.wait(600);
    assert_eq!(screen.texts(), ["Save", "save 2"]);
}

/// Components that pass their props on, to a component and to a view.
#[test]
fn a_shown_tooltip_among_spread_props_stays_when_another_changes() {
    const APP: &str = r#"
function ToolbarButton(props) {
  return <Button {...props} />;
}
function Card(props) {
  return <View {...props} />;
}
setTimeout(() => ticks.set(1), 1000);
mount(() => (
  <View>
    <ToolbarButton testID="button" tooltip={<Hint name="button" />} disabled={ticks() < 0} />
    <Card testID="card" tooltip={<Hint name="card" />} style={{ height: 20 + ticks() }} />
    <Text>{`ticks ${ticks()}`}</Text>
  </View>
));
"#;
    for name in ["button", "card"] {
        let mut screen = Screen::open(APP);
        let hint = format!("{name} 1");
        screen.hover(name);
        screen.wait(600);
        assert_eq!(screen.texts(), [&*hint, "ticks 0"]);
        screen.wait(500);
        assert_eq!(screen.texts(), [&*hint, "ticks 1"]);
    }
}

/// `{...look()}`: the tooltip is among the props from some call on.
#[test]
fn a_tooltip_a_spread_function_gives_later_comes_and_stays() {
    let mut screen = Screen::open(
        r#"
on.set(false);
setTimeout(() => on.set(true), 100);
setTimeout(() => ticks.set(1), 1000);
const look = () => (on() ? { get tooltip() { return <Hint name="save" />; } } : {});
mount(() => (
  <Button testID="save" {...look()} disabled={ticks() < 0}>
    <Text>Save</Text>
  </Button>
));
"#,
    );
    screen.wait(200);
    screen.hover("save");
    screen.wait(600);
    assert_eq!(screen.texts(), ["Save", "save 1"]);
    screen.wait(500);
    assert_eq!(screen.texts(), ["Save", "save 1"]);
}

/// `tooltip={() => …}` follows what the function reads.
#[test]
fn a_tooltip_given_by_a_function_is_followed_after_another_prop_changed() {
    let mut screen = Screen::open(
        r#"
setTimeout(() => ticks.set(1), 100);
setTimeout(() => saves.set(1), 1000);
mount(() => (
  <Button
    testID="save"
    tooltip={() => {
      const n = saves();
      return <Text>{`saves ${n}`}</Text>;
    }}
    disabled={ticks() < 0}
  >
    <Text>Save</Text>
  </Button>
));
"#,
    );
    screen.wait(200);
    screen.hover("save");
    screen.wait(600);
    assert_eq!(screen.texts(), ["Save", "saves 0"]);
    screen.wait(300);
    assert_eq!(screen.texts(), ["Save", "saves 1"]);
}
