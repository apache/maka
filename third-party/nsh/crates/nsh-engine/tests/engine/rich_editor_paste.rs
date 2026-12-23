//! Exact-path access follows delivery of a native file paste to the editor's JS listener.
use std::{path::Path, time::Duration};

use nsh_core::{
    EventKind, EventPayload, MountItem, PasteEvent,
    element::{Registry, Style, input},
    platform::clipboard::file_url,
    prelude::*,
};

use crate::rust_classes::{shown, start_with};

#[test]
fn rich_editor_grants_only_files_delivered_to_its_paste_listener() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/engine");
    let selected = dir.join("fs.rs");
    let other = dir.join("main.rs");
    let url = |path: &Path| file_url(path.to_str().unwrap());
    let selected_url = url(&selected);
    let app = format!(
        r#"import {{ mount, signal, Text, View }} from "nsh";
import {{ RichEditor }} from "nsh/base";
import fs from "fs/promises";
const enabled = signal(false);
const result = signal("ready");
const read = path => fs.stat(path).then(s => s.isFile(), e => e.code);
const receive = async ({{ paste }}) => {{
  result.set("done " + (paste.uris[0] === {selected_url:?}) + " " +
    (await read({selected:?})) + " " + (await read({other:?})));
}};
mount(() => <View>
  <RichEditor onPasteFiles={{enabled() ? receive : undefined}} />
  <View onFileDragEnter={{() => {{ enabled.set(true); result.set("listening"); }} }} />
  <Text>{{result()}}</Text>
</View>);"#,
    );
    let (engine, rx) = start_with(&app, vec![nsh_base::registry()], Some("{}"));
    let mut sink = None;
    let mut toggle = None;
    while sink.is_none() || toggle.is_none() {
        for item in rx.recv_timeout(Duration::from_secs(5)).unwrap().items {
            if let MountItem::Events { id, events } = item {
                if events.contains(EventKind::Paste) {
                    sink = Some(id);
                }
                if events.contains(EventKind::FileDragEnter) {
                    toggle = Some(id);
                }
            }
        }
    }
    let control = engine.control();
    let paste = |uri| {
        let mut event = PasteEvent::default();
        event.uris.push(uri);
        control.dispatch_event(
            sink.unwrap(),
            EventKind::Paste,
            EventPayload::Paste(Box::new(event)),
        );
    };

    paste(url(&other));
    control.dispatch_event(
        toggle.unwrap(),
        EventKind::FileDragEnter,
        EventPayload::FileDrop(vec![]),
    );
    assert_eq!(shown(&rx, "listening"), "listening");
    paste(selected_url);
    assert_eq!(shown(&rx, "done"), "done true true ERR_ACCESS_DENIED");
}

/// A style only travels from JS to Rust. Sending it back makes conversion fail.
#[derive(Event)]
enum ProbeEvent {
    #[args(style)]
    Invalid(Style),
    #[args(text)]
    Delivered(String),
}

struct PasteProbe;

impl Component for PasteProbe {
    type Props = ();
    type Event = ProbeEvent;

    fn view(_: (), cx: Scope<ProbeEvent>) -> impl IntoElement {
        input().__forward_paste(cx, |paste| {
            Some(if paste.text.is_empty() {
                ProbeEvent::Invalid(Style::default())
            } else {
                ProbeEvent::Delivered(paste.text.clone())
            })
        })
    }
}

#[test]
fn only_a_successfully_converted_paste_grants_its_native_urls() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/engine");
    let first = dir.join("main.rs");
    let second = dir.join("fs.rs");
    let mut probes = Registry::ui_set("test/paste");
    probes.register::<PasteProbe>();
    let app = format!(
        r#"import {{ mount, signal, Text, View }} from "nsh";
import {{ PasteProbe }} from "test/paste";
import fs from "fs/promises";
const result = signal("ready");
const read = path => fs.stat(path).then(s => s.isFile(), e => e.code);
mount(() => <View>
  <PasteProbe onInvalid={{() => result.set("unexpected")}}
    onDelivered={{async ({{ text }}) => result.set("done " + await read(text) + " " + await read({second:?}))}} />
  <Text>{{result()}}</Text>
</View>);"#,
    );
    let (engine, rx) = start_with(&app, vec![probes], Some("{}"));
    let sink = 'waiting: loop {
        for item in rx.recv_timeout(Duration::from_secs(5)).unwrap().items {
            if let MountItem::Events { id, events } = item
                && events.contains(EventKind::Paste)
            {
                break 'waiting id;
            }
        }
    };
    // The second payload names the first file as text. Only the native
    // URLs of the second event should be readable.
    for (path, text) in [(&first, ""), (&second, first.to_str().unwrap())] {
        let mut paste = PasteEvent::default();
        paste.uris.push(file_url(path.to_str().unwrap()));
        paste.text = text.into();
        engine.control().dispatch_event(
            sink,
            EventKind::Paste,
            EventPayload::Paste(Box::new(paste)),
        );
    }
    assert_eq!(shown(&rx, "done"), "done ERR_ACCESS_DENIED true");
}

#[test]
fn editor_grants_only_files_delivered_to_its_paste_listener_and_passes_files_and_too_large() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/engine");
    let selected = dir.join("fs.rs");
    let other = dir.join("main.rs");
    let url = |path: &Path| file_url(path.to_str().unwrap());
    let selected_url = url(&selected);
    let app = format!(
        r#"import {{ mount, signal, Text, View }} from "nsh";
import {{ Editor }} from "nsh/base";
import fs from "fs/promises";
const enabled = signal(false);
const result = signal("ready");
const read = path => fs.stat(path).then(s => s.isFile(), e => e.code);
const receive = async (e) => {{
  const fileInfo = e.files.length === 1
    ? `${{e.files[0] instanceof File}}:${{e.files[0].name}}:${{e.files[0].type}}:${{await e.files[0].text()}}`
    : "none";
  const overInfo = e.tooLarge.map(f => `${{f.name}}:${{f.type}}:${{f.size}}`).join(",");
  result.set("done " + (e.uris[0] === {selected_url:?}) + " " +
    (await read({selected:?})) + " " + (await read({other:?})) + " " +
    e.text + "|" + e.html + "|" + fileInfo + "|" + overInfo);
}};
mount(() => <View>
  <Editor pasteBehavior="report" onPaste={{enabled() ? receive : undefined}} />
  <View onFileDragEnter={{() => {{ enabled.set(true); result.set("listening"); }} }} />
  <Text>{{result()}}</Text>
</View>);"#,
    );
    let (engine, rx) = start_with(&app, vec![nsh_base::registry()], Some("{}"));
    let mut sink = None;
    let mut toggle = None;
    while sink.is_none() || toggle.is_none() {
        for item in rx.recv_timeout(Duration::from_secs(5)).unwrap().items {
            if let MountItem::Events { id, events } = item {
                if events.contains(EventKind::Paste) {
                    sink = Some(id);
                }
                if events.contains(EventKind::FileDragEnter) {
                    toggle = Some(id);
                }
            }
        }
    }
    let control = engine.control();
    let mut before = PasteEvent::default();
    before.uris.push(url(&other));
    control.dispatch_event(
        sink.unwrap(),
        EventKind::Paste,
        EventPayload::Paste(Box::new(before)),
    );
    control.dispatch_event(
        toggle.unwrap(),
        EventKind::FileDragEnter,
        EventPayload::FileDrop(vec![]),
    );
    assert_eq!(shown(&rx, "listening"), "listening");

    let mut paste = PasteEvent::new("hi");
    paste.html = "<em>hi</em>".into();
    paste
        .files
        .push(PastedFile::new("ok.txt", "text/plain", b"ab".to_vec()));
    paste.too_large.push(PastedFile::too_large(
        "big.bin",
        "application/octet-stream",
        3,
    ));
    paste.uris.push(selected_url);
    control.dispatch_event(
        sink.unwrap(),
        EventKind::Paste,
        EventPayload::Paste(Box::new(paste)),
    );
    assert_eq!(
        shown(&rx, "done"),
        "done true true ERR_ACCESS_DENIED hi|<em>hi</em>|true:ok.txt:text/plain:ab|big.bin:application/octet-stream:3"
    );
}

#[test]
fn editor_on_paste_fires_before_on_change_when_inserting() {
    let app = r#"import { mount, signal, Text, View } from "nsh";
import { Editor } from "nsh/base";
const order = signal<string[]>([]);
const val = signal("");
mount(() => <View>
  <Editor
    defaultValue="a"
    onPaste={(e) => order.update(o => [...o, "paste:" + e.text])}
    onChange={({ value }) => { order.update(o => [...o, "change:" + value]); val.set(value); }}
  />
  <Text>{val() ? "callbacks:" + order().join("|") + " " + val() : ""}</Text>
</View>);"#;
    let (engine, rx) = start_with(app, vec![nsh_base::registry()], Some("{}"));
    let sink = 'waiting: loop {
        for item in rx.recv_timeout(Duration::from_secs(5)).unwrap().items {
            if let MountItem::Events { id, events } = item
                && events.contains(EventKind::Paste)
            {
                break 'waiting id;
            }
        }
    };
    engine.control().dispatch_event(
        sink,
        EventKind::Paste,
        EventPayload::Paste(Box::new(PasteEvent::new("bc"))),
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let batch = rx.recv_deadline(deadline).expect("editor callback log");
        for item in &batch.items {
            if let MountItem::Text { text, .. } = item
                && let Some(log) = text.text.strip_prefix("callbacks:")
            {
                assert_eq!(log, "paste:bc|change:bca bca");
                return;
            }
        }
    }
}
