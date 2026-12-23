//! `Application.on("openText")` of `nsh/desktop`: the text another app
//! shared reaches the listener, in order, those that came before it first,
//! and a payload without text reaches it not at all.

use std::time::Duration;

use nsh_core::{
    ApproxTextEngine, EventKind, EventPayload, MountItem, PayloadValue, ROOT_ID, Size, geometry::px,
};
use nsh_engine::{Bundle, Engine, EngineConfig, EngineControl};

use crate::ChannelSink;

/// Listens only after a while, so the share reported at the start waits for
/// it; says `done` a while later.
const APP: &str = r#"
import { mount, signal, Text } from "nsh";
import { Application } from "nsh/desktop";
function App() {
  const said = signal("");
  const note = (s: string) => said.set(`${said()} ${s}`);
  setTimeout(() => {
    Application.on("openText", ({ text, subject }) => note(`share:${text}/${subject}`));
    note("later:");
  }, 200);
  setTimeout(() => note("done"), 1000);
  return <Text>{`opened:${said()}`}</Text>;
}
mount(App);
"#;

fn bundle() -> Bundle {
    let dir = crate::temporary_root().join(format!("nsh-share-text-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("App.tsx");
    std::fs::write(&entry, APP).unwrap();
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

/// Reports a share as Android's activity does.
fn share(control: &EngineControl, text: &str, subject: &str) {
    control.dispatch_event(
        ROOT_ID,
        EventKind::ShareText,
        EventPayload::Map(vec![
            (nsh_core::share_text::TEXT, PayloadValue::Str(text.into())),
            (
                nsh_core::share_text::SUBJECT,
                PayloadValue::Str(subject.into()),
            ),
        ]),
    );
}

/// Runs the app, reporting `launch` before the engine starts and one share
/// once the app listens; the text once it says `done`.
fn run(launch: &[(&str, &str)], later: (&str, &str)) -> String {
    let config = EngineConfig {
        viewport: Size::new(px(400.0), px(600.0)),
        ui_sets: vec![nsh_base::registry()],
        ..EngineConfig::new(bundle())
    };
    let (tx, rx) = crossbeam_channel::unbounded();
    let engine = Engine::start_with(
        config,
        || ApproxTextEngine,
        ChannelSink(tx),
        |control| {
            for (text, subject) in launch {
                share(control, text, subject);
            }
        },
    )
    .unwrap();
    let control = engine.control();
    let mut said = String::new();
    let mut sent_later = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        let Ok(batch) = rx.recv_timeout(Duration::from_millis(50)) else {
            continue;
        };
        for item in batch.items {
            if let MountItem::Text { text, .. } = item {
                said = text.text.to_string();
            }
        }
        if !sent_later && said.contains("later:") {
            sent_later = true;
            share(&control, later.0, later.1);
        }
        if said.contains("done") {
            return said;
        }
    }
    panic!("the app did not finish; last: {said}");
}

#[test]
fn a_share_waits_for_the_listener_and_comes_in_order() {
    let said = run(
        &[("https://example.com", "A page"), ("second", "")],
        ("later", "Subject"),
    );
    assert_eq!(
        said,
        "opened: later: share:https://example.com/A page share:second/ share:later/Subject done"
    );
}

#[test]
fn a_share_with_whitespace_only_text_reaches_no_listener() {
    let said = run(&[(" \n ", "subject")], ("\t", ""));
    assert_eq!(said, "opened: later: done");
}
