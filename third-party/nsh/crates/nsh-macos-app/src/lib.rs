//! The executable of a packaged nsh app (`nsh package --target macos`):
//! runs the bundle in its app bundle's resources (`nsh/bundle.nshc`, assets
//! in `nsh/assets`, the app's name, appearance and activation policy in
//! `nsh/app.json`), or a newer signed package of its code it downloaded
//! (`nsh_engine::updates`).
//!
//! A library so that an app with Rust components of its own (`nsh.json`
//! `"rust"`) builds the release runner with them: its `main` calls
//! `nsh_platform_macos::set_ui_sets` and then [`main`]. A Rust app
//! (`nsh.json` `"root"`) calls [`run_rust`] with its root instead, built
//! without the feature `js`: the runner then links no QuickJS.

/// Runs the release runner (until its window closes).
#[cfg(all(target_os = "macos", feature = "js"))]
pub fn main() -> std::process::ExitCode {
    use nsh_platform_macos::{AppSource, AssetBase, Bundle, run_app};

    let (dir, mut options) = setup(None);
    // SAFETY: the bytecode is a resource of this app's own bundle (which
    // the code signature covers).
    let bundle = match unsafe { Bundle::read_trusted(&dir.join("bundle.nshc")) } {
        Ok(bundle) => bundle,
        Err(err) => {
            log::error!("cannot read the app bundle in {}: {err}", dir.display());
            return std::process::ExitCode::FAILURE;
        }
    };
    let support_dir = nsh_engine::support_dir();
    let launch = nsh_engine::updates::launch(
        bundle,
        &dir,
        support_dir.as_deref(),
        &nsh_platform_macos::host_profile(),
    );
    // The app's assets, then its extensions' (`asset:/ext/<id>/…`).
    let mut dirs = launch.asset_dirs();
    options.asset_base = Some(match dirs.len() {
        1 => AssetBase::Directory(dirs.remove(0)),
        _ => AssetBase::Directories(dirs),
    });
    run_app(AppSource::Bundle(launch.bundle), options)
}

/// Runs the Rust app whose root is `root` (until its window closes), with
/// the bundle's assets, name and appearance as [`main`] has them.
#[cfg(target_os = "macos")]
pub fn run_rust(root: nsh_platform_macos::Root) -> std::process::ExitCode {
    let (_, options) = setup(development_dir());
    // `nsh run` adds -ApplePersistenceIgnoreState YES before the app's args.
    let _launch = (development_dir().is_some()
        && std::env::args_os()
            .skip(1)
            .take(2)
            .eq(["-ApplePersistenceIgnoreState", "YES"]))
    .then(|| nsh_engine::dev_launch(std::env::args().skip(3)));
    nsh_platform_macos::run_app(nsh_platform_macos::AppSource::Rust(root), options)
}

/// Built without the feature `js`: runs Rust apps only ([`run_rust`]).
#[cfg(all(target_os = "macos", not(feature = "js")))]
pub fn main() -> std::process::ExitCode {
    eprintln!("this runner was built without the feature `js`: it runs Rust apps (run_rust)");
    std::process::ExitCode::FAILURE
}

/// The `nsh` directory `nsh run` of a Rust app names (`NSH_APP_DIR`), as it
/// runs the runner in place, in a debug build. A packaged app ignores the
/// variable: its resources are its own package's. [`main`] never reads it:
/// it trusts the bytecode it finds, and `nsh run` runs a JS app in the
/// development host.
#[cfg(target_os = "macos")]
fn development_dir() -> Option<std::ffi::OsString> {
    if cfg!(debug_assertions) {
        std::env::var_os("NSH_APP_DIR")
    } else {
        None
    }
}

/// Reads the app's resources and installs the logger: its `nsh` directory
/// (in the app bundle, or `development`: [`development_dir`]) and the
/// window's options.
#[cfg(target_os = "macos")]
fn setup(
    development: Option<std::ffi::OsString>,
) -> (std::path::PathBuf, nsh_platform_macos::AppOptions) {
    use nsh_platform_macos::{ActivationPolicy, AppOptions, Appearance, AssetBase, Limits};

    // Run by `nsh run`: the app's own logs go to its terminal too.
    let developing = development.is_some();

    // `<App>.app/Contents/MacOS/<exe>` -> `<App>.app/Contents/Resources/nsh`.
    let dir = match development {
        Some(dir) => std::path::PathBuf::from(dir),
        None => std::env::current_exe()
            .and_then(|exe| exe.canonicalize())
            .ok()
            .and_then(|exe| {
                let contents = exe.parent()?.parent()?;
                Some(contents.join("Resources/nsh"))
            })
            .unwrap_or_default(),
    };
    let mut options = AppOptions {
        asset_base: Some(AssetBase::Directory(dir.join("assets"))),
        // An app on its own, not a module embedded in another app.
        limits: Limits::standalone(),
        // The packaged app's login item: a Rust app `nsh run` runs in
        // place has none, so it never registers a development build.
        login_item: !developing,
        ..AppOptions::default()
    };
    let info = std::fs::read_to_string(dir.join("app.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
    let field = |key: &str| {
        info.as_ref()
            .and_then(|info| info.get(key)?.as_str().map(str::to_owned))
    };
    if let Some(id) = field("id") {
        options.app_id = id;
    }
    // `nsh.json` `"dataDir"`: the app's data directory (its storage, logs
    // and `${dataDir}`) rather than the one under its id.
    options.data_dir = field("dataDir")
        .as_deref()
        .and_then(nsh_engine::resolve_data_dir);
    // `nsh.json` `"logDir"`: where the log files go, apart from `dataDir`.
    let log_dir = field("logDir")
        .as_deref()
        .and_then(nsh_engine::resolve_data_dir);
    if let Some(name) = field("name") {
        options.title = name;
    }
    // The window opens in the app's appearance (no flash of the system's).
    match field("appearance").as_deref() {
        Some("light") => options.appearance = Appearance::Light,
        Some("dark") => options.appearance = Appearance::Dark,
        _ => {}
    }
    // A menu bar app (`nsh.json` `macos.activationPolicy`) is one from the
    // start: no Dock icon or menu bar shows before its code runs.
    if field("activationPolicy").as_deref() == Some("accessory") {
        options.activation_policy = ActivationPolicy::Accessory;
    }
    // `nsh run` of a Rust app runs the runner outside an app bundle and
    // names the app's icon; a packaged app's bundle has its own.
    if developing {
        options.icon = field("icon").map(std::path::PathBuf::from);
    }
    // `open -a <App> --args --fps` shows the performance monitor, and so
    // does `NSHPerformanceMonitor` (a boolean) in the bundle's Info.plist:
    // a build that opens with it however it is launched (the Dock, Finder,
    // Spotlight pass no arguments).
    options.fps = std::env::args().any(|arg| arg == "--fps") || monitor_in_info_plist();
    // NSH_CHUNK_DIR: the directory `import()` loads chunks from — the
    // app's own runtime-delivered modules (the bundle's resources are
    // read-only).
    options.chunks = std::env::var_os("NSH_CHUNK_DIR").map(std::path::PathBuf::from);
    install_logger(
        developing,
        &options.app_id,
        options.data_dir.as_deref(),
        log_dir.as_deref(),
    );
    (dir, options)
}

/// Installs the runners' logger (`nsh_engine::logging`): `RUST_LOG`'s
/// levels or the default ones (warnings, errors and the app's `js` lines;
/// from info up when run by `nsh run`), the rolling file in the app's data
/// directory, and the unified log, as an app opened from Finder or the Dock
/// writes stderr to /dev/null (and run by `nsh run`, its terminal too). An
/// app that installed its own logger (from its native module, which runs
/// first) keeps it, and its level.
#[cfg(target_os = "macos")]
fn install_logger(
    development: bool,
    app_id: &str,
    data_dir: Option<&std::path::Path>,
    log_dir: Option<&std::path::Path>,
) {
    let mut unified = nsh_platform_apple::unified_log::Options::default();
    unified.development = development;
    unified.filtered = true;
    let unified = nsh_platform_apple::unified_log::logger(unified);
    let mut logging = nsh_engine::logging::LogOptions::default();
    logging.development = development;
    logging.directory = nsh_engine::logging::log_directory(app_id, data_dir, log_dir);
    logging.output = Some(Box::new(move |r: &log::Record<'_>| unified.log(r)));
    nsh_engine::logging::install(logging);
}

/// Whether the bundle's Info.plist has `NSHPerformanceMonitor` true.
#[cfg(target_os = "macos")]
fn monitor_in_info_plist() -> bool {
    use nsh_platform_macos::objc2_foundation::{NSBundle, NSNumber, NSString};
    NSBundle::mainBundle()
        .objectForInfoDictionaryKey(&NSString::from_str("NSHPerformanceMonitor"))
        .and_then(|value| value.downcast::<NSNumber>().ok())
        .is_some_and(|value| value.boolValue())
}

/// Not on macOS: says so and exits.
#[cfg(not(target_os = "macos"))]
pub fn main() -> std::process::ExitCode {
    eprintln!("nsh-macos-app is the executable of packaged macOS apps; build it on macOS");
    std::process::ExitCode::FAILURE
}
