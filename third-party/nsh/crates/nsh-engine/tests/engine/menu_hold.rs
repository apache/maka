//! The long-press hold of a `ContextMenu` when its release is handled before
//! the hold's timer runs. The engine handles touch input before it runs the
//! timers that came due, so a release queued before that pass cancels a hold
//! whose deadline has already passed (#5966).

use std::time::{Duration, Instant, SystemTime};

use crossbeam_channel::Receiver;
use nsh_core::{
    ApproxTextEngine, EventKind, EventPayload, MountBatch, MountItem, PointerType, ROOT_ID,
    TouchEvent, TouchPhase, TouchPoint,
    geometry::{point, px},
    time::Clock,
};
use nsh_engine::{Engine, Environment};

use crate::{
    ChannelSink,
    components::{app_config, shows, until},
};

/// A row whose trigger is a `ContextMenu` (the hold opens it), and the menu's state.
const MENU: &str = r#"import { mount, signal, Text, View } from "nsh";
import { ContextMenu, MenuItem } from "nsh/base";

const menu = signal("closed");
mount(() => (
  <View>
    <ContextMenu
      trigger={<View><Text>Row</Text></View>}
      onOpenChange={({ open, reason }) => menu.set(`${open} ${reason}`)}>
      <MenuItem><Text>Pin</Text></MenuItem>
    </ContextMenu>
    <Text>{`Menu: ${menu()}`}</Text>
  </View>
));
"#;

/// Starts [`MENU`] on a manual clock, which moves only when the test moves it.
fn start() -> (Engine, Receiver<MountBatch>, Clock) {
    let clock = Clock::manual(SystemTime::UNIX_EPOCH + Duration::from_millis(1_767_225_600_000));
    let mut config = app_config(MENU, Environment::default(), None, None);
    config.clock = clock.clone();
    let (tx, rx) = crossbeam_channel::unbounded();
    let engine = Engine::start(config, || ApproxTextEngine, ChannelSink(tx)).unwrap();
    (engine, rx, clock)
}

/// The trigger's view: the one view that listens to touches.
fn trigger_view(batches: &[MountBatch]) -> u32 {
    let mut ids: Vec<u32> = batches
        .iter()
        .flat_map(|b| &b.items)
        .filter_map(|item| match item {
            MountItem::Events { id, events } if events.contains(EventKind::Touch) => Some(*id),
            _ => None,
        })
        .collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(
        ids.len(),
        1,
        "the trigger is the only view listening to touches"
    );
    ids[0]
}

/// A touch start or end on `target`, stamped `ms` on the touch's own clock.
fn touch(engine: &Engine, target: u32, phase: TouchPhase, ms: f64) {
    let path = if phase == TouchPhase::Start {
        vec![target]
    } else {
        Vec::new()
    };
    let payload = EventPayload::Touch(Box::new(TouchEvent {
        phase,
        timestamp: ms,
        modifiers: Default::default(),
        activated: None,
        points: vec![TouchPoint {
            id: 1,
            target,
            path,
            page: point(px(40.0), px(40.0)),
            location: point(px(40.0), px(40.0)),
            changed: true,
            pointer_type: PointerType::Touch,
            pressure: 0.5,
            tilt_x: 0.0,
            tilt_y: 0.0,
            coalesced: Vec::new(),
            eraser: false,
            barrel: false,
        }],
    }));
    engine
        .control()
        .dispatch_event(ROOT_ID, EventKind::Touch, payload);
}

/// Handles what is queued and due now, and returns when the next timer is due.
fn settle(engine: &Engine) -> Option<Instant> {
    let (tx, rx) = crossbeam_channel::bounded(1);
    engine.control().flush_until_due(move |_, due, _| {
        let _ = tx.send(due);
    });
    rx.recv_timeout(Duration::from_secs(10)).unwrap()
}

/// Moves the clock by `by`, running the timers that come due on the way.
fn advance(engine: &Engine, by: Duration) {
    let (tx, rx) = crossbeam_channel::bounded(1);
    engine.control().advance_clock(by, move || {
        let _ = tx.send(());
    });
    rx.recv_timeout(Duration::from_secs(10)).unwrap();
}

/// The menu's states shown in the batches, in order.
fn menu_states(batches: &[MountBatch]) -> Vec<String> {
    batches
        .iter()
        .flat_map(|b| &b.items)
        .filter_map(|item| match item {
            MountItem::Text { text, .. } if text.text.starts_with("Menu: ") => {
                Some(text.text.clone())
            }
            _ => None,
        })
        .collect()
}

/// The touch goes down at 0 ms, which sets a 400 ms hold. The touch goes up
/// at 420 ms, handled before the engine runs the hold (a slow frame). The hold
/// was due before the release, so the menu opens.
#[test]
fn a_release_queued_after_the_hold_is_due_still_opens_the_menu() {
    let (engine, rx, clock) = start();
    let row = trigger_view(&until(&rx, |b| shows(b, "Menu: closed")));
    let t0 = clock.now();
    touch(&engine, row, TouchPhase::Start, 0.0);
    let due = settle(&engine);
    assert_eq!(
        due.map(|at| at.saturating_duration_since(t0)),
        Some(Duration::from_millis(400)),
        "the hold is due 400 ms after the touch starts"
    );
    // The release is stamped 420 ms on the touch's clock but reaches the
    // engine before it has run the hold: moving the clock first would wake
    // the engine, which may run the hold before the release arrives.
    touch(&engine, row, TouchPhase::End, 420.0);
    settle(&engine);
    clock.advance_to(t0 + Duration::from_millis(450));
    settle(&engine);
    let shown: Vec<_> = rx.try_iter().collect();
    assert_eq!(
        menu_states(&shown).last().map(String::as_str),
        Some("Menu: true longPress"),
        "the hold was due before the release, so the menu should open"
    );
}

/// Control: the same touch, with the engine running the hold's timer as the
/// clock moves past 400 ms. The menu opens, and the release after it closes nothing.
#[test]
fn a_hold_that_runs_before_the_release_opens_the_menu() {
    let (engine, rx, _clock) = start();
    let row = trigger_view(&until(&rx, |b| shows(b, "Menu: closed")));
    touch(&engine, row, TouchPhase::Start, 0.0);
    settle(&engine);
    advance(&engine, Duration::from_millis(450));
    let opened: Vec<_> = rx.try_iter().collect();
    assert_eq!(
        menu_states(&opened).last().map(String::as_str),
        Some("Menu: true longPress")
    );
    touch(&engine, row, TouchPhase::End, 420.0);
    settle(&engine);
    let after: Vec<_> = rx.try_iter().collect();
    assert!(
        !menu_states(&after)
            .iter()
            .any(|s| s.starts_with("Menu: false")),
        "the release after the menu opened closes nothing"
    );
}

/// Control: the same clock move with no release queued. The next pass runs the
/// hold that came due, so the menu opens.
#[test]
fn a_due_hold_runs_at_the_next_pass_when_no_release_is_queued() {
    let (engine, rx, clock) = start();
    let row = trigger_view(&until(&rx, |b| shows(b, "Menu: closed")));
    let t0 = clock.now();
    touch(&engine, row, TouchPhase::Start, 0.0);
    settle(&engine);
    clock.advance_to(t0 + Duration::from_millis(450));
    settle(&engine);
    let shown: Vec<_> = rx.try_iter().collect();
    assert_eq!(
        menu_states(&shown).last().map(String::as_str),
        Some("Menu: true longPress"),
        "with no release queued, the next pass runs the due hold"
    );
}

/// Control: a short tap, released at 100 ms before the hold is due, opens nothing.
#[test]
fn a_short_tap_does_not_open_the_menu() {
    let (engine, rx, _clock) = start();
    let row = trigger_view(&until(&rx, |b| shows(b, "Menu: closed")));
    touch(&engine, row, TouchPhase::Start, 0.0);
    settle(&engine);
    advance(&engine, Duration::from_millis(100));
    touch(&engine, row, TouchPhase::End, 100.0);
    settle(&engine);
    let after: Vec<_> = rx.try_iter().collect();
    assert!(
        !menu_states(&after)
            .iter()
            .any(|s| s.as_str() == "Menu: true longPress")
    );
}
