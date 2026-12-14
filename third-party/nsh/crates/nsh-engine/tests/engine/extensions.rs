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
