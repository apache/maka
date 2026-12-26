use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use super::{videos::Cache, *};
use crate::{
    audio::{
        AudioBackend, AudioCommand, AudioError, AudioEvent, AudioEvents, AudioSink,
        MAX_DECODED_BYTES, PlayerSettings,
    },
    element::{Action, AudioAction},
    image::ImageData,
    prelude::*,
};

/// What the fake decodes a sound as.
struct Decodes {
    duration: Duration,
    bytes: u64,
    truncated: bool,
}

/// Plays in place of the platform: records what it is asked.
struct FakeAudio {
    log: Mutex<Vec<String>>,
    /// The names the loads went by.
    hints: Mutex<Vec<String>>,
    decodes: Mutex<Decodes>,
}

impl FakeAudio {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            log: Mutex::default(),
            hints: Mutex::default(),
            decodes: Mutex::new(Decodes {
                duration: Duration::from_millis(400),
                bytes: 70_000,
                truncated: false,
            }),
        })
    }

    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
}

impl AudioBackend for FakeAudio {
    fn command(&self, command: AudioCommand, events: &AudioSink) {
        let line = match &command {
            AudioCommand::Load {
                max_duration, hint, ..
            } => {
                assert_eq!(*max_duration, crate::audio::MAX_SOUND_DURATION);
                self.hints.lock().unwrap().push(hint.clone());
                let d = self.decodes.lock().unwrap();
                events.send(AudioEvent::Loaded {
                    duration: d.duration,
                    bytes: d.bytes,
                    truncated: d.truncated,
                });
                "load".to_owned()
            }
            AudioCommand::LoadUrl {
                url,
                max_bytes,
                max_duration,
                ..
            } => {
                assert_eq!(*max_bytes, crate::audio::MAX_SOUND_BYTES);
                assert_eq!(*max_duration, crate::audio::MAX_SOUND_DURATION);
                let d = self.decodes.lock().unwrap();
                events.send(AudioEvent::Loaded {
                    duration: d.duration,
                    bytes: d.bytes,
                    truncated: d.truncated,
                });
                format!("load {url}")
            }
            AudioCommand::Play { volume, rate, .. } => format!("play {volume} {rate}"),
            AudioCommand::Stop { .. } => "stop".into(),
            AudioCommand::Unload { .. } => "unload".into(),
            AudioCommand::Open { src, settings, .. } => {
                format!("open {src} {}", settings.looped)
            }
            AudioCommand::Resume { .. } => {
                events.send(AudioEvent::Load {
                    duration: Some(Duration::from_secs(10)),
                });
                events.send(AudioEvent::Playing);
                "resume".into()
            }
            AudioCommand::Pause { .. } => {
                events.send(AudioEvent::Paused);
                "pause".into()
            }
            AudioCommand::Seek { position, .. } => {
                events.send(AudioEvent::Progress {
                    position: *position,
                    duration: None,
                });
                format!("seek {}", position.as_secs_f32())
            }
            AudioCommand::Set { settings, .. } => format!("set {}", settings.volume),
            AudioCommand::Preload { .. } => "preload".into(),
            AudioCommand::Close { .. } => "close".into(),
        };
        self.log.lock().unwrap().push(line);
    }
}

fn click_uri() -> String {
    crate::platform::clipboard::data_uri("audio/wav", b"RIFF a click")
}

fn failed(result: Result<Sound, AudioFailure>) -> String {
    match result {
        Ok(sound) => format!("loaded {}", sound.duration().as_millis()),
        Err(failure) => failure.error.as_str().to_owned(),
    }
}

/// Loads [`click_uri`] twice and plays both, then lets them go.
#[component]
fn Clicks() -> impl IntoElement {
    let shown = signal(String::new());
    spawn(async move {
        let a = load_sound(&click_uri()).await.unwrap();
        a.play(0.5, 1.0);
        let b = load_sound(&click_uri()).await.unwrap();
        b.play(1.0, 2.0);
        // Clamped, never refused: a Rust caller's values.
        b.play(3.0, 0.1);
        drop(a);
        b.stop();
        drop(b);
        shown.set(format!("done {}", 1));
    });
    text(move || shown.get())
}

/// Loads [`click_uri`] once and shows how it went.
#[component]
fn Click() -> impl IntoElement {
    let shown = signal(String::new());
    spawn(async move {
        shown.set(failed(load_sound(&click_uri()).await));
    });
    text(move || shown.get())
}

/// Loads a sound from bytes the app holds: the same bytes twice (one
/// static, one a copy) and other bytes once, and plays each.
#[component]
fn ByteSounds() -> impl IntoElement {
    const TICK: &[u8; 16] = b"RIFF\0\0\0\0WAVEtick";
    let shown = signal(String::new());
    spawn(async move {
        let a = load_sound(TICK).await.unwrap();
        let b = load_sound(TICK.to_vec()).await.unwrap();
        let c = load_sound(b"ID3 another".as_slice()).await.unwrap();
        a.play(0.5, 1.0);
        b.play(0.5, 1.0);
        c.play(1.0, 1.0);
        shown.set("done".into());
    });
    text(move || shown.get())
}

/// Loads a sound from bytes once and shows why it was refused, naming
/// the capability.
#[component]
fn ByteClick() -> impl IntoElement {
    let shown = signal(String::new());
    spawn(async move {
        shown.set(match load_sound(b"RIFF a click".as_slice()).await {
            Ok(_) => "loaded".into(),
            Err(failure) => format!("{} {:?}", failure.error.as_str(), failure.permission),
        });
    });
    text(move || shown.get())
}

/// Loads an Android MediaStore item twice and plays it.
#[component]
fn MediaClick() -> impl IntoElement {
    let shown = signal(String::new());
    spawn(async move {
        const ITEM: &str = "content://media/external/audio/media/7";
        let a = load_sound(ITEM).await;
        let b = load_sound(ITEM).await;
        if let (Ok(a), Ok(_)) = (&a, &b) {
            a.play(1.0, 1.0);
        }
        shown.set(format!("{} {}", failed(a), failed(b)));
    });
    text(move || shown.get())
}

/// Plays a remote player, seeks it, and closes it.
#[component]
fn Voice() -> impl IntoElement {
    let shown = signal(String::new());
    spawn(async move {
        let mut player = audio_player(
            "https://example.com/voice.m4a",
            crate::audio::PlayerSettings::default(),
        );
        player.play();
        let mut seen = Vec::new();
        while let Some(event) = player.next().await {
            let playing = event == AudioEvent::Playing;
            seen.push(format!("{event:?}"));
            if playing {
                break;
            }
        }
        player.seek(Duration::from_secs(3));
        seen.push(format!("{:?}", player.next().await));
        drop(player);
        shown.set(seen.join("|"));
    });
    text(move || shown.get())
}

/// Opens a player of a source written with a dot segment and an
/// upper-case host, and plays it.
#[component]
fn LooseVoice() -> impl IntoElement {
    let shown = signal(String::new());
    spawn(async move {
        let mut player = audio_player(
            "https://EXAMPLE.com/a/../voice.m4a",
            crate::audio::PlayerSettings::default(),
        );
        player.play();
        let event = player.next().await;
        shown.set(format!("{event:?}"));
    });
    text(move || shown.get())
}

fn shown_after<C: crate::element::Component>(c: &mut Core<FakeEngine>) -> String
where
    C::Props: Default,
{
    c.mount_root(&crate::element::Root::new::<C>(C::Props::default));
    let end = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < end {
        c.run_component_tasks();
        if let Some(batch) = c.commit() {
            let texts: Vec<String> = batch
                .items
                .iter()
                .filter_map(|i| match i {
                    MountItem::Text { text, .. } if !text.text.is_empty() => {
                        Some(text.text.clone())
                    }
                    _ => None,
                })
                .collect();
            if let Some(last) = texts.last() {
                return last.clone();
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("nothing shown");
}

/// Commits until no command is left, for the ones sent last.
fn settle(c: &mut Core<FakeEngine>) {
    for _ in 0..5 {
        c.run_component_tasks();
        let _ = c.commit();
    }
}

#[test]
fn a_source_loads_once_and_plays_overlapping() {
    let audio = FakeAudio::new();
    let mut c = core();
    c.set_audio(Some(audio.clone()));
    assert_eq!(shown_after::<Clicks>(&mut c), "done 1");
    settle(&mut c);
    assert_eq!(
        audio.log(),
        [
            "load",
            "play 0.5 1",
            "play 1 2",
            "play 1 0.5",
            "stop",
            "unload"
        ]
    );
}

#[test]
fn bytes_load_once_named_by_their_format() {
    let audio = FakeAudio::new();
    let mut c = core();
    c.set_audio(Some(audio.clone()));
    assert_eq!(shown_after::<ByteSounds>(&mut c), "done");
    settle(&mut c);
    assert_eq!(
        audio.log(),
        [
            "load",
            "load",
            "play 0.5 1",
            "play 0.5 1",
            "play 1 1",
            "unload",
            "unload"
        ]
    );
    let hints = audio.hints.lock().unwrap().clone();
    assert_eq!(hints.len(), 2);
    assert!(hints[0].starts_with("data:audio/wav;nsh-key="), "{hints:?}");
    assert!(
        hints[1].starts_with("data:audio/mpeg;nsh-key="),
        "{hints:?}"
    );
}

#[test]
fn a_sound_longer_than_the_limit_is_refused() {
    let audio = FakeAudio::new();
    audio.decodes.lock().unwrap().truncated = true;
    let mut c = core();
    c.set_audio(Some(audio.clone()));
    assert_eq!(shown_after::<Click>(&mut c), "quota-exceeded");
    settle(&mut c);
    assert_eq!(audio.log(), ["load", "unload"]);
}

#[test]
fn decoded_audio_has_a_budget() {
    let audio = FakeAudio::new();
    audio.decodes.lock().unwrap().bytes = MAX_DECODED_BYTES + 1;
    let mut c = core();
    c.set_audio(Some(audio.clone()));
    assert_eq!(shown_after::<Click>(&mut c), "quota-exceeded");
    settle(&mut c);
    assert_eq!(audio.log(), ["load", "unload"]);
}

#[test]
fn sound_needs_the_capability() {
    let audio = FakeAudio::new();
    let mut c = core();
    c.set_audio(Some(audio.clone()));
    c.set_access(Arc::new(crate::access::Access {
        declared: crate::access::Capabilities::from_json(&serde_json::json!({})).unwrap(),
        granted: None,
    }));
    assert_eq!(shown_after::<Click>(&mut c), "not-allowed");
    // Bytes the app holds need the capability as much as a source: the
    // core refuses them (without the engine's loader context) ...
    assert_eq!(shown_after::<ByteClick>(&mut c), "not-allowed None");
    // ... and so does the load, before it reads them, naming it.
    c.set_image_context(crate::image::loader::Context {
        access: Arc::new(crate::access::Access {
            declared: crate::access::Capabilities::from_json(&serde_json::json!({})).unwrap(),
            granted: None,
        }),
        ..Default::default()
    });
    assert_eq!(
        shown_after::<ByteClick>(&mut c),
        "not-allowed Some(\"audio\")"
    );
    c.set_image_context(crate::image::loader::Context::default());
    assert_eq!(audio.log(), Vec::<String>::new());
}

/// A MediaStore item (`content://media/…`) is read by the platform
/// (Android's provider), once, and only where `mediaLibrary` grants it.
#[test]
fn a_media_store_sound_is_loaded_by_the_platform() {
    let audio = FakeAudio::new();
    let mut c = core();
    c.set_audio(Some(audio.clone()));
    let access = |caps: serde_json::Value| {
        Arc::new(crate::access::Access {
            declared: crate::access::Capabilities::from_json(&caps).unwrap(),
            granted: None,
        })
    };
    let granted = access(serde_json::json!({ "audio": true, "mediaLibrary": true }));
    c.set_access(granted.clone());
    c.set_image_context(crate::image::loader::Context {
        access: granted,
        ..Default::default()
    });
    assert_eq!(shown_after::<MediaClick>(&mut c), "loaded 400 loaded 400");
    settle(&mut c);
    assert_eq!(
        audio.log()[..2],
        ["load content://media/external/audio/media/7", "play 1 1"]
    );

    // Without `mediaLibrary` the core refuses it before the platform
    // sees it.
    let audio = FakeAudio::new();
    let mut c = core();
    c.set_audio(Some(audio.clone()));
    let refused = access(serde_json::json!({ "audio": true }));
    c.set_access(refused.clone());
    c.set_image_context(crate::image::loader::Context {
        access: refused,
        ..Default::default()
    });
    assert_eq!(shown_after::<MediaClick>(&mut c), "not-allowed not-allowed");
    assert_eq!(audio.log(), Vec::<String>::new());
}

#[test]
fn nothing_plays_where_the_platform_has_no_sound() {
    let mut c = core();
    assert_eq!(shown_after::<Click>(&mut c), "unavailable");
}

#[test]
fn the_platform_decodes_and_reports_on_the_root() {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        audio: true,
        ..Default::default()
    });
    c.mount_root(&crate::element::Root::new::<Click>(|| ()));
    let end = std::time::Instant::now() + Duration::from_secs(5);
    let id = loop {
        assert!(std::time::Instant::now() < end, "no load");
        c.run_component_tasks();
        let load = c.commit().and_then(|b| {
            b.items.into_iter().find_map(|i| match i {
                MountItem::Command {
                    id: ROOT_ID,
                    command:
                        Command::Audio(AudioCommand::Load {
                            id, bytes, hint, ..
                        }),
                } => {
                    assert_eq!(&*bytes, b"RIFF a click");
                    assert!(hint.starts_with("data:audio/wav"));
                    Some(id)
                }
                _ => None,
            })
        });
        if let Some(id) = load {
            break id;
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    // Another object's event is dropped.
    assert!(c.component_event(
        ROOT_ID,
        EventKind::Audio,
        &EventPayload::Audio {
            id: id + 1000,
            event: AudioEvent::Ended,
        }
    ));
    assert!(c.component_event(
        ROOT_ID,
        EventKind::Audio,
        &EventPayload::Audio {
            id,
            event: AudioEvent::Loaded {
                duration: Duration::from_millis(250),
                bytes: 44_100,
                truncated: false,
            },
        }
    ));
    let mut shown = None;
    for _ in 0..50 {
        c.run_component_tasks();
        if let Some(batch) = c.commit() {
            shown = batch.items.iter().find_map(|i| match i {
                MountItem::Text { text, .. } if !text.text.is_empty() => Some(text.text.clone()),
                _ => None,
            });
            if shown.is_some() {
                break;
            }
        }
    }
    assert_eq!(shown.as_deref(), Some("loaded 250"));
}

#[test]
fn a_player_streams_and_closes() {
    let audio = FakeAudio::new();
    let mut c = core();
    c.set_audio(Some(audio.clone()));
    assert_eq!(
        shown_after::<Voice>(&mut c),
        "Load { duration: Some(10s) }|Playing|Some(Progress { position: 3s, duration: None })"
    );
    settle(&mut c);
    assert_eq!(
        audio.log(),
        [
            "open https://example.com/voice.m4a false",
            "resume",
            "seek 3",
            "close"
        ]
    );
}

#[test]
fn a_player_of_a_source_not_granted_fails_at_once() {
    let audio = FakeAudio::new();
    let mut c = core();
    c.set_audio(Some(audio.clone()));
    c.set_access(Arc::new(crate::access::Access {
        declared: crate::access::Capabilities::from_json(&serde_json::json!({ "audio": true }))
            .unwrap(),
        granted: None,
    }));
    assert_eq!(
        shown_after::<Voice>(&mut c),
        // Nothing after the failure: the core closed it.
        "Failed { error: NotAllowed, message: \"the source is not granted by capabilities.network\" }|None"
    );
    assert_eq!(audio.log(), Vec::<String>::new());
}

/// A player opens the URL the check granted (`Access::media_url`), as
/// WHATWG's parser reads the source.
#[test]
fn a_player_opens_the_url_the_check_granted() {
    let audio = FakeAudio::new();
    let mut c = core();
    c.set_audio(Some(audio.clone()));
    c.set_access(Arc::new(crate::access::Access {
        declared: crate::access::Capabilities::from_json(
            &serde_json::json!({ "audio": true, "network": { "hosts": ["example.com"] } }),
        )
        .unwrap(),
        granted: None,
    }));
    shown_after::<LooseVoice>(&mut c);
    settle(&mut c);
    assert_eq!(
        audio.log().first().map(String::as_str),
        Some("open https://example.com/voice.m4a false")
    );
}

/// A core whose platform plays sound.
fn speaker() -> Core<FakeEngine> {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        audio: true,
        ..Default::default()
    });
    c
}

fn act(c: &mut Core<FakeEngine>, action: AudioAction) {
    c.components.executor.act(Action::Audio(action));
    c.run_component_tasks();
}

/// Opens a player of `src` as `audio_player` does.
fn open(c: &mut Core<FakeEngine>, src: &str, blob: Option<&[u8]>) -> (u32, AudioEvents) {
    let id = crate::audio::ids();
    let (sink, events) = crate::audio::channel();
    let command = AudioCommand::Open {
        id,
        src: src.into(),
        settings: PlayerSettings::default(),
    };
    let blob = blob.map(|b| ("audio/mpeg".to_owned(), ImageData::from(b.to_vec())));
    act(
        c,
        AudioAction::Open {
            command,
            sink,
            blob,
        },
    );
    (id, events)
}

fn send(c: &mut Core<FakeEngine>, command: AudioCommand) {
    act(c, AudioAction::Command(command));
}

/// What the platform was asked since the last call.
fn asked(c: &mut Core<FakeEngine>) -> Vec<AudioCommand> {
    c.run_component_tasks();
    c.commit()
        .map_or_else(Vec::new, |batch| batch.items)
        .into_iter()
        .filter_map(|i| match i {
            MountItem::Command {
                command: Command::Audio(command),
                ..
            } => Some(command),
            _ => None,
        })
        .collect()
}

fn wait_asked(c: &mut Core<FakeEngine>) -> Vec<AudioCommand> {
    let end = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let commands = asked(c);
        if !commands.is_empty() {
            return commands;
        }
        assert!(std::time::Instant::now() < end, "nothing asked");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn opened(commands: &[AudioCommand]) -> std::path::PathBuf {
    match commands.first() {
        Some(AudioCommand::Open { src, .. }) => src.into(),
        _ => panic!("no open: {commands:?}"),
    }
}

const WAV: &str = "data:audio/wav;base64,AAECAw==";

#[test]
fn a_data_player_plays_from_a_file() {
    let cache = Cache::new();
    let _entered = cache.context().enter();
    let mut c = speaker();
    let (id, _events) = open(&mut c, WAV, None);
    assert_eq!(asked(&mut c), []);
    assert!(!cache.0.join("media").exists());
    send(&mut c, AudioCommand::Resume { id });
    let commands = wait_asked(&mut c);
    let path = opened(&commands);
    assert!(path.starts_with(cache.0.join("media")), "{path:?}");
    assert_eq!(path.extension().unwrap(), "wav");
    assert_eq!(std::fs::read(&path).unwrap(), [0, 1, 2, 3]);
    assert_eq!(commands[1..], [AudioCommand::Resume { id }]);
    // From here on commands go straight out.
    send(&mut c, AudioCommand::Pause { id });
    assert_eq!(asked(&mut c), [AudioCommand::Pause { id }]);
    send(&mut c, AudioCommand::Close { id });
    assert_eq!(asked(&mut c), [AudioCommand::Close { id }]);
    assert!(cache.files().is_empty());
}

#[test]
fn a_blob_player_plays_from_a_file_of_its_type() {
    let cache = Cache::new();
    let _entered = cache.context().enter();
    let mut c = speaker();
    let (id, _events) = open(&mut c, "blob:nsh://app/1", Some(&[7, 8]));
    send(&mut c, AudioCommand::Preload { id });
    let path = opened(&wait_asked(&mut c));
    assert_eq!(path.extension().unwrap(), "mp3");
    assert_eq!(std::fs::read(&path).unwrap(), [7, 8]);
    drop(c);
    assert!(cache.files().is_empty());
}

#[test]
fn what_is_asked_while_the_file_is_written_follows_the_open() {
    let cache = Cache::new();
    let _entered = cache.context().enter();
    let mut c = speaker();
    let (id, _events) = open(&mut c, WAV, None);
    let settings = PlayerSettings {
        volume: 0.5,
        ..Default::default()
    };
    let seek = |secs| AudioCommand::Seek {
        id,
        position: Duration::from_secs(secs),
    };
    send(&mut c, seek(1));
    send(&mut c, seek(2));
    send(&mut c, AudioCommand::Set { id, settings });
    assert!(!cache.0.join("media").exists());
    send(&mut c, AudioCommand::Resume { id });
    send(&mut c, AudioCommand::Resume { id });
    let commands = wait_asked(&mut c);
    let src = opened(&commands).to_str().unwrap().to_owned();
    assert_eq!(
        commands,
        [
            AudioCommand::Open { id, src, settings },
            seek(2),
            AudioCommand::Resume { id },
        ]
    );
}

#[test]
fn closing_a_player_leaves_no_file() {
    let cache = Cache::new();
    let _entered = cache.context().enter();
    let mut c = speaker();
    let (id, _events) = open(&mut c, WAV, None);
    send(&mut c, AudioCommand::Close { id });
    assert_eq!(asked(&mut c), []);
    assert!(!cache.0.join("media").exists());

    // Closed while it is written: the late file is dropped.
    let (id, _events) = open(&mut c, WAV, None);
    send(&mut c, AudioCommand::Preload { id });
    send(&mut c, AudioCommand::Close { id });
    let end = std::time::Instant::now() + Duration::from_secs(5);
    while !(cache.0.join("media").exists() && cache.files().is_empty()) {
        assert!(std::time::Instant::now() < end, "{:?}", cache.files());
        assert_eq!(asked(&mut c), []);
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn a_malformed_data_uri_fails_the_player() {
    let cache = Cache::new();
    let _entered = cache.context().enter();
    let mut c = speaker();
    let (id, mut events) = open(&mut c, "data:audio/wav;base64,@secret@", None);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    // And again at the next `play()`.
    for _ in 0..2 {
        send(&mut c, AudioCommand::Resume { id });
        let end = std::time::Instant::now() + Duration::from_secs(5);
        let event = loop {
            assert_eq!(asked(&mut c), []);
            if let std::task::Poll::Ready(event) = events.poll_next(&mut cx) {
                break event;
            }
            assert!(std::time::Instant::now() < end, "no failure");
            std::thread::sleep(Duration::from_millis(2));
        };
        let Some(AudioEvent::Failed { error, message }) = event else {
            panic!("{event:?}");
        };
        assert_eq!(error, AudioError::NotSupported);
        assert!(!message.contains("secret"), "{message}");
    }
    assert!(cache.files().is_empty());
}

#[test]
fn a_backend_gets_a_data_uri_as_written() {
    let cache = Cache::new();
    let _entered = cache.context().enter();
    let audio = FakeAudio::new();
    let mut c = core();
    c.set_audio(Some(audio.clone()));
    let _player = open(&mut c, WAV, None);
    assert_eq!(audio.log(), [format!("open {WAV} false")]);
    assert!(!cache.0.join("media").exists());
}
