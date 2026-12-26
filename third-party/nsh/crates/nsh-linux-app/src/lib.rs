//! The executable of a packaged nsh app (`nsh package --target linux`):
//! runs the bundle shipped next to it (`nsh/bundle.nshc`, assets in
//! `nsh/assets`, the app's name, id and appearance in `nsh/app.json`), or a
//! newer signed package of its code it downloaded (`nsh_engine::updates`).
//!
//! A library so that an app with Rust components of its own (`nsh.json`
//! `"rust"`) builds the release runner with them: its `main` calls
//! `nsh_platform_linux::set_ui_sets` and then [`main`]. A Rust app
//! (`nsh.json` `"root"`) calls [`run_rust`] with its root instead, built
//! without the feature `js`: the runner then links no QuickJS.

/// Runs the release runner (until its window closes).
#[cfg(all(target_os = "linux", feature = "js"))]
pub fn main() -> std::process::ExitCode {
    use nsh_platform_linux::{AppSource, AssetBase, Bundle};

    let Some((dir, mut options)) = setup(None) else {
        return std::process::ExitCode::FAILURE;
    };
    // SAFETY: the bytecode is a resource of this app's own package.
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
        &nsh_platform_linux::host_profile(),
    );
    // The app's assets, then its extensions' (`asset:/ext/<id>/…`).
    let mut dirs = launch.asset_dirs();
    options.asset_base = Some(match dirs.len() {
        1 => AssetBase::Directory(dirs.remove(0)),
        _ => AssetBase::Directories(dirs),
    });
    run(AppSource::Bundle(launch.bundle), options)
}

/// Runs the Rust app whose root is `root` (until its window closes), with
/// the package's assets, name, id and appearance as [`main`] has them.
#[cfg(target_os = "linux")]
pub fn run_rust(root: nsh_platform_linux::Root) -> std::process::ExitCode {
    let Some((_, options)) = setup(development_dir()) else {
        return std::process::ExitCode::FAILURE;
    };
    run(nsh_platform_linux::AppSource::Rust(root), options)
}

/// The `nsh` directory `nsh run` of a Rust app names (`NSH_APP_DIR`), as it
/// runs the runner in place, in a debug build. A packaged app ignores the
/// variable: its resources are its own package's. [`main`] never reads it:
/// it trusts the bytecode it finds, and `nsh run` runs a JS app in the
/// development host.
#[cfg(target_os = "linux")]
fn development_dir() -> Option<std::ffi::OsString> {
    if cfg!(debug_assertions) {
        std::env::var_os("NSH_APP_DIR")
    } else {
        None
    }
}

/// Reads the package and installs the logger (unless the app has its
/// own): its `nsh` directory (next to the executable, or `development`:
/// [`development_dir`]) and the window's options.
#[cfg(target_os = "linux")]
fn setup(
    development: Option<std::ffi::OsString>,
) -> Option<(std::path::PathBuf, nsh_platform_linux::AppOptions)> {
    use nsh_platform_linux::{AppOptions, Appearance, AssetBase, Limits};

    // Run by `nsh run`: the app's own logs go to its terminal too.
    let developing = development.is_some();
    // The package directory holds the executable (a symlink to it, say in
    // ~/.local/bin, still finds it).
    let dir = match development {
        Some(dir) => std::path::PathBuf::from(dir),
        None => std::env::current_exe()
            .and_then(|exe| exe.canonicalize())
            .ok()
            .and_then(|exe| exe.parent().map(|d| d.join("nsh")))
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
    if let Some(schemes) = info
        .as_ref()
        .and_then(|info| info.get("schemes")?.as_array().cloned())
    {
        options.schemes = schemes
            .iter()
            .filter_map(|s| s.as_str().map(str::to_owned))
            .collect();
    }
    // nsh.json `fileTypes`: the files it opens.
    options.file_types = info
        .as_ref()
        .and_then(|info| info.get("fileTypes"))
        .map(nsh_platform_linux::file_type::file_types_from_json)
        .unwrap_or_default();
    // nsh.json `singleInstance`: a second launch goes to this one.
    options.single_instance = info
        .as_ref()
        .and_then(|info| info.get("singleInstance")?.as_bool())
        .unwrap_or(false);
    // The window opens in the app's appearance (no flash of the system's).
    match field("appearance").as_deref() {
        Some("light") => options.appearance = Appearance::Light,
        Some("dark") => options.appearance = Appearance::Dark,
        _ => {}
    }
    install_logger(
        developing,
        &options.app_id,
        options.data_dir.as_deref(),
        log_dir.as_deref(),
    );
    Some((dir, options))
}

/// Installs the runners' logger (`nsh_engine::logging`): `RUST_LOG`'s
/// levels or the default ones, the rolling file in the app's data
/// directory, and standard error. An app that installed its own logger
/// (from its native module, which runs first) keeps it, and its level.
#[cfg(target_os = "linux")]
fn install_logger(
    development: bool,
    app_id: &str,
    data_dir: Option<&std::path::Path>,
    log_dir: Option<&std::path::Path>,
) {
    let mut logging = nsh_engine::logging::LogOptions::default();
    logging.development = development;
    logging.directory = nsh_engine::logging::log_directory(app_id, data_dir, log_dir);
    logging.output = Some(Box::new(|r: &log::Record<'_>| {
        eprintln!("{} {}: {}", r.level(), r.target(), r.args());
    }));
    nsh_engine::logging::install(logging);
}

#[cfg(target_os = "linux")]
fn run(
    source: nsh_platform_linux::AppSource,
    options: nsh_platform_linux::AppOptions,
) -> std::process::ExitCode {
    if nsh_platform_linux::run_app(source, options)
        == nsh_platform_linux::gtk4::glib::ExitCode::SUCCESS
    {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}

/// Built without the feature `js`: runs Rust apps only ([`run_rust`]).
#[cfg(all(target_os = "linux", not(feature = "js")))]
pub fn main() -> std::process::ExitCode {
    eprintln!("this runner was built without the feature `js`: it runs Rust apps (run_rust)");
    std::process::ExitCode::FAILURE
}

/// Not on Linux: says so and exits.
#[cfg(not(target_os = "linux"))]
pub fn main() -> std::process::ExitCode {
    eprintln!("nsh-linux-app is the executable of packaged Linux apps; build it on Linux");
    std::process::ExitCode::FAILURE
}
