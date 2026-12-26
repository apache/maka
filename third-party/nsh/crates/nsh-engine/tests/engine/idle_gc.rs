//! The idle cycle collection: it runs after commits that made or detached
//! nodes, not after ones that only changed what nodes show, and waits for a
//! scroll to end.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use crossbeam_channel::Receiver;
use nsh_core::{
    ApproxTextEngine, EventKind, EventPayload, MountBatch, MountItem, ViewKind,
    geometry::{point, px},
};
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

#[test]
fn a_scroll_puts_the_collection_off_until_it_ends() {
    // Each report shows another row: nodes come and go while it scrolls.
    let (engine, rx, monitor) = start(
        "scroll",
        r#"import { mount, Scroll, signal, Text, View } from "nsh";
const first = signal(0);
const page = () => [0, 1, 2, 3].map((i) => first() + i);
mount(() => (
  <Scroll style={{ flex: 1 }} onScroll={(e) => first.set(Math.floor(e.offset.y / 10))}>
    <Each of={page()}>{(row) => <Text>{`row ${row()}`}</Text>}</Each>
    <View style={{ height: 100000 }} />
  </Scroll>
));
"#,
    );
    let mounted = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("first frame");
    let scroll = mounted
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Create {
                id,
                kind: ViewKind::Scroll,
            } => Some(*id),
            _ => None,
        })
        .expect("a scroll view");
    wait_for(&rx, Duration::from_secs(10), || {
        monitor.snapshot().gc.count > 0
    });

    // Longer than the wait (5 s) after which a busy engine collects anyway.
    let started = Instant::now();
    let mut y = 0.0;
    let mut shown = 0;
    let mut last = started;
    while started.elapsed() < Duration::from_millis(6500) {
        // A machine too busy to run this thread leaves the engine quiet: that
        // is a pause in the scroll, which may collect.
        if last.elapsed() > Duration::from_millis(80) {
            eprintln!("the test thread stalled at {:?}", started.elapsed());
            return;
        }
        last = Instant::now();
        y += 10.0;
        engine
            .control()
            .scroll(scroll, point(px(0.0), px(y)), u32::MAX);
        // One report a display frame, as a platform sends them.
        shown += texts(&drain(&rx, Duration::from_millis(16))).len();
        let collected = monitor.snapshot().gc.count;
        assert!(
            collected == 1 || last.elapsed() > Duration::from_millis(80),
            "collected at {:?}",
            started.elapsed()
        );
    }
    assert!(shown > 20, "the scroll shows other rows: {shown}");

    // It ended: the collection that waited runs.
    wait_for(&rx, Duration::from_secs(4), || {
        monitor.snapshot().gc.count > 1
    });
}
