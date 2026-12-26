//! Over-the-air updates of a packaged app's code (`docs/dev/updater.md`,
//! "Packages"): signed packages (`.nshpkg`) the app downloaded with
//! `nsh/updater`'s `downloadPackage` run instead of the bundle it shipped
//! with, when they are newer, verify against the roots its `nsh.json`
//! trusts and proved they run.
//!
//! Everything lives in [`updates_dir`], `<data dir>/<app id>/updates/`:
//!
//! - `next.nshpkg`: downloaded and verified, never run;
//! - `trying.nshpkg`: `next.nshpkg` once a launch starts it, until it
//!   proves healthy (it then becomes `current.nshpkg`) or fails (it is
//!   deleted). Still there at a launch, the run before never proved
//!   healthy (the process crashed, or its engine or main thread hung
//!   until it was ended): it is deleted and the app goes back.
//!   A download during the trial writes `next.nshpkg` without touching it;
//! - `current.nshpkg`: the package that last proved healthy;
//! - `trust/`: the trust store's state (accepted builds, revocations). A
//!   build is accepted once its package is `current.nshpkg`; a launch that
//!   finds the installed build missing there adds it;
//! - `packages/`: the running package's extracted assets;
//! - `extensions/<id>/`: an extension's own `next`, `trying` and `current`
//!   (`docs/dev/extensions.md`), chosen as the app's package is, and its
//!   extracted assets (`assets/<package identity>/ext/<id>/…`). Extensions
//!   share `trust/`, keyed by their own ids, which never are the app's;
//! - `lock` (desktops): locked by one of the app's running processes, from
//!   its [`launch`] until it exits. The app launched again meanwhile leaves
//!   the trials that may be running alone; one that only hands its launch
//!   over and exits (a single-instance app's) changes nothing.
//!
//! [`launch`] picks what a packaged app's launcher runs; any failure there
//! runs the shipped bundle. A package that needs more than the app offers
//! (its host profile, [`crate::host_profile()`]: a Rust nshm or a runtime part
//! the app's build lacks) does not run either, but stays installed: a later
//! build of the app may run it. One that cannot be read, or its assets
//! written (a full disk), stays too, for the next launch to try again. A package runs with the shipped app's id, URL
//! schemes and trusted paths, its own declared capabilities granted at most
//! what the shipped app declares, and `nsh/updater` reads the shipped
//! app's update configuration ([`Bundle::updater_config`]).
//!
//! Failures and fallbacks are warnings or errors, which packaged apps log
//! on every platform: the app's developer needs to see why a package does
//! not run. What runs and what is installed are info, which they log on
//! Android.

use std::{
    collections::HashSet,
    io::Read as _,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use nsh_package::{
    ApiVersion, HostProfile, PackageReceipt, PublicKey, TrustStore, VerifiedPackage,
};

use crate::{AppError, Bundle, BundleCode, LoadedPackage, Policy, Trial};
pub use crate::{ExtensionCode, LaunchedExtension, UnloadedExtension};

/// The directory of the state, in an app's own data directory.
pub const DIR: &str = "updates";
/// A downloaded package, run at the next launch.
pub const NEXT: &str = "next.nshpkg";
/// The package that proved healthy.
pub const CURRENT: &str = "current.nshpkg";
/// A package started and not yet healthy.
pub const TRYING: &str = "trying.nshpkg";
/// Prefix for digest-scoped runtime trial packages (`trying-<sha256>.nshpkg`).
const TRYING_PREFIX: &str = "trying-";
/// Maximum total extracted asset bytes allowed for a single extension package.
pub(crate) const MAX_EXTENSION_EXTRACTED_BYTES: usize = 64 * 1024 * 1024;
/// Maximum number of asset files allowed in a single extension package.
pub(crate) const MAX_EXTENSION_ASSET_FILES: usize = 1024;
const TRUST: &str = "trust";
/// Locked by the first of the app's running processes ([`Access`]).
const LOCK: &str = "lock";
const PACKAGES: &str = "packages";
/// Installed extensions, a directory each; and the extensions an app ships
/// among its assets (`assets/extensions/*.nshpkg`, beside
/// `nsh-updater.json`, where `nsh package` puts them).
pub const EXTENSIONS: &str = "extensions";
const ASSETS: &str = "assets";

/// Monotonic counter used to make temp staging names and trial generations unique.
static STAGE_NONCE: AtomicU64 = AtomicU64::new(1);

/// Held while the trust store's state is read, changed and written: the
/// app's trial and its extensions' may accept at once.
static TRUST_LOCK: Mutex<()> = Mutex::new(());

/// The trust store in `updates`, trusting `roots`.
fn open_trust(updates: &Path, roots: &[PublicKey]) -> Result<TrustStore, String> {
    let mut trust = TrustStore::open(updates.join(TRUST)).map_err(|e| e.to_string())?;
    for root in roots {
        trust.add_root(*root);
    }
    Ok(trust)
}

/// Records the build of the installed package `receipt` stands for, so that
/// older ones are refused. It follows the installation: a package is never
/// lost to a record that could not be written, and the next launch writes
/// one that is missing ([`record_installed`]).
fn accept_installed(updates: &Path, roots: &[PublicKey], receipt: &PackageReceipt) {
    let _trust = TRUST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let accepted = open_trust(updates, roots)
        .and_then(|mut trust| trust.accept_receipt(receipt).map_err(|e| e.to_string()));
    if let Err(err) = accepted {
        log::error!(
            "updates: cannot record that {} build {} is installed, the next launch tries \
             again: {err}",
            receipt.app.id,
            receipt.app.build
        );
    }
}

/// [`accept_installed`] for the package a launch runs off trial, if `trust`
/// has no record of its build: the process that installed it ended before it
/// wrote it, or could not.
fn record_installed(
    trust: &TrustStore,
    updates: &Path,
    roots: &[PublicKey],
    receipt: &PackageReceipt,
) {
    if trust
        .accepted_build(&receipt.app.id)
        .is_none_or(|accepted| accepted < receipt.app.build)
    {
        accept_installed(updates, roots, receipt);
    }
}

/// The [`LOCK`] files this process has locked, open until it exits.
static HELD: Mutex<Vec<(PathBuf, std::fs::File)>> = Mutex::new(Vec::new());

/// The update state of app `app_id` under `support_dir` (the directory
/// each app has a directory of its own in, as
/// [`crate::EngineConfig::support_dir`]): `<support_dir>/<app id>/updates`,
/// wherever the app's data directory is.
pub fn updates_dir(support_dir: &Path, app_id: &str) -> PathBuf {
    support_dir
        .join(crate::app_dir_name(Some(app_id)))
        .join(DIR)
}

/// What a packaged app's launcher runs ([`launch`]).
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct Launch {
    /// The bundle to run.
    pub bundle: Bundle,
    /// Where its assets are: the package's when it runs one, else the
    /// shipped `assets` directory.
    pub assets: PathBuf,
    /// The package it runs (`None`: the shipped bundle).
    pub package: Option<nsh_package::App>,
    /// The shipped `assets` directory, when it runs a package.
    shipped_assets: Option<PathBuf>,
}

impl Launch {
    /// The extensions that run beside the app's code
    /// ([`Bundle::extensions`]).
    pub fn extensions(&self) -> &[LaunchedExtension] {
        &self.bundle.extensions
    }

    /// The directories `asset:/` URLs are looked up in, in order: the
    /// app's [`Launch::assets`], then each extension's (which hold only
    /// `ext/<id>/…`), then, under a package, the shipped ones: a package
    /// has the files its code imports, not the programs `nsh.json` `assets`
    /// lists, which stay the installed app's. A single one when the shipped
    /// bundle runs and no extension has assets.
    pub fn asset_dirs(&self) -> Vec<PathBuf> {
        std::iter::once(self.assets.clone())
            .chain(self.extensions().iter().filter_map(|e| e.assets.clone()))
            .chain(self.shipped_assets.clone())
            .collect()
    }
}

/// Picks what a packaged app runs: `shipped`, the bundle in its resources
/// directory `resources` (`nsh`, holding `assets/nsh-updater.json`), or a
/// newer signed package from its updates when its `nsh.json` trusts
/// package roots (`"updater": { "packages": { "roots": [...] } }`) and
/// `support_dir` is its engine's [`crate::EngineConfig::support_dir`].
/// `host` is what the app offers packages: [`crate::host_profile()`] of the
/// UI sets its engines serve; a package (or extension) needing more does
/// not run. Never fails: any problem with a package is
/// logged and the shipped bundle runs. On desktops, launched while the app
/// runs already, it leaves a trial of that process alone; an app that runs
/// once starts none either, as this process will hand over and exit.
pub fn launch(
    shipped: Bundle,
    resources: &Path,
    support_dir: Option<&Path>,
    host: &HostProfile,
) -> Launch {
    let assets = resources.join("assets");
    let config = std::fs::read(assets.join(nsh_updater::CONFIG_ASSET)).ok();
    let mut shipped = shipped;
    // What the app ships it may run, unless a host narrows what it may do.
    if shipped.policy.granted.is_none() {
        shipped.system_paths.installed_assets = Some(assets.clone());
    }
    let access = access(config.as_deref(), support_dir, resources);
    let mut launch = match run_package(&mut shipped, config, support_dir, host, access) {
        Some(run) => Launch {
            bundle: run.bundle,
            assets: run.assets,
            package: Some(run.app),
            shipped_assets: Some(assets),
        },
        None => Launch {
            bundle: shipped,
            assets,
            package: None,
            shipped_assets: None,
        },
    };
    run_extensions(
        &mut launch.bundle,
        Some(&resources.join(ASSETS).join(EXTENSIONS)),
        support_dir,
        host,
        access,
    );
    if access == Access::Own
        && let Some(trial) = launch.bundle.trial.take()
    {
        let arguments = std::env::args_os().len() > 1;
        launch.bundle.trial = Some(if hands_over(resources, arguments) {
            let updates = support_dir.zip(launch.bundle.app_id.as_deref());
            Arc::new(Unstarted {
                trial,
                updates: updates.map(|(dir, id)| updates_dir(dir, id)),
                extensions: launch
                    .extensions()
                    .iter()
                    .filter(|extension| extension.trial.is_some())
                    .map(|extension| extension.id.clone())
                    .collect(),
                app: launch.package.is_some(),
            })
        } else {
            trial
        });
    }
    launch
}

/// What a launch may change in the app's updates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    /// Everything: no other process of the app holds the [`LOCK`].
    Own,
    /// All but what is on trial: another instance of the app runs, and the
    /// trial may be its own.
    Beside,
    /// Nothing: the app runs once and does already, so this process hands
    /// its launch over and exits. What it runs until then is installed.
    Leave,
}

impl Access {
    /// Whether the package or extension with its files in `dir` may change.
    fn may_change(self, dir: &Path) -> bool {
        match self {
            Access::Own => true,
            Access::Beside => !on_trial(dir),
            Access::Leave => false,
        }
    }
}

/// Whether a package in `dir` is on trial, or was when its process ended.
fn on_trial(dir: &Path) -> bool {
    dir.join(TRYING).exists()
        || std::fs::read_dir(dir).is_ok_and(|entries| {
            entries
                .flatten()
                .any(|entry| entry.file_name().to_str().is_some_and(is_runtime_trial))
        })
}

/// Whether file `name` is a trial of an extension installed while the app ran.
fn is_runtime_trial(name: &str) -> bool {
    name.starts_with(TRYING_PREFIX) && name.ends_with(".nshpkg")
}

/// What this launch may change ([`Access`]): a phone runs an app once, and
/// only one that takes packages or extensions has updates.
fn access(config: Option<&[u8]>, support_dir: Option<&Path>, resources: &Path) -> Access {
    if !cfg!(any(windows, target_os = "macos", target_os = "linux")) {
        return Access::Own;
    }
    let (Some(config), Some(support_dir)) = (config, support_dir) else {
        return Access::Own;
    };
    let Ok(config) = nsh_updater::Config::parse(config) else {
        return Access::Own;
    };
    if config.package_roots().is_empty() && config.extensions.is_none() {
        return Access::Own;
    }
    if lock_updates(&updates_dir(support_dir, &config.id)) {
        Access::Own
    } else if hands_over(resources, std::env::args_os().len() > 1) {
        log::info!("updates: the app runs already: they are left to that process");
        Access::Leave
    } else {
        Access::Beside
    }
}

/// Whether the packaged app in `resources`, launched while it runs, hands
/// the launch to the running process and exits, as the platforms decide it
/// later (`app.json`): a single-instance app does, and one that opens links
/// or files does on Linux, and on Windows when launched `with_arguments`.
fn hands_over(resources: &Path, with_arguments: bool) -> bool {
    let info = std::fs::read(resources.join("app.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .unwrap_or_default();
    let lists = |key: &str| info[key].as_array().is_some_and(|list| !list.is_empty());
    info["singleInstance"].as_bool() == Some(true)
        || ((lists("schemes") || lists("fileTypes"))
            && (cfg!(target_os = "linux") || (cfg!(windows) && with_arguments)))
}

/// An engine of this process has started the app.
static STARTED: AtomicBool = AtomicBool::new(false);

/// The engine starts the app: its trials are now for the app's code to pass.
pub(crate) fn started() {
    STARTED.store(true, Ordering::SeqCst);
}

/// The trials of an app that hands its launch over when it runs already,
/// which it only finds out after [`launch`]. Another process may have come
/// between and run the app first: this one then exits without having started
/// it, and what it put on trial goes back to be started by the next launch,
/// rather than be undone there as if it had crashed.
#[derive(Debug)]
struct Unstarted {
    trial: Arc<dyn Trial>,
    updates: Option<PathBuf>,
    /// The app's package is on trial or installed.
    app: bool,
    /// The extensions on trial.
    extensions: Vec<String>,
}

impl Trial for Unstarted {
    fn healthy(&self) {
        self.trial.healthy();
    }

    fn failed(&self, error: &AppError) {
        self.trial.failed(error);
    }
}

impl Drop for Unstarted {
    fn drop(&mut self) {
        let Some(updates) = self.updates.as_deref() else {
            return;
        };
        if STARTED.load(Ordering::SeqCst) {
            return;
        }
        let extensions = updates.join(EXTENSIONS);
        let app = self.app.then(|| updates.to_owned());
        for dir in app
            .into_iter()
            .chain(self.extensions.iter().map(|id| extensions.join(id)))
        {
            // A newer download is what the next launch starts.
            if dir.join(TRYING).exists()
                && !dir.join(NEXT).exists()
                && let Err(err) = std::fs::rename(dir.join(TRYING), dir.join(NEXT))
            {
                log::warn!("updates: cannot put {} back: {err}", dir.display());
            }
        }
    }
}

/// Locks the updates in `dir` for this process, until it exits; false when
/// another process has them locked. Where files cannot be locked every
/// process has them.
fn lock_updates(dir: &Path) -> bool {
    use std::fs::TryLockError;

    let path = dir.join(LOCK);
    let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    if held.iter().any(|(held, _)| *held == path) {
        return true;
    }
    let file = std::fs::create_dir_all(dir).and_then(|()| {
        std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
    });
    let locked = file.map_err(TryLockError::Error).and_then(|file| {
        match file.try_lock() {
            // The app restarted: the process it replaces is exiting.
            #[cfg(windows)]
            Err(TryLockError::WouldBlock) if wait_for_replaced_process() => {
                // Windows may unlock a file a little after its process ended.
                for _ in 0..20 {
                    if file.try_lock().is_ok() {
                        return Ok(file);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(TryLockError::WouldBlock)
            }
            locked => locked.map(|()| file),
        }
    });
    match locked {
        Ok(file) => {
            held.push((path, file));
            true
        }
        Err(TryLockError::WouldBlock) => false,
        Err(TryLockError::Error(err)) => {
            log::warn!("updates: cannot lock {}: {err}", path.display());
            true
        }
    }
}

/// Waits, at most [`nsh_core::restart::WAIT_LIMIT`], for the process this
/// one replaces when the app restarted; false when it replaces none. Its
/// runner then has nothing left to wait for. Elsewhere a restart starts the
/// new process once the old one is gone.
#[cfg(windows)]
fn wait_for_replaced_process() -> bool {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };
    let Some(pid) = nsh_core::restart::wait_for_pid() else {
        return false;
    };
    // SAFETY: as the runner does it: at the start of the app, before its
    // window, engine or anything else that reads the environment.
    unsafe { std::env::remove_var(nsh_core::restart::WAIT_FOR_ENV) };
    // SAFETY: plain calls; the handle is closed once waited on. A process
    // that has exited already cannot be opened, and nothing waits.
    unsafe {
        let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if !process.is_null() {
            let limit = nsh_core::restart::WAIT_LIMIT.as_millis() as u32;
            WaitForSingleObject(process, limit);
            CloseHandle(process);
        }
    }
    true
}

/// A package to run instead of the shipped bundle ([`package_to_run`]).
#[derive(Debug)]
#[non_exhaustive]
pub struct PackageRun {
    /// Its bundle, as the shipped app's ([`launch`]).
    pub bundle: Bundle,
    /// Where its assets are.
    pub assets: PathBuf,
    /// Its app.
    pub app: nsh_package::App,
}

/// [`launch`] for a launcher that reads its resources itself (Android's,
/// from the APK): `config` is the shipped `nsh-updater.json`, which
/// `shipped` gets as its [`Bundle::updater_config`]; `host` as for
/// [`launch`]. `None`: the shipped bundle runs.
pub fn package_to_run(
    shipped: &mut Bundle,
    config: Option<Vec<u8>>,
    support_dir: Option<&Path>,
    host: &HostProfile,
) -> Option<PackageRun> {
    run_package(shipped, config, support_dir, host, Access::Own)
}

/// [`package_to_run`] with the `access` this launch has: without it, the
/// installed package runs.
fn run_package(
    shipped: &mut Bundle,
    config: Option<Vec<u8>>,
    support_dir: Option<&Path>,
    host: &HostProfile,
    access: Access,
) -> Option<PackageRun> {
    // `nsh/updater` reads the shipped configuration, whatever runs.
    shipped.updater_config = config.map(Arc::from);
    let update = Shipped::read(
        shipped.updater_config.as_deref()?,
        shipped.app_id.as_deref(),
    )?;
    let dir = updates_dir(support_dir?, &update.app_id);
    let chosen = if access.may_change(&dir) {
        choose(&dir, &update, host)?
    } else {
        choose_installed(&dir, &update, host)?
    };
    let app = chosen.loaded.app.clone();
    log::info!(
        "running package {} {} (build {}), shipped build {}",
        app.id,
        app.version,
        app.build,
        update.build
    );
    Some(PackageRun {
        assets: chosen.loaded.assets.clone(),
        bundle: as_shipped(chosen.loaded.bundle, shipped, chosen.trial),
        app,
    })
}

/// A package's bundle with what belongs to the installed app: its id
/// (checked equal), links, trusted paths and update configuration,
/// and at most the capabilities it declares.
fn as_shipped(mut bundle: Bundle, shipped: &Bundle, trial: Option<Arc<dyn Trial>>) -> Bundle {
    bundle.links = shipped.links.clone();
    bundle.system_paths = shipped.system_paths.clone();
    bundle.main_window = shipped.main_window.clone();
    // The app's lifecycle (its quit mode) is the installed app's: an
    // update reaches nothing it could not configure before.
    bundle.application = shipped.application;
    bundle.updater_config = shipped.updater_config.clone();
    // The package's declaration, granted at most what the shipped app
    // declares: an update reaches nothing the installed app could not.
    bundle.policy.granted = match (&shipped.policy.granted, &shipped.policy.declared) {
        (Some(granted), _) => Some(granted.clone()),
        (None, declared) => declared.clone(),
    };
    bundle.trial = trial;
    bundle
}

/// The shipped app, as its update configuration says.
#[derive(Debug, Clone)]
struct Shipped {
    app_id: String,
    build: u64,
    roots: Vec<PublicKey>,
}

impl Shipped {
    /// `None` when the app takes no packages, or its configuration is not
    /// for the shipped bundle's app.
    fn read(config: &[u8], app_id: Option<&str>) -> Option<Shipped> {
        let config = match nsh_updater::Config::parse(config) {
            Ok(config) => config,
            Err(err) => {
                log::warn!("{}: {err}", nsh_updater::CONFIG_ASSET);
                return None;
            }
        };
        if config.package_roots().is_empty() {
            return None;
        }
        if app_id.is_some_and(|id| id != config.id) {
            log::warn!(
                "{} is for {}, the app is {app_id:?}: no packages",
                nsh_updater::CONFIG_ASSET,
                config.id
            );
            return None;
        }
        let roots = config
            .package_roots()
            .iter()
            .filter_map(|root| PublicKey::from_base64(root).ok())
            .collect();
        Some(Shipped {
            app_id: config.id,
            build: config.build.unwrap_or(1),
            roots,
        })
    }

    fn trust(&self, dir: &Path) -> Result<TrustStore, String> {
        open_trust(dir, &self.roots)
    }
}

/// A package to run, and its trial when it has not proved healthy yet.
struct Chosen {
    loaded: LoadedPackage,
    trial: Option<Arc<dyn Trial>>,
}

/// The launch decision (module docs).
fn choose(dir: &Path, shipped: &Shipped, host: &HostProfile) -> Option<Chosen> {
    let (next, trying, current) = (dir.join(NEXT), dir.join(TRYING), dir.join(CURRENT));
    if !next.exists() && !trying.exists() && !current.exists() {
        return None;
    }
    let trust = match shipped.trust(dir) {
        Ok(trust) => trust,
        Err(err) => {
            log::error!("updates: cannot open the trust store: {err}");
            return None;
        }
    };
    let packages = dir.join(PACKAGES);
    if trying.exists() {
        log::warn!(
            "updates: the package started last never ran {}s without a fatal error, its \
             main thread answering; it is deleted and the app goes back",
            crate::TRIAL_PERIOD.as_secs()
        );
        remove(&trying);
    }
    remove_parts(dir);
    let mut chosen = None;
    if next.exists() {
        match open(&trust, &next, &packages, shipped, host) {
            // Accepted already and installed (`next.nshpkg` could not be
            // removed when it was installed): there is nothing to try.
            Ok((loaded, _))
                if trust.accepted_build(&loaded.app.id) == Some(loaded.app.build)
                    && build_of(&current) == Some(loaded.app.build) =>
            {
                log::warn!(
                    "updates: the downloaded build {} is the one installed",
                    loaded.app.build
                );
                remove(&next);
            }
            // Newer than this download, but its record is missing
            // ([`record_installed`]).
            Ok((loaded, _))
                if installed_build(&trust, &current, &shipped.app_id)
                    .is_some_and(|installed| installed > loaded.app.build) =>
            {
                log::warn!(
                    "updates: the downloaded build {} is older than the installed one",
                    loaded.app.build
                );
                remove(&next);
            }
            Ok((loaded, raw)) => match install(&raw, &next, &trying) {
                Ok(()) => {
                    let trial = PackageTrial {
                        dir: dir.to_owned(),
                        shipped: shipped.clone(),
                        receipt: loaded.receipt.clone(),
                        done: AtomicBool::new(false),
                        lock: Mutex::new(()),
                    };
                    chosen = Some(Chosen {
                        loaded,
                        trial: Some(Arc::new(trial)),
                    });
                }
                Err(err) => log::error!("updates: cannot start the package's trial: {err}"),
            },
            Err(Refused::Incompatible(err)) => {
                log::warn!("updates: the downloaded package does not run on this build: {err}");
            }
            Err(Refused::Unavailable(err)) => {
                log::error!("updates: the downloaded package waits for the next launch: {err}");
                // The assets it has written so far leave the installed one,
                // whose own may be gone, no room for them.
                clean_packages(&packages.join(&shipped.app_id), |assets| {
                    assets.join(crate::COMPLETE).exists()
                });
            }
            Err(Refused::Invalid(err)) => {
                log::warn!("updates: downloaded package refused: {err}");
                remove(&next);
            }
        }
    }
    if chosen.is_none() && current.exists() {
        match open(&trust, &current, &packages, shipped, host) {
            Ok((loaded, _)) => {
                record_installed(&trust, dir, &shipped.roots, &loaded.receipt);
                chosen = Some(Chosen {
                    loaded,
                    trial: None,
                })
            }
            Err(Refused::Incompatible(err)) => {
                log::warn!("updates: the installed package does not run on this build: {err}");
            }
            Err(Refused::Unavailable(err)) => {
                log::error!("updates: the installed package does not run at this launch: {err}");
            }
            Err(Refused::Invalid(err)) => {
                log::warn!("updates: the installed package does not run: {err}");
                remove(&current);
            }
        }
    }
    // Only the running package's assets stay.
    let keep = chosen.as_ref().map(|c| c.loaded.receipt.sha256.as_str());
    clean_packages(&packages.join(&shipped.app_id), |assets| {
        keep.is_some() && keep == assets.file_name().and_then(|name| name.to_str())
    });
    chosen
}

/// Deletes the extracted assets in `dir`, a directory for each package, but
/// those to `keep`.
fn clean_packages(dir: &Path, keep: impl Fn(&Path) -> bool) {
    let _unpacked = crate::UNPACKED.lock().unwrap_or_else(|e| e.into_inner());
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if !keep(&entry.path()) {
            remove_unpacked(&entry.path());
        }
    }
}

/// Deletes `dir`, a package's extracted assets, the mark that they are all
/// there first: interrupted, it leaves none that a launch takes for whole.
fn remove_unpacked(dir: &Path) {
    let done = dir.join(crate::COMPLETE);
    remove(&done);
    if !done.exists() {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// [`choose`] for a launch that may not change the updates: the installed
/// package, if it runs here. Changes nothing but extracts its assets when
/// they are not there.
fn choose_installed(dir: &Path, shipped: &Shipped, host: &HostProfile) -> Option<Chosen> {
    let current = dir.join(CURRENT);
    if !current.exists() {
        return None;
    }
    let opened = shipped
        .trust(dir)
        .map_err(Refused::Invalid)
        .and_then(|trust| open(&trust, &current, &dir.join(PACKAGES), shipped, host));
    match opened {
        Ok((loaded, _)) => Some(Chosen {
            loaded,
            trial: None,
        }),
        Err(err) => {
            log::warn!("updates: the installed package does not run: {err}");
            None
        }
    }
}

/// Verifies the package at `path` for the shipped app and extracts its
/// assets: refused unless it is the app's, newer than the shipped build
/// and runs here (`TrustStore::verify`, and `host` meets what it needs).
/// Only a package this build does not meet the needs of is
/// [`Refused::Incompatible`]: a later build may run it. One that could not
/// be read, or its assets written, is [`Refused::Unavailable`]. Also returns the
/// bytes verified in their raw encoding, which [`install`] writes.
fn open(
    trust: &TrustStore,
    path: &Path,
    packages: &Path,
    shipped: &Shipped,
    host: &HostProfile,
) -> Result<(LoadedPackage, Vec<u8>), Refused<String>> {
    let bytes = std::fs::read(path)
        .map_err(|e| Refused::Unavailable(format!("{}: {e}", path.display())))?;
    // The header's claims are checked before anything is extracted.
    let mut package = match trust.verify(&bytes, crate::BYTECODE_VERSION) {
        Ok(package) => package,
        Err(err @ nsh_package::Error::RuntimeTooOld { .. }) => {
            // `TrustStore::verify` already verified the root certificate,
            // release-key revocation, package signature, and app/time coverage
            // before returning `RuntimeTooOld`. Still refuse packages that
            // could never run for this app on a newer runtime as `Invalid`.
            let header = nsh_package::verify_signature(&bytes)
                .map_err(|e| Refused::Invalid(e.to_string()))?;
            check_app(header.app(), shipped).map_err(Refused::Invalid)?;
            check_not_extension(header.app(), header.extension()).map_err(Refused::Invalid)?;
            if let Some(accepted) = trust.accepted_build(&header.app().id)
                && header.app().build < accepted
            {
                return Err(Refused::Invalid(
                    nsh_package::Error::Rollback {
                        app: header.app().id.clone(),
                        build: header.app().build,
                        accepted,
                    }
                    .to_string(),
                ));
            }
            return Err(Refused::Incompatible(err.to_string()));
        }
        Err(err) => return Err(Refused::Invalid(err.to_string())),
    };
    check_app(&package.app, shipped).map_err(Refused::Invalid)?;
    check_not_extension(&package.app, package.extension.as_ref()).map_err(Refused::Invalid)?;
    crate::runs_on(&package, host).map_err(|e| Refused::Incompatible(e.to_string()))?;
    let raw = package.take_raw_encoding().unwrap_or(bytes);
    let loaded = crate::unpack_verified_package(package, packages).map_err(|e| match e {
        crate::UnpackError::Bundle(e) => Refused::Invalid(e),
        crate::UnpackError::Write(e) => Refused::Unavailable(format!("cannot write assets: {e}")),
    })?;
    Ok((loaded, raw))
}

fn check_app(app: &nsh_package::App, shipped: &Shipped) -> Result<(), String> {
    if app.id != shipped.app_id {
        return Err(format!("it is {}, the app is {}", app.id, shipped.app_id));
    }
    if app.build <= shipped.build {
        return Err(format!(
            "its build {} is not newer than the app's {}",
            app.build, shipped.build
        ));
    }
    Ok(())
}

fn check_not_extension(
    app: &nsh_package::App,
    extension: Option<&nsh_package::Extension>,
) -> Result<(), String> {
    if let Some(extension) = extension {
        return Err(format!(
            "{} is an extension of {}, not an app",
            app.id, extension.host
        ));
    }
    Ok(())
}

/// Installs `raw`, the package at `from` (a download) as it verified, in
/// its raw encoding, as `to` (its trial), and removes `from`. Every launch
/// verifies the installed package again, and a raw one costs that a single
/// hash, with nothing to decompress; its identity, so its assets
/// directory, is the same. The bytes verified are the ones installed, not
/// whatever `from` holds by now.
fn install(raw: &[u8], from: &Path, to: &Path) -> Result<(), String> {
    write_atomically(to, raw).map_err(|e| format!("{}: {e}", to.display()))?;
    remove(from);
    Ok(())
}

/// Writes `bytes` to `path` through a part file of this process's own,
/// flushed to disk before it replaces `path`: a crash or a power cut leaves
/// `path` as it was or complete, never cut short.
fn write_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let part = part_of(path);
    let written = std::fs::File::create(&part).and_then(|mut file| {
        file.write_all(bytes)?;
        file.sync_all()
    });
    let result = written.and_then(|()| std::fs::rename(&part, path));
    if result.is_err() {
        remove(&part);
    }
    result
}

/// The part file [`write_atomically`] writes `path` through:
/// `<stem>-<process id>-<count>.nshpkg.part`, so launches at once, in two
/// processes or two engines of one, do not write the same one.
fn part_of(path: &Path) -> PathBuf {
    static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default();
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    path.with_file_name(format!("{stem}-{}-{count}.nshpkg.part", std::process::id()))
}

/// Removes the part files of installs a crash or power cut interrupted in
/// `dir` ([`write_atomically`]), each as large as a package. Downloads'
/// part files (`next…`) are the downloader's.
fn remove_parts(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if (name.starts_with("trying-") || name.starts_with("current-"))
            && name.ends_with(".nshpkg.part")
        {
            remove(&entry.path());
        }
    }
}

/// The build of the package at `path`, from its header (its signature
/// checked against its own key only).
fn build_of(path: &Path) -> Option<u64> {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| nsh_package::verify_signature(&bytes).ok())
        .map(|header| header.app().build)
}

/// The build of app `id`'s package at `path`, if `trust` verifies it.
fn installed_build(trust: &TrustStore, path: &Path, id: &str) -> Option<u64> {
    let bytes = std::fs::read(path).ok()?;
    let package = trust.verify(&bytes, crate::BYTECODE_VERSION).ok()?;
    (package.app.id == id).then_some(package.app.build)
}

fn remove(path: &Path) {
    if let Err(err) = std::fs::remove_file(path)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        log::error!("updates: cannot remove {}: {err}", path.display());
    }
}

/// Verifies a downloaded package as [`launch`] will (`nsh/updater`'s
/// `downloadPackage`): signed by a release key one of `roots` certifies,
/// for app `app_id`, newer than `newer_than` (the running build) and the
/// builds accepted before, for this runtime and what `host` (the app's
/// [`crate::host_profile()`]) offers. Accepts nothing and extracts nothing;
/// `dir` is the app's [`updates_dir`]. Returns its app.
pub fn verify_download(
    file: &Path,
    dir: &Path,
    app_id: &str,
    roots: &[String],
    newer_than: u64,
    host: &HostProfile,
) -> Result<nsh_package::App, String> {
    let roots = roots
        .iter()
        .map(|root| PublicKey::from_base64(root).map_err(|e| format!("package root: {e}")))
        .collect::<Result<Vec<_>, _>>()?;
    if roots.is_empty() {
        return Err("the app trusts no package roots".into());
    }
    let shipped = Shipped {
        app_id: app_id.to_owned(),
        build: newer_than,
        roots,
    };
    let trust = shipped.trust(dir)?;
    let bytes = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let package = trust
        .verify(&bytes, crate::BYTECODE_VERSION)
        .map_err(|e| e.to_string())?;
    check_app(&package.app, &shipped)?;
    if let Some(extension) = &package.extension {
        return Err(format!(
            "{} is an extension of {}, not an app",
            package.app.id, extension.host
        ));
    }
    crate::runs_on(&package, host).map_err(|e| e.to_string())?;
    Ok(package.app)
}

/// Verifies a downloaded extension as [`launch`] will (`nsh/updater`'s
/// `downloadExtension`): signed by a release key one of `roots` (the app's
/// `extensions.roots`) certifies, extension `id` of the app whose update
/// configuration is `config`, for an API it offers, this runtime and
/// capabilities within `policy` (the running app's), what `host` (the
/// app's [`crate::host_profile()`]) offers, newer than `newer_than` (the
/// installed build) and the builds of `id` accepted before. Accepts nothing
/// and extracts nothing; `dir` is the app's [`updates_dir`]. Returns its
/// app.
#[allow(clippy::too_many_arguments, reason = "each says what is checked")]
pub fn verify_extension_download(
    file: &Path,
    dir: &Path,
    id: &str,
    config: &[u8],
    policy: &Policy,
    roots: &[String],
    newer_than: u64,
    host: &HostProfile,
) -> Result<nsh_package::App, String> {
    let config = nsh_updater::Config::parse(config).map_err(|e| e.to_string())?;
    let extensions = config
        .extensions
        .as_ref()
        .ok_or("the app runs no extensions")?;
    let roots = roots
        .iter()
        .map(|root| PublicKey::from_base64(root).map_err(|e| format!("extension root: {e}")))
        .collect::<Result<Vec<_>, _>>()?;
    if roots.is_empty() {
        return Err("the app trusts no extension roots".into());
    }
    let host = Host {
        app_id: config.id.clone(),
        api: extensions.api,
        roots,
        policy: policy.clone(),
        profile: host.clone(),
    };
    let trust = host.trust(dir)?;
    let bytes = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let package = verify_extension(&trust, &bytes, Some(id), &host).map_err(|e| e.to_string())?;
    if package.app.build <= newer_than {
        return Err(format!(
            "build {} is not newer than the installed build {newer_than}",
            package.app.build
        ));
    }
    Ok(package.app)
}

/// The trial of `trying.nshpkg`: healthy, it becomes `current.nshpkg`, then
/// its build is accepted; failed, it is deleted.
#[derive(Debug)]
struct PackageTrial {
    dir: PathBuf,
    shipped: Shipped,
    receipt: PackageReceipt,
    /// Decided: later calls change nothing.
    done: AtomicBool,
    lock: Mutex<()>,
}

impl PackageTrial {
    fn decide(&self) -> Option<std::sync::MutexGuard<'_, ()>> {
        let guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        (!self.done.swap(true, Ordering::SeqCst)).then_some(guard)
    }

    /// Installs it, unless it was revoked meanwhile: the package installed
    /// before stays. Accepting its build first would have the launch after a
    /// crash in between refuse that one as too old, having deleted this one
    /// as never proven.
    fn accept(&self) -> Result<(), String> {
        let trying = self.dir.join(TRYING);
        // It is not lost to files that cannot be read now: each launch
        // verifies it again.
        if let Ok(trust) = self.shipped.trust(&self.dir)
            && let Ok(bytes) = std::fs::read(&trying)
            && let Err(err @ nsh_package::Error::Revoked(_)) = trust.verify(&bytes, "")
        {
            return Err(err.to_string());
        }
        std::fs::rename(&trying, self.dir.join(CURRENT)).map_err(|e| e.to_string())?;
        accept_installed(&self.dir, &self.shipped.roots, &self.receipt);
        Ok(())
    }
}

impl Trial for PackageTrial {
    fn healthy(&self) {
        let Some(_guard) = self.decide() else { return };
        match self.accept() {
            Ok(()) => log::info!(
                "updates: package {} build {} is healthy: installed",
                self.receipt.app.id,
                self.receipt.app.build
            ),
            Err(err) => log::error!("updates: cannot install the healthy package: {err}"),
        }
    }

    fn failed(&self, error: &AppError) {
        let Some(_guard) = self.decide() else { return };
        log::error!(
            "updates: package {} build {} failed ({}): the next launch goes back",
            self.receipt.app.id,
            self.receipt.app.build,
            error.message
        );
        remove(&self.dir.join(TRYING));
    }
}

/// Chooses the extensions `bundle` runs beside its code
/// (`docs/dev/extensions.md`): when its update configuration
/// ([`Bundle::updater_config`]) declares `extensions`, first installs those
/// it ships in `shipped` (`<resources>/assets/extensions`, `*.nshpkg`) that are
/// newer than the installed ones, then picks each installed extension's
/// `next`, `trying` or `current` as [`launch`] picks the app's package, and
/// sets [`Bundle::extensions`] and [`Bundle::unloaded_extensions`]. Those
/// on trial join the bundle's [`Bundle::trial`]: healthy with the app, and
/// left to be undone at the next launch when the app fails. Never fails:
/// what does not verify is logged and skipped. [`launch`] calls it; a
/// launcher that reads its resources itself calls it after
/// [`package_to_run`]. `host` as for [`launch`]: an extension needing more
/// is listed as installed but not run.
pub fn extensions_to_run(
    bundle: &mut Bundle,
    shipped: Option<&Path>,
    support_dir: Option<&Path>,
    host: &HostProfile,
) {
    run_extensions(bundle, shipped, support_dir, host, Access::Own);
}

/// [`extensions_to_run`] with the `access` this launch has: without it, the
/// installed extensions run.
fn run_extensions(
    bundle: &mut Bundle,
    shipped: Option<&Path>,
    support_dir: Option<&Path>,
    host: &HostProfile,
    access: Access,
) {
    let Some(host) = bundle
        .updater_config
        .as_deref()
        .and_then(|config| Host::read(config, bundle, host))
    else {
        return;
    };
    let Some(support_dir) = support_dir else {
        return;
    };
    let updates = updates_dir(support_dir, &host.app_id);
    let root = updates.join(EXTENSIONS);
    let trust = match host.trust(&updates) {
        Ok(trust) => trust,
        Err(err) => {
            log::error!("extensions: cannot open the trust store: {err}");
            return;
        }
    };
    if access != Access::Leave
        && let Some(shipped) = shipped
    {
        install_shipped(&root, shipped, &trust, &host);
    }
    let mut ids: Vec<String> = std::fs::read_dir(&root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    ids.sort();
    let (mut launched, mut unloaded) = (Vec::new(), Vec::new());
    for id in ids {
        let dir = root.join(&id);
        let chosen = if access.may_change(&dir) {
            choose_extension(&dir, &id, &updates, &trust, &host)
        } else {
            choose_installed_extension(&dir, &id, &trust, &host)
        };
        match chosen {
            Some(Ok(extension)) => {
                log::info!(
                    "running extension {} {} (build {}){}",
                    extension.id,
                    extension.version,
                    extension.build,
                    if extension.trial.is_some() {
                        ", on trial"
                    } else {
                        ""
                    }
                );
                launched.push(extension);
            }
            Some(Err(extension)) => unloaded.push(extension),
            None => {}
        }
    }
    let trials: Vec<_> = launched.iter().filter_map(|e| e.trial.clone()).collect();
    if !trials.is_empty() {
        bundle.trial = Some(Arc::new(Trials {
            app: bundle.trial.take(),
            extensions: trials,
            failed: AtomicBool::new(false),
        }));
    }
    bundle.extensions = launched;
    bundle.unloaded_extensions = unloaded;
}

/// The host app, as its immutable shipped update configuration declares its
/// extensions. Validated once against `bundle.app_id` so runtime hot-install
/// and uninstall can never trust replaceable package assets or another app's
/// configuration.
#[derive(Debug, Clone)]
pub(crate) struct ExtensionHost {
    app_id: String,
    api: ApiVersion,
    roots: Vec<PublicKey>,
    /// What the running app may reach: an extension declares at most this.
    policy: Policy,
    /// What the app offers packages: an extension needs at most this.
    profile: HostProfile,
}

type Host = ExtensionHost;

/// Reads and validates the immutable extension host configuration from
/// `bundle.updater_config` against `bundle.app_id`. Returns `None` when the
/// app runs no extensions, has no trusted extension roots, or its config does
/// not match `bundle.app_id`.
pub(crate) fn read_extension_host(bundle: &Bundle, profile: &HostProfile) -> Option<ExtensionHost> {
    let config = bundle.updater_config.as_deref()?;
    let host = ExtensionHost::read(config, bundle, profile)?;
    if bundle.app_id.as_deref() != Some(host.app_id.as_str()) {
        return None;
    }
    (!host.roots.is_empty()).then_some(host)
}

impl ExtensionHost {
    /// `None` when the app runs no extensions, or its configuration is not
    /// for the bundle's app.
    fn read(config: &[u8], bundle: &Bundle, profile: &HostProfile) -> Option<ExtensionHost> {
        let config = nsh_updater::Config::parse(config).ok()?;
        let extensions = config.extensions.as_ref()?;
        if bundle.app_id.as_deref().is_some_and(|id| id != config.id) {
            log::warn!(
                "{} is for {}, the app is {:?}: no extensions",
                nsh_updater::CONFIG_ASSET,
                config.id,
                bundle.app_id
            );
            return None;
        }
        Some(ExtensionHost {
            app_id: config.id.clone(),
            api: extensions.api,
            roots: extensions
                .roots
                .iter()
                .filter_map(|root| PublicKey::from_base64(root).ok())
                .collect(),
            policy: bundle.policy.clone(),
            profile: profile.clone(),
        })
    }

    /// The app's trust store (`updates/trust`) with the extension roots.
    fn trust(&self, updates: &Path) -> Result<TrustStore, String> {
        open_trust(updates, &self.roots)
    }
}

/// Why a package does not run.
#[derive(Debug)]
enum Refused<T = UnloadedExtension> {
    /// It cannot run here, ever: deleted.
    Invalid(String),
    /// Signed for this app, but not for its API, this runtime, its
    /// capabilities or what the app's build offers: kept installed (an
    /// extension listed), as a later app may run it.
    Incompatible(T),
    /// It could not be read, or its assets written: kept, for the next
    /// launch to try again.
    Unavailable(String),
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::Invalid(reason) | Refused::Unavailable(reason) => f.write_str(reason),
            Refused::Incompatible(e) => f.write_str(&e.reason),
        }
    }
}

impl std::fmt::Display for Refused<String> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::Invalid(reason)
            | Refused::Incompatible(reason)
            | Refused::Unavailable(reason) => f.write_str(reason),
        }
    }
}

/// Verifies `bytes` as an extension of `host`: signed by a release key
/// the extension roots certify for its id (not revoked, not older than a
/// build accepted before), its `extension` field naming this app, an API
/// the app's accepts, a runtime this one is, what the app offers and
/// capabilities within the app's. `id`: the id it must have (its
/// directory's).
fn verify_extension(
    trust: &TrustStore,
    bytes: &[u8],
    id: Option<&str>,
    host: &Host,
) -> Result<VerifiedPackage, Refused> {
    let incompatible = |reason: String| {
        // The header (its signature checked against its own key) names it.
        let header = nsh_package::verify_signature(bytes).ok();
        Refused::Incompatible(UnloadedExtension {
            id: header
                .as_ref()
                .map(|h| h.app().id.clone())
                .unwrap_or_default(),
            version: header
                .as_ref()
                .map(|h| h.app().version.clone())
                .unwrap_or_default(),
            build: header.as_ref().map_or(0, |h| h.app().build),
            api: header
                .as_ref()
                .and_then(|h| h.extension())
                .map(|e| e.api)
                .unwrap_or_default(),
            reason,
        })
    };
    let package = match trust.verify(bytes, crate::BYTECODE_VERSION) {
        Ok(package) => package,
        Err(err @ nsh_package::Error::RuntimeTooOld { .. }) => {
            return Err(incompatible(err.to_string()));
        }
        Err(err) => return Err(Refused::Invalid(err.to_string())),
    };
    let Some(extension) = &package.extension else {
        return Err(Refused::Invalid(format!(
            "{} is an app's package, not an extension",
            package.app.id
        )));
    };
    if let Some(id) = id
        && package.app.id != id
    {
        return Err(Refused::Invalid(format!(
            "it is {}, installed as {id}",
            package.app.id
        )));
    }
    if package.app.id == host.app_id {
        return Err(Refused::Invalid(format!(
            "an extension cannot have the app's id {}",
            host.app_id
        )));
    }
    if extension.host != host.app_id {
        return Err(Refused::Invalid(format!(
            "it extends {}, the app is {}",
            extension.host, host.app_id
        )));
    }
    if !host.api.accepts(extension.api) {
        return Err(incompatible(format!(
            "it needs the app's extension API {}, the app offers {}",
            extension.api, host.api
        )));
    }
    if let Err(unmet) = crate::runs_on(&package, &host.profile) {
        return Err(incompatible(unmet.to_string()));
    }
    if let Some(json) = &package.capabilities {
        let (declared, dropped) = nsh_core::access::Capabilities::from_json_lenient(json)
            .map_err(|e| Refused::Invalid(format!("capabilities: {e}")))?;
        for dropped in dropped {
            log::warn!("extension {}: not granted: {dropped}", package.app.id);
        }
        let all = nsh_core::access::Capabilities::all();
        let within = declared
            .within(host.policy.declared.as_ref().unwrap_or(&all))
            .and_then(|()| match &host.policy.granted {
                Some(granted) => declared.within(granted),
                None => Ok(()),
            });
        if let Err(capability) = within {
            return Err(incompatible(format!(
                "it declares `{capability}` beyond what the app may reach"
            )));
        }
    }
    Ok(package)
}

/// Installs the extensions the app ships (`dir/*.nshpkg`) as `current`
/// when they are newer than the installed ones: an app release can carry
/// an extension without a download. They come with the app, so they run
/// without a trial.
fn install_shipped(root: &Path, dir: &Path, trust: &TrustStore, host: &Host) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "nshpkg"))
        .collect();
    files.sort();
    for file in files {
        let Ok(bytes) = std::fs::read(&file) else {
            continue;
        };
        let mut package = match verify_extension(trust, &bytes, None, host) {
            Ok(package) => package,
            Err(err) => {
                log::warn!(
                    "extensions: shipped {} does not run here: {err}",
                    file.display()
                );
                continue;
            }
        };
        let ext = root.join(&package.app.id);
        let installed = |name: &str| build_of(&ext.join(name));
        if installed(CURRENT).is_some_and(|build| build >= package.app.build) {
            continue;
        }
        // Installed in its raw encoding, as downloads are ([`install`]).
        let raw = package.take_raw_encoding();
        let write = std::fs::create_dir_all(&ext)
            .and_then(|()| write_atomically(&ext.join(CURRENT), raw.as_deref().unwrap_or(&bytes)));
        match write {
            Ok(()) => {
                log::info!(
                    "extensions: installed shipped {} {} (build {})",
                    package.app.id,
                    package.app.version,
                    package.app.build
                );
                // A download no newer than it would only be refused.
                if installed(NEXT).is_some_and(|build| build <= package.app.build) {
                    remove(&ext.join(NEXT));
                }
            }
            Err(err) => log::error!("extensions: cannot install {}: {err}", file.display()),
        }
    }
}

/// [`choose`] for the extension installed in `dir`: `Ok` to run, `Err` to
/// list as installed but not run, `None` for nothing to run.
fn choose_extension(
    dir: &Path,
    id: &str,
    updates: &Path,
    trust: &TrustStore,
    host: &Host,
) -> Option<Result<LaunchedExtension, UnloadedExtension>> {
    let (next, trying, current) = (dir.join(NEXT), dir.join(TRYING), dir.join(CURRENT));
    if trying.exists() {
        log::warn!(
            "extensions: {id}'s build started last never ran {}s without a fatal error, its \
             main thread answering; it is deleted and the extension goes back",
            crate::TRIAL_PERIOD.as_secs()
        );
        remove(&trying);
    }
    remove_parts(dir);
    // Clean any unfinished digest-scoped runtime trials left by a crash.
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str()
                && is_runtime_trial(name)
            {
                remove(&entry.path());
            }
        }
    }
    let open = |path: &Path| open_extension(path, id, trust, host);
    let installed = if current.exists() {
        match open(&current) {
            Ok((package, _)) => Some(Ok(package)),
            Err(Refused::Incompatible(unloaded)) => {
                log::warn!("extensions: {id} does not run: {}", unloaded.reason);
                Some(Err(unloaded))
            }
            Err(Refused::Invalid(err)) => {
                log::warn!("extensions: the installed {id} does not run: {err}");
                remove(&current);
                None
            }
            Err(Refused::Unavailable(err)) => {
                log::error!("extensions: the installed {id} does not run at this launch: {err}");
                None
            }
        }
    } else {
        None
    };
    let mut chosen = None;
    if next.exists() {
        match open(&next) {
            Ok((package, _)) if matches!(&installed, Some(Ok(current)) if current.app.build >= package.app.build) =>
            {
                log::warn!(
                    "extensions: downloaded {id} build {} is not newer than the installed one",
                    package.app.build
                );
                remove(&next);
            }
            // Its assets first: a trial that cannot have them does not start.
            Ok((package, raw)) => match unpack_extension(&package, dir) {
                Ok(assets) => match install(&raw, &next, &trying) {
                    Ok(()) => chosen = Some((package, assets)),
                    Err(err) => log::error!("extensions: cannot start {id}'s trial: {err}"),
                },
                Err(Refused::Unavailable(err)) => {
                    log::error!("extensions: downloaded {id} waits for the next launch: {err}");
                }
                Err(err) => {
                    log::warn!("extensions: downloaded {id} refused: {err}");
                    remove(&next);
                }
            },
            Err(Refused::Unavailable(err)) => {
                log::error!("extensions: downloaded {id} waits for the next launch: {err}");
            }
            Err(err) => {
                log::warn!("extensions: downloaded {id} refused: {err}");
                remove(&next);
            }
        }
    }
    let on_trial = chosen.is_some();
    let (package, assets) = match (chosen, installed) {
        (Some(chosen), _) => chosen,
        (None, Some(Ok(package))) => match unpack_extension(&package, dir) {
            Ok(assets) => {
                record_installed(trust, updates, &host.roots, &package.receipt());
                (package, assets)
            }
            Err(err) => {
                log::error!("extensions: cannot write {id}'s assets: {err}");
                return None;
            }
        },
        (None, Some(Err(unloaded))) => {
            clean_assets(dir, None);
            return Some(Err(unloaded));
        }
        (None, None) => {
            clean_assets(dir, None);
            return None;
        }
    };
    clean_assets(dir, Some(&package.sha256));
    let trial = on_trial.then(|| {
        Arc::new(ExtensionTrial {
            dir: dir.to_owned(),
            trying_file: TRYING.to_owned(),
            updates: updates.to_owned(),
            roots: host.roots.clone(),
            receipt: package.receipt(),
            failed_assets: None,
            done: AtomicBool::new(false),
            lock: Mutex::new(()),
        }) as Arc<dyn Trial>
    });
    Some(Ok(launched_extension(&package, assets, trial)))
}

/// [`choose_extension`] for a launch that may not change the extension
/// ([`choose_installed`]).
fn choose_installed_extension(
    dir: &Path,
    id: &str,
    trust: &TrustStore,
    host: &Host,
) -> Option<Result<LaunchedExtension, UnloadedExtension>> {
    let current = dir.join(CURRENT);
    if !current.exists() {
        return None;
    }
    let package = match open_extension(&current, id, trust, host) {
        Ok((package, _)) => package,
        Err(Refused::Incompatible(unloaded)) => return Some(Err(unloaded)),
        Err(Refused::Invalid(err) | Refused::Unavailable(err)) => {
            log::warn!("extensions: the installed {id} does not run: {err}");
            return None;
        }
    };
    match unpack_extension(&package, dir) {
        Ok(assets) => Some(Ok(launched_extension(&package, assets, None))),
        Err(err) => {
            log::error!("extensions: cannot write {id}'s assets: {err}");
            None
        }
    }
}

/// Verifies the package at `path` as extension `id` ([`verify_extension`]),
/// with its bytes in their raw encoding.
fn open_extension(
    path: &Path,
    id: &str,
    trust: &TrustStore,
    host: &Host,
) -> Result<(VerifiedPackage, Vec<u8>), Refused> {
    let bytes = std::fs::read(path)
        .map_err(|e| Refused::Unavailable(format!("{}: {e}", path.display())))?;
    let mut package = verify_extension(trust, &bytes, Some(id), host)?;
    let raw = package.take_raw_encoding().unwrap_or(bytes);
    Ok((package, raw))
}

/// Verified extension `package`, its assets in `assets`, to run.
fn launched_extension(
    package: &VerifiedPackage,
    assets: Option<PathBuf>,
    trial: Option<Arc<dyn Trial>>,
) -> LaunchedExtension {
    for ignored in &package.ignored {
        log::warn!("extension {}: ignored {ignored}", package.app.id);
    }
    let code = match package.bytecode() {
        Some(bytecode) => BundleCode::Bytecode(bytecode.to_vec()),
        None => BundleCode::Source(package.source.clone()),
    };
    LaunchedExtension {
        id: package.app.id.clone(),
        version: package.app.version.clone(),
        build: package.app.build,
        api: package
            .extension
            .as_ref()
            .map(|e| e.api)
            .unwrap_or_default(),
        code,
        source_map: package.source_map.as_deref().map(Arc::from),
        assets,
        trial,
    }
}

/// Rejects `path` if it exists and is a symlink.
fn reject_symlink(path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            Err(format!("{}: refusing to follow symlink", path.display()))
        }
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("{}: {err}", path.display())),
    }
}

/// Ensures `anchor` and every segment of `rel` form a real (non-symlink)
/// directory chain confined under `anchor`.
fn ensure_confined_dir(anchor: &Path, rel: &[&str]) -> Result<PathBuf, String> {
    if !anchor.exists() {
        std::fs::create_dir_all(anchor).map_err(|e| format!("{}: {e}", anchor.display()))?;
    }
    let anchor_meta =
        std::fs::symlink_metadata(anchor).map_err(|e| format!("{}: {e}", anchor.display()))?;
    if anchor_meta.file_type().is_symlink() || !anchor_meta.file_type().is_dir() {
        return Err(format!(
            "{}: expected a real directory (not a symlink)",
            anchor.display()
        ));
    }
    let canonical_anchor =
        nsh_core::access::canonicalize(anchor).map_err(|e| format!("{}: {e}", anchor.display()))?;
    let mut cur = anchor.to_path_buf();
    for segment in rel {
        if segment.is_empty()
            || *segment == "."
            || *segment == ".."
            || segment.contains(['/', '\\', '\0'])
        {
            return Err(format!("invalid path segment {segment:?}"));
        }
        cur.push(segment);
        match std::fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                    return Err(format!(
                        "{}: expected a real directory (not a symlink)",
                        cur.display()
                    ));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(&cur).map_err(|e| format!("{}: {e}", cur.display()))?;
            }
            Err(err) => return Err(format!("{}: {err}", cur.display())),
        }
    }
    let canonical_cur =
        nsh_core::access::canonicalize(&cur).map_err(|e| format!("{}: {e}", cur.display()))?;
    if !canonical_cur.starts_with(&canonical_anchor) {
        return Err(format!(
            "{}: escaped confined directory {}",
            cur.display(),
            anchor.display()
        ));
    }
    Ok(cur)
}

/// Refuses case-insensitive directory aliasing under `root` (APFS/Windows):
/// if any existing entry matches `id` ASCII case-insensitively with different
/// spelling, returns an error so two ids never share one directory.
fn check_no_case_alias(root: &Path, id: &str) -> Result<bool, String> {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(format!("{}: {err}", root.display())),
    };
    let mut exact = false;
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", root.display()))?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name == id {
            let meta = entry
                .metadata()
                .map_err(|e| format!("{}: {e}", entry.path().display()))?;
            let sym = std::fs::symlink_metadata(entry.path())
                .map_err(|e| format!("{}: {e}", entry.path().display()))?;
            if sym.file_type().is_symlink() || !meta.is_dir() {
                return Err(format!(
                    "{}: expected a real directory (not a symlink)",
                    entry.path().display()
                ));
            }
            exact = true;
        } else if name.eq_ignore_ascii_case(id) {
            return Err(format!(
                "extension id {id:?} collides with existing directory {name:?} on a case-insensitive filesystem"
            ));
        }
    }
    Ok(exact)
}

/// Reads a regular non-symlink file `rel` under `anchor`, bounded by
/// `max_bytes`. Uses `O_NOFOLLOW` on Unix to prevent symlink races.
fn read_confined_file(anchor: &Path, rel: &[&str], max_bytes: usize) -> Result<Vec<u8>, String> {
    let (file_name, parents) = rel
        .split_last()
        .ok_or_else(|| "empty relative file path".to_owned())?;
    let mut cur = anchor.to_path_buf();
    let anchor_meta =
        std::fs::symlink_metadata(&cur).map_err(|e| format!("{}: {e}", cur.display()))?;
    if anchor_meta.file_type().is_symlink() || !anchor_meta.file_type().is_dir() {
        return Err(format!("{}: refusing to follow symlink", cur.display()));
    }
    let canonical_anchor =
        nsh_core::access::canonicalize(&cur).map_err(|e| format!("{}: {e}", cur.display()))?;
    for segment in parents {
        if segment.is_empty()
            || *segment == "."
            || *segment == ".."
            || segment.contains(['/', '\\', '\0'])
        {
            return Err(format!("invalid path segment {segment:?}"));
        }
        cur.push(segment);
        let meta =
            std::fs::symlink_metadata(&cur).map_err(|e| format!("{}: {e}", cur.display()))?;
        if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
            return Err(format!("{}: refusing to follow symlink", cur.display()));
        }
    }
    if file_name.is_empty()
        || *file_name == "."
        || *file_name == ".."
        || file_name.contains(['/', '\\', '\0'])
    {
        return Err(format!("invalid file name {file_name:?}"));
    }
    cur.push(file_name);
    let meta = std::fs::symlink_metadata(&cur).map_err(|e| format!("{}: {e}", cur.display()))?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(format!(
            "{}: expected a regular file (not a symlink)",
            cur.display()
        ));
    }
    if meta.len() > max_bytes as u64 {
        return Err(format!(
            "{}: file size {} exceeds limit of {max_bytes} bytes",
            cur.display(),
            meta.len()
        ));
    }
    let canonical_file =
        nsh_core::access::canonicalize(&cur).map_err(|e| format!("{}: {e}", cur.display()))?;
    if !canonical_file.starts_with(&canonical_anchor) {
        return Err(format!("{}: escaped confined directory", cur.display()));
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let file = opts
        .open(&cur)
        .map_err(|e| format!("{}: {e}", cur.display()))?;
    let mut out = Vec::new();
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut out)
        .map_err(|e| format!("{}: {e}", cur.display()))?;
    if out.len() > max_bytes {
        return Err(format!(
            "{}: file size exceeds limit of {max_bytes} bytes",
            cur.display()
        ));
    }
    Ok(out)
}

fn is_valid_extension_id(id: &str) -> bool {
    nsh_core::js::extension_of_chunk(&nsh_core::js::extension_chunk(id)) == Some(id)
}

/// Reads a single unpacked extension asset (`rel`, e.g. `ext/<id>/icon.png`)
/// under `base` with symlink confinement and size bounds.
pub(crate) fn read_confined_asset(base: &Path, rel: &str) -> Result<Vec<u8>, String> {
    let segments: Vec<&str> = rel.split('/').collect();
    read_confined_file(
        base,
        &segments,
        nsh_js::runtime_extensions::MAX_PACKAGE_BYTES,
    )
}

/// Writes the assets of verified extension `package` under
/// `dir/assets/<package identity>/ext/<id>/` via a fresh staging directory,
/// enforcing symlink confinement, case-collision rejection, file count and
/// total byte bounds. Partial extractions are deleted on any error, which is
/// [`Refused::Unavailable`] when writing them failed.
fn unpack_extension(
    package: &VerifiedPackage,
    dir: &Path,
) -> Result<Option<PathBuf>, Refused<String>> {
    if package.assets.is_empty() {
        return Ok(None);
    }
    if package.assets.len() > MAX_EXTENSION_ASSET_FILES {
        return Err(Refused::Invalid(format!(
            "extension has {} assets, exceeding limit of {MAX_EXTENSION_ASSET_FILES}",
            package.assets.len()
        )));
    }
    let mut total_bytes: usize = 0;
    let mut seen_lower = HashSet::with_capacity(package.assets.len());
    for (path, data) in &package.assets {
        total_bytes = total_bytes
            .checked_add(data.len())
            .ok_or_else(|| Refused::Invalid("extension assets size overflow".into()))?;
        if total_bytes > MAX_EXTENSION_EXTRACTED_BYTES {
            return Err(Refused::Invalid(format!(
                "extension extracted assets ({total_bytes} bytes) exceed limit of {MAX_EXTENSION_EXTRACTED_BYTES} bytes"
            )));
        }
        if !seen_lower.insert(path.to_ascii_lowercase()) {
            return Err(Refused::Invalid(format!(
                "extension asset {path:?} collides case-insensitively with another asset"
            )));
        }
    }

    let assets_root = ensure_confined_dir(dir, &[ASSETS]).map_err(Refused::Unavailable)?;
    let base = assets_root.join(&package.sha256);
    reject_symlink(&base).map_err(Refused::Unavailable)?;
    let done = base.join(crate::COMPLETE);
    if let Ok(meta) = std::fs::symlink_metadata(&done)
        && meta.file_type().is_file()
        && !meta.file_type().is_symlink()
    {
        return Ok(Some(base));
    }

    let nonce = STAGE_NONCE.fetch_add(1, Ordering::Relaxed);
    let stage_name = format!(".stage-{}-{}-{nonce}", package.sha256, std::process::id());
    let stage = assets_root.join(&stage_name);
    let _ = std::fs::remove_dir_all(&stage);
    std::fs::create_dir(&stage)
        .map_err(|e| Refused::Unavailable(format!("{}: {e}", stage.display())))?;

    let write_res = (|| -> Result<(), Refused<String>> {
        let into = ensure_confined_dir(&stage, &[EXTENSIONS_URL, &package.app.id])
            .map_err(Refused::Unavailable)?;
        for (path, data) in &package.assets {
            let parts: Vec<&str> = path.split('/').collect();
            let (file_name, parents) = parts
                .split_last()
                .ok_or_else(|| Refused::Invalid(format!("invalid asset path {path:?}")))?;
            if file_name.is_empty()
                || *file_name == "."
                || *file_name == ".."
                || file_name.contains(['\\', '\0'])
            {
                return Err(Refused::Invalid(format!(
                    "invalid asset file name {path:?}"
                )));
            }
            let parent_dir = if parents.is_empty() {
                into.clone()
            } else {
                ensure_confined_dir(&into, parents).map_err(Refused::Unavailable)?
            };
            let dest = parent_dir.join(file_name);
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&dest)
                .map_err(|e| Refused::Unavailable(format!("{}: {e}", dest.display())))?;
            std::io::Write::write_all(&mut file, data)
                .map_err(|e| Refused::Unavailable(format!("{}: {e}", dest.display())))?;
        }
        let mut marker = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(stage.join(crate::COMPLETE))
            .map_err(|e| Refused::Unavailable(format!("{}: {e}", stage.display())))?;
        std::io::Write::write_all(&mut marker, b"")
            .map_err(|e| Refused::Unavailable(e.to_string()))?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = std::fs::remove_dir_all(&stage);
        return Err(err);
    }

    if base.exists() {
        reject_symlink(&base).map_err(Refused::Unavailable)?;
        let _ = std::fs::remove_dir_all(&base);
    }
    if let Err(err) = std::fs::rename(&stage, &base) {
        let _ = std::fs::remove_dir_all(&stage);
        return Err(Refused::Unavailable(format!("{}: {err}", base.display())));
    }
    Ok(Some(base))
}

/// The directory of extensions' assets in `asset:/` URLs (`asset:/ext/<id>/…`).
const EXTENSIONS_URL: &str = "ext";

/// Deletes the extracted assets in `dir` but those of package `keep`.
fn clean_assets(dir: &Path, keep: Option<&str>) {
    if let Ok(entries) = std::fs::read_dir(dir.join(ASSETS)) {
        for entry in entries.flatten() {
            if keep != entry.file_name().to_str() {
                let path = entry.path();
                if std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.file_type().is_symlink())
                {
                    let _ = std::fs::remove_file(&path);
                } else {
                    remove_unpacked(&path);
                }
            }
        }
    }
}

/// The trial of an extension's staged package (`trying.nshpkg` at launch or
/// `trying-<sha256>.nshpkg` at runtime): healthy, it verifies the exact
/// digest matches its receipt before promoting to `current.nshpkg` and
/// accepting in `TrustStore`; failed, it deletes only its own staged file and
/// failed assets. Neither touches the app's own files.
#[derive(Debug)]
pub(crate) struct ExtensionTrial {
    dir: PathBuf,
    trying_file: String,
    updates: PathBuf,
    roots: Vec<PublicKey>,
    receipt: PackageReceipt,
    /// Extracted assets directory of a runtime-installed trial build, cleaned
    /// up on failure when `current.nshpkg` does not reference it.
    failed_assets: Option<PathBuf>,
    done: AtomicBool,
    lock: Mutex<()>,
}

impl ExtensionTrial {
    fn decide(&self) -> Option<std::sync::MutexGuard<'_, ()>> {
        let guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        (!self.done.swap(true, Ordering::SeqCst)).then_some(guard)
    }

    /// Cancels an undecided trial (used on runtime uninstall or superseding
    /// upgrade) and deletes its own staged file so neither a timer nor
    /// shutdown can later promote it.
    pub(crate) fn cancel(&self) {
        let Some(_guard) = self.decide() else { return };
        remove(&self.dir.join(&self.trying_file));
    }

    /// Attempts to accept this trial once. Returns `true` ONLY when this call
    /// won `decide()`, verified the staged file's exact `(id, build, sha256)`
    /// against `self.receipt`, and promoted it to `current.nshpkg`; its build
    /// is then recorded in `TrustStore`.
    pub(crate) fn try_accept(&self) -> bool {
        let Some(_guard) = self.decide() else {
            return false;
        };
        match self.accept() {
            Ok(()) => {
                log::info!(
                    "extensions: {} build {} is healthy: installed",
                    self.receipt.app.id,
                    self.receipt.app.build
                );
                true
            }
            Err(err) => {
                log::error!("extensions: cannot install the healthy extension: {err}");
                false
            }
        }
    }

    fn accept(&self) -> Result<(), String> {
        let bytes = read_confined_file(
            &self.dir,
            &[&self.trying_file],
            nsh_js::runtime_extensions::MAX_PACKAGE_BYTES,
        )?;
        {
            let _trust = TRUST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let trust = open_trust(&self.updates, &self.roots)?;
            // Bind promotion strictly to the exact verified receipt digest & identity.
            let verified = trust.verify(&bytes, "").map_err(|e| e.to_string())?;
            if verified.sha256 != self.receipt.sha256
                || verified.app.id != self.receipt.app.id
                || verified.app.build != self.receipt.app.build
            {
                return Err(format!(
                    "staged trial {} does not match receipt {} build {} ({})",
                    self.trying_file,
                    self.receipt.app.id,
                    self.receipt.app.build,
                    self.receipt.sha256
                ));
            }
        }
        let trying = self.dir.join(&self.trying_file);
        let current = self.dir.join(CURRENT);
        reject_symlink(&trying)?;
        reject_symlink(&current)?;
        // Installed, then accepted, as the app's package ([`PackageTrial`]).
        std::fs::rename(&trying, &current).map_err(|e| e.to_string())?;
        accept_installed(&self.updates, &self.roots, &self.receipt);
        // A trial since the launch began with this clean-up: other assets
        // there now are of another instance, which runs the build before.
        if self.trying_file != TRYING {
            clean_assets(&self.dir, Some(&self.receipt.sha256));
        }
        Ok(())
    }
}

impl Trial for ExtensionTrial {
    fn healthy(&self) {
        let _ = self.try_accept();
    }

    fn failed(&self, error: &AppError) {
        let Some(_guard) = self.decide() else { return };
        log::error!(
            "extensions: {} build {} failed ({}): the next launch goes back",
            self.receipt.app.id,
            self.receipt.app.build,
            error.message
        );
        remove(&self.dir.join(&self.trying_file));
        if let Some(failed_assets) = &self.failed_assets {
            remove_unpacked(failed_assets);
        }
    }
}

/// A verified extension package prepared for runtime activation in the
/// running VM without restarting the app.
pub(crate) struct RuntimeExtensionInstall {
    pub(crate) info: nsh_core::runtime::ExtensionInfo,
    pub(crate) source: String,
    pub(crate) bytecode: Option<Vec<u8>>,
    pub(crate) source_map: Option<Arc<str>>,
    pub(crate) assets: Option<PathBuf>,
    pub(crate) trial: Arc<ExtensionTrial>,
    pub(crate) previous_info: Option<nsh_core::runtime::ExtensionInfo>,
}

/// Reads and verifies metadata of an installed `current.nshpkg` in `dir`
/// against `trust` and `host` (never trusting self-signatures alone).
fn current_extension_info(
    dir: &Path,
    id: &str,
    trust: &TrustStore,
    host: &ExtensionHost,
) -> Option<nsh_core::runtime::ExtensionInfo> {
    let bytes = read_confined_file(
        dir,
        &[CURRENT],
        nsh_js::runtime_extensions::MAX_PACKAGE_BYTES,
    )
    .ok()?;
    let package = verify_extension(trust, &bytes, Some(id), host).ok()?;
    let api = package.extension.as_ref()?.api;
    Some(nsh_core::runtime::ExtensionInfo::new(
        package.app.id,
        package.app.version,
        package.app.build,
        api.to_string(),
        nsh_core::runtime::ExtensionState::Running,
    ))
}

/// Atomically writes `bytes` to `dir/filename` via a unique `create_new`
/// sibling `.nshpkg.part` file flushed to disk (never follows pre-existing
/// symlinks).
fn write_atomic_confined(dir: &Path, filename: &str, bytes: &[u8]) -> Result<(), String> {
    reject_symlink(dir)?;
    let dest = dir.join(filename);
    reject_symlink(&dest)?;
    let part = part_of(&dest);
    let write_res = (|| -> Result<(), String> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)
            .map_err(|e| format!("{}: {e}", part.display()))?;
        std::io::Write::write_all(&mut file, bytes)
            .map_err(|e| format!("{}: {e}", part.display()))?;
        file.sync_all()
            .map_err(|e| format!("{}: {e}", part.display()))?;
        Ok(())
    })();
    if let Err(err) = write_res {
        remove(&part);
        return Err(err);
    }
    if let Err(err) = std::fs::rename(&part, &dest) {
        remove(&part);
        return Err(format!("{}: {err}", dest.display()));
    }
    Ok(())
}

/// Verifies and stages a signed extension package at runtime for
/// `Extensions.install` (`docs/dev/extensions.md`).
///
/// Bound to the immutable [`ExtensionHost`] validated against `bundle.app_id`
/// at startup. Enforces every launch-time security check (trusted root
/// certificate chain, revocation list, trust-store rollback floor,
/// single-segment extension id, case-alias check, symlink confinement, host
/// app id, API compatibility, host profile, capability ceiling, and bounded
/// sizes) before touching disk or the running VM.
pub(crate) fn install_extension_runtime(
    source: nsh_js::runtime_extensions::Source,
    updates: &Path,
    host: &ExtensionHost,
    running_builds: &std::collections::HashMap<String, u64>,
) -> Result<RuntimeExtensionInstall, String> {
    if host.roots.is_empty() {
        return Err("the app trusts no extension roots".into());
    }
    let extensions_root = ensure_confined_dir(updates, &[EXTENSIONS])?;

    let (bytes, staged_id) = match source {
        nsh_js::runtime_extensions::Source::Bytes(bytes) => {
            if bytes.is_empty() {
                return Err("extension package is empty".into());
            }
            if bytes.len() > nsh_js::runtime_extensions::MAX_PACKAGE_BYTES {
                return Err(format!(
                    "extension package size {} exceeds limit of {} bytes",
                    bytes.len(),
                    nsh_js::runtime_extensions::MAX_PACKAGE_BYTES
                ));
            }
            (bytes, None)
        }
        nsh_js::runtime_extensions::Source::Staged(id) => {
            if !is_valid_extension_id(&id) {
                return Err(format!("{id:?} is no extension id"));
            }
            let exact = check_no_case_alias(&extensions_root, &id)?;
            if !exact {
                return Err(format!("no staged package for extension {id:?}"));
            }
            let bytes = read_confined_file(
                &extensions_root,
                &[&id, NEXT],
                nsh_js::runtime_extensions::MAX_PACKAGE_BYTES,
            )
            .map_err(|e| format!("no staged package for extension {id:?}: {e}"))?;
            (bytes, Some(id))
        }
    };

    let (mut package, previous_info) = {
        let _trust = TRUST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let trust = host.trust(updates)?;
        let package = verify_extension(&trust, &bytes, staged_id.as_deref(), host)
            .map_err(|e| e.to_string())?;
        if !is_valid_extension_id(&package.app.id) {
            return Err(format!("{:?} is no extension id", package.app.id));
        }
        let exact = check_no_case_alias(&extensions_root, &package.app.id)?;
        let previous_info = if exact {
            current_extension_info(
                &extensions_root.join(&package.app.id),
                &package.app.id,
                &trust,
                host,
            )
        } else {
            None
        };
        (package, previous_info)
    };
    // Install the verified raw encoding on disk (matching `#7033`), so future
    // launches verify `trying`/`current` directly without decompressing.
    let raw = package.take_raw_encoding();
    let stored_bytes = raw.as_deref().unwrap_or(&bytes);

    let id = package.app.id.clone();
    let existing_build = previous_info
        .as_ref()
        .map(|info| info.build)
        .into_iter()
        .chain(running_builds.get(&id).copied())
        .max();
    if let Some(installed_build) = existing_build
        && package.app.build <= installed_build
    {
        return Err(format!(
            "build {} is not newer than the installed build {installed_build}",
            package.app.build
        ));
    }

    let dir = ensure_confined_dir(&extensions_root, &[&id])?;
    let api = package
        .extension
        .as_ref()
        .map(|e| e.api)
        .unwrap_or_default();

    // Extract assets FIRST before touching staged package files so a failed
    // extraction never consumes `next.nshpkg` or disturbs active trials.
    let assets = unpack_extension(&package, &dir)
        .map_err(|err| format!("cannot unpack assets for {id}: {err}"))?;
    let trying_file = format!("{TRYING_PREFIX}{}.nshpkg", package.sha256);
    if let Err(err) = write_atomic_confined(&dir, &trying_file, stored_bytes) {
        if let Some(unpacked) = &assets {
            remove_unpacked(unpacked);
        }
        return Err(err);
    }
    if staged_id.is_some()
        && read_confined_file(&dir, &[NEXT], nsh_js::runtime_extensions::MAX_PACKAGE_BYTES)
            .is_ok_and(|next_bytes| next_bytes == bytes)
    {
        remove(&dir.join(NEXT));
    }
    let receipt = package.receipt();
    let trial = Arc::new(ExtensionTrial {
        dir,
        trying_file,
        updates: updates.to_owned(),
        roots: host.roots.clone(),
        receipt,
        failed_assets: assets.clone(),
        done: AtomicBool::new(false),
        lock: Mutex::new(()),
    });
    for ignored in &package.ignored {
        log::warn!("extension {id}: ignored {ignored}");
    }
    let bytecode = package.bytecode().map(<[u8]>::to_vec);
    let info = nsh_core::runtime::ExtensionInfo::new(
        id,
        package.app.version,
        package.app.build,
        api.to_string(),
        nsh_core::runtime::ExtensionState::Trial,
    );
    Ok(RuntimeExtensionInstall {
        info,
        source: package.source,
        bytecode,
        source_map: package.source_map.as_deref().map(Arc::from),
        assets,
        trial,
        previous_info,
    })
}

/// Removes extension `id`'s installed files under `updates/extensions/<id>/`
/// while preserving `updates/trust/` (so rollback floors and revocations
/// remain enforced). Refuses symlinks and case-insensitive aliases.
pub(crate) fn uninstall_extension_runtime(id: &str, updates: &Path) -> Result<(), String> {
    if !is_valid_extension_id(id) {
        return Err(format!("{id:?} is no extension id"));
    }
    let extensions_root = updates.join(EXTENSIONS);
    if !extensions_root.exists() {
        return Ok(());
    }
    reject_symlink(updates)?;
    reject_symlink(&extensions_root)?;
    let exact = check_no_case_alias(&extensions_root, id)?;
    if !exact {
        return Ok(());
    }
    let dir = extensions_root.join(id);
    reject_symlink(&dir)?;
    std::fs::remove_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(())
}

/// The app's trial and its extensions' ([`extensions_to_run`]): healthy
/// together. A failure is the app's: its extensions stay undecided, so the
/// next launch undoes their trial too (it cannot tell whose code failed;
/// an extension's own failure goes to its own trial).
#[derive(Debug)]
struct Trials {
    app: Option<Arc<dyn Trial>>,
    extensions: Vec<Arc<dyn Trial>>,
    failed: AtomicBool,
}

impl Trial for Trials {
    fn healthy(&self) {
        if self.failed.load(Ordering::SeqCst) {
            return;
        }
        if let Some(app) = &self.app {
            app.healthy();
        }
        for extension in &self.extensions {
            extension.healthy();
        }
    }

    fn failed(&self, error: &AppError) {
        self.failed.store(true, Ordering::SeqCst);
        if let Some(app) = &self.app {
            app.failed(error);
        }
    }
}

#[cfg(test)]
mod tests {
    use nsh_package::{Certificate, Contents, SecretKey, build, certify};

    use super::*;
    use crate::AppErrorKind;

    const ID: &str = "com.example.app";

    struct Keys {
        root: SecretKey,
        release: SecretKey,
        cert: Certificate,
    }

    impl Keys {
        fn new() -> Keys {
            let root = SecretKey::generate().unwrap();
            let release = SecretKey::generate().unwrap();
            let cert = certify(&root, &release.public(), &[ID.into()], 0, u64::MAX);
            Keys {
                root,
                release,
                cert,
            }
        }

        fn package(&self, id: &str, build_number: u64) -> Vec<u8> {
            self.package_needing(id, build_number, &[])
        }

        /// Build `build_number` of app `id`, needing each Rust nshm of
        /// `needs` (crate, lowest version).
        fn package_needing(&self, id: &str, build_number: u64, needs: &[(&str, &str)]) -> Vec<u8> {
            let contents = Contents::new(
                nsh_package::App {
                    id: id.into(),
                    name: "App".into(),
                    version: format!("1.0.{build_number}"),
                    build: build_number,
                },
                format!("globalThis.build = {build_number};"),
            )
            .capabilities(serde_json::json!({ "clipboard": true }))
            .asset("a.txt", build_number.to_string().into_bytes());
            let contents = requiring(contents, needs);
            let cert = if id == ID {
                self.cert.clone()
            } else {
                certify(
                    &self.root,
                    &self.release.public(),
                    &["*".into()],
                    0,
                    u64::MAX,
                )
            };
            build(&contents, &self.release, &cert).unwrap()
        }

        /// Build `build_number` of [`ID`] in format 2, compressed, as
        /// `build` writes it once this runtime's version reads format 2:
        /// with an asset that compresses.
        fn compressed(&self, build_number: u64) -> Vec<u8> {
            let contents = Contents::new(
                nsh_package::App {
                    id: ID.into(),
                    name: "App".into(),
                    version: format!("1.0.{build_number}"),
                    build: build_number,
                },
                format!("globalThis.build = {build_number};"),
            )
            .asset("a.txt", build_number.to_string().into_bytes())
            .asset("text.txt", b"compresses ".repeat(512));
            nsh_package::build_format_2(&contents, &self.release, &self.cert).unwrap()
        }

        fn shipped(&self, build: u64) -> Shipped {
            Shipped {
                app_id: ID.into(),
                build,
                roots: vec![self.root.public()],
            }
        }

        /// Build 3 of [`ID`] needing runtime `999.0.0`, re-signed with this
        /// key and `cert`. `nsh_package::build` refuses a `min_runtime` newer
        /// than this runtime, so we start from a minimal self-signed template
        /// (whose signature and hashes `nsh_package::resign` verifies before
        /// re-signing it with `self.release` and `cert`).
        fn future_runtime_package(&self, cert: &Certificate) -> Vec<u8> {
            nsh_package::resign(&future_runtime_template(false), &self.release, cert).unwrap()
        }

        /// Same as [`Self::future_runtime_package`], but marked as an extension
        /// package (`extension` + `critical: ["extension"]`).
        fn future_runtime_extension(&self, cert: &Certificate) -> Vec<u8> {
            nsh_package::resign(&future_runtime_template(true), &self.release, cert).unwrap()
        }
    }

    /// Minimal self-signed `.nshpkg` (build 3 of `com.example.app`, source `"1"`,
    /// `minRuntime: "999.0.0"`) signed by a throwaway test key that no test root
    /// trusts. Callers re-sign it via `nsh_package::resign` for a trusted key,
    /// or use it directly as an untrusted package.
    fn future_runtime_template(extension: bool) -> Vec<u8> {
        const APP_HEADER: &[u8] = br#"{"app":{"id":"com.example.app","name":"App","version":"1.0.3","build":3},"capabilities":null,"bytecodeVersion":"","minRuntime":"999.0.0","createdAt":1,"certificate":{"body":"eyJmb3JtYXQiOjEsImtleSI6IjZrcHNZK0tjVWdxKzlWQjdFeTdGK1pWSGRxNit2bnVTUWg3cWFSUkcwaXc9Iiwibm90QmVmb3JlIjowLCJub3RBZnRlciI6MTg0NDY3NDQwNzM3MDk1NTE2MTUsImFwcHMiOlsiKiJdfQ==","signer":"fe812c12f3ab4ce6","signature":"fCie+6w7WlVEQNHvNaOZU0UXiMBdPBmwtqmdU5L+mHmBi7t+c8hAXUJDe4VF+Lr+1udMlez0N66mg58VbbbWCg=="},"files":[{"path":"bundle.js","kind":"source","offset":0,"size":1,"sha256":"6b86b273ff34fce19d6b804eff5a3f5747ada4eaa22f1d49c01e52ddb7875b4b"}]}"#;
        const APP_SIG: [u8; 64] = [
            240, 115, 155, 170, 208, 73, 110, 195, 160, 191, 194, 103, 62, 119, 31, 16, 55, 29,
            241, 163, 108, 76, 39, 196, 204, 229, 90, 247, 175, 62, 27, 164, 229, 196, 39, 167, 92,
            131, 5, 18, 203, 19, 97, 43, 46, 223, 21, 11, 48, 228, 156, 152, 148, 36, 40, 226, 240,
            63, 1, 151, 148, 142, 224, 14,
        ];
        const EXT_HEADER: &[u8] = br#"{"app":{"id":"com.example.app","name":"App","version":"1.0.3","build":3},"capabilities":null,"bytecodeVersion":"","minRuntime":"999.0.0","createdAt":1,"certificate":{"body":"eyJmb3JtYXQiOjEsImtleSI6IjZrcHNZK0tjVWdxKzlWQjdFeTdGK1pWSGRxNit2bnVTUWg3cWFSUkcwaXc9Iiwibm90QmVmb3JlIjowLCJub3RBZnRlciI6MTg0NDY3NDQwNzM3MDk1NTE2MTUsImFwcHMiOlsiKiJdfQ==","signer":"fe812c12f3ab4ce6","signature":"fCie+6w7WlVEQNHvNaOZU0UXiMBdPBmwtqmdU5L+mHmBi7t+c8hAXUJDe4VF+Lr+1udMlez0N66mg58VbbbWCg=="},"files":[{"path":"bundle.js","kind":"source","offset":0,"size":1,"sha256":"6b86b273ff34fce19d6b804eff5a3f5747ada4eaa22f1d49c01e52ddb7875b4b"}],"extension":{"host":"com.example.app","api":"1.2"},"critical":["extension"]}"#;
        const EXT_SIG: [u8; 64] = [
            151, 245, 176, 144, 132, 49, 82, 42, 227, 184, 87, 28, 7, 160, 194, 52, 181, 85, 108,
            99, 140, 9, 176, 52, 149, 146, 6, 128, 148, 138, 207, 15, 153, 74, 252, 71, 138, 149,
            177, 212, 228, 165, 177, 248, 128, 132, 90, 245, 136, 181, 90, 231, 232, 77, 197, 103,
            69, 15, 217, 129, 89, 207, 229, 7,
        ];
        let (header, sig) = if extension {
            (EXT_HEADER, &EXT_SIG)
        } else {
            (APP_HEADER, &APP_SIG)
        };
        let mut out = Vec::with_capacity(12 + header.len() + 1 + 64);
        out.extend_from_slice(b"NSHP");
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(header.len() as u32).to_le_bytes());
        out.extend_from_slice(header);
        out.extend_from_slice(b"1");
        out.extend_from_slice(sig);
        out
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nsh-updates-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn put(dir: &Path, name: &str, bytes: &[u8]) {
        std::fs::write(dir.join(name), bytes).unwrap();
    }

    /// The part files in `dir`.
    fn parts(dir: &Path) -> Vec<String> {
        let mut parts: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|name| name.ends_with(".part"))
            .collect();
        parts.sort();
        parts
    }

    fn chosen_build(chosen: &Option<Chosen>) -> Option<u64> {
        chosen.as_ref().map(|c| c.loaded.app.build)
    }

    fn fatal() -> AppError {
        AppError::new(AppErrorKind::Load, "Error: boom")
    }

    /// An app on this runtime that links no Rust nshm and has no optional
    /// parts: it meets every package that needs nothing more.
    fn any_host() -> HostProfile {
        HostProfile::new(nsh_package::RUNTIME_VERSION)
    }

    /// An app build that links the nshm `acme-ui` 0.3.1.
    fn acme_host() -> HostProfile {
        any_host().link(nsh_package::LinkedNshm::new("acme-ui", "0.3.1"))
    }

    /// `contents`, also requiring each (crate, version) of `needs`.
    fn requiring(contents: Contents, needs: &[(&str, &str)]) -> Contents {
        needs.iter().fold(contents, |contents, (name, version)| {
            contents.require(*name, nsh_package::NshmRequirement::new(*version))
        })
    }

    #[test]
    fn a_download_needing_more_than_the_app_offers_waits_and_the_installed_one_runs() {
        let (keys, dir) = (Keys::new(), temp("unmet-next"));
        put(&dir, CURRENT, &keys.package(ID, 2));
        put(
            &dir,
            NEXT,
            &keys.package_needing(ID, 3, &[("acme-ui", "0.4.0")]),
        );
        let chosen = choose(&dir, &keys.shipped(1), &acme_host()).unwrap();
        assert_eq!(chosen.loaded.app.build, 2);
        assert!(chosen.trial.is_none());
        // Kept, not started: a later build of the app may run it.
        assert!(dir.join(NEXT).exists() && !dir.join(TRYING).exists());
        let newer = any_host().link(nsh_package::LinkedNshm::new("acme-ui", "0.4.2"));
        let chosen = choose(&dir, &keys.shipped(1), &newer).unwrap();
        assert_eq!(chosen.loaded.app.build, 3);
        assert!(chosen.trial.is_some());
    }

    #[test]
    fn an_installed_package_needing_more_than_the_app_offers_runs_the_shipped_bundle() {
        let (keys, dir) = (Keys::new(), temp("unmet-current"));
        put(
            &dir,
            CURRENT,
            &keys.package_needing(ID, 2, &[("acme-ui", "0.3.0")]),
        );
        assert_eq!(
            chosen_build(&choose(&dir, &keys.shipped(1), &acme_host())),
            Some(2)
        );
        // A build without the nshm, or with an older one: the shipped
        // bundle runs, and the package stays installed.
        let older = any_host().link(nsh_package::LinkedNshm::new("acme-ui", "0.2.9"));
        for host in [any_host(), older] {
            assert!(choose(&dir, &keys.shipped(1), &host).is_none());
            assert!(dir.join(CURRENT).exists());
        }
        assert_eq!(
            chosen_build(&choose(&dir, &keys.shipped(1), &acme_host())),
            Some(2)
        );
    }

    #[test]
    fn a_package_for_a_newer_runtime_waits_and_falls_back_cleanly() {
        let keys = Keys::new();
        let future = keys.future_runtime_package(&keys.cert);

        // Sanity-check that verification stops specifically at `RuntimeTooOld`.
        let dir = temp("runtime-too-old-next-with-current");
        let trust = keys.shipped(1).trust(&dir).unwrap();
        assert!(matches!(
            trust.verify(&future, crate::BYTECODE_VERSION),
            Err(nsh_package::Error::RuntimeTooOld { ref needs, .. }) if needs == "999.0.0"
        ));

        // With `current.nshpkg` installed: `next.nshpkg` is kept on disk and
        // `current.nshpkg` runs instead.
        put(&dir, CURRENT, &keys.package(ID, 2));
        put(&dir, NEXT, &future);
        let chosen = choose(&dir, &keys.shipped(1), &any_host()).unwrap();
        assert_eq!(chosen.loaded.app.build, 2);
        assert!(chosen.trial.is_none());
        assert!(dir.join(NEXT).exists() && !dir.join(TRYING).exists());

        // Without `current.nshpkg`: `next.nshpkg` stays on disk and launch
        // falls back cleanly to the shipped bundle.
        let dir = temp("runtime-too-old-next-only");
        put(&dir, NEXT, &future);
        assert!(choose(&dir, &keys.shipped(1), &any_host()).is_none());
        assert!(dir.join(NEXT).exists() && !dir.join(TRYING).exists());

        // An installed `current.nshpkg` needing a newer runtime stays on disk
        // (even once its own build 3 was accepted) and launch falls back to the
        // shipped bundle.
        let dir = temp("runtime-too-old-current");
        let mut store = keys.shipped(1).trust(&dir).unwrap();
        let accepted = store
            .verify(&keys.package(ID, 3), crate::BYTECODE_VERSION)
            .unwrap();
        store.accept(&accepted).unwrap();
        put(&dir, CURRENT, &future);
        assert!(choose(&dir, &keys.shipped(1), &any_host()).is_none());
        assert!(dir.join(CURRENT).exists());
    }

    #[test]
    fn a_newer_runtime_package_that_is_foreign_old_rolled_back_or_an_extension_is_deleted() {
        let keys = Keys::new();
        let wildcard = certify(
            &keys.root,
            &keys.release.public(),
            &["*".into()],
            0,
            u64::MAX,
        );
        let future = keys.future_runtime_package(&wildcard);

        // Foreign app: trusted signature + `RuntimeTooOld`, but wrong app id.
        let dir = temp("runtime-too-old-foreign");
        let foreign_shipped = Shipped {
            app_id: "com.example.other".into(),
            build: 1,
            roots: vec![keys.root.public()],
        };
        assert!(matches!(
            foreign_shipped
                .trust(&dir)
                .unwrap()
                .verify(&future, crate::BYTECODE_VERSION),
            Err(nsh_package::Error::RuntimeTooOld { .. })
        ));
        put(&dir, NEXT, &future);
        assert!(choose(&dir, &foreign_shipped, &any_host()).is_none());
        assert!(!dir.join(NEXT).exists());

        // Same or older build than the shipped app (build 3 vs shipped 3 / 4).
        for shipped_build in [3, 4] {
            let dir = temp(&format!("runtime-too-old-shipped-{shipped_build}"));
            put(&dir, NEXT, &future);
            assert!(choose(&dir, &keys.shipped(shipped_build), &any_host()).is_none());
            assert!(!dir.join(NEXT).exists(), "shipped build {shipped_build}");
        }

        // Older than an already-accepted build (build 3 < accepted 4).
        let dir = temp("runtime-too-old-rollback");
        put(&dir, NEXT, &keys.package(ID, 4));
        choose(&dir, &keys.shipped(1), &any_host())
            .unwrap()
            .trial
            .unwrap()
            .healthy();
        put(&dir, NEXT, &future);
        assert_eq!(
            chosen_build(&choose(&dir, &keys.shipped(1), &any_host())),
            Some(4)
        );
        assert!(!dir.join(NEXT).exists());

        // Extension package with `RuntimeTooOld` is not an app package.
        let dir = temp("runtime-too-old-extension");
        let future_ext = keys.future_runtime_extension(&wildcard);
        put(&dir, NEXT, &future_ext);
        let err = open(
            &keys.shipped(1).trust(&dir).unwrap(),
            &dir.join(NEXT),
            &dir.join(PACKAGES),
            &keys.shipped(1),
            &any_host(),
        )
        .unwrap_err();
        assert!(
            matches!(err, Refused::Invalid(ref m) if m.contains("extension")),
            "{err}"
        );
        assert!(choose(&dir, &keys.shipped(1), &any_host()).is_none());
        assert!(!dir.join(NEXT).exists());
    }

    #[test]
    fn an_untrusted_or_tampered_package_for_a_newer_runtime_is_deleted() {
        let keys = Keys::new();
        let future = keys.future_runtime_package(&keys.cert);

        // Signed by an untrusted root (template's own self-signed key, and another Keys).
        let untrusted_resigned = {
            let other = Keys::new();
            other.future_runtime_package(&other.cert)
        };
        let mut tampered = future.clone();
        let at = tampered.len() / 2;
        tampered[at] ^= 1;

        // Valid package whose header `minRuntime` was tampered without re-signing.
        let mut forged_min_runtime = keys.package(ID, 3);
        let header_len = u32::from_le_bytes(forged_min_runtime[8..12].try_into().unwrap()) as usize;
        let mut header: serde_json::Value =
            serde_json::from_slice(&forged_min_runtime[12..12 + header_len]).unwrap();
        header["minRuntime"] = "999.0.0".into();
        let new_header = serde_json::to_vec(&header).unwrap();
        let mut rebuilt = forged_min_runtime[..8].to_vec();
        rebuilt.extend_from_slice(&(new_header.len() as u32).to_le_bytes());
        rebuilt.extend_from_slice(&new_header);
        rebuilt.extend_from_slice(&forged_min_runtime[12 + header_len..]);
        forged_min_runtime = rebuilt;

        for (name, bytes) in [
            ("untrusted-template", future_runtime_template(false)),
            ("untrusted-root", untrusted_resigned),
            ("tampered-future", tampered),
            ("forged-min-runtime", forged_min_runtime),
        ] {
            let dir = temp(name);
            put(&dir, NEXT, &bytes);
            assert!(
                choose(&dir, &keys.shipped(1), &any_host()).is_none(),
                "{name}"
            );
            assert!(!dir.join(NEXT).exists(), "{name}");
        }
    }

    #[test]
    fn a_download_needing_more_than_the_app_offers_is_refused() {
        let (keys, dir) = (Keys::new(), temp("unmet-download"));
        let roots = [keys.root.public().to_base64()];
        let file = dir.join("next.nshpkg.part");
        put(
            &dir,
            "next.nshpkg.part",
            &keys.package_needing(ID, 3, &[("acme-ui", "0.3.0")]),
        );
        let err = verify_download(&file, &dir, ID, &roots, 2, &any_host()).unwrap_err();
        assert!(err.contains("`acme-ui` 0.3.0"), "{err}");
        let app = verify_download(&file, &dir, ID, &roots, 2, &acme_host()).unwrap();
        assert_eq!(app.build, 3);
    }

    #[test]
    fn nothing_downloaded_runs_the_shipped_bundle() {
        let (keys, dir) = (Keys::new(), temp("none"));
        assert!(choose(&dir, &keys.shipped(1), &any_host()).is_none());
    }

    #[test]
    fn a_new_package_runs_on_trial_and_is_installed_once_healthy() {
        let (keys, dir) = (Keys::new(), temp("healthy"));
        put(&dir, NEXT, &keys.package(ID, 2));
        let chosen = choose(&dir, &keys.shipped(1), &any_host());
        assert_eq!(chosen_build(&chosen), Some(2));
        let chosen = chosen.unwrap();
        assert!(dir.join(TRYING).exists() && !dir.join(NEXT).exists());
        assert_eq!(
            std::fs::read(chosen.loaded.assets.join("a.txt")).unwrap(),
            b"2"
        );
        let trial = chosen.trial.expect("on trial");
        trial.healthy();
        // A later failure changes nothing.
        trial.failed(&fatal());
        assert!(!dir.join(NEXT).exists() && !dir.join(TRYING).exists());
        assert!(dir.join(CURRENT).exists());
        // Installed: the next launch runs it, off trial.
        let again = choose(&dir, &keys.shipped(1), &any_host()).unwrap();
        assert_eq!(again.loaded.app.build, 2);
        assert!(again.trial.is_none());
        // Accepted: build 1 would now be refused.
        let trust = keys.shipped(1).trust(&dir).unwrap();
        assert_eq!(trust.accepted_build(ID), Some(2));
    }

    /// A compressed download is installed in its raw encoding, so launches
    /// verify it without decompressing; it keeps its identity, its receipt
    /// and its assets directory, which the compressed file shares.
    #[test]
    fn a_compressed_download_is_installed_raw() {
        let (keys, dir) = (Keys::new(), temp("compressed"));
        let compressed = keys.compressed(2);
        let identity = nsh_package::identity(&compressed).unwrap();
        let raw = nsh_package::decompress(&compressed).unwrap();
        assert!(raw.len() > compressed.len());
        put(&dir, NEXT, &compressed);
        let chosen = choose(&dir, &keys.shipped(1), &any_host()).unwrap();
        assert_eq!(chosen.loaded.receipt.sha256, identity);
        assert_eq!(std::fs::read(dir.join(TRYING)).unwrap(), raw);
        assert!(!dir.join(NEXT).exists() && parts(&dir).is_empty());
        let assets = chosen.loaded.assets.clone();
        assert!(
            assets
                .components()
                .any(|c| c.as_os_str() == identity.as_str())
        );
        assert_eq!(std::fs::read(assets.join("a.txt")).unwrap(), b"2");
        chosen.trial.expect("on trial").healthy();
        assert_eq!(std::fs::read(dir.join(CURRENT)).unwrap(), raw);
        let trust = keys.shipped(1).trust(&dir).unwrap();
        assert_eq!(trust.accepted_build(ID), Some(2));
        // The next launch runs it off trial, from the same assets, which
        // the clean-up keeps.
        let again = choose(&dir, &keys.shipped(1), &any_host()).unwrap();
        assert!(again.trial.is_none());
        assert_eq!(again.loaded.receipt, chosen.loaded.receipt);
        assert_eq!(again.loaded.assets, assets);
        assert_eq!(std::fs::read(assets.join("a.txt")).unwrap(), b"2");
        // Its compressed encoding is the same package.
        put(&dir, CURRENT, &compressed);
        let same = choose(&dir, &keys.shipped(1), &any_host()).unwrap();
        assert_eq!(same.loaded.receipt, chosen.loaded.receipt);
        assert_eq!(same.loaded.assets, assets);
        assert_eq!(
            std::fs::read_dir(dir.join(PACKAGES).join(ID))
                .unwrap()
                .count(),
            1
        );
    }

    /// What is installed is the package as it verified, whatever the
    /// download's file holds by then.
    #[test]
    fn the_bytes_verified_are_installed() {
        let (keys, dir) = (Keys::new(), temp("install-verified"));
        let verified = keys.package(ID, 2);
        put(&dir, NEXT, &keys.package(ID, 3));
        install(&verified, &dir.join(NEXT), &dir.join(TRYING)).unwrap();
        assert_eq!(std::fs::read(dir.join(TRYING)).unwrap(), verified);
        assert!(!dir.join(NEXT).exists() && parts(&dir).is_empty());
    }

    /// Part files a crash left behind are removed at the next launch, the
    /// app's and an extension's; the downloader's are left to it.
    #[test]
    fn interrupted_installs_are_cleaned_up() {
        let (keys, dir) = (Keys::new(), temp("stale-parts"));
        put(&dir, CURRENT, &keys.package(ID, 2));
        for name in [
            "trying-1-0.nshpkg.part",
            "current-7-3.nshpkg.part",
            "next-a.nshpkg.part",
        ] {
            put(&dir, name, b"cut short");
        }
        assert_eq!(
            chosen_build(&choose(&dir, &keys.shipped(1), &any_host())),
            Some(2)
        );
        assert_eq!(parts(&dir), ["next-a.nshpkg.part"]);

        let keys = extension_keys(&["com.example.app.*"]);
        let updates = temp("stale-parts-ext");
        let ext = updates.join(EXTENSIONS).join(EXT);
        std::fs::create_dir_all(&ext).unwrap();
        put(&ext, CURRENT, &keys.extension(Ext::default()));
        put(&ext, "current-1-0.nshpkg.part", b"cut short");
        put(&ext, "trying-1-1.nshpkg.part", b"cut short");
        assert!(choose_ext(&keys, &updates).unwrap().is_ok());
        assert!(parts(&ext).is_empty());
    }

    /// A download of the build installed and accepted (its file could not
    /// be removed when it was installed) is not tried again.
    #[test]
    fn a_download_of_the_installed_build_is_dropped() {
        let (keys, dir) = (Keys::new(), temp("same-build"));
        let package = keys.package(ID, 2);
        put(&dir, NEXT, &package);
        choose(&dir, &keys.shipped(1), &any_host())
            .unwrap()
            .trial
            .expect("on trial")
            .healthy();
        put(&dir, NEXT, &package);
        let chosen = choose(&dir, &keys.shipped(1), &any_host()).unwrap();
        assert_eq!(chosen.loaded.app.build, 2);
        assert!(chosen.trial.is_none());
        assert!(!dir.join(NEXT).exists() && dir.join(CURRENT).exists());
    }

    #[test]
    fn a_package_that_crashed_is_rolled_back_to_the_installed_one() {
        let (keys, dir) = (Keys::new(), temp("crash"));
        put(&dir, CURRENT, &keys.package(ID, 2));
        put(&dir, NEXT, &keys.package(ID, 3));
        assert_eq!(
            chosen_build(&choose(&dir, &keys.shipped(1), &any_host())),
            Some(3)
        );
        // The process died before the trial ended: it is still on trial.
        let rolled_back = choose(&dir, &keys.shipped(1), &any_host());
        assert_eq!(chosen_build(&rolled_back), Some(2));
        assert!(!dir.join(NEXT).exists() && !dir.join(TRYING).exists());
        // Only the running package's assets are kept.
        let kept: Vec<_> = std::fs::read_dir(dir.join(PACKAGES).join(ID))
            .unwrap()
            .collect();
        assert_eq!(kept.len(), 1);
    }

    /// The engine refusing a package for its requirements fails its trial
    /// (`script.rs`): the package is deleted and the next launch runs the
    /// installed one, even on a build that meets it, so no launch retries it.
    #[test]
    fn a_package_the_engine_finds_unmet_fails_its_trial() {
        let (keys, dir) = (Keys::new(), temp("unmet"));
        put(&dir, CURRENT, &keys.package(ID, 2));
        put(
            &dir,
            NEXT,
            &keys.package_needing(ID, 3, &[("acme-ui", "0.3.0")]),
        );
        let chosen = choose(&dir, &keys.shipped(1), &acme_host()).unwrap();
        assert_eq!(chosen.loaded.app.build, 3);
        chosen.trial.unwrap().failed(&fatal());
        assert!(!dir.join(NEXT).exists() && !dir.join(TRYING).exists());
        assert_eq!(
            chosen_build(&choose(&dir, &keys.shipped(1), &acme_host())),
            Some(2)
        );
    }

    #[test]
    fn a_fatal_error_deletes_the_package() {
        let (keys, dir) = (Keys::new(), temp("fatal"));
        put(&dir, NEXT, &keys.package(ID, 2));
        let chosen = choose(&dir, &keys.shipped(1), &any_host()).unwrap();
        let trial = chosen.trial.unwrap();
        trial.failed(&fatal());
        trial.healthy();
        assert!(!dir.join(NEXT).exists() && !dir.join(TRYING).exists());
        assert!(!dir.join(CURRENT).exists());
        assert!(choose(&dir, &keys.shipped(1), &any_host()).is_none());
    }

    #[test]
    fn tampered_foreign_and_old_packages_are_deleted() {
        let keys = Keys::new();
        let mut tampered = keys.package(ID, 2);
        let at = tampered.len() / 2;
        tampered[at] ^= 1;
        let untrusted = Keys::new().package(ID, 2);
        for (name, bytes) in [
            ("tampered", tampered),
            ("untrusted", untrusted),
            ("foreign", keys.package("com.example.other", 2)),
            ("old", keys.package(ID, 1)),
        ] {
            let dir = temp(name);
            put(&dir, NEXT, &bytes);
            assert!(
                choose(&dir, &keys.shipped(1), &any_host()).is_none(),
                "{name}"
            );
            assert!(!dir.join(NEXT).exists(), "{name}");
        }
    }

    #[test]
    fn a_newer_app_replaces_the_installed_package() {
        let (keys, dir) = (Keys::new(), temp("newer-app"));
        put(&dir, CURRENT, &keys.package(ID, 2));
        assert_eq!(
            chosen_build(&choose(&dir, &keys.shipped(1), &any_host())),
            Some(2)
        );
        // The app was updated to build 2 (or later): it runs its own.
        assert!(choose(&dir, &keys.shipped(2), &any_host()).is_none());
        assert!(!dir.join(CURRENT).exists());
    }

    #[test]
    fn an_older_download_than_the_installed_package_is_refused() {
        let (keys, dir) = (Keys::new(), temp("older"));
        put(&dir, NEXT, &keys.package(ID, 3));
        choose(&dir, &keys.shipped(1), &any_host())
            .unwrap()
            .trial
            .unwrap()
            .healthy();
        put(&dir, NEXT, &keys.package(ID, 2));
        assert_eq!(
            chosen_build(&choose(&dir, &keys.shipped(1), &any_host())),
            Some(3)
        );
        assert!(!dir.join(NEXT).exists());
    }

    #[test]
    fn a_download_during_a_trial_waits_for_the_next_launch() {
        let (keys, dir) = (Keys::new(), temp("during"));
        put(&dir, NEXT, &keys.package(ID, 2));
        let trial = choose(&dir, &keys.shipped(1), &any_host())
            .unwrap()
            .trial
            .unwrap();
        put(&dir, NEXT, &keys.package(ID, 3));
        trial.healthy();
        let trust = keys.shipped(1).trust(&dir).unwrap();
        assert_eq!(trust.accepted_build(ID), Some(2));
        let next = choose(&dir, &keys.shipped(1), &any_host()).unwrap();
        assert_eq!(next.loaded.app.build, 3);
        assert!(next.trial.is_some());
    }

    #[test]
    fn downloads_are_verified_without_being_accepted() {
        let (keys, dir) = (Keys::new(), temp("download"));
        let roots = [keys.root.public().to_base64()];
        let file = dir.join("next.nshpkg.part");
        put(&dir, "next.nshpkg.part", &keys.package(ID, 3));
        let app = verify_download(&file, &dir, ID, &roots, 2, &any_host()).unwrap();
        assert_eq!(app.build, 3);
        assert!(verify_download(&file, &dir, ID, &roots, 3, &any_host()).is_err());
        assert!(verify_download(&file, &dir, "com.example.other", &roots, 2, &any_host()).is_err());
        let other = [Keys::new().root.public().to_base64()];
        assert!(verify_download(&file, &dir, ID, &other, 2, &any_host()).is_err());
        assert!(verify_download(&file, &dir, ID, &[], 2, &any_host()).is_err());
        let trust = keys.shipped(1).trust(&dir).unwrap();
        assert_eq!(trust.accepted_build(ID), None);
    }

    #[test]
    fn packages_run_as_the_shipped_app() {
        let (keys, dir) = (Keys::new(), temp("launch"));
        let resources = dir.join("nsh");
        std::fs::create_dir_all(resources.join("assets")).unwrap();
        let config = serde_json::json!({
            "id": ID, "version": "1.0.0", "github": "o/r", "build": 1,
            "packages": { "roots": [keys.root.public().to_base64()] },
        });
        std::fs::write(
            resources.join("assets/nsh-updater.json"),
            config.to_string(),
        )
        .unwrap();
        let data = dir.join("data");
        let updates = updates_dir(&data, ID);
        std::fs::create_dir_all(&updates).unwrap();
        put(&updates, NEXT, &keys.package(ID, 2));
        let declared =
            crate::parse_capabilities(r#"{"network":{"hosts":["api.example.com"]}}"#).unwrap();
        let shipped = Bundle::source("1".into())
            .with_app_id(Some(ID))
            .with_links(nsh_core::url_scheme::AppLinks::from_json(
                &serde_json::json!({
                    "schemes": ["example"],
                    "links": [{ "host": "example.com", "paths": ["/orders/*"] }]
                }),
            ))
            .with_main_window(Some(r#"{"defaultSize":{"width":900,"height":640}}"#))
            .with_policy(crate::Policy {
                declared: Some(declared),
                ..Default::default()
            });

        assert!(shipped.main_window.is_some());
        let launched = launch(shipped.clone(), &resources, Some(&data), &any_host());
        assert_eq!(launched.package.as_ref().map(|a| a.build), Some(2));
        let bundle = &launched.bundle;
        assert_eq!(bundle.links, shipped.links);
        assert_eq!(bundle.links.web().len(), 1);
        assert_eq!(bundle.main_window, shipped.main_window);
        assert!(bundle.updater_config.is_some() && bundle.trial.is_some());
        // The package declares the clipboard; the app did not.
        assert!(!bundle.policy.access().allows_clipboard());
        assert!(launched.assets.join("a.txt").exists());
        // What the package does not have is the installed app's.
        assert_eq!(
            launched.asset_dirs(),
            [launched.assets.clone(), resources.join("assets")]
        );
        // It runs the installed app's programs, not its own.
        assert_eq!(
            bundle.system_paths.installed_assets,
            Some(resources.join("assets"))
        );
        // A host that narrows what the app may do decides on them too.
        let mut narrowed = shipped.clone();
        narrowed.policy.granted = narrowed.policy.declared.clone();
        let narrowed = launch(narrowed, &resources, None, &any_host());
        assert!(narrowed.bundle.system_paths.installed_assets.is_none());

        // Without a data directory, or roots, the shipped bundle runs.
        let plain = launch(shipped.clone(), &resources, None, &any_host());
        assert!(plain.package.is_none() && plain.bundle.updater_config.is_some());
        assert_eq!(plain.assets, resources.join("assets"));
        assert_eq!(plain.asset_dirs(), [resources.join("assets")]);
        let elsewhere = dir.join("other");
        let shipped_only = launch(shipped, &elsewhere, Some(&data), &any_host());
        assert!(shipped_only.package.is_none() && shipped_only.bundle.updater_config.is_none());
    }

    const EXT: &str = "com.example.app.tools";

    /// Keys whose release key may sign the app's extensions.
    fn extension_keys(apps: &[&str]) -> Keys {
        let root = SecretKey::generate().unwrap();
        let release = SecretKey::generate().unwrap();
        let apps: Vec<String> = apps.iter().map(|a| (*a).to_owned()).collect();
        let cert = certify(&root, &release.public(), &apps, 0, u64::MAX);
        Keys {
            root,
            release,
            cert,
        }
    }

    struct Ext<'a> {
        id: &'a str,
        build: u64,
        host: &'a str,
        api: (u32, u32),
        capabilities: Option<serde_json::Value>,
        /// The Rust nshm it needs (crate, lowest version).
        needs: &'a [(&'a str, &'a str)],
        /// In format 2, compressed (with an asset that compresses).
        compressed: bool,
    }

    impl Default for Ext<'_> {
        fn default() -> Self {
            Ext {
                id: EXT,
                build: 2,
                host: ID,
                api: (1, 2),
                capabilities: None,
                needs: &[],
                compressed: false,
            }
        }
    }

    impl Keys {
        fn extension(&self, ext: Ext<'_>) -> Vec<u8> {
            let mut contents = Contents::new(
                nsh_package::App {
                    id: ext.id.into(),
                    name: "Tools".into(),
                    version: format!("0.1.{}", ext.build),
                    build: ext.build,
                },
                format!("export default () => {};", ext.build),
            )
            .asset("a.txt", ext.build.to_string().into_bytes())
            .extension(nsh_package::Extension::new(
                ext.host,
                ApiVersion::new(ext.api.0, ext.api.1),
            ));
            if let Some(capabilities) = ext.capabilities {
                contents = contents.capabilities(capabilities);
            }
            contents = requiring(contents, ext.needs);
            if ext.compressed {
                let contents = contents.asset("text.txt", b"compresses ".repeat(512));
                return nsh_package::build_format_2(&contents, &self.release, &self.cert).unwrap();
            }
            build(&contents, &self.release, &self.cert).unwrap()
        }

        fn host(&self, api: (u32, u32), declared: Option<&str>) -> Host {
            Host {
                app_id: ID.into(),
                api: ApiVersion::new(api.0, api.1),
                roots: vec![self.root.public()],
                policy: Policy {
                    declared: declared.map(|json| crate::parse_capabilities(json).unwrap()),
                    ..Policy::default()
                },
                profile: any_host(),
            }
        }
    }

    #[test]
    fn an_extension_needing_more_than_the_app_offers_is_listed_not_run() {
        let keys = extension_keys(&["com.example.app.*"]);
        let mut host = keys.host((1, 4), None);
        let dir = temp("ext-unmet");
        let trust = host.trust(&dir).unwrap();
        let needing = keys.extension(Ext {
            needs: &[("acme-ui", "0.3.0")],
            ..Ext::default()
        });
        let Err(Refused::Incompatible(unloaded)) =
            verify_extension(&trust, &needing, Some(EXT), &host)
        else {
            panic!("an extension this build cannot run is incompatible, not invalid");
        };
        assert!(
            unloaded.reason.contains("`acme-ui` 0.3.0"),
            "{}",
            unloaded.reason
        );
        assert_eq!((unloaded.id.as_str(), unloaded.build), (EXT, 2));
        host.profile = acme_host();
        assert!(verify_extension(&trust, &needing, Some(EXT), &host).is_ok());
    }

    #[test]
    fn extensions_are_refused_unless_made_for_this_app() {
        let keys = extension_keys(&["com.example.app.*"]);
        let host = keys.host((1, 4), Some(r#"{"network":{"hosts":["api.example.com"]}}"#));
        let dir = temp("ext-refusals");
        let trust = host.trust(&dir).unwrap();
        let verify = |bytes: &[u8]| verify_extension(&trust, bytes, Some(EXT), &host);
        assert!(verify(&keys.extension(Ext::default())).is_ok());
        assert!(
            verify(&keys.extension(Ext {
                capabilities: Some(
                    serde_json::json!({ "network": { "hosts": ["api.example.com"] } })
                ),
                ..Ext::default()
            }))
            .is_ok()
        );
        let invalid = |bytes: Vec<u8>, what: &str| {
            let refused = verify(&bytes).unwrap_err();
            assert!(matches!(refused, Refused::Invalid(_)), "{what}: {refused}");
        };
        let incompatible = |bytes: Vec<u8>, what: &str| {
            let refused = verify(&bytes).unwrap_err();
            let Refused::Incompatible(unloaded) = refused else {
                panic!("{what}: {refused}");
            };
            assert_eq!((unloaded.id.as_str(), unloaded.build), (EXT, 2), "{what}");
        };
        invalid(
            keys.extension(Ext {
                host: "com.example.other",
                ..Ext::default()
            }),
            "another host",
        );
        // Signed by a root the app trusts for its packages, not extensions.
        invalid(
            extension_keys(&["*"]).extension(Ext::default()),
            "another root",
        );
        // A certificate that does not cover the extension's id cannot sign
        // it (`build`), and devices refuse one that did: the trust store's
        // own check (`nsh-package`'s tests).
        // The app's own id, or an app's package.
        let any = extension_keys(&["*"]);
        let host_any = Host {
            roots: vec![any.root.public()],
            ..host.clone()
        };
        let trust_any = host_any.trust(&dir).unwrap();
        let own = any.extension(Ext {
            id: ID,
            ..Ext::default()
        });
        assert!(matches!(
            verify_extension(&trust_any, &own, None, &host_any),
            Err(Refused::Invalid(_))
        ));
        let app = any.package(EXT, 2);
        assert!(matches!(
            verify_extension(&trust_any, &app, None, &host_any),
            Err(Refused::Invalid(_))
        ));
        // Installed under another id.
        assert!(matches!(
            verify_extension(&trust, &keys.extension(Ext::default()), Some("x"), &host),
            Err(Refused::Invalid(_))
        ));
        incompatible(
            keys.extension(Ext {
                api: (1, 5),
                ..Ext::default()
            }),
            "a newer minor",
        );
        incompatible(
            keys.extension(Ext {
                api: (2, 0),
                ..Ext::default()
            }),
            "another major",
        );
        incompatible(
            keys.extension(Ext {
                capabilities: Some(serde_json::json!({ "clipboard": true })),
                ..Ext::default()
            }),
            "a capability the app does not have",
        );
        // An app's grant caps it too.
        let granted = Host {
            policy: Policy {
                granted: Some(crate::parse_capabilities(r#"{"clipboard":false}"#).unwrap()),
                ..Policy::default()
            },
            ..host.clone()
        };
        let reaching = keys.extension(Ext {
            capabilities: Some(serde_json::json!({ "network": { "hosts": ["api.example.com"] } })),
            ..Ext::default()
        });
        assert!(matches!(
            verify_extension(&trust, &reaching, Some(EXT), &granted),
            Err(Refused::Incompatible(_))
        ));
        // An older build than one accepted.
        let mut store = host.trust(&dir).unwrap();
        let newer = keys.extension(Ext {
            build: 3,
            ..Ext::default()
        });
        store
            .accept(&store.verify(&newer, crate::BYTECODE_VERSION).unwrap())
            .unwrap();
        assert!(matches!(
            verify_extension(&host.trust(&dir).unwrap(), &keys.extension(Ext::default()), Some(EXT), &host),
            Err(Refused::Invalid(m)) if m.contains("older")
        ));
    }

    #[test]
    fn extensions_are_not_app_packages() {
        let keys = extension_keys(&["*"]);
        let dir = temp("ext-as-app");
        let roots = [keys.root.public().to_base64()];
        put(
            &dir,
            "x.nshpkg",
            &keys.extension(Ext {
                id: ID,
                ..Ext::default()
            }),
        );
        let err =
            verify_download(&dir.join("x.nshpkg"), &dir, ID, &roots, 1, &any_host()).unwrap_err();
        assert!(err.contains("extension"), "{err}");
        let trust = Shipped {
            app_id: ID.into(),
            build: 1,
            roots: vec![keys.root.public()],
        };
        let err = open(
            &trust.trust(&dir).unwrap(),
            &dir.join("x.nshpkg"),
            &dir.join(PACKAGES),
            &trust,
            &any_host(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("extension"), "{err}");
    }

    fn choose_ext(
        keys: &Keys,
        updates: &Path,
    ) -> Option<Result<LaunchedExtension, UnloadedExtension>> {
        let host = keys.host((1, 4), None);
        let trust = host.trust(updates).unwrap();
        let dir = updates.join(EXTENSIONS).join(EXT);
        choose_extension(&dir, EXT, updates, &trust, &host)
    }

    #[test]
    fn an_extension_runs_on_trial_and_rolls_back_on_its_own() {
        let keys = extension_keys(&["com.example.app.*"]);
        let updates = temp("ext-trial");
        let dir = updates.join(EXTENSIONS).join(EXT);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(choose_ext(&keys, &updates).is_none());

        put(&dir, NEXT, &keys.extension(Ext::default()));
        let launched = choose_ext(&keys, &updates).unwrap().unwrap();
        assert_eq!((launched.id.as_str(), launched.build), (EXT, 2));
        assert_eq!(launched.api, ApiVersion::new(1, 2));
        assert!(matches!(&launched.code, BundleCode::Source(s) if s.contains("export default")));
        let assets = launched.assets.clone().unwrap();
        assert_eq!(
            std::fs::read(assets.join("ext").join(EXT).join("a.txt")).unwrap(),
            b"2"
        );
        assert!(dir.join(TRYING).exists() && !dir.join(NEXT).exists());
        launched.trial.unwrap().healthy();
        assert!(dir.join(CURRENT).exists() && !dir.join(TRYING).exists());
        // Its floor is its own id's; the app's is untouched.
        let trust = keys.host((1, 4), None).trust(&updates).unwrap();
        assert_eq!(trust.accepted_build(EXT), Some(2));
        assert_eq!(trust.accepted_build(ID), None);

        // A newer build that crashes: the next launch goes back.
        put(
            &dir,
            NEXT,
            &keys.extension(Ext {
                build: 3,
                ..Ext::default()
            }),
        );
        let trying = choose_ext(&keys, &updates).unwrap().unwrap();
        assert_eq!(trying.build, 3);
        assert!(trying.trial.is_some());
        let back = choose_ext(&keys, &updates).unwrap().unwrap();
        assert_eq!(back.build, 2);
        assert!(back.trial.is_none() && !dir.join(TRYING).exists());
        // Only the running build's assets are kept.
        assert_eq!(std::fs::read_dir(dir.join(ASSETS)).unwrap().count(), 1);

        // One that fails (its activation threw) is deleted.
        put(
            &dir,
            NEXT,
            &keys.extension(Ext {
                build: 4,
                ..Ext::default()
            }),
        );
        let failing = choose_ext(&keys, &updates).unwrap().unwrap();
        failing.trial.unwrap().failed(&fatal());
        assert!(!dir.join(TRYING).exists() && dir.join(CURRENT).exists());
        assert_eq!(choose_ext(&keys, &updates).unwrap().unwrap().build, 2);

        // A download no newer than the installed build is deleted.
        put(&dir, NEXT, &keys.extension(Ext::default()));
        assert!(
            choose_ext(&keys, &updates)
                .unwrap()
                .unwrap()
                .trial
                .is_none()
        );
        assert!(!dir.join(NEXT).exists());
    }

    /// Extensions, downloaded or shipped, are installed in their raw
    /// encoding too, with the identity and assets of the compressed file.
    #[test]
    fn compressed_extensions_are_installed_raw() {
        let keys = extension_keys(&["com.example.app.*"]);
        let updates = temp("ext-compressed");
        let dir = updates.join(EXTENSIONS).join(EXT);
        std::fs::create_dir_all(&dir).unwrap();
        let compressed = keys.extension(Ext {
            compressed: true,
            ..Ext::default()
        });
        let identity = nsh_package::identity(&compressed).unwrap();
        let raw = nsh_package::decompress(&compressed).unwrap();
        assert!(raw.len() > compressed.len());
        put(&dir, NEXT, &compressed);
        let launched = choose_ext(&keys, &updates).unwrap().unwrap();
        assert_eq!(std::fs::read(dir.join(TRYING)).unwrap(), raw);
        let assets = launched.assets.clone().unwrap();
        assert!(
            assets
                .components()
                .any(|c| c.as_os_str() == identity.as_str())
        );
        launched.trial.unwrap().healthy();
        assert_eq!(std::fs::read(dir.join(CURRENT)).unwrap(), raw);
        let again = choose_ext(&keys, &updates).unwrap().unwrap();
        assert_eq!(again.assets.as_deref(), Some(assets.as_path()));
        assert_eq!(std::fs::read_dir(dir.join(ASSETS)).unwrap().count(), 1);

        // Shipped with the app, compressed: installed raw.
        let shipped = temp("ext-compressed-shipped");
        let newer = keys.extension(Ext {
            build: 3,
            compressed: true,
            ..Ext::default()
        });
        put(&shipped, "tools.nshpkg", &newer);
        let host = keys.host((1, 4), None);
        let trust = host.trust(&updates).unwrap();
        install_shipped(&updates.join(EXTENSIONS), &shipped, &trust, &host);
        assert_eq!(
            std::fs::read(dir.join(CURRENT)).unwrap(),
            nsh_package::decompress(&newer).unwrap()
        );
        assert_eq!(choose_ext(&keys, &updates).unwrap().unwrap().build, 3);
    }

    #[test]
    fn an_incompatible_extension_stays_installed_but_does_not_run() {
        let keys = extension_keys(&["com.example.app.*"]);
        let updates = temp("ext-incompatible");
        let dir = updates.join(EXTENSIONS).join(EXT);
        std::fs::create_dir_all(&dir).unwrap();
        put(
            &dir,
            CURRENT,
            &keys.extension(Ext {
                api: (2, 0),
                ..Ext::default()
            }),
        );
        let unloaded = choose_ext(&keys, &updates).unwrap().unwrap_err();
        assert_eq!(unloaded.api, ApiVersion::new(2, 0));
        assert!(unloaded.reason.contains("API"), "{}", unloaded.reason);
        assert!(dir.join(CURRENT).exists());
        // A tampered one is deleted.
        let mut tampered = keys.extension(Ext::default());
        let at = tampered.len() / 2;
        tampered[at] ^= 1;
        put(&dir, CURRENT, &tampered);
        assert!(choose_ext(&keys, &updates).is_none());
        assert!(!dir.join(CURRENT).exists());
    }

    #[test]
    fn a_downloaded_extension_is_verified_as_a_launch_will() {
        let keys = Keys::new();
        let ext_keys = extension_keys(&["com.example.app.*"]);
        let dir = temp("ext-download");
        let config = serde_json::json!({
            "id": ID, "version": "1.0.0", "github": "o/r",
            "extensions": { "api": "1.4", "roots": [ext_keys.root.public().to_base64()] },
        })
        .to_string();
        let roots = [ext_keys.root.public().to_base64()];
        let verify = |bytes: &[u8], newer_than| {
            let file = dir.join("download.nshpkg");
            std::fs::write(&file, bytes).unwrap();
            verify_extension_download(
                &file,
                &dir,
                EXT,
                config.as_bytes(),
                &Policy::default(),
                &roots,
                newer_than,
                &any_host(),
            )
        };
        let tools = ext_keys.extension(Ext::default());
        assert_eq!(verify(&tools, 1).unwrap().build, 2);
        // Not newer than the installed build, another extension, another
        // API major, an app's package, a key the extension roots do not
        // certify.
        assert!(verify(&tools, 2).is_err());
        let other = ext_keys.extension(Ext {
            id: "com.example.app.more",
            ..Ext::default()
        });
        assert!(verify(&other, 1).is_err());
        let newer_api = ext_keys.extension(Ext {
            api: (2, 0),
            ..Ext::default()
        });
        assert!(verify(&newer_api, 1).is_err());
        assert!(verify(&keys.package(ID, 5), 1).is_err());
        let foreign = extension_keys(&["com.example.app.*"]).extension(Ext::default());
        assert!(verify(&foreign, 1).is_err());
        // Nothing was accepted: the same build verifies again.
        assert!(verify(&tools, 1).is_ok());
    }

    #[test]
    fn apps_run_the_extensions_they_ship_and_install() {
        let keys = Keys::new();
        let ext_keys = extension_keys(&["com.example.app.*"]);
        let dir = temp("ext-launch");
        let resources = dir.join("nsh");
        std::fs::create_dir_all(resources.join("assets")).unwrap();
        std::fs::create_dir_all(resources.join("assets").join(EXTENSIONS)).unwrap();
        let config = serde_json::json!({
            "id": ID, "version": "1.0.0", "github": "o/r", "build": 1,
            "packages": { "roots": [keys.root.public().to_base64()] },
            "extensions": { "api": "1.4", "roots": [ext_keys.root.public().to_base64()] },
        });
        std::fs::write(
            resources.join("assets/nsh-updater.json"),
            config.to_string(),
        )
        .unwrap();
        put(
            &resources.join("assets").join(EXTENSIONS),
            "tools.nshpkg",
            &ext_keys.extension(Ext::default()),
        );
        let other = "com.example.app.more";
        let data = dir.join("data");
        let updates = updates_dir(&data, ID);
        let other_dir = updates.join(EXTENSIONS).join(other);
        std::fs::create_dir_all(&other_dir).unwrap();
        put(
            &other_dir,
            NEXT,
            &ext_keys.extension(Ext {
                id: other,
                ..Ext::default()
            }),
        );
        put(&updates, NEXT, &keys.package(ID, 2));
        let shipped = Bundle::source("1".into()).with_app_id(Some(ID));

        let launched = launch(shipped.clone(), &resources, Some(&data), &any_host());
        assert_eq!(launched.package.as_ref().map(|a| a.build), Some(2));
        let ids: Vec<_> = launched
            .extensions()
            .iter()
            .map(|e| e.id.as_str())
            .collect();
        assert_eq!(ids, [other, EXT]);
        // The shipped one is installed, off trial; the downloaded one tries.
        assert!(updates.join(EXTENSIONS).join(EXT).join(CURRENT).exists());
        assert!(launched.extensions()[1].trial.is_none());
        assert!(launched.extensions()[0].trial.is_some());
        assert_eq!(launched.asset_dirs().len(), 4);
        // Healthy together: the app's package and the extension.
        launched.bundle.trial.as_ref().unwrap().healthy();
        assert!(updates.join(CURRENT).exists() && other_dir.join(CURRENT).exists());

        // Shipped again (an app relaunched, or one with an older copy):
        // the installed one stays.
        let again = launch(shipped.clone(), &resources, Some(&data), &any_host());
        assert_eq!(again.extensions().len(), 2);
        assert!(again.bundle.trial.is_none());
        // Without a data directory, none run.
        assert!(
            launch(shipped, &resources, None, &any_host())
                .extensions()
                .is_empty()
        );
    }

    /// The build `trust` in `updates` accepted for `id`.
    fn accepted(updates: &Path, id: &str) -> Option<u64> {
        TrustStore::open(updates.join(TRUST))
            .unwrap()
            .accepted_build(id)
    }

    /// Makes saving the trust store in `updates` fail, as a full disk does:
    /// a directory is where its file is written.
    fn block_trust(updates: &Path) -> PathBuf {
        let blocked = updates.join(TRUST).join("nsh-trust.json.tmp");
        std::fs::create_dir_all(&blocked).unwrap();
        blocked
    }

    #[test]
    fn a_healthy_package_outlives_a_launch_that_could_not_record_it() {
        let (keys, dir) = (Keys::new(), temp("unrecorded"));
        put(&dir, NEXT, &keys.package(ID, 2));
        let first = choose(&dir, &keys.shipped(1), &any_host()).unwrap();
        first.trial.unwrap().healthy();
        put(&dir, NEXT, &keys.package(ID, 3));
        let chosen = choose(&dir, &keys.shipped(1), &any_host()).unwrap();
        let blocked = block_trust(&dir);
        // What a process killed right after the package was installed leaves,
        // too.
        chosen.trial.unwrap().healthy();
        assert!(dir.join(CURRENT).exists() && !dir.join(TRYING).exists());
        assert_eq!(accepted(&dir, ID), Some(2));
        // It runs, off trial, for as long as the record cannot be written.
        let again = choose(&dir, &keys.shipped(1), &any_host()).unwrap();
        assert_eq!((again.loaded.app.build, again.trial.is_none()), (3, true));
        assert_eq!(accepted(&dir, ID), Some(2));
        // Nor does an older download replace it meanwhile.
        put(&dir, NEXT, &keys.package(ID, 2));
        let again = choose(&dir, &keys.shipped(1), &any_host());
        assert_eq!(chosen_build(&again), Some(3));
        assert!(!dir.join(NEXT).exists());
        // Then the launch records it: older builds are refused again.
        std::fs::remove_dir(blocked).unwrap();
        choose(&dir, &keys.shipped(1), &any_host()).unwrap();
        assert_eq!(accepted(&dir, ID), Some(3));
    }

    #[test]
    fn a_package_that_cannot_be_installed_leaves_the_one_before() {
        let (keys, dir) = (Keys::new(), temp("uninstallable"));
        put(&dir, NEXT, &keys.package(ID, 2));
        let first = choose(&dir, &keys.shipped(1), &any_host()).unwrap();
        first.trial.unwrap().healthy();
        put(&dir, NEXT, &keys.package(ID, 3));
        let chosen = choose(&dir, &keys.shipped(1), &any_host()).unwrap();
        // The renaming fails: a directory is where the package goes.
        std::fs::rename(dir.join(CURRENT), dir.join("aside")).unwrap();
        std::fs::create_dir_all(dir.join(CURRENT).join("x")).unwrap();
        chosen.trial.unwrap().healthy();
        assert_eq!(accepted(&dir, ID), Some(2));
        std::fs::remove_dir_all(dir.join(CURRENT)).unwrap();
        std::fs::rename(dir.join("aside"), dir.join(CURRENT)).unwrap();
        let back = choose(&dir, &keys.shipped(1), &any_host());
        assert_eq!(chosen_build(&back), Some(2));
    }

    #[test]
    fn a_damaged_trust_state_keeps_the_installed_package_and_its_floor() {
        let (keys, dir) = (Keys::new(), temp("damaged-trust"));
        put(&dir, NEXT, &keys.package(ID, 3));
        let chosen = choose(&dir, &keys.shipped(1), &any_host()).unwrap();
        chosen.trial.unwrap().healthy();
        put(&dir.join(TRUST), "nsh-trust.json", b"{\"bui");
        put(&dir, NEXT, &keys.package(ID, 2));
        let chosen = choose(&dir, &keys.shipped(1), &any_host());
        assert_eq!(chosen_build(&chosen), Some(3));
        assert!(!dir.join(NEXT).exists(), "an older build is refused");
        // Both copies damaged: no package runs, and none is deleted.
        put(&dir.join(TRUST), "nsh-trust.json.bak", b"");
        assert!(choose(&dir, &keys.shipped(1), &any_host()).is_none());
        assert!(dir.join(CURRENT).exists());
    }

    #[test]
    fn packages_whose_assets_cannot_be_written_are_tried_again() {
        let (keys, dir) = (Keys::new(), temp("no-room"));
        put(&dir, CURRENT, &keys.package(ID, 2));
        put(&dir, NEXT, &keys.package(ID, 3));
        // A file is where the assets go: they cannot be written.
        put(&dir, PACKAGES, b"");
        assert!(choose(&dir, &keys.shipped(1), &any_host()).is_none());
        assert!(dir.join(CURRENT).exists() && dir.join(NEXT).exists());
        assert!(!dir.join(TRYING).exists());
        remove(&dir.join(PACKAGES));
        // Some are written and one is not: a directory is where it goes.
        let trust = keys.shipped(1).trust(&dir).unwrap();
        let bytes = std::fs::read(dir.join(NEXT)).unwrap();
        let package = trust.verify(&bytes, crate::BYTECODE_VERSION).unwrap();
        let next = dir.join(PACKAGES).join(ID).join(&package.sha256);
        std::fs::create_dir_all(next.join("assets/a.txt/x")).unwrap();
        let chosen = choose(&dir, &keys.shipped(1), &any_host());
        // The installed one runs, and what was written is gone.
        assert_eq!(chosen_build(&chosen), Some(2));
        assert!(dir.join(NEXT).exists() && !next.exists());
        let chosen = choose(&dir, &keys.shipped(1), &any_host()).unwrap();
        assert_eq!((chosen.loaded.app.build, chosen.trial.is_some()), (3, true));
    }

    #[test]
    fn a_failed_unpacking_deletes_nothing_others_may_be_writing() {
        let (keys, dir) = (Keys::new(), temp("unpacking"));
        let trust = keys.shipped(1).trust(&dir).unwrap();
        let bytes = keys.package(ID, 2);
        let package = trust.verify(&bytes, crate::BYTECODE_VERSION).unwrap();
        let unpacked = dir.join(ID).join(&package.sha256);
        // An asset another process wrote, and one that cannot be written.
        std::fs::create_dir_all(unpacked.join("assets/a.txt/x")).unwrap();
        put(&unpacked, "assets/b.txt", b"b");
        assert!(crate::verify_package(&trust, &bytes, &dir, &any_host()).is_err());
        assert!(unpacked.join("assets/b.txt").exists());
        assert!(!unpacked.join(crate::COMPLETE).exists());
    }

    #[test]
    fn assets_are_unmarked_before_they_are_deleted() {
        let dir = temp("unmarked");
        put(&dir, "a.txt", b"a");
        // The mark cannot be removed: nor are the assets.
        std::fs::create_dir_all(dir.join(crate::COMPLETE)).unwrap();
        remove_unpacked(&dir);
        assert!(dir.join("a.txt").exists());
        std::fs::remove_dir(dir.join(crate::COMPLETE)).unwrap();
        put(&dir, crate::COMPLETE, b"");
        remove_unpacked(&dir);
        assert!(!dir.exists());
    }

    #[test]
    fn a_package_revoked_during_its_trial_leaves_the_one_before() {
        let (keys, dir) = (Keys::new(), temp("revoked-trial"));
        put(&dir, NEXT, &keys.package(ID, 2));
        let first = choose(&dir, &keys.shipped(1), &any_host()).unwrap();
        first.trial.unwrap().healthy();
        put(&dir, NEXT, &keys.package(ID, 3));
        let chosen = choose(&dir, &keys.shipped(1), &any_host()).unwrap();
        let revoked = chosen.loaded.receipt.sha256.clone();
        let list = nsh_package::revoke(&keys.root, 1, &[], &[revoked]);
        let mut trust = keys.shipped(1).trust(&dir).unwrap();
        trust.update_revocations(list).unwrap();
        chosen.trial.unwrap().healthy();
        let back = choose(&dir, &keys.shipped(1), &any_host());
        assert_eq!(chosen_build(&back), Some(2));
        assert_eq!(accepted(&dir, ID), Some(2));
    }

    #[test]
    fn a_healthy_extension_outlives_a_launch_that_could_not_record_it() {
        let keys = extension_keys(&["com.example.app.*"]);
        let updates = temp("ext-unrecorded");
        let dir = updates.join(EXTENSIONS).join(EXT);
        std::fs::create_dir_all(&dir).unwrap();
        put(&dir, NEXT, &keys.extension(Ext::default()));
        let launched = choose_ext(&keys, &updates).unwrap().unwrap();
        let blocked = block_trust(&updates);
        launched.trial.unwrap().healthy();
        assert!(dir.join(CURRENT).exists() && !dir.join(TRYING).exists());
        assert_eq!(accepted(&updates, EXT), None);
        std::fs::remove_dir(blocked).unwrap();
        let again = choose_ext(&keys, &updates).unwrap().unwrap();
        assert_eq!((again.build, again.trial.is_none()), (2, true));
        assert_eq!(accepted(&updates, EXT), Some(2));
    }

    #[test]
    fn extensions_whose_assets_cannot_be_written_are_tried_again() {
        let keys = extension_keys(&["com.example.app.*"]);
        let updates = temp("ext-no-room");
        let dir = updates.join(EXTENSIONS).join(EXT);
        std::fs::create_dir_all(&dir).unwrap();
        let newer = Ext {
            build: 3,
            ..Ext::default()
        };
        put(&dir, CURRENT, &keys.extension(Ext::default()));
        put(&dir, NEXT, &keys.extension(newer));
        put(&dir, ASSETS, b"");
        assert!(choose_ext(&keys, &updates).is_none());
        assert!(dir.join(CURRENT).exists() && dir.join(NEXT).exists());
        remove(&dir.join(ASSETS));
        let launched = choose_ext(&keys, &updates).unwrap().unwrap();
        assert_eq!((launched.build, launched.trial.is_some()), (3, true));

        // One whose assets no launch can write is deleted.
        let contents = Contents::new(
            nsh_package::App {
                id: EXT.into(),
                name: "Tools".into(),
                version: "0.1.4".into(),
                build: 4,
            },
            "export default () => 1;",
        )
        .asset("Icon.png", b"a".to_vec())
        .asset("icon.png", b"b".to_vec())
        .extension(nsh_package::Extension::new(ID, ApiVersion::new(1, 2)));
        let colliding = build(&contents, &keys.release, &keys.cert).unwrap();
        launched.trial.unwrap().healthy();
        put(&dir, NEXT, &colliding);
        let launched = choose_ext(&keys, &updates).unwrap().unwrap();
        assert_eq!((launched.build, launched.trial.is_none()), (3, true));
        assert!(!dir.join(NEXT).exists());
    }

    /// Set for the processes [`Run`] starts: the test's directory.
    const RUN_IN: &str = "NSH_TEST_UPDATES_RUN";

    /// The app launched in a process of its own, running until dropped.
    struct Run {
        dir: PathBuf,
        process: std::process::Child,
        /// Open for as long as the process writes to it.
        _output: std::io::BufReader<std::process::ChildStdout>,
        /// What it runs: `<app build>/<its extension's build>`, each with a
        /// `?` on trial.
        runs: String,
    }

    impl Run {
        /// Its trials end well.
        fn healthy(&mut self) {
            let dir = self.dir.join("healthy");
            std::io::Write::write_all(self.process.stdin.as_mut().unwrap(), b"h").unwrap();
            while !dir.exists() {
                assert!(self.process.try_wait().unwrap().is_none(), "it ended");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            std::fs::remove_file(dir).unwrap();
        }

        /// Hands its launch over: exits before its engine starts.
        fn hand_over(mut self) {
            std::io::Write::write_all(self.process.stdin.as_mut().unwrap(), b"o").unwrap();
            self.process.wait().unwrap();
        }

        /// Starts the app whose resources and data are in `dir`; `replaces`:
        /// as the restart of that process.
        fn start(dir: &Path, replaces: Option<u32>) -> Run {
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            command
                .args(["--exact", "updates::tests::one_process_runs_the_app"])
                .args(["--nocapture", "--test-threads=1"])
                .env(RUN_IN, dir)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped());
            if let Some(pid) = replaces {
                command.env(nsh_core::restart::WAIT_FOR_ENV, pid.to_string());
            }
            let mut process = command.spawn().unwrap();
            let mut output = std::io::BufReader::new(process.stdout.take().unwrap());
            let runs = std::io::BufRead::lines(&mut output)
                .map_while(Result::ok)
                .find_map(|line| line.split_once("runs ").map(|(_, runs)| runs.to_owned()))
                .expect("the launched app says what it runs");
            Run {
                dir: dir.to_owned(),
                process,
                _output: output,
                runs,
            }
        }
    }

    impl Drop for Run {
        fn drop(&mut self) {
            let _ = self.process.kill();
            let _ = self.process.wait();
            // Windows may unlock a file a little after its process ended.
            if cfg!(windows) {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
    }

    /// Not a test of its own: the process of a [`Run`].
    #[test]
    fn one_process_runs_the_app() {
        let Some(dir) = std::env::var_os(RUN_IN).map(PathBuf::from) else {
            return;
        };
        let launched = launch(
            Bundle::source("1".into()).with_app_id(Some(ID)),
            &dir.join("nsh"),
            Some(&dir.join("data")),
            &any_host(),
        );
        let extension = &launched.extensions()[0];
        let mark = |trial| if trial { "?" } else { "" };
        println!(
            "runs {}{}/{}{}",
            launched.package.as_ref().map_or(1, |app| app.build),
            mark(launched.bundle.trial.is_some()),
            extension.build,
            mark(extension.trial.is_some()),
        );
        // Runs until its [`Run`] is dropped, healthy or handing over once
        // told.
        let mut told = [0];
        while std::io::stdin().read(&mut told).is_ok_and(|n| n == 1) {
            if told == *b"o" {
                return;
            }
            launched.bundle.trial.as_ref().unwrap().healthy();
            put(&dir, "healthy", b"");
        }
    }

    /// Every file and directory under `dir`, with the files' contents.
    fn tree(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                found.extend(tree(&path));
                found.push((path, Vec::new()));
            } else if entry.file_name() != "lock" {
                let bytes = std::fs::read(&path).unwrap();
                found.push((path, bytes));
            }
        }
        found.sort();
        found
    }

    /// The resources of an app whose `app.json` is `info` in `dir`, and what
    /// installs a build of its package and of its extension as a file name.
    fn updating_app(dir: &Path, info: serde_json::Value) -> impl Fn(&str, u64) {
        let keys = Keys::new();
        let ext_keys = extension_keys(&["com.example.app.*"]);
        let resources = dir.join("nsh");
        let assets = resources.join("assets");
        std::fs::create_dir_all(&assets).unwrap();
        let config = serde_json::json!({
            "id": ID, "version": "1.0.0", "github": "o/r", "build": 1,
            "packages": { "roots": [keys.root.public().to_base64()] },
            "extensions": { "api": "1.4", "roots": [ext_keys.root.public().to_base64()] },
        });
        put(&assets, "nsh-updater.json", config.to_string().as_bytes());
        put(&resources, "app.json", info.to_string().as_bytes());
        let updates = updates_dir(&dir.join("data"), ID);
        let ext_dir = updates.join(EXTENSIONS).join(EXT);
        std::fs::create_dir_all(&ext_dir).unwrap();
        move |name, build| {
            put(&updates, name, &keys.package(ID, build));
            let extension = ext_keys.extension(Ext {
                build,
                ..Ext::default()
            });
            put(&ext_dir, name, &extension);
        }
    }

    /// A single-instance app's second launch, which has yet to find the
    /// first one and hand over, changes nothing of its updates.
    #[test]
    fn a_launch_that_hands_over_leaves_the_updates_alone() {
        let dir = temp("hands-over");
        let install = updating_app(&dir, serde_json::json!({ "singleInstance": true }));
        let updates = updates_dir(&dir.join("data"), ID);
        install(CURRENT, 2);
        install(NEXT, 3);

        // One that finds the app running after it started a trial puts it
        // back.
        let late = Run::start(&dir, None);
        assert_eq!(late.runs, "3?/3?");
        late.hand_over();
        assert!(!updates.join(TRYING).exists());
        assert_eq!(build_of(&updates.join(NEXT)), Some(3));

        let mut first = Run::start(&dir, None);
        assert_eq!(first.runs, "3?/3?");
        // The installed build's assets are extracted again, once: the first
        // process keeps only those it runs.
        assert_eq!(Run::start(&dir, None).runs, "2/2");
        install(NEXT, 4);
        let before = tree(&updates);
        assert!(updates.join(TRYING).exists());
        assert_eq!(Run::start(&dir, None).runs, "2/2");
        assert_eq!(tree(&updates), before);

        // Nor does it start what waits for the first one to end.
        first.healthy();
        let before = tree(&updates);
        assert!(!updates.join(TRYING).exists());
        assert_eq!(Run::start(&dir, None).runs, "3/3");
        assert_eq!(tree(&updates), before);

        // The first one restarts: the new process, started before the old
        // one is gone, waits for it.
        #[cfg(windows)]
        let first = {
            let pid = first.process.id();
            let old = std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(500));
                drop(first);
            });
            let new = Run::start(&dir, Some(pid));
            old.join().unwrap();
            assert_eq!(new.runs, "4?/4?");
            install(NEXT, 5);
            new
        };
        drop(first);
        let next = if cfg!(windows) { "5?/5?" } else { "4?/4?" };
        assert_eq!(Run::start(&dir, None).runs, next);
    }

    /// Another instance of an app that runs several leaves the first one's
    /// trial alone, and starts an update when there is none.
    #[test]
    fn another_instance_leaves_a_running_trial_alone() {
        let dir = temp("instances");
        let install = updating_app(&dir, serde_json::json!({}));
        let updates = updates_dir(&dir.join("data"), ID);
        let ext_dir = updates.join(EXTENSIONS).join(EXT);
        install(CURRENT, 2);
        install(NEXT, 3);

        let mut first = Run::start(&dir, None);
        assert_eq!(first.runs, "3?/3?");
        let second = Run::start(&dir, None);
        assert_eq!(second.runs, "2/2");
        assert!(updates.join(TRYING).exists() && ext_dir.join(TRYING).exists());
        first.healthy();
        assert_eq!(build_of(&updates.join(CURRENT)), Some(3));
        assert_eq!(build_of(&ext_dir.join(CURRENT)), Some(3));
        // The second one still has the assets of the build it runs.
        assert_eq!(std::fs::read_dir(ext_dir.join(ASSETS)).unwrap().count(), 2);

        install(NEXT, 4);
        assert_eq!(Run::start(&dir, None).runs, "4?/4?");
    }

    #[test]
    fn a_launch_hands_over_as_the_platforms_decide() {
        let dir = temp("app-json");
        let hands_over = |info: serde_json::Value, with_arguments| {
            put(&dir, "app.json", info.to_string().as_bytes());
            hands_over(&dir, with_arguments)
        };
        let single = serde_json::json!({ "singleInstance": true, "schemes": [] });
        assert!(hands_over(single, false));
        assert!(!hands_over(serde_json::json!({ "schemes": [] }), true));
        for info in [
            serde_json::json!({ "schemes": ["example"] }),
            serde_json::json!({ "fileTypes": [{ "extensions": ["txt"] }] }),
        ] {
            assert_eq!(hands_over(info.clone(), false), cfg!(target_os = "linux"));
            assert_eq!(hands_over(info, true), !cfg!(target_os = "macos"));
        }
        assert!(!super::hands_over(&dir.join("none"), true));
    }

    fn runtime_host_for(config: &str, policy: Policy) -> ExtensionHost {
        let mut bundle =
            crate::Bundle::source("export default () => {};".to_string()).with_app_id(Some(ID));
        bundle.policy = policy;
        bundle.updater_config = Some(Arc::from(config.as_bytes()));
        read_extension_host(&bundle, &any_host()).expect("valid test extension host")
    }

    #[test]
    fn runtime_install_upgrade_rollback_and_uninstall_enforce_security_boundaries() {
        let ext_keys = extension_keys(&["com.example.app.*"]);
        let updates = temp("ext-runtime");
        let config = serde_json::json!({
            "id": ID,
            "version": "1.0.0",
            "github": "o/r",
            "build": 1,
            "extensions": { "api": "1.4", "roots": [ext_keys.root.public().to_base64()] },
        })
        .to_string();
        let policy = Policy {
            declared: Some(crate::parse_capabilities(r#"{"clipboard":false}"#).unwrap()),
            ..Policy::default()
        };
        let host = runtime_host_for(&config, policy);
        let empty_running = std::collections::HashMap::new();

        // 1. Fresh runtime install from staged next.nshpkg (as downloadExtension writes).
        let v2 = ext_keys.extension(Ext {
            build: 2,
            ..Ext::default()
        });
        let ext_dir = updates.join(EXTENSIONS).join(EXT);
        std::fs::create_dir_all(&ext_dir).unwrap();
        put(&ext_dir, NEXT, &v2);

        // Activate staged package -> writes trying-<sha256>.nshpkg and unpacks assets.
        let v2_install = install_extension_runtime(
            nsh_js::runtime_extensions::Source::Staged(EXT.into()),
            &updates,
            &host,
            &empty_running,
        )
        .unwrap();
        assert_eq!(
            (v2_install.info.id.as_str(), v2_install.info.build),
            (EXT, 2)
        );
        assert!(v2_install.previous_info.is_none());
        let v2_trying = ext_dir.join(&v2_install.trial.trying_file);
        assert!(v2_trying.exists() && !ext_dir.join(NEXT).exists());
        let v2_assets = v2_install.assets.clone().expect("v2 has assets");
        assert!(v2_assets.join("ext").join(EXT).join("a.txt").exists());
        assert!(v2_install.trial.try_accept());
        assert!(ext_dir.join(CURRENT).exists() && !v2_trying.exists());

        // 2. Security rejections leave current.nshpkg untouched.
        let mut tampered = ext_keys.extension(Ext {
            build: 3,
            ..Ext::default()
        });
        let mid = tampered.len() / 2;
        tampered[mid] ^= 1;
        let untrusted = extension_keys(&["com.example.app.*"]).extension(Ext {
            build: 3,
            ..Ext::default()
        });
        let wrong_host = ext_keys.extension(Ext {
            build: 3,
            host: "com.example.other",
            ..Ext::default()
        });
        let bad_api = ext_keys.extension(Ext {
            build: 3,
            api: (2, 0),
            ..Ext::default()
        });
        let unmet_profile = ext_keys.extension(Ext {
            build: 3,
            needs: &[("acme-ui", "0.3.0")],
            ..Ext::default()
        });
        let excess_cap = ext_keys.extension(Ext {
            build: 3,
            capabilities: Some(serde_json::json!({ "clipboard": true })),
            ..Ext::default()
        });
        let app_pkg = Keys::new().package(ID, 3);
        let same_build = v2.clone();
        for (label, bytes) in [
            ("tampered", tampered),
            ("untrusted", untrusted),
            ("wrong_host", wrong_host),
            ("bad_api", bad_api),
            ("unmet_profile", unmet_profile),
            ("excess_cap", excess_cap),
            ("app_pkg", app_pkg),
            ("same_build", same_build),
        ] {
            let err = install_extension_runtime(
                nsh_js::runtime_extensions::Source::Bytes(bytes),
                &updates,
                &host,
                &empty_running,
            );
            assert!(err.is_err(), "{label} must be refused");
        }
        // Traversal ids refused in staged install and uninstall.
        for bad_id in ["", ".", "..", "../escape", "a/b", "ext#1"] {
            assert!(
                install_extension_runtime(
                    nsh_js::runtime_extensions::Source::Staged(bad_id.into()),
                    &updates,
                    &host,
                    &empty_running,
                )
                .is_err(),
                "staged {bad_id:?}"
            );
            assert!(uninstall_extension_runtime(bad_id, &updates).is_err());
        }
        assert!(ext_dir.join(CURRENT).exists());

        // 3. Upgrade build 2 -> 3 that fails its trial deletes trying + v3 assets, keeps current build 2.
        let v3 = ext_keys.extension(Ext {
            build: 3,
            ..Ext::default()
        });
        let v3_fail = install_extension_runtime(
            nsh_js::runtime_extensions::Source::Bytes(v3),
            &updates,
            &host,
            &empty_running,
        )
        .unwrap();
        assert_eq!(v3_fail.previous_info.as_ref().map(|i| i.build), Some(2));
        let v3_trying = ext_dir.join(&v3_fail.trial.trying_file);
        let v3_assets = v3_fail.assets.clone().expect("v3 assets");
        assert!(v3_trying.exists() && v3_assets.exists());
        v3_fail.trial.failed(&fatal());
        assert!(!v3_trying.exists());
        assert!(!v3_assets.exists(), "failed upgrade assets cleaned up");
        assert!(ext_dir.join(CURRENT).exists());
        assert!(v2_assets.exists(), "previous current assets preserved");

        // 4. Upgrade build 2 -> 4 that passes trial replaces current and cleans old assets.
        let v4 = ext_keys.extension(Ext {
            build: 4,
            ..Ext::default()
        });
        let v4_ok = install_extension_runtime(
            nsh_js::runtime_extensions::Source::Bytes(v4.clone()),
            &updates,
            &host,
            &empty_running,
        )
        .unwrap();
        assert!(v4_ok.trial.try_accept());
        let trust = host.trust(&updates).unwrap();
        assert_eq!(
            current_extension_info(&ext_dir, EXT, &trust, &host).map(|i| i.build),
            Some(4)
        );
        assert!(!v2_assets.exists(), "old assets cleaned after promotion");

        // 5. Uninstall removes extension dir, keeps trust floor:
        //    - older build 3 is still rejected (anti-rollback),
        //    - same accepted build 4 can be cleanly reinstalled.
        uninstall_extension_runtime(EXT, &updates).unwrap();
        assert!(!ext_dir.exists());
        uninstall_extension_runtime(EXT, &updates).unwrap();
        assert!(
            install_extension_runtime(
                nsh_js::runtime_extensions::Source::Bytes(ext_keys.extension(Ext {
                    build: 3,
                    ..Ext::default()
                })),
                &updates,
                &host,
                &empty_running,
            )
            .is_err(),
            "rollback below accepted build 4 must stay blocked after uninstall"
        );
        let reinstalled = install_extension_runtime(
            nsh_js::runtime_extensions::Source::Bytes(v4),
            &updates,
            &host,
            &empty_running,
        )
        .unwrap();
        // Cancelling a trial prevents later promotion.
        reinstalled.trial.cancel();
        assert!(!reinstalled.trial.try_accept());
        assert!(!ext_dir.join(CURRENT).exists());
    }

    #[test]
    fn read_extension_host_binds_bundle_app_id_and_rejects_mismatch() {
        let ext_keys = extension_keys(&["com.example.app.*"]);
        let config = serde_json::json!({
            "id": ID,
            "version": "1.0.0",
            "github": "o/r",
            "build": 1,
            "extensions": { "api": "1.4", "roots": [ext_keys.root.public().to_base64()] },
        })
        .to_string();
        let make_bundle = |app_id: Option<&str>, updater_config: Option<&str>| {
            let mut b = crate::Bundle::source("export default () => {};".to_string());
            b.app_id = app_id.map(str::to_owned);
            b.updater_config = updater_config.map(|s| Arc::from(s.as_bytes()));
            b
        };
        assert!(
            read_extension_host(&make_bundle(Some(ID), None), &any_host()).is_none(),
            "missing host updater_config must not enable runtime extensions"
        );
        assert!(
            read_extension_host(&make_bundle(None, Some(&config)), &any_host()).is_none(),
            "bundle without app_id must not match config.id"
        );
        assert!(
            read_extension_host(
                &make_bundle(Some("com.example.other"), Some(&config)),
                &any_host()
            )
            .is_none(),
            "mismatched bundle.app_id vs config.id must be rejected"
        );
        let host = read_extension_host(&make_bundle(Some(ID), Some(&config)), &any_host())
            .expect("matching bundle.app_id and updater_config.id should succeed");
        assert_eq!(host.app_id, ID);
        assert_eq!(host.roots.len(), 1);
    }

    #[test]
    fn current_extension_info_rejects_untrusted_self_signed_package() {
        let ext_keys = extension_keys(&["com.example.app.*"]);
        let rogue_keys = extension_keys(&["com.example.app.*"]);
        let updates = temp("ext-untrusted-current");
        let config = serde_json::json!({
            "id": ID,
            "version": "1.0.0",
            "github": "o/r",
            "build": 1,
            "extensions": { "api": "1.4", "roots": [ext_keys.root.public().to_base64()] },
        })
        .to_string();
        let host = runtime_host_for(&config, Policy::default());
        let ext_dir = updates.join(EXTENSIONS).join(EXT);
        std::fs::create_dir_all(&ext_dir).unwrap();
        let rogue_pkg = rogue_keys.extension(Ext {
            build: 9,
            ..Ext::default()
        });
        std::fs::write(ext_dir.join(CURRENT), &rogue_pkg).unwrap();

        let trust = host.trust(&updates).unwrap();
        assert!(
            current_extension_info(&ext_dir, EXT, &trust, &host).is_none(),
            "self-signed package not rooted in host trust must be ignored"
        );
    }

    #[test]
    fn runtime_trials_are_independent_and_digest_bound() {
        let ext_keys = extension_keys(&["com.example.app.*"]);
        let updates = temp("ext-digest-bound");
        let config = serde_json::json!({
            "id": ID,
            "version": "1.0.0",
            "github": "o/r",
            "build": 1,
            "extensions": { "api": "1.4", "roots": [ext_keys.root.public().to_base64()] },
        })
        .to_string();
        let host = runtime_host_for(&config, Policy::default());
        let empty_running = std::collections::HashMap::new();
        let ext_dir = updates.join(EXTENSIONS).join(EXT);

        let v2 = ext_keys.extension(Ext {
            build: 2,
            ..Ext::default()
        });
        let v3 = ext_keys.extension(Ext {
            build: 3,
            ..Ext::default()
        });
        let r2 = install_extension_runtime(
            nsh_js::runtime_extensions::Source::Bytes(v2.clone()),
            &updates,
            &host,
            &empty_running,
        )
        .unwrap();
        let r3 = install_extension_runtime(
            nsh_js::runtime_extensions::Source::Bytes(v3.clone()),
            &updates,
            &host,
            &empty_running,
        )
        .unwrap();
        // Both trial files coexist independently under distinct sha256 names.
        assert_ne!(r2.trial.trying_file, r3.trial.trying_file);
        assert!(ext_dir.join(&r2.trial.trying_file).exists());
        assert!(ext_dir.join(&r3.trial.trying_file).exists());

        // Swapping v3's bytes into v2's trying file must fail digest-bound try_accept.
        std::fs::write(ext_dir.join(&r2.trial.trying_file), &v3).unwrap();
        assert!(
            !r2.trial.try_accept(),
            "stale receipt must refuse to promote replacement bytes"
        );
        assert!(!ext_dir.join(CURRENT).exists());

        // r3 still promotes cleanly under its own matching receipt.
        assert!(r3.trial.try_accept());
        assert!(ext_dir.join(CURRENT).exists());
    }

    #[test]
    fn runtime_install_and_uninstall_reject_case_aliases_and_symlinks() {
        let ext_keys = extension_keys(&["com.example.app.*"]);
        let updates = temp("ext-alias-symlink");
        let config = serde_json::json!({
            "id": ID,
            "version": "1.0.0",
            "github": "o/r",
            "build": 1,
            "extensions": { "api": "1.4", "roots": [ext_keys.root.public().to_base64()] },
        })
        .to_string();
        let host = runtime_host_for(&config, Policy::default());
        let empty_running = std::collections::HashMap::new();

        // Install `com.example.app.tools` (lowercase).
        let v1 = ext_keys.extension(Ext {
            id: "com.example.app.tools",
            build: 1,
            ..Ext::default()
        });
        let r1 = install_extension_runtime(
            nsh_js::runtime_extensions::Source::Bytes(v1),
            &updates,
            &host,
            &empty_running,
        )
        .unwrap();
        assert!(r1.trial.try_accept());

        // Installing or uninstalling case-alias `com.example.app.Tools` must be rejected.
        let alias = ext_keys.extension(Ext {
            id: "com.example.app.Tools",
            build: 1,
            ..Ext::default()
        });
        assert!(
            install_extension_runtime(
                nsh_js::runtime_extensions::Source::Bytes(alias),
                &updates,
                &host,
                &empty_running,
            )
            .is_err(),
            "case-insensitive alias install must be rejected"
        );
        assert!(
            uninstall_extension_runtime("com.example.app.Tools", &updates).is_err(),
            "case-insensitive alias uninstall must be rejected"
        );
        assert!(
            updates
                .join(EXTENSIONS)
                .join("com.example.app.tools")
                .join(CURRENT)
                .exists(),
            "original extension directory must stay intact"
        );

        #[cfg(unix)]
        {
            let outside = temp("ext-symlink-outside");
            let sym_id = "com.example.app.sym";
            let sym_dir = updates.join(EXTENSIONS).join(sym_id);
            std::os::unix::fs::symlink(&outside, &sym_dir).unwrap();
            let sym_pkg = ext_keys.extension(Ext {
                id: sym_id,
                build: 1,
                ..Ext::default()
            });
            assert!(
                install_extension_runtime(
                    nsh_js::runtime_extensions::Source::Bytes(sym_pkg),
                    &updates,
                    &host,
                    &empty_running,
                )
                .is_err(),
                "symlinked extension directory must be refused on install"
            );
            assert!(
                uninstall_extension_runtime(sym_id, &updates).is_err(),
                "symlinked extension directory must be refused on uninstall"
            );
            assert!(outside.exists(), "symlink target must not be deleted");
        }
    }

    #[test]
    fn runtime_install_rejects_oversized_and_case_colliding_assets() {
        let ext_keys = extension_keys(&["com.example.app.*"]);
        let updates = temp("ext-bounds");
        let config = serde_json::json!({
            "id": ID,
            "version": "1.0.0",
            "github": "o/r",
            "build": 1,
            "extensions": { "api": "1.4", "roots": [ext_keys.root.public().to_base64()] },
        })
        .to_string();
        let host = runtime_host_for(&config, Policy::default());
        let empty_running = std::collections::HashMap::new();

        // Oversized staged next.nshpkg rejected before reading into memory.
        let ext_dir = updates.join(EXTENSIONS).join(EXT);
        std::fs::create_dir_all(&ext_dir).unwrap();
        let oversized = std::fs::File::create(ext_dir.join(NEXT)).unwrap();
        oversized
            .set_len((nsh_js::runtime_extensions::MAX_PACKAGE_BYTES + 1) as u64)
            .unwrap();
        assert!(
            install_extension_runtime(
                nsh_js::runtime_extensions::Source::Staged(EXT.into()),
                &updates,
                &host,
                &empty_running,
            )
            .is_err(),
            "oversized staged package must be rejected"
        );
        let _ = std::fs::remove_file(ext_dir.join(NEXT));

        // Intra-package case-colliding assets must be rejected cleanly.
        let contents = Contents::new(
            nsh_package::App {
                id: EXT.into(),
                name: "Tools".into(),
                version: "0.1.1".into(),
                build: 1,
            },
            "export default () => 1;",
        )
        .asset("Icon.png", b"a".to_vec())
        .asset("icon.png", b"b".to_vec())
        .extension(nsh_package::Extension::new(ID, ApiVersion::new(1, 2)));
        let colliding = build(&contents, &ext_keys.release, &ext_keys.cert).unwrap();
        assert!(
            install_extension_runtime(
                nsh_js::runtime_extensions::Source::Bytes(colliding),
                &updates,
                &host,
                &empty_running,
            )
            .is_err(),
            "case-colliding asset paths inside one package must be rejected"
        );
        assert!(
            !ext_dir.join("assets").exists()
                || std::fs::read_dir(ext_dir.join("assets"))
                    .unwrap()
                    .next()
                    .is_none(),
            "failed extraction must leave no partial asset directories"
        );
    }

    #[test]
    fn runtime_install_compressed_format_2_stores_raw_encoding() {
        let ext_keys = extension_keys(&["com.example.app.*"]);
        let updates = temp("ext-runtime-compressed");
        let config = serde_json::json!({
            "id": ID,
            "version": "1.0.0",
            "github": "o/r",
            "build": 1,
            "extensions": { "api": "1.4", "roots": [ext_keys.root.public().to_base64()] },
        })
        .to_string();
        let host = runtime_host_for(&config, Policy::default());
        let empty_running = std::collections::HashMap::new();

        let compressed = ext_keys.extension(Ext {
            build: 2,
            compressed: true,
            ..Ext::default()
        });
        let raw = nsh_package::decompress(&compressed).unwrap();
        assert!(raw.len() > compressed.len());

        let ready = install_extension_runtime(
            nsh_js::runtime_extensions::Source::Bytes(compressed),
            &updates,
            &host,
            &empty_running,
        )
        .unwrap();
        let ext_dir = updates.join(EXTENSIONS).join(EXT);
        assert_eq!(
            std::fs::read(ext_dir.join(&ready.trial.trying_file)).unwrap(),
            raw
        );
        assert!(ready.trial.try_accept());
        assert_eq!(std::fs::read(ext_dir.join(CURRENT)).unwrap(), raw);
        let trust = host.trust(&updates).unwrap();
        assert_eq!(
            current_extension_info(&ext_dir, EXT, &trust, &host).map(|i| i.build),
            Some(2)
        );
    }
}
