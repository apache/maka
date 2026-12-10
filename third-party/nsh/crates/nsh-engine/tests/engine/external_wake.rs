//! A host whose engine runs on its own event loop (`LocalEngine`, the web's
//! main thread) learns when there is work outside a pump: a task woken by
//! one of the host's callbacks (a WebSocket message through wasm-bindgen)
//! calls the wake set with `LocalEngine::set_wake` exactly once, and the
//! next pump runs it. What a pump wakes itself it runs, without a wake.
//! A pump's rounds each handle what was queued when they began, so what
//! handling keeps sending waits for a turn, and what they leave wakes.

use std::{
    cell::RefCell,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use crossbeam_channel::Receiver;
use nsh_core::{
    ApproxTextEngine, EventKind, EventPayload, MountBatch, MountItem, NodeId, element::Root,
    prelude::*,
};
use nsh_engine::{App, EngineConfig, EngineContext, EngineControl, LocalEngine};
use tokio::sync::oneshot;

use crate::ChannelSink;

thread_local! {
    /// What the app's task waits for: sent by the test, as a host's
    /// callback would deliver it.
    static MESSAGE: RefCell<Option<oneshot::Receiver<String>>> = const { RefCell::new(None) };
    /// What a task's destructor read from this engine's context.
    static RELEASED: RefCell<Option<Arc<Mutex<Option<&'static str>>>>> = const { RefCell::new(None) };
    /// The engine's control and the view a press goes to, for the press
    /// listener to press it again.
    static AGAIN: RefCell<Option<(EngineControl, NodeId)>> = const { RefCell::new(None) };
}

/// The host value one engine was given, read again when a task drops.
struct EngineId(&'static str);

/// Records the context a task's destructor sees.
struct Probe {
    seen: Arc<Mutex<Option<&'static str>>>,
}

impl Drop for Probe {
    fn drop(&mut self) {
        let found = engine_context::<EngineId>().map(|id| id.0);
        *self.seen.lock().expect("probe") = Some(found.unwrap_or("none"));
    }
}

/// A task that is still running when the engine drops.
#[component]
fn Holding() -> impl IntoElement {
    let seen = RELEASED.with(|slot| slot.borrow().clone().expect("probe slot"));
    spawn(async move {
        let _probe = Probe { seen };
        std::future::pending::<()>().await;
    });
    text("held")
}

#[component]
fn Echo() -> impl IntoElement {
    let shown = signal(String::from("waiting"));
    let message = MESSAGE.with(|m| m.borrow_mut().take());
    spawn(async move {
        if let Some(message) = message
            && let Ok(text) = message.await
        {
            shown.set(text);
        }
    });
    text(move || shown.get())
}

#[component]
fn Relay() -> impl IntoElement {
    let shown = signal(String::from("waiting"));
    let (tx, rx) = oneshot::channel::<String>();
    // Polled first, so it waits: the next task wakes it, inside the pump.
    spawn(async move {
        if let Ok(text) = rx.await {
            shown.set(text);
        }
    });
    spawn(async move {
        let _ = tx.send("relayed".into());
        // So is a task spawned there.
        spawn(async move {
            shown.update(|text| text.push('!'));
        });
    });
    text(move || shown.get())
}

/// The texts in the batches received so far.
fn texts(rx: &Receiver<MountBatch>) -> Vec<String> {
    let mut texts = Vec::new();
    while let Ok(batch) = rx.recv_timeout(Duration::from_millis(10)) {
        for item in &batch.items {
            if let MountItem::Text { text, .. } = item {
                texts.push(text.text.clone());
            }
        }
    }
    texts
}

#[test]
fn dropping_a_local_engine_drops_a_task_in_that_engines_context() {
    let seen = Arc::new(Mutex::new(None));
    RELEASED.with(|slot| *slot.borrow_mut() = Some(seen.clone()));
    let (tx, _rx) = crossbeam_channel::unbounded();
    let config = EngineConfig {
        context: EngineContext::default().with(EngineId("own")),
        ..EngineConfig::new(App::Rust(Root::of::<Holding>()))
    };
    let mut engine = LocalEngine::start(config, ApproxTextEngine, ChannelSink(tx)).unwrap();
    // The first pump polls the task, so the probe is alive inside it.
    engine.pump();
    assert_eq!(
        *seen.lock().expect("probe"),
        None,
        "the task is still running"
    );
    // Another engine's context is current. The drop must read its own.
    let _outer = EngineContext::default().with(EngineId("outer")).enter();
    drop(engine);
    assert_eq!(*seen.lock().expect("probe"), Some("own"));
    assert_eq!(
        engine_context::<EngineId>().as_deref().map(|id| id.0),
        Some("outer"),
        "the outer engine's context is restored"
    );
    RELEASED.with(|slot| *slot.borrow_mut() = None);
}

#[test]
fn external_wake_asks_for_one_pump_and_the_pump_runs_the_task() {
    let (send, message) = oneshot::channel();
    MESSAGE.with(|m| *m.borrow_mut() = Some(message));
    let (tx, rx) = crossbeam_channel::unbounded();
    let config = EngineConfig::new(App::Rust(Root::of::<Echo>()));
    let mut engine = LocalEngine::start(config, ApproxTextEngine, ChannelSink(tx)).unwrap();
    let wakes = Arc::new(AtomicUsize::new(0));
    let counted = wakes.clone();
    engine.set_wake(Arc::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
    }));
    engine.pump();
    assert_eq!(texts(&rx).last().map(String::as_str), Some("waiting"));
    // Nothing is due: no timer, no input; the task waits for the host.
    let before = wakes.load(Ordering::SeqCst);
    // The host's callback, outside any pump.
    send.send("hello".into()).unwrap();
    assert_eq!(
        wakes.load(Ordering::SeqCst) - before,
        1,
        "one wake for one woken task"
    );
    assert!(texts(&rx).is_empty(), "nothing runs before the host pumps");
    engine.pump();
    assert_eq!(texts(&rx).last().map(String::as_str), Some("hello"));
    assert_eq!(
        wakes.load(Ordering::SeqCst) - before,
        1,
        "running the task asks for no further pump"
    );
}

#[test]
fn external_wake_is_optional() {
    // Without a wake the engine behaves as before: the host pumps at the
    // deadline or on input, and the woken task runs then.
    let (send, message) = oneshot::channel();
    MESSAGE.with(|m| *m.borrow_mut() = Some(message));
    let (tx, rx) = crossbeam_channel::unbounded();
    let config = EngineConfig::new(App::Rust(Root::of::<Echo>()));
    let mut engine = LocalEngine::start(config, ApproxTextEngine, ChannelSink(tx)).unwrap();
    engine.pump();
    assert_eq!(texts(&rx).last().map(String::as_str), Some("waiting"));
    send.send("later".into()).unwrap();
    engine.pump();
    assert_eq!(texts(&rx).last().map(String::as_str), Some("later"));
}

#[test]
fn external_wake_is_not_called_for_what_a_pump_wakes() {
    let (tx, rx) = crossbeam_channel::unbounded();
    let config = EngineConfig::new(App::Rust(Root::of::<Relay>()));
    let mut engine = LocalEngine::start(config, ApproxTextEngine, ChannelSink(tx)).unwrap();
    let wakes = Arc::new(AtomicUsize::new(0));
    let counted = wakes.clone();
    assert!(engine.needs_pump(), "startup left task work queued");
    engine.set_wake(Arc::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
    }));
    assert_eq!(
        wakes.load(Ordering::SeqCst),
        1,
        "installing the callback announces already queued work once"
    );
    // The first pump polls the tasks: one wakes the other and spawns a
    // third, and the same pump runs both.
    engine.pump();
    assert_eq!(texts(&rx).last().map(String::as_str), Some("relayed!"));
    assert_eq!(
        wakes.load(Ordering::SeqCst),
        1,
        "the pump adds no wake to the one announced at installation"
    );
}

#[test]
fn installing_external_wake_announces_a_task_woken_before_installation() {
    let (send, message) = oneshot::channel();
    MESSAGE.with(|m| *m.borrow_mut() = Some(message));
    let (tx, rx) = crossbeam_channel::unbounded();
    let config = EngineConfig::new(App::Rust(Root::of::<Echo>()));
    let mut engine = LocalEngine::start(config, ApproxTextEngine, ChannelSink(tx)).unwrap();
    // Register the task's real waker by polling the receiver to Pending.
    engine.pump();
    assert_eq!(texts(&rx).last().map(String::as_str), Some("waiting"));
    assert!(!engine.needs_pump(), "the receiver is waiting without work");

    // oneshot::send synchronously wakes that task. The startup notify queues
    // Message::Wake even though no host callback has been installed yet.
    send.send("queued before installation".into()).unwrap();
    assert!(engine.needs_pump(), "the task wake is already queued");
    assert!(texts(&rx).is_empty(), "sending does not run the task");
    let wakes = Arc::new(AtomicUsize::new(0));
    let counted = wakes.clone();
    engine.set_wake(Arc::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
    }));
    assert_eq!(wakes.load(Ordering::SeqCst), 1, "one installation wake");
    assert!(texts(&rx).is_empty(), "installing does not run the task");
    engine.pump();
    assert_eq!(
        texts(&rx).last().map(String::as_str),
        Some("queued before installation")
    );
    assert_eq!(
        wakes.load(Ordering::SeqCst),
        1,
        "running the queued task adds no redundant wake"
    );
    assert!(!engine.needs_pump(), "the queued work is drained");
}

/// Holds each request's events for the test to answer later, as a test's
/// stubbed route answers from the host's callbacks (#4702).
#[derive(Default)]
struct HeldNetwork(Arc<Mutex<Vec<nsh_engine::FetchEvents>>>);

struct HeldTask;

impl nsh_engine::FetchTask for HeldTask {
    fn send(&mut self, _: Vec<u8>) {}
    fn finish(&mut self) {}
    fn pause(&mut self, _: bool) {}
    fn cancel(self: Box<Self>) {}
}

impl nsh_engine::Network for HeldNetwork {
    fn fetch(
        &self,
        _: nsh_engine::HttpRequest,
        events: nsh_engine::FetchEvents,
    ) -> Box<dyn nsh_engine::FetchTask> {
        self.0.lock().unwrap().push(events);
        Box::new(HeldTask)
    }
}

#[component]
fn Fetching() -> impl IntoElement {
    let shown = signal(String::from("waiting"));
    spawn(async move {
        if let Ok(response) = fetch("https://example.com/answer").await {
            shown.set(String::from_utf8_lossy(&response.body).into_owned());
        }
    });
    text(move || shown.get())
}

#[test]
fn a_response_arriving_outside_a_pump_wakes_the_host() {
    let held = Arc::new(Mutex::new(Vec::new()));
    let (tx, rx) = crossbeam_channel::unbounded();
    let config = EngineConfig {
        network: Some(Arc::new(HeldNetwork(held.clone()))),
        ..EngineConfig::new(App::Rust(Root::of::<Fetching>()))
    };
    let mut engine = LocalEngine::start(config, ApproxTextEngine, ChannelSink(tx)).unwrap();
    let wakes = Arc::new(AtomicUsize::new(0));
    let counted = wakes.clone();
    engine.set_wake(Arc::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
    }));
    engine.pump();
    engine.pump();
    assert_eq!(texts(&rx).last().map(String::as_str), Some("waiting"));
    let mut events = held
        .lock()
        .unwrap()
        .pop()
        .expect("the request reached the network");
    // Nothing is due; the response comes from the host's callback.
    let before = wakes.load(Ordering::SeqCst);
    events(nsh_engine::FetchEvent::Head(nsh_engine::HttpHead {
        status: 200,
        ..Default::default()
    }));
    events(nsh_engine::FetchEvent::Data(b"answered".to_vec()));
    events(nsh_engine::FetchEvent::End);
    assert!(
        wakes.load(Ordering::SeqCst) > before,
        "the host learns the response arrived"
    );
    engine.pump();
    assert_eq!(texts(&rx).last().map(String::as_str), Some("answered"));
}

/// Presses the test's pump runs before the listener stops pressing again.
const PRESSES: u32 = 64;

/// Each press presses the view again (until [`PRESSES`]), as input that
/// keeps coming does: a drain that waits for an empty queue would handle
/// them all before it turns.
#[component]
fn PressesAgain() -> impl IntoElement {
    let shown = signal(0u32);
    let count = std::rc::Rc::new(std::cell::Cell::new(0u32));
    view()
        .flex_1()
        .on_press(move |_: &()| {
            let n = count.get() + 1;
            count.set(n);
            shown.set(n);
            if n < PRESSES {
                AGAIN.with(|again| {
                    if let Some((control, id)) = &*again.borrow() {
                        control.dispatch_event(*id, EventKind::Press, EventPayload::None);
                    }
                });
            }
        })
        .child(text(move || shown.get().to_string()))
}

#[test]
fn a_pump_round_handles_what_was_queued_then_turns() {
    let (tx, rx) = crossbeam_channel::unbounded();
    let config = EngineConfig::new(App::Rust(Root::of::<PressesAgain>()));
    let mut engine = LocalEngine::start(config, ApproxTextEngine, ChannelSink(tx)).unwrap();
    // Every batch the start sent, so none is left for the pumps' texts.
    let first: Vec<MountItem> = rx.try_iter().flat_map(|batch| batch.items).collect();
    let pressable = first
        .iter()
        .find_map(|item| match item {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the view listens to presses");
    let wakes = Arc::new(AtomicUsize::new(0));
    let counted = wakes.clone();
    engine.set_wake(Arc::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
    }));
    AGAIN.with(|again| *again.borrow_mut() = Some((engine.control(), pressable)));
    engine
        .control()
        .dispatch_event(pressable, EventKind::Press, EventPayload::None);
    engine.pump();
    // Each of the pump's four rounds handles the one press queued when it
    // began and commits it; the press its listener sent waits for the next.
    let mut shown = texts(&rx);
    assert_eq!(shown, ["1", "2", "3", "4"]);
    assert_eq!(
        wakes.load(Ordering::SeqCst),
        1,
        "the press the rounds left asks for a pump"
    );
    // The next pumps go on in order, four presses each, every one committed.
    for _ in 1..PRESSES / 4 {
        engine.pump();
        shown.extend(texts(&rx));
    }
    let expected: Vec<String> = (1..=PRESSES).map(|n| n.to_string()).collect();
    assert_eq!(shown, expected);
    // Nothing is left: a pump asks for no other.
    let before = wakes.load(Ordering::SeqCst);
    engine.pump();
    assert!(texts(&rx).is_empty());
    assert_eq!(wakes.load(Ordering::SeqCst), before);
    AGAIN.with(|again| *again.borrow_mut() = None);
}
