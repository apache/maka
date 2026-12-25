//! `Notifications` of `nsh` from JS: the platform's answers reach the
//! promises and `press` listeners, and a capability refused rejects.

use std::time::Duration;

use nsh_core::{
    ApproxTextEngine, Command, EventKind, EventPayload, MountItem, PayloadValue, ROOT_ID, Size,
    geometry::px,
    notifications::{
        Notification, NotificationCommand as N, NotificationEvent as Field, NotificationPress,
    },
};
use nsh_engine::{Bundle, Capabilities, Engine, EngineConfig};

use crate::ChannelSink;

const APP: &str = r#"
import { mount, Notifications, signal, Text } from "nsh";
function App() {
  const said = signal("");
  const say = (s) => said.set(`${said()} ${s}`);
  Notifications.on("press", ({ id, action }) => say(`pressed:${id}/${action}`));
  (async () => {
    await Notifications.setBadge(4);
    await Notifications.close("old");
    await Notifications.closeAll();
    for (const count of [-1, 1.5]) await Notifications.setBadge(count).catch((e) => say(e.name));
    await Notifications.show({ id: "", title: "T" }).catch((e) => say(e.name));
    say(await Notifications.requestPermission());
    say(`shown:${await Notifications.show({ id: "a", title: "T", body: "B" })}`);
    await Notifications.show({ id: "c", title: "T", sound: "https://x/y.caf" }).catch((e) => say(e.name));
    await Notifications.show({ id: "d", title: "T", sound: "asset:/sounds/ding.caf" });
    await Notifications.show({ id: "e", title: "T", icon: { url: "asset:/ada.png", size: { width: 8, height: 8 }, scales: [1, 2] } });
    const url = URL.createObjectURL(new Blob(["png"], { type: "image/png" }));
    const blob = Notifications.show({ id: "f", title: "T", icon: url });
    URL.revokeObjectURL(url);
    await blob;
    await Notifications.show({ id: "g", title: "T", icon: "" });
    await Notifications.show({ id: "h", title: "T", icon: 3 }).catch((e) => say(e.name));
    const actions = [{ id: "reply", label: "Reply" }];
    for (const bad of [{ id: "", label: "L" }, { id: "x", label: "" }])
      await Notifications.show({ id: "i", title: "T", actions: [bad] }).catch((e) => say(`action:${e.name}`));
    await Notifications.show({ id: "reply-to", title: "T", actions });
    say(`silent:${await Notifications.show({ id: "b", title: "T", silent: true })}`);
  })();
  return <Text>{said()}</Text>;
}
mount(App);
"#;

const DENIED: &str = r#"
import { mount, Notifications, signal, Text } from "nsh";
function App() {
  const said = signal("");
  const say = (e) => said.set(`${said()} ${e.code}/${e.permission}`);
  try {
    Notifications.on("press", () => {});
  } catch (e) {
    say(e);
  }
  (async () => {
    await Notifications.setBadge(1).catch(say);
    await Notifications.permission().catch(say);
  })();
  return <Text>{said()}</Text>;
}
mount(App);
"#;

fn bundle(app: &str, name: &str) -> Bundle {
    let dir =
        crate::temporary_root().join(format!("nsh-notifications-{}-{name}", std::process::id()));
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

/// Plays a platform that shows notifications until a text contains `end`,
/// granting what is asked and pressing each notification that shows, on its
/// first button when it has any.
fn play(config: EngineConfig, end: &str) -> (String, Vec<N>) {
    let (tx, rx) = crossbeam_channel::unbounded();
    let engine = Engine::start(config, || ApproxTextEngine, ChannelSink(tx)).unwrap();
    let control = engine.control();
    let mut text = String::new();
    let mut commands = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        let Ok(batch) = rx.recv_timeout(Duration::from_millis(100)) else {
            continue;
        };
        for item in batch.items {
            match item {
                MountItem::Text { text: t, .. } => text = t.text.to_string(),
                MountItem::Command {
                    id: ROOT_ID,
                    command: Command::Notification(command),
                } => {
                    let answer = match &command {
                        N::Permission { id, .. } => vec![
                            (Field::ID, PayloadValue::Number(f64::from(*id))),
                            (Field::PERMISSION, PayloadValue::Str("granted".into())),
                        ],
                        N::Show { id, .. } => vec![
                            (Field::ID, PayloadValue::Number(f64::from(*id))),
                            (Field::SHOWN, PayloadValue::Bool(true)),
                        ],
                        _ => vec![],
                    };
                    let press = match &command {
                        N::Show { notification, .. } => Some(NotificationPress::new(
                            &*notification.id,
                            notification.actions.first().map(|a| a.id.clone()),
                        )),
                        _ => None,
                    };
                    commands.push(command);
                    if !answer.is_empty() {
                        control.dispatch_event(
                            ROOT_ID,
                            EventKind::Notification,
                            EventPayload::Map(answer),
                        );
                    }
                    if let Some(press) = press {
                        control.dispatch_event(
                            ROOT_ID,
                            EventKind::Notification,
                            press.into_payload(),
                        );
                    }
                }
                _ => {}
            }
        }
        if text.contains(end) {
            return (text, commands);
        }
    }
    panic!("no text with {end}; last: {text}");
}

fn config(bundle: Bundle) -> EngineConfig {
    EngineConfig {
        viewport: Size::new(px(400.0), px(600.0)),
        ui_sets: vec![nsh_base::registry()],
        ..EngineConfig::new(bundle)
    }
}

#[test]
fn the_platform_answers_the_app() {
    let mut config = config(bundle(APP, "app"));
    config.environment.notifications = true;
    let (text, commands) = play(config, "silent:true");
    assert!(
        text.contains("RangeError RangeError RangeError granted"),
        "{text}"
    );
    assert!(text.contains("shown:true RangeError"), "{text}");
    assert!(text.contains("TypeError"), "{text}");
    assert!(text.contains("shown:true"), "{text}");
    assert!(text.contains("pressed:a/null"), "{text}");
    assert!(text.contains("pressed:reply-to/reply"), "{text}");
    assert!(
        text.contains("action:RangeError action:RangeError"),
        "{text}"
    );
    assert!(commands.contains(&N::SetBadge(4)));
    assert!(commands.contains(&N::Close("old".into())));
    assert!(commands.contains(&N::CloseAll));
    assert!(commands.contains(&N::Listen));
    assert!(commands.contains(&N::Permission { id: 0, ask: true }));
    assert!(commands.contains(&N::Show {
        id: 1,
        notification: Notification::new("a", "T", "B"),
    }));
    assert!(commands.contains(&N::Show {
        id: 2,
        notification: Notification::new("d", "T", "").sound("sounds/ding.caf"),
    }));
    assert!(commands.contains(&N::Show {
        id: 6,
        notification: Notification::new("reply-to", "T", "").action("reply", "Reply"),
    }));
    assert!(commands.contains(&N::Show {
        id: 7,
        notification: Notification::new("b", "T", "").silent(true),
    }));
    let icon = |name: &str| {
        commands.iter().find_map(|c| match c {
            N::Show { notification, .. } if notification.id == name => {
                Some(notification.icon.clone())
            }
            _ => None,
        })
    };
    let asset = icon("e").unwrap().expect("an icon");
    assert_eq!(&*asset.uri, "asset:/ada.png");
    let blob = icon("f").unwrap().expect("a blob's icon");
    assert_eq!(blob.data.expect("its bytes").bytes(), b"png");
    assert_eq!(icon("g"), Some(None), "an empty source is no icon");
}

#[test]
fn the_capability_refuses() {
    let mut app = bundle(DENIED, "denied");
    app.policy.declared = Some(Capabilities::from_json(&serde_json::json!({})).unwrap());
    let mut config = config(app);
    config.environment.notifications = true;
    let (_, commands) = play(
        config,
        "ERR_ACCESS_DENIED/notifications ERR_ACCESS_DENIED/notifications ERR_ACCESS_DENIED/notifications",
    );
    assert_eq!(commands, vec![]);
}
