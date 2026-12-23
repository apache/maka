//! Development host on Linux: runs any nsh app in a GTK window.
//!
//! - `nsh-linux-host --dev-server ws://127.0.0.1:8790/ws [--trace]` loads
//!   bundles pushed by `nsh dev` / `nsh run` and reloads on every rebuild.
//! - `nsh-linux-host --bundle <path> [--trace]` runs a built bundle (`.nshc`
//!   is QuickJS bytecode, anything else JS source).
//!
//! - `--window-size 390x844` sets the window size.
//! - `--fps` logs the performance monitor's readings once a second (frame
//!   rate, frame and commit costs, CPU, memory).
//! - `--data-dir <dir>` keeps the apps' data there instead of the system's
//!   data directory (`nsh test --target` gives each app a fresh one).
//! - `--app-id <id>` sets the application id (`com.example.app`); `nsh run`
//!   passes the app's (`nsh.json` `"id"`). The app's data (`Storage` of `nsh`)
//!   is kept under the id its bundle carries, in the system's data
//!   directory.
//! - `--background` runs the app in the background where a user may type
//!   on the display: its windows show without taking the focus from the
//!   app the user works in, and the test agent's keys go to the widgets
//!   (`nsh test --target linux` passes it; on Xvfb, with no keyboard but
//!   its own virtual ones, the app runs as in the foreground).
//!
//! Without arguments it connects to the dev server on this machine.
//!
//! A library so that an app with Rust components of its own (`nsh.json`
//! `"rust"`) builds the development host with them: its `main` calls
//! `nsh_platform_linux::set_ui_sets` and then [`main`].

/// Runs the development host (until its window closes).
#[cfg(target_os = "linux")]
pub fn main() -> std::process::ExitCode {
    use std::{env, path::PathBuf};

    use nsh_platform_linux::{AppOptions, AppSource, AssetBase, Bundle, Limits, dev, run_app};

    dev::init_logging();
    let mut source = None;
    // As the release runner runs the app: on its own.
    let mut options = AppOptions {
        limits: Limits::standalone(),
        ..AppOptions::default()
    };
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--" => break,
            "--dev-server" => source = args.next().map(AppSource::DevServer),
            "--bundle" => {
                let path = PathBuf::from(args.next().unwrap_or_default());
                // SAFETY: the developer names the file to run on the
                // command line of this development host.
                let bundle = match unsafe { Bundle::read_trusted(&path) } {
                    Ok(bundle) => bundle,
                    Err(err) => {
                        log::error!("cannot read bundle {}: {err}", path.display());
                        return std::process::ExitCode::FAILURE;
                    }
                };
                // `nsh build` copies imported assets next to the bundle.
                options.asset_base = path
                    .parent()
                    .map(|dir| AssetBase::Directory(dir.join("assets")));
                source = Some(AppSource::Bundle(bundle));
            }
            "--trace" => options.trace = true,
            // The performance monitor's readings, once a second.
            "--fps" => options.fps = true,
            "--background" => options.background = true,
            "--app-id" => {
                if let Some(id) = args.next().filter(|id| !id.is_empty()) {
                    options.app_id = id;
                }
            }
            // The app's data directory (`nsh test --target` gives each app a
            // fresh one); the one under its id in the system's otherwise.
            "--data-dir" => {
                options.data_dir = args.next().map(PathBuf::from);
                // Its caches too (downloaded images): a test's app starts with none.
                if let Some(dir) = &options.data_dir {
                    options.cache = nsh_engine::CacheOptions::at(nsh_engine::CacheLocation::Dir(
                        dir.join("cache"),
                    ));
                }
            }
            "--window-size" => {
                if let Some((w, h)) = args.next().as_deref().and_then(|s| s.split_once('x')) {
                    options.size = (w.parse().unwrap_or(390), h.parse().unwrap_or(844));
                }
            }
            // URL schemes that open the app (nsh.json `schemes`): `nsh run`
            // registers them for the development host.
            "--schemes" => {
                options.schemes = args
                    .next()
                    .unwrap_or_default()
                    .split(',')
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect();
            }
            // A URL the desktop opened the app with: GApplication's `open`
            // hears it.
            other if other.contains("://") => {}
            other => log::warn!("unknown argument {other}"),
        }
    }
    let _launch = nsh_engine::dev_launch(args);
    let source = source.unwrap_or_else(|| {
        use nsh_dev::protocol::{DEFAULT_PORT, WS_PATH};
        AppSource::DevServer(format!("ws://127.0.0.1:{DEFAULT_PORT}{WS_PATH}"))
    });
    options.title = "nsh".to_owned();
    // The desktop starts this host for the app's links: it names the app,
    // so the running host of the app hears them.
    if !options.schemes.is_empty() {
        nsh_platform_linux::set_exec_args(vec![
            "--app-id".to_owned(),
            options.app_id.clone(),
            "--schemes".to_owned(),
            options.schemes.join(","),
        ]);
    }
    if run_app(source, options) == nsh_platform_linux::gtk4::glib::ExitCode::SUCCESS {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}

/// Not on Linux: says so and exits.
#[cfg(not(target_os = "linux"))]
pub fn main() -> std::process::ExitCode {
    eprintln!("nsh-linux-host runs on Linux");
    std::process::ExitCode::FAILURE
}
