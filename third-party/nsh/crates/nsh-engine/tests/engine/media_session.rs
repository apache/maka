//! `MediaSession` of `nsh` from JS and Rust: metadata, playback state and
//! transport action handlers (`play`, `pause`, `stop`) reach the platform,
//! incoming `EventKind::MediaSession` events drive the active handlers,
//! platforms enabling `Environment::media_session` after startup receive the
//! held state, and a refused `mediaSession` capability throws
//! `ERR_ACCESS_DENIED`.

use std::time::Duration;

use nsh_core::{
    ApproxTextEngine, Command, EventKind, MountItem, ROOT_ID, Size,
    element::Root,
    geometry::px,
    media_session::{
        MediaMetadata, MediaSessionAction, MediaSessionActions, MediaSessionCommand as M,
        MediaSessionPlaybackState,
    },
    prelude::*,
};
use nsh_engine::{App, Bundle, Capabilities, Engine, EngineConfig};

use crate::ChannelSink;

const APP: &str = r#"
import { MediaSession, mount, signal, Text, View } from "nsh";
function App() {
  const said = signal("");
  const say = (s: string) => said.set(`${said()} ${s}`.trim());

  const initial = `${MediaSession.metadata === null}/${MediaSession.playbackState}`;
  say(`init:${initial}`);

  // Invalid inputs fail synchronously with TypeError.
  const bad = (fn: () => void) => {
    try {
      fn();
      say("unexpected-ok");
    } catch (e) {
      say((e as Error).name);
    }
  };
  bad(() => { (MediaSession as any).playbackState = "stopped"; });
  bad(() => { (MediaSession as any).setActionHandler("seekto", () => {}); });
  bad(() => { (MediaSession as any).setActionHandler("play", undefined); });
  bad(() => { (MediaSession as any).metadata = { artist: "NoTitle" }; });
  bad(() => { (MediaSession as any).metadata = { title: "T", artwork: [] }; });

  MediaSession.metadata = { title: "Blue Train", artist: "John Coltrane", album: "Blue Train" };
  MediaSession.playbackState = "playing";
  const m = MediaSession.metadata!;
  say(`meta:${m.title}/${m.artist}/${m.album}/${MediaSession.playbackState}`);

  // Duplicate writes do not emit duplicate commands; replacing a handler keeps
  // the action active while swapping the callback.
  MediaSession.playbackState = "playing";
  MediaSession.setActionHandler("play", () => say("old-play"));
  MediaSession.setActionHandler("play", () => {
    MediaSession.playbackState = "playing";
    say("on:play");
  });
  MediaSession.setActionHandler("pause", () => {
    MediaSession.playbackState = "paused";
    say("on:pause");
  });
  MediaSession.setActionHandler("stop", () => {
    MediaSession.metadata = null;
    MediaSession.playbackState = "none";
    say("on:stop");
  });
  say("ready");

  return (
    <View>
      <Text>{said()}</Text>
      <View
        onPress={() => {
          MediaSession.setActionHandler("stop", null);
          MediaSession.metadata = { title: "Naima" };
          const next = MediaSession.metadata!;
          say(`after:${next.title}/${next.artist === undefined}/${next.album === undefined}`);
        }}
      />
    </View>
  );
}
mount(App);
"#;

const DENIED: &str = r#"
import { MediaSession, mount, signal, Text } from "nsh";
function App() {
  const said = signal("");
  const say = (s: string) => said.set(`${said()} ${s}`.trim());
  // Reads remain allowed and return the empty state.
  say(`read:${MediaSession.metadata === null}/${MediaSession.playbackState}`);
  for (const fn of [
    () => { MediaSession.metadata = { title: "Blocked" }; },
    () => { MediaSession.playbackState = "playing"; },
    () => { MediaSession.setActionHandler("play", () => {}); },
  ]) {
    try {
      fn();
      say("unexpected-ok");
    } catch (e: any) {
      say(`${e.code}/${e.permission}`);
    }
  }
  return <Text>{said()}</Text>;
}
mount(App);
"#;

fn bundle(app: &str, name: &str) -> Bundle {
    let dir =
        crate::temporary_root().join(format!("nsh-media-session-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("App.tsx");
    std::fs::write(&entry, app).unwrap();
    let ui_sets = [nsh_base::registry()];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry,
        minify: false,
        split: false,
        ui_sets: ui_sets.iter().map(Into::into).collect(),
        ..Default::default()
    })
    .unwrap();
    let bytecode = nsh_js::compile_bytecode_with(
        &bundle.code,
        false,
        &ui_sets.iter().map(Into::into).collect::<Vec<_>>(),
    )
    .unwrap();
    // SAFETY: compiled just now by this runtime.
    unsafe { Bundle::bytecode(bytecode) }
}

fn config(bundle: Bundle) -> EngineConfig {
    EngineConfig {
        viewport: Size::new(px(400.0), px(600.0)),
        ui_sets: vec![nsh_base::registry()],
        ..EngineConfig::new(bundle)
    }
}

fn wait_until(
    rx: &crossbeam_channel::Receiver<nsh_core::MountBatch>,
    text: &mut String,
    commands: &mut Vec<M>,
    pressable: &mut Option<nsh_core::NodeId>,
    done: impl Fn(&str, &[M]) -> bool,
    what: &str,
) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        if done(text, commands) {
            return;
        }
        let Ok(batch) = rx.recv_timeout(Duration::from_millis(100)) else {
            continue;
        };
        for item in batch.items {
            match item {
                MountItem::Text { text: t, .. } => *text = t.text.to_string(),
                MountItem::Events { id, events } if events.contains(EventKind::Press) => {
                    *pressable = Some(id);
                }
                MountItem::Command {
                    id: ROOT_ID,
                    command: Command::MediaSession(cmd),
                } => commands.push(cmd),
                _ => {}
            }
        }
    }
    panic!("timed out waiting for `{what}`; last text: `{text}`, commands: {commands:?}");
}

#[test]
fn the_platform_receives_state_and_drives_handlers() {
    let mut cfg = config(bundle(APP, "app"));
    cfg.environment.media_session = true;
    let (tx, rx) = crossbeam_channel::unbounded();
    let engine = Engine::start(cfg, || ApproxTextEngine, ChannelSink(tx)).unwrap();
    let control = engine.control();

    let mut text = String::new();
    let mut commands = Vec::new();
    let mut button = None;
    wait_until(
        &rx,
        &mut text,
        &mut commands,
        &mut button,
        |t, cmds| {
            t.contains("ready")
                && cmds.contains(&M::SetActions(MediaSessionActions::new(true, true, true)))
        },
        "ready + initial MediaSession commands",
    );

    assert!(text.contains("init:true/none"), "{text}");
    assert!(
        text.contains("TypeError TypeError TypeError TypeError TypeError"),
        "{text}"
    );
    assert!(
        text.contains("meta:Blue Train/John Coltrane/Blue Train/playing"),
        "{text}"
    );
    assert!(
        commands.contains(&M::SetMetadata(Some(
            MediaMetadata::new("Blue Train")
                .artist("John Coltrane")
                .album("Blue Train")
        ))),
        "{commands:?}"
    );
    assert_eq!(
        commands
            .iter()
            .filter(|c| **c == M::SetPlaybackState(MediaSessionPlaybackState::Playing))
            .count(),
        1,
        "duplicate playbackState write must be deduplicated: {commands:?}"
    );
    assert!(
        commands.contains(&M::SetActions(MediaSessionActions::new(true, true, true))),
        "{commands:?}"
    );

    // System dispatches pause, play (verifying replaced handler), then stop.
    control.dispatch_event(
        ROOT_ID,
        EventKind::MediaSession,
        MediaSessionAction::Pause.payload(),
    );
    wait_until(
        &rx,
        &mut text,
        &mut commands,
        &mut button,
        |t, cmds| {
            t.contains("on:pause")
                && cmds.contains(&M::SetPlaybackState(MediaSessionPlaybackState::Paused))
        },
        "on:pause",
    );
    assert!(!text.contains("old-play"), "{text}");

    control.dispatch_event(
        ROOT_ID,
        EventKind::MediaSession,
        MediaSessionAction::Play.payload(),
    );
    wait_until(
        &rx,
        &mut text,
        &mut commands,
        &mut button,
        |t, _| t.contains("on:play"),
        "on:play",
    );
    assert!(!text.contains("old-play"), "{text}");

    control.dispatch_event(
        ROOT_ID,
        EventKind::MediaSession,
        MediaSessionAction::Stop.payload(),
    );
    wait_until(
        &rx,
        &mut text,
        &mut commands,
        &mut button,
        |t, cmds| {
            t.contains("on:stop")
                && cmds.contains(&M::SetMetadata(None))
                && cmds.contains(&M::SetPlaybackState(MediaSessionPlaybackState::None))
        },
        "on:stop",
    );

    // Clearing the `stop` handler removes `stop` from SetActions and updates metadata.
    commands.clear();
    control.dispatch_event(
        button.expect("pressable view"),
        EventKind::Press,
        nsh_core::EventPayload::None,
    );
    wait_until(
        &rx,
        &mut text,
        &mut commands,
        &mut button,
        |t, cmds| {
            t.contains("after:Naima/true/true")
                && cmds.contains(&M::SetActions(MediaSessionActions::new(true, true, false)))
                && cmds.contains(&M::SetMetadata(Some(MediaMetadata::new("Naima"))))
        },
        "after:Naima/true/true + cleared stop action",
    );
}

#[test]
fn enabling_environment_later_flushes_held_media_session_state() {
    let cfg = config(bundle(APP, "deferred"));
    // Starts with `environment.media_session == false` (embedded default).
    let (tx, rx) = crossbeam_channel::unbounded();
    let engine = Engine::start(cfg, || ApproxTextEngine, ChannelSink(tx)).unwrap();
    let control = engine.control();

    let mut text = String::new();
    let mut commands = Vec::new();
    let mut button = None;
    wait_until(
        &rx,
        &mut text,
        &mut commands,
        &mut button,
        |t, _| t.contains("ready"),
        "ready",
    );
    assert!(
        commands.is_empty(),
        "embedded surface must emit no MediaSession commands: {commands:?}"
    );

    // Turning `environment.media_session` on syncs the held metadata, state and actions.
    let env = nsh_engine::Environment {
        media_session: true,
        ..Default::default()
    };
    control.set_environment(env);

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline && commands.len() < 3 {
        if let Ok(batch) = rx.recv_timeout(Duration::from_millis(100)) {
            for item in batch.items {
                if let MountItem::Command {
                    id: ROOT_ID,
                    command: Command::MediaSession(cmd),
                } = item
                {
                    commands.push(cmd);
                }
            }
        }
    }
    assert!(
        commands.contains(&M::SetMetadata(Some(
            MediaMetadata::new("Blue Train")
                .artist("John Coltrane")
                .album("Blue Train")
        ))),
        "{commands:?}"
    );
    assert!(
        commands.contains(&M::SetPlaybackState(MediaSessionPlaybackState::Playing)),
        "{commands:?}"
    );
    assert!(
        commands.contains(&M::SetActions(MediaSessionActions::new(true, true, true))),
        "{commands:?}"
    );

    // Turning `environment.media_session` off clears the platform controls,
    // and turning it back on re-flushes the app's held state and handlers.
    commands.clear();
    control.set_environment(nsh_engine::Environment::default());
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline && commands.len() < 3 {
        if let Ok(batch) = rx.recv_timeout(Duration::from_millis(100)) {
            for item in batch.items {
                if let MountItem::Command {
                    id: ROOT_ID,
                    command: Command::MediaSession(cmd),
                } = item
                {
                    commands.push(cmd);
                }
            }
        }
    }
    assert!(commands.contains(&M::SetMetadata(None)), "{commands:?}");
    assert!(
        commands.contains(&M::SetPlaybackState(MediaSessionPlaybackState::None)),
        "{commands:?}"
    );
    assert!(
        commands.contains(&M::SetActions(MediaSessionActions::default())),
        "{commands:?}"
    );

    commands.clear();
    control.set_environment(nsh_engine::Environment {
        media_session: true,
        ..Default::default()
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline && commands.len() < 3 {
        if let Ok(batch) = rx.recv_timeout(Duration::from_millis(100)) {
            for item in batch.items {
                if let MountItem::Command {
                    id: ROOT_ID,
                    command: Command::MediaSession(cmd),
                } = item
                {
                    commands.push(cmd);
                }
            }
        }
    }
    assert!(
        commands.contains(&M::SetMetadata(Some(
            MediaMetadata::new("Blue Train")
                .artist("John Coltrane")
                .album("Blue Train")
        ))),
        "{commands:?}"
    );
    assert!(
        commands.contains(&M::SetPlaybackState(MediaSessionPlaybackState::Playing)),
        "{commands:?}"
    );
    assert!(
        commands.contains(&M::SetActions(MediaSessionActions::new(true, true, true))),
        "{commands:?}"
    );
}

#[test]
fn the_capability_refuses() {
    let mut app = bundle(DENIED, "denied");
    app.policy.declared = Some(Capabilities::from_json(&serde_json::json!({})).unwrap());
    let mut cfg = config(app);
    cfg.environment.media_session = true;

    let (tx, rx) = crossbeam_channel::unbounded();
    let _engine = Engine::start(cfg, || ApproxTextEngine, ChannelSink(tx)).unwrap();

    let mut text = String::new();
    let mut commands = Vec::new();
    let mut button = None;
    wait_until(
        &rx,
        &mut text,
        &mut commands,
        &mut button,
        |t, _| {
            t.contains(
                "read:true/none ERR_ACCESS_DENIED/mediaSession ERR_ACCESS_DENIED/mediaSession ERR_ACCESS_DENIED/mediaSession",
            )
        },
        "denied errors",
    );
    assert_eq!(commands, vec![]);
}

#[component]
fn RustMediaApp() -> impl IntoElement {
    let log = signal(String::from("rust-init"));
    set_media_metadata(Some(MediaMetadata::new("Rust Track").artist("Ferris")));
    set_media_playback_state(MediaSessionPlaybackState::Paused);
    let initial_title = media_metadata().map(|m| m.title).unwrap_or_default();
    let initial_state = media_playback_state().as_str();
    log.set(format!("rust:{initial_title}/{initial_state}"));

    set_media_action_handler(MediaSessionAction::Play, {
        move || {
            set_media_playback_state(MediaSessionPlaybackState::Playing);
            clear_media_action_handler(MediaSessionAction::Play);
            log.set(format!("rust-played:{}", media_playback_state().as_str()));
        }
    });

    view().child(text(move || log.get()))
}

#[test]
fn rust_root_drives_and_receives_media_session() {
    let (tx, rx) = crossbeam_channel::unbounded();
    let env = nsh_engine::Environment {
        media_session: true,
        ..Default::default()
    };
    let cfg = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        environment: env,
        ..EngineConfig::new(App::Rust(Root::new::<RustMediaApp>(|| ())))
    };
    let engine = Engine::start(cfg, || ApproxTextEngine, ChannelSink(tx)).unwrap();
    let control = engine.control();

    let mut text = String::new();
    let mut commands = Vec::new();
    let mut button = None;
    wait_until(
        &rx,
        &mut text,
        &mut commands,
        &mut button,
        |t, cmds| t.contains("rust:Rust Track/paused") && cmds.len() >= 3,
        "rust:Rust Track/paused",
    );
    assert!(
        commands.contains(&M::SetMetadata(Some(
            MediaMetadata::new("Rust Track").artist("Ferris")
        ))),
        "{commands:?}"
    );
    assert!(
        commands.contains(&M::SetPlaybackState(MediaSessionPlaybackState::Paused)),
        "{commands:?}"
    );
    assert!(
        commands.contains(&M::SetActions(MediaSessionActions::new(true, false, false))),
        "{commands:?}"
    );

    control.dispatch_event(
        ROOT_ID,
        EventKind::MediaSession,
        MediaSessionAction::Play.payload(),
    );
    wait_until(
        &rx,
        &mut text,
        &mut commands,
        &mut button,
        |t, cmds| {
            t.contains("rust-played:playing")
                && cmds.contains(&M::SetActions(MediaSessionActions::new(
                    false, false, false,
                )))
        },
        "rust-played:playing",
    );
}
