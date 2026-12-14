//! The idle cycle collection: it runs after commits that made or detached
//! nodes, not after ones that only changed what nodes show.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use crossbeam_channel::Receiver;
use nsh_core::{ApproxTextEngine, EventKind, EventPayload, MountBatch, MountItem};
use nsh_engine::{Bundle, Engine, EngineConfig, perf::PerfMonitor};

use crate::ChannelSink;

fn start(name: &str, app: &str) -> (Engine, Receiver<MountBatch>, Arc<PerfMonitor>) {
    let dir = crate::temporary_root().join(format!("nsh-idle-gc-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("App.tsx");
    std::fs::write(&entry, app).unwrap();
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry,
        minify: false,
        split: false,
        ui_sets: vec![nsh_base::registry().into()],
        ..Default::default()
    })
    .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let (tx, rx) = crossbeam_channel::unbounded();
    let config = EngineConfig::new(nsh_engine::App::Js(Bundle::source(bundle.code)));
    let engine = Engine::start(config, || ApproxTextEngine, ChannelSink(tx)).unwrap();
    let monitor = Arc::new(PerfMonitor::new());
    engine.control().set_perf_monitor(Some(monitor.clone()));
    (engine, rx, monitor)
}

/// Takes the batches that come within `wait`.
fn drain(rx: &Receiver<MountBatch>, wait: Duration) -> Vec<MountBatch> {
    let end = Instant::now() + wait;
    let mut batches = Vec::new();
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(batch) => batches.push(batch),
            Err(_) => break,
        }
    }
    batches
}

/// Waits (taking the batches) until `done` holds, at most `wait`.
fn wait_for(
    rx: &Receiver<MountBatch>,
    wait: Duration,
    mut done: impl FnMut() -> bool,
) -> Vec<MountBatch> {
    let end = Instant::now() + wait;
    let mut batches = Vec::new();
    while !done() {
        assert!(Instant::now() < end, "timed out");
        batches.extend(drain(rx, Duration::from_millis(50)));
    }
    batches
}

fn texts(batches: &[MountBatch]) -> Vec<String> {
    batches
        .iter()
        .flat_map(|b| &b.items)
        .filter_map(|i| match i {
            MountItem::Text { text, .. } => Some(text.text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn text_updates_on_a_timer_do_not_collect_when_idle() {
    // Quiet between ticks (longer than the idle collection's wait), and the
    // heap grows so the memory reading has something to follow.
    let (_engine, rx, monitor) = start(
        "text",
        r#"import { mount, signal, Text, View } from "nsh";
const tick = signal(0);
const kept: string[] = [];
setInterval(() => {
  kept.push("x".repeat(4096) + tick());
  tick.set(tick() + 1);
}, 400);
mount(() => <View><Text>{`tick ${tick()}`}</Text></View>);
"#,
    );
    // The first mount made nodes: one collection, then a memory reading.
    wait_for(&rx, Duration::from_secs(10), || {
        monitor.snapshot().gc.count > 0
    });
    let first = monitor
        .snapshot()
        .memory
        .expect("read after the collection");

    let batches = drain(&rx, Duration::from_secs(4));
    let ticks = texts(&batches)
        .iter()
        .filter(|t| t.starts_with("tick "))
        .count();
    assert!(ticks >= 5, "the timer updates the text: {ticks} updates");
    assert_eq!(
        monitor.snapshot().gc.count,
        1,
        "no collection for text updates"
    );

    // The memory reading still follows the app without collections.
    wait_for(&rx, Duration::from_secs(8), || {
        monitor
            .snapshot()
            .memory
            .is_some_and(|m| m.js_heap > first.js_heap + 16 * 1024)
    });
    assert_eq!(
        monitor.snapshot().gc.count,
        1,
        "no collection for text updates"
    );
}

#[test]
fn removing_a_subtree_collects_when_idle_and_frees_its_views() {
    let (engine, rx, monitor) = start(
        "remove",
        r#"import { mount, signal, Text, View } from "nsh";
const shown = signal(true);
mount(() => (
  <View>
    <View onPress={() => shown.set(false)}><Text>hide</Text></View>
    {shown() && <View>{Array.from({ length: 20 }, (_, i) => <Text>{`row ${i}`}</Text>)}</View>}
  </View>
));
"#,
    );
    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first frame");
    let button = first
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("a button");
    wait_for(&rx, Duration::from_secs(10), || {
        monitor.snapshot().gc.count > 0
    });
    // Nothing more to collect until the subtree goes.
    drain(&rx, Duration::from_millis(1500));
    assert_eq!(monitor.snapshot().gc.count, 1);

    engine
        .control()
        .dispatch_event(button, EventKind::Press, EventPayload::None);
    let mut batches = wait_for(&rx, Duration::from_secs(10), || {
        monitor.snapshot().gc.count > 1
    });
    batches.extend(drain(&rx, Duration::from_millis(500)));
    let deleted = batches
        .iter()
        .flat_map(|b| &b.items)
        .filter(|i| matches!(i, MountItem::Delete { .. }))
        .count();
    assert!(deleted >= 20, "the subtree's views are deleted: {deleted}");
}
