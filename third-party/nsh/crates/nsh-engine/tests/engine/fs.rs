//! `fs/promises` through an engine: the module is the runtime's Rust
//! registry (its JS face and declarations come from its spec); its grant
//! checks and limits run in the call, which rejects at once, its disk work
//! settles as core tasks. The probes are gpui-shell's, so its contract
//! holds here too.

use std::{os::unix::fs::symlink, path::PathBuf, sync::atomic::AtomicUsize};

use crossbeam_channel::Receiver;
use nsh_core::{
    ApproxTextEngine, EventKind, EventPayload, MountBatch, MountItem, PasteEvent, Size,
    platform::Os,
};
use nsh_engine::{Bundle, Engine, EngineConfig, Environment};

use crate::{ChannelSink, rust_classes::shown};

const APP_ID: &str = "com.example.fs";

/// A directory of its own for one test, outside /tmp.
fn scratch(name: &str) -> PathBuf {
    static DIRS: AtomicUsize = AtomicUsize::new(0);
    let root = crate::temporary_root();
    let dir = root.join(format!(
        "nsh-fs-{name}-{}-{}",
        std::process::id(),
        DIRS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The app `body` (it calls `report(text)` to show `done <text>`) on a
/// desktop, with `capabilities`, its data directory in `data` (the app's
/// own is `data/com.example.fs`) and the trusted anchors `paths`.
fn start(
    body: &str,
    capabilities: &str,
    data: Option<PathBuf>,
    paths: nsh_core::access::TrustedPaths,
) -> (Engine, Receiver<MountBatch>) {
    let dir = scratch("app");
    let entry = dir.join("App.tsx");
    std::fs::write(
        &entry,
        format!(
            r#"import {{ mount, signal, Text }} from "nsh";
const shown = signal("waiting");
const report = (text) => shown.set(`done ${{text}}`);
{body}
{mount}
"#,
            // A body may mount its own views (showing `shown()`).
            mount = if body.contains("\nmount(") {
                ""
            } else {
                "mount(() => <Text>{shown()}</Text>);"
            }
        ),
    )
    .unwrap();
    let bundled = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry,
        minify: false,
        split: false,
        ui_sets: Vec::new(),
        ..Default::default()
    })
    .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let bundle = Bundle::source(bundled.code)
        .with_app_id(Some(APP_ID))
        .with_system_paths(paths)
        .with_capabilities_json(Some(capabilities))
        .unwrap();
    let (tx, rx) = crossbeam_channel::unbounded();
    let config = EngineConfig {
        app: nsh_engine::App::Js(bundle),
        viewport: Size::new(nsh_core::geometry::px(400.0), nsh_core::geometry::px(300.0)),
        trace: false,
        content_culling: false,
        network: None,
        websocket: None,
        refuse_connections: None,
        filesystem: None,
        assets: None,
        chunk_loader: None,
        environment: Environment {
            os: if cfg!(target_os = "macos") {
                Os::MacOs
            } else {
                Os::Linux
            },
            ..Default::default()
        },
        header_heights: (nsh_core::Points(44.0), nsh_core::Points(96.0)),
        limits: nsh_engine::Limits::default(),
        ui_sets: Vec::new(),
        runtime: None,
        support_dir: data,
        cache: nsh_engine::CacheOptions::off(),
        storage: None,
        clock: Default::default(),
        context: Default::default(),
        pinned: Default::default(),
        clipboard: None,
        host: Default::default(),
        picker: None,
        audio: None,
        windows: None,
        login_item: None,
        data_dir: None,
    };
    (
        Engine::start(config, || ApproxTextEngine, ChannelSink(tx)).unwrap(),
        rx,
    )
}

/// A data root whose app directory (returned second) the app may read and
/// write as `${dataDir}`.
fn support_dir(name: &str) -> (PathBuf, PathBuf) {
    let root = scratch(name);
    let app = root.join(APP_ID);
    std::fs::create_dir_all(&app).unwrap();
    // Canonical, as the grant check compares it.
    let app = app.canonicalize().unwrap();
    (root, app)
}

const DATA_GRANT: &str = r#"{"fs":{"read":["${dataDir}"],"write":["${dataDir}"]}}"#;

/// Runs a gpui-shell probe: its `View` and `cx` are stand-ins, and its
/// `notify` reports the state.
fn probe(source: &str) -> String {
    source
        .replace("import { div, View } from \"gpui-kit\";", "class View {}")
        .replace(
            "import { v_flex } from \"gpui-base\";",
            "const v_flex = () => ({ child: (value) => value });",
        )
        .replace("export default class Probe", "class Probe")
        + "\nconst probe = new Probe();\nprobe.init({}, { spawn: (task) => task({ notify() { report(probe.state); } }) });\n"
}

/// The probe of `marker` in gpui-shell's `crates/shell/src/tests/fs.rs`,
/// when `NSH_GPUI_SHELL_REFERENCE` names a checkout: it must be the copy
/// here, and its expectation `expected`.
fn check_reference(marker: &str, copy: &str, expected: &str) {
    let Some(reference) = std::env::var_os("NSH_GPUI_SHELL_REFERENCE") else {
        return;
    };
    let source =
        std::fs::read_to_string(PathBuf::from(reference).join("crates/shell/src/tests/fs.rs"))
            .unwrap();
    let body = source
        .split_once(marker)
        .unwrap()
        .1
        .split_once("\"#;")
        .unwrap()
        .0;
    assert_eq!(
        copy, body,
        "refresh the exact reference probe when its contract changes"
    );
    assert!(source.contains(expected));
}

// Exact script from gpui-shell's stat_rename_and_readlink_settle_through_promises.
const REFERENCE_METADATA_PROBE: &str = r#"
import { div, View } from "gpui-kit";
import { v_flex } from "gpui-base";
import * as fs from "fs/promises";

export default class Probe extends View {
  init(_props, cx) {
    this.state = "pending";
    cx.spawn(async (cx) => {
      try {
        await fs.writeFile("draft.txt", "hello");
        const file = await fs.stat("draft.txt");
        const root = await fs.stat(".");
        const fresh = Date.now() - file.mtimeMs < 60000 && file.mtime instanceof Date;
        await fs.rename("draft.txt", "final.txt");
        const moved = !(await fs.exists("draft.txt")) && await fs.readFile("final.txt", "utf8");
        const link = await fs.lstat("link.txt");
        const target = await fs.readlink("link.txt");
        const followed = await fs.stat("link.txt");
        this.state = [
          `${file.isFile()}:${file.isDirectory()}:${file.size}:${fresh}`,
          `${root.isDirectory()}`,
          moved,
          `${link.isSymbolicLink()}:${target}:${followed.isFile()}:${followed.isSymbolicLink()}`,
        ].join("|");
      } catch (error) {
        this.state = `failed: ${error.message}`;
      }
      cx.notify();
    });
  }
  render() { return v_flex().child(this.state); }
}
"#;

#[test]
fn reference_metadata_script_matches_gpui_shell_contract() {
    let expected = "true:false:5:true|true|hello|true:target.txt:true:false";
    check_reference(
        "const METADATA_PROBE: &str = r#\"",
        REFERENCE_METADATA_PROBE,
        expected,
    );
    let (root, app) = support_dir("metadata");
    std::fs::write(app.join("target.txt"), "linked").unwrap();
    symlink("target.txt", app.join("link.txt")).unwrap();
    let (_engine, rx) = start(
        &probe(REFERENCE_METADATA_PROBE),
        DATA_GRANT,
        Some(root.clone()),
        Default::default(),
    );
    assert_eq!(shown(&rx, "done"), format!("done {expected}"));
    let _ = std::fs::remove_dir_all(root);
}

const REFERENCE_IO_PROBE: &str = r#"
import { div, View } from "gpui-kit";
import { v_flex } from "gpui-base";
import * as fs from "fs/promises";

export default class Probe extends View {
  init(_props, cx) {
    this.state = "pending";

    cx.spawn(async (cx) => {
      try {
        await fs.writeFile("notes.txt", "hello");
        await fs.writeFile("bytes.bin", new Uint8Array([0, 255, 42]));
        const back = await fs.readFile("notes.txt", "utf8");
        const bytes = await fs.readFile("bytes.bin");
        const names = await fs.readdir(".");
        const entries = await fs.readdir(".", { withFileTypes: true });
        const entryShape = entries.every((entry) =>
          typeof entry.name === "string" && typeof entry.isDirectory() === "boolean"
        );
        const there = await fs.exists("notes.txt");

        await fs.mkdir("nested/deeper", { recursive: true });
        const nested = await fs.exists("nested/deeper");

        await fs.unlink("notes.txt");
        const gone = !(await fs.exists("notes.txt"));

        this.state = `${back}|${bytes instanceof Uint8Array}:${[...bytes].join(",")}|${names.join(",")}|${entryShape}|${there}|${nested}|${gone}`;
      } catch (error) {
        this.state = `failed: ${error.message}`;
      }
      cx.notify();
    });
  }

  render() {
    return v_flex().child(this.state);
  }
}
"#;

#[test]
fn reference_io_script_matches_gpui_shell_contract() {
    let expected = "hello|true:0,255,42|bytes.bin,notes.txt|true|true|true|true";
    check_reference("const PROBE: &str = r#\"", REFERENCE_IO_PROBE, expected);
    let (root, _app) = support_dir("io");
    let (_engine, rx) = start(
        &probe(REFERENCE_IO_PROBE),
        DATA_GRANT,
        Some(root.clone()),
        Default::default(),
    );
    assert_eq!(shown(&rx, "done"), format!("done {expected}"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn options_errors_and_link_operations_match_the_reference() {
    let (root, app) = support_dir("options");
    let outside = root.join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("secret"), "safe").unwrap();
    std::fs::write(app.join("invalid"), [0xff]).unwrap();
    symlink(outside.join("secret"), app.join("link")).unwrap();
    symlink(outside.join("secret"), app.join("absolute")).unwrap();
    symlink(app.join("missing"), app.join("dangling")).unwrap();
    let absolute = serde_json::to_string(&app.join("absolute")).unwrap();
    let body = r#"
import fs from "fs/promises";
import * as namespace from "fs/promises";
const absoluteLink = ABSOLUTE;
(async () => {
  const expected = ["default", "exists", "lstat", "mkdir", "readFile", "readdir", "readlink", "rename", "rmdir", "stat", "unlink", "writeFile"];
  if (JSON.stringify(Object.keys(namespace).sort()) !== JSON.stringify(expected.sort())) throw Error("exports differ: " + Object.keys(namespace));
  if (fs.readFile !== namespace.readFile) throw Error("default and named exports differ");
  // A function returning a promise never throws: wrong arguments reject
  // with a TypeError, a path no grant covers with ERR_ACCESS_DENIED.
  let usage = 0;
  for (const op of [
    () => fs.readFile("invalid", "base64"),
    () => fs.readFile("invalid", {}),
    () => fs.readFile("invalid", { encoding: "utf8", other: true }),
    () => fs.mkdir("never", { recursive: "yes" }),
    () => fs.mkdir("never", { typo: true }),
    () => fs.readdir(".", { withFileTypes: 1 }),
    () => fs.readdir(".", { recursive: true }),
    () => fs.writeFile("never", new ArrayBuffer(4)),
    () => fs.writeFile("never", new Uint16Array(2)),
    () => fs.readFile(1),
  ]) {
    let promise;
    try { promise = op(); } catch { throw Error("a promise function threw"); }
    await promise.then(() => {}, (e) => { if (e instanceof TypeError) usage++; });
  }
  if (usage !== 10) throw Error("usage rejections " + usage);
  const outside = await fs.exists("/outside-native-root").then(() => "none", (e) => `${e.code}:${e.permission}:${e.resource}`);
  if (outside !== "ERR_ACCESS_DENIED:fs:/outside-native-root") throw Error("denial " + outside);
  let getterCalls = 0;
  await fs.readdir(".", { get withFileTypes() { getterCalls++; return true; } });
  if (getterCalls !== 1) throw Error("option getter called " + getterCalls + " times");
  let invalid = false;
  try { await fs.readFile("invalid", "utf8"); } catch (e) { invalid = e.constructor === Error && e.message.includes("invalid") && e.message.includes("UTF-8"); }
  if (!invalid) throw Error("UTF-8 error differs");
  if ((await fs.readFile("invalid", { encoding: "UTF-8" }).catch((e) => e.message)).includes("UTF-8") !== true) throw Error("object encoding");
  const link = await fs.lstat("link");
  const target = await fs.readlink("link");
  if (!link.isSymbolicLink() || !target.endsWith("/secret")) throw Error("link was followed");
  let denied = false;
  try { await fs.readFile("link"); } catch (e) { denied = e.constructor === Error && e.code !== "ERR_ACCESS_DENIED"; }
  if (!denied) throw Error("outside read allowed");
  if (!(await fs.exists("link"))) throw Error("link missed");
  if (!(await fs.exists("dangling")) || !(await fs.lstat("dangling")).isSymbolicLink()) throw Error("dangling link missed");
  await fs.unlink("dangling");
  if (await fs.exists("dangling")) throw Error("dangling link kept");
  await fs.unlink(absoluteLink);
  if (await fs.exists("absolute")) throw Error("absolute link kept");
  await fs.rename("link", "moved");
  if (!(await fs.lstat("moved")).isSymbolicLink()) throw Error("rename followed");
  await fs.unlink("moved");
  await fs.mkdir("empty");
  if (await fs.rmdir("empty") !== undefined) throw Error("rmdir return");
  await fs.mkdir("nonempty");
  await fs.writeFile("nonempty/file", "keep");
  let rejected = false;
  try { await fs.rmdir("nonempty"); } catch (e) { rejected = e.constructor === Error; }
  if (!rejected || !(await fs.exists("nonempty/file"))) throw Error("recursive removal");
  let missing = "";
  try { await fs.stat("nowhere"); } catch (e) { missing = e.message; }
  if (!missing.startsWith("cannot stat `nowhere`:")) throw Error("missing entry: " + missing);
  report("ok");
})().catch((e) => report(String(e)));
"#
    .replace("ABSOLUTE", &absolute);
    let (_engine, rx) = start(&body, DATA_GRANT, Some(root.clone()), Default::default());
    assert_eq!(shown(&rx, "done"), "done ok");
    assert_eq!(
        std::fs::read_to_string(outside.join("secret")).unwrap(),
        "safe"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn mkdir_mode_sets_permission_bits() {
    use std::os::unix::fs::PermissionsExt;
    let (root, app) = support_dir("mkdir-mode");
    let (_engine, rx) = start(
        r#"
import { mkdir } from "fs/promises";
(async () => {
  await mkdir("private", { mode: 0o700 });
  await mkdir("deep/er", { recursive: true, mode: 0o700 });
  await mkdir("deep/er", { recursive: true, mode: 0o700 });
  report("ok");
})().catch((e) => report(String(e)));
"#,
        DATA_GRANT,
        Some(root.clone()),
        Default::default(),
    );
    assert_eq!(shown(&rx, "done"), "done ok");
    for dir in ["private", "deep", "deep/er"] {
        let mode = std::fs::metadata(app.join(dir))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700, "{dir}");
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn stats_and_dirents_have_node_s_shape() {
    let (root, app) = support_dir("shapes");
    std::fs::create_dir(app.join("folder")).unwrap();
    let (_engine, rx) = start(
        r#"
import { writeFile, stat, readdir } from "fs/promises";
(async () => {
  await writeFile("binary", Buffer.from([0, 255, 128, 10]));
  const info = await stat("binary");
  const entries = await readdir(".", { withFileTypes: true });
  const ok = info.size === 4 && info.isFile() && !info.isDirectory() && !info.isSymbolicLink()
    && typeof info.mode === "number" && (info.mode & 0o170000) === 0o100000
    && info.mtime instanceof Date && Math.abs(info.mtime.getTime() - info.mtimeMs) < 1
    && info.atime instanceof Date && info.birthtime instanceof Date
    && entries.map((e) => `${e.name}:${e.isDirectory()}`).join(",") === "binary:false,folder:true";
  report(ok ? "ok" : `bad ${JSON.stringify({ ...entries.map((e) => e.name), mode: info.mode, size: info.size })}`);
})().catch((e) => report(String(e)));
"#,
        DATA_GRANT,
        Some(root.clone()),
        Default::default(),
    );
    assert_eq!(shown(&rx, "done"), "done ok");
    assert_eq!(
        std::fs::read(app.join("binary")).unwrap(),
        [0, 255, 128, 10]
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn stat_times_before_the_epoch_are_negative() {
    let (root, app) = support_dir("before-epoch");
    // One day (and a half second) before 1970-01-01T00:00:00Z.
    let before = std::time::UNIX_EPOCH - std::time::Duration::from_millis(86_400_500);
    let file = std::fs::File::create(app.join("old")).unwrap();
    file.set_modified(before).unwrap();
    drop(file);
    let (_engine, rx) = start(
        r#"
import { stat } from "fs/promises";
(async () => {
  const info = await stat("old");
  const ok = info.mtimeMs === -86400500 && info.mtime.getTime() === -86400500;
  report(ok ? "ok" : `bad ${info.mtimeMs} ${info.mtime.getTime()}`);
})().catch((e) => report(String(e)));
"#,
        DATA_GRANT,
        Some(root.clone()),
        Default::default(),
    );
    assert_eq!(shown(&rx, "done"), "done ok");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn read_and_write_limits_match_the_reference() {
    let (root, app) = support_dir("limits");
    let big = std::fs::File::create(app.join("over-read-limit")).unwrap();
    big.set_len(64 * 1024 * 1024 + 1).unwrap();
    let allowed = std::fs::File::create(app.join("above-native-text-limit")).unwrap();
    allowed.set_len(16 * 1024 * 1024 + 1).unwrap();
    let (_engine, rx) = start(
        r#"
import fs from "fs/promises";
(async () => {
  let read = false;
  try { await fs.readFile("over-read-limit"); } catch (e) { read = e.constructor === Error && e.message.includes("67108864"); }
  const refused = (p) => p.then(() => "written", (e) => `${e.constructor.name}:${e.code}`);
  let write = await refused(fs.writeFile("not-created", "x".repeat(8 * 1024 * 1024 + 1))) === "RangeError:ERR_OUT_OF_RANGE";
  // A buffer past the limit is refused by its length, before it is copied.
  write = write && await refused(fs.writeFile("not-created", new Uint8Array(64 * 1024 * 1024))) === "RangeError:ERR_OUT_OF_RANGE";
  const bytes = await fs.readFile("above-native-text-limit");
  report(read && write && Object.getPrototypeOf(bytes) === Uint8Array.prototype && bytes.length === 16 * 1024 * 1024 + 1 ? "ok" : "bad");
})().catch((e) => report(String(e)));
"#,
        DATA_GRANT,
        Some(root.clone()),
        Default::default(),
    );
    assert_eq!(shown(&rx, "done"), "done ok");
    assert!(!app.join("not-created").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn data_in_flight_is_bounded_per_vm() {
    let (root, app) = support_dir("in-flight");
    for name in ["first", "second"] {
        let file = std::fs::File::create(app.join(name)).unwrap();
        file.set_len(40 * 1024 * 1024).unwrap();
    }
    let (_engine, rx) = start(
        r#"
import fs from "fs/promises";
(async () => {
  // Writes hold their data from the call; nothing settles within one turn.
  const data = "x".repeat(8 * 1024 * 1024);
  const writes = [];
  for (let i = 0; i < 9; i++) writes.push(fs.writeFile("w" + i, data));
  const settled = await Promise.allSettled(writes);
  const written = settled.filter((r) => r.status === "fulfilled").length;
  const refused = settled.length === 9 && settled[8].status === "rejected"
    && settled[8].reason.code === "ERR_NSH_QUOTA_EXCEEDED";
  // Both reads are under way at once: the second does not fit.
  const reads = (await Promise.allSettled([fs.readFile("first"), fs.readFile("second")]))
    .map((r) => r.status === "fulfilled" ? r.value.length : r.reason.code);
  const one = reads.includes(40 * 1024 * 1024) && reads.includes("ERR_NSH_QUOTA_EXCEEDED");
  // Settled data returns to the budget.
  const again = (await fs.readFile("second")).length === 40 * 1024 * 1024;
  report(`${written} ${refused} ${one} ${again}`);
})().catch((e) => report(String(e)));
"#,
        DATA_GRANT,
        Some(root.clone()),
        Default::default(),
    );
    assert_eq!(shown(&rx, "done"), "done 8 true true true");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn explicit_absolute_roots_work_without_an_app_data_directory() {
    let (_engine, rx) = start(
        r#"
import fs from "fs/promises";
fs.readdir("/home").then(() => report("listed"), (e) => report(`${e.code} ${e.permission} ${e.resource}`));
"#,
        "{}",
        None,
        Default::default(),
    );
    assert_eq!(shown(&rx, "done"), "done ERR_ACCESS_DENIED fs /home");
    let dir = scratch("absolute").canonicalize().unwrap();
    let file = serde_json::to_string(&dir.join("plain")).unwrap();
    let grant = serde_json::json!({"fs": {"read": [dir], "write": [dir]}}).to_string();
    let (_engine, rx) = start(
        &format!(
            r#"
import fs from "fs/promises";
(async () => {{
  await fs.writeFile({file}, "plain");
  report(await fs.readFile({file}, "utf8"));
}})().catch((e) => report(String(e)));
"#
        ),
        &grant,
        None,
        Default::default(),
    );
    assert_eq!(shown(&rx, "done"), "done plain");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn trusted_plugin_home_and_relative_roots_are_resolved_by_host_anchors() {
    let (root, app) = support_dir("anchors");
    let (plugin, home) = (root.join("plugin"), root.join("home"));
    for path in [
        plugin.join("resources"),
        plugin.join("relative"),
        home.join("exports"),
    ] {
        std::fs::create_dir_all(path).unwrap();
    }
    let (plugin, home) = (plugin.canonicalize().unwrap(), home.canonicalize().unwrap());
    let mut anchors = nsh_core::access::TrustedPaths::default();
    anchors.plugin_dir = Some(plugin.clone());
    anchors.home_dir = Some(home.clone());
    let grant = r#"{"fs":{"read":["${pluginDir}/resources","relative","${homeDir}/exports"],"write":["${pluginDir}/resources","relative","${homeDir}/exports"]}}"#;
    let relative = serde_json::to_string(&plugin.join("relative/second.txt")).unwrap();
    let (_engine, rx) = start(
        &format!(
            r#"
import fs from "fs/promises";
(async () => {{
  await fs.writeFile("first.txt", "first");
  await fs.writeFile({relative}, "second");
  await fs.writeFile("${{homeDir}}/exports/home.txt", "home");
  await fs.writeFile("${{pluginDir}}/resources/native.txt", "native");
  const back = await fs.readFile("${{pluginDir}}/resources/native.txt", "utf8");
  report((await fs.readFile("first.txt", "utf8")) === "first" && (await fs.readFile({relative}, "utf8")) === "second" && back === "native" ? "ok" : "bad");
}})().catch((e) => report(String(e)));
"#
        ),
        grant,
        Some(root.clone()),
        anchors,
    );
    assert_eq!(shown(&rx, "done"), "done ok");
    assert_eq!(
        std::fs::read_to_string(home.join("exports/home.txt")).unwrap(),
        "home"
    );
    assert!(app.exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn named_and_default_exports_enforce_grants() {
    let (root, app) = support_dir("denied");
    let p = serde_json::to_string(&app.join("denied")).unwrap();
    let (_engine, rx) = start(
        &format!(
            r#"
import fs, {{ writeFile, readFile, exists }} from "fs/promises";
(async () => {{
  let rejected = 0;
  for (const operation of [() => fs.writeFile({p}, "x"), () => writeFile({p}, "x"), () => fs.readFile({p}), () => readFile({p}), () => exists({p})]) {{
    try {{ await operation(); }} catch (e) {{ if (e.code === "ERR_ACCESS_DENIED" && e.permission === "fs" && e.resource === {p}) rejected++; }}
  }}
  report(rejected === 5 ? "ok" : `bad ${{rejected}}`);
}})().catch((e) => report(String(e)));
"#
        ),
        "{}",
        Some(root.clone()),
        Default::default(),
    );
    assert_eq!(shown(&rx, "done"), "done ok");
    assert!(!app.join("denied").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_symlink_cannot_escape_its_root() {
    let (root, app) = support_dir("escape");
    let outside = root.join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("secret"), "untouched").unwrap();
    symlink(&outside, app.join("escape")).unwrap();
    let p = serde_json::to_string(&app.join("escape/secret")).unwrap();
    let (_engine, rx) = start(
        &format!(
            r#"
import fs, {{ readFile }} from "fs/promises";
(async () => {{
  let denied = 0;
  for (const op of [() => readFile({p}), () => fs.writeFile({p}, "changed"), () => fs.unlink({p}), () => fs.stat({p}), () => fs.readFile("escape/secret")]) {{
    try {{ await op(); }} catch {{ denied++; }}
  }}
  report(denied === 5 ? "ok" : `bad ${{denied}}`);
}})().catch((e) => report(String(e)));
"#
        ),
        DATA_GRANT,
        Some(root.clone()),
        Default::default(),
    );
    assert_eq!(shown(&rx, "done"), "done ok");
    assert_eq!(
        std::fs::read_to_string(outside.join("secret")).unwrap(),
        "untouched"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_fifo_is_refused_without_blocking() {
    let (root, app) = support_dir("fifo");
    let fifo = std::ffi::CString::new(app.join("pipe").to_str().unwrap()).unwrap();
    // SAFETY: a NUL-terminated path.
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    let (_engine, rx) = start(
        r#"
import fs from "fs/promises";
fs.readFile("pipe").then(() => report("read"), (e) => report(e.message));
"#,
        DATA_GRANT,
        Some(root.clone()),
        Default::default(),
    );
    assert_eq!(
        shown(&rx, "done"),
        "done cannot read `pipe`: not a regular file"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// `fs/promises` runs on a mobile surface as on the desktops: the same
/// `capabilities.fs` roots confine the calls (`access::native_files`).
#[test]
fn files_run_on_a_mobile_surface_under_the_same_roots() {
    let (root, _app) = support_dir("mobile");
    let dir = scratch("mobile-app");
    let entry = dir.join("App.tsx");
    std::fs::write(
        &entry,
        r#"import { mount, signal, Text } from "nsh";
import fs from "fs/promises";
const shown = signal("");
(async () => {
  await fs.writeFile("x", "mobile");
  const inside = await fs.readFile("x", "utf8");
  const outside = await fs.readFile("/outside-every-root")
    .then(() => "none", (e) => `${e.code}:${e.permission}`);
  shown.set(`done ${inside}|${outside}`);
})().catch((e) => shown.set(`done threw ${e}`));
mount(() => <Text>{shown()}</Text>);
"#,
    )
    .unwrap();
    let bundled = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry,
        minify: false,
        split: false,
        ui_sets: Vec::new(),
        ..Default::default()
    })
    .unwrap();
    let bundle = Bundle::source(bundled.code)
        .with_app_id(Some(APP_ID))
        .with_capabilities_json(Some(DATA_GRANT))
        .unwrap();
    let (tx, rx) = crossbeam_channel::unbounded();
    let config = EngineConfig {
        app: nsh_engine::App::Js(bundle),
        viewport: Size::new(nsh_core::geometry::px(400.0), nsh_core::geometry::px(300.0)),
        trace: false,
        content_culling: false,
        network: None,
        websocket: None,
        refuse_connections: None,
        filesystem: None,
        assets: None,
        chunk_loader: None,
        environment: Environment {
            os: Os::Ios,
            ..Default::default()
        },
        header_heights: (nsh_core::Points(44.0), nsh_core::Points(96.0)),
        limits: nsh_engine::Limits::default(),
        ui_sets: Vec::new(),
        runtime: None,
        support_dir: Some(root.clone()),
        cache: nsh_engine::CacheOptions::off(),
        storage: None,
        clock: Default::default(),
        context: Default::default(),
        pinned: Default::default(),
        clipboard: None,
        host: Default::default(),
        picker: None,
        audio: None,
        windows: None,
        login_item: None,
        data_dir: None,
    };
    let _engine = Engine::start(config, || ApproxTextEngine, ChannelSink(tx)).unwrap();
    assert_eq!(shown(&rx, "done"), "done mobile|ERR_ACCESS_DENIED:fs");
    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn failures_carry_node_s_codes() {
    let (root, app) = support_dir("codes");
    std::fs::create_dir_all(app.join("full/inner")).unwrap();
    std::fs::write(app.join("invalid"), [0xff]).unwrap();
    symlink("loop", app.join("loop")).unwrap();
    let (_engine, rx) = start(
        r#"
import fs from "fs/promises";
const failure = (p) => p.then(() => "none", (e) => `${e.constructor.name}:${e.code}:${e.syscall}:${e.path}`);
(async () => {
  const denied = await fs.readFile("/outside-every-root")
    .then(() => "none", (e) => `${e.constructor.name}:${e.code}:${e.permission}:${e.resource}`);
  const codes = [
    denied,
    await failure(fs.stat("nowhere")),
    await failure(fs.readFile("nowhere")),
    await failure(fs.mkdir("full")),
    await failure(fs.rmdir("full")),
    await failure(fs.readFile("full")),
    await failure(fs.readdir("invalid")),
    await failure(fs.readFile("invalid", "utf8")),
    await failure(fs.stat("loop")),
  ];
  report(codes.join("|"));
})().catch((e) => report(String(e)));
"#,
        DATA_GRANT,
        Some(root.clone()),
        Default::default(),
    );
    assert_eq!(
        shown(&rx, "done"),
        "done Error:ERR_ACCESS_DENIED:fs:/outside-every-root\
         |Error:ENOENT:stat:nowhere\
         |Error:ENOENT:open:nowhere\
         |Error:EEXIST:mkdir:full\
         |Error:ENOTEMPTY:rmdir:full\
         |Error:EISDIR:open:full\
         |Error:ENOTDIR:scandir:invalid\
         |Error:EILSEQ:undefined:invalid\
         |Error:ELOOP:stat:loop"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_read_root_that_does_not_exist_yet_has_no_entries() {
    // A fresh install: the data root exists, the app's directory does not.
    let root = scratch("fresh");
    let (_engine, rx) = start(
        r#"
import fs from "fs/promises";
const code = (p) => p.then(() => "none", (e) => `${e.constructor.name}:${e.code}`);
(async () => {
  const before = [await fs.exists("notes.txt"), await code(fs.readFile("notes.txt", "utf8")), await code(fs.readdir("."))];
  await fs.writeFile("notes.txt", "kept");
  report([...before, await fs.readFile("notes.txt", "utf8")].join("|"));
})().catch((e) => report(String(e)));
"#,
        DATA_GRANT,
        Some(root.clone()),
        Default::default(),
    );
    assert_eq!(
        shown(&rx, "done"),
        "done false|Error:ENOENT|Error:ENOENT|kept"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(target_os = "linux")]
#[test]
fn a_file_longer_than_its_size_says_is_read_whole() {
    // `/proc` files say they are empty; the read holds more as it goes.
    let (_engine, rx) = start(
        r#"
import fs from "fs/promises";
(async () => {
  const size = (await fs.stat("status")).size;
  const text = await fs.readFile("status", "utf8");
  report(`${size} ${text.startsWith("Name:")} ${text.length > 100}`);
})().catch((e) => report(String(e)));
"#,
        r#"{"fs":{"read":["/proc/self"]}}"#,
        None,
        Default::default(),
    );
    assert_eq!(shown(&rx, "done"), "done 0 true true");
}

#[cfg(target_os = "linux")]
#[test]
fn a_root_under_a_directory_it_may_only_pass_through_opens() {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch("pass-through").canonicalize().unwrap();
    let inner = dir.join("locked/inner");
    std::fs::create_dir_all(&inner).unwrap();
    std::fs::write(inner.join("note.txt"), "through").unwrap();
    // Search permission only, as a home directory of 0711 gives others.
    std::fs::set_permissions(dir.join("locked"), std::fs::Permissions::from_mode(0o311)).unwrap();
    let file = serde_json::to_string(&inner.join("note.txt")).unwrap();
    let grant = serde_json::json!({ "fs": { "read": [inner] } }).to_string();
    let (_engine, rx) = start(
        &format!(
            r#"
import fs from "fs/promises";
fs.readFile({file}, "utf8").then(report, (e) => report(String(e)));
"#
        ),
        &grant,
        None,
        Default::default(),
    );
    let shown = shown(&rx, "done");
    std::fs::set_permissions(dir.join("locked"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(shown, "done through");
}

#[test]
fn a_root_named_through_a_link_is_reached_by_either_name() {
    // As `/var` and `/private/var` on macOS: the grant names the link.
    let dir = scratch("linked-root").canonicalize().unwrap();
    std::fs::create_dir(dir.join("real")).unwrap();
    std::fs::write(dir.join("real/note.txt"), "either").unwrap();
    symlink(dir.join("real"), dir.join("alias")).unwrap();
    let grant = serde_json::json!({ "fs": { "read": [dir.join("alias")] } }).to_string();
    let (by_link, by_target) = (
        serde_json::to_string(&dir.join("alias/note.txt")).unwrap(),
        serde_json::to_string(&dir.join("real/note.txt")).unwrap(),
    );
    let (_engine, rx) = start(
        &format!(
            r#"
import fs from "fs/promises";
(async () => {{
  report([await fs.readFile({by_link}, "utf8"), await fs.readFile({by_target}, "utf8")].join("|"));
}})().catch((e) => report(String(e)));
"#
        ),
        &grant,
        None,
        Default::default(),
    );
    assert_eq!(shown(&rx, "done"), "done either|either");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_directory_past_the_readdir_limit_is_refused_with_a_code() {
    let (root, app) = support_dir("many");
    std::fs::create_dir(app.join("many")).unwrap();
    for i in 0..10_001 {
        std::fs::write(app.join(format!("many/{i:05}")), "").unwrap();
    }
    std::fs::create_dir(app.join("some")).unwrap();
    for i in 0..3_000 {
        std::fs::write(app.join(format!("some/{i:05}-{}", "n".repeat(40))), "").unwrap();
    }
    let (_engine, rx) = start(
        r#"
import fs from "fs/promises";
(async () => {
  const many = await fs.readdir("many").then(() => "listed", (e) => `${e.constructor.name}:${e.code}`);
  // About 140 KB of names: listed in batches held ahead.
  const some = await fs.readdir("some");
  report(`${many} ${some.length} ${some[0].startsWith("00000-")}`);
})().catch((e) => report(String(e)));
"#,
        DATA_GRANT,
        Some(root.clone()),
        Default::default(),
    );
    assert_eq!(
        shown(&rx, "done"),
        "done RangeError:ERR_OUT_OF_RANGE 3000 true"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// The files the user pastes or drops are readable at their exact paths
/// once the app's handler gets them, whatever `capabilities.fs.read`
/// declares: not before, not on a drag that only entered, nothing beside
/// them, never written.
#[test]
fn pasted_and_dropped_files_are_readable_at_their_exact_paths() {
    let (root, _) = support_dir("user-files");
    let desk = scratch("desk").canonicalize().unwrap();
    std::fs::write(desk.join("pasted file.txt"), "pasted").unwrap();
    std::fs::write(desk.join("dropped.txt"), "dropped").unwrap();
    std::fs::write(desk.join("beside.txt"), "beside").unwrap();
    let pasted = desk.join("pasted file.txt");
    let dropped = desk.join("dropped.txt");
    let beside = desk.join("beside.txt");
    let (engine, rx) = start(
        &format!(
            r#"
import fs from "fs/promises";
import {{ View }} from "nsh";
import {{ Input }} from "nsh/base";
const read = (path) => fs.readFile(path, "utf8").then((t) => t, (e) => e.code);
const paths = {{ pasted: {pasted:?}, dropped: {dropped:?}, beside: {beside:?} }};
let step = 0;
const check = async () => {{
  step += 1;
  const write = await fs.writeFile(paths.pasted, "x").then(() => "wrote", (e) => e.code);
  report(`${{step}} ${{await read(paths.pasted)}} ${{await read(paths.dropped)}} ${{await read(paths.beside)}} ${{write}}`);
}};
mount(() => (
  <View>
    <Input onPaste={{check}} />
    <View onFileDragEnter={{check}} onFileDrop={{check}} />
    <Text>{{shown()}}</Text>
  </View>
));
check();
"#
        ),
        DATA_GRANT,
        Some(root.clone()),
        Default::default(),
    );
    // The input and the drop view, by the events they listen to.
    let input = std::cell::Cell::new(None);
    let drop_view = std::cell::Cell::new(None);
    let seen = |rx: &Receiver<MountBatch>, prefix: &str| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut last = String::new();
        while let Ok(batch) = rx.recv_deadline(deadline) {
            for item in &batch.items {
                match item {
                    MountItem::Events { id, events } if events.contains(EventKind::Paste) => {
                        input.set(Some(*id))
                    }
                    MountItem::Events { id, events } if events.contains(EventKind::FileDrop) => {
                        drop_view.set(Some(*id))
                    }
                    MountItem::Text { text, .. } => last = text.text.clone(),
                    _ => {}
                }
            }
            if last.starts_with(prefix) {
                break;
            }
        }
        last
    };
    let denied = "ERR_ACCESS_DENIED";
    let url =
        |path: &std::path::Path| nsh_core::platform::clipboard::file_url(path.to_str().unwrap());
    assert_eq!(
        seen(&rx, "done 1"),
        format!("done 1 {denied} {denied} {denied} {denied}")
    );
    let (input, drop_view) = (input.get().unwrap(), drop_view.get().unwrap());
    let control = engine.control();
    // A drag that only entered grants nothing.
    control.dispatch_event(
        drop_view,
        EventKind::FileDragEnter,
        EventPayload::FileDrop(vec![url(&dropped)]),
    );
    assert_eq!(
        seen(&rx, "done 2"),
        format!("done 2 {denied} {denied} {denied} {denied}")
    );
    let mut paste = PasteEvent::new("pasted file.txt");
    paste.uris = vec![url(&pasted)];
    control.dispatch_event(
        input,
        EventKind::Paste,
        EventPayload::Paste(Box::new(paste)),
    );
    assert_eq!(
        seen(&rx, "done 3"),
        format!("done 3 pasted {denied} {denied} {denied}")
    );
    control.dispatch_event(
        drop_view,
        EventKind::FileDrop,
        EventPayload::FileDrop(vec![url(&dropped)]),
    );
    assert_eq!(
        seen(&rx, "done 4"),
        format!("done 4 pasted dropped {denied} {denied}")
    );
    assert_eq!(std::fs::read_to_string(&pasted).unwrap(), "pasted");
    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_dir_all(desk);
}

/// A write through a symlink that points at a path in the root which does
/// not exist yet creates that path, whether the link is absolute or
/// relative; one pointing out of the root is still refused.
#[test]
fn a_write_through_a_dangling_link_creates_its_target_in_the_root() {
    let (root, app) = support_dir("dangling");
    let outside = root.join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::create_dir(app.join("real")).unwrap();
    symlink(app.join("real/made"), app.join("absolute")).unwrap();
    symlink("real/relative", app.join("relative")).unwrap();
    symlink(app.join("absolute"), app.join("chain")).unwrap();
    symlink(outside.join("made"), app.join("away")).unwrap();
    let (_engine, rx) = start(
        r#"
import fs from "fs/promises";
(async () => {
  await fs.writeFile("absolute", "a");
  await fs.writeFile("relative", "r");
  await fs.writeFile("chain", "c");
  const away = await fs.writeFile("away", "x").then(() => "written", (e) => e.code);
  report(away);
})().catch((e) => report(String(e)));
"#,
        DATA_GRANT,
        Some(root.clone()),
        Default::default(),
    );
    assert_eq!(shown(&rx, "done"), "done EACCES");
    assert_eq!(std::fs::read_to_string(app.join("real/made")).unwrap(), "c");
    assert_eq!(
        std::fs::read_to_string(app.join("real/relative")).unwrap(),
        "r"
    );
    assert!(
        app.join("absolute")
            .symlink_metadata()
            .unwrap()
            .is_symlink()
    );
    assert!(!outside.join("made").exists());
    let _ = std::fs::remove_dir_all(root);
}
