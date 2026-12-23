//! `nsh test --target`: the apps tests open run on a real platform's
//! development host instead of a headless engine. Each `open` builds the
//! entry, starts a dev server of its own in a test session
//! (`DevServer::test_session`) serving that build, and starts the host on
//! it; the host's test agent (`nsh_testing::agent`) takes the test's steps
//! at the views the selectors name, with the platform's own input. The
//! host goes when the test closes the app. The web's host is a page in a
//! headless browser, whose agent runs in this process (`test_web.rs`).

use std::{
    path::Path,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use nsh_dev::{
    AppInfo, ClientEvent, DevServer,
    protocol::{LogLevel, WS_PATH},
};
use nsh_testing::{Host, HostOptions, StartHost};

use crate::{build, run::Target, ui};

/// How long a host may take to start and connect.
const CONNECT: Duration = Duration::from_secs(60);

/// Starts the apps tests open on `target`'s host; `browser` is the one
/// `--target web` runs them in (else the one found on this machine); `fps`
/// has the host log its performance monitor's readings; `device` is the iOS
/// simulator (name or UDID) or the Android device (its serial); `display` (one-based) is the display the
/// macOS and GPUI hosts open their windows on (by default a secondary one
/// when there is one: [`opens_on_a_display`]); `foreground` lets the apps of the
/// hosts that run them in the background ([`runs_in_background`]) become the
/// active app; `headless` keeps everything off this machine's screen
/// ([`crate::headless`]).
#[allow(
    clippy::too_many_arguments,
    reason = "the flags of `nsh test --target`, one each"
)]
pub(crate) fn starter(
    target: Target,
    browser: Option<&Path>,
    work: &Path,
    fps: bool,
    device: Option<&str>,
    display: Option<usize>,
    foreground: bool,
    headless: bool,
    release: bool,
) -> anyhow::Result<StartHost> {
    if browser.is_some() && target != Target::Web {
        anyhow::bail!("--browser goes with --target web");
    }
    if fps
        && !matches!(
            target,
            Target::Linux | Target::Macos | Target::Windows | Target::Ios | Target::Android
        )
    {
        anyhow::bail!("--fps goes with --target linux, macos, windows, ios or android");
    }
    if device.is_some() && !matches!(target, Target::Ios | Target::Android) {
        anyhow::bail!("--device goes with --target ios or android");
    }
    if display.is_some() && !opens_on_a_display(target) {
        anyhow::bail!("{DISPLAY_TARGETS}");
    }
    if foreground && !runs_in_background(target) {
        anyhow::bail!("{FOREGROUND_TARGETS}");
    }
    match target {
        Target::Web => return crate::test_web::starter(browser, release),
        Target::Ios => return crate::test_ios::starter(work, fps, device, headless, release),
        Target::Android => {
            return crate::test_android::starter(work, fps, device, headless, release);
        }
        _ => {}
    }
    if !matches!(
        target,
        Target::Macos | Target::Linux | Target::Windows | Target::Gpui | Target::Tui
    ) {
        anyhow::bail!(
            "nsh test --target takes macos, linux, windows, gpui, tui, web, ios or android"
        );
    }
    // Built (in a checkout) or found once, before the first test.
    let host = crate::runtime::test_host(target.platform())?;
    let off_screen = if headless {
        OffScreen::of(target, work)?
    } else {
        OffScreen::No
    };
    Ok(Arc::new(move |entry: &Path, options: &HostOptions| {
        start(
            target,
            &host,
            entry,
            options,
            fps,
            display,
            foreground,
            &off_screen,
            release,
        )
        .map(|h| Box::new(h) as Box<dyn Host>)
    }))
}

/// How a desktop host's windows stay off this machine's screen
/// (`--headless`).
pub(crate) enum OffScreen {
    /// They show.
    No,
    /// The host keeps them off itself (its `--headless`).
    Host,
    /// The host runs on a display nobody sees.
    Display(crate::headless::VirtualDisplay),
}

impl OffScreen {
    /// How `target`'s host does it on this machine; a virtual display's
    /// files go in `work`.
    pub(crate) fn of(target: Target, work: &Path) -> anyhow::Result<OffScreen> {
        Ok(match target {
            // In memory: it has no screen to keep off.
            Target::Tui => OffScreen::No,
            Target::Linux | Target::Gpui if cfg!(target_os = "linux") => {
                OffScreen::Display(crate::headless::VirtualDisplay::start(work)?)
            }
            _ => OffScreen::Host,
        })
    }

    /// Has `command`, which starts the host, do it.
    pub(crate) fn apply(&self, command: &mut Command) {
        match self {
            OffScreen::No => {}
            OffScreen::Host => {
                command.arg("--headless");
            }
            OffScreen::Display(display) => display.apply(command),
        }
    }
}

/// Whether `target`'s host runs a test's apps in the background (its
/// `--background`) unless `nsh test --foreground`: they never become the
/// active app, so the keyboard stays with the app the user types in, and
/// the agent's input goes to their windows directly.
pub(crate) fn runs_in_background(target: Target) -> bool {
    matches!(
        target,
        Target::Macos | Target::Windows | Target::Gpui | Target::Linux
    )
}

/// Whether `target`'s host opens a test's windows on the display `nsh test
/// --display` names, else a secondary one when there is one (its
/// `--display`), at the size the test asks for on a smaller one too (its
/// `--keep-window-size`): a test run keeps off the screen in use.
pub(crate) fn opens_on_a_display(target: Target) -> bool {
    matches!(target, Target::Macos | Target::Gpui)
}

/// The error `--display` gives with any other target.
pub(crate) const DISPLAY_TARGETS: &str = "--display goes with --target macos or gpui";

/// The error `--foreground` gives with any other target.
pub(crate) const FOREGROUND_TARGETS: &str =
    "--foreground goes with --target macos, windows, gpui or linux";

/// What `target`'s host honors of `open`'s options, which `open` checks
/// them against: the platform the apps run on there, and whether the host
/// opens them at the size `open` gives (a desktop's window, a browser's
/// page) or they fill a device's screen.
pub(crate) fn host_target(target: Target) -> nsh_testing::HostTarget {
    use nsh_testing::Platform;
    // This machine's desktop: the GPUI and terminal hosts'.
    let desktop = if cfg!(target_os = "macos") {
        Platform::Macos
    } else if cfg!(windows) {
        Platform::Windows
    } else {
        Platform::Linux
    };
    let (name, platform, sized) = match target {
        Target::Ios | Target::Catalyst => ("ios", Platform::Ios, false),
        Target::Android => ("android", Platform::Android, false),
        Target::Macos => ("macos", Platform::Macos, true),
        Target::Windows => ("windows", Platform::Windows, true),
        Target::Linux => ("linux", Platform::Linux, true),
        Target::Web => ("web", Platform::Web, true),
        Target::Gpui => ("gpui", desktop, true),
        // The terminal reports this machine's OS, in the terminal idiom.
        Target::Tui => ("tui", desktop, true),
    };
    let mut host = nsh_testing::HostTarget::default();
    host.name = name.to_owned();
    host.platform = platform;
    host.sized = sized;
    host
}

/// A host running one app for a test.
struct TestHost {
    server: DevServer,
    child: Arc<Mutex<Child>>,
    /// A run that is stopped takes the host with it.
    #[expect(dead_code, reason = "held while the host runs")]
    on_stop: crate::headless::OnStop,
    /// One that is killed too.
    #[cfg(windows)]
    #[expect(dead_code, reason = "held while the host runs")]
    job: Option<crate::run::KillOnClose>,
    /// The app's data directory, fresh for it and removed after it: as it
    /// drops, once `drop` has seen the host go.
    #[expect(dead_code, reason = "kept for its Drop guard")]
    data: DataDir,
}

impl Host for TestHost {
    fn step(
        &self,
        step: nsh_dev::protocol::TestStep,
        timeout: Duration,
    ) -> Result<serde_json::Value, String> {
        self.server.step(step, timeout)
    }
}

impl Drop for TestHost {
    fn drop(&mut self) {
        // It quits after the test's `Quit`; a host that does not goes.
        // Its data directory goes after this, either way (`DataDir`).
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = lock(&self.child).try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        end(&self.child);
    }
}

/// Builds `entry`, serves it in a test session and starts `host` on it.
#[allow(
    clippy::too_many_arguments,
    reason = "the flags of `nsh test --target`, one each"
)]
fn start(
    target: Target,
    host: &Path,
    entry: &Path,
    options: &HostOptions,
    fps: bool,
    display: Option<usize>,
    foreground: bool,
    off_screen: &OffScreen,
    release: bool,
) -> Result<TestHost, String> {
    let server = serve(entry, options, release, target)?;
    let entry = resolve(entry)?;
    if matches!(
        target,
        Target::Macos | Target::Linux | Target::Windows | Target::Gpui
    ) {
        crate::package::note_hidden_main_window(&entry);
    }
    let app_dir = nsh_bundler::app_dir::app_dir_of(&entry);
    let dir = app_dir.as_path();
    let url = format!("ws://{}{WS_PATH}", server.local_addr());
    // A fresh data directory: what the app keeps (its storage) starts empty
    // in every test, as headless runs' does.
    let data = fresh_data_dir()?;
    let mut command = Command::new(host);
    command
        .env("NSH_DEV_APP_DIR", dir)
        .args(["--dev-server", &url])
        .arg("--data-dir")
        .arg(data.path())
        .stdin(Stdio::null());
    if target == Target::Tui {
        command.arg("--headless");
        command.arg("--log-file").arg(data.path().join("host.log"));
        let config = crate::package::read_config(&entry).map_err(|e| e.to_string())?;
        if let Some(cells) = config.tui.points_per_cell {
            crate::run::parse_points_per_cell(&cells)?;
            command.args(["--points-per-cell", &cells]);
        }
    }
    if fps {
        command.arg("--fps");
    }
    if target == Target::Windows {
        // The window and its notifications show the app's name and icon.
        command.args(
            crate::windows::host_args(&entry, &dir.join(".nsh")).map_err(|e| format!("{e:#}"))?,
        );
    }
    if target == Target::Macos {
        // A window AppKit restored from an earlier run would not be this one.
        command.args(["-ApplePersistenceIgnoreState", "YES"]);
        // As the app runs (`--background` takes precedence): a menu bar app
        // run `--foreground` has no Dock icon either. As `nsh run` does (the
        // keys only packages use are checked there too).
        let config = crate::package::read_config_or_default_on_parse_error(&entry)
            .map_err(|e| format!("{e:#}"))?;
        command.args(config.macos_host_args(&dir.join(".nsh")));
    }
    if opens_on_a_display(target) {
        // Off the main screen, which the user works on: the display
        // `--display` names, else a secondary one when there is one (the
        // host knows the screens).
        let display = display.map_or_else(|| "secondary".to_owned(), |n| n.to_string());
        command.args(["--display", &display]);
        // At the size the test opens the app at, on a display smaller than
        // it too: the window would be fitted to the screen (AppKit shrinks
        // it as it shows it), and the app would lay out in less room than
        // the test expects.
        command.arg("--keep-window-size");
    }
    // Never the active app: the keyboard stays with the app the user types
    // in, and the agent's input goes to the window directly.
    if runs_in_background(target) && !foreground {
        command.arg("--background");
    }
    if target == Target::Gpui && cfg!(target_os = "linux") && std::env::var_os("DISPLAY").is_some()
    {
        // Screenshots read the window from the X server: under X11
        // (Xwayland on a Wayland desktop).
        command.env_remove("WAYLAND_DISPLAY");
    }
    off_screen.apply(&mut command);
    if let Some(size) = options.size {
        command.args([
            "--window-size",
            &format!("{}x{}", size.width.0, size.height.0),
        ]);
    }
    let (child, output) =
        ui::quiet(&mut command).map_err(|e| format!("cannot start {}: {e}", host.display()))?;
    #[cfg(windows)]
    let job = crate::run::KillOnClose::assign(&child);
    let child = Arc::new(Mutex::new(child));
    let on_stop = crate::headless::OnStop::new({
        let child = child.clone();
        move || end(&child)
    });
    let deadline = Instant::now() + CONNECT;
    while !server.has_tester() {
        if let Ok(Some(status)) = lock(&child).try_wait() {
            return Err(format!(
                "the host exited with {status} before it connected{}",
                indented(&output.text())
            ));
        }
        if Instant::now() >= deadline {
            // Gone before its data directory is.
            end(&child);
            return Err(format!(
                "the host did not connect in {} s{}",
                CONNECT.as_secs(),
                indented(&output.text())
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(TestHost {
        server,
        child,
        on_stop,
        #[cfg(windows)]
        job,
        data,
    })
}

fn lock(child: &Mutex<Child>) -> std::sync::MutexGuard<'_, Child> {
    child.lock().unwrap_or_else(|e| e.into_inner())
}

/// Ends the host at once.
fn end(child: &Mutex<Child>) {
    let mut child = lock(child);
    let _ = child.kill();
    let _ = child.wait();
}

/// The entry `open` names (a file, or an app's directory: its entry, or
/// for an app of Rust only its `nsh.json`).
fn resolve(entry: &Path) -> Result<std::path::PathBuf, String> {
    crate::entry::resolve(entry).map_err(|e| format!("{e:#}"))
}

/// A dev server in a test session serving `entry`'s build, as `nsh run`
/// serves it (the app's assets, its log lines shown as `nsh run` shows
/// them); for an app of Rust only, the host's own root, which its
/// development host is built with.
pub(crate) fn serve(
    entry: &Path,
    options: &HostOptions,
    release: bool,
    target: Target,
) -> Result<DevServer, String> {
    serve_on(
        "127.0.0.1:0".parse().expect("an address"),
        entry,
        options,
        release,
        target,
    )
}

/// [`serve`] listening on `addr`: every interface for a physical iOS
/// device, which reaches this machine over the local network.
pub(crate) fn serve_on(
    addr: std::net::SocketAddr,
    entry: &Path,
    options: &HostOptions,
    release: bool,
    target: Target,
) -> Result<DevServer, String> {
    let entry = &resolve(entry)?;
    let android_id = if target == Target::Android {
        let config = crate::package::read_config(entry).map_err(|e| format!("{e:#}"))?;
        config
            .id
            .as_deref()
            .map(crate::android::derive_application_id)
            .transpose()
            .map_err(|e| format!("{e:#}"))?
    } else {
        None
    };
    let root = crate::rust_app::is_root(entry);
    let built = if root {
        None
    } else {
        Some(build::compile_with_id(entry, release, android_id.as_deref()).map_err(|e| e.plain)?)
    };
    // The media files a literal `asset:/` URL names, from where the build
    // named the imported ones: the app's directory, as a package has them.
    let dir = built
        .as_ref()
        .and_then(|built| built.asset_root.clone())
        .unwrap_or_else(|| nsh_bundler::app_dir::app_dir_of(entry));
    let trace = options.trace.clone();
    let server =
        DevServer::start(
            addr,
            nsh_js::BYTECODE_VERSION,
            Some(dir),
            move |event| match event {
                // The app's log lines, as `nsh run` shows them (a traced app's
                // commit timings among them); the host's own coming and going
                // is the test's business.
                ClientEvent::Log(log) => {
                    let level = match log.level {
                        LogLevel::Error => log::Level::Error,
                        LogLevel::Warn => log::Level::Warn,
                        LogLevel::Info => log::Level::Info,
                        LogLevel::Debug => log::Level::Debug,
                        LogLevel::Trace => log::Level::Trace,
                    };
                    crate::logger::forward(level, &log.target, &log.message);
                }
                ClientEvent::Trace { items } => {
                    if let Some(trace) = &trace {
                        trace(items);
                    }
                }
                _ => {}
            },
        )
        .map_err(|e| format!("cannot start a dev server: {e}"))?;
    server.serve_files(build::crate_assets().map(|a| (a.path, a.source)));
    server.test_session();
    // What the app starts with and what answers its requests: the test's.
    server.set_test_storage(options.storage.clone());
    server.set_test_trace(options.trace.is_some());
    server.set_test_environment(options.environment.clone());
    if let Some(network) = &options.network {
        server.set_test_network(network.clone());
    }
    let Some(built) = built else {
        server.publish_root();
        return Ok(server);
    };
    server.serve_files(
        built
            .assets
            .iter()
            .map(|a| (a.path.clone(), a.source.clone())),
    );
    let capabilities = built.capabilities_json();
    server.publish(
        built.bytecode,
        built.code,
        built.source_map,
        AppInfo {
            capabilities,
            url_schemes: built.url_schemes,
            // The test build has already read the manifest; this id is only
            // the app info the dev server carries.
            id: android_id.or_else(|| crate::package::app_id(entry).ok()),
            window: crate::package::window_json(entry),
            application: crate::package::application_json(entry),
            extensions: Vec::new(),
        },
        None,
        built.ui_sets,
    );
    Ok(server)
}

/// A data directory of its own for an app a test opens: what the app
/// keeps (its storage) starts empty in every test, as headless runs' does,
/// and goes when the test is done with it ([`DataDir`]).
pub(crate) fn fresh_data_dir() -> Result<DataDir, String> {
    let data = std::env::temp_dir().join(format!(
        "nsh-test-{}-{}",
        std::process::id(),
        NEXT_APP.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&data).map_err(|e| format!("cannot make {}: {e}", data.display()))?;
    Ok(DataDir(data))
}

/// An app's data directory for one test ([`fresh_data_dir`]), removed
/// with what the app wrote there when it drops: after the host closed or
/// quit, and when it fails to start. Its owner stops the host first (a
/// struct's fields drop after its own `drop`), so nothing writes there
/// as it goes.
pub(crate) struct DataDir(std::path::PathBuf);

impl DataDir {
    /// Where it is, for the host's `--data-dir`.
    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for DataDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The apps started so far: each gets a data directory of its own.
static NEXT_APP: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// `text` (the host's output) on lines of its own, if there is any.
pub(crate) fn indented(text: &str) -> String {
    if text.trim().is_empty() {
        String::new()
    } else {
        format!(":\n{}", text.trim_end())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_test_publish_keeps_url_claims_and_uses_the_android_id() {
        use nsh_dev::protocol::{PROTOCOL_VERSION, ServerMessage, WS_PATH};
        use tungstenite::Message;
        let dir =
            std::env::temp_dir().join(format!("nsh-native-test-claims-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("nsh.json"),
            r#"{"id":"com.my-app.1x","schemes":["Claim-Test"]}"#,
        )
        .unwrap();
        std::fs::write(dir.join("App.tsx"), "export {};\n").unwrap();
        let server = serve(
            &dir.join("App.tsx"),
            &HostOptions::default(),
            false,
            Target::Android,
        )
        .unwrap();
        let (mut socket, _) =
            tungstenite::connect(format!("ws://{}{WS_PATH}", server.local_addr())).unwrap();
        if let tungstenite::stream::MaybeTlsStream::Plain(stream) = socket.get_mut() {
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
        }
        socket
            .send(Message::Text(
                serde_json::json!({
                    "type": "hello",
                    "protocol": PROTOCOL_VERSION,
                    "bytecode_version": "source-fallback",
                    "device": "claims-test",
                    "ui_sets": []
                })
                .to_string()
                .into(),
            ))
            .unwrap();
        loop {
            if let Message::Text(text) = socket.read().unwrap()
                && let Ok(ServerMessage::Bundle {
                    app_id,
                    url_schemes,
                    ..
                }) = serde_json::from_str(&text)
            {
                assert_eq!(url_schemes, ["claim-test"]);
                assert_eq!(app_id.as_deref(), Some("com.my_app.a1x"));
                break;
            }
        }
        let _ = socket.close(None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// `--foreground` goes with the hosts that run apps in the background:
    /// the other targets refuse it before anything is built or started.
    #[test]
    fn foreground_is_for_the_hosts_that_run_in_the_background() {
        for target in [Target::Tui, Target::Web, Target::Ios, Target::Android] {
            assert!(!runs_in_background(target), "{target:?}");
            let err = starter(
                target,
                None,
                Path::new("."),
                false,
                None,
                None,
                true,
                false,
                false,
            )
            .err();
            assert_eq!(
                err.map(|e| e.to_string()).as_deref(),
                Some(FOREGROUND_TARGETS),
                "{target:?}"
            );
        }
        for target in [Target::Macos, Target::Windows, Target::Gpui, Target::Linux] {
            assert!(runs_in_background(target), "{target:?}");
        }
    }

    /// A host that keeps its windows off the screen itself is told to; one
    /// that has no screen is not.
    #[test]
    fn a_headless_host_is_told_so() {
        let args = |target| {
            let mut command = Command::new("host");
            OffScreen::of(target, Path::new("."))
                .unwrap()
                .apply(&mut command);
            command
                .get_args()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(args(Target::Macos), ["--headless"]);
        assert_eq!(args(Target::Windows), ["--headless"]);
        if !cfg!(target_os = "linux") {
            assert_eq!(args(Target::Gpui), ["--headless"]);
        }
        assert!(args(Target::Tui).is_empty());
    }

    /// `--display` goes with the hosts that place windows on a display: the
    /// other targets refuse it before anything is built or started.
    #[test]
    fn display_is_for_the_hosts_that_place_windows() {
        for target in [
            Target::Linux,
            Target::Windows,
            Target::Tui,
            Target::Web,
            Target::Ios,
            Target::Android,
        ] {
            assert!(!opens_on_a_display(target), "{target:?}");
            let err = starter(
                target,
                None,
                Path::new("."),
                false,
                None,
                Some(2),
                false,
                false,
                false,
            )
            .err();
            assert_eq!(
                err.map(|e| e.to_string()).as_deref(),
                Some(DISPLAY_TARGETS),
                "{target:?}"
            );
        }
        for target in [Target::Macos, Target::Gpui] {
            assert!(opens_on_a_display(target), "{target:?}");
        }
    }

    /// `--device` names an iOS simulator or an Android device: the other
    /// targets refuse it before anything is built or started.
    #[test]
    fn device_is_for_the_mobile_hosts_only() {
        for target in [
            Target::Macos,
            Target::Linux,
            Target::Windows,
            Target::Gpui,
            Target::Tui,
            Target::Web,
        ] {
            let err = starter(
                target,
                None,
                Path::new("."),
                false,
                Some("iPhone 16"),
                None,
                false,
                false,
                false,
            )
            .err();
            assert_eq!(
                err.map(|e| e.to_string()).as_deref(),
                Some("--device goes with --target ios or android"),
                "{target:?}"
            );
        }
    }

    /// An app's data directory goes with what the app wrote there when it
    /// drops; each app has one of its own.
    #[test]
    fn a_data_directory_goes_when_it_drops() {
        let data = fresh_data_dir().unwrap();
        let other = fresh_data_dir().unwrap();
        assert_ne!(data.path(), other.path());
        std::fs::write(data.path().join("storage.json"), "{}").unwrap();
        let path = data.path().to_owned();
        drop(data);
        assert!(!path.exists());
        assert!(other.path().is_dir());
    }

    /// A host that quit by itself, as hosts do after the test's `Quit`,
    /// leaves no data directory behind: `TestHost`'s `drop` returns early
    /// then.
    #[test]
    fn a_host_that_quit_leaves_no_data_directory() {
        let data = fresh_data_dir().unwrap();
        std::fs::write(data.path().join("storage.json"), "{}").unwrap();
        let path = data.path().to_owned();
        // A process that exits by itself at once: this test binary listing
        // its tests.
        let mut child = Command::new(std::env::current_exe().unwrap())
            .arg("--list")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        assert!(child.wait().unwrap().success());
        let server = DevServer::start(
            "127.0.0.1:0".parse().unwrap(),
            nsh_js::BYTECODE_VERSION,
            None,
            |_| {},
        )
        .unwrap();
        drop(TestHost {
            server,
            child: Arc::new(Mutex::new(child)),
            on_stop: crate::headless::OnStop::new(|| {}),
            #[cfg(windows)]
            job: None,
            data,
        });
        assert!(!path.exists());
    }
}
