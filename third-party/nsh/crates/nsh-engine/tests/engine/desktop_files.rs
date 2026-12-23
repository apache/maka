//! `openPath`, `revealPath`, `moveToTrash` and `FileDialog` of `nsh/desktop`:
//! what they refuse before asking the platform (a relative path, a path the
//! app's capabilities do not grant, a filter without extensions).

use std::time::Duration;

use nsh_core::{
    ApproxTextEngine, MountItem, Size,
    geometry::px,
    platform::{Environment, Os},
};
use nsh_engine::{Bundle, Engine, EngineConfig};

use crate::ChannelSink;

fn bundle(app: &str, tag: &str) -> Bundle {
    let dir =
        crate::temporary_root().join(format!("nsh-desktop-files-{}-{tag}", std::process::id()));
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

const APP: &str = r#"import { mount, signal, Text } from "nsh";
import { FileDialog, moveToTrash, openPath, revealPath } from "nsh/desktop";

const log = signal<string[]>([]);
const say = (s: string) => log.set([...log(), s]);
const fail = (what: string) => (e: any) => say(`${what} ${e.name} ${e.code ?? ""}`.trim());

Promise.resolve().then(() => openPath("notes.md")).catch(fail("relative"));
Promise.resolve().then(() => revealPath("UNGRANTED")).catch(fail("ungranted"));
Promise.resolve().then(() => moveToTrash("notes.md")).catch(fail("trash-relative"));
Promise.resolve().then(() => moveToTrash("UNGRANTED")).catch(fail("trash-ungranted"));
Promise.resolve()
  .then(() => FileDialog.saveFile({ filters: [{ name: "None", extensions: [] }] }))
  .catch(fail("filter"));
Promise.resolve().then(() => FileDialog.saveFile({ directory: "docs" })).catch(fail("directory"));

mount(() => <Text>{log().join(" | ")}</Text>);
"#;

/// An absolute path on this host that no capability grants: `/x` has no
/// drive, so it is relative on Windows. Forward slashes need no escaping
/// in the app's string.
fn ungranted() -> String {
    let path = std::env::temp_dir()
        .join("nsh-test-not-granted")
        .join("file.md");
    path.to_string_lossy().replace('\\', "/")
}

/// The app's text once it holds six results.
fn run(os: Os) -> String {
    let (tx, rx) = crossbeam_channel::unbounded();
    let config = EngineConfig {
        viewport: Size::new(px(400.0), px(600.0)),
        ui_sets: vec![nsh_base::registry()],
        environment: Environment {
            os,
            ..Default::default()
        },
        ..EngineConfig::new(bundle(
            &APP.replace("UNGRANTED", &ungranted()),
            &format!("{os:?}"),
        ))
    };
    let engine = Engine::start(config, || ApproxTextEngine, ChannelSink(tx)).unwrap();
    let mut last = String::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline && last.matches(" | ").count() < 5 {
        if let Ok(batch) = rx.recv_timeout(Duration::from_millis(100)) {
            for item in batch.items {
                if let MountItem::Text { text, .. } = item {
                    last = text.text.to_string();
                }
            }
        }
    }
    drop(engine);
    last
}

#[test]
fn local_file_calls_refuse_what_they_never_do() {
    let last = run(Os::Linux);
    assert!(last.contains("relative TypeError"), "{last}");
    assert!(last.contains("ungranted Error ERR_ACCESS_DENIED"), "{last}");
    assert!(last.contains("trash-relative TypeError"), "{last}");
    assert!(
        last.contains("trash-ungranted Error ERR_ACCESS_DENIED"),
        "{last}"
    );
    assert!(last.contains("filter RangeError"), "{last}");
    assert!(last.contains("directory TypeError"), "{last}");
}

#[test]
fn local_file_calls_are_desktop_only() {
    for os in [Os::Ios, Os::Android, Os::Web] {
        let last = run(os);
        assert_eq!(
            last.matches("ERR_FEATURE_UNAVAILABLE_ON_PLATFORM").count(),
            6,
            "{os:?}: {last}"
        );
    }
}
