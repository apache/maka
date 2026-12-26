//! `focusable` in a TSX app: a view that takes no presses is a stop of the
//! keyboard focus with `focusable={true}`, without taking the presses of
//! the pressable around it; it hears `onFocus` / `onBlur` and takes its
//! `focusStyle` while the platform reports it focused. A view around them
//! hears `onFocusIn` / `onFocusOut` as the focus comes in and leaves.

use std::time::{Duration, Instant};

use crossbeam_channel::Receiver;
use nsh_core::{
    ApproxTextEngine, EventKind, EventMask, EventPayload, MountBatch, MountItem, NodeId, ViewProps,
    tailwind::state,
};
use nsh_engine::{Bundle, Engine, EngineConfig};

use crate::ChannelSink;

const APP: &str = r#"import { mount, signal, Text, View } from "nsh";

function App() {
  const log = signal<string[]>([]);
  const note = (s: string) => log.update((l) => [...l, s]);
  return (
    <View>
      <View testID="card" onPress={() => note("open")}>
        <View
          testID="chart"
          focusable
          style={{ height: 40 }}
          focusStyle={{ opacity: 0.5 }}
          onFocus={() => note("focus")}
          onBlur={() => note("blur")}
        />
      </View>
      <View testID="plain" style={{ height: 20 }} />
      <View testID="backdrop" focusable={false} onPress={() => note("close")} />
      <Text>{"log " + log().join("|")}</Text>
    </View>
  );
}

mount(App);
"#;

fn start() -> (Engine, Receiver<MountBatch>) {
    start_with(APP, "app")
}

fn start_with(app: &str, name: &str) -> (Engine, Receiver<MountBatch>) {
    let dir = crate::temporary_root().join(format!("nsh-focus-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("App.tsx");
    std::fs::write(&entry, app).unwrap();
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry,
        minify: false,
        split: false,
        ui_sets: Vec::new(),
        ..Default::default()
    })
    .unwrap();
    let bytecode = nsh_js::compile_bytecode(&bundle.code, false).unwrap();
    // SAFETY: compiled just now by this runtime.
    let config = EngineConfig::new(nsh_engine::App::Js(unsafe { Bundle::bytecode(bytecode) }));
    let (tx, rx) = crossbeam_channel::unbounded();
    (
        Engine::start(config, || ApproxTextEngine, ChannelSink(tx)).unwrap(),
        rx,
    )
}

/// Waits until the log text is `want`; returns the batches seen meanwhile.
fn until_log(rx: &Receiver<MountBatch>, want: &str) -> Vec<MountBatch> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut seen = Vec::new();
    let mut last = String::new();
    while let Ok(batch) = rx.recv_deadline(deadline) {
        if let Some(text) = batch.items.iter().find_map(|i| match i {
            MountItem::Text { text, .. } if text.text.starts_with("log ") => Some(&text.text),
            _ => None,
        }) {
            last = text.clone();
        }
        seen.push(batch);
        if last == want {
            return seen;
        }
    }
    panic!("the log never became {want}: {last:?}");
}

/// The view mounted with `testID` `wanted`.
fn test_id(batches: &[MountBatch], wanted: &str) -> NodeId {
    batches
        .iter()
        .flat_map(|b| &b.items)
        .find_map(|i| match i {
            MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some(wanted) => {
                Some(*id)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("{wanted} is mounted"))
}

/// Waits until view `id` is put in the window: only then can the platform
/// focus it.
fn until_inserted(rx: &Receiver<MountBatch>, id: NodeId) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while let Ok(batch) = rx.recv_deadline(deadline) {
        let inserted = |i: &MountItem| matches!(i, MountItem::Insert { child, .. } if *child == id);
        if batch.items.iter().any(inserted) {
            return;
        }
    }
    panic!("view {id} was not put back");
}

/// The opacity the batches last gave view `id`.
fn opacity(batches: &[MountBatch], id: NodeId) -> Option<f32> {
    batches
        .iter()
        .flat_map(|b| &b.items)
        .filter_map(|i| match i {
            MountItem::ViewStyle { id: i, style } if *i == id => Some(style.opacity),
            _ => None,
        })
        .next_back()
}

#[test]
fn a_focusable_view_is_a_stop_without_taking_presses() {
    let (engine, rx) = start();
    let first = until_log(&rx, "log ");
    let items = || first.iter().flat_map(|b| &b.items);
    let props = |wanted: &str| -> (NodeId, ViewProps) {
        items()
            .find_map(|i| match i {
                MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some(wanted) => {
                    Some((*id, (**props).clone()))
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("{wanted} is mounted"))
    };
    let events = |id: NodeId| -> EventMask {
        items()
            .filter_map(|i| match i {
                MountItem::Events { id: i, events } if *i == id => Some(*events),
                _ => None,
            })
            .next_back()
            .unwrap_or_default()
    };
    let stop = |(id, props): &(NodeId, ViewProps)| {
        props.focus_stop(events(*id).contains(EventKind::Press))
    };
    let (card, chart, plain, backdrop) = (
        props("card"),
        props("chart"),
        props("plain"),
        props("backdrop"),
    );
    // `focusable` makes the chart a stop; it takes no presses, so a press
    // on it is still the card's.
    assert_eq!(chart.1.focusable, Some(true));
    assert!(stop(&chart));
    let chart_events = events(chart.0);
    assert!(!chart_events.contains(EventKind::Press));
    assert!(chart_events.contains(EventKind::Focus) && chart_events.contains(EventKind::Blur));
    assert!(stop(&card), "a pressable is one by default");
    assert!(!stop(&plain), "a view that takes no presses is not");
    assert!(
        !stop(&backdrop),
        "`focusable={{false}}` keeps a pressable out"
    );
    // Its `focusStyle` follows the focus the platform reports.
    let tracked = items()
        .filter_map(|i| match i {
            MountItem::TrackStates { id, states } if *id == chart.0 => Some(*states),
            _ => None,
        })
        .next_back()
        .unwrap_or_default();
    assert_ne!(tracked & state::FOCUSED, 0, "it reports its focus");

    // As a platform reports the keyboard focus reaching it, then leaving.
    let control = engine.control();
    control.set_states(chart.0, state::FOCUSED);
    control.dispatch_event(chart.0, EventKind::Focus, EventPayload::None);
    let focused = until_log(&rx, "log focus");
    assert_eq!(opacity(&focused, chart.0), Some(0.5));
    control.set_states(chart.0, 0);
    control.dispatch_event(chart.0, EventKind::Blur, EventPayload::None);
    let blurred = until_log(&rx, "log focus|blur");
    assert_eq!(opacity(&blurred, chart.0), Some(1.0));
}

const PANEL: &str = r#"import { mount, signal, Text, View } from "nsh";

function App() {
  const log = signal<string[]>([]);
  const note = (s: string) => log.update((l) => [...l, s]);
  return (
    <View>
      <View testID="panel" onFocusIn={() => note("in")} onFocusOut={() => note("out")}>
        <View testID="a" focusable style={{ height: 20 }} />
        <View testID="b" focusable style={{ height: 20 }} />
      </View>
      <View testID="c" focusable style={{ height: 20 }} />
      <Text>{"log " + log().join("|")}</Text>
    </View>
  );
}

mount(App);
"#;

/// `onFocusIn` / `onFocusOut`: a panel hears the focus come into it and
/// leave it, not moves between the views inside it.
#[test]
fn a_panel_hears_the_focus_come_in_and_leave() {
    let (engine, rx) = start_with(PANEL, "panel");
    let first = until_log(&rx, "log ");
    let (a, b, c) = (
        test_id(&first, "a"),
        test_id(&first, "b"),
        test_id(&first, "c"),
    );
    let control = engine.control();
    let focus = |from: Option<NodeId>, to: NodeId| {
        if let Some(from) = from {
            control.set_states(from, 0);
            control.dispatch_event(from, EventKind::Blur, EventPayload::None);
        }
        control.set_states(to, state::FOCUSED);
        control.dispatch_event(to, EventKind::Focus, EventPayload::None);
    };
    focus(None, a);
    until_log(&rx, "log in");
    focus(Some(a), b);
    focus(Some(b), c);
    until_log(&rx, "log in|out");
    focus(Some(c), b);
    until_log(&rx, "log in|out|in");
}

const KEPT: &str = r#"import { mount, signal, Text, View } from "nsh";

function App() {
  const log = signal<string[]>([]);
  const note = (s: string) => log.update((l) => [...l, s]);
  const shown = signal(true);
  // The app keeps the view, and puts the same one back.
  const box = (
    <View testID="box" focusable onFocus={() => note("focus")} onBlur={() => note("blur")} />
  );
  return (
    <View>
      <View>{shown() ? box : null}</View>
      <View testID="toggle" onPress={() => shown.set(!shown())} />
      <View testID="mark" onPress={() => note("mark")} />
      <Text>{"log " + log().join("|")}</Text>
    </View>
  );
}

mount(App);
"#;

/// The focused view taken out of the window but kept: the core blurs it, and
/// the blur some platforms (UIKit, Android) report as their view goes is that
/// same one, not a second `onBlur`. Put back and focused again, it hears its
/// next blur.
#[test]
fn a_removed_view_hears_one_blur_where_the_platform_reports_it_too() {
    let (engine, rx) = start_with(KEPT, "kept");
    let first = until_log(&rx, "log ");
    let (box_, toggle, mark) = (
        test_id(&first, "box"),
        test_id(&first, "toggle"),
        test_id(&first, "mark"),
    );
    let control = engine.control();
    let press = |id| control.dispatch_event(id, EventKind::Press, EventPayload::None);
    let focus = |on: bool| {
        control.set_states(box_, if on { state::FOCUSED } else { 0 });
        let event = if on {
            EventKind::Focus
        } else {
            EventKind::Blur
        };
        control.dispatch_event(box_, event, EventPayload::None);
    };
    focus(true);
    until_log(&rx, "log focus");
    press(toggle);
    until_log(&rx, "log focus|blur");
    // The mouse leaves it before the platform takes the focus off it.
    control.set_states(box_, state::FOCUSED | state::HOVERED);
    control.set_states(box_, state::FOCUSED);
    focus(false);
    press(mark);
    until_log(&rx, "log focus|blur|mark");
    // A focus that comes only now is over already, as its blur is.
    focus(true);
    focus(false);
    // Back in the window, it hears the focus and the blur as before.
    press(toggle);
    until_inserted(&rx, box_);
    focus(true);
    focus(false);
    press(mark);
    until_log(&rx, "log focus|blur|mark|focus|blur|mark");
    // The platform's own blur came first, then the view goes: that one alone.
    focus(true);
    focus(false);
    press(toggle);
    press(mark);
    until_log(&rx, "log focus|blur|mark|focus|blur|mark|focus|blur|mark");
}

/// The app puts the view back before the platform reports the blur of its
/// removal: that is still the one the app heard.
#[test]
fn a_view_put_back_at_once_hears_no_second_blur() {
    let (engine, rx) = start_with(KEPT, "back-at-once");
    let first = until_log(&rx, "log ");
    let (box_, toggle, mark) = (
        test_id(&first, "box"),
        test_id(&first, "toggle"),
        test_id(&first, "mark"),
    );
    let control = engine.control();
    let send = |id, event| control.dispatch_event(id, event, EventPayload::None);
    control.set_states(box_, state::FOCUSED);
    send(box_, EventKind::Focus);
    until_log(&rx, "log focus");
    send(toggle, EventKind::Press);
    until_log(&rx, "log focus|blur");
    send(toggle, EventKind::Press);
    until_inserted(&rx, box_);
    control.set_states(box_, 0);
    send(box_, EventKind::Blur);
    send(mark, EventKind::Press);
    until_log(&rx, "log focus|blur|mark");
    // A new focus has its own blur.
    control.set_states(box_, state::FOCUSED);
    send(box_, EventKind::Focus);
    control.set_states(box_, 0);
    send(box_, EventKind::Blur);
    until_log(&rx, "log focus|blur|mark|focus|blur");
}

/// A platform that never saw the removed view lose the focus does not report
/// its `FOCUSED` state again when the view is back and focused: its blur is
/// still heard.
#[test]
fn a_view_put_back_hears_its_blur_without_a_new_focused_state() {
    let (engine, rx) = start_with(KEPT, "put-back");
    let first = until_log(&rx, "log ");
    let (box_, toggle) = (test_id(&first, "box"), test_id(&first, "toggle"));
    let control = engine.control();
    let send = |id, event| control.dispatch_event(id, event, EventPayload::None);
    control.set_states(box_, state::FOCUSED);
    send(box_, EventKind::Focus);
    until_log(&rx, "log focus");
    send(toggle, EventKind::Press);
    until_log(&rx, "log focus|blur");
    send(toggle, EventKind::Press);
    until_inserted(&rx, box_);
    send(box_, EventKind::Focus);
    send(box_, EventKind::Blur);
    until_log(&rx, "log focus|blur|focus|blur");
}

const FOCUS_ON_LAYOUT: &str = r#"import { mount, signal, Text, View } from "nsh";
import { Input, type InputRef } from "nsh/base";

function App() {
  const gap = signal(0);
  const top = signal(10);
  let field: InputRef;
  return (
    <View
      style={{ height: 200 }}
      onLayout={() => {
        field.focus();
        gap.set(40);
      }}
    >
      <View style={{ height: gap() }} onLayout={(e) => top.set(10 + e.bounds.size.height)} />
      <Input
        testID="field"
        ref={(r) => { field = r; }}
        style={{ position: "absolute", top: top(), width: 100, height: 20 }}
      />
      <Text>{"log " + top()}</Text>
    </View>
  );
}

mount(App);
"#;

/// A field focused as it is first laid out, then moved by a later commit of
/// the same turn (what the focus came with changed the layout around it):
/// the platform hears where the field is before its focus, since it applies
/// a batch in order and may refuse a focus to a view without an area.
#[test]
fn a_field_focused_on_its_first_layout_has_its_frame_first() {
    let (_engine, rx) = start_with(FOCUS_ON_LAYOUT, "on-layout");
    let batches = until_log(&rx, "log 50");
    let field = test_id(&batches, "field");
    let batch = batches
        .iter()
        .find(|b| {
            b.items.iter().any(|i| {
                matches!(i, MountItem::Command { id, command: nsh_core::Command::Focus } if *id == field)
            })
        })
        .expect("the focus goes out");
    // `None` is the focus.
    let order: Vec<Option<f32>> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Frame { id, frame } if *id == field => Some(Some(frame.origin.y.0)),
            MountItem::Command {
                id,
                command: nsh_core::Command::Focus,
            } if *id == field => Some(None),
            _ => None,
        })
        .collect();
    assert_eq!(order, [Some(10.0), None, Some(50.0)]);
}
