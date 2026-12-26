//! Apps with Rust components of their own: `"rust": "<crate dir>"` in
//! `nsh.json` (or a list of them, [`crates`]) names library crates, each
//! with a `#[native_module("<specifier>")]` function at its root, which
//! registers its components and modules into a UI set the app imports by
//! that specifier. The attribute makes the entry the generated code calls
//! ([`ENTRY`]); each crate is linked under a name of its own
//! ([`AppCrate::name`]), so their entries do not clash. The nshm the app
//! installs (`"dependencies"`) and those its crates depend on through Cargo
//! ([`cargo_nshm`]) are linked the same way, after them.
//!
//! The prebuilt `nsh` does not link such components, and never needs to:
//! the toolchain reads a UI set as data (nsh-core `ui::description`). `nsh`
//! writes a Cargo workspace in `.nsh/rust` ([`RustApp::write_workspace`])
//! with:
//!
//! - `describe`, a program of nsh-core and the app's crates only, which
//!   calls each crate's entry and prints the sets' description: their
//!   exports and kinds, TypeScript declarations, re-exports and files.
//!   `nsh` builds and runs it before every command on the app
//!   ([`RustApp::describe`]; Cargo says whether the crates changed, the
//!   output is kept in `.nsh/rust/description.json` until they do), then
//!   bundles, compiles bytecode, writes `.nsh/types`, serves and packages
//!   the app itself;
//! - the iOS, macOS, Linux, Windows and GPUI development hosts and release
//!   runners, the Android library and the web runtime (a WebAssembly
//!   module, [`RustApp::web`]), each linking the app's crates: `nsh` builds
//!   the ones a command needs ([`RustApp::runtime`], [`RustApp::android`])
//!   instead of taking the prebuilt ones;
//! - `test`, the headless runner of `nsh test` (`nsh_testing::runner`):
//!   engines with the app's crates, which run the test files and the apps
//!   they open (for a Rust app, its root) with the bytecode `nsh` compiles
//!   for it ([`RustApp::test_runner`]);
//! - for a Rust app (`nsh.json` `"root"`), its runners without a JS
//!   runtime: `rust-<platform>`, with no QuickJS, so such an app never
//!   builds the JS engine, the bundler or the CLI to run.
//!
//! During `nsh dev` / `nsh run` a change to the app's Rust code ends the
//! session ([`Restart`]); the command describes the app again, builds what
//! it runs anew and starts again in the same process (a build that fails
//! then waits for the next change: [`RustApp::wait_after`]).
//!
//! The workspace takes nsh's crates where the app's crates do
//! ([`Nsh::of`]): from crates.io at this `nsh`'s version ([`VERSION`]: the
//! generated code calls their API), or from the checkout they depend on by
//! path or Git (declared, or through a `[patch]`), with the app's crates.io
//! and Git dependencies on nsh patched to that checkout. Crates that ask for
//! crates.io, built by a nightly or a checkout `nsh`, take that `nsh`'s own
//! commit instead ([`Nsh::for_app`]): the runner runs the bundle this `nsh`
//! compiles, so it is the runtime of the same commit. A direct Git pin Cargo resolves to a checkout builds
//! as it is, whatever its revision: one other than this `nsh`'s (or, when
//! either revision is unknown, another version) is a warning that names
//! both and `nsh update`, never a rewrite of the app's manifests. A crates.io
//! requirement (an nshm's among them) that the version the workspace takes
//! nsh at does not satisfy, this `nsh`'s or the checkout's, is rewritten to
//! it ([`write_retargeted`]): a patch would not replace it, and Cargo would
//! build a second `nsh-core` from crates.io. It builds in the app's own `target`, as a Cargo
//! project in the app's directory would, or in `CARGO_TARGET_DIR`.

use std::{
    collections::HashSet,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context as _, bail};
use nsh_core::element::description::{Description, PartDescription, SetDescription};
use sha2::{Digest as _, Sha256};

use crate::{
    apple::{AppleMinimums, ApplePlatform},
    runtime::Platform,
    ui,
    web::SetSplit,
};

mod build;
mod crates;
mod features;
mod hack;
mod patches;
mod prebuild;
mod vendor;
mod workspace;

pub(crate) use build::*;
pub(crate) use crates::*;
pub(crate) use features::*;
use hack::*;
pub(crate) use prebuild::*;
pub(crate) use vendor::{cargo_command, go_offline};
pub(crate) use workspace::*;

/// The function `#[native_module]` makes at the root of the app's crate
/// (`nsh-macros` `native_module.rs`): the crate's UI set.
const ENTRY: &str = "__nsh_native_module";
/// The prefix of the hidden function `#[native_module]` makes at the
/// crate's root for each part of its set (nsh-macros `native_module.rs`).
const PART: &str = "__nsh_native_part_";
/// The hidden function `#[native_module]` makes at the crate's root: the
/// parts of its set, which the describe program makes the set of and
/// compares with the set (nsh-macros `native_module.rs`).
const SPLIT: &str = "__nsh_native_module_split";

/// The prefix of the function `#[native_components(<platform>)]` makes at
/// the root of the app's crate (`nsh-macros` `native_components.rs`): the
/// native components it registers on that platform.
const COMPONENTS_ENTRY: &str = "__nsh_native_components_";

/// The app of this command, if it has Rust crates ([`set_current`]).
static CURRENT: std::sync::Mutex<Option<RustApp>> = std::sync::Mutex::new(None);

/// Set once a development session started again after a change to the
/// app's Rust code: a failed build then waits for the next change instead
/// of ending the session ([`RustApp::build_with`]).
static RESTARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Set while [`RustApp::prebuild`] builds: a failing build reports its
/// error instead of waiting for the next change.
static PREBUILDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The hosts this command built ([`RustApp::runtime`]): the ones
/// [`RustApp::prebuild`] builds anew while the session still runs.
static RUNTIMES: std::sync::Mutex<Vec<(crate::runtime::Platform, bool, Option<String>)>> =
    std::sync::Mutex::new(Vec::new());

/// Set by `nsh run --release`: the development host is an optimized
/// (`--release`) build too, so what the session shows runs at the speed
/// the app ships at ([`RustApp::host`]).
static RELEASE_HOSTS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The Rust nshm each app described by this command links through Cargo
/// alone, by the app's directory ([`RustApp::dir`]), as describing it last
/// found them ([`RustApp::describe`], [`nshm_linked_through_cargo`]).
static CARGO_NSHM: std::sync::Mutex<Vec<(PathBuf, Vec<crate::nshm::LockedRust>)>> =
    std::sync::Mutex::new(Vec::new());

/// Records `linked` as the nshm the app in `dir` (canonical) links through
/// Cargo alone, as describing it found them.
pub(crate) fn set_cargo_nshm(dir: &Path, linked: Vec<crate::nshm::LockedRust>) {
    let mut all = CARGO_NSHM.lock().unwrap_or_else(|e| e.into_inner());
    match all.iter_mut().find(|(d, _)| d == dir) {
        Some((_, found)) => *found = linked,
        None => all.push((dir.to_owned(), linked)),
    }
}

/// What [`set_cargo_nshm`] recorded for the app in `dir`, if it was described.
fn described_cargo_nshm(dir: &Path) -> Option<Vec<crate::nshm::LockedRust>> {
    let all = CARGO_NSHM.lock().unwrap_or_else(|e| e.into_inner());
    all.iter()
        .find(|(d, _)| d == dir)
        .map(|(_, found)| found.clone())
}

/// The Rust nshm the crates of the app in `dir` (its `nsh.json`'s directory)
/// link through their `Cargo.toml` alone (not `nsh.lock`), each at the
/// version its set records, the one its hosts report. They come from the
/// app's description: the one this command made (`nsh publish` describes
/// the app it publishes, or an extension's host app), or one made now when
/// it has not described that app. An app without crates of its own links
/// none, and is not described for it.
pub(crate) fn nshm_linked_through_cargo(
    dir: &Path,
) -> anyhow::Result<Vec<crate::nshm::LockedRust>> {
    let config = dir.join("nsh.json");
    if !config.is_file() {
        return Ok(Vec::new());
    }
    let dir = dunce::canonicalize(dir).with_context(|| format!("read {}", dir.display()))?;
    if let Some(found) = described_cargo_nshm(&dir) {
        return Ok(found);
    }
    let Some(app) = of(&config, false, None)? else {
        return Ok(Vec::new());
    };
    if !app.crates.iter().any(|c| matches!(c.link, Link::Cargo(_))) {
        return Ok(Vec::new());
    }
    app.describe()?;
    Ok(described_cargo_nshm(&dir).unwrap_or_default())
}

impl RustApp {
    /// The generated workspace (`<app>/.nsh/rust`).
    pub(crate) fn workspace(&self) -> &Path {
        &self.workspace
    }
}

/// The app of this command, if it has Rust crates of its own.
pub(crate) fn current() -> Option<RustApp> {
    CURRENT.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Records that the development session starts again after a change
/// ([`RESTARTED`]).
pub(crate) fn set_restarted() {
    RESTARTED.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// The error a development session ends with when the app's Rust code
/// changed: the command starts again (`lib.rs` `run`).
#[derive(Debug)]
pub(crate) struct Restart;

impl std::fmt::Display for Restart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the app's Rust code changed")
    }
}

impl std::error::Error for Restart {}

/// An app with Rust crates of its own.
#[derive(Debug, Clone)]
pub(crate) struct RustApp {
    /// The app's directory (its `nsh.json`'s), canonical.
    dir: PathBuf,
    /// The generated workspace (`<app>/.nsh/rust`).
    workspace: PathBuf,
    /// Where nsh's crates come from.
    nsh: Nsh,
    /// The crates `nsh.json` `"rust"` lists, in its order, then its nshm
    /// (`"dependencies"`), then those the crates depend on through Cargo
    /// ([`cargo_nshm`]): each is a UI set of its own, after nsh's.
    crates: Vec<AppCrate>,
    /// The directories of the app's Rust code: the crates' and those of the
    /// local crates they depend on by path ([`path_dependencies`]), watched
    /// in development.
    watched: Vec<PathBuf>,
    /// The directories `nsh.json`'s `"watch"` skips (`WatchConfig`):
    /// events inside them are not the app's.
    watch_ignored: Vec<PathBuf>,
    /// A Rust app (`nsh.json` `"root"`, the entry is `nsh.json`): what its
    /// runners mount, with no JS.
    root: Option<RootConfig>,
    /// Its crates ask for another version of nsh: they build from manifests
    /// in the workspace ([`write_retargeted`]), its own left as they are.
    retargeted: bool,
    /// The command builds programs for this machine besides the describing
    /// one (the headless runner, a host or runner of its desktop): they
    /// share one build of what they have in common
    /// ([`RustApp::unify_features`]).
    unify: bool,
    /// The app's Rust nshm (`nsh add`): how each is patched (its Git URL,
    /// crate name or directory: `nshm::patch_table`), its package and its
    /// installed copy in `~/.nsh/nshms`. Whatever names them (the app's
    /// crates, other nshm) the workspace patches to those copies, so all
    /// link one.
    modules: Vec<(String, String, PathBuf)>,
    /// The oldest Apple systems its packages declare, which its builds for
    /// them compile for ([`set_deployment_target`]).
    minimums: AppleMinimums,
    /// Inputs from `nsh.json` for embedding simulated entitlements
    /// (`__TEXT,__entitlements`) when linking iOS Simulator binaries.
    ios_simulator: IosSimulatorConfig,
    /// Its Rust is nshm installed in `~/.nsh/nshms` only, which never
    /// change: its workspace is one every app with the same nshm shares
    /// ([`shared_workspace`]), built once, optimized throughout.
    shared: bool,
}

/// Inputs from `nsh.json` used to build simulated entitlements
/// (`simulator.xcent`) for iOS Simulator binaries (`ios-host`, `ios-app`,
/// `rust-ios`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct IosSimulatorConfig {
    /// The app's bundle identifier for `ios-app` and `rust-ios` (from
    /// `nsh.json` `"id"` or derived from the app's name/directory; overridden
    /// by `nsh package --id`).
    app_id: String,
    /// `nsh.json` `"id"`, which `ios-host`'s is ([`crate::run::dev_host_id`]):
    /// `nsh run` installs the development host as the app.
    id: Option<String>,
    /// `nsh.json` `ios.entitlements`.
    entitlements: serde_json::Map<String, serde_json::Value>,
    /// `nsh.json` `links`, whose web hosts become `applinks:<host>` in
    /// `com.apple.developer.associated-domains` for packaged simulator apps.
    links: Option<serde_json::Value>,
}

impl IosSimulatorConfig {
    /// Reads the app's simulator entitlement inputs from `nsh.json` (`config`),
    /// deriving `app_id` from `entry` when `"id"` is omitted.
    fn of(entry: &Path, config: Option<&serde_json::Value>) -> Self {
        let mut minimal = crate::package::AppConfig::default();
        minimal.id = config
            .and_then(|c| c.get("id"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        minimal.name = config
            .and_then(|c| c.get("name"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        let app_id = crate::package::name_and_id(entry, &minimal).1;
        let entitlements = config
            .and_then(|c| c.get("ios"))
            .and_then(|ios| ios.get("entitlements"))
            .and_then(serde_json::Value::as_object)
            .cloned()
            .unwrap_or_default();
        let links = config.and_then(|c| c.get("links")).cloned();
        Self {
            app_id,
            id: minimal.id,
            entitlements,
            links,
        }
    }
}

impl RustApp {
    /// Its binaries' names, after the app ([`bin_name`]), so they do not
    /// clash with the app's own binaries in its `target`.
    fn bin(&self, what: &str) -> String {
        let packages: Vec<&str> = self.crates.iter().map(|c| c.package.as_str()).collect();
        bin_name(&packages, what)
    }

    /// Its crates' packages, for what the steps say they build
    /// (`charts, storage`), counted past two (`4 crates`): a step's line
    /// stays one short line however many crates the app has.
    fn packages(&self) -> String {
        match self.crates.len() {
            0..=2 => {
                let packages: Vec<&str> = self.crates.iter().map(|c| c.package.as_str()).collect();
                packages.join(", ")
            }
            n => format!("{n} crates"),
        }
    }

    /// Whether `path` is part of the app's Rust code (the sources and
    /// manifest of a crate it builds with, and the files of its `assets/`
    /// directory: the crate reads them when it builds), never what its
    /// builds write (a `target/`, or `CARGO_TARGET_DIR` in a crate's
    /// directory) or Cargo's test, example and benchmark directories
    /// (`tests/`, `examples/`, `benches/`).
    pub(crate) fn is_rust(&self, path: &Path) -> bool {
        self.is_rust_in(path, self.target_dir().ok().as_deref())
    }

    /// [`Self::is_rust`] with the builds in `target`.
    fn is_rust_in(&self, path: &Path, target: Option<&Path>) -> bool {
        if let Some(target) = target
            && (path.starts_with(target)
                || fs::canonicalize(target).is_ok_and(|t| path.starts_with(t)))
        {
            return false;
        }
        self.watched.iter().any(|dir| {
            let Ok(rest) = path.strip_prefix(dir) else {
                return false;
            };
            !rest.starts_with("target")
                && !rest.starts_with("tests")
                && !rest.starts_with("examples")
                && !rest.starts_with("benches")
                && !rest.starts_with(".nsh")
                && !rest.starts_with(".git")
                && !crate::dev::in_nested_checkout(dir, path)
                && (rest.starts_with("assets")
                    || path.extension().is_some_and(|e| e == "rs")
                    || path.file_name().is_some_and(|n| n == "Cargo.toml"))
        })
    }

    /// Its crates: `nsh.json` `"rust"`'s, its nshm, then those they depend
    /// on through Cargo.
    pub(crate) fn crates(&self) -> &[AppCrate] {
        &self.crates
    }

    /// The directories of the app's Rust code (watched in development): its
    /// crates' and those of the local crates they depend on.
    pub(crate) fn watched(&self) -> &[PathBuf] {
        &self.watched
    }

    /// Whether `path` is inside a directory `nsh.json`'s `"watch"` skips:
    /// its edits are not the app's.
    pub(crate) fn in_watch_ignore(&self, path: &Path) -> bool {
        self.watch_ignored.iter().any(|dir| path.starts_with(dir))
    }

    /// Watches the app's Rust code with `watcher`.
    fn watch_with(&self, watcher: &mut impl notify::Watcher) -> anyhow::Result<()> {
        for dir in &self.watched {
            watcher
                .watch(dir, notify::RecursiveMode::Recursive)
                .with_context(|| format!("watch {}", dir.display()))?;
        }
        Ok(())
    }

    /// Reports `error` (a build of the code just saved failed) and waits for
    /// the app's Rust code to change again.
    pub(crate) fn wait_after(&self, error: &anyhow::Error) -> anyhow::Result<()> {
        ui::report(error);
        ui::detail(ui::dim("fix the code and save: nsh builds it again"));
        let (tx, rx) = std::sync::mpsc::channel();
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                if let Ok(event) = event {
                    let _ = tx.send(event);
                }
            })?;
        self.watch_with(&mut watcher)?;
        loop {
            if ui::stop_requested() {
                return Ok(());
            }
            let event = match rx.recv_timeout(std::time::Duration::from_millis(200)) {
                Ok(event) => event,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    bail!("stopped watching the app's Rust code");
                }
            };
            // Reads (inotify reports them) change nothing.
            if !matches!(event.kind, notify::EventKind::Access(_))
                && event
                    .paths
                    .iter()
                    .any(|p| self.is_rust(p) && !self.in_watch_ignore(p))
            {
                // Editors save in several writes: let them settle.
                std::thread::sleep(std::time::Duration::from_millis(100));
                while rx.try_recv().is_ok() {}
                return Ok(());
            }
        }
    }

    /// What the steps say they build: `the Rust crate charts`, `the Rust
    /// crates charts, storage`, `4 Rust crates`.
    fn crates_what(&self) -> String {
        match self.crates.as_slice() {
            [one] => format!("the Rust crate {}", one.package),
            [_, _] => format!("the Rust crates {}", self.packages()),
            crates => format!("{} Rust crates", crates.len()),
        }
    }

    /// The UI sets of the app's crates, in `nsh.json`'s order, as their
    /// describe program says (built first: Cargo builds it again when the
    /// app's Rust code changed). Its output is kept in
    /// `.nsh/rust/description.json`, with the program's size and time, until
    /// the program changes.
    /// Builds what the session starts again with after a change to the
    /// app's Rust code, while the running hosts stay up: the program that
    /// describes the app and the hosts this command built. The restart
    /// that follows finds them built. A failing build returns its error.
    pub(crate) fn prebuild(&self) -> anyhow::Result<()> {
        struct Prebuilding;
        impl Drop for Prebuilding {
            fn drop(&mut self) {
                PREBUILDING.store(false, std::sync::atomic::Ordering::Relaxed);
            }
        }
        PREBUILDING.store(true, std::sync::atomic::Ordering::Relaxed);
        let _prebuilding = Prebuilding;
        crate::module_meta::clear_cache();
        self.describe()?;
        let runtimes = RUNTIMES.lock().unwrap_or_else(|e| e.into_inner()).clone();
        for (platform, runner, triple) in runtimes {
            self.runtime(platform, runner, triple.as_deref())?;
        }
        Ok(())
    }

    /// Describes the app's sets: what each registers, and how a web
    /// runtime made for a TSX app links it ([`SetSplit`]).
    pub(crate) fn describe(&self) -> anyhow::Result<(Vec<SetDescription>, Vec<SetSplit>)> {
        let what = self.crates_what();
        // Another `nsh` describing the same app (parallel `nsh test`) builds
        // the same program in the same target directory: Cargo relinks it
        // there, removing the former file first, so between this build and
        // the run below the program may be missing (#5950). Building,
        // stamping and running it hold the workspace's describe lock.
        let _lock = lock_file(&self.workspace.join(DESCRIBE_LOCK))?;
        let program = self.build_profiled(
            &self.workspace,
            &self.bin("describe"),
            None,
            false,
            self.describe_profile(),
            &[],
            &what,
        )?;
        let cache = self.workspace.join("description.json");
        let stamp = stamp(&program)?;
        let cached = fs::read_to_string(&cache).ok().and_then(|text| {
            let cached: serde_json::Value = serde_json::from_str(&text).ok()?;
            (cached["stamp"].as_str()? == stamp)
                .then(|| cached["description"].as_str().map(str::to_owned))?
        });
        let text = match cached {
            Some(text) => text,
            None => {
                let output = Command::new(&program)
                    .output()
                    .with_context(|| format!("run {}", program.display()))?;
                if !output.status.success() {
                    return Err(ui::failure(
                        format!("describing {what} failed ({})", output.status),
                        String::from_utf8_lossy(&output.stderr),
                    ));
                }
                // What failed making a set of its parts (a panic): `-v`
                // shows it.
                for line in String::from_utf8_lossy(&output.stderr).lines() {
                    ui::debug(line);
                }
                let text = String::from_utf8(output.stdout)
                    .with_context(|| format!("the description of {what} is not UTF-8"))?;
                write(
                    &cache,
                    &serde_json::json!({ "stamp": stamp, "description": text }).to_string(),
                )?;
                text
            }
        };
        let (sets, mut splits) = read_description(&text, &self.crates, &what)?;
        let defined = nsh_core::element::description::crates_from_json(&text)
            .map_err(|e| anyhow::anyhow!("the description of {what}: {e}"))?;
        set_cargo_nshm(
            &self.dir,
            linked_through_cargo(&self.crates, &splits, &defined),
        );
        for (split, krate) in splits.iter_mut().zip(&self.crates) {
            split.foreign = self.shared
                || !krate.is_listed()
                || self
                    .modules
                    .iter()
                    .any(|(_, _, copy)| krate.dir.starts_with(copy));
        }
        Ok((sets, splits))
    }

    /// The profile the describing program builds with. A command that
    /// also builds a host, debug runner or headless runner of this machine
    /// with `dev` keeps `dev` (`None`): they share one build
    /// ([`Self::unify_features`]). Every other command (`nsh package`,
    /// whose release runners build with [`RUNNER_PROFILE`], `nsh build`,
    /// `nsh check`, `nsh publish`, development sessions for another target,
    /// `nsh dev --server-only`) gains nothing from `dev`'s optimized
    /// dependencies and debug info: it builds with [`DESCRIBE_PROFILE`],
    /// smaller, and as fast after an edit.
    fn describe_profile(&self) -> Option<&'static str> {
        (!self.unify).then_some(DESCRIBE_PROFILE)
    }

    /// The app's headless runner (`nsh test`), built for this machine.
    pub(crate) fn test_runner(&self) -> anyhow::Result<PathBuf> {
        self.build(
            &self.workspace,
            &self.bin("test"),
            None,
            false,
            &[],
            &format!("the headless runner of {}", self.packages()),
        )
    }

    /// Writes the release runners' crates again (`<os>-app`), after
    /// [`set_runner_parts`] chose the parts of `nsh/base` they register:
    /// the workspace of an app with crates is written before `nsh package`
    /// knows what its bundle imports.
    pub(crate) fn write_release_runners(&self) -> anyhow::Result<()> {
        for (dir, lib) in [
            ("ios-app", "nsh-ios-app"),
            ("linux-app", "nsh-linux-app"),
            ("macos-app", "nsh-macos-app"),
            ("windows-app", "nsh-windows-app"),
        ] {
            self.write_host(&self.workspace, dir, lib, "release runner", true)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod stale_nsh_core_tests;
