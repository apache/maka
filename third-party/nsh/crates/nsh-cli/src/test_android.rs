//! `nsh test --target android`: the apps tests open run on the development
//! host on an Android device or emulator (the one `--device` or
//! `ANDROID_SERIAL` names, else the first `adb devices` lists).
//! The host is built (for the device's ABI, as `nsh run`'s) and installed
//! once; each `open` builds the entry, serves it in a dev server's test
//! session and starts the host with its own data directory, empty when it
//! starts and kept when Android restores the activity after killing its
//! process. The test agent takes steps with `MotionEvent`s and `KeyEvent`s its
//! views get as a finger's and a keyboard's (`nsh-platform-android`'s
//! `agent.rs`, `TestAgent.java`); the host is stopped when the test closes
//! the app.

use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use nsh_dev::{
    DevServer,
    protocol::{TestStep, WS_PATH},
};
use nsh_testing::{Host, HostOptions, StartHost};

use crate::{
    android::{DevRoute, Reverse, Sdk, adb},
    headless::AndroidDevice,
    run::BUNDLE_ID,
};

/// How long the host may take to start and connect.
const CONNECT: Duration = Duration::from_secs(90);

/// Starts the apps tests open on `device` ([`crate::android::device`]), or
/// with `headless` on one nothing shows ([`AndroidDevice::headless`]),
/// installing the development host there; `fps` has each app log its
/// performance monitor's readings ([`crate::run::ANDROID_FPS_EXTRA`]).
pub(crate) fn starter(
    work: &Path,
    fps: bool,
    device: Option<&str>,
    headless: bool,
    release: bool,
) -> anyhow::Result<StartHost> {
    let sdk = Sdk::find()?;
    let device = if headless {
        AndroidDevice::headless(&sdk, device)?
    } else {
        AndroidDevice::connected(&sdk, device)?
    };
    // The steps reach the app's views only on a screen that shows them: a
    // locked one fails every step as "not on screen". Checked before the
    // host is built, so a lock only the user can open stops the run at once.
    if crate::android::wake(&sdk, &device.serial)? {
        anyhow::bail!(crate::android::locked_message(&device.serial));
    }
    // Runs at the same time build and install one host.
    let _lock = crate::rust_app::lock_file(&work.join("android.lock"))?;
    let abis = crate::android::dev_abis(&sdk, &device.serial)?;
    // Tests of many apps share the host: it takes their crates' Java
    // libraries, not one app's `nsh.json` ones: their placeholders are left
    // empty, with a warning.
    let route = DevRoute::for_test(&sdk, &device.serial)?;
    crate::run::install_android_host(
        &sdk,
        &device.serial,
        work,
        &crate::runtime::test_android(&abis)?,
        &abis,
        crate::run::AndroidHost::Test(route),
    )?;
    let target = Arc::new(TestTarget {
        sdk,
        device,
        route,
        fps,
        release,
    });
    Ok(Arc::new(move |entry: &Path, options: &HostOptions| {
        start(&target, entry, options).map(|h| Box::new(h) as Box<dyn Host>)
    }))
}

/// Every app opened in the suite uses the route its host was built for.
struct TestTarget {
    sdk: Sdk,
    device: AndroidDevice,
    route: DevRoute,
    fps: bool,
    release: bool,
}

/// The development host running one app for a test.
struct DeviceHost {
    server: DevServer,
    /// Keep the device forwarding rule alive until the app stops.
    _reverse: Option<Reverse>,
    target: Arc<TestTarget>,
    /// The device's night mode before the test changed it, to restore.
    night: Mutex<Option<String>>,
}

impl Host for DeviceHost {
    fn step(&self, step: TestStep, timeout: Duration) -> Result<serde_json::Value, String> {
        match step {
            // The system's appearance is the device's: switched as its
            // settings switch it, then the app's answer waited for.
            TestStep::SetColorScheme { dark } => {
                let wanted = if dark { "yes" } else { "no" };
                let now = self.night_mode()?;
                if now == wanted {
                    return Ok(serde_json::Value::Null);
                }
                self.night
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_or_insert(now);
                self.adb(&["shell", "cmd", "uimode", "night", wanted])?;
                self.server
                    .step(TestStep::NextChange { timeout_ms: 2000 }, timeout)
            }
            step => self.server.step(step, timeout),
        }
    }
}

impl DeviceHost {
    fn adb(&self, args: &[&str]) -> Result<String, String> {
        adb(&self.target.sdk, &self.target.device.serial, args)
            .map_err(|e| format!("adb {}: {e:#}", args.join(" ")))
    }

    /// The device's night mode: `yes` or `no` (`auto` and `custom` say
    /// what they resolve to).
    fn night_mode(&self) -> Result<String, String> {
        let text = self.adb(&["shell", "cmd", "uimode", "night"])?;
        // "Night mode: yes"
        Ok(text
            .rsplit(':')
            .next()
            .unwrap_or_default()
            .trim()
            .to_owned())
    }
}

impl Drop for DeviceHost {
    fn drop(&mut self) {
        let _ = self.adb(&["shell", "am", "force-stop", BUNDLE_ID]);
        if let Some(before) = self.night.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = self.adb(&["shell", "cmd", "uimode", "night", &before]);
        }
    }
}

/// The apps started so far: each gets a data directory of its own.
static NEXT_APP: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Builds `entry`, serves it in a test session and starts the host on it.
fn start(
    target: &Arc<TestTarget>,
    entry: &Path,
    options: &HostOptions,
) -> Result<DeviceHost, String> {
    let sdk = &target.sdk;
    let serial = &target.device.serial;
    let server =
        crate::test_host::serve(entry, options, target.release, crate::run::Target::Android)?;
    let port = server.local_addr().port();
    let reverse = target
        .route
        .forward(sdk, serial, port)
        .map_err(|e| format!("{e:#}"))?;
    let host = DeviceHost {
        server,
        target: target.clone(),
        _reverse: reverse,
        night: Mutex::new(None),
    };
    let url = format!("ws://{}:{port}{WS_PATH}", target.route.host());
    let data = format!(
        "app-{}",
        NEXT_APP.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let config = crate::package::read_config(entry).map_err(|e| format!("{e:#}"))?;
    let env = crate::run::android_app_env(&config);
    let mut start =
        crate::android::dev_start("com.longbridge.nsh.host/com.longbridge.nsh.DevActivity");
    start.extend(["--es", "url", &url, "--es", "dataDir", &data]);
    start.extend(env.iter().map(String::as_str));
    if target.fps {
        start.extend(crate::run::ANDROID_FPS_EXTRA);
    }
    // Again for each app: the screen may have gone off while the host
    // was built and installed, or between tests.
    if crate::android::wake(sdk, serial).map_err(|e| format!("{e:#}"))? {
        return Err(crate::android::locked_message(serial));
    }
    host.adb(&start)?;
    let deadline = Instant::now() + CONNECT;
    while !host.server.has_tester() {
        if Instant::now() >= deadline {
            return Err(format!(
                "the development host did not connect in {} s",
                CONNECT.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(host)
}
