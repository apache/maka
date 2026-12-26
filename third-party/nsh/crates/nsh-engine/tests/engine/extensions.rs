//! Extension packages run beside the app's code (`docs/dev/extensions.md`):
//! activated through `nsh/extensions`, each failing its own trial, never
//! the app's.

use std::{
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

use nsh_core::{ApproxTextEngine, MountBatch, Size, geometry::px};
use nsh_engine::{
    AppError, Bundle, BundleCode, Engine, EngineConfig, LaunchedExtension, MountSink, Trial,
};

struct ReportSink(Mutex<mpsc::Sender<AppError>>);

impl MountSink for ReportSink {
    fn submit(&self, _batch: MountBatch) {}

    fn report(&self, error: &AppError) {
        let _ = self.0.lock().unwrap().send(error.clone());
    }
}

/// A [`ReportSink`] that also records the directories a platform reading
/// assets itself is given.
struct AssetsSink(ReportSink, Arc<Mutex<Vec<Vec<std::path::PathBuf>>>>);

impl MountSink for AssetsSink {
    fn submit(&self, _batch: MountBatch) {}

    fn report(&self, error: &AppError) {
        self.0.report(error);
    }

    fn installed_extension_assets(&self, dirs: &[std::path::PathBuf]) {
        self.1.lock().unwrap().push(dirs.to_vec());
    }
}

/// A trial that records what it was told.
#[derive(Debug, Default)]
struct Recorded(Mutex<Vec<String>>);

impl Trial for Recorded {
    fn healthy(&self) {
        self.0.lock().unwrap().push("healthy".into());
    }

    fn failed(&self, error: &AppError) {
        self.0
            .lock()
            .unwrap()
            .push(format!("failed: {}", error.message));
    }
}

impl Recorded {
    fn told(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

fn extension(id: &str, code: &str, trial: &Arc<Recorded>) -> LaunchedExtension {
    let mut extension = LaunchedExtension::default();
    extension.id = id.to_owned();
    extension.version = "1.0.0".to_owned();
    extension.build = 2;
    extension.api = nsh_engine::package::ApiVersion::new(1, 2);
    extension.code = BundleCode::Source(code.to_owned());
    extension.trial = Some(trial.clone() as Arc<dyn Trial>);
    extension
}

fn config(bundle: Bundle) -> EngineConfig {
    EngineConfig {
        app: nsh_engine::App::Js(bundle),
        viewport: Size::new(px(100.0), px(100.0)),
        trace: false,
        content_culling: false,
        network: None,
        websocket: None,
        refuse_connections: None,
        filesystem: None,
        assets: None,
        chunk_loader: None,
        environment: Default::default(),
        header_heights: (nsh_core::Points(44.0), nsh_core::Points(96.0)),
        limits: nsh_engine::Limits::default(),
        ui_sets: Vec::new(),
        runtime: None,
        support_dir: None,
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
    }
}

#[test]
fn a_failing_extension_fails_its_own_trial_only() {
    let (app, good, bad, late) = (
        Arc::new(Recorded::default()),
        Arc::new(Recorded::default()),
        Arc::new(Recorded::default()),
        Arc::new(Recorded::default()),
    );
    let code = r#"
        import { Extensions } from "nsh/extensions";
        const api = { tools: [] };
        Extensions.activate(api).then((results) => {
          const states = Extensions.list().map((e) => `${e.id}:${e.state}`).join(",");
          const outcome = results.map((r) => `${r.id}:${r.ok}`).join(",");
          setTimeout(() => { throw new Error(`report ${outcome} ${states} ${api.tools.join()}`); }, 0);
        });
    "#;
    let mut bundle = Bundle::source(code.to_owned()).with_extensions(vec![
        extension(
            "com.example.bad",
            "export default function () { throw new Error('no api'); }",
            &bad,
        ),
        extension(
            "com.example.good",
            "export default function (api) { api.tools.push('report'); }",
            &good,
        ),
        extension(
            "com.example.late",
            "export default function () { setTimeout(function later() { throw new Error('later'); }, 0); }",
            &late,
        ),
    ]);
    bundle.trial = Some(app.clone() as Arc<dyn Trial>);
    let (tx, rx) = mpsc::channel();
    let engine = Engine::start(
        config(bundle),
        || ApproxTextEngine,
        ReportSink(Mutex::new(tx)),
    )
    .unwrap();
    let mut errors = Vec::new();
    while let Ok(error) = rx.recv_timeout(Duration::from_millis(1500)) {
        errors.push(error);
    }
    drop(engine);
    let of = |id: Option<&str>| {
        errors
            .iter()
            .filter(|e| e.extension.as_deref() == id)
            .map(|e| e.message.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(of(Some("com.example.bad")), ["Error: no api"]);
    assert_eq!(of(Some("com.example.late")), ["Error: later"]);
    assert_eq!(
        of(None),
        [
            "Error: report com.example.bad:false,com.example.good:true,com.example.late:true \
          com.example.bad:failed,com.example.good:trial,com.example.late:trial report"
        ]
    );
    assert_eq!(bad.told(), ["failed: Error: no api"]);
    assert_eq!(late.told(), ["failed: Error: later"]);
    // The app and the good extension were told nothing bad: the engine
    // stopped (healthy is the launcher's composite trial's to spread).
    assert!(
        good.told().iter().all(|t| t == "healthy"),
        "{:?}",
        good.told()
    );
    assert!(
        app.told().iter().all(|t| t == "healthy"),
        "{:?}",
        app.told()
    );
}

#[test]
fn runtime_hot_install_upgrade_assets_and_uninstall_without_restart() {
    use nsh_engine::package::{ApiVersion, Contents, Extension, SecretKey, build, certify};

    const APP_ID: &str = "com.example.hotapp";
    const EXT_ID: &str = "com.example.hotapp.tools";

    let root = SecretKey::generate().unwrap();
    let release = SecretKey::generate().unwrap();
    let cert = certify(
        &root,
        &release.public(),
        &["com.example.hotapp.*".into()],
        0,
        u64::MAX,
    );
    let make_pkg = |id: &str, build_num: u64, source: &str, asset_text: &str| {
        let contents = Contents::new(
            nsh_engine::package::App {
                id: id.into(),
                name: "Tools".into(),
                version: format!("1.0.{build_num}"),
                build: build_num,
            },
            source,
        )
        .extension(Extension::new(APP_ID, ApiVersion::new(1, 2)))
        .asset("hello.txt", asset_text.as_bytes().to_vec());
        build(&contents, &release, &cert).unwrap()
    };

    let v1_bytes = make_pkg(
        EXT_ID,
        1,
        r#"
        export default async function activate(api) {
          const text = await (await fetch("asset:/ext/com.example.hotapp.tools/hello.txt")).text();
          api.events.push(`v1:up:${text}`);
          return () => api.events.push("v1:down");
        }
        "#,
        "asset-v1",
    );
    let v2_bytes = make_pkg(
        EXT_ID,
        2,
        r#"
        export default async function activate(api) {
          const text = await (await fetch("asset:/ext/com.example.hotapp.tools/hello.txt")).text();
          api.events.push(`v2:up:${text}`);
          return async () => {
            await null;
            api.events.push("v2:down");
          };
        }
        "#,
        "asset-v2",
    );
    let mut tampered_v3 = make_pkg(EXT_ID, 3, "export default function () {}", "tampered");
    let mid = tampered_v3.len() / 2;
    tampered_v3[mid] ^= 1;

    let v3_bytes = make_pkg(
        EXT_ID,
        3,
        r#"
        export default function activate(api) {
          api.events.push("v3:up");
        }
        "#,
        "asset-v3",
    );

    let data_dir = std::env::temp_dir().join(format!("nsh-hot-ext-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data_dir);
    std::fs::create_dir_all(&data_dir).unwrap();

    let updater_config = serde_json::json!({
        "id": APP_ID,
        "version": "1.0.0",
        "github": "o/r",
        "build": 1,
        "extensions": {
            "api": "1.4",
            "roots": [root.public().to_base64()]
        }
    })
    .to_string();

    let js_array = |bytes: &[u8]| -> String {
        let nums: Vec<String> = bytes.iter().map(|b| b.to_string()).collect();
        format!("new Uint8Array([{}])", nums.join(","))
    };

    // Stage v3 into `next.nshpkg` (as `downloadExtension` writes) after uninstall
    // isn't possible from JS without `nsh/updater`, so pre-stage v3 under a second
    // extension id `com.example.hotapp.staged` to exercise staged activation too.
    const STAGED_ID: &str = "com.example.hotapp.staged";
    let staged_contents = Contents::new(
        nsh_engine::package::App {
            id: STAGED_ID.into(),
            name: "Staged".into(),
            version: "1.0.0".into(),
            build: 1,
        },
        r#"
        export default function activate(api) {
          api.events.push("staged:up");
        }
        "#,
    )
    .extension(Extension::new(APP_ID, ApiVersion::new(1, 0)));
    let staged_bytes = build(&staged_contents, &release, &cert).unwrap();
    let staged_dir = data_dir.join("updates/extensions").join(STAGED_ID);
    std::fs::create_dir_all(&staged_dir).unwrap();
    std::fs::write(staged_dir.join("next.nshpkg"), &staged_bytes).unwrap();

    let app_code = format!(
        r#"
        import {{ Extensions }} from "nsh/extensions";
        const v1 = {v1};
        const v2 = {v2};
        const tampered = {tampered};
        const v3 = {v3};
        const api = {{ events: [] }};
        (async () => {{
          const boot = await Extensions.activate(api);
          const r1 = await Extensions.install(v1);
          const list1 = Extensions.list().map((e) => `${{e.id}}@${{e.build}}:${{e.state}}`).join(",");
          const r2 = await Extensions.install(v2);
          const list2 = Extensions.list().map((e) => `${{e.id}}@${{e.build}}:${{e.state}}`).join(",");
          let tamperedRejected = false;
          try {{
            await Extensions.install(tampered);
          }} catch (e) {{
            tamperedRejected = true;
          }}
          let downgradeRejected = false;
          try {{
            await Extensions.install(v1);
          }} catch (e) {{
            downgradeRejected = true;
          }}
          const removed1 = await Extensions.uninstall("{EXT_ID}");
          const removed2 = await Extensions.uninstall("{EXT_ID}");
          const listAfterUninstall = Extensions.list().length;
          // Activate a package previously staged in `next.nshpkg` without restart.
          const rStaged = await Extensions.install("{STAGED_ID}");
          // Reinstall v3 from raw bytes after uninstall.
          const r3 = await Extensions.install(v3);
          const list3 = Extensions.list().map((e) => `${{e.id}}@${{e.build}}:${{e.state}}`).join(",");
          const summary = JSON.stringify({{
            bootLen: boot.length,
            r1Ok: r1.ok,
            r1Id: r1.id,
            list1,
            r2Ok: r2.ok,
            list2,
            tamperedRejected,
            downgradeRejected,
            removed1Void: removed1 === undefined,
            removed2Void: removed2 === undefined,
            listAfterUninstall,
            rStagedOk: rStaged.ok,
            r3Ok: r3.ok,
            list3,
            events: api.events,
          }});
          setTimeout(() => {{ throw new Error(`DONE:${{summary}}`); }}, 0);
        }})().catch((e) => {{
          setTimeout(() => {{ throw new Error(`FAIL:${{e}}`); }}, 0);
        }});
        "#,
        v1 = js_array(&v1_bytes),
        v2 = js_array(&v2_bytes),
        tampered = js_array(&tampered_v3),
        v3 = js_array(&v3_bytes),
    );

    let mut bundle = Bundle::source(app_code).with_app_id(Some(APP_ID));
    bundle.updater_config = Some(Arc::from(updater_config.into_bytes()));
    let mut cfg = config(bundle);
    cfg.data_dir = Some(data_dir.clone());

    let (tx, rx) = mpsc::channel();
    let given = Arc::new(Mutex::new(Vec::new()));
    let sink = AssetsSink(ReportSink(Mutex::new(tx)), given.clone());
    let engine = Engine::start(cfg, || ApproxTextEngine, sink).unwrap();
    let mut done_json = None;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(err) => {
                if let Some(json) = err.message.strip_prefix("Error: DONE:") {
                    done_json = Some(json.to_owned());
                    break;
                }
                panic!("unexpected error: {} ({:?})", err.message, err.extension);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    // Clean shutdown promotes the active trials to current.nshpkg.
    drop(engine);

    let summary: serde_json::Value =
        serde_json::from_str(done_json.as_deref().expect("test completed")).unwrap();
    assert_eq!(summary["bootLen"], 0);
    assert_eq!(summary["r1Ok"], true);
    assert_eq!(summary["r1Id"], EXT_ID);
    assert_eq!(summary["list1"], format!("{EXT_ID}@1:trial"));
    assert_eq!(summary["r2Ok"], true);
    assert_eq!(summary["list2"], format!("{EXT_ID}@2:trial"));
    assert_eq!(summary["tamperedRejected"], true);
    assert_eq!(summary["downgradeRejected"], true);
    assert_eq!(summary["removed1Void"], true);
    assert_eq!(summary["removed2Void"], true);
    assert_eq!(summary["listAfterUninstall"], 0);
    assert_eq!(summary["rStagedOk"], true);
    assert_eq!(summary["r3Ok"], true);
    assert_eq!(
        summary["list3"],
        format!("{STAGED_ID}@1:trial,{EXT_ID}@3:trial")
    );
    assert_eq!(
        summary["events"],
        serde_json::json!([
            "v1:up:asset-v1",
            "v1:down",
            "v2:up:asset-v2",
            "v2:down",
            "staged:up",
            "v3:up"
        ])
    );

    // The platform heard of each change: v1, v2, neither once uninstalled, v3.
    let given = given.lock().unwrap();
    let counts: Vec<_> = given.iter().map(Vec::len).collect();
    assert_eq!(counts, [1, 1, 0, 1], "{given:?}");
    assert!(given[0] != given[1] && given[1] != given[3], "{given:?}");

    let ext_dir = data_dir.join("updates/extensions").join(EXT_ID);
    assert!(
        ext_dir.join("current.nshpkg").exists(),
        "clean shutdown promotes hot-installed v3 to current.nshpkg"
    );
    assert!(
        staged_dir.join("current.nshpkg").exists() && !staged_dir.join("next.nshpkg").exists(),
        "staged extension promoted to current.nshpkg and next.nshpkg consumed"
    );
    assert!(!ext_dir.join("trying.nshpkg").exists());
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[test]
fn runtime_hot_install_activation_failure_rolls_back_without_failing_app() {
    use nsh_engine::package::{ApiVersion, Contents, Extension, SecretKey, build, certify};

    const APP_ID: &str = "com.example.rollbackapp";
    const EXT_ID: &str = "com.example.rollbackapp.bad";

    let root = SecretKey::generate().unwrap();
    let release = SecretKey::generate().unwrap();
    let cert = certify(
        &root,
        &release.public(),
        &["com.example.rollbackapp.*".into()],
        0,
        u64::MAX,
    );
    let make_pkg = |build_num: u64, source: &str| {
        let contents = Contents::new(
            nsh_engine::package::App {
                id: EXT_ID.into(),
                name: "Bad".into(),
                version: format!("1.0.{build_num}"),
                build: build_num,
            },
            source,
        )
        .extension(Extension::new(APP_ID, ApiVersion::new(1, 0)))
        .asset("f.txt", format!("b{build_num}").into_bytes());
        build(&contents, &release, &cert).unwrap()
    };

    let bad_fresh = make_pkg(
        1,
        "export default function () { throw new Error('fresh-boom'); }",
    );
    let good_v1 = make_pkg(
        1,
        "export default function (api) { api.v1Runs = (api.v1Runs || 0) + 1; return () => { api.disposed = true; }; }",
    );
    let bad_v2 = make_pkg(
        2,
        "export default function () { throw new Error('upgrade-boom'); }",
    );

    let data_dir =
        std::env::temp_dir().join(format!("nsh-hot-ext-rollback-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data_dir);
    std::fs::create_dir_all(&data_dir).unwrap();

    let updater_config = serde_json::json!({
        "id": APP_ID,
        "version": "1.0.0",
        "github": "o/r",
        "build": 1,
        "extensions": {
            "api": "1.0",
            "roots": [root.public().to_base64()]
        }
    })
    .to_string();

    let js_array = |bytes: &[u8]| -> String {
        let nums: Vec<String> = bytes.iter().map(|b| b.to_string()).collect();
        format!("new Uint8Array([{}])", nums.join(","))
    };

    let app_code = format!(
        r#"
        import {{ Extensions }} from "nsh/extensions";
        const badFresh = {bad_fresh};
        const goodV1 = {good_v1};
        const badV2 = {bad_v2};
        const api = {{}};
        (async () => {{
          await Extensions.activate(api);
          const rBad1 = await Extensions.install(badFresh);
          const listAfterBad1 = Extensions.list().length;
          // Retry build 1 with a fixed package succeeds because failed trial was rolled back.
          const rGood1 = await Extensions.install(goodV1);
          const listAfterGood1 = Extensions.list().map((e) => `${{e.build}}:${{e.state}}`).join(",");
          const rBad2 = await Extensions.install(badV2);
          const listAfterBad2 = Extensions.list().map((e) => `${{e.build}}:${{e.state}}`).join(",");
          const v1AssetAfterBad2 = await (await fetch("asset:/ext/{EXT_ID}/f.txt")).text();
          const summary = JSON.stringify({{
            rBad1Ok: rBad1.ok,
            rBad1Id: rBad1.id,
            listAfterBad1,
            rGood1Ok: rGood1.ok,
            listAfterGood1,
            rBad2Ok: rBad2.ok,
            rBad2Id: rBad2.id,
            listAfterBad2,
            disposed: api.disposed === true,
            v1Runs: api.v1Runs,
            v1AssetAfterBad2,
          }});
          setTimeout(() => {{ throw new Error(`DONE:${{summary}}`); }}, 0);
        }})().catch((e) => {{
          setTimeout(() => {{ throw new Error(`FAIL:${{e}}`); }}, 0);
        }});
        "#,
        bad_fresh = js_array(&bad_fresh),
        good_v1 = js_array(&good_v1),
        bad_v2 = js_array(&bad_v2),
    );

    let app_trial = Arc::new(Recorded::default());
    let mut bundle = Bundle::source(app_code).with_app_id(Some(APP_ID));
    bundle.updater_config = Some(Arc::from(updater_config.into_bytes()));
    bundle.trial = Some(app_trial.clone() as Arc<dyn Trial>);
    let mut cfg = config(bundle);
    cfg.data_dir = Some(data_dir.clone());

    let (tx, rx) = mpsc::channel();
    let engine = Engine::start(cfg, || ApproxTextEngine, ReportSink(Mutex::new(tx))).unwrap();
    let mut ext_errors = Vec::new();
    let mut done_json = None;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(err) => {
                if let Some(json) = err.message.strip_prefix("Error: DONE:") {
                    done_json = Some(json.to_owned());
                    break;
                }
                if err.extension.as_deref() == Some(EXT_ID) {
                    ext_errors.push(err.message);
                } else {
                    panic!("unexpected app error: {}", err.message);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    drop(engine);

    let summary: serde_json::Value =
        serde_json::from_str(done_json.as_deref().expect("test completed")).unwrap();
    assert_eq!(summary["rBad1Ok"], false);
    assert_eq!(summary["rBad1Id"], EXT_ID);
    assert_eq!(summary["listAfterBad1"], 0);
    assert_eq!(summary["rGood1Ok"], true);
    assert_eq!(summary["listAfterGood1"], "1:trial");
    assert_eq!(summary["rBad2Ok"], false);
    assert_eq!(summary["rBad2Id"], EXT_ID);
    // Working v1 generation is preserved/restored cleanly after v2 fails.
    assert_eq!(summary["listAfterBad2"], "1:trial");
    assert_eq!(summary["disposed"], true);
    assert_eq!(summary["v1Runs"], 2);
    assert_eq!(summary["v1AssetAfterBad2"], "b1");
    assert_eq!(ext_errors, ["Error: fresh-boom", "Error: upgrade-boom"]);
    assert!(
        app_trial.told().iter().all(|t| t == "healthy"),
        "extension failures must never fail the app trial: {:?}",
        app_trial.told()
    );
    let ext_dir = data_dir.join("updates/extensions").join(EXT_ID);
    // Clean shutdown promoted the preserved v1 trial to current.nshpkg and left no trying-*.nshpkg.
    assert!(ext_dir.join("current.nshpkg").exists());
    for entry in std::fs::read_dir(&ext_dir).unwrap() {
        let name = entry.unwrap().file_name();
        assert!(
            !name.to_string_lossy().starts_with("trying-"),
            "no leftover trying file: {name:?}"
        );
    }
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[test]
fn runtime_hot_install_enforces_immutable_host_config_and_refuses_asset_fallback() {
    use nsh_engine::package::{
        ApiVersion, App as PkgApp, Contents, Extension as PkgExtension, SecretKey, build, certify,
    };

    const APP_ID: &str = "com.example.hostbind";
    const EXT_ID: &str = "com.example.hostbind.tools";

    struct FakeAssets(Vec<u8>);
    impl nsh_engine::Assets for FakeAssets {
        fn read(&self, uri: &str) -> Result<Vec<u8>, String> {
            if uri == "asset:/nsh-updater.json" {
                return Ok(self.0.clone());
            }
            Err(format!("missing: {uri}"))
        }
    }

    let root = SecretKey::generate().unwrap();
    let release = SecretKey::generate().unwrap();
    let cert = certify(
        &root,
        &release.public(),
        &["com.example.hostbind.*".into()],
        0,
        u64::MAX,
    );
    let contents = Contents::new(
        PkgApp {
            id: EXT_ID.into(),
            name: "Tools".into(),
            version: "1.0.0".into(),
            build: 1,
        },
        "export default function () {}".to_string(),
    )
    .extension(PkgExtension::new(APP_ID, ApiVersion::new(1, 0)));
    let pkg = build(&contents, &release, &cert).unwrap();
    let nums: Vec<String> = pkg.iter().map(|b| b.to_string()).collect();
    let pkg_js = format!("new Uint8Array([{}])", nums.join(","));

    let updater_config = serde_json::json!({
        "id": APP_ID,
        "version": "1.0.0",
        "github": "o/r",
        "build": 1,
        "extensions": { "api": "1.0", "roots": [root.public().to_base64()] }
    })
    .to_string();

    for (label, bundle_app_id, host_config, asset_config) in [
        (
            "asset-only-fallback-refused",
            APP_ID,
            None,
            Some(updater_config.as_bytes().to_vec()),
        ),
        (
            "mismatched-bundle-app-id-refused",
            "com.example.otherapp",
            Some(updater_config.as_bytes().to_vec()),
            None,
        ),
    ] {
        let data_dir =
            std::env::temp_dir().join(format!("nsh-hot-ext-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data_dir);
        std::fs::create_dir_all(&data_dir).unwrap();

        let app_code = format!(
            r#"
            import {{ Extensions }} from "nsh/extensions";
            const pkg = {pkg_js};
            (async () => {{
              await Extensions.activate({{}});
              let installCode = "";
              try {{
                await Extensions.install(pkg);
              }} catch (e) {{
                installCode = e.code || "";
              }}
              let uninstallCode = "";
              try {{
                await Extensions.uninstall("{EXT_ID}");
              }} catch (e) {{
                uninstallCode = e.code || "";
              }}
              setTimeout(() => {{
                throw new Error(`DONE:${{installCode}},${{uninstallCode}}`);
              }}, 0);
            }})();
            "#
        );

        let mut bundle = Bundle::source(app_code).with_app_id(Some(bundle_app_id));
        bundle.updater_config = host_config.map(Arc::from);
        let mut cfg = config(bundle);
        cfg.data_dir = Some(data_dir.clone());
        if let Some(bytes) = asset_config {
            cfg.assets = Some(Arc::new(FakeAssets(bytes)));
        }

        let (tx, rx) = mpsc::channel();
        let engine = Engine::start(cfg, || ApproxTextEngine, ReportSink(Mutex::new(tx))).unwrap();
        let mut done = None;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if let Ok(err) = rx.recv_timeout(Duration::from_millis(200))
                && let Some(val) = err.message.strip_prefix("Error: DONE:")
            {
                done = Some(val.to_owned());
                break;
            }
        }
        drop(engine);
        assert_eq!(
            done.as_deref(),
            Some("ERR_FEATURE_UNAVAILABLE_ON_PLATFORM,ERR_FEATURE_UNAVAILABLE_ON_PLATFORM"),
            "{label}: expected unavailable error codes"
        );
        let _ = std::fs::remove_dir_all(&data_dir);
    }
}

#[test]
fn runtime_hot_install_failed_trial_asset_refresh_and_uninstall() {
    use nsh_engine::package::{
        ApiVersion, App as PkgApp, Contents, Extension as PkgExtension, SecretKey, build, certify,
    };

    const APP_ID: &str = "com.example.trialcheck";
    const EXT_ID: &str = "com.example.trialcheck.mod";

    let root = SecretKey::generate().unwrap();
    let release = SecretKey::generate().unwrap();
    let cert = certify(
        &root,
        &release.public(),
        &["com.example.trialcheck.*".into()],
        0,
        u64::MAX,
    );
    let make_pkg = |build_num: u64, js: &str, txt: &str| {
        let contents = Contents::new(
            PkgApp {
                id: EXT_ID.into(),
                name: "Mod".into(),
                version: format!("1.0.{build_num}"),
                build: build_num,
            },
            js.to_string(),
        )
        .extension(PkgExtension::new(APP_ID, ApiVersion::new(1, 0)))
        .asset("hello.txt", txt.as_bytes().to_vec());
        build(&contents, &release, &cert).unwrap()
    };

    let v1 = make_pkg(1, "export default function () {}", "asset-v1");
    let v2 = make_pkg(2, "export default function () {}", "asset-v2");
    // Build 3 activates cleanly, then throws an uncaught async exception during its trial.
    let v3_late_crash = make_pkg(
        3,
        "export default function () { setTimeout(() => { throw new Error('late-trial-crash'); }, 5); }",
        "asset-v3",
    );

    let js_array = |bytes: &[u8]| -> String {
        let nums: Vec<String> = bytes.iter().map(|b| b.to_string()).collect();
        format!("new Uint8Array([{}])", nums.join(","))
    };

    let data_dir =
        std::env::temp_dir().join(format!("nsh-hot-ext-trialcheck-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data_dir);
    std::fs::create_dir_all(&data_dir).unwrap();

    let updater_config = serde_json::json!({
        "id": APP_ID,
        "version": "1.0.0",
        "github": "o/r",
        "build": 1,
        "extensions": { "api": "1.0", "roots": [root.public().to_base64()] }
    })
    .to_string();

    let app_code = format!(
        r#"
        import {{ Extensions }} from "nsh/extensions";
        const v1 = {v1};
        const v2 = {v2};
        const v3 = {v3};
        const readAsset = async () => {{
          try {{
            return await (await fetch("asset:/ext/{EXT_ID}/hello.txt")).text();
          }} catch (e) {{
            return "MISSING";
          }}
        }};
        (async () => {{
          await Extensions.activate({{}});
          await Extensions.install(v1);
          const a1 = await readAsset();
          await Extensions.install(v2);
          const a2 = await readAsset();
          await Extensions.uninstall("{EXT_ID}");
          const aAfterUninstall = await readAsset();
          await Extensions.install(v3);
          // Wait past the 5ms timer so the uncaught exception marks the trial failed.
          await new Promise((r) => setTimeout(r, 80));
          const summary = JSON.stringify({{ a1, a2, aAfterUninstall }});
          setTimeout(() => {{ throw new Error(`DONE:${{summary}}`); }}, 0);
        }})().catch((e) => {{
          setTimeout(() => {{ throw new Error(`FAIL:${{e}}`); }}, 0);
        }});
        "#,
        v1 = js_array(&v1),
        v2 = js_array(&v2),
        v3 = js_array(&v3_late_crash),
    );

    let mut bundle = Bundle::source(app_code).with_app_id(Some(APP_ID));
    bundle.updater_config = Some(Arc::from(updater_config.into_bytes()));
    let mut cfg = config(bundle);
    cfg.data_dir = Some(data_dir.clone());

    let (tx, rx) = mpsc::channel();
    let engine = Engine::start(cfg, || ApproxTextEngine, ReportSink(Mutex::new(tx))).unwrap();
    let mut done_json = None;
    let mut late_crash_attributed = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(err) => {
                if let Some(json) = err.message.strip_prefix("Error: DONE:") {
                    done_json = Some(json.to_owned());
                    break;
                }
                if err.extension.as_deref() == Some(EXT_ID)
                    && err.message.contains("late-trial-crash")
                {
                    late_crash_attributed = true;
                } else {
                    panic!("unexpected error: {} ({:?})", err.message, err.extension);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    // Clean shutdown must NOT promote v3 because its trial already failed!
    drop(engine);

    let summary: serde_json::Value =
        serde_json::from_str(done_json.as_deref().expect("test completed")).unwrap();
    assert_eq!(summary["a1"], "asset-v1");
    assert_eq!(summary["a2"], "asset-v2");
    assert_eq!(summary["aAfterUninstall"], "MISSING");
    assert!(
        late_crash_attributed,
        "late crash must be attributed to extension"
    );
    let ext_dir = data_dir.join("updates/extensions").join(EXT_ID);
    assert!(
        !ext_dir.join("current.nshpkg").exists(),
        "failed trial must never promote to current.nshpkg on shutdown"
    );
    let _ = std::fs::remove_dir_all(&data_dir);
}
