use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context as _, bail};
use nsh_core::js::HostLimits;
use serde::Deserialize;

use crate::{
    dev::DevSession,
    headless::{AndroidDevice, Simulator},
    runtime::Platform,
    ui,
};

/// The development host's name and bundle id (iOS) or package (Android)
/// when it runs no one app: `nsh test`'s, which runs every app its tests
/// open, and `nsh run`'s for an app whose `nsh.json` does not say.
pub(crate) const APP_NAME: &str = "NshDev";
pub(crate) const BUNDLE_ID: &str = "com.longbridge.nsh.host";

/// The iOS bundle id the development host runs the app as: its `nsh.json`
/// `"id"`, so the simulator holds it as the app (its keychain items and
/// data under its own id, apart from other apps'), else [`BUNDLE_ID`].
/// Android derives its package from the same id
/// ([`crate::android::derive_application_id`]).
pub(crate) fn dev_host_id(id: Option<&str>) -> &str {
    id.unwrap_or(BUNDLE_ID)
}

/// The name the development host shows for the app (`nsh.json` `"name"`)
/// on the home screen and in the launcher, else [`APP_NAME`].
fn dev_host_name(config: &crate::package::AppConfig) -> &str {
    config.name.as_deref().unwrap_or(APP_NAME)
}

/// Where `nsh dev` and `nsh run` run the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum Target {
    /// The Mac Catalyst development host (an iPhone-sized window).
    Catalyst,
    /// The development host in an iOS simulator.
    Ios,
    /// The development host on an Android device or emulator.
    Android,
    /// The Linux (GTK) development host, in a window on this machine.
    Linux,
    /// The macOS (AppKit) development host, in a window on this machine.
    Macos,
    /// The Windows development host, in a window on this machine.
    Windows,
    /// The web development host, in the browser (the dev server serves its
    /// page).
    Web,
    /// The GPUI development host, in a window on this machine (macOS,
    /// Windows or Linux): the app as GPUI apps that embed it show it.
    Gpui,
    /// The development host in this terminal.
    Tui,
}

impl Target {
    /// Whether the dev server listens on every interface for this target,
    /// or on loopback only. Phones open the web page at the LAN address
    /// and a device's host may be on the network; a desktop window, the
    /// terminal and Catalyst connect on this machine.
    pub(crate) fn uses_network(self) -> bool {
        matches!(self, Target::Ios | Target::Android | Target::Web)
    }

    /// The default: this system’s native desktop host (AppKit on macOS,
    /// GTK on Linux, Win32 on Windows; the browser elsewhere).
    pub(crate) fn native() -> Target {
        if cfg!(target_os = "macos") {
            Target::Macos
        } else if cfg!(target_os = "linux") {
            Target::Linux
        } else if cfg!(windows) {
            Target::Windows
        } else {
            Target::Web
        }
    }

    /// The operating system the app runs on, as `platform.os` names it:
    /// Mac Catalyst's is iOS, a GPUI or terminal host's this machine's.
    pub(crate) fn os(self) -> nsh_core::platform::Os {
        use nsh_core::platform::Os;
        match self {
            Target::Catalyst | Target::Ios => Os::Ios,
            Target::Android => Os::Android,
            Target::Linux => Os::Linux,
            Target::Macos => Os::MacOs,
            Target::Windows => Os::Windows,
            Target::Web => Os::Web,
            Target::Gpui | Target::Tui => Target::native().os(),
        }
    }

    pub(crate) fn platform(self) -> crate::runtime::Platform {
        match self {
            Target::Catalyst => crate::runtime::Platform::MacCatalyst,
            Target::Linux => crate::runtime::Platform::Linux,
            Target::Macos => crate::runtime::Platform::MacOs,
            Target::Windows => crate::runtime::Platform::Windows,
            Target::Gpui => crate::runtime::Platform::Gpui,
            Target::Tui => crate::runtime::Platform::Tui,
            Target::Ios | Target::Android | Target::Web => {
                crate::runtime::Platform::IphoneSimulator
            }
        }
    }
}

/// How the development host runs the app and what it shows besides it.
#[derive(Debug, Clone)]
pub(crate) struct HostFlags {
    /// The desktop app's arguments, separate from the host's.
    pub(crate) app_args: Vec<String>,
    /// The VM limits an embedding app would set (`--limits`); `None`: none,
    /// as an app on its own.
    pub(crate) limits: Option<HostLimits>,
    /// Log per-commit timings.
    pub(crate) trace: bool,
    /// The selected host's performance monitor.
    pub(crate) fps: bool,
    /// Terminal Cell dimensions, overriding nsh.json.
    pub(crate) points_per_cell: Option<String>,
    /// The code signing identity the macOS host is signed with (`--sign`,
    /// as `nsh package` takes it); `None`: the host as built, signed ad hoc.
    pub(crate) sign: Option<String>,
}

/// The host window's own options: the desktop hosts take the size
/// ([`HostWindow::check`]), the macOS host the name and the display too.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct HostWindow<'a> {
    /// The app's name in the host (the menu bar, the window title).
    pub(crate) name: Option<&'a str>,
    /// The window's initial size, `WxH` in points.
    pub(crate) size: Option<&'a str>,
    /// The display the window opens on, from 1 (the primary display).
    pub(crate) display: Option<usize>,
    /// Never the active app (`--background`): the window shows, the
    /// keyboard stays with the app the user types in, as `nsh test` runs
    /// its apps.
    pub(crate) background: bool,
    /// Nothing of the app shows on this machine's screen (`--headless`,
    /// [`crate::headless`]).
    pub(crate) headless: bool,
}

impl HostWindow<'_> {
    /// Refuses the options `target`'s host does not take. An app of Rust
    /// only (`rust_root`) runs in its runner on macOS, Linux and Windows;
    /// GPUI has no runner (it is the backend for embedding in GPUI apps),
    /// so such an app does not run there at all.
    fn check(&self, target: Target, rust_root: bool) -> anyhow::Result<()> {
        if rust_root && target == Target::Gpui {
            bail!(
                "a Rust app runs on this OS's own backend (--target macos, linux or windows); \
                 GPUI apps embed its root with AppView"
            );
        }
        let desktop = matches!(
            target,
            Target::Macos | Target::Linux | Target::Windows | Target::Gpui
        );
        if self.name.is_some() && (target != Target::Macos || rust_root) {
            bail!(
                "--name needs --target macos and a TSX entry (the other hosts do not take it yet)"
            );
        }
        if self.display.is_some() && (target != Target::Macos || rust_root) {
            bail!(
                "--display needs --target macos and a TSX entry (the other hosts do not take it yet)"
            );
        }
        if self.size.is_some() && (!desktop || rust_root) {
            bail!(
                "--window-size needs a desktop host (--target macos, linux, windows or gpui) and a TSX entry"
            );
        }
        if self.background && (!crate::test_host::runs_in_background(target) || rust_root) {
            bail!(
                "--background needs a desktop host (--target macos, linux, windows or gpui) and a TSX entry"
            );
        }
        if self.headless
            && (!(crate::test_host::runs_in_background(target)
                || matches!(target, Target::Ios | Target::Android))
                || rust_root)
        {
            bail!(
                "--headless needs --target macos, linux, windows, gpui, ios or android and a TSX entry"
            );
        }
        Ok(())
    }

    /// The arguments of the size, the display and the background, for a
    /// desktop host.
    fn args(&self) -> Vec<String> {
        let mut args = Vec::new();
        if let Some(size) = self.size {
            // `WxH` in points; the host opens the window at this size.
            args.extend(["--window-size".to_owned(), size.to_owned()]);
        }
        if let Some(display) = self.display {
            // One-based, as the host counts them.
            args.extend(["--display".to_owned(), display.to_string()]);
        }
        if self.background {
            // The host the tests run in takes it too (`test_host.rs`).
            args.push("--background".to_owned());
        }
        args
    }
}

fn validate_listen(listen: crate::dev::Listen, target: Target) -> anyhow::Result<()> {
    if target == Target::Android
        && !matches!(
            listen.host,
            std::net::Ipv4Addr::UNSPECIFIED | std::net::Ipv4Addr::LOCALHOST
        )
    {
        bail!(
            "--host {} is not supported with --target android: adb reverse forwards the device's 127.0.0.1 to this machine's 127.0.0.1, so use 127.0.0.1 or 0.0.0.0",
            listen.host
        );
    }
    Ok(())
}

/// Starts a dev session and runs the app in a development host, which
/// loads bundles from the dev server and reloads on change.
pub(crate) fn run(
    entry: &Path,
    listen: crate::dev::Listen,
    release: bool,
    flags: HostFlags,
    target: Target,
    device: Option<&str>,
    window: HostWindow<'_>,
) -> anyhow::Result<()> {
    let HostFlags {
        app_args,
        limits,
        trace,
        fps,
        points_per_cell,
        sign,
    } = flags;
    if !app_args.is_empty() && !matches!(target, Target::Macos | Target::Linux | Target::Windows) {
        bail!("app arguments after -- need --target macos, linux or windows");
    }
    if points_per_cell.is_some() && target != Target::Tui {
        bail!("--points-per-cell needs --target tui");
    }
    if sign.is_some() && !matches!(target, Target::Macos | Target::Ios) {
        bail!(
            "--sign needs --target macos, or --target ios with a physical device (the other hosts are signed ad hoc)"
        );
    }
    if fps
        && !matches!(
            target,
            Target::Macos
                | Target::Linux
                | Target::Ios
                | Target::Windows
                | Target::Tui
                | Target::Android
        )
    {
        bail!(
            "--fps needs --target macos, linux, windows, ios, android or tui (the other hosts have no performance monitor yet)"
        );
    }
    window.check(target, crate::rust_app::is_root(entry))?;
    if let Some(size) = window.size {
        crate::package::set_window_size(size);
    }
    validate_listen(listen, target)?;
    if matches!(
        target,
        Target::Macos | Target::Linux | Target::Windows | Target::Gpui
    ) {
        crate::package::note_hidden_main_window(entry);
    }
    if release {
        // The app's crates and NSH's in the host, optimized as in a
        // package: a debug host measures debug code.
        crate::rust_app::set_release_hosts();
    }
    // The app's directory: its `nsh.json`'s, which may be above the entry
    // (`"entry"`).
    let work = nsh_bundler::app_dir::app_dir_of(&dunce::canonicalize(entry)?).join(".nsh");
    if target == Target::Tui {
        return run_tui(
            entry,
            listen,
            release,
            HostFlags {
                app_args,
                limits,
                trace,
                fps,
                points_per_cell,
                sign: None,
            },
            &work,
        );
    }
    // A paired iPhone or iPad `--device` names, rather than a simulator.
    let ios_device = match (target, device) {
        (Target::Ios, Some(wanted)) if !is_simulator(wanted)? => crate::ios_device::paired(wanted)?,
        _ => None,
    };
    if crate::rust_app::is_root(entry) {
        if let Some(device) = ios_device {
            bail!(
                "an app of Rust only does not run on a physical device yet ({}): use a simulator, or nsh package --target ios",
                device.name
            );
        }
        return run_rust_app(
            entry,
            listen,
            target,
            device,
            &work,
            sign.as_deref(),
            &app_args,
        );
    }
    if target == Target::Android {
        let sdk = crate::android::Sdk::find()?;
        let device = if window.headless {
            AndroidDevice::headless(&sdk, device)?
        } else {
            AndroidDevice::connected(&sdk, device)?
        };
        return run_android(
            entry, listen, release, limits, &work, trace, fps, &sdk, &device,
        );
    }
    if target == Target::Web {
        return run_web(entry, listen, release, limits);
    }
    if let Some(device) = ios_device {
        if window.headless {
            bail!(
                "--headless needs a simulator: {} shows the app on its screen",
                device.name
            );
        }
        return run_ios_device(entry, listen, release, limits, &work, trace, fps, &device);
    }
    if target == Target::Ios {
        crate::ios_device::warn_unused_signing();
    }
    // The host a previous session left running would connect to this one
    // until it is replaced.
    let ios = match target {
        Target::Ios => {
            let config = crate::package::read_config(entry)?;
            let simulator = if window.headless {
                Simulator::headless(device)?
            } else {
                Simulator::shown(simulator(device, SimulatorWindow::Front)?)
            };
            let id = dev_host_id(config.id.as_deref()).to_owned();
            let _ = simulator.simctl(&["terminate", &simulator.udid, &id]);
            Some((simulator, id, config))
        }
        Target::Catalyst
        | Target::Android
        | Target::Linux
        | Target::Macos
        | Target::Windows
        | Target::Web
        | Target::Gpui
        | Target::Tui => None,
    };
    // The host it starts connects by itself: no addresses to show.
    let session = DevSession::start(entry, listen, release, limits, None)?;
    let host = crate::runtime::file(target.platform(), false)?;
    let mut args = vec!["--dev-server".to_owned(), session.local_url()];
    if trace {
        args.push("--trace".to_owned());
    }
    if fps {
        args.push("--fps".to_owned());
    }
    let off_screen = if window.headless && crate::test_host::runs_in_background(target) {
        crate::test_host::OffScreen::of(target, &work)?
    } else {
        crate::test_host::OffScreen::No
    };
    match target {
        Target::Catalyst => {
            let config = crate::package::read_config(entry)?;
            let assets = crate::build::crate_assets_for(nsh_core::platform::Os::Ios);
            let app = package_catalyst(&work, &host, &config, &assets)?;
            let exe = app.join("Contents/MacOS/nsh-ios-host");
            // Its own output (AppKit's notes) is kept for when it fails.
            let mut command = Command::new(&exe);
            command.env("NSH_DEV_APP_DIR", work.parent().expect("source directory"));
            command
                .args(&args)
                // A host that crashed must not ask to reopen its windows
                // next time (a modal dialog that blocks the window).
                .args(["-ApplePersistenceIgnoreState", "YES"]);
            run_local(&session, &mut command, "the Mac Catalyst host")
        }
        // Run in place: unlike Catalyst's, the GTK host needs no app
        // bundle around it.
        Target::Linux => {
            let id = crate::package::app_id(entry)?;
            // A stop from here on removes the entry.
            let _stoppable = ui::Stoppable::new();
            let _entry = dev_desktop_entry(&id, &host);
            let mut command = Command::new(&host);
            command.env("NSH_DEV_APP_DIR", work.parent().expect("source directory"));
            command
                .args(&args)
                .args(["--app-id", &id])
                .args(window.args());
            off_screen.apply(&mut command);
            let schemes = crate::package::read_config(entry)?.schemes;
            if !schemes.is_empty() {
                command.args(["--schemes", &schemes.join(",")]);
            }
            command.arg("--").args(&app_args);
            run_local(&session, &mut command, "the Linux host")
        }
        // In place when crates ship no macOS assets; wrapped in
        // `<work>/macos/NshDev.app` when crates register macOS assets so
        // native code finds `Contents/Resources/nsh/assets/` via `NSBundle`.
        Target::Macos => {
            // The menu bar and the window show the app's name; `--name`
            // overrides it (a host run for one of the app's windows can
            // name itself).
            let entry = entry.canonicalize()?;
            let config = crate::package::read_config_or_default_on_parse_error(&entry)?;
            let (app_name, id) = crate::package::name_and_id(&entry, &config);
            let name = window.name.unwrap_or(&app_name);
            let macos_assets = crate::build::crate_assets_for(nsh_core::platform::Os::MacOs);
            let host = prepare_macos_dev_host(
                &work,
                &work.join("signed"),
                host,
                name,
                &id,
                sign.as_deref(),
                &macos_assets,
            )?;
            let mut command = Command::new(&host);
            command.env("NSH_DEV_APP_DIR", work.parent().expect("source directory"));
            command
                .args(&args)
                .args(["--name", name, "--app-id", &id])
                .args(["-ApplePersistenceIgnoreState", "YES"])
                .args(config.macos_host_args(&work))
                .args(window.args());
            off_screen.apply(&mut command);
            command.arg("--").args(&app_args);
            run_local(&session, &mut command, "the macOS host")
        }
        Target::Windows => {
            let mut command = Command::new(&host);
            command.env("NSH_DEV_APP_DIR", work.parent().expect("source directory"));
            command
                .args(&args)
                .args(["--app-id", &crate::package::app_id(entry)?])
                .args(crate::windows::host_args(entry, &work)?)
                .args(window.args());
            off_screen.apply(&mut command);
            command.arg("--").args(&app_args);
            run_local(&session, &mut command, "the Windows host")
        }
        // In place on every OS: GPUI makes the process a regular app (on
        // macOS too) without an app bundle around it.
        Target::Gpui => {
            let mut command = Command::new(&host);
            command.env("NSH_DEV_APP_DIR", work.parent().expect("source directory"));
            command
                .args(&args)
                .args(["--app-id", &crate::package::app_id(entry)?])
                .args(window.args());
            off_screen.apply(&mut command);
            run_local(&session, &mut command, "the GPUI host")
        }
        Target::Ios => {
            let (simulator, id, config) = ios.expect("the simulator is picked before the session");
            let app = package_ios(&work, &host, &config)?;
            let step = ui::Step::start("installing the development host in the simulator");
            simulator.install(&app, &id)?;
            step.finish();
            let mut launch = vec![
                "launch",
                "--terminate-running-process",
                &simulator.udid,
                &id,
            ];
            launch.extend(args.iter().map(String::as_str));
            let env = simctl_app_env(&config);
            let step = ui::Step::start("launching the development host");
            simulator.simctl_with_env(&launch, &env)?;
            step.finish();
            // The simulator shares the Mac's network: 127.0.0.1 is the dev
            // server, so a host left running would join the next session
            // of any app: Ctrl-C stops it too.
            let stoppable = ui::Stoppable::new();
            let result = session.watch(|| Ok(false));
            let _ = simulator.simctl(&["terminate", &simulator.udid, &id]);
            // A headless one shuts down.
            drop(simulator);
            drop(stoppable);
            result
        }
        Target::Android | Target::Web | Target::Tui => unreachable!("handled above"),
    }
}

/// Runs the app in the development host on a paired iPhone or iPad
/// ([`crate::ios_device`]): built for `iphoneos`, signed for the device and
/// installed there, it reaches the dev session over the local network, so
/// the session listens on every interface (as `--target ios` always has).
#[allow(clippy::too_many_arguments, reason = "the flags of `nsh run`")]
fn run_ios_device(
    entry: &Path,
    listen: crate::dev::Listen,
    release: bool,
    limits: Option<HostLimits>,
    work: &Path,
    trace: bool,
    fps: bool,
    device: &crate::ios_device::Device,
) -> anyhow::Result<()> {
    let config = crate::package::read_config(entry)?;
    let host = crate::runtime::file(crate::runtime::Platform::IphoneOs, false)?;
    let (app, id) = crate::ios_device::package(work, &host, &config)?;
    let step = ui::Step::start(format!(
        "installing the development host on {}",
        device.name
    ));
    device.install(&app)?;
    step.finish();
    let listen = if listen.host.is_loopback() {
        crate::dev::Listen {
            host: std::net::Ipv4Addr::UNSPECIFIED,
            ..listen
        }
    } else {
        listen
    };
    let session = DevSession::start(entry, listen, release, limits, None)?;
    let url = if listen.host.is_unspecified() {
        crate::ios_device::dev_server_url(device, session.server())?
    } else {
        format!(
            "ws://{}:{}{}",
            listen.host,
            session.port(),
            nsh_dev::protocol::WS_PATH
        )
    };
    let mut args = vec!["--dev-server".to_owned(), url];
    if trace {
        args.push("--trace".to_owned());
    }
    if fps {
        args.push("--fps".to_owned());
    }
    let step = ui::Step::start(format!("launching the development host on {}", device.name));
    let pid = device.launch(&id, &args, &config)?;
    step.finish();
    // Ctrl-C stops the host too, as the simulator's.
    let stoppable = ui::Stoppable::new();
    let result = session.watch(|| Ok(false));
    if let Some(pid) = pid {
        device.terminate(pid);
    }
    drop(stoppable);
    result
}

/// Starts a dev session that serves the web host and prints its address;
/// every browser that opens the page (on this machine or, at the LAN
/// address, on a phone) runs the app until the session ends. The browser
/// is the user's to open: a session that starts again (the app's Rust code
/// changed) finds its page still open, and it reloads by itself.
fn run_web(
    entry: &Path,
    listen: crate::dev::Listen,
    release: bool,
    limits: Option<HostLimits>,
) -> anyhow::Result<()> {
    // Built first in a checkout: the session serves the runtime it finds.
    crate::runtime::web(crate::runtime::WebKind::Dev, true)?.context("no web runtime")?;
    let session = DevSession::start(entry, listen, release, limits, None)?;
    session.print_web_url();
    session.watch(|| Ok(false))
}

/// The desktop portal (xdg-desktop-portal 1.19+) only serves an app
/// outside a sandbox when an `<id>.desktop` entry names it: without one,
/// global shortcuts (and the portal's other per-app services) are refused
/// with "App info not found". A package installs its entry; a run in place
/// gets a hidden one in `$XDG_DATA_HOME/applications` (`NoDisplay`, so no
/// launcher lists it) while it runs, until the value returned drops: it
/// comes before the entry of an installed package of the app, which no
/// launcher would list either. An entry the app or the user installed is
/// never touched.
fn dev_desktop_entry(id: &str, exec: &Path) -> Option<DevDesktopEntry> {
    let dir = std::env::var_os("XDG_DATA_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))?;
    match write_dev_desktop_entry(&dir.join("applications"), &run_lock(id), id, exec) {
        Ok(entry) => entry,
        Err(e) => {
            ui::warn(format!(
                "could not write {id}.desktop for the desktop portal ({e}): global shortcuts may not register"
            ));
            None
        }
    }
}

/// The desktop entry of a run in place, which goes with the last run of the
/// app: each holds a shared lock on the app's [`run_lock`] from before it
/// writes the entry, and the last one an exclusive one as it removes it.
struct DevDesktopEntry {
    path: PathBuf,
    lock: Option<fs::File>,
}

impl Drop for DevDesktopEntry {
    fn drop(&mut self) {
        // Without a lock (no such directory) nothing tells of another run.
        if let Some(lock) = &self.lock {
            let _ = lock.unlock();
            if lock.try_lock().is_err() {
                return;
            }
        }
        // An installer or the user may have put their own there.
        if fs::read_to_string(&self.path).is_ok_and(|text| text.contains(DEV_DESKTOP_MARK)) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// The file the runs of the app `id` lock, which the app looks at too
/// before it removes an entry a killed run left
/// (`crates/nsh-platform-linux/src/links.rs`).
fn run_lock(id: &str) -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|dir| !dir.is_empty())
        .map_or_else(std::env::temp_dir, PathBuf::from)
        .join(format!("nsh-run-{id}.lock"))
}

const DEV_DESKTOP_MARK: &str = "X-NSH-Development=true";

/// `arg` as the program of an `Exec` line. The line is split into words at
/// spaces and expanded for `%` codes, so a path with a space (or a quote,
/// a `$`, a `%`...) is quoted as the Desktop Entry Specification says,
/// whose escapes of a backslash apply twice: once for the string value, once
/// for the quoted argument.
fn exec_argument(arg: &str) -> String {
    const RESERVED: &[char] = &[
        ' ', '\t', '\n', '\r', '"', '\'', '\\', '>', '<', '~', '|', '&', ';', '$', '*', '?', '#',
        '(', ')', '`', '%',
    ];
    if !arg.is_empty() && !arg.contains(RESERVED) {
        return arg.to_owned();
    }
    let mut quoted = String::from("\"");
    for c in arg.chars() {
        match c {
            '"' | '`' | '$' | '\\' => {
                quoted.push('\\');
                quoted.push(c);
            }
            '%' => quoted.push_str("%%"),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    crate::package::desktop_entry_string(&quoted)
}

/// The entry in `dir`, `None` where there is one that is not a run's. `lock`
/// is the app's [`run_lock`].
fn write_dev_desktop_entry(
    dir: &Path,
    lock: &Path,
    id: &str,
    exec: &Path,
) -> anyhow::Result<Option<DevDesktopEntry>> {
    let path = dir.join(format!("{id}.desktop"));
    // Waits for a run that is removing the entry. Windows, where the tests
    // run too, locks no file opened only to append.
    let lock = fs::OpenOptions::new()
        .read(true)
        .create(true)
        .append(true)
        .open(lock)
        .ok()
        .filter(|file| file.lock_shared().is_ok());
    if let Ok(existing) = fs::read_to_string(&path)
        && !existing.contains(DEV_DESKTOP_MARK)
    {
        return Ok(None);
    }
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName={id}\nExec={}\nStartupWMClass={id}\nTerminal=false\nNoDisplay=true\n{DEV_DESKTOP_MARK}\n",
        exec_argument(&exec.to_string_lossy())
    );
    if fs::read_to_string(&path).ok().as_deref() != Some(entry.as_str()) {
        fs::create_dir_all(dir)?;
        fs::write(&path, entry)?;
    }
    Ok(Some(DevDesktopEntry { path, lock }))
}

/// Runs a Rust app (`nsh.json` `"root"`): its own runner, with no JS
/// runtime, mounts its root. Desktops run the debug runner in place (its
/// output in this terminal), Catalyst in an app bundle, the iOS simulator
/// and Android a package of it, the web the dev server's page. A change to
/// the app's Rust code ends the command with [`crate::rust_app::Restart`]:
/// `nsh` builds it again and runs it anew.
fn run_rust_app(
    entry: &Path,
    listen: crate::dev::Listen,
    target: Target,
    device: Option<&str>,
    work: &Path,
    sign: Option<&str>,
    app_args: &[String],
) -> anyhow::Result<()> {
    let app =
        crate::rust_app::current().context("nsh.json: \"root\" needs \"rust\", the app's crate")?;
    let entry = dunce::canonicalize(entry)?;
    let config = crate::package::read_config(&entry)?;
    let (name, id) = crate::package::name_and_id(&entry, &config);
    let built = crate::build::rust_root();
    // The package's `nsh` directory for the runners that run in place:
    // the crates' assets and the window's name, id, appearance and
    // activation policy.
    let resources = |dir: &Path| -> anyhow::Result<()> {
        if dir.exists() {
            fs::remove_dir_all(dir)?;
        }
        for asset in built.assets_for(Some(target.os())) {
            let dest = dir.join("assets").join(&asset.path);
            fs::create_dir_all(dest.parent().context("asset dir")?)?;
            fs::copy(&asset.source, &dest).with_context(|| format!("copy {}", asset.path))?;
        }
        fs::create_dir_all(dir)?;
        let mut info = serde_json::json!({ "name": name, "id": id });
        if let Some(appearance) = &config.appearance {
            info["appearance"] = appearance.as_str().into();
        }
        // A menu bar app on macOS (the other runners leave it).
        config.macos.add_to_app_json(&mut info);
        // The runner runs in place, outside an app bundle: the Dock shows
        // the app's icon only when the runner is given it.
        let work = crate::package::config_dir(&entry).join(".nsh");
        if target == Target::Macos {
            match config.icon_file(crate::package::PackageTarget::Macos, &work) {
                Ok(Some(icon)) => info["icon"] = icon.to_string_lossy().as_ref().into(),
                Ok(None) => {}
                Err(err) => ui::warn(format!("the app's icon: {err:#}")),
            }
        }
        // Windows reads it from the bundle, as a package's `nsh\icon.ico`.
        if target == Target::Windows {
            crate::windows::write_run_icon(&config, dir, &work);
        }
        config.add_file_types_to_app_json(&mut info);
        // The main window's launch options, as a package's `app.json`.
        if let Some(window) = &config.window {
            info["window"] = window.clone();
        }
        fs::write(dir.join("app.json"), info.to_string())?;
        Ok(())
    };
    let run = work.join("rust");
    match target {
        Target::Linux | Target::Macos | Target::Windows => {
            let runner = crate::runtime::file(target.platform(), false)?;
            let runner = if target == Target::Macos {
                let macos_assets: Vec<_> = built
                    .assets_for(Some(nsh_core::platform::Os::MacOs))
                    .cloned()
                    .collect();
                prepare_macos_dev_host(
                    &run,
                    &work.join("signed"),
                    runner,
                    &name,
                    &id,
                    sign,
                    &macos_assets,
                )?
            } else {
                match sign {
                    Some(identity) => signed_host(&runner, &work.join("signed"), identity, &id)?,
                    None => runner,
                }
            };
            let dir = run.join("run/nsh");
            resources(&dir)?;
            // A stop from here on removes the entry.
            let _stoppable = ui::Stoppable::new();
            let _entry = (target == Target::Linux)
                .then(|| dev_desktop_entry(&id, &runner))
                .flatten();
            let mut command = Command::new(&runner);
            command.env("NSH_APP_DIR", &dir);
            if cfg!(target_os = "macos") {
                // A runner that crashed must not ask to reopen its windows.
                command.args(["-ApplePersistenceIgnoreState", "YES"]);
            }
            ui::done(format!(
                "running {name} ({})",
                ui::dim("Rust, no JS runtime")
            ));
            command.args(app_args);
            run_rust_local(&app, &mut command)
        }
        Target::Catalyst => {
            let runner = crate::runtime::file(Platform::MacCatalyst, false)?;
            // Its assets go next to the runner (`resources`).
            let bundle = package_catalyst(&run.join("catalyst"), &runner, &config, &[])?;
            let macos = bundle.join("Contents/MacOS");
            // The iOS runner looks next to itself.
            resources(&macos.join("nsh"))?;
            let mut command = Command::new(macos.join("nsh-ios-host"));
            command
                .env("NSH_DEVELOPMENT", "1")
                .args(["-ApplePersistenceIgnoreState", "YES"]);
            ui::done(format!(
                "running {name} ({})",
                ui::dim("Rust, no JS runtime")
            ));
            run_rust_local(&app, &mut command)
        }
        Target::Ios => {
            let udid = simulator(device, SimulatorWindow::Front)?;
            let env = simctl_app_env(&config);
            let out = run.join("ios");
            package_for_run(
                &entry,
                crate::package::PackageTarget::IosSimulator,
                &out,
                config,
                &[],
            )?;
            let bundle = out.join(format!("{name}.app"));
            let step = ui::Step::start(format!("installing {id} in the simulator"));
            simctl(&["install", &udid, &bundle.to_string_lossy()])?;
            step.finish();
            // Its output (the app's logs) in this terminal while it runs.
            let mut command = Command::new("xcrun");
            command
                .args([
                    "simctl",
                    "launch",
                    "--console-pty",
                    "--terminate-running-process",
                ])
                .args([&udid, &id])
                .envs(env)
                .env("SIMCTL_CHILD_NSH_DEVELOPMENT", "1");
            let result = run_rust_local(&app, &mut command);
            let _ = simctl(&["terminate", &udid, &id]);
            result
        }
        Target::Android => {
            use crate::android;
            let id = android::derive_application_id(&id)?;
            let sdk = android::Sdk::find()?;
            let serial = android::device(&sdk, device)?;
            let env = android_app_env(&config);
            let out = run.join("android");
            // The device's ABI alone: each one is a build of the app's crate.
            let abi = android::preferred_abi(&serial, &android::device_abis(&sdk, &serial)?)?;
            package_for_run(
                &entry,
                crate::package::PackageTarget::Android,
                &out,
                config,
                std::slice::from_ref(&abi),
            )?;
            let apk = crate::package::android_output_path(&out, &name, "apk");
            let step = ui::Step::start(format!("installing {id} on {serial}"));
            android::install(&sdk, &serial, &apk, &id, &["-r"], android::AppData::Kept)?;
            let activity = format!("{id}/com.longbridge.nsh.AppActivity");
            let mut start = android::dev_start(&activity);
            start.extend(env.iter().map(String::as_str));
            android::wake_for_run(&sdk, &serial)?;
            android::adb(&sdk, &serial, &start)?;
            step.done(format!("launched {id} on {serial}"));
            let _stoppable = ui::Stoppable::new();
            let result = app.watch(|| Ok(false));
            let _ = android::adb(&sdk, &serial, &["shell", "am", "force-stop", &id]);
            result
        }
        Target::Web => {
            crate::rust_app::set_rust_kept_features(config.features.clone());
            crate::runtime::web(crate::runtime::WebKind::Dev, true)?.context("no web runtime")?;
            let session = DevSession::start(&entry, listen, false, None, None)?;
            session.print_web_url();
            session.watch(|| Ok(false))
        }
        Target::Gpui | Target::Tui => unreachable!("handled before Rust runner selection"),
    }
}

/// Packages the Rust app at `entry` for `target` into `out` (as `nsh
/// package` does), for `nsh run` to install; Android: for `abis`.
fn package_for_run(
    entry: &Path,
    target: crate::package::PackageTarget,
    out: &Path,
    config: crate::package::AppConfig,
    abis: &[String],
) -> anyhow::Result<()> {
    crate::package::package(crate::package::PackageOptions {
        entry,
        target,
        out,
        config,
        id: None,
        sign: None,
        profiles: &[],
        installer_sign: None,
        keystore: None,
        abis,
        format: crate::android::Format::Apk,
        arch: None,
        run: false,
        device: None,
        asset_url: None,
        shared_runtime: false,
        development: true,
    })
}

/// Runs `command` (a Rust app's runner, its output in this terminal) until
/// it ends or the app's Rust code changes.
fn run_rust_local(app: &crate::rust_app::RustApp, command: &mut Command) -> anyhow::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP);
    }
    let mut child = command
        .stdin(Stdio::null())
        .spawn()
        .with_context(|| format!("launch {}", command.get_program().to_string_lossy()))?;
    #[cfg(windows)]
    let _job = KillOnClose::assign(&child);
    let stoppable = ui::Stoppable::new();
    let result = app.watch(|| match child.try_wait()? {
        Some(status) if status.success() => Ok(true),
        Some(status) => bail!("the app exited with {status}"),
        None => Ok(false),
    });
    let _ = child.kill();
    let _ = child.wait();
    drop(stoppable);
    result
}

/// Checks the terminal scale at the CLI/configuration boundary.
pub(crate) fn parse_points_per_cell(value: &str) -> Result<String, String> {
    let valid = value.split_once('x').is_some_and(|(width, height)| {
        [width, height]
            .into_iter()
            .all(|part| part.parse::<f32>().is_ok_and(|n| n.is_finite() && n > 0.0))
    });
    if !valid {
        return Err("points per Cell must be WIDTHxHEIGHT with finite, positive dimensions".into());
    }
    Ok(value.to_owned())
}

fn run_tui(
    entry: &Path,
    listen: crate::dev::Listen,
    release: bool,
    flags: HostFlags,
    work: &Path,
) -> anyhow::Result<()> {
    let HostFlags {
        limits,
        trace,
        fps,
        points_per_cell,
        app_args: _,
        sign: _,
    } = flags;
    let config = crate::package::read_config(entry)?;
    let cells = points_per_cell
        .as_deref()
        .or(config.tui.points_per_cell.as_deref())
        .unwrap_or("8x16");
    parse_points_per_cell(cells).map_err(anyhow::Error::msg)?;
    fs::create_dir_all(work)?;
    let path = work.join("tui.log");
    let building = ui::Step::start(format!("building {}", ui::path(entry)));
    let session = DevSession::start(entry, listen, release, limits, None)?;
    building.finish();
    // A Rust root also uses the development host, which receives the Root event.
    let host = crate::runtime::test_host(Platform::Tui)?;
    // Preparation stays visible until the host takes over the terminal. From
    // here, diagnostics belong in the panel so they cannot overwrite its UI.
    let _terminal_logs = ui::LogFile::open(&path)?;
    let diagnostics = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?;
    let mut command = Command::new(host);
    command
        .env("NSH_DEV_APP_DIR", work.parent().context("app directory")?)
        .args([
            "--dev-server",
            &session.local_url(),
            "--points-per-cell",
            cells,
        ])
        .arg("--log-file")
        .arg(&path)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(diagnostics);
    if fps {
        command.arg("--fps");
    }
    if trace {
        command.arg("--trace");
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP);
    }
    let _stoppable = ui::Stoppable::new();
    let mut child = command
        .spawn()
        .context("launch the terminal development host")?;
    #[cfg(windows)]
    let _job = KillOnClose::assign(&child);
    let result = session.watch(|| match child.try_wait()? {
        Some(status) if status.success() => Ok(true),
        Some(status) => bail!(
            "the terminal host exited with {status}; see {}",
            path.display()
        ),
        None => Ok(false),
    });
    if !matches!(child.try_wait(), Ok(Some(_))) {
        // Let the host leave raw mode and the alternate screen before ending it.
        #[cfg(unix)]
        // SAFETY: this is the live child owned by this invocation.
        unsafe {
            libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
        }
        #[cfg(windows)]
        // SAFETY: the child was started in its own console process group.
        unsafe {
            windows_sys::Win32::System::Console::GenerateConsoleCtrlEvent(
                windows_sys::Win32::System::Console::CTRL_BREAK_EVENT,
                child.id(),
            );
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while matches!(child.try_wait(), Ok(None)) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        if !matches!(child.try_wait(), Ok(Some(_))) {
            let _ = child.kill();
        }
    }
    let _ = child.wait();
    result
}

/// Runs `command`, a host in a window on this machine, until its window
/// closes or the session ends; `what` names it when it fails.
fn run_local(session: &DevSession, command: &mut Command, what: &str) -> anyhow::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // Out of the console's Ctrl-C: this command stops the host itself,
        // so that a stop is not taken for the host failing.
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP);
    }
    // Its own output is kept for when it fails.
    let (mut child, output) = ui::quiet(command)
        .with_context(|| format!("launch {}", command.get_program().to_string_lossy()))?;
    // Windows ends a child with its parent only in a job: the host goes
    // with this command however it ends (closed console, killed).
    #[cfg(windows)]
    let _job = KillOnClose::assign(&child);
    // A host left running would open a second window next time: Ctrl-C and
    // SIGTERM close it too.
    let stoppable = ui::Stoppable::new();
    // A host's first start after an install can take seconds (the system
    // checking a new executable, GTK's caches).
    session.until_connected(format!("starting {what}"));
    let result = session.watch(|| match child.try_wait()? {
        Some(status) if status.success() => Ok(true),
        Some(status) => Err(ui::failure(
            format!("{what} exited with {status}"),
            output.text(),
        )),
        None => Ok(false),
    });
    let _ = child.kill();
    let _ = child.wait();
    drop(stoppable);
    result
}

/// A job object that ends its processes when it closes: when dropped, or
/// with this process, however it ends.
#[cfg(windows)]
pub(crate) struct KillOnClose(windows_sys::Win32::Foundation::HANDLE);

// SAFETY: a job's handle is the process's: any thread may use and close it.
#[cfg(windows)]
unsafe impl Send for KillOnClose {}

// SAFETY: as above; a shared one is only held.
#[cfg(windows)]
unsafe impl Sync for KillOnClose {}

#[cfg(windows)]
impl KillOnClose {
    /// Puts `child` in a new such job; `None` (the child then outlives a
    /// killed parent, as without it) if Windows refuses.
    pub(crate) fn assign(child: &std::process::Child) -> Option<KillOnClose> {
        use std::os::windows::io::AsRawHandle as _;

        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };

        // SAFETY: an unnamed job with default security; the handle is
        // owned by the returned value, which closes it.
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            return None;
        }
        let job = KillOnClose(job);
        // SAFETY: zeroed is a valid "no limits" value of this plain C
        // structure.
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `info` is the structure the information class names, with
        // its size; `child`'s handle is open while it is borrowed.
        let ok = unsafe {
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                std::mem::size_of_val(&info) as u32,
            ) != 0
                && AssignProcessToJobObject(job.0, child.as_raw_handle()) != 0
        };
        ok.then_some(job)
    }
}

#[cfg(windows)]
impl Drop for KillOnClose {
    fn drop(&mut self) {
        // SAFETY: the job handle this value owns, closed once.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
    }
}

/// Starts a dev session, builds and installs the Android dev host (when
/// it changed) on `device`, forwards the dev server port to the device and
/// starts the host.
#[allow(
    clippy::too_many_arguments,
    reason = "the flags of `nsh run --target android`, one each"
)]
fn run_android(
    entry: &Path,
    listen: crate::dev::Listen,
    release: bool,
    limits: Option<HostLimits>,
    work: &Path,
    trace: bool,
    fps: bool,
    sdk: &crate::android::Sdk,
    device: &AndroidDevice,
) -> anyhow::Result<()> {
    use crate::android;
    let serial = &device.serial;
    let config = crate::package::read_config(entry)?;
    let app_id = config
        .id
        .as_deref()
        .map(android::derive_application_id)
        .transpose()?;
    let package = app_id.as_deref().unwrap_or(BUNDLE_ID);
    // As on iOS: the host of a previous session must not connect first.
    let _ = android::adb(sdk, serial, &["shell", "am", "force-stop", package]);
    let session = DevSession::start(entry, listen, release, limits, app_id.as_deref())?;
    let abis = android::dev_abis(sdk, serial)?;
    let runtime = crate::runtime::android(true, true, &abis)?;
    install_android_host(
        sdk,
        serial,
        work,
        &runtime,
        &abis,
        AndroidHost::App(&AndroidHostConfig {
            package,
            label: dev_host_name(&config),
            icon: config
                .android_icon()
                .filter(|&icon| android_icon_found(icon)),
            android: &config.android,
            target_sdk: config.android.target_sdk()?,
            min_sdk: config.android.min_sdk()?,
            screen_orientation: config.android.screen_orientation()?,
            extract_native_libs: config.android.extract_native_libs,
            schemes: &config.schemes,
            uses_cleartext_traffic: config.android.uses_cleartext_traffic,
        }),
    )?;
    let route = android::DevRoute::for_run(sdk, serial)?;
    // Hold Stoppable even without an `adb reverse` rule (e.g. `apksim`), so
    // Ctrl-C / SIGTERM lets us stop the host app before exiting.
    let _stoppable = ui::Stoppable::new();
    // The device reaches the dev server on 127.0.0.1 directly (apksim /
    // droidsim) or through `adb reverse`, until the run ends.
    let _reverse = route.forward(sdk, serial, session.port())?;
    let url = session.loopback_url();
    let activity = format!("{package}/com.longbridge.nsh.DevActivity");
    let mut start = android::dev_start(&activity);
    start.extend(["--es", "url", &url]);
    if trace {
        start.extend(["--ez", "trace", "true"]);
    }
    let env = android_app_env(&config);
    start.extend(env.iter().map(String::as_str));
    if fps {
        start.extend(ANDROID_FPS_EXTRA);
    }
    let step = ui::Step::start("launching the development host");
    android::wake_for_run(sdk, serial)?;
    android::adb(sdk, serial, &start)?;
    step.finish();
    let result = session.watch(|| Ok(false));
    let _ = android::adb(sdk, serial, &["shell", "am", "force-stop", package]);
    result
}

/// What one app gives the Android development host it runs in.
pub(crate) struct AndroidHostConfig<'a> {
    /// The package the host is installed as.
    package: &'a str,
    /// The name the launcher shows ([`dev_host_name`]).
    label: &'a str,
    /// The launcher icon (`nsh.json` `icon`'s for Android), if any.
    icon: Option<crate::android::Icon<'a>>,
    /// The app's manifest entries, libraries and placeholder values.
    android: &'a crate::package::AndroidConfig,
    /// `nsh.json` `android.targetSdk`: the host compiles against it when it
    /// is newer than its own.
    pub(crate) target_sdk: u32,
    /// `nsh.json` `android.minSdk`: the host runs on the API levels the
    /// app does, so the app's Java libraries that need a later Android than
    /// the runtime's minimum go in as they do in its package.
    pub(crate) min_sdk: u32,
    /// `nsh.json` `android.screenOrientation`: the orientation declared on
    /// the host's `<activity>` (`android:screenOrientation`).
    pub(crate) screen_orientation: Option<&'a str>,
    /// `nsh.json` `android.extractNativeLibs`: when set, the development host
    /// follows the app's native-library extraction setting (so apps that run
    /// bundled native executables from `nativeLibraryDir` work under `nsh run`
    /// too).
    pub(crate) extract_native_libs: Option<bool>,
    /// `nsh.json` `schemes`: the host opens for their links, as the
    /// packaged app does, so a flow that comes back through one (a sign-in
    /// redirect) reaches the app in development too.
    pub(crate) schemes: &'a [String],
    /// `nsh.json` `android.usesCleartextTraffic`: when false (the default),
    /// the host allows plain HTTP only to `127.0.0.1` for the dev server;
    /// when true, it sets `android:usesCleartextTraffic="true"` as the
    /// packaged app does.
    pub(crate) uses_cleartext_traffic: bool,
}

/// A run uses the app's settings. A shared test host has no app settings
/// and its server address depends on the device.
#[derive(Clone, Copy)]
pub(crate) enum AndroidHost<'a> {
    App(&'a AndroidHostConfig<'a>),
    Test(crate::android::DevRoute),
}

impl<'a> AndroidHost<'a> {
    fn app(self) -> Option<&'a AndroidHostConfig<'a>> {
        match self {
            Self::App(config) => Some(config),
            Self::Test(_) => None,
        }
    }

    fn cleartext(self) -> crate::android::Cleartext {
        use crate::android::{Cleartext, DevRoute};
        match self {
            Self::App(config) if config.uses_cleartext_traffic => Cleartext::Any,
            Self::App(_) => Cleartext::Dev(DevRoute::Reverse),
            Self::Test(route) => Cleartext::Dev(route),
        }
    }
}

/// Merge once so the build stamp and the APK use the same entries. The
/// shared test host takes only its crates' declarations.
fn android_host_manifest(
    app: Option<&crate::package::AndroidConfig>,
    meta: &crate::module_meta::ModuleMeta,
) -> anyhow::Result<crate::package::AndroidConfig> {
    let mut android = app.cloned().unwrap_or_default();
    android.permissions = android.permissions()?;
    android.features = android.features()?;
    meta.apply_android(&mut android)?;
    Ok(android)
}

/// The build stamp for the Android development host APK: changes whenever the
/// runtime, crate metadata, Java libraries, or host-affecting `nsh.json`
/// settings change.
fn android_host_version(
    mut version: String,
    android: &crate::package::AndroidConfig,
    host: AndroidHost<'_>,
) -> String {
    let app = host.app();
    let package = app.map_or(BUNDLE_ID, |app| app.package);
    if package != BUNDLE_ID {
        version.push_str(&format!("\npackage {package}"));
    }
    let label = app.map_or(APP_NAME, |app| app.label);
    if label != APP_NAME {
        version.push_str(&format!("\nlabel {label}"));
    }
    if let Some(icon) = app.and_then(|app| app.icon) {
        version.push_str(&format!("\nicon {}", android_icon_version(icon)));
    }
    if !android.permissions.is_empty() {
        let permissions: Vec<String> = android.permissions.iter().map(|p| p.stamp()).collect();
        version.push_str(&format!("\npermissions {permissions:?}"));
    }
    if !android.features.is_empty() {
        version.push_str(&format!("\nfeatures {:?}", android.features));
    }
    // When libraries are present, app vs crate provenance changes how AAR
    // `<uses-permission>` entries merge (app wins; crates widen/clash).
    if !android.libraries.is_empty() && !android.crate_permission_owners.is_empty() {
        let owners: Vec<&str> = android
            .crate_permission_owners
            .keys()
            .map(String::as_str)
            .collect();
        version.push_str(&format!("\ncratePermissions {owners:?}"));
    }
    for (section, entries) in [
        ("queries", &android.queries),
        ("application", &android.application),
    ] {
        if !entries.is_empty() {
            version.push_str(&format!("\n{section} {entries:?}"));
        }
    }
    for library in &android.libraries {
        let sha256 = crate::android::file_sha256(&library.path).unwrap_or_default();
        version.push_str(&format!("\n{} {sha256}", library.path.display()));
        if let Some(owner) = &library.owner {
            version.push_str(&format!(" ({owner})"));
        }
    }
    let target_sdk = app.map_or(crate::android::DEFAULT_TARGET_SDK, |app| {
        app.target_sdk.max(crate::android::DEFAULT_TARGET_SDK)
    });
    if target_sdk != crate::android::DEFAULT_TARGET_SDK {
        version.push_str(&format!("\ntargetSdk {target_sdk}"));
    }
    let min_sdk = app.map_or(crate::android::MIN_SDK, |app| app.min_sdk);
    if min_sdk != crate::android::MIN_SDK {
        version.push_str(&format!("\nminSdk {min_sdk}"));
    }
    if let Some(orientation) = app.and_then(|app| app.screen_orientation) {
        version.push_str(&format!("\nscreenOrientation {orientation}"));
    }
    if let Some(extract) = app.and_then(|app| app.extract_native_libs) {
        version.push_str(&format!("\nextractNativeLibs {extract}"));
    }
    for (name, value) in &android.manifest_placeholders {
        version.push_str(&format!("\n${{{name}}}={value}"));
    }
    let schemes = app.map_or(&[][..], |app| app.schemes);
    if !schemes.is_empty() {
        version.push_str(&format!("\nschemes {}", schemes.join(" ")));
    }
    version.push_str("\ncleartext ");
    version.push_str(host.cleartext().stamp());
    version
}

/// The PNGs of the launcher icon `icon`.
fn android_icon_files(icon: crate::android::Icon<'_>) -> Vec<&Path> {
    use crate::android::{Icon, IconBackground};
    match icon {
        Icon::Image(path) => vec![path],
        Icon::Adaptive(adaptive) => {
            let mut files = vec![adaptive.foreground.as_path()];
            if let IconBackground::Image(path) = &adaptive.background {
                files.push(path);
            }
            files.extend(adaptive.monochrome.as_deref());
            files
        }
    }
}

/// Whether the files of the app's launcher icon `icon` are there: the
/// development host does without one that is not, with a warning, as the
/// desktop hosts do, rather than stop the run (a package refuses it).
fn android_icon_found(icon: crate::android::Icon<'_>) -> bool {
    let missing: Vec<_> = android_icon_files(icon)
        .into_iter()
        .filter(|path| !path.is_file())
        .map(|path| path.display().to_string())
        .collect();
    if !missing.is_empty() {
        ui::warn(format!(
            "the app's icon (nsh.json icon): no {}; the development host keeps its own",
            missing.join(", ")
        ));
    }
    missing.is_empty()
}

/// Identifies the launcher icon `icon` by its PNGs' contents and its
/// background color, so the host is built again when it changes.
fn android_icon_version(icon: crate::android::Icon<'_>) -> String {
    let mut version: Vec<String> = android_icon_files(icon)
        .into_iter()
        .map(|path| {
            let sha256 = crate::android::file_sha256(path).unwrap_or_default();
            format!("{} {sha256}", path.display())
        })
        .collect();
    if let crate::android::Icon::Adaptive(adaptive) = icon
        && let crate::android::IconBackground::Color(color) = &adaptive.background
    {
        version.push(format!("{color:?}"));
    }
    version.join("; ")
}

/// Builds the Android development host (when its runtime changed) into
/// `work` and installs it on device `serial` (when the device does not have
/// this build). It takes the runtime's libraries for `abis` (empty: every
/// one the runtime has). For a run, the Java libraries of the app's
/// `nsh.json` precede those of its crates.
pub(crate) fn install_android_host(
    sdk: &crate::android::Sdk,
    serial: &str,
    work: &Path,
    runtime: &Path,
    abis: &[String],
    host: AndroidHost<'_>,
) -> anyhow::Result<()> {
    use crate::android::{self, Apk, Signing};
    let apk_path = work.join("android/NshDev.apk");
    fs::create_dir_all(apk_path.parent().context("apk dir")?)?;
    let stamp = work.join("android/runtime.stamp");
    let app = host.app();
    let package = app.map_or(BUNDLE_ID, |app| app.package);
    // Apps can share the same host package on a device. Its install time
    // tells whether the host there is still the one this app installed.
    let installed = work.join("android/installed");
    // What the app's crates declare for the manifest (the apps they start,
    // their components) and the Java libraries they list: part of the
    // build, as the runtime is.
    let meta = crate::module_meta::for_android_dev_host("aarch64-linux-android");
    let manifest = android_host_manifest(app.map(|app| app.android), &meta)?;
    // The platform the host compiles against: the app's, when newer, which
    // its libraries may need (`minCompileSdk`).
    let target_sdk = app.map_or(android::DEFAULT_TARGET_SDK, |app| {
        app.target_sdk.max(android::DEFAULT_TARGET_SDK)
    });
    // The oldest API level it runs on: the app's (no higher than the level
    // it targets, so no higher than the host's either).
    let min_sdk = app.map_or(android::MIN_SDK, |app| app.min_sdk);
    let screen_orientation = app.and_then(|app| app.screen_orientation);
    let extract_native_libs = app.and_then(|app| app.extract_native_libs);
    let placeholders = app.map(|_| &manifest.manifest_placeholders);
    // The manifest's intent filters: another app's schemes need a new host.
    let schemes = app.map_or(&[][..], |app| app.schemes);
    let version = android_host_version(runtime_version(runtime, abis)?, &manifest, host);
    let built =
        apk_path.exists() && fs::read_to_string(&stamp).ok().as_deref() == Some(version.as_str());
    if !built {
        let step = ui::Step::start("building the Android development host");
        android::build_apk(
            sdk,
            &Apk {
                package,
                label: app.map_or(APP_NAME, |app| app.label),
                localized_labels: &Default::default(),
                version_name: "0.1.0",
                version_code: 1,
                target_sdk,
                min_sdk,
                screen_orientation,
                activity: "com.longbridge.nsh.DevActivity",
                dev: true,
                cleartext: host.cleartext(),
                backup: true,
                extract_native_libs,
                notifications: true,
                // The host runs any app: its pages may capture media.
                microphone: true,
                camera: true,
                request_install_packages: false,
                libraries: &manifest.libraries,
                library_cache: &work.join("android/libraries"),
                manifest_placeholders: placeholders,
                permissions: &manifest.permissions,
                permission_owners: Some(&manifest.crate_permission_owners),
                features: &manifest.features,
                queries: &manifest.queries,
                application: &manifest.application,
                schemes,
                share_mime_types: &[],
                links: &[],
                rust: false,
                dark: false,
                fixed_appearance: false,
                runtime,
                abis,
                icon: app.and_then(|app| app.icon),
                launch_screen: None,
                assets: Vec::new(),
                sounds: Vec::new(),
                res: None,
                signing: Signing::Debug,
            },
            &apk_path,
        )?;
        step.done("built the Android development host");
        // Until it is installed, no device has this build.
        let _ = fs::remove_file(&installed);
        fs::write(&stamp, &version)?;
    }
    let on_device = |sdk: &android::Sdk| {
        installed_host(sdk, serial, package).map(|time| format!("{serial} {time}"))
    };
    let current = fs::read_to_string(&installed).ok();
    if current.is_none() || current != on_device(sdk) {
        let step = ui::Step::start(format!("installing it on {serial}"));
        // An app's package can already hold its data.
        let data = if package == BUNDLE_ID {
            android::AppData::Disposable
        } else {
            android::AppData::Kept
        };
        android::install(sdk, serial, &apk_path, package, &["-r", "-t"], data)?;
        step.done(format!(
            "installed the Android development host on {serial}"
        ));
        match on_device(sdk) {
            Some(record) => fs::write(&installed, record)?,
            None => {
                let _ = fs::remove_file(&installed);
            }
        }
    }
    Ok(())
}

/// When the development host on device `serial` was installed or last
/// updated (`dumpsys package`), if it is there.
fn installed_host(sdk: &crate::android::Sdk, serial: &str, package: &str) -> Option<String> {
    let text = crate::android::adb(sdk, serial, &["shell", "dumpsys", "package", package]).ok()?;
    text.lines()
        .find_map(|line| line.trim().strip_prefix("lastUpdateTime="))
        .map(str::to_owned)
}

/// Identifies a runtime build: the sizes and times of its files.
fn runtime_version(runtime: &Path, abis: &[String]) -> anyhow::Result<String> {
    let mut parts = Vec::new();
    let mut files = vec![runtime.join("classes.dex")];
    for entry in fs::read_dir(runtime.join("lib"))? {
        let dir = entry?.path();
        // Libraries of other ABIs left from earlier runs are not in the APK.
        if !abis.is_empty()
            && !dir
                .file_name()
                .is_some_and(|abi| abis.iter().any(|a| a.as_str() == abi))
        {
            continue;
        }
        files.push(dir.join("libnsh.so"));
    }
    for file in files {
        if let Ok(meta) = fs::metadata(&file) {
            let modified = meta
                .modified()?
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            parts.push(format!("{}:{}:{modified}", file.display(), meta.len()));
        }
    }
    Ok(parts.join("\n"))
}

/// Creates (or refreshes) `<work>/NshDev.app` around the host binary, with
/// the `ios.infoPlist` keys and languages of the app whose `nsh.json` is
/// `config` (`locales`, `ios.infoPlistStrings`), and `assets` in
/// `Contents/Resources/nsh/assets/`.
fn package_catalyst(
    work: &Path,
    host: &Path,
    config: &crate::package::AppConfig,
    assets: &[crate::build::Asset],
) -> anyhow::Result<PathBuf> {
    let app = work.join(format!("{APP_NAME}.app"));
    let contents = app.join("Contents");
    let macos = contents.join("MacOS");
    fs::create_dir_all(&macos)?;
    let meta = crate::module_meta::for_dev_host(
        crate::runtime::MAC_CATALYST_TRIPLE,
        crate::module_meta::Platform::Ios,
    );
    let strings = dev_host_strings(config, &meta)?;
    let localized = localized_files(&strings);
    fs::write(
        contents.join("Info.plist"),
        dev_host_info(info_plist(Target::Catalyst), &meta, config, &strings)?,
    )?;
    crate::apple::write_localized_info(&contents.join("Resources"), &localized)?;
    install_binary(
        host,
        &macos.join("nsh-ios-host"),
        &app.with_extension("binary"),
    )?;
    // Registered crate assets, where `NSBundle` finds them as in a package
    // (`Contents/Resources/nsh/assets/`). The bundle is not signed.
    let rel_assets = Path::new(&format!("{APP_NAME}.app")).join("Contents/Resources/nsh/assets");
    sync_dev_host_assets(work, &rel_assets, assets, || Ok(()))?;
    Ok(app)
}

/// Wraps the macOS development host in `<work>/macos/NshDev.app` when crates
/// ship macOS assets so `NSBundle` finds `Contents/Resources/nsh/assets/`;
/// otherwise cleans any prior bundle and runs the host in place (or signed).
fn prepare_macos_dev_host(
    work: &Path,
    signed_dir: &Path,
    host: PathBuf,
    name: &str,
    id: &str,
    sign: Option<&str>,
    assets: &[crate::build::Asset],
) -> anyhow::Result<PathBuf> {
    if !assets.is_empty() {
        return Ok(package_macos_dev(work, &host, name, id, sign, assets)?.1);
    }
    let rel_app = Path::new("macos").join(format!("{APP_NAME}.app"));
    ensure_no_symlinks(work, &rel_app.join("Contents/Resources/nsh/assets"))?;
    let app = work.join(&rel_app);
    for ext in ["binary", "signing"] {
        let _ = fs::remove_file(app.with_extension(ext));
    }
    if app.symlink_metadata().is_ok() {
        remove_tree_no_symlinks(&app)?;
    }
    match sign {
        Some(identity) => signed_host(&host, signed_dir, identity, id),
        None => Ok(host),
    }
}

/// Creates (or refreshes) `<work>/macos/NshDev.app` with registered crate
/// assets in `Contents/Resources/nsh/assets/`, signed before launch. Uses
/// [`BUNDLE_ID`] when ad-hoc signed and `id` when `--sign` sets an identity.
fn package_macos_dev(
    work: &Path,
    host: &Path,
    name: &str,
    id: &str,
    sign: Option<&str>,
    assets: &[crate::build::Asset],
) -> anyhow::Result<(PathBuf, PathBuf)> {
    package_macos_dev_with(work, host, name, id, sign, assets, |app, sign, id| {
        let Some(identity) = sign else {
            return crate::package::codesign(app, "-", None);
        };
        let step = ui::Step::start(format!("signing the development host as {identity}"));
        let out = Command::new("codesign")
            .args(dev_host_codesign_args(app, identity, id))
            .stdout(Stdio::null())
            .output()
            .context("run codesign")?;
        if !out.status.success() {
            bail!(
                "codesign failed for {}: {}",
                app.display(),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        step.finish();
        Ok(())
    })
}

fn package_macos_dev_with(
    work: &Path,
    host: &Path,
    name: &str,
    id: &str,
    sign: Option<&str>,
    assets: &[crate::build::Asset],
    sign_app: impl FnOnce(&Path, Option<&str>, &str) -> anyhow::Result<()>,
) -> anyhow::Result<(PathBuf, PathBuf)> {
    let exe_name = host
        .file_name()
        .and_then(|n| n.to_str())
        .context("the host's file name")?;
    let rel_app = Path::new("macos").join(format!("{APP_NAME}.app"));
    ensure_no_symlinks(work, &rel_app.join("Contents/MacOS"))?;
    ensure_no_symlinks(work, &rel_app.join("Contents/Resources"))?;
    let app = work.join(&rel_app);
    let contents = app.join("Contents");
    fs::create_dir_all(contents.join("MacOS"))?;
    fs::create_dir_all(contents.join("Resources"))?;
    let unsign = || match fs::remove_dir_all(contents.join("_CodeSignature")) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    };
    let bundle_id = sign.map_or(BUNDLE_ID, |_| id);
    let dict: plist::Dictionary = [
        ("CFBundleExecutable", exe_name),
        ("CFBundleIdentifier", bundle_id),
        ("CFBundleName", name),
        ("CFBundlePackageType", "APPL"),
        ("CFBundleShortVersionString", "0.1.0"),
        ("CFBundleVersion", "1"),
    ]
    .into_iter()
    .chain(
        crate::package::WEB_MEDIA_USAGE_DESCRIPTIONS
            .iter()
            .map(|(_, k, v)| (*k, *v)),
    )
    .map(|(k, v)| (k.to_owned(), plist::Value::String(v.to_owned())))
    .collect();
    let mut info = Vec::new();
    plist::Value::Dictionary(dict).to_writer_xml(&mut info)?;
    let plist_path = contents.join("Info.plist");
    let info_changed = fs::read(&plist_path).ok().as_deref() != Some(info.as_slice());
    if info_changed {
        unsign()?;
        fs::write(&plist_path, &info)?;
    }
    let exe = contents.join("MacOS").join(exe_name);
    let installed = install_binary(host, &exe, &app.with_extension("binary"))?;
    if installed {
        unsign()?;
    }
    let rel_assets = rel_app.join("Contents/Resources/nsh/assets");
    let assets_changed = sync_dev_host_assets(work, &rel_assets, assets, unsign)?;
    let stamp_file = app.with_extension("signing");
    let stamp = format!("{}\n{bundle_id}", sign.unwrap_or("-"));
    let sign_changed = fs::read_to_string(&stamp_file).ok().as_deref() != Some(stamp.as_str());
    if installed
        || info_changed
        || assets_changed
        || sign_changed
        || !contents.join("_CodeSignature").exists()
    {
        let _ = fs::remove_file(&stamp_file);
        unsign()?;
        sign_app(&app, sign, bundle_id)?;
        fs::write(&stamp_file, &stamp)?;
    }
    Ok((app, exe))
}

/// Creates (or refreshes) `<work>/ios/NshDev.app`, a flat iOS app bundle,
/// signed ad hoc (the simulator requires a signature), with the
/// `ios.infoPlist` keys and languages of the app whose `nsh.json` is
/// `config`, as [`package_catalyst`], its `ios.entitlements`,
/// `ios.extensions` and registered crate assets (`nsh/assets/`).
pub(crate) fn package_ios(
    work: &Path,
    host: &Path,
    config: &crate::package::AppConfig,
) -> anyhow::Result<PathBuf> {
    let meta = crate::module_meta::for_dev_host(
        crate::runtime::IOS_SIMULATOR_TRIPLE,
        crate::module_meta::Platform::Ios,
    );
    let embedded_entitlements = crate::rust_app::current().is_some();
    let assets = crate::build::crate_assets_for(nsh_core::platform::Os::Ios);
    package_ios_with(
        work,
        "ios",
        host,
        config,
        dev_host_id(config.id.as_deref()),
        &meta,
        embedded_entitlements,
        &plist::Dictionary::new(),
        &assets,
        |app, extensions, entitlements_file| {
            // The app's signature seals its extensions': they
            // are signed first.
            crate::app_extensions::sign_ad_hoc(extensions, &work.join("ios"))?;
            crate::package::codesign(
                app,
                "-",
                entitlements_file.exists().then_some(entitlements_file),
            )
        },
    )
}

/// [`package_ios`] in `<work>/<dir>`, as bundle `id`, with the `Info.plist`
/// keys `keys` on top (a device's: [`crate::ios_device::package`]), signed
/// by `sign`.
#[allow(
    clippy::too_many_arguments,
    reason = "the simulator's and the device's differences"
)]
pub(crate) fn package_ios_with(
    work: &Path,
    dir: &str,
    host: &Path,
    config: &crate::package::AppConfig,
    id: &str,
    meta: &crate::module_meta::ModuleMeta,
    embedded_entitlements: bool,
    keys: &plist::Dictionary,
    assets: &[crate::build::Asset],
    sign: impl FnOnce(&Path, &[crate::app_extensions::Embedded], &Path) -> anyhow::Result<()>,
) -> anyhow::Result<PathBuf> {
    let rel_app = Path::new(dir).join(format!("{APP_NAME}.app"));
    ensure_no_symlinks(work, &rel_app)?;
    let app = work.join(&rel_app);
    fs::create_dir_all(&app)?;
    // The signature seals the Info.plist, localized strings and registered
    // crate assets: invalidate it before the first change so a failure in
    // between is always signed again.
    let unsign = || match fs::remove_dir_all(app.join("_CodeSignature")) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    };
    let plist = app.join("Info.plist");
    let strings = dev_host_strings(config, meta)?;
    let localized = localized_files(&strings);
    let info = dev_host_info(info_plist(Target::Ios), meta, config, &strings)?;
    let (info, icon_changed) = as_the_app(info, config, id, keys, &app, &work.join(dir))?;
    let info_changed = fs::read_to_string(&plist).ok().as_deref() != Some(info.as_str());
    if info_changed {
        unsign()?;
        fs::write(&plist, &info)?;
    }
    let strings_changed = crate::apple::write_localized_info(&app, &localized)?;
    let installed = install_binary(
        host,
        &app.join("nsh-ios-host"),
        &app.with_extension("binary"),
    )?;
    if installed || icon_changed || strings_changed {
        unsign()?;
    }
    let assets_changed = sync_dev_host_assets(work, &rel_app.join("nsh/assets"), assets, unsign)?;
    let (extensions, extensions_changed) = dev_host_extensions(config, &app, &info)?;
    // When the simulator host was built through `RustApp`, it already embeds
    // the unified simulated entitlements in Mach-O `__TEXT,__entitlements`.
    // Passing `--entitlements` to ad-hoc `codesign` would split entitlements
    // across two stores and fail AMFI on restricted keys (such as
    // `keychain-access-groups` or `aps-environment`) on Apple Silicon
    // simulators. Prebuilt pure-TSX hosts keep signing with `--entitlements`.
    let entitlements_file = work.join(dir).join(format!("{APP_NAME}.entitlements"));
    let entitlements_changed = if embedded_entitlements {
        fs::remove_file(&entitlements_file).is_ok()
    } else {
        let entitlements = config.ios.entitlements(crate::apple::ApplePlatform::Ios)?;
        if entitlements.is_empty() {
            fs::remove_file(&entitlements_file).is_ok()
        } else {
            let mut xml = Vec::new();
            plist::Value::Dictionary(entitlements).to_writer_xml(&mut xml)?;
            let changed = fs::read(&entitlements_file).ok() != Some(xml.clone());
            if changed {
                fs::write(&entitlements_file, &xml)?;
            }
            changed
        }
    };
    if installed
        || info_changed
        || icon_changed
        || strings_changed
        || assets_changed
        || extensions_changed
        || entitlements_changed
        || !app.join("_CodeSignature").exists()
    {
        unsign()?;
        sign(&app, &extensions, &entitlements_file)?;
    }
    Ok(app)
}

/// Synchronizes registered crate `assets` into `<base>/<rel_assets>`, checking
/// every segment under `base` for symlinks, comparing real file bytes to skip
/// unchanged runs, and calling `before_mutate` before the first write or delete.
fn sync_dev_host_assets(
    base: &Path,
    rel_assets: &Path,
    assets: &[crate::build::Asset],
    before_mutate: impl FnOnce() -> std::io::Result<()>,
) -> anyhow::Result<bool> {
    ensure_no_symlinks(base, rel_assets)?;
    let assets_dir = base.join(rel_assets);
    let mut expected = std::collections::BTreeMap::new();
    for asset in assets {
        let rel = relative_asset_path(&asset.path)?;
        if expected
            .insert(rel.clone(), asset.source.as_path())
            .is_some()
        {
            bail!(
                "duplicate asset path in development host: {}",
                rel.display()
            );
        }
    }
    if expected.is_empty() {
        if assets_dir.symlink_metadata().is_err() {
            return Ok(false);
        }
        before_mutate()?;
        remove_tree_no_symlinks(&assets_dir)?;
        if let Some(parent) = assets_dir.parent() {
            let _ = fs::remove_dir(parent);
        }
        return Ok(true);
    }
    if dev_host_assets_equal(&assets_dir, &expected)? {
        return Ok(false);
    }
    before_mutate()?;
    if assets_dir.symlink_metadata().is_ok() {
        remove_tree_no_symlinks(&assets_dir)?;
    }
    let copy = (|| -> anyhow::Result<()> {
        fs::create_dir_all(&assets_dir)?;
        for (rel, source) in &expected {
            let dest = assets_dir.join(rel);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut reader = fs::File::open(source)
                .with_context(|| format!("open asset {} ({})", rel.display(), source.display()))?;
            let mut writer = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&dest)
                .with_context(|| format!("create asset {}", dest.display()))?;
            std::io::copy(&mut reader, &mut writer)
                .with_context(|| format!("copy asset {}", rel.display()))?;
        }
        Ok(())
    })();
    if let Err(err) = copy {
        let _ = remove_tree_no_symlinks(&assets_dir);
        return Err(err);
    }
    Ok(true)
}

fn ensure_no_symlinks(base: &Path, rel: &Path) -> anyhow::Result<()> {
    let mut cur = base.to_path_buf();
    for comp in rel.components() {
        cur.push(comp);
        match fs::symlink_metadata(&cur) {
            Ok(meta) if meta.file_type().is_symlink() => {
                bail!(
                    "refusing symlink in development host path: {}",
                    cur.display()
                );
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
            Err(err) => return Err(err).with_context(|| format!("read {}", cur.display())),
        }
    }
    Ok(())
}

fn relative_asset_path(path: &str) -> anyhow::Result<PathBuf> {
    let mut rel = PathBuf::new();
    for seg in path.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.contains('\\') {
            bail!("invalid asset path for development host: {path:?}");
        }
        rel.push(seg);
    }
    if rel.as_os_str().is_empty()
        || rel
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        bail!("invalid asset path for development host: {path:?}");
    }
    Ok(rel)
}

fn dev_host_assets_equal(
    root: &Path,
    expected: &std::collections::BTreeMap<PathBuf, &Path>,
) -> anyhow::Result<bool> {
    if !root
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_dir())
    {
        return Ok(false);
    }
    let (mut stack, mut found) = (vec![root.to_path_buf()], 0usize);
    while let Some(dir) = stack.pop() {
        let mut saw_any = false;
        for entry in fs::read_dir(&dir)? {
            saw_any = true;
            let path = entry?.path();
            let ty = fs::symlink_metadata(&path)?.file_type();
            if ty.is_dir() {
                stack.push(path);
            } else if ty.is_file() {
                let Some(src) = path.strip_prefix(root).ok().and_then(|r| expected.get(r)) else {
                    return Ok(false);
                };
                if !files_equal(src, &path)? {
                    return Ok(false);
                }
                found += 1;
            } else {
                return Ok(false);
            }
        }
        if !saw_any && dir != root {
            return Ok(false);
        }
    }
    Ok(found == expected.len())
}

fn files_equal(a: &Path, b: &Path) -> anyhow::Result<bool> {
    use std::io::Read as _;
    let (mut fa, mut fb) = (fs::File::open(a)?, fs::File::open(b)?);
    if fa.metadata()?.len() != fb.metadata()?.len() {
        return Ok(false);
    }
    let (mut ba, mut bb) = ([0u8; 64 * 1024], [0u8; 64 * 1024]);
    loop {
        let n = fa.read(&mut ba)?;
        if n == 0 {
            return Ok(fb.read(&mut bb)? == 0);
        }
        if fb.read_exact(&mut bb[..n]).is_err() || ba[..n] != bb[..n] {
            return Ok(false);
        }
    }
}

fn remove_tree_no_symlinks(path: &Path) -> anyhow::Result<()> {
    let meta = fs::symlink_metadata(path).with_context(|| format!("read {}", path.display()))?;
    if !meta.file_type().is_dir() {
        return fs::remove_file(path).with_context(|| format!("remove {}", path.display()));
    }
    for entry in fs::read_dir(path).with_context(|| format!("read {}", path.display()))? {
        remove_tree_no_symlinks(&entry?.path())?;
    }
    fs::remove_dir(path).with_context(|| format!("remove {}", path.display()))
}

/// The development host's `Info.plist` (`info`) as the app's (`config`), so
/// the simulator shows and keeps the host as the app: its id
/// ([`dev_host_id`]), its name ([`dev_host_name`]) and its iOS icon
/// (`nsh.json` `icon`) and asset catalog (`ios/Assets.xcassets`), which
/// `actool` compiles into `app` as it does into a package, again only when
/// they changed (`dir` keeps what it was compiled from and the keys it
/// gave). Returns the `Info.plist` and whether the compiled files in `app`
/// changed, which the host's signature seals.
fn as_the_app(
    info: String,
    config: &crate::package::AppConfig,
    id: &str,
    keys: &plist::Dictionary,
    app: &Path,
    dir: &Path,
) -> anyhow::Result<(String, bool)> {
    let name = dev_host_name(config);
    // An SVG is drawn as a PNG in `dir` first, as a package does.
    let icon = match config.icon_file(crate::package::PackageTarget::Ios, dir) {
        Ok(icon) => icon,
        Err(e) => {
            ui::warn(format!(
                "the app's icon (nsh.json icon): {e:#}; the development host keeps its own"
            ));
            None
        }
    };
    let icon = icon.as_deref();
    let catalog = config.ios.asset_catalog.as_deref();
    if icon.is_none() && catalog.is_none() {
        let removed = remove_ios_host_icon(app, dir)?;
        if id == BUNDLE_ID && name == APP_NAME && keys.is_empty() {
            return Ok((info, removed));
        }
    }
    let mut value = plist::Value::from_reader_xml(info.as_bytes())?;
    let dict = value
        .as_dictionary_mut()
        .context("the host's Info.plist is a dictionary")?;
    // A device's keys (its platform, the SDK it is built with) over the
    // simulator's.
    for (key, value) in keys {
        dict.insert(key.clone(), value.clone());
    }
    dict.insert("CFBundleIdentifier".into(), id.into());
    dict.insert("CFBundleName".into(), name.into());
    dict.insert("CFBundleDisplayName".into(), name.into());
    let mut icon_changed = false;
    if icon.is_some() || catalog.is_some() {
        let minimum = crate::package::minimum_os(dict).to_owned();
        let sdk = keys
            .get("DTPlatformName")
            .and_then(plist::Value::as_string)
            .unwrap_or("iphonesimulator");
        let had = app.join("Assets.car").exists();
        match ios_host_icon(icon, catalog, app, dir, sdk, &minimum) {
            Ok((keys, changed)) => {
                dict.extend(keys);
                icon_changed = changed;
            }
            // As the desktop hosts do: the run goes on (a package refuses
            // it).
            Err(e) => {
                let what = if catalog.is_some() {
                    "the app's icon (nsh.json icon) and ios/Assets.xcassets"
                } else {
                    "the app's icon (nsh.json icon)"
                };
                ui::warn(format!(
                    "{what}: {e:#}; the development host keeps its own icon"
                ));
                icon_changed = remove_ios_host_icon(app, dir)? || had;
            }
        }
    }
    let mut out = Vec::new();
    value.to_writer_xml(&mut out)?;
    Ok((String::from_utf8(out)?, icon_changed))
}

/// Compiles `icon` and the app's asset `catalog` into the development host
/// `app` (`Assets.car` and the icon files `actool` writes beside it) for iOS
/// `minimum`, unless `dir` records that it already did for these very files,
/// in place of what it compiled before, and returns the
/// `Info.plist` keys naming it and whether it compiled anew.
fn ios_host_icon(
    icon: Option<&Path>,
    catalog: Option<&Path>,
    app: &Path,
    dir: &Path,
    sdk: &str,
    minimum: &str,
) -> anyhow::Result<(plist::Dictionary, bool)> {
    let stamp = dir.join("icon.stamp");
    let keys_file = dir.join("icon.plist");
    let hash_dir = |path: &Path| -> std::io::Result<String> {
        use sha2::Digest as _;
        let mut hash = sha2::Sha256::new();
        crate::rust_app::hash_dir(&mut hash, &dunce::canonicalize(path)?)?;
        Ok(crate::hex(&hash.finalize()))
    };
    let mut key = String::new();
    if let Some(icon) = icon {
        let sha256 = if crate::package::is_composer_icon(icon) {
            // Edits to a layer need not touch icon.json.
            hash_dir(icon).map_err(anyhow::Error::from)
        } else {
            crate::android::file_sha256(icon)
        }
        .with_context(|| format!("read {} (nsh.json icon)", icon.display()))?;
        key = format!("{}\n{sha256}\n", icon.display());
    }
    key += &format!("{sdk}\n{minimum}");
    if let Some(catalog) = catalog {
        let sha256 = hash_dir(catalog).with_context(|| format!("read {}", catalog.display()))?;
        key += &format!("\n{}\n{sha256}", catalog.display());
    }
    if fs::read_to_string(&stamp).ok().as_deref() == Some(key.as_str())
        && app.join("Assets.car").exists()
        && let Some(keys) = plist::Value::from_file(&keys_file)
            .ok()
            .and_then(plist::Value::into_dictionary)
    {
        return Ok((keys, false));
    }
    let step = ui::Step::start("compiling the app's icon into the development host");
    remove_ios_host_icon(app, dir)?;
    let keys = crate::package::compile_host_icon(icon, catalog, app, sdk, minimum)?;
    step.finish();
    plist::Value::Dictionary(keys.clone()).to_file_xml(&keys_file)?;
    fs::write(&stamp, key)?;
    Ok((keys, true))
}

/// The icon files the `Info.plist` `keys` of `actool` name, the app's own
/// and its alternates', without their scale and device.
fn icon_file_names(keys: &plist::Dictionary) -> Vec<String> {
    let mut names = Vec::new();
    for key in ["CFBundleIcons", "CFBundleIcons~ipad"] {
        let Some(icons) = keys.get(key).and_then(plist::Value::as_dictionary) else {
            continue;
        };
        let alternates = icons
            .get("CFBundleAlternateIcons")
            .and_then(plist::Value::as_dictionary);
        for icon in icons
            .get("CFBundlePrimaryIcon")
            .into_iter()
            .chain(alternates.into_iter().flat_map(plist::Dictionary::values))
        {
            let files = icon
                .as_dictionary()
                .and_then(|icon| icon.get("CFBundleIconFiles")?.as_array());
            names.extend(
                files
                    .into_iter()
                    .flatten()
                    .filter_map(|file| Some(file.as_string()?.to_owned())),
            );
        }
    }
    names
}

/// Removes what [`ios_host_icon`] compiled into the development host
/// `app` (the app's `nsh.json` no longer has one, or another app runs in
/// it): returns whether there was one.
fn remove_ios_host_icon(app: &Path, dir: &Path) -> anyhow::Result<bool> {
    let keys_file = dir.join("icon.plist");
    let files = plist::Value::from_file(&keys_file)
        .ok()
        .and_then(plist::Value::into_dictionary)
        .map(|keys| icon_file_names(&keys))
        .unwrap_or_default();
    let _ = fs::remove_file(dir.join("icon.stamp"));
    let _ = fs::remove_file(keys_file);
    let Ok(entries) = fs::read_dir(app) else {
        return Ok(false);
    };
    let mut removed = false;
    for entry in entries {
        let path = entry?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let icon = name.strip_suffix(".png").is_some_and(|stem| {
            // `Sunset60x60` names `Sunset60x60@2x.png` and
            // `Sunset60x60@2x~ipad.png`.
            let base = stem.split(['@', '~']).next().unwrap_or(stem);
            stem.starts_with("AppIcon") || files.iter().any(|file| file == base)
        });
        if name == "Assets.car" || icon {
            fs::remove_file(&path).with_context(|| format!("remove {}", path.display()))?;
            removed = true;
        }
    }
    Ok(removed)
}

/// The app's extensions (`nsh.json` `ios.extensions`, `config`) copied into
/// the development host `app` (whose `Info.plist` is `info`, under the
/// app's id: [`as_the_app`]) afresh. Returns them, to sign, and whether
/// `PlugIns/` changed (it had or has some).
fn dev_host_extensions(
    config: &crate::package::AppConfig,
    app: &Path,
    info: &str,
) -> anyhow::Result<(Vec<crate::app_extensions::Embedded>, bool)> {
    let plugins = app.join("PlugIns");
    let had = plugins.exists();
    if had {
        fs::remove_dir_all(&plugins).with_context(|| format!("remove {}", plugins.display()))?;
    }
    if config.ios.extensions.is_empty() {
        return Ok((Vec::new(), had));
    }
    // iOS installs an extension only under its containing app's id, which
    // their identifiers start with: the host's is the app's.
    config.id.as_deref().context(
        "nsh.json ios.extensions need the app's \"id\", which their identifiers start with",
    )?;
    let info = plist::Value::from_reader_xml(info.as_bytes())?
        .into_dictionary()
        .context("the host's Info.plist is a dictionary")?;
    let extensions = crate::app_extensions::embed(&config.ios.extensions, app, &info, true)?;
    Ok((extensions, true))
}

/// Copies `host` to `dest` unless `dest` was copied from this very build,
/// which `record` keeps: signing the copy changes its length and time, so
/// the copy itself does not tell. Returns whether it copied.
fn install_binary(host: &Path, dest: &Path, record: &Path) -> anyhow::Result<bool> {
    let build = build_stamp(host)?;
    if dest.exists() && fs::read_to_string(record).is_ok_and(|last| last == build) {
        return Ok(false);
    }
    // Nothing is known of a copy this does not finish.
    let _ = fs::remove_file(record);
    // Copy then rename: overwriting in place would modify the file a
    // running host (another session) maps, and the kernel kills processes
    // whose code no longer matches its cached signature.
    let tmp = dest.with_extension("tmp");
    fs::copy(host, &tmp).with_context(|| format!("copy {}", host.display()))?;
    fs::rename(&tmp, dest)?;
    fs::write(record, build).with_context(|| format!("write {}", record.display()))?;
    Ok(true)
}

/// What tells one build of `binary` from another: its length and the time
/// it was written.
pub(crate) fn build_stamp(binary: &Path) -> anyhow::Result<String> {
    let meta = fs::metadata(binary).with_context(|| format!("read {}", binary.display()))?;
    let modified = meta
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    Ok(format!("{}\n{modified}\n", meta.len()))
}

/// The macOS host `host` signed with `identity` (`nsh run --sign`), under
/// the app's `id` as its code signing identifier, which a package's
/// executable has too. An ad hoc signature names the binary's hash, new
/// with every build; one made with a certificate names the identifier and
/// the certificate, so what macOS grants the app's signature (access to
/// its keychain items) holds across rebuilds.
///
/// The signed host is a copy in `dir`: the host may be an installed nsh's
/// runtime, which every app runs. It is signed again when the host changes
/// (Cargo built it anew) or the identity or id does.
fn signed_host(host: &Path, dir: &Path, identity: &str, id: &str) -> anyhow::Result<PathBuf> {
    signed_copy(host, dir, &format!("{identity}\n{id}"), |file| {
        let step = ui::Step::start(format!("signing the development host as {identity}"));
        let output = Command::new("codesign")
            .args(dev_host_codesign_args(file, identity, id))
            .stdout(Stdio::null())
            .output()
            .context("run codesign")?;
        if !output.status.success() {
            bail!(
                "codesign failed for {}: {}",
                host.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        step.finish();
        Ok(())
    })
}

/// `codesign`'s arguments for the development host. Unlike a package's
/// ([`crate::package::codesign_macos_args`]) it has no Hardened Runtime,
/// which would keep debuggers from attaching, and no secure timestamp,
/// which would ask Apple's server on every rebuild.
fn dev_host_codesign_args(file: &Path, identity: &str, id: &str) -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = [
        "--force",
        "--sign",
        identity,
        "--identifier",
        id,
        "--timestamp=none",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    args.push(file.as_os_str().to_owned());
    args
}

/// `host` copied into `dir` and signed there by `sign`, unless the copy
/// there was made from this very build with the same `key` (what it is
/// signed as). It is signed under a temporary name, then renamed over the
/// last one, which a host still running maps: the kernel kills a process
/// whose code changes under it.
fn signed_copy(
    host: &Path,
    dir: &Path,
    key: &str,
    sign: impl FnOnce(&Path) -> anyhow::Result<()>,
) -> anyhow::Result<PathBuf> {
    let name = host.file_name().context("the host's file name")?;
    let with_suffix = |suffix: &str| {
        let mut name = name.to_owned();
        name.push(suffix);
        dir.join(name)
    };
    let dest = dir.join(name);
    let stamp_file = with_suffix(".signed");
    let stamp = format!("{key}\n{}", build_stamp(host)?);
    if dest.exists() && fs::read_to_string(&stamp_file).is_ok_and(|s| s == stamp) {
        return Ok(dest);
    }
    fs::create_dir_all(dir)?;
    let tmp = with_suffix(".tmp");
    fs::copy(host, &tmp).with_context(|| format!("copy {}", host.display()))?;
    if let Err(e) = sign(&tmp) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    fs::rename(&tmp, &dest)?;
    fs::write(&stamp_file, stamp)?;
    Ok(dest)
}

pub(crate) fn simctl(args: &[&str]) -> anyhow::Result<String> {
    simctl_with_env(args, &[])
}

/// [`simctl`] with variables in its environment: `launch` passes those
/// named `SIMCTL_CHILD_<name>` to the app as `<name>` ([`simctl_app_env`]).
pub(crate) fn simctl_with_env(
    args: &[&str],
    env: &[(String, std::ffi::OsString)],
) -> anyhow::Result<String> {
    simctl_in(None, args, env)
}

/// `xcrun simctl`'s arguments that choose the device set at `set` (`None`:
/// the user's), before the subcommand.
pub(crate) fn simctl_set_args(set: Option<&Path>) -> Vec<std::ffi::OsString> {
    set.map_or_else(Vec::new, |set| vec!["--set".into(), set.into()])
}

/// [`simctl_with_env`] on the device set at `set` ([`simctl_set_args`]).
pub(crate) fn simctl_in(
    set: Option<&Path>,
    args: &[&str],
    env: &[(String, std::ffi::OsString)],
) -> anyhow::Result<String> {
    let output = Command::new("xcrun")
        .arg("simctl")
        .args(simctl_set_args(set))
        .args(args)
        .envs(env.iter().map(|(name, value)| (name, value)))
        .output()
        .context("run xcrun simctl (is Xcode installed?)")?;
    if !output.status.success() {
        bail!(
            "simctl {} failed: {}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The variables of this environment that the app's `nsh.json` declares in
/// `capabilities.process.env`, named for `xcrun simctl launch`, which
/// passes the app only its caller's `SIMCTL_CHILD_<name>` variables: the
/// app in the simulator reads them in `process.env` as the desktops' hosts,
/// the CLI's children, do. Only declared names, never the whole
/// environment: the declaration is what the app may read.
pub(crate) fn simctl_app_env(
    config: &crate::package::AppConfig,
) -> Vec<(String, std::ffi::OsString)> {
    simctl_child_env(&declared_env(config), |name| std::env::var_os(name))
}

/// The variable names the app's `nsh.json` declares in
/// `capabilities.process.env`: the only ones a development host is given
/// from this environment.
fn declared_env(config: &crate::package::AppConfig) -> Vec<String> {
    config
        .capabilities
        .as_ref()
        .and_then(|c| nsh_core::access::Capabilities::from_json_lenient(c).ok())
        .map(|(caps, _)| caps.process.env)
        .unwrap_or_default()
}

/// What the simulator sets for each app it launches: its container's paths
/// and the simulated runtime's. The app reads the simulator's values; the
/// Mac's would point it outside its container.
const SIMULATOR_ENV: [&str; 4] = ["HOME", "CFFIXED_USER_HOME", "TMPDIR", "PATH"];

/// [`simctl_app_env`] over the environment `var` reads. Each name is looked
/// up as the OS matches names, as the runtime's `process.env` does
/// (exactly on macOS, where the simulator runs).
fn simctl_child_env(
    declared: &[String],
    var: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Vec<(String, std::ffi::OsString)> {
    let mut env: Vec<(String, std::ffi::OsString)> = Vec::new();
    for name in declared {
        let child = format!("SIMCTL_CHILD_{name}");
        let simulators = SIMULATOR_ENV.contains(&name.as_str())
            || name.starts_with("DYLD_")
            || name.starts_with("SIMULATOR_");
        if simulators || env.iter().any(|(n, _)| *n == child) {
            continue;
        }
        if let Some(value) = var(name) {
            env.push((child, value));
        }
    }
    env
}

/// `--fps` on Android: `NSH_FPS` as an `nsh.env.*` extra
/// ([`android_app_env`]), which the development host sets in its
/// environment before the app starts; its view then turns the performance
/// monitor on (`Native.perfMonitorAtLaunch`).
pub(crate) const ANDROID_FPS_EXTRA: [&str; 3] = ["--es", "nsh.env.NSH_FPS", "1"];

/// The variables of this environment that the app's `nsh.json` declares in
/// `capabilities.process.env`, as `adb shell am start` arguments for the
/// Android development host and a Rust app's development build: `am start`
/// starts the app in a process the system makes, so each one goes as a
/// string extra `nsh.env.<name>`, which `DevActivity` (or a debuggable
/// build's `AppActivity`) sets in its process's environment before the app
/// starts.
/// The app reads them in `process.env` as the desktops' hosts, the CLI's
/// children, do.
pub(crate) fn android_app_env(config: &crate::package::AppConfig) -> Vec<String> {
    android_env_extras(&declared_env(config), |name| std::env::var_os(name))
}

/// What Android sets for each app process: its paths and the runtime's
/// (`PATH`, `ANDROID_ROOT`, `BOOTCLASSPATH`, ...). The app reads the
/// device's values; the computer's would point it at files the device does
/// not have.
fn android_system_env(name: &str) -> bool {
    ["PATH", "HOME", "TMPDIR", "EXTERNAL_STORAGE"].contains(&name)
        || name.starts_with("LD_")
        || name.starts_with("ANDROID_")
        || name.ends_with("CLASSPATH")
}

/// [`android_app_env`] over the environment `var` reads: `--es
/// nsh.env.<name> <value>` for each declared name with a value, once. Only
/// names of letters, digits and `_` (the extra's key is a word of the
/// command line) and UTF-8 values (an extra is a Java string) go.
fn android_env_extras(
    declared: &[String],
    var: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Vec<String> {
    let mut extras = Vec::new();
    let mut passed: Vec<&str> = Vec::new();
    for name in declared {
        let plain =
            !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        if !plain || android_system_env(name) || passed.contains(&name.as_str()) {
            continue;
        }
        let Some(value) = var(name).and_then(|v| v.into_string().ok()) else {
            continue;
        };
        passed.push(name);
        extras.extend([
            "--es".to_owned(),
            format!("nsh.env.{name}"),
            shell_quote(&value),
        ]);
    }
    extras
}

/// `text` as one word of a POSIX shell's command line: `adb shell` joins its
/// arguments into a line the device's shell parses again.
fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

#[derive(Deserialize)]
struct DeviceList {
    devices: std::collections::BTreeMap<String, Vec<Device>>,
}

#[derive(Deserialize)]
struct Device {
    udid: String,
    name: String,
    state: String,
    #[serde(rename = "isAvailable", default)]
    available: bool,
}

/// How [`simulator`] shows the simulators' window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SimulatorWindow {
    /// In front, active: `nsh run`, where the user works with the app.
    Front,
    /// Opened, or left where it is, without becoming the active app: `nsh
    /// test`, whose input goes to the app in the simulator directly, so the
    /// keyboard stays with the app the user types in.
    Behind,
}

/// Whether an available iOS simulator is named `wanted` (its name or
/// UDID): `--device` names a simulator before a physical device.
pub(crate) fn is_simulator(wanted: &str) -> anyhow::Result<bool> {
    let list: DeviceList =
        serde_json::from_str(&simctl(&["list", "devices", "available", "--json"])?)?;
    Ok(list
        .devices
        .iter()
        .filter(|(runtime, _)| runtime.contains("SimRuntime.iOS"))
        .flat_map(|(_, devices)| devices)
        .any(|d| d.available && (d.udid == wanted || d.name == wanted)))
}

/// Picks a simulator (`wanted` by name or UDID; else a booted one; else the
/// newest iPhone), boots it and shows the Simulator app (`window`).
pub(crate) fn simulator(wanted: Option<&str>, window: SimulatorWindow) -> anyhow::Result<String> {
    let list: DeviceList =
        serde_json::from_str(&simctl(&["list", "devices", "available", "--json"])?)?;
    // Runtimes sort by version within a platform; newest last.
    let mut devices: Vec<&Device> = list
        .devices
        .iter()
        .filter(|(runtime, _)| runtime.contains("SimRuntime.iOS"))
        .flat_map(|(_, devices)| devices)
        .filter(|d| d.available)
        .collect();
    devices.reverse();
    let device = match wanted {
        Some(w) => devices
            .iter()
            .find(|d| d.udid == w || d.name == w)
            .with_context(|| format!("no available simulator named {w}"))?,
        None => devices
            .iter()
            .find(|d| d.state == "Booted")
            .or_else(|| {
                devices
                    .iter()
                    .find(|d| d.name.starts_with("iPhone") && d.name.contains("Pro"))
            })
            .or_else(|| devices.iter().find(|d| d.name.starts_with("iPhone")))
            .context(
                "no iOS simulator available: install one with `xcodebuild -downloadPlatform iOS`",
            )?,
    };
    let booting =
        (device.state != "Booted").then(|| ui::Step::start(format!("booting {}", device.name)));
    if booting.is_some() {
        simctl(&["boot", &device.udid])?;
    }
    // Apps launched before the boot completes are sent to the background
    // when SpringBoard comes up.
    simctl(&["bootstatus", &device.udid, "-b"])?;
    if let Some(step) = booting {
        step.done(format!("booted {}", device.name));
    }
    show_simulators(window);
    Ok(device.udid.clone())
}

/// `open`'s arguments before what it opens: `-g` keeps a window opened
/// [`SimulatorWindow::Behind`] from activating the app.
fn open_args(window: SimulatorWindow) -> &'static [&'static str] {
    match window {
        SimulatorWindow::Front => &[],
        SimulatorWindow::Behind => &["-g"],
    }
}

/// Brings up the simulators' window: Simulator.app, or DeviceHub.app in
/// Xcode versions that replaced it.
fn show_simulators(window: SimulatorWindow) {
    let quiet = |cmd: &mut Command| {
        cmd.stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    let open = || {
        let mut open = Command::new("open");
        open.args(open_args(window));
        open
    };
    if quiet(open().args(["-b", "com.apple.iphonesimulator"])) {
        return;
    }
    let developer = Command::new("xcode-select").arg("-p").output();
    if let Ok(out) = developer {
        let developer = String::from_utf8_lossy(&out.stdout);
        let hub = Path::new(developer.trim()).join("../Applications/DeviceHub.app");
        if hub.exists() && quiet(open().arg(&hub)) {
            return;
        }
    }
    ui::warn("no Simulator or DeviceHub app found: the simulator runs without a window");
}

/// The development host's `Info.plist` strings, by language: the app's
/// (`config`'s `ios.infoPlistStrings`) over those its crates declare
/// (`meta`) for the app's languages, as packages take them
/// ([`crate::module_meta::ModuleMeta::crate_strings`]). The host is not the
/// app's package: its `Info.plist` is its own, so a translated key it has
/// no value of is left to the package to refuse
/// ([`crate::apple::localized_info`]).
fn dev_host_strings(
    config: &crate::package::AppConfig,
    meta: &crate::module_meta::ModuleMeta,
) -> anyhow::Result<serde_json::Map<String, serde_json::Value>> {
    let mut strings = config.ios.info_plist_strings.clone();
    crate::module_meta::add_strings(
        &mut strings,
        &meta.crate_strings(config, crate::apple::ApplePlatform::Ios),
    );
    // Checked as `nsh.json`'s are.
    crate::apple::AppleConfig {
        info_plist_strings: strings.clone(),
        ..Default::default()
    }
    .info_plist_strings(crate::apple::ApplePlatform::Ios)?;
    Ok(strings)
}

/// The `InfoPlist.strings` files of `strings` (checked by
/// [`dev_host_strings`]), by language: none of a language without text.
fn localized_files(
    strings: &serde_json::Map<String, serde_json::Value>,
) -> std::collections::BTreeMap<String, String> {
    strings
        .iter()
        .filter_map(|(language, texts)| {
            let texts: std::collections::BTreeMap<String, String> = texts
                .as_object()?
                .iter()
                .filter_map(|(key, text)| Some((key.clone(), text.as_str()?.to_owned())))
                .collect();
            (!texts.is_empty()).then(|| (language.clone(), crate::apple::strings_file(&texts)))
        })
        .collect()
}

/// The development host's `Info.plist` with the keys the app (`config`'s
/// `ios.infoPlist`) and its crates (`meta`, [`crate::module_meta`]) declare,
/// and the app's languages declared as its packages declare them: its
/// `locales` (`config`) and those its `Info.plist` strings (`strings`) have
/// text in ([`crate::package::bundle_languages`]).
///
/// The app's keys win over its crates' (arrays joined, as in packages), and
/// both override the host's default `WEB_MEDIA_USAGE_DESCRIPTIONS`
/// placeholders while keeping the host's own keys intact.
fn dev_host_info(
    plist: String,
    meta: &crate::module_meta::ModuleMeta,
    config: &crate::package::AppConfig,
    strings: &serde_json::Map<String, serde_json::Value>,
) -> anyhow::Result<String> {
    let languages = crate::package::bundle_languages(&config.localizations, strings);
    if config.ios.info_plist.is_empty() && meta.ios_info.is_empty() && languages.is_empty() {
        return Ok(plist);
    }
    let mut merged = config.ios.info_plist.clone();
    crate::module_meta::under(&mut merged, &meta.ios_info);
    let entries = crate::apple::AppleConfig {
        info_plist: merged,
        ..Default::default()
    }
    .info_plist(crate::apple::ApplePlatform::Ios)?;
    let mut value = plist::Value::from_reader_xml(plist.as_bytes())?;
    let dict = value
        .as_dictionary_mut()
        .context("the host's Info.plist is a dictionary")?;
    for (key, value) in entries {
        let is_web_media_usage = crate::package::WEB_MEDIA_USAGE_DESCRIPTIONS
            .iter()
            .any(|(_, usage_key, _)| *usage_key == key);
        if is_web_media_usage || !dict.contains_key(&key) {
            dict.insert(key, value);
        }
    }
    if !languages.is_empty() {
        if !dict.contains_key("CFBundleDevelopmentRegion") {
            dict.insert("CFBundleDevelopmentRegion".into(), "en".into());
        }
        if !dict.contains_key("CFBundleLocalizations") {
            dict.insert(
                "CFBundleLocalizations".into(),
                plist::Value::Array(languages.into_iter().map(plist::Value::String).collect()),
            );
        }
    }
    let mut out = Vec::new();
    value.to_writer_xml(&mut out)?;
    Ok(String::from_utf8(out)?)
}

fn info_plist(target: Target) -> String {
    let platform = match target {
        // 6 = Mac idiom ("Optimize for Mac"): 1:1 points instead of the 77%
        // iPad scaling.
        Target::Catalyst => {
            "<key>UIDeviceFamily</key><array><integer>6</integer></array>\n    \
             <key>LSMinimumSystemVersion</key><string>11.0</string>"
        }
        // A launch screen entry opts into the full screen (no letterboxing).
        Target::Ios
        | Target::Android
        | Target::Linux
        | Target::Macos
        | Target::Windows
        | Target::Web
        | Target::Gpui
        | Target::Tui => {
            "<key>UIDeviceFamily</key><array><integer>1</integer><integer>2</integer></array>\n    \
             <key>MinimumOSVersion</key><string>15.0</string>\n    \
             <key>CFBundleSupportedPlatforms</key><array><string>iPhoneSimulator</string></array>\n    \
             <key>UILaunchScreen</key><dict/>\n    \
             <key>CADisableMinimumFrameDurationOnPhone</key><true/>\n    \
             <key>NSAppTransportSecurity</key><dict><key>NSAllowsLocalNetworking</key><true/></dict>"
        }
    };
    // The host runs any app: its pages may capture media. What the app's
    // `nsh.json` and crates (`nsh-extra`'s `speech`) declare overrides these
    // defaults (`dev_host_info`).
    let usage = crate::package::WEB_MEDIA_USAGE_DESCRIPTIONS
        .iter()
        .map(|(_, key, text)| format!("<key>{key}</key><string>{text}</string>"))
        .collect::<Vec<_>>()
        .join("\n    ");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key><string>nsh-ios-host</string>
    <key>CFBundleIdentifier</key><string>{BUNDLE_ID}</string>
    <key>CFBundleName</key><string>{APP_NAME}</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>0.1.0</string>
    <key>CFBundleVersion</key><string>1</string>
    <key>UIApplicationSupportsMultipleScenes</key><false/>
    {usage}
    {platform}
</dict>
</plist>
"#
    )
}

#[cfg(test)]
mod tests {
    fn desktop_value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
        let blank = |c: char| c.is_ascii_whitespace();
        let mut group = "";
        let mut found = None;
        for line in text.lines() {
            let line = line.trim_matches(blank);
            if let Some(name) = line
                .strip_prefix('[')
                .and_then(|line| line.strip_suffix(']'))
            {
                group = name;
            } else if group == "Desktop Entry"
                && let Some((k, value)) = line.split_once('=')
                && k.trim_end_matches(blank) == key
            {
                found = Some(value.trim_start_matches(blank));
            }
        }
        found
    }

    fn keyfile_unescape(value: &str) -> Result<String, String> {
        let mut out = String::with_capacity(value.len());
        let mut chars = value.chars();
        while let Some(c) = chars.next() {
            if c.is_control() {
                return Err(format!("a raw control character {c:?} in the string value"));
            }
            if c != '\\' {
                out.push(c);
                continue;
            }
            match chars.next() {
                Some('s') => out.push(' '),
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    return Err(format!("invalid string escape sequence \\{other}"));
                }
                None => return Err("a string escape at the end of the value".to_owned()),
            }
        }
        Ok(out)
    }

    fn reserved_outside_quotes(c: char) -> bool {
        matches!(
            c,
            ' ' | '\t'
                | '\n'
                | '"'
                | '\''
                | '\\'
                | '>'
                | '<'
                | '~'
                | '|'
                | '&'
                | ';'
                | '$'
                | '*'
                | '?'
                | '#'
                | '('
                | ')'
                | '`'
        )
    }

    fn split_exec(exec: &str) -> Result<Vec<String>, String> {
        let chars: Vec<char> = exec.chars().collect();
        let mut arguments = Vec::new();
        let mut at = 0;
        while at < chars.len() {
            while at < chars.len() && chars[at] == ' ' {
                at += 1;
            }
            if at == chars.len() {
                break;
            }
            if chars[at] == '"' {
                at += 1;
                let mut argument = String::new();
                loop {
                    if at == chars.len() {
                        return Err("a quoted argument is not closed".to_owned());
                    }
                    match chars[at] {
                        '"' => {
                            at += 1;
                            break;
                        }
                        '\\' => {
                            at += 1;
                            if at == chars.len() {
                                return Err("a quoted argument ends in an escape".to_owned());
                            }
                            if !matches!(chars[at], '"' | '`' | '$' | '\\') {
                                return Err(format!(
                                    "invalid quoted-argument escape \\{}",
                                    chars[at]
                                ));
                            }
                            argument.push(chars[at]);
                            at += 1;
                        }
                        '`' | '$' => {
                            return Err(format!(
                                "an unescaped character {:?} in a quoted argument",
                                chars[at]
                            ));
                        }
                        c => {
                            argument.push(c);
                            at += 1;
                        }
                    }
                }
                if at < chars.len() && chars[at] != ' ' {
                    return Err("a quoted argument is not quoted in whole".to_owned());
                }
                arguments.push(argument);
            } else {
                let mut argument = String::new();
                while at < chars.len() && chars[at] != ' ' {
                    if reserved_outside_quotes(chars[at]) {
                        return Err(format!(
                            "a reserved character {:?} outside a quoted argument",
                            chars[at]
                        ));
                    }
                    argument.push(chars[at]);
                    at += 1;
                }
                arguments.push(argument);
            }
        }
        if arguments.is_empty() {
            return Err("the Exec key has no command line".to_owned());
        }
        Ok(arguments)
    }

    fn expand_field_codes(arguments: Vec<String>) -> Result<Vec<String>, String> {
        arguments
            .into_iter()
            .map(|argument| {
                let mut out = String::new();
                let mut chars = argument.chars();
                while let Some(c) = chars.next() {
                    if c != '%' {
                        out.push(c);
                        continue;
                    }
                    match chars.next() {
                        Some('%') => out.push('%'),
                        Some(code) => return Err(format!("unexpected field code %{code}")),
                        None => return Err("a field code at the end of an argument".to_owned()),
                    }
                }
                Ok(out)
            })
            .collect()
    }

    fn exec_arguments(text: &str) -> Result<Vec<String>, String> {
        let value = desktop_value(text, "Exec").ok_or("the Exec key is missing")?;
        let value = keyfile_unescape(value)?;
        expand_field_codes(split_exec(&value)?)
    }

    fn exec_program(text: &str) -> Result<String, String> {
        let arguments = exec_arguments(text)?;
        if arguments.len() != 1 {
            return Err(format!("the Exec key has {} arguments", arguments.len()));
        }
        Ok(arguments.into_iter().next().unwrap())
    }

    /// `nsh run --sign` signs a copy of the host, once per build of it
    /// and identity: a run that changed nothing starts the host it signed
    /// last time, and the host itself (an installed runtime) is untouched.
    #[test]
    fn the_signed_host_is_a_copy_signed_once_per_build_and_identity() {
        let dir = std::env::temp_dir().join(format!("nsh-signed-host-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let host = dir.join("nsh-macos-host");
        std::fs::write(&host, "build 1").unwrap();
        let signed = dir.join("signed");
        let signs = std::cell::Cell::new(0);
        let sign = |key: &str| {
            super::signed_copy(&host, &signed, key, |file| {
                signs.set(signs.get() + 1);
                let mut text = std::fs::read_to_string(file)?;
                text.push_str(" signed");
                std::fs::write(file, text)?;
                Ok(())
            })
            .unwrap()
        };
        let copy = sign("A\ncom.example.app");
        assert_eq!(copy, signed.join("nsh-macos-host"));
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "build 1 signed");
        assert_eq!(std::fs::read_to_string(&host).unwrap(), "build 1");
        assert_eq!(signs.get(), 1);
        // Nothing changed: the copy signed last time.
        sign("A\ncom.example.app");
        assert_eq!(signs.get(), 1);
        // Another identity.
        sign("B\ncom.example.app");
        assert_eq!(signs.get(), 2);
        // A new build.
        std::fs::write(&host, "build 2!").unwrap();
        sign("B\ncom.example.app");
        assert_eq!(signs.get(), 3);
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "build 2! signed");
        // A failed signature leaves no copy behind, and the next run tries again.
        std::fs::write(&host, "build 3!!").unwrap();
        assert!(
            super::signed_copy(&host, &signed, "B\ncom.example.app", |_| anyhow::bail!(
                "no"
            ))
            .is_err()
        );
        assert!(!signed.join("nsh-macos-host.tmp").exists());
        sign("B\ncom.example.app");
        assert_eq!(signs.get(), 4);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Signed under the app's id, with no Hardened Runtime and no secure
    /// timestamp (a package has both).
    #[test]
    fn the_development_host_is_signed_under_the_app_id() {
        let args = super::dev_host_codesign_args(
            std::path::Path::new("/w/.nsh/signed/host"),
            "Apple Development: A (TEAM)",
            "com.example.app",
        );
        assert_eq!(
            args,
            [
                "--force",
                "--sign",
                "Apple Development: A (TEAM)",
                "--identifier",
                "com.example.app",
                "--timestamp=none",
                "/w/.nsh/signed/host",
            ]
        );
    }

    #[test]
    fn dev_desktop_entry_never_replaces_an_installed_one() {
        let dir = std::env::temp_dir().join(format!("nsh-dev-desktop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("com.example.a.desktop");
        let write = |exec: &str| {
            super::write_dev_desktop_entry(
                &dir,
                &dir.join("lock"),
                "com.example.a",
                std::path::Path::new(exec),
            )
            .unwrap()
        };
        let first = write("/x/host");
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.contains("NoDisplay=true") && written.contains("Exec=/x/host"));
        // Rewritten for a new host.
        let second = write("/y/host");
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("Exec=/y/host")
        );
        // The app's installed entry stays, also when the runs end.
        std::fs::write(&path, "[Desktop Entry]\nName=A\n").unwrap();
        assert!(write("/y/host").is_none());
        drop((first, second));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[Desktop Entry]\nName=A\n"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Left behind, it hides the app's installed package from launchers
    /// (#7724).
    #[test]
    fn dev_desktop_entry_goes_with_the_last_run() {
        let dir = std::env::temp_dir().join(format!("nsh-dev-desktop-end-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("com.example.a.desktop");
        let write = || {
            super::write_dev_desktop_entry(
                &dir,
                &dir.join("lock"),
                "com.example.a",
                std::path::Path::new("/x/host"),
            )
            .unwrap()
        };
        let (first, second) = (write(), write());
        // The app replaces the file to add its links.
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, format!("{text}MimeType=x-scheme-handler/a;\n")).unwrap();
        drop(first);
        assert!(path.exists(), "another run needs it");
        drop(second);
        assert!(!path.exists());
        // One a killed run left goes with the next.
        std::fs::write(&path, text).unwrap();
        drop(write());
        assert!(!path.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn exec_argument_applies_string_escaping_after_quoting() {
        assert_eq!(super::exec_argument("/x/host"), "/x/host");
        assert_eq!(
            super::exec_argument("/home/a b/target/debug/host"),
            "\"/home/a b/target/debug/host\""
        );
        assert_eq!(super::exec_argument("/a/$x%y"), r#""/a/\\$x%%y""#);
        assert_eq!(super::exec_argument("/a/`x"), r#""/a/\\`x""#);
        assert_eq!(super::exec_argument("/a/\"x"), r#""/a/\\"x""#);
        assert_eq!(super::exec_argument("/a\\b c"), r#""/a\\\\b c""#);
        assert_eq!(super::exec_argument("/a\nb"), r#""/a\nb""#);
        assert_eq!(super::exec_argument("/a\rb"), r#""/a\rb""#);
        assert_eq!(super::exec_argument("/a\tb"), r#""/a\tb""#);
        assert_eq!(super::exec_argument(""), "\"\"");
    }

    #[test]
    fn dev_desktop_entries_round_trip_exec_in_two_passes() {
        let dir = std::env::temp_dir().join(format!("nsh-dev-desktop-exec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let programs = [
            "/x/host",
            "/home/a b/target/debug/host",
            "/a/$x%y",
            "/a\\b c",
            "/opt/my \"b\" `x` $x 100%/a\\b/app",
            "/a\nb",
            "/a\rb",
            "/a\tb",
            "/a'b",
            "/a ><~|&;*?#() b",
            "/a/100%/app",
            " /app",
            "/app ",
            "/a/b=c",
            r"/a\nb",
            "/opt/日本語 テスト/host",
            "",
        ];
        let mut failures = Vec::new();
        for program in programs {
            let _entry = super::write_dev_desktop_entry(
                &dir,
                &dir.join("lock"),
                "com.example.a",
                std::path::Path::new(program),
            )
            .unwrap();
            let path = dir.join("com.example.a.desktop");
            let written = std::fs::read_to_string(&path).unwrap();
            let raw = desktop_value(&written, "Exec")
                .unwrap_or("<missing>")
                .to_owned();
            match exec_program(&written) {
                Ok(parsed) if parsed == program => {}
                Ok(parsed) => failures.push(format!(
                    "{program:?} encoded as {raw:?} but read back as {parsed:?}"
                )),
                Err(error) => {
                    failures.push(format!("{program:?} encoded as {raw:?}: {error}"));
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert!(failures.is_empty(), "\n{}", failures.join("\n"));
    }

    #[test]
    fn dev_desktop_entry_quotes_a_host_path_with_a_space() {
        let dir =
            std::env::temp_dir().join(format!("nsh-dev-desktop-quote-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _entry = super::write_dev_desktop_entry(
            &dir,
            &dir.join("lock"),
            "com.example.a",
            std::path::Path::new("/my apps/host"),
        )
        .unwrap();
        let written = std::fs::read_to_string(dir.join("com.example.a.desktop")).unwrap();
        assert!(written.contains("\nExec=\"/my apps/host\"\n"), "{written}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    use clap::ValueEnum as _;

    use super::{
        AndroidHost::{App, Test},
        HostWindow, SimulatorWindow, Target, android_app_env, android_env_extras, open_args,
        shell_quote, simctl_app_env, simctl_child_env,
    };
    use crate::android::DevRoute;

    /// `nsh run` brings the simulators' window to the front; `nsh test`
    /// opens it without activating it (`open -g`), so the keyboard stays
    /// with the app the user types in.
    #[test]
    fn only_a_run_brings_the_simulator_to_the_front() {
        assert!(open_args(SimulatorWindow::Front).is_empty());
        assert_eq!(open_args(SimulatorWindow::Behind), ["-g"]);
    }

    /// The simulator's app gets the declared variables this environment
    /// has, prefixed for simctl, each once; undeclared ones stay behind,
    /// and so do those the simulator sets for its apps (`HOME`).
    #[test]
    fn simctl_passes_only_declared_variables() {
        let vars = |name: &str| {
            ["NSH_GALLERY_DEMO", "API_TOKEN", "HOME", "DYLD_LIBRARY_PATH"]
                .contains(&name)
                .then(|| format!("{name} value").into())
        };
        let declared = [
            "NSH_GALLERY_DEMO",
            "NSH_GALLERY_SECTION",
            "NSH_GALLERY_DEMO",
            "API_TOKEN",
            "HOME",
            "DYLD_LIBRARY_PATH",
        ]
        .map(String::from);
        assert_eq!(
            simctl_child_env(&declared, vars),
            [
                (
                    "SIMCTL_CHILD_NSH_GALLERY_DEMO".to_owned(),
                    "NSH_GALLERY_DEMO value".into()
                ),
                (
                    "SIMCTL_CHILD_API_TOKEN".to_owned(),
                    "API_TOKEN value".into()
                ),
            ]
        );
        assert!(simctl_child_env(&[], vars).is_empty());
    }

    /// An app without a declaration of `process.env`, or none at all, gets
    /// nothing from this environment; one that declares a name gets it
    /// (`cargo test` sets `CARGO_PKG_NAME`).
    #[test]
    fn simctl_passes_nothing_undeclared() {
        let config = |json: &str| {
            let mut config = crate::package::AppConfig::default();
            config.capabilities = Some(serde_json::from_str(json).unwrap());
            config
        };
        assert!(simctl_app_env(&crate::package::AppConfig::default()).is_empty());
        assert!(simctl_app_env(&config(r#"{ "clipboard": true }"#)).is_empty());
        assert_eq!(
            simctl_app_env(&config(r#"{ "process": { "env": ["CARGO_PKG_NAME"] } }"#))
                .into_iter()
                .map(|(name, _)| name)
                .collect::<Vec<_>>(),
            ["SIMCTL_CHILD_CARGO_PKG_NAME"]
        );
    }

    /// The Android host gets the declared variables this environment has,
    /// each once, as string extras with quoted values; undeclared ones stay
    /// behind, and so do those Android sets for its apps, names that are
    /// not plain and values that are not UTF-8.
    #[test]
    fn android_passes_only_declared_variables() {
        let vars = |name: &str| -> Option<std::ffi::OsString> {
            match name {
                "NSH_GALLERY_DEMO" => Some("accordion".into()),
                "API_TOKEN" => Some("it's $HOME".into()),
                "EMPTY" => Some("".into()),
                #[cfg(unix)]
                "BINARY" => Some(
                    <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"\xff").into(),
                ),
                "PATH" | "HOME" | "TMPDIR" | "LD_PRELOAD" | "ANDROID_ROOT" | "BOOTCLASSPATH"
                | "EXTERNAL_STORAGE" | "A-B" | "A B" => Some("system".into()),
                _ => None,
            }
        };
        let declared = [
            "NSH_GALLERY_DEMO",
            "NSH_GALLERY_SECTION",
            "NSH_GALLERY_DEMO",
            "API_TOKEN",
            "EMPTY",
            "BINARY",
            "PATH",
            "HOME",
            "TMPDIR",
            "LD_PRELOAD",
            "ANDROID_ROOT",
            "BOOTCLASSPATH",
            "EXTERNAL_STORAGE",
            "A-B",
            "A B",
            "",
        ]
        .map(String::from);
        assert_eq!(
            android_env_extras(&declared, vars),
            [
                "--es",
                "nsh.env.NSH_GALLERY_DEMO",
                "'accordion'",
                "--es",
                "nsh.env.API_TOKEN",
                r"'it'\''s $HOME'",
                "--es",
                "nsh.env.EMPTY",
                "''",
            ]
        );
        assert!(android_env_extras(&[], vars).is_empty());
    }

    /// An app without a declaration of `process.env` gets nothing on
    /// Android either; one that declares a name gets it (`cargo test` sets
    /// `CARGO_PKG_NAME`).
    #[test]
    fn android_passes_nothing_undeclared() {
        let mut config = crate::package::AppConfig::default();
        assert!(android_app_env(&config).is_empty());
        config.capabilities = Some(serde_json::json!({ "process": { "env": ["CARGO_PKG_NAME"] } }));
        assert_eq!(
            android_app_env(&config),
            ["--es", "nsh.env.CARGO_PKG_NAME", "'nsh-cli'"]
        );
    }

    /// A value is one word for the device's shell, whatever it holds.
    #[test]
    fn shell_quote_keeps_one_word() {
        assert_eq!(shell_quote(""), "''");
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote(r#"$HOME `x` "q""#), r#"'$HOME `x` "q"'"#);
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
        assert_eq!(shell_quote("''"), r"''\'''\'''");
    }

    /// Only phones and browsers that may be on the network get a dev
    /// server listening on every interface; hosts on this machine get
    /// loopback.
    #[test]
    fn only_targets_that_may_be_other_machines_listen_on_the_network() {
        let network: Vec<_> = Target::value_variants()
            .iter()
            .filter(|target| target.uses_network())
            .copied()
            .collect();
        assert_eq!(network, [Target::Ios, Target::Android, Target::Web]);
    }

    /// The OS whose nshm a target links (`nsh.json` `"targets"`): Catalyst
    /// runs the iOS backend, GPUI and the terminal this machine's.
    #[test]
    fn targets_run_on_the_os_platform_os_names() {
        use nsh_core::platform::Os;
        assert_eq!(Target::Catalyst.os(), Os::Ios);
        assert_eq!(Target::Ios.os(), Os::Ios);
        assert_eq!(Target::Web.os(), Os::Web);
        assert_eq!(Target::Gpui.os(), Target::native().os());
        assert_eq!(Target::Tui.os(), Target::native().os());
    }

    #[test]
    fn android_rejects_bind_hosts_that_adb_reverse_cannot_reach() {
        use std::net::Ipv4Addr;

        let listen = |host| crate::dev::Listen { port: 8790, host };
        assert!(super::validate_listen(listen(Ipv4Addr::UNSPECIFIED), Target::Android).is_ok());
        assert!(super::validate_listen(listen(Ipv4Addr::LOCALHOST), Target::Android).is_ok());
        assert!(
            super::validate_listen(listen(Ipv4Addr::new(192, 168, 1, 20)), Target::Android)
                .is_err()
        );
        assert!(
            super::validate_listen(listen(Ipv4Addr::new(127, 0, 0, 2)), Target::Android).is_err()
        );
        assert!(
            super::validate_listen(listen(Ipv4Addr::new(192, 168, 1, 20)), Target::Web).is_ok()
        );
    }

    /// `--window-size` reaches every desktop host; GPUI runs no app of
    /// Rust only.
    #[test]
    fn the_desktop_hosts_take_a_size() {
        for target in [Target::Macos, Target::Linux, Target::Windows] {
            assert!(
                HostWindow::default().check(target, true).is_ok(),
                "Rust app, {target:?}"
            );
        }
        assert!(HostWindow::default().check(Target::Gpui, true).is_err());
        let sized = HostWindow {
            size: Some("700x500"),
            ..HostWindow::default()
        };
        for target in [Target::Macos, Target::Linux, Target::Windows, Target::Gpui] {
            assert!(sized.check(target, false).is_ok(), "{target:?}");
        }
        for target in [Target::Catalyst, Target::Ios, Target::Android, Target::Web] {
            assert!(sized.check(target, false).is_err(), "{target:?}");
        }
        assert_eq!(sized.args(), ["--window-size", "700x500"]);
        let named = HostWindow {
            name: Some("Orders"),
            ..HostWindow::default()
        };
        assert!(named.check(Target::Macos, false).is_ok());
        assert!(named.check(Target::Linux, false).is_err());
    }

    /// `--headless` goes with every host that would show the app, for a TSX
    /// entry.
    #[test]
    fn headless_is_for_the_hosts_that_show_the_app() {
        let headless = HostWindow {
            headless: true,
            ..HostWindow::default()
        };
        for target in [
            Target::Macos,
            Target::Linux,
            Target::Windows,
            Target::Gpui,
            Target::Ios,
            Target::Android,
        ] {
            assert!(headless.check(target, false).is_ok(), "{target:?}");
            assert!(headless.check(target, true).is_err(), "{target:?}");
        }
        for target in [Target::Catalyst, Target::Web] {
            assert!(headless.check(target, false).is_err(), "{target:?}");
        }
    }

    /// `--display` reaches the macOS host only, for a TSX entry.
    #[test]
    fn the_macos_host_takes_a_display() {
        let placed = HostWindow {
            display: Some(2),
            ..HostWindow::default()
        };
        assert!(placed.check(Target::Macos, false).is_ok());
        assert!(placed.check(Target::Macos, true).is_err());
        for target in [Target::Linux, Target::Windows, Target::Gpui, Target::Ios] {
            assert!(placed.check(target, false).is_err(), "{target:?}");
        }
        assert_eq!(placed.args(), ["--display", "2"]);
    }

    /// `--background` reaches the desktop hosts that run tests in the
    /// background, for a TSX entry.
    #[test]
    fn the_desktop_hosts_run_in_the_background() {
        let background = HostWindow {
            background: true,
            ..HostWindow::default()
        };
        for target in [Target::Macos, Target::Linux, Target::Windows, Target::Gpui] {
            assert!(background.check(target, false).is_ok(), "{target:?}");
        }
        assert!(background.check(Target::Macos, true).is_err());
        for target in [Target::Catalyst, Target::Ios, Target::Android, Target::Web] {
            assert!(background.check(target, false).is_err(), "{target:?}");
        }
        assert_eq!(background.args(), ["--background"]);
    }

    /// The desktop hosts get each app's own id, so each keeps its own data.
    #[test]
    fn hosts_get_the_apps_id() {
        let dir = std::env::temp_dir().join(format!("nsh-run-app-id-{}", std::process::id()));
        let (named, unnamed) = (dir.join("named"), dir.join("Notes"));
        for app in [&named, &unnamed] {
            std::fs::create_dir_all(app).unwrap();
            std::fs::write(app.join("App.tsx"), "").unwrap();
        }
        std::fs::write(named.join("nsh.json"), r#"{ "id": "com.acme.orders" }"#).unwrap();
        assert_eq!(
            crate::package::app_id(&named.join("App.tsx")).unwrap(),
            "com.acme.orders"
        );
        assert_eq!(
            crate::package::app_id(&unnamed.join("App.tsx")).unwrap(),
            "com.example.notes"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn gpui_is_a_target_with_its_own_host() {
        let target = Target::from_str("gpui", false).unwrap();
        assert_eq!(target, Target::Gpui);
        assert_eq!(target.platform().binary(false), "nsh-gpui-host");
    }

    /// The development host declares the app's languages as its packages
    /// do (`locales` and those its strings have text in), and takes the
    /// crates' translations for those languages only.
    #[test]
    fn dev_hosts_declare_the_apps_languages() {
        let mut config: crate::package::AppConfig = serde_json::from_value(serde_json::json!({
            "ios": { "infoPlistStrings": {
                "zh-Hans": { "NSCameraUsageDescription": "用相机拍照。" },
                "ko": {}
            } }
        }))
        .unwrap();
        config.localizations = vec!["ja".into()];
        let mut meta = crate::module_meta::ModuleMeta::default();
        for (language, text) in [("ja", "カメラ。"), ("de", "Kamera."), ("zh-Hans", "相机。")]
        {
            meta.ios_strings.insert(
                language.into(),
                serde_json::json!({ "NSCameraUsageDescription": text }),
            );
        }
        let strings = super::dev_host_strings(&config, &meta).unwrap();
        let files = super::localized_files(&strings);
        assert_eq!(
            files.keys().map(String::as_str).collect::<Vec<_>>(),
            ["ja", "zh-Hans"]
        );
        // The app's own text wins over the crate's.
        assert_eq!(
            files["zh-Hans"],
            "\"NSCameraUsageDescription\" = \"用相机拍照。\";\n"
        );
        let info =
            super::dev_host_info(super::info_plist(Target::Ios), &meta, &config, &strings).unwrap();
        let info = plist::Value::from_reader_xml(info.as_bytes()).unwrap();
        let languages: Vec<&str> = info.as_dictionary().unwrap()["CFBundleLocalizations"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(plist::Value::as_string)
            .collect();
        assert_eq!(languages, ["en", "ja", "zh-Hans"]);
        // An app without languages leaves the host's Info.plist as it is.
        let plain = crate::package::AppConfig::default();
        let none = crate::module_meta::ModuleMeta::default();
        assert_eq!(
            super::dev_host_info(
                super::info_plist(Target::Ios),
                &none,
                &plain,
                &Default::default()
            )
            .unwrap(),
            super::info_plist(Target::Ios)
        );
    }

    #[test]
    fn dev_host_applies_app_ios_info_plist_and_overrides_web_media_usage() {
        let config: crate::package::AppConfig = serde_json::from_value(serde_json::json!({
            "ios": {
                "infoPlist": {
                    "UISupportedInterfaceOrientations": [
                        "UIInterfaceOrientationLandscapeLeft",
                        "UIInterfaceOrientationLandscapeRight"
                    ],
                    "NSLocalNetworkUsageDescription": "Connect to local devices.",
                    "ITSAppUsesNonExemptEncryption": false,
                    "NSMicrophoneUsageDescription": "Record voice commands.",
                    "NSCameraUsageDescription": "Scan documents."
                }
            }
        }))
        .unwrap();
        let meta = crate::module_meta::ModuleMeta::default();
        for target in [Target::Ios, Target::Catalyst] {
            let xml = super::dev_host_info(
                super::info_plist(target),
                &meta,
                &config,
                &Default::default(),
            )
            .unwrap();
            let dict = plist::Value::from_reader_xml(xml.as_bytes())
                .unwrap()
                .into_dictionary()
                .unwrap();
            assert_eq!(
                dict["UISupportedInterfaceOrientations"],
                plist::Value::Array(vec![
                    "UIInterfaceOrientationLandscapeLeft".into(),
                    "UIInterfaceOrientationLandscapeRight".into(),
                ])
            );
            assert_eq!(
                dict["NSLocalNetworkUsageDescription"].as_string(),
                Some("Connect to local devices.")
            );
            assert_eq!(
                dict["ITSAppUsesNonExemptEncryption"].as_boolean(),
                Some(false)
            );
            assert_eq!(
                dict["NSMicrophoneUsageDescription"].as_string(),
                Some("Record voice commands.")
            );
            assert_eq!(
                dict["NSCameraUsageDescription"].as_string(),
                Some("Scan documents.")
            );
        }

        // Customizing one web media description keeps the default placeholder for the other.
        let partial: crate::package::AppConfig = serde_json::from_value(serde_json::json!({
            "ios": {
                "infoPlist": {
                    "NSMicrophoneUsageDescription": "Custom microphone prompt."
                }
            }
        }))
        .unwrap();
        let xml = super::dev_host_info(
            super::info_plist(Target::Ios),
            &meta,
            &partial,
            &Default::default(),
        )
        .unwrap();
        let dict = plist::Value::from_reader_xml(xml.as_bytes())
            .unwrap()
            .into_dictionary()
            .unwrap();
        assert_eq!(
            dict["NSMicrophoneUsageDescription"].as_string(),
            Some("Custom microphone prompt.")
        );
        assert_eq!(
            dict["NSCameraUsageDescription"].as_string(),
            Some("The app's web pages use the camera.")
        );
    }

    #[test]
    fn dev_host_info_prefers_app_over_crates_and_crates_over_defaults() {
        let mut meta = crate::module_meta::ModuleMeta::default();
        meta.ios_info.insert(
            "NSCameraUsageDescription".into(),
            "Crate camera usage.".into(),
        );
        meta.ios_info.insert(
            "NSSpeechRecognitionUsageDescription".into(),
            "Crate speech usage.".into(),
        );
        meta.ios_info.insert(
            "NSMicrophoneUsageDescription".into(),
            "Crate microphone usage.".into(),
        );
        meta.ios_info.insert(
            "NSPhotoLibraryUsageDescription".into(),
            "Crate photo library usage.".into(),
        );
        meta.ios_info.insert(
            "LSApplicationQueriesSchemes".into(),
            serde_json::json!(["whatsapp", "weixin"]),
        );

        // Crate metadata alone overrides the web media default placeholder.
        let empty_config = crate::package::AppConfig::default();
        let crate_only_xml = super::dev_host_info(
            super::info_plist(Target::Ios),
            &meta,
            &empty_config,
            &Default::default(),
        )
        .unwrap();
        let crate_only_dict = plist::Value::from_reader_xml(crate_only_xml.as_bytes())
            .unwrap()
            .into_dictionary()
            .unwrap();
        assert_eq!(
            crate_only_dict["NSCameraUsageDescription"].as_string(),
            Some("Crate camera usage.")
        );
        assert_eq!(
            crate_only_dict["NSSpeechRecognitionUsageDescription"].as_string(),
            Some("Crate speech usage.")
        );

        // App nsh.json wins over crate scalars, joins arrays without duplicates (app first),
        // and keeps explicit CFBundleLocalizations over computed defaults.
        let mut config: crate::package::AppConfig = serde_json::from_value(serde_json::json!({
            "ios": {
                "infoPlist": {
                    "NSMicrophoneUsageDescription": "App microphone usage.",
                    "NSPhotoLibraryUsageDescription": "App photo library usage.",
                    "LSApplicationQueriesSchemes": ["tel", "weixin"],
                    "CFBundleLocalizations": ["fr", "de"]
                }
            }
        }))
        .unwrap();
        config.localizations = vec!["ja".into()];
        let xml = super::dev_host_info(
            super::info_plist(Target::Ios),
            &meta,
            &config,
            &Default::default(),
        )
        .unwrap();
        let dict = plist::Value::from_reader_xml(xml.as_bytes())
            .unwrap()
            .into_dictionary()
            .unwrap();
        assert_eq!(
            dict["NSMicrophoneUsageDescription"].as_string(),
            Some("App microphone usage.")
        );
        assert_eq!(
            dict["NSPhotoLibraryUsageDescription"].as_string(),
            Some("App photo library usage.")
        );
        assert_eq!(
            dict["NSCameraUsageDescription"].as_string(),
            Some("Crate camera usage.")
        );
        assert_eq!(
            dict["NSSpeechRecognitionUsageDescription"].as_string(),
            Some("Crate speech usage.")
        );
        assert_eq!(
            dict["LSApplicationQueriesSchemes"],
            plist::Value::Array(vec!["tel".into(), "weixin".into(), "whatsapp".into()])
        );
        assert_eq!(
            dict["CFBundleLocalizations"],
            plist::Value::Array(vec!["fr".into(), "de".into()])
        );
    }

    #[test]
    fn dev_host_info_protects_reserved_and_host_keys() {
        for key in [
            "CFBundleExecutable",
            "CFBundleIdentifier",
            "CFBundleName",
            "CFBundlePackageType",
            "CFBundleSupportedPlatforms",
            "UIApplicationSupportsMultipleScenes",
        ] {
            let mut config = crate::package::AppConfig::default();
            config.ios.info_plist.insert(key.into(), "custom".into());
            let err = super::dev_host_info(
                super::info_plist(Target::Ios),
                &crate::module_meta::ModuleMeta::default(),
                &config,
                &Default::default(),
            )
            .unwrap_err();
            assert!(
                err.to_string().contains(key),
                "expected error mentioning {key}, got: {err}"
            );

            let mut meta = crate::module_meta::ModuleMeta::default();
            meta.ios_info.insert(key.into(), "custom".into());
            let err = super::dev_host_info(
                super::info_plist(Target::Ios),
                &meta,
                &crate::package::AppConfig::default(),
                &Default::default(),
            )
            .unwrap_err();
            assert!(
                err.to_string().contains(key),
                "expected crate error mentioning {key}, got: {err}"
            );
        }

        // Host-owned template keys stay protected on iOS.
        let ios_host_keys: crate::package::AppConfig = serde_json::from_value(serde_json::json!({
            "ios": {
                "infoPlist": {
                    "NSAppTransportSecurity": { "NSAllowsArbitraryLoads": true },
                    "UIDeviceFamily": [1],
                    "MinimumOSVersion": "16.0",
                    "UILaunchScreen": { "UIColorName": "CustomBg" }
                }
            }
        }))
        .unwrap();
        let ios_xml = super::dev_host_info(
            super::info_plist(Target::Ios),
            &crate::module_meta::ModuleMeta::default(),
            &ios_host_keys,
            &Default::default(),
        )
        .unwrap();
        let ios_dict = plist::Value::from_reader_xml(ios_xml.as_bytes())
            .unwrap()
            .into_dictionary()
            .unwrap();
        assert_eq!(
            ios_dict["NSAppTransportSecurity"].as_dictionary().unwrap()["NSAllowsLocalNetworking"]
                .as_boolean(),
            Some(true)
        );
        assert!(
            !ios_dict["NSAppTransportSecurity"]
                .as_dictionary()
                .unwrap()
                .contains_key("NSAllowsArbitraryLoads")
        );
        assert_eq!(
            ios_dict["UIDeviceFamily"],
            plist::Value::Array(vec![1.into(), 2.into()])
        );
        assert_eq!(ios_dict["MinimumOSVersion"].as_string(), Some("15.0"));
        assert!(
            ios_dict["UILaunchScreen"]
                .as_dictionary()
                .unwrap()
                .is_empty()
        );

        // Host-owned template keys stay protected on Catalyst.
        let catalyst_host_keys: crate::package::AppConfig =
            serde_json::from_value(serde_json::json!({
                "ios": {
                    "infoPlist": {
                        "UIDeviceFamily": [1, 2],
                        "LSMinimumSystemVersion": "15.0"
                    }
                }
            }))
            .unwrap();
        let catalyst_xml = super::dev_host_info(
            super::info_plist(Target::Catalyst),
            &crate::module_meta::ModuleMeta::default(),
            &catalyst_host_keys,
            &Default::default(),
        )
        .unwrap();
        let catalyst_dict = plist::Value::from_reader_xml(catalyst_xml.as_bytes())
            .unwrap()
            .into_dictionary()
            .unwrap();
        assert_eq!(
            catalyst_dict["UIDeviceFamily"],
            plist::Value::Array(vec![6.into()])
        );
        assert_eq!(
            catalyst_dict["LSMinimumSystemVersion"].as_string(),
            Some("11.0")
        );
    }

    /// The simulator holds the host as the app: its id and name, or the
    /// shared host's when `nsh.json` has none; a change signs it again.
    #[test]
    fn ios_host_is_the_app() {
        let dir = std::env::temp_dir().join(format!("nsh-ios-host-app-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let host = dir.join("nsh-ios-host");
        std::fs::write(&host, "host").unwrap();
        let work = dir.join("work");
        let meta = crate::module_meta::ModuleMeta::default();
        let signs = std::cell::Cell::new(0usize);
        let package = |cfg: &crate::package::AppConfig| {
            let app = super::package_ios_with(
                &work,
                "ios",
                &host,
                cfg,
                super::dev_host_id(cfg.id.as_deref()),
                &meta,
                false,
                &plist::Dictionary::new(),
                &[],
                |app, _, _| {
                    signs.set(signs.get() + 1);
                    std::fs::create_dir_all(app.join("_CodeSignature"))?;
                    Ok(())
                },
            )
            .unwrap();
            plist::Value::from_file(app.join("Info.plist"))
                .unwrap()
                .into_dictionary()
                .unwrap()
        };
        let text = |info: &plist::Dictionary, key: &str| {
            info.get(key)
                .and_then(plist::Value::as_string)
                .map(str::to_owned)
        };

        let shared = package(&crate::package::AppConfig::default());
        assert_eq!(
            text(&shared, "CFBundleIdentifier").as_deref(),
            Some(super::BUNDLE_ID)
        );
        assert_eq!(
            text(&shared, "CFBundleName").as_deref(),
            Some(super::APP_NAME)
        );
        assert_eq!(text(&shared, "CFBundleDisplayName"), None);
        assert_eq!(signs.get(), 1);

        let notes: crate::package::AppConfig =
            serde_json::from_value(serde_json::json!({ "id": "com.acme.notes", "name": "Notes" }))
                .unwrap();
        let app = package(&notes);
        assert_eq!(
            text(&app, "CFBundleIdentifier").as_deref(),
            Some("com.acme.notes")
        );
        assert_eq!(text(&app, "CFBundleName").as_deref(), Some("Notes"));
        assert_eq!(text(&app, "CFBundleDisplayName").as_deref(), Some("Notes"));
        assert_eq!(signs.get(), 2);
        package(&notes);
        assert_eq!(signs.get(), 2);

        // A name alone keeps the shared id.
        let named: crate::package::AppConfig =
            serde_json::from_value(serde_json::json!({ "name": "Notes" })).unwrap();
        let app = package(&named);
        assert_eq!(
            text(&app, "CFBundleIdentifier").as_deref(),
            Some(super::BUNDLE_ID)
        );
        assert_eq!(text(&app, "CFBundleDisplayName").as_deref(), Some("Notes"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn package_ios_skips_rewrite_and_resign_when_info_plist_is_unchanged() {
        let dir = std::env::temp_dir().join(format!("nsh-package-ios-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let host = dir.join("nsh-ios-host");
        std::fs::write(&host, "host v1").unwrap();
        let work = dir.join("work");
        let meta = crate::module_meta::ModuleMeta::default();
        let signs = std::cell::Cell::new(0usize);
        let package = |cfg: &crate::package::AppConfig| {
            super::package_ios_with(
                &work,
                "ios",
                &host,
                cfg,
                super::dev_host_id(cfg.id.as_deref()),
                &meta,
                false,
                &plist::Dictionary::new(),
                &[],
                |app, _, _| {
                    signs.set(signs.get() + 1);
                    // As codesign: the signature goes in the binary too.
                    let binary = app.join("nsh-ios-host");
                    let signed = std::fs::read_to_string(&binary)? + " signed";
                    std::fs::write(&binary, signed)?;
                    std::fs::create_dir_all(app.join("_CodeSignature"))?;
                    Ok(())
                },
            )
            .unwrap()
        };

        let config_v1: crate::package::AppConfig = serde_json::from_value(serde_json::json!({
            "ios": {
                "infoPlist": {
                    "UISupportedInterfaceOrientations": [
                        "UIInterfaceOrientationLandscapeLeft",
                        "UIInterfaceOrientationLandscapeRight"
                    ],
                    "NSMicrophoneUsageDescription": "Record voice notes in dev."
                }
            }
        }))
        .unwrap();
        let app = package(&config_v1);
        assert_eq!(signs.get(), 1);
        let dict = plist::Value::from_file(app.join("Info.plist"))
            .unwrap()
            .into_dictionary()
            .unwrap();
        assert_eq!(
            dict["UISupportedInterfaceOrientations"],
            plist::Value::Array(vec![
                "UIInterfaceOrientationLandscapeLeft".into(),
                "UIInterfaceOrientationLandscapeRight".into(),
            ])
        );
        assert_eq!(
            dict["NSMicrophoneUsageDescription"].as_string(),
            Some("Record voice notes in dev.")
        );

        // Identical inputs must keep info_changed == false and avoid re-signing.
        package(&config_v1);
        assert_eq!(signs.get(), 1);

        // Changing ios.infoPlist updates Info.plist and triggers signing once.
        let config_v2: crate::package::AppConfig = serde_json::from_value(serde_json::json!({
            "ios": {
                "infoPlist": {
                    "UISupportedInterfaceOrientations": [
                        "UIInterfaceOrientationLandscapeLeft",
                        "UIInterfaceOrientationLandscapeRight"
                    ],
                    "NSMicrophoneUsageDescription": "Record updated voice notes in dev."
                }
            }
        }))
        .unwrap();
        package(&config_v2);
        assert_eq!(signs.get(), 2);
        let dict_v2 = plist::Value::from_file(app.join("Info.plist"))
            .unwrap()
            .into_dictionary()
            .unwrap();
        assert_eq!(
            dict_v2["NSMicrophoneUsageDescription"].as_string(),
            Some("Record updated voice notes in dev.")
        );

        // Identical updated inputs avoid re-signing again.
        package(&config_v2);
        assert_eq!(signs.get(), 2);

        // A new build of the host is copied and signed.
        std::fs::write(&host, "host v1, rebuilt").unwrap();
        package(&config_v2);
        assert_eq!(signs.get(), 3);
        assert_eq!(
            std::fs::read_to_string(app.join("nsh-ios-host")).unwrap(),
            "host v1, rebuilt signed"
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn package_ios_omits_codesign_entitlements_when_embedded_in_binary() {
        let dir = std::env::temp_dir().join(format!(
            "nsh-package-ios-embedded-ent-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let host = dir.join("nsh-ios-host");
        std::fs::write(&host, "host v1").unwrap();
        let work = dir.join("work");
        let meta = crate::module_meta::ModuleMeta::default();
        let cfg: crate::package::AppConfig = serde_json::from_value(serde_json::json!({
            "ios": {
                "entitlements": {
                    "com.apple.security.application-groups": ["group.com.acme.notes"],
                    "keychain-access-groups": ["TEAMID.com.acme.shared"]
                }
            }
        }))
        .unwrap();

        // Prebuilt pure-TSX host (embedded_entitlements = false) writes the
        // entitlements plist for ad-hoc codesign.
        let saw_entitlements = std::cell::Cell::new(false);
        super::package_ios_with(
            &work,
            "ios",
            &host,
            &cfg,
            super::dev_host_id(cfg.id.as_deref()),
            &meta,
            false,
            &plist::Dictionary::new(),
            &[],
            |app, _, ent| {
                saw_entitlements.set(ent.exists());
                std::fs::create_dir_all(app.join("_CodeSignature"))?;
                Ok(())
            },
        )
        .unwrap();
        assert!(saw_entitlements.get());

        // RustApp-linked host (embedded_entitlements = true) removes the
        // codesign entitlements file so ad-hoc codesign runs without
        // `--entitlements` and avoids AMFI / split-brain conflicts.
        let saw_entitlements_after = std::cell::Cell::new(true);
        super::package_ios_with(
            &work,
            "ios",
            &host,
            &cfg,
            super::dev_host_id(cfg.id.as_deref()),
            &meta,
            true,
            &plist::Dictionary::new(),
            &[],
            |app, _, ent| {
                saw_entitlements_after.set(ent.exists());
                std::fs::create_dir_all(app.join("_CodeSignature"))?;
                Ok(())
            },
        )
        .unwrap();
        assert!(!saw_entitlements_after.get());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn android_host_merges_manifest_entries_and_rebuilds_when_they_change() {
        use crate::{module_meta::ModuleMeta, package::AndroidConfig};
        let mut meta = ModuleMeta::default();
        meta.android_permissions
            .push("android.permission.WAKE_LOCK".into());
        meta.android_queries
            .push(r#"<package android:name="com.example.wallet"/>"#.into());
        meta.android_application
            .push(r#"<service android:name=".Playback"/>"#.into());
        let shared = super::android_host_manifest(None, &meta).unwrap();
        let mut app = AndroidConfig::default();
        let stamp = |app: &AndroidConfig| {
            let merged = super::android_host_manifest(Some(app), &meta).unwrap();
            super::android_host_version("runtime".into(), &merged, Test(DevRoute::Reverse))
        };
        let base = stamp(&app);
        app.permissions.push("WAKE_LOCK".into());
        app.queries.clone_from(&meta.android_queries);
        app.application.clone_from(&meta.android_application);
        assert_eq!(base, stamp(&app));
        app.permissions.push("FOREGROUND_SERVICE".into());
        let permissions = stamp(&app);
        assert_ne!(base, permissions);
        app.queries
            .push(r#"<package android:name="com.example.player"/>"#.into());
        let queries = stamp(&app);
        assert_ne!(permissions, queries);
        app.application
            .push(r#"<receiver android:name=".Widget"/>"#.into());
        let application = stamp(&app);
        assert_ne!(queries, application);
        app.features.push(crate::package::AndroidFeature {
            name: "android.hardware.camera".into(),
            required: true,
            owner: None,
        });
        let features = stamp(&app);
        assert_ne!(application, features);
        app.features[0].required = false;
        assert_ne!(features, stamp(&app));
        let merged = super::android_host_manifest(Some(&app), &meta).unwrap();
        assert_eq!(
            merged.permissions,
            [
                crate::package::AndroidPermission::new("android.permission.WAKE_LOCK"),
                crate::package::AndroidPermission::new("android.permission.FOREGROUND_SERVICE"),
            ]
        );
        assert_eq!(merged.queries, app.queries);
        assert_eq!(merged.application, app.application);
        assert_eq!(shared.permissions, meta.android_permissions);
        assert_eq!(shared.queries, meta.android_queries);
        assert_eq!(shared.application, meta.android_application);
        app.permissions.push("bad permission".into());
        assert!(super::android_host_manifest(Some(&app), &meta).is_err());

        // Structured permission attributes participate in the dev host stamp
        // so changing `maxSdkVersion` or `usesPermissionFlags` rebuilds the APK.
        let mut attr_meta = ModuleMeta::default();
        attr_meta
            .android_permissions
            .push(crate::package::AndroidPermission {
                name: "android.permission.BLUETOOTH_SCAN".into(),
                max_sdk_version: None,
                uses_permission_flags: Some("neverForLocation".into()),
            });
        let stamp_attr = |app: &AndroidConfig| {
            let merged = super::android_host_manifest(Some(app), &attr_meta).unwrap();
            super::android_host_version("runtime".into(), &merged, Test(DevRoute::Reverse))
        };
        let mut attr_app = AndroidConfig::default();
        let crate_only = stamp_attr(&attr_app);
        attr_app
            .permissions
            .push(crate::package::AndroidPermission {
                name: "BLUETOOTH_SCAN".into(),
                max_sdk_version: None,
                uses_permission_flags: Some("neverForLocation".into()),
            });
        assert_eq!(crate_only, stamp_attr(&attr_app));
        attr_app.permissions[0].max_sdk_version = Some(34);
        let with_max_sdk = stamp_attr(&attr_app);
        assert_ne!(crate_only, with_max_sdk);
        attr_app.permissions[0].uses_permission_flags = None;
        let without_flags = stamp_attr(&attr_app);
        assert_ne!(with_max_sdk, without_flags);

        // Development host enforces the same crate clash / app-override rules
        // as Android packaging.
        let clash_json = serde_json::json!({
            "packages": [
                {
                    "id": "ble-a 0.1.0",
                    "name": "ble-a",
                    "manifest_path": "/ble-a/Cargo.toml",
                    "metadata": { "nsh": { "android": { "permissions": [
                        { "name": "BLUETOOTH_SCAN", "usesPermissionFlags": "neverForLocation" }
                    ] } } }
                },
                {
                    "id": "ble-b 0.1.0",
                    "name": "ble-b",
                    "manifest_path": "/ble-b/Cargo.toml",
                    "metadata": { "nsh": { "android": { "permissions": ["BLUETOOTH_SCAN"] } } }
                }
            ],
            "resolve": { "nodes": [
                { "id": "ble-a 0.1.0", "features": [] },
                { "id": "ble-b 0.1.0", "features": [] }
            ] }
        });
        let (clash_meta, _) = ModuleMeta::from_metadata(&clash_json).unwrap();
        let err = super::android_host_manifest(Some(&AndroidConfig::default()), &clash_meta)
            .unwrap_err()
            .to_string();
        assert!(err.contains("ble-a") && err.contains("ble-b"), "{err}");
        assert!(super::android_host_manifest(None, &clash_meta).is_err());

        let mut override_app = AndroidConfig::default();
        override_app.permissions.push("BLUETOOTH_SCAN".into());
        let settled = super::android_host_manifest(Some(&override_app), &clash_meta).unwrap();
        assert_eq!(
            settled.permissions,
            [crate::package::AndroidPermission::new(
                "android.permission.BLUETOOTH_SCAN"
            )]
        );
        assert!(
            !settled
                .crate_permission_owners
                .contains_key("android.permission.BLUETOOTH_SCAN")
        );

        // When libraries are present, moving a permission from crate-only to an
        // explicit app declaration changes provenance and updates the stamp.
        let mut with_lib_crate_only = AndroidConfig::default();
        with_lib_crate_only.libraries.push(crate::android::Library {
            path: std::path::PathBuf::from("vendor.aar"),
            listed: "nsh.json".into(),
            owner: None,
        });
        let mut with_lib_app_override = with_lib_crate_only.clone();
        with_lib_app_override
            .permissions
            .push(crate::package::AndroidPermission {
                name: "BLUETOOTH_SCAN".into(),
                max_sdk_version: None,
                uses_permission_flags: Some("neverForLocation".into()),
            });
        assert_ne!(
            stamp_attr(&with_lib_crate_only),
            stamp_attr(&with_lib_app_override)
        );
    }

    #[test]
    fn android_dev_host_stamp_tracks_cleartext_policy() {
        let android = crate::package::AndroidConfig::default();
        let config = |uses_cleartext_traffic: bool| super::AndroidHostConfig {
            package: super::BUNDLE_ID,
            label: super::APP_NAME,
            icon: None,
            android: &android,
            target_sdk: crate::android::DEFAULT_TARGET_SDK,
            min_sdk: crate::android::MIN_SDK,
            screen_orientation: None,
            extract_native_libs: None,
            schemes: &[],
            uses_cleartext_traffic,
        };
        let loopback_cfg = config(false);
        let any_cfg = config(true);

        use crate::android::Cleartext;
        assert_eq!(
            Test(DevRoute::Reverse).cleartext(),
            Cleartext::Dev(DevRoute::Reverse)
        );
        assert_eq!(
            Test(DevRoute::HostLoopback).cleartext(),
            Cleartext::Dev(DevRoute::HostLoopback)
        );
        assert_eq!(
            Test(DevRoute::Emulator).cleartext(),
            Cleartext::Dev(DevRoute::Emulator)
        );
        assert_eq!(
            App(&loopback_cfg).cleartext(),
            Cleartext::Dev(DevRoute::Reverse)
        );
        assert_eq!(App(&any_cfg).cleartext(), Cleartext::Any);

        let base = "classes.dex:100:1";
        let shared_stamp =
            super::android_host_version(base.to_owned(), &android, Test(DevRoute::Reverse));
        let host_loopback_stamp =
            super::android_host_version(base.to_owned(), &android, Test(DevRoute::HostLoopback));
        let loopback_stamp =
            super::android_host_version(base.to_owned(), &android, App(&loopback_cfg));
        let any_stamp = super::android_host_version(base.to_owned(), &android, App(&any_cfg));

        assert_eq!(shared_stamp, host_loopback_stamp);
        assert_eq!(shared_stamp, loopback_stamp);
        let emulator_stamp =
            super::android_host_version(base.to_owned(), &android, Test(DevRoute::Emulator));
        assert_ne!(shared_stamp, emulator_stamp);
        assert_ne!(loopback_stamp, any_stamp);
        // Both differ from an older stamp that recorded no cleartext policy,
        // so upgrading from an older dev host rebuilds the APK.
        assert_ne!(loopback_stamp, base);
        assert_ne!(any_stamp, base);
    }

    #[test]
    fn android_host_stamp_changes_with_screen_orientation() {
        let android = crate::package::AndroidConfig::default();
        let host = |screen_orientation| super::AndroidHostConfig {
            package: super::BUNDLE_ID,
            label: super::APP_NAME,
            icon: None,
            android: &android,
            target_sdk: crate::android::DEFAULT_TARGET_SDK,
            min_sdk: crate::android::MIN_SDK,
            screen_orientation,
            extract_native_libs: None,
            schemes: &[],
            uses_cleartext_traffic: false,
        };
        let shared =
            super::android_host_version("runtime-v1".to_owned(), &android, Test(DevRoute::Reverse));
        let unset =
            super::android_host_version("runtime-v1".to_owned(), &android, App(&host(None)));
        assert_eq!(unset, shared);
        assert!(!unset.contains("screenOrientation"), "{unset}");

        let landscape = super::android_host_version(
            "runtime-v1".to_owned(),
            &android,
            App(&host(Some("landscape"))),
        );
        let sensor_landscape = super::android_host_version(
            "runtime-v1".to_owned(),
            &android,
            App(&host(Some("sensorLandscape"))),
        );
        assert_ne!(landscape, unset);
        assert_ne!(landscape, sensor_landscape);
        assert!(
            landscape.contains("\nscreenOrientation landscape\n"),
            "{landscape}"
        );
        assert!(
            sensor_landscape.contains("\nscreenOrientation sensorLandscape\n"),
            "{sensor_landscape}"
        );
    }

    /// The host takes the app's name and icon: another of either builds it
    /// again, as does a new image under the same path.
    #[test]
    fn removes_the_icon_files_of_alternates() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("nsh-host-icons-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let app = dir.join("NshDev.app");
        fs::create_dir_all(&app).unwrap();
        let info = br#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>CFBundleIcons~ipad</key><dict>
<key>CFBundlePrimaryIcon</key><dict><key>CFBundleIconFiles</key><array><string>AppIcon60x60</string></array></dict>
<key>CFBundleAlternateIcons</key><dict><key>Sunset</key><dict><key>CFBundleIconFiles</key><array><string>Sunset60x60</string></array></dict></dict>
</dict></dict></plist>"#;
        fs::write(dir.join("icon.plist"), info).unwrap();
        for file in [
            "Assets.car",
            "AppIcon60x60@2x.png",
            "Sunset60x60@2x.png",
            "Sunset60x60@2x~ipad.png",
            "Sunset.png",
            "logo.png",
        ] {
            fs::write(app.join(file), "").unwrap();
        }
        assert!(super::remove_ios_host_icon(&app, &dir).unwrap());
        let mut left: Vec<_> = fs::read_dir(&app)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["Sunset.png", "logo.png"]);
        assert!(!dir.join("icon.plist").exists());
        assert!(!super::remove_ios_host_icon(&app, &dir).unwrap());
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The development host takes the app's asset catalog, with an `icon`
    /// or without, and compiles it again only when a file in it changed.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires Xcode"]
    fn ios_host_follows_the_apps_asset_catalog() {
        use std::{fs, path::Path};
        let dir = std::env::temp_dir().join(format!("nsh-host-catalog-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let app = dir.join("NshDev.app");
        fs::create_dir_all(&app).unwrap();
        let catalog = dir.join("Assets.xcassets");
        crate::package::tests::write_icon_set(&catalog, "Sunset", [240, 110, 20]);
        let icon = dir.join("icon.png");
        fs::copy(catalog.join("Sunset.appiconset/icon.png"), &icon).unwrap();
        let compile = |icon: Option<&Path>, catalog: Option<&Path>| {
            super::ios_host_icon(icon, catalog, &app, &dir, "iphonesimulator", "15.0")
        };
        let alternates = |keys: &plist::Dictionary| -> Vec<String> {
            keys["CFBundleIcons"]
                .as_dictionary()
                .and_then(|icons| icons.get("CFBundleAlternateIcons")?.as_dictionary())
                .map(|icons| icons.keys().cloned().collect())
                .unwrap_or_default()
        };
        let (keys, changed) = compile(Some(&icon), Some(&catalog)).unwrap();
        assert!(changed);
        assert_eq!(alternates(&keys), ["Sunset"]);
        assert!(!compile(Some(&icon), Some(&catalog)).unwrap().1);
        fs::copy(&icon, catalog.join("Sunset.appiconset/other.png")).unwrap();
        assert!(compile(Some(&icon), Some(&catalog)).unwrap().1);
        let (keys, changed) = compile(Some(&icon), None).unwrap();
        assert!(changed);
        assert!(alternates(&keys).is_empty());
        assert!(compile(None, Some(&catalog)).is_err());
        fs::remove_dir_all(catalog.join("Sunset.appiconset")).unwrap();
        fs::create_dir(catalog.join("Brand.colorset")).unwrap();
        fs::write(
            catalog.join("Brand.colorset/Contents.json"),
            r#"{"colors":[{"idiom":"universal","color":{"color-space":"srgb","components":{"red":"1","green":"0","blue":"0","alpha":"1"}}}],"info":{"author":"xcode","version":1}}"#,
        )
        .unwrap();
        assert!(compile(None, Some(&catalog)).unwrap().1);
        assert!(!compile(None, Some(&catalog)).unwrap().1);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn android_host_stamp_tracks_the_apps_label_and_icon() {
        let dir =
            std::env::temp_dir().join(format!("nsh-android-host-icon-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let png = dir.join("icon.png");
        std::fs::write(&png, "v1").unwrap();
        let android = crate::package::AndroidConfig::default();
        let host = |label, icon| super::AndroidHostConfig {
            package: "com.acme.notes",
            label,
            icon,
            android: &android,
            target_sdk: crate::android::DEFAULT_TARGET_SDK,
            min_sdk: crate::android::MIN_SDK,
            screen_orientation: None,
            extract_native_libs: None,
            schemes: &[],
            uses_cleartext_traffic: false,
        };
        let stamp = |config: &super::AndroidHostConfig<'_>| {
            super::android_host_version("runtime-v1".to_owned(), &android, App(config))
        };
        let default = stamp(&host(super::APP_NAME, None));
        assert!(!default.contains("\nlabel "), "{default}");
        let named = stamp(&host("Notes", None));
        assert!(named.contains("\nlabel Notes\n"), "{named}");
        let icon = Some(crate::android::Icon::Image(&png));
        let with_icon = stamp(&host("Notes", icon));
        assert_ne!(with_icon, named);
        std::fs::write(&png, "v2").unwrap();
        assert_ne!(stamp(&host("Notes", icon)), with_icon);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn android_host_stamp_records_extract_native_libs_only_when_set() {
        let android = crate::package::AndroidConfig::default();
        let host = |extract_native_libs| super::AndroidHostConfig {
            package: super::BUNDLE_ID,
            label: super::APP_NAME,
            icon: None,
            android: &android,
            target_sdk: crate::android::DEFAULT_TARGET_SDK,
            min_sdk: crate::android::MIN_SDK,
            screen_orientation: None,
            extract_native_libs,
            schemes: &[],
            uses_cleartext_traffic: false,
        };
        let base = "runtime-v1".to_owned();
        let shared = super::android_host_version(base.clone(), &android, Test(DevRoute::Reverse));
        let unset = super::android_host_version(base.clone(), &android, App(&host(None)));
        let enabled = super::android_host_version(base.clone(), &android, App(&host(Some(true))));
        let disabled = super::android_host_version(base, &android, App(&host(Some(false))));
        assert_eq!(unset, shared);
        assert!(!unset.contains("extractNativeLibs"), "{unset}");
        assert!(enabled.contains("\nextractNativeLibs true\n"), "{enabled}");
        assert!(
            disabled.contains("\nextractNativeLibs false\n"),
            "{disabled}"
        );
        assert_ne!(enabled, unset);
        assert_ne!(enabled, disabled);
    }

    #[test]
    fn catalyst_dev_host_holds_registered_assets() {
        let dir = std::env::temp_dir().join(format!("nsh-catalyst-assets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let host = dir.join("nsh-ios-host");
        std::fs::write(&host, "host").unwrap();
        let (probe, nested) = (dir.join("probe.txt"), dir.join("nested.dat"));
        std::fs::write(&probe, "v1").unwrap();
        std::fs::write(&nested, "extra").unwrap();
        let asset = |path: &str, source: &std::path::Path| crate::build::Asset {
            path: path.to_owned(),
            source: source.to_path_buf(),
            targets: Vec::new(),
        };
        let work = dir.join("catalyst");
        let pack = |assets: &[crate::build::Asset]| {
            super::package_catalyst(&work, &host, &Default::default(), assets).unwrap()
        };
        let read = |app: &std::path::Path, path: &str| {
            std::fs::read_to_string(app.join("Contents/Resources/nsh/assets").join(path)).ok()
        };

        let app = pack(&[
            asset("@demo/probe.txt", &probe),
            asset("@demo/sub/nested.dat", &nested),
        ]);
        assert_eq!(read(&app, "@demo/probe.txt").as_deref(), Some("v1"));
        assert_eq!(read(&app, "@demo/sub/nested.dat").as_deref(), Some("extra"));

        // A changed source is copied again; one no longer registered goes.
        std::fs::write(&probe, "v2").unwrap();
        let app = pack(&[asset("@demo/probe.txt", &probe)]);
        assert_eq!(read(&app, "@demo/probe.txt").as_deref(), Some("v2"));
        assert_eq!(read(&app, "@demo/sub/nested.dat"), None);

        let app = pack(&[]);
        assert!(!app.join("Contents/Resources/nsh/assets").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dev_host_assets_sync_before_codesign_and_clean_stale() {
        let dir = std::env::temp_dir().join(format!("nsh-dev-assets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (ios_host, mac_host) = (dir.join("nsh-ios-host"), dir.join("nsh-macos-host"));
        std::fs::write(&ios_host, "ios").unwrap();
        std::fs::write(&mac_host, "mac").unwrap();
        let (src_a, src_b) = (dir.join("probe.txt"), dir.join("nested.dat"));
        std::fs::write(&src_a, "v1").unwrap();
        std::fs::write(&src_b, "extra").unwrap();
        let work = dir.join("work");
        let asset = |p: &str, s: &std::path::Path| crate::build::Asset {
            path: p.to_owned(),
            source: s.to_path_buf(),
            targets: Vec::new(),
        };
        let both = [
            asset("@demo/probe.txt", &src_a),
            asset("@demo/sub/nested.dat", &src_b),
        ];

        // iOS: staged before sign, skips unchanged, re-copies same-length edit,
        // invalidates `_CodeSignature` before mid-copy failure, cleans stale files.
        let (ios_signs, saw_ios) = (std::cell::Cell::new(0usize), std::cell::RefCell::new(None));
        let pack_ios = |assets: &[crate::build::Asset]| {
            super::package_ios_with(
                &work,
                "ios",
                &ios_host,
                &Default::default(),
                super::BUNDLE_ID,
                &Default::default(),
                false,
                &Default::default(),
                assets,
                |app, _, _| {
                    ios_signs.set(ios_signs.get() + 1);
                    *saw_ios.borrow_mut() =
                        std::fs::read_to_string(app.join("nsh/assets/@demo/probe.txt")).ok();
                    std::fs::create_dir_all(app.join("_CodeSignature"))?;
                    Ok(())
                },
            )
        };
        let ios_app = pack_ios(&both).unwrap();
        assert_eq!(
            (ios_signs.get(), saw_ios.borrow().as_deref()),
            (1, Some("v1"))
        );
        pack_ios(&both).unwrap();
        assert_eq!(ios_signs.get(), 1);
        std::fs::write(&src_a, "v2").unwrap();
        pack_ios(&both).unwrap();
        assert_eq!(
            (ios_signs.get(), saw_ios.borrow().as_deref()),
            (2, Some("v2"))
        );
        assert!(pack_ios(&[asset("@demo/missing.txt", &dir.join("missing"))]).is_err());
        assert!(!ios_app.join("_CodeSignature").exists());
        pack_ios(&[asset("@demo/probe.txt", &src_a)]).unwrap();
        assert_eq!(ios_signs.get(), 3);
        assert!(!ios_app.join("nsh/assets/@demo/sub").exists());
        pack_ios(&[]).unwrap();
        assert!((ios_signs.get() == 4) && !ios_app.join("nsh").exists());

        // macOS: BUNDLE_ID ad-hoc, app id with --sign, cleans bundle when last asset is removed.
        let (mac_signs, saw_mac) = (std::cell::Cell::new(0usize), std::cell::RefCell::new(None));
        let pack_mac = |sign: Option<&str>, assets: &[crate::build::Asset]| {
            super::package_macos_dev_with(
                &work,
                &mac_host,
                "Demo",
                "com.example.demo",
                sign,
                assets,
                |app, _, _| {
                    mac_signs.set(mac_signs.get() + 1);
                    *saw_mac.borrow_mut() = std::fs::read_to_string(
                        app.join("Contents/Resources/nsh/assets/@demo/probe.txt"),
                    )
                    .ok();
                    std::fs::create_dir_all(app.join("Contents/_CodeSignature"))?;
                    Ok(())
                },
            )
            .unwrap()
        };
        let (mac_app, _) = pack_mac(None, &both);
        let plist_id = || {
            plist::Value::from_file(mac_app.join("Contents/Info.plist"))
                .unwrap()
                .into_dictionary()
                .unwrap()["CFBundleIdentifier"]
                .as_string()
                .unwrap()
                .to_owned()
        };
        assert_eq!(
            (
                mac_signs.get(),
                saw_mac.borrow().as_deref(),
                plist_id().as_str()
            ),
            (1, Some("v2"), super::BUNDLE_ID)
        );
        pack_mac(None, &both);
        assert_eq!(mac_signs.get(), 1);
        pack_mac(Some("Apple Development: Test"), &both);
        assert_eq!(
            (mac_signs.get(), plist_id().as_str()),
            (2, "com.example.demo")
        );
        let fallback = super::prepare_macos_dev_host(
            &work,
            &work.join("signed"),
            mac_host.clone(),
            "Demo",
            "com.example.demo",
            None,
            &[],
        )
        .unwrap();
        assert_eq!(fallback, mac_host);
        assert!(!mac_app.exists() && !mac_app.with_extension("signing").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sync_dev_host_assets_rejects_invalid_paths_and_symlinks() {
        let dir = std::env::temp_dir().join(format!("nsh-assets-guard-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("file.txt");
        std::fs::write(&src, "x").unwrap();
        let (work, rel) = (
            dir.join("work"),
            std::path::Path::new("ios/NshDev.app/nsh/assets"),
        );
        for bad in ["", "/abs.txt", "../escape.txt", "@pkg/../a.txt", "a\\b.txt"] {
            let a = crate::build::Asset {
                path: bad.into(),
                source: src.clone(),
                targets: Vec::new(),
            };
            assert!(super::sync_dev_host_assets(&work, rel, &[a], || Ok(())).is_err());
        }
        #[cfg(unix)]
        {
            let outside = dir.join("outside");
            std::fs::create_dir_all(outside.join("assets")).unwrap();
            let sentinel = outside.join("assets/keep.txt");
            std::fs::write(&sentinel, "do not delete").unwrap();
            std::fs::create_dir_all(work.join("ios/NshDev.app")).unwrap();
            std::os::unix::fs::symlink(&outside, work.join("ios/NshDev.app/nsh")).unwrap();
            assert!(super::sync_dev_host_assets(&work, rel, &[], || Ok(())).is_err());
            let a = crate::build::Asset {
                path: "@demo/file.txt".into(),
                source: src,
                targets: Vec::new(),
            };
            assert!(super::sync_dev_host_assets(&work, rel, &[a], || Ok(())).is_err());
            std::fs::create_dir_all(work.join("macos")).unwrap();
            std::os::unix::fs::symlink(&outside, work.join("macos/NshDev.app")).unwrap();
            assert!(
                super::prepare_macos_dev_host(
                    &work,
                    &work.join("s"),
                    dir.join("h"),
                    "D",
                    "com.e.d",
                    None,
                    &[]
                )
                .is_err()
            );
            assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), "do not delete");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn dev_host_bundles_pass_codesign_verify_with_registered_assets() {
        let dir = std::env::temp_dir().join(format!("nsh-dev-codesign-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (ios_host, mac_host, src) = (
            dir.join("nsh-ios-host"),
            dir.join("nsh-macos-host"),
            dir.join("probe.txt"),
        );
        std::fs::copy("/usr/bin/true", &ios_host).unwrap();
        std::fs::copy("/usr/bin/true", &mac_host).unwrap();
        let asset = crate::build::Asset {
            path: "@demo/probe.txt".into(),
            source: src.clone(),
            targets: Vec::new(),
        };
        let work = dir.join("work");
        for content in ["sealed v1", "sealed v2"] {
            std::fs::write(&src, content).unwrap();
            let ios_app = super::package_ios_with(
                &work,
                "ios",
                &ios_host,
                &Default::default(),
                super::BUNDLE_ID,
                &Default::default(),
                false,
                &Default::default(),
                std::slice::from_ref(&asset),
                |app, _, _| crate::package::codesign(app, "-", None),
            )
            .unwrap();
            crate::package::codesign_verify(&ios_app).unwrap();
            let (mac_app, _) = super::package_macos_dev(
                &work,
                &mac_host,
                "Demo",
                "com.example.demo",
                None,
                std::slice::from_ref(&asset),
            )
            .unwrap();
            crate::package::codesign_verify(&mac_app).unwrap();
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
