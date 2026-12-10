//! Benchmark of a `LocalEngine` pump (the web's): a mouse move and a press
//! a pump, delivered to a Rust component whose text counts the moves, then
//! the turn, its commit and the submit. It times the engine's own loop
//! around them: the pump's rounds, the delivery of the moves, the commit.
//! The median and the minimum of each round of pumps.
//!
//! Run with `cargo test --release -p nsh-engine --test engine bench_local_pump
//! -- --ignored --nocapture --test-threads=1`; compare a build of the
//! change with one of its base.

use std::time::{Duration, Instant};

use nsh_core::{ApproxTextEngine, EventKind, EventPayload, MountItem, element::Root, prelude::*};
use nsh_engine::{App, EngineConfig, LocalEngine};

use crate::ChannelSink;

/// Pumps a round.
const PUMPS: usize = 5_000;
/// Rounds.
const ROUNDS: usize = 5;

#[component]
fn Moves() -> impl IntoElement {
    let moves = signal(0u32);
    view()
        .flex_1()
        .on_mouse_move(move |_: &MouseEvent| moves.update(|n| *n += 1))
        .on_press(|_: &()| {})
        .child(text(move || moves.get().to_string()))
}

#[test]
#[ignore]
fn bench_local_pump() {
    let (tx, rx) = crossbeam_channel::unbounded();
    let config = EngineConfig::new(App::Rust(Root::of::<Moves>()));
    let mut engine = LocalEngine::start(config, ApproxTextEngine, ChannelSink(tx)).unwrap();
    let first: Vec<MountItem> = rx.try_iter().flat_map(|batch| batch.items).collect();
    let id = first
        .iter()
        .find_map(|item| match item {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .expect("the view listens to presses");
    let control = engine.control();
    for round in 0..ROUNDS {
        let mut took: Vec<Duration> = Vec::with_capacity(PUMPS);
        for _ in 0..PUMPS {
            control.dispatch_event(
                id,
                EventKind::MouseMove,
                EventPayload::Mouse(Default::default()),
            );
            // Any other input delivers the moves before it.
            control.dispatch_event(id, EventKind::Press, EventPayload::None);
            let start = Instant::now();
            engine.pump();
            took.push(start.elapsed());
            rx.try_iter().for_each(drop);
        }
        took.sort_unstable();
        eprintln!(
            "round {round}: median {:.2}µs, min {:.2}µs a pump",
            took[PUMPS / 2].as_secs_f64() * 1e6,
            took[0].as_secs_f64() * 1e6,
        );
    }
}
