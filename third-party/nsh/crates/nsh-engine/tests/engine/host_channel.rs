//! `nsh/host` with the embedding app's `HostChannel`: launch parameters,
//! events (kept until the app listens, and while no app runs), calls the
//! host answers at once, later from another thread, with an error, not at
//! all or that it does not handle, posts, stopping to listen, and events
//! that come faster than the app handles them.

use std::{
    collections::HashSet,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use crossbeam_channel::Receiver;
use nsh_core::{ApproxTextEngine, MountBatch, MountItem, Size, geometry::px, time::Clock};
use nsh_engine::{
    Bundle, Engine, EngineConfig, EngineControl, HostChannel, JsonValue, perf::PerfMonitor,
};
use serde_json::json;

use crate::ChannelSink;

fn bundle(app: &str) -> Bundle {
    static APPS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let dir = crate::temporary_root().join(format!(
        "nsh-host-channel-{}-{}",
        std::process::id(),
        APPS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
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
    let bytecode = nsh_js::compile_bytecode_with(&bundle.code, false, &[]).unwrap();
    // SAFETY: compiled just now by this runtime.
    unsafe { Bundle::bytecode(bytecode) }.with_policy(nsh_engine::Policy {
        declared: Some(
            nsh_core::access::Capabilities::from_json(&json!({ "host": true })).unwrap(),
        ),
        ..Default::default()
    })
}

fn start(bundle: Bundle, host: &HostChannel) -> (Engine, Receiver<MountBatch>) {
    start_with_clock(bundle, host, Clock::system())
}

fn start_with_clock(
    bundle: Bundle,
    host: &HostChannel,
    clock: Clock,
) -> (Engine, Receiver<MountBatch>) {
    let (tx, rx) = crossbeam_channel::unbounded();
    let config = EngineConfig {
        viewport: Size::new(px(400.0), px(600.0)),
        host: host.clone(),
        clock,
        ..EngineConfig::new(bundle)
    };
    (
        Engine::start(config, || ApproxTextEngine, ChannelSink(tx)).unwrap(),
        rx,
    )
}

/// Moves `engine`'s manual clock by `ms` and waits until it got there.
fn advance(engine: &Engine, ms: u64) {
    let (tx, rx) = crossbeam_channel::bounded(1);
    engine
        .control()
        .advance_clock(Duration::from_millis(ms), move || {
            let _ = tx.send(());
        });
    rx.recv_timeout(Duration::from_secs(10)).unwrap();
}

/// Waits for a shown text containing every one of `parts` and returns it;
/// panics with the last text after a few seconds.
fn wait_for(rx: &Receiver<MountBatch>, parts: &[&str]) -> String {
    let mut last = String::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        let Ok(batch) = rx.recv_timeout(Duration::from_millis(100)) else {
            continue;
        };
        for item in batch.items {
            if let MountItem::Text { text, .. } = item {
                last = text.text.to_string();
            }
        }
        if parts.iter().all(|p| last.contains(p)) {
            return last;
        }
    }
    panic!("no text with {parts:?}; last: {last}");
}

/// The texts shown within `time`.
fn texts_within(rx: &Receiver<MountBatch>, time: Duration) -> Vec<String> {
    let mut texts = Vec::new();
    let deadline = std::time::Instant::now() + time;
    while let Ok(batch) = rx.recv_deadline(deadline) {
        for item in batch.items {
            if let MountItem::Text { text, .. } = item {
                texts.push(text.text.to_string());
            }
        }
    }
    texts
}

const APP: &str = r#"import { mount, signal, Text } from "nsh";
import { host } from "nsh";

const log = signal<string[]>([]);
const say = (s: string) => log.set([...log(), s]);

say(`params ${host.params.conversation} ${typeof host.params}`);

// Listened to after the event came: kept until then.
setTimeout(() => {
  host.on("early", (d: any) => say(`early ${d.a}`));
}, 10);
const off = host.on("ping", (d) => say(`ping ${d}`));
host.on("stop", () => off());

host.call("echo", { n: 1 }).then((v: any) => say(`echo ${v.got.n}`));
host.call("fail").catch((e) => say(`fail ${e instanceof Error} ${e.code} ${e.message}`));
host.call("missing").catch((e) => say(`missing ${e.code} ${e.message}`));
host.call("dropped").catch((e) => say(`dropped ${e.code} ${e.message}`));
host.call("later", 21).then((v) => say(`later ${v}`));
host.post("analytics", { screen: "home", f: () => 1 });
try {
  host.on("", () => {});
} catch (e) {
  say(`bad ${(e as Error).name}`);
}
host.call(42 as any).catch((e) => say(`not a name ${e.name}`));

mount(() => <Text>{log().join(" | ")}</Text>);
"#;

#[test]
fn the_app_and_its_host_talk() {
    let host = HostChannel::new();
    let mut params = serde_json::Map::new();
    params.insert("conversation".into(), json!("c-42"));
    host.set_params(params);
    // Before the app runs: kept for it.
    host.send("early", json!({ "a": 1 })).unwrap();
    host.handle("echo", |call| {
        let data = call.data().clone();
        call.resolve(json!({ "got": data }));
    });
    host.handle("fail", |call| call.reject("nope"));
    host.handle("dropped", drop);
    host.handle("later", |call| {
        // Answered from another thread, later.
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            let n = call.data().as_i64().unwrap_or(0);
            call.resolve(json!(n * 2));
        });
    });
    let (posts_tx, posts) = crossbeam_channel::unbounded();
    host.handle("analytics", move |call| {
        assert!(call.is_post());
        let _ = posts_tx.send(call.data().clone());
    });

    let (engine, rx) = start(bundle(APP), &host);
    let text = wait_for(
        &rx,
        &[
            "params c-42 object",
            "early 1",
            "echo 1",
            "fail true ERR_NSH_HOST_ERROR nope",
            "missing ERR_NSH_HOST_ERROR host.call(\"missing\"): the embedding app handles no \"missing\"",
            "dropped ERR_NSH_HOST_ERROR host.call(\"dropped\"): the embedding app did not answer",
            "later 42",
            "bad TypeError",
            "not a name TypeError",
        ],
    );
    assert!(!text.contains("ping"), "{text}");
    // Functions are left out, as `JSON.stringify` leaves them.
    assert_eq!(
        posts.recv_timeout(Duration::from_secs(1)).unwrap(),
        json!({ "screen": "home" })
    );

    host.send("ping", json!(1)).unwrap();
    wait_for(&rx, &["ping 1"]);
    // No listener any more: kept, not delivered.
    host.send("stop", JsonValue::Null).unwrap();
    host.send("ping", json!(2)).unwrap();
    let texts = texts_within(&rx, Duration::from_millis(300));
    assert!(texts.iter().all(|t| !t.contains("ping 2")), "{texts:?}");
    drop(engine);
}

const LISTENER: &str = r#"import { mount, signal, Text } from "nsh";
import { host } from "nsh";

const seen = signal<string[]>([]);
host.on("open", (d: any) => seen.set([...seen(), d.id]));
mount(() => <Text>{`opened ${seen().join(",")}`}</Text>);
"#;

#[test]
fn events_wait_for_the_next_app() {
    let host = HostChannel::new();
    let (engine, rx) = start(bundle(LISTENER), &host);
    host.send("open", json!({ "id": "a" })).unwrap();
    wait_for(&rx, &["opened a"]);
    drop(engine);
    // No app runs: the next one gets them, in order.
    host.send("open", json!({ "id": "b" })).unwrap();
    host.send("open", json!({ "id": "c" })).unwrap();
    let (engine, rx) = start(bundle(LISTENER), &host);
    wait_for(&rx, &["opened b,c"]);
    drop(engine);
    assert!(host.send("", JsonValue::Null).is_err());
}

const PARAMS: &str = r#"import { mount, Text } from "nsh";
import { host } from "nsh";

mount(() => <Text>{`keys ${Object.keys(host.params).length}`}</Text>);
"#;

#[test]
fn an_app_without_parameters_reads_an_empty_object() {
    let (engine, rx) = start(bundle(PARAMS), &HostChannel::new());
    wait_for(&rx, &["keys 0"]);
    drop(engine);
}

const PARAMS_ONLY: &str = r#"import { mount, signal, Text } from "nsh";
import { host } from "nsh";

const call = signal("pending");
host.call("echo", 1).catch((e) => call.set(String(e.code)));
mount(() => (
  <Text>{`conversation ${host.params.conversation} available ${host.available()} call ${call()}`}</Text>
));
"#;

#[test]
fn parameters_alone_leave_calls_to_the_platform() {
    // The web page's case: it passes parameters and answers calls with its
    // own host, so the app's calls must not go to a channel that handles
    // none. Here the platform has no host: the call fails as it says so.
    let host = HostChannel::new();
    let mut params = serde_json::Map::new();
    params.insert("conversation".into(), json!("c-42"));
    host.set_params(params);
    let (engine, rx) = start(bundle(PARAMS_ONLY), &host);
    wait_for(
        &rx,
        &[
            "conversation c-42",
            "available false",
            "call ERR_FEATURE_UNAVAILABLE_ON_PLATFORM",
        ],
    );
    drop(engine);
}

const QUITTER: &str = r#"import { host, mount, signal, Text } from "nsh";
import { Application } from "nsh/desktop";

Application.on("quit", async () => {
  host.post("quit", "started");
  await new Promise((resolve) => setTimeout(resolve, 20));
  host.post("quit", "saved");
});
const stop = Application.on("quit", () => host.post("quit", "stopped listener"));
stop();
// Work that never ends (kept, so it is not collected).
const forever = new Promise<void>(() => {});
Application.on("quit", () => forever);

// The listeners reach the core in a turn after this one.
const ready = signal(false);
setTimeout(() => ready.set(true), 30);
mount(() => <Text>{ready() ? "ready" : "starting"}</Text>);
"#;

#[test]
fn quit_listeners_run_and_are_awaited_as_the_engine_stops() {
    let host = HostChannel::new();
    let (posts_tx, posts) = crossbeam_channel::unbounded();
    host.handle("quit", move |call| {
        let _ = posts_tx.send(call.data().clone());
    });
    let (engine, rx) = start(bundle(QUITTER), &host);
    wait_for(&rx, &["ready"]);
    let started = std::time::Instant::now();
    drop(engine);
    // One listener never settles: the engine stops it after its time.
    let took = started.elapsed();
    assert!(took >= Duration::from_millis(150), "stopped after {took:?}");
    assert!(took < Duration::from_secs(2), "stopped after {took:?}");
    let posts: Vec<_> = posts.try_iter().collect();
    assert_eq!(posts, [json!("started"), json!("saved")]);
}

/// An app whose quit listener waits for a timer, then posts `late`, and
/// the app that follows it, which hands the `open` events it hears to the
/// host.
const LATE_QUITTER: &str = r#"import { host, mount, signal, Text } from "nsh";
import { Application } from "nsh/desktop";

Application.on("quit", async () => {
  host.post("quit", "started");
  await new Promise((resolve) => setTimeout(resolve, 50));
  host.post("late");
});
const ready = signal(false);
setTimeout(() => ready.set(true), 30);
mount(() => <Text>{ready() ? "ready" : "starting"}</Text>);
"#;

const OPENED: &str = r#"import { host, mount, Text } from "nsh";

host.on("open", (id: number) => host.post("opened", id));
mount(() => <Text>opened</Text>);
"#;

/// A channel whose quitting app runs `step` and sends two `open` events as
/// its quit listener starts; its `late` post sends the quitting turn's
/// event. The returned slot holds the engine's control once it starts.
fn host_queueing_during_quit(
    step: impl Fn(&EngineControl) + Send + Sync + 'static,
) -> (HostChannel, Arc<std::sync::OnceLock<EngineControl>>) {
    let host = HostChannel::new();
    let control = Arc::new(std::sync::OnceLock::<EngineControl>::new());
    let quitting = control.clone();
    let opens = host.clone();
    host.handle("quit", move |call| {
        if call.data().as_str() == Some("started") {
            step(quitting.get().unwrap());
            opens.send("open", json!(1)).unwrap();
            opens.send("open", json!(2)).unwrap();
        }
    });
    let late = host.clone();
    host.handle("late", move |_| {
        late.send("open", json!(3)).unwrap();
    });
    (host, control)
}

/// The `open` events the next app hears, in order.
fn opens_heard_by_the_next_app(host: &HostChannel, count: usize) -> Vec<JsonValue> {
    let (opened_tx, opened) = crossbeam_channel::unbounded();
    host.handle("opened", move |call| {
        let _ = opened_tx.send(call.data().clone());
    });
    let (engine, _rx) = start(bundle(OPENED), host);
    let mut heard = Vec::new();
    while heard.len() < count {
        let Ok(data) = opened.recv_timeout(Duration::from_secs(5)) else {
            break;
        };
        heard.push(data);
    }
    drop(engine);
    heard
}

#[test]
fn events_sent_after_a_flush_while_the_app_quits_reach_the_next_app_in_order() {
    let (host, control) = host_queueing_during_quit(|control| control.flush(|_| {}));
    let (engine, rx) = start(bundle(LATE_QUITTER), &host);
    assert!(control.set(engine.control()).is_ok());
    wait_for(&rx, &["ready"]);
    drop(engine);

    assert_eq!(
        opens_heard_by_the_next_app(&host, 3),
        [json!(1), json!(2), json!(3)]
    );
}

#[test]
fn events_sent_after_a_clock_advance_while_the_app_quits_reach_the_next_app_in_order() {
    let (host, control) = host_queueing_during_quit(|control| {
        control.advance_clock(Duration::from_millis(50), || {})
    });
    let (engine, rx) = start_with_clock(bundle(LATE_QUITTER), &host, Clock::manual(UNIX_EPOCH));
    assert!(control.set(engine.control()).is_ok());
    advance(&engine, 40);
    wait_for(&rx, &["ready"]);
    drop(engine);

    assert_eq!(
        opens_heard_by_the_next_app(&host, 3),
        [json!(1), json!(2), json!(3)]
    );
}

#[test]
fn events_sent_while_the_app_quits_reach_the_next_app_in_order() {
    let host = HostChannel::new();
    let (started_tx, started) = crossbeam_channel::unbounded();
    host.handle("quit", move |_| {
        let _ = started_tx.send(());
    });
    // The last turn of the quit listeners sends the second event, after the
    // engine took the first off its queue.
    let late = host.clone();
    host.handle("late", move |_| {
        late.send("open", json!(2)).unwrap();
    });
    let (engine, rx) = start(bundle(LATE_QUITTER), &host);
    wait_for(&rx, &["ready"]);
    let dropping = std::thread::spawn(move || drop(engine));
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    host.send("open", json!(1)).unwrap();
    dropping.join().unwrap();

    let (opened_tx, opened) = crossbeam_channel::unbounded();
    host.handle("opened", move |call| {
        let _ = opened_tx.send(call.data().clone());
    });
    let (engine, _rx) = start(bundle(OPENED), &host);
    let heard: Vec<_> = (0..2)
        .map(|_| opened.recv_timeout(Duration::from_secs(5)).unwrap())
        .collect();
    assert_eq!(heard, [json!(1), json!(2)]);
    drop(engine);
}

#[test]
fn an_app_without_quit_listeners_stops_at_once() {
    let host = HostChannel::new();
    let (engine, rx) = start(
        bundle(r#"import { mount, Text } from "nsh"; mount(() => <Text>ready</Text>);"#),
        &host,
    );
    wait_for(&rx, &["ready"]);
    let started = std::time::Instant::now();
    drop(engine);
    assert!(started.elapsed() < Duration::from_millis(150));
}

#[test]
fn a_quit_listener_that_never_returns_is_interrupted() {
    let host = HostChannel::new();
    let app = r#"import { mount, signal, Text } from "nsh";
import { Application } from "nsh/desktop";

Application.on("quit", () => {
  for (;;) {}
});
const ready = signal(false);
setTimeout(() => ready.set(true), 30);
mount(() => <Text>{ready() ? "ready" : "starting"}</Text>);
"#;
    let (engine, rx) = start(bundle(app), &host);
    wait_for(&rx, &["ready"]);
    let started = std::time::Instant::now();
    drop(engine);
    let took = started.elapsed();
    assert!(took < Duration::from_secs(2), "stopped after {took:?}");
}

/// An app whose `work` events each take 4–5 ms until the time they carry
/// (milliseconds since the epoch), and nothing after it, beside a 10 ms
/// timer that shows how often it ran.
const WORK: &str = r#"import { mount, signal, Text } from "nsh";
import { host } from "nsh";

const ticks = signal(0);
host.on("work", (until: number) => {
  if (Date.now() >= until) return;
  const end = Date.now() + 5;
  while (Date.now() < end) {}
});
setInterval(() => ticks.set(ticks() + 1), 10);
mount(() => <Text>{`ticks ${ticks()}`}</Text>);
"#;

/// [`WORK`] with nothing that changes on screen: no display frames come one
/// after another, so the idle collection waits `IDLE_GC_LONGEST` (5 s) at most.
const WORK_STILL: &str = r#"import { mount, Text } from "nsh";
import { host } from "nsh";

host.on("work", (until: number) => {
  if (Date.now() >= until) return;
  const end = Date.now() + 5;
  while (Date.now() < end) {}
});
mount(() => <Text>still</Text>);
"#;

/// Sends `work` about every millisecond, about four times as often as
/// [`WORK`] handles it, so that the engine's queue never empties, until the
/// returned flag is set; the events are slow until `slow` from now.
fn work_stream(
    host: &HostChannel,
    slow: Duration,
) -> (Arc<AtomicBool>, std::thread::JoinHandle<()>) {
    let until = (SystemTime::now() + slow)
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let stop = Arc::new(AtomicBool::new(false));
    let (host, flag) = (host.clone(), stop.clone());
    let sender = std::thread::spawn(move || {
        while !flag.load(Ordering::Relaxed) {
            host.send("work", json!(until)).unwrap();
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    (stop, sender)
}

#[test]
fn timers_run_and_commit_while_events_come_faster_than_they_are_handled() {
    let host = HostChannel::new();
    let (engine, rx) = start(bundle(WORK), &host);
    wait_for(&rx, &["ticks 1"]);
    let (stop, sender) = work_stream(&host, Duration::from_millis(900));
    // The queue fills; what was shown before it did is not counted.
    std::thread::sleep(Duration::from_millis(200));
    while rx.try_recv().is_ok() {}
    let texts = texts_within(&rx, Duration::from_millis(600));
    stop.store(true, Ordering::Relaxed);
    sender.join().unwrap();
    let ticks: HashSet<&String> = texts.iter().filter(|t| t.starts_with("ticks ")).collect();
    // Taking every queued event before the turn held off the timer and the
    // commit for as long as the events came.
    assert!(
        ticks.len() >= 3,
        "the timer runs and its text is committed: {texts:?}"
    );
    drop(engine);
}

#[test]
fn the_idle_collection_still_runs_while_the_queue_never_empties() {
    let host = HostChannel::new();
    let (engine, rx) = start(bundle(WORK_STILL), &host);
    let monitor = Arc::new(PerfMonitor::new());
    engine.control().set_perf_monitor(Some(monitor.clone()));
    wait_for(&rx, &["still"]);
    // The mount made nodes; from now on the engine is never quiet.
    let (stop, sender) = work_stream(&host, Duration::from_secs(8));
    let deadline = std::time::Instant::now() + Duration::from_secs(7);
    while monitor.snapshot().gc.count == 0 && std::time::Instant::now() < deadline {
        let _ = rx.recv_timeout(Duration::from_millis(50));
    }
    // Read while the events still come: once they stop the queue empties.
    let collected = monitor.snapshot().gc.count;
    stop.store(true, Ordering::Relaxed);
    sender.join().unwrap();
    // `IDLE_GC_LONGEST`: an engine never quiet still collects every 5 s,
    // which it did only when the queue happened to be empty.
    assert!(collected > 0, "no collection while the events came");
    drop(engine);
}
