//! `nsh test --target ios`: the apps tests open run on the development host
//! in an iOS simulator. The host is installed once; each `open` builds the
//! entry, serves it in a dev server's test session of its own and launches
//! the host on it with a fresh data directory (the simulator shares this
//! Mac's network and files). The host's test agent takes the test's steps
//! with touches and keys UIKit takes as the system's
//! (`nsh-platform-ios`'s `agent.rs`); the host is terminated when the test
//! closes the app.
//!
//! When `--device` names a paired iPhone or iPad instead, the host is built
//! for `iphoneos`, signed for it and installed there with `devicectl`
//! ([`crate::ios_device`]); the device reaches the dev server over the
//! local network.

use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use nsh_dev::{
    DevServer,
    protocol::{TestStep, WS_PATH},
};
use nsh_testing::{Host, HostOptions, StartHost};

use crate::{headless::Simulator, run::BUNDLE_ID};

/// How long the simulator may take to launch the host: `simctl` waits for it
/// without a limit, and one that just started on a busy Mac takes long.
const LAUNCH: Duration = Duration::from_secs(180);

/// How long the launched host may take to connect.
const CONNECT: Duration = Duration::from_secs(90);

/// One installation serves the suite: take only its Composer icon, never
/// a test app's bundle ID, entitlements or signing identity.
fn host_config(work: &Path) -> anyhow::Result<crate::package::AppConfig> {
    let entry = nsh_bundler::app_dir::app_dir(work).join("nsh.json");
    let project = crate::package::read_config_or_default_on_parse_error(&entry)?;
    let mut config = crate::package::AppConfig::default();
    if project
        .icon(crate::package::PackageTarget::Ios)
        .is_some_and(crate::package::is_composer_icon)
    {
        config.icon = project.icon;
    }
    Ok(config)
}

/// Starts the apps tests open in a simulator (`device`, by name or UDID;
/// else a booted one, else the newest iPhone, booted first), installing the
/// development host there; `fps` has it log its performance monitor's
/// readings. `headless`: in one of NSH's own nothing shows
/// ([`Simulator::headless`]).
pub(crate) fn starter(
    work: &Path,
    fps: bool,
    device: Option<&str>,
    headless: bool,
    release: bool,
) -> anyhow::Result<StartHost> {
    let config = host_config(work)?;
    // A paired iPhone or iPad `--device` names, rather than a simulator.
    if let Some(wanted) = device
        && !crate::run::is_simulator(wanted)?
        && let Some(device) = crate::ios_device::paired(wanted)?
    {
        if headless {
            anyhow::bail!(
                "--headless needs a simulator: {} shows the apps on its screen",
                device.name
            );
        }
        return device_starter(work, fps, device, release, &config);
    }
    crate::ios_device::warn_unused_signing();
    let host = crate::runtime::test_host(crate::runtime::Platform::IphoneSimulator)?;
    let simulator = Arc::new(if headless {
        Simulator::headless(device)?
    } else {
        // Behind the app the user types in: the touches and keys go to the
        // app in the simulator directly.
        Simulator::shown(crate::run::simulator(
            device,
            crate::run::SimulatorWindow::Behind,
        )?)
    });
    // Runs at the same time build and install one host.
    let _lock = crate::rust_app::lock_file(&work.join("ios.lock"))?;
    let app = crate::run::package_ios(&work.join("ios"), &host, &config)?;
    let step = crate::ui::Step::start("installing the development host in the simulator");
    simulator.install(&app, BUNDLE_ID)?;
    step.finish();
    Ok(Arc::new(move |entry: &Path, options: &HostOptions| {
        start(&simulator, entry, options, fps, release).map(|h| Box::new(h) as Box<dyn Host>)
    }))
}

/// The development host running one app for a test.
struct SimulatorHost {
    server: DevServer,
    simulator: Arc<Simulator>,
    /// The app's data directory, fresh for it and removed after it: as it
    /// drops, once `drop` has terminated the host.
    #[expect(dead_code, reason = "kept for its Drop guard")]
    data: crate::test_host::DataDir,
    /// The simulator's appearance before the test changed it, to restore.
    appearance: std::sync::Mutex<Option<String>>,
}

impl Host for SimulatorHost {
    fn step(&self, step: TestStep, timeout: Duration) -> Result<serde_json::Value, String> {
        match step {
            // The system's appearance is the simulator's: switched as its
            // settings switch it, then the app's answer waited for.
            TestStep::SetColorScheme { dark } => {
                let wanted = if dark { "dark" } else { "light" };
                let now = appearance(&self.simulator)?;
                if now == wanted {
                    return Ok(serde_json::Value::Null);
                }
                self.appearance
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_or_insert(now);
                self.simulator
                    .simctl(&["ui", &self.simulator.udid, "appearance", wanted])
                    .map_err(|e| format!("cannot switch the simulator's appearance: {e:#}"))?;
                self.server
                    .step(TestStep::NextChange { timeout_ms: 2000 }, timeout)
            }
            step => self.server.step(step, timeout),
        }
    }
}

impl Drop for SimulatorHost {
    fn drop(&mut self) {
        let (simulator, udid) = (&self.simulator, &self.simulator.udid);
        let _ = simulator.simctl(&["terminate", udid, BUNDLE_ID]);
        if let Some(before) = self
            .appearance
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = simulator.simctl(&["ui", udid, "appearance", &before]);
        }
    }
}

/// The simulator's appearance: `light` or `dark`.
fn appearance(simulator: &Simulator) -> Result<String, String> {
    simulator
        .simctl(&["ui", &simulator.udid, "appearance"])
        .map(|s| s.trim().to_owned())
        .map_err(|e| format!("cannot read the simulator's appearance: {e:#}"))
}

/// Builds `entry`, serves it in a test session and launches the host on it.
fn start(
    simulator: &Arc<Simulator>,
    entry: &Path,
    options: &HostOptions,
    fps: bool,
    release: bool,
) -> Result<SimulatorHost, String> {
    let server = crate::test_host::serve(entry, options, release, crate::run::Target::Ios)?;
    let url = format!("ws://{}{WS_PATH}", server.local_addr());
    let data = crate::test_host::fresh_data_dir()?;
    let data_arg = data.path().to_string_lossy().into_owned();
    let mut launch = vec![
        "launch".to_owned(),
        "--terminate-running-process".to_owned(),
        simulator.udid.clone(),
        BUNDLE_ID.to_owned(),
        "--dev-server".to_owned(),
        url,
        "--data-dir".to_owned(),
        data_arg,
    ];
    if fps {
        launch.push("--fps".to_owned());
    }
    let config = crate::package::read_config(entry).map_err(|e| format!("{e:#}"))?;
    let (launched, answer) = std::sync::mpsc::channel();
    std::thread::spawn({
        let simulator = simulator.clone();
        move || {
            let launch: Vec<&str> = launch.iter().map(String::as_str).collect();
            let result = simulator.simctl_with_env(&launch, &crate::run::simctl_app_env(&config));
            // Nobody waits any more after `LAUNCH`.
            let _ = launched.send(result);
        }
    });
    answer
        .recv_timeout(LAUNCH)
        .map_err(|_| {
            format!(
                "the simulator did not launch the development host in {} s",
                LAUNCH.as_secs()
            )
        })?
        .map_err(|e| format!("cannot launch the development host: {e:#}"))?;
    let deadline = Instant::now() + CONNECT;
    while !server.has_tester() {
        if Instant::now() >= deadline {
            let _ = simulator.simctl(&["terminate", &simulator.udid, BUNDLE_ID]);
            return Err(format!(
                "the development host did not connect in {} s",
                CONNECT.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(SimulatorHost {
        server,
        simulator: simulator.clone(),
        data,
        appearance: std::sync::Mutex::new(None),
    })
}

/// Starts the apps tests open on a paired iPhone or iPad
/// ([`crate::ios_device`]): the development host built for `iphoneos`,
/// signed for the device and installed once, then launched for each app on
/// a dev server listening on the local network, which the device reaches.
fn device_starter(
    work: &Path,
    fps: bool,
    device: crate::ios_device::Device,
    release: bool,
    config: &crate::package::AppConfig,
) -> anyhow::Result<StartHost> {
    let host = crate::runtime::test_host(crate::runtime::Platform::IphoneOs)?;
    let (app, id) = crate::ios_device::package(&work.join("ios"), &host, config)?;
    let step = crate::ui::Step::start(format!(
        "installing the development host on {}",
        device.name
    ));
    device.install(&app)?;
    step.finish();
    let device = Arc::new(device);
    Ok(Arc::new(move |entry: &Path, options: &HostOptions| {
        start_on_device(&device, &id, entry, options, fps, release)
            .map(|h| Box::new(h) as Box<dyn Host>)
    }))
}

/// The development host running one app for a test on a device.
struct DeviceHost {
    server: DevServer,
    device: Arc<crate::ios_device::Device>,
    pid: Option<u64>,
}

impl Host for DeviceHost {
    fn step(&self, step: TestStep, timeout: Duration) -> Result<serde_json::Value, String> {
        match step {
            // The simulator's appearance is switched with simctl; a
            // device's only in its Settings.
            TestStep::SetColorScheme { .. } => Err(format!(
                "setColorScheme needs a simulator: {}'s appearance is switched only in its Settings",
                self.device.name
            )),
            step => self.server.step(step, timeout),
        }
    }
}

impl Drop for DeviceHost {
    fn drop(&mut self) {
        if let Some(pid) = self.pid {
            self.device.terminate(pid);
        }
    }
}

/// [`start`] on a device: the dev server listens on the local network, and
/// the app's data directory is a fresh one in the host's own temporary
/// directory (a relative `--data-dir`), which iOS clears.
fn start_on_device(
    device: &Arc<crate::ios_device::Device>,
    id: &str,
    entry: &Path,
    options: &HostOptions,
    fps: bool,
    release: bool,
) -> Result<DeviceHost, String> {
    let server = crate::test_host::serve_on(
        "0.0.0.0:0".parse().expect("an address"),
        entry,
        options,
        release,
        crate::run::Target::Ios,
    )?;
    let url = crate::ios_device::dev_server_url(device, &server).map_err(|e| format!("{e:#}"))?;
    let data = format!(
        "nsh-test-{}-{}",
        std::process::id(),
        NEXT_APP.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let mut args = vec![
        "--dev-server".to_owned(),
        url,
        "--data-dir".to_owned(),
        data,
    ];
    if fps {
        args.push("--fps".to_owned());
    }
    let config = crate::package::read_config(entry).map_err(|e| format!("{e:#}"))?;
    let pid = device
        .launch(id, &args, &config)
        .map_err(|e| format!("cannot launch the development host: {e:#}"))?;
    let host = DeviceHost {
        server,
        device: device.clone(),
        pid,
    };
    let deadline = Instant::now() + CONNECT;
    while !host.server.has_tester() {
        if Instant::now() >= deadline {
            return Err(format!(
                "the development host did not connect in {} s: is {} on this Mac's network, and may the host use the local network (Settings › Privacy & Security › Local Network)?",
                CONNECT.as_secs(),
                device.name
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(host)
}

/// The apps started on a device so far: each gets a data directory of its own.
static NEXT_APP: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use std::fs;

    #[test]
    #[ignore = "requires Xcode 26 or later"]
    fn composer_layers_refresh_the_shared_host_without_changing_its_identity() {
        let dir = std::env::temp_dir().join(format!("nsh-ios-composer-{}", std::process::id()));
        let work = dir.join(".nsh/test");
        let doc = dir.join("Notes.icon");
        fs::create_dir_all(doc.join("Assets")).unwrap();
        fs::write(
            dir.join("nsh.json"),
            r#"{"id":"com.example.notes","icon":{"ios":"Notes.icon"}}"#,
        )
        .unwrap();
        fs::write(
            doc.join("icon.json"),
            r#"{
                "fill":{"solid":"srgb:0.2,0.5,0.9,1"},
                "groups":[{"layers":[{"image-name":"dot.svg"}]}],
                "supported-platforms":{"squares":["iOS"]}
            }"#,
        )
        .unwrap();
        let layer = doc.join("Assets/dot.svg");
        let draw = |color: &str| {
            let svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
                <circle cx="50" cy="50" r="35" fill="{color}"/>
            </svg>"#
            );
            fs::write(&layer, svg).unwrap();
        };
        draw("red");
        let host = dir.join("host");
        fs::write(&host, "host").unwrap();
        let config = super::host_config(&work).unwrap();
        assert!(config.id.is_none());
        let signs = std::cell::Cell::new(0);
        let package = || {
            crate::run::package_ios_with(
                &work,
                "ios",
                &host,
                &config,
                super::BUNDLE_ID,
                &Default::default(),
                false,
                &Default::default(),
                &[],
                |app, _, _| {
                    signs.set(signs.get() + 1);
                    fs::create_dir_all(app.join("_CodeSignature"))?;
                    Ok(())
                },
            )
            .unwrap()
        };
        let app = package();
        let catalog = app.join("Assets.car");
        let png = app.join("AppIcon60x60@2x.png");
        assert!(catalog.is_file() && png.is_file());
        let red = fs::read(&png).unwrap();
        package();
        assert_eq!(signs.get(), 1);
        draw("blue");
        package();
        assert_eq!(signs.get(), 2);
        assert_ne!(red, fs::read(&png).unwrap());
        fs::remove_dir_all(&doc).unwrap();
        package();
        assert_eq!(signs.get(), 3);
        assert!(!catalog.exists() && !png.exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
