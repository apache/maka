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
//! - `trust/`: the trust store's state (accepted builds, revocations);
//! - `packages/`: the running package's extracted assets;
//! - `extensions/<id>/`: an extension's own `next`, `trying` and `current`
//!   (`docs/dev/extensions.md`), chosen as the app's package is, and its
//!   extracted assets (`assets/<package hash>/ext/<id>/…`). Extensions
//!   share `trust/`, keyed by their own ids, which never are the app's.
//!
//! [`launch`] picks what a packaged app's launcher runs; any failure there
//! runs the shipped bundle. A package that needs more than the app offers
//! (its host profile, [`crate::host_profile()`]: a Rust nshm or a runtime part
//! the app's build lacks) does not run either, but stays installed: a later
//! build of the app may run it. A package runs with the shipped app's id, URL
//! schemes and trusted paths, its own declared capabilities granted at most
//! what the shipped app declares, and `nsh/updater` reads the shipped
//! app's update configuration ([`Bundle::updater_config`]).
//!
//! Failures and fallbacks are warnings or errors, which packaged apps log
//! on every platform: the app's developer needs to see why a package does
//! not run. What runs and what is installed are info, which they log on
//! Android.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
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
const TRUST: &str = "trust";
const PACKAGES: &str = "packages";
/// Installed extensions, a directory each; and the extensions an app ships
/// among its assets (`assets/extensions/*.nshpkg`, beside
/// `nsh-updater.json`, where `nsh package` puts them).
pub const EXTENSIONS: &str = "extensions";
const ASSETS: &str = "assets";

/// Held while the trust store's state is read, changed and written: the
/// app's trial and its extensions' may accept at once.
static TRUST_LOCK: Mutex<()> = Mutex::new(());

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
}

impl Launch {
    /// The extensions that run beside the app's code
    /// ([`Bundle::extensions`]).
    pub fn extensions(&self) -> &[LaunchedExtension] {
        &self.bundle.extensions
    }

    /// The directories `asset:/` URLs are looked up in, in order: the
    /// app's [`Launch::assets`], then each extension's (which hold only
    /// `ext/<id>/…`). A single one when no extension has assets.
    pub fn asset_dirs(&self) -> Vec<PathBuf> {
        std::iter::once(self.assets.clone())
            .chain(self.extensions().iter().filter_map(|e| e.assets.clone()))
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
/// logged and the shipped bundle runs.
pub fn launch(
    shipped: Bundle,
    resources: &Path,
    support_dir: Option<&Path>,
    host: &HostProfile,
) -> Launch {
    let assets = resources.join("assets");
    let config = std::fs::read(assets.join(nsh_updater::CONFIG_ASSET)).ok();
    let mut shipped = shipped;
    let mut launch = match package_to_run(&mut shipped, config, support_dir, host) {
        Some(run) => Launch {
            bundle: run.bundle,
            assets: run.assets,
            package: Some(run.app),
        },
        None => Launch {
            bundle: shipped,
            assets,
            package: None,
        },
    };
    extensions_to_run(
        &mut launch.bundle,
        Some(&resources.join(ASSETS).join(EXTENSIONS)),
        support_dir,
        host,
    );
    launch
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
    // `nsh/updater` reads the shipped configuration, whatever runs.
    shipped.updater_config = config.map(Arc::from);
    let update = Shipped::read(
        shipped.updater_config.as_deref()?,
        shipped.app_id.as_deref(),
    )?;
    let dir = updates_dir(support_dir?, &update.app_id);
    let chosen = choose(&dir, &update, host)?;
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
        let mut trust = TrustStore::open(dir.join(TRUST)).map_err(|e| e.to_string())?;
        for root in &self.roots {
            trust.add_root(*root);
        }
        Ok(trust)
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
    let mut chosen = None;
    if next.exists() {
        match open(&trust, &next, &packages, shipped, host) {
            Ok(loaded) => match std::fs::rename(&next, &trying) {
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
            Err(Refused::Invalid(err)) => {
                log::warn!("updates: downloaded package refused: {err}");
                remove(&next);
            }
        }
    }
    if chosen.is_none() && current.exists() {
        match open(&trust, &current, &packages, shipped, host) {
            Ok(loaded) => {
                chosen = Some(Chosen {
                    loaded,
                    trial: None,
                })
            }
            Err(Refused::Incompatible(err)) => {
                log::warn!("updates: the installed package does not run on this build: {err}");
            }
            Err(Refused::Invalid(err)) => {
                log::warn!("updates: the installed package does not run: {err}");
                remove(&current);
            }
        }
    }
    // Only the running package's assets stay.
    let keep = chosen.as_ref().map(|c| c.loaded.receipt.sha256.clone());
    if let Ok(entries) = std::fs::read_dir(packages.join(&shipped.app_id)) {
        for entry in entries.flatten() {
            if keep.as_deref() != entry.file_name().to_str() {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
    chosen
}

/// Verifies the package at `path` for the shipped app and extracts its
/// assets: refused unless it is the app's, newer than the shipped build
/// and runs here (`TrustStore::verify`, and `host` meets what it needs).
/// Only a package this build does not meet the needs of is
/// [`Refused::Incompatible`]: a later build may run it.
fn open(
    trust: &TrustStore,
    path: &Path,
    packages: &Path,
    shipped: &Shipped,
    host: &HostProfile,
) -> Result<LoadedPackage, Refused<String>> {
    let bytes =
        std::fs::read(path).map_err(|e| Refused::Invalid(format!("{}: {e}", path.display())))?;
    // The header's claims are checked before anything is extracted.
    let package = match trust.verify(&bytes, crate::BYTECODE_VERSION) {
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
    crate::unpack_verified_package(package, packages).map_err(Refused::Invalid)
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

/// The trial of `trying.nshpkg`: healthy, it becomes `current.nshpkg` and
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

    fn accept(&self) -> Result<(), String> {
        {
            let _trust = TRUST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let mut trust = self.shipped.trust(&self.dir)?;
            trust
                .accept_receipt(&self.receipt)
                .map_err(|e| e.to_string())?;
        }
        std::fs::rename(self.dir.join(TRYING), self.dir.join(CURRENT)).map_err(|e| e.to_string())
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
    if let Some(shipped) = shipped {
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
        match choose_extension(&root.join(&id), &id, &updates, &trust, &host) {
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

/// The host app, as its update configuration declares its extensions.
#[derive(Debug, Clone)]
struct Host {
    app_id: String,
    api: ApiVersion,
    roots: Vec<PublicKey>,
    /// What the running app may reach: an extension declares at most this.
    policy: Policy,
    /// What the app offers packages: an extension needs at most this.
    profile: HostProfile,
}

impl Host {
    /// `None` when the app runs no extensions, or its configuration is not
    /// for the bundle's app.
    fn read(config: &[u8], bundle: &Bundle, profile: &HostProfile) -> Option<Host> {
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
        Some(Host {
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
        let mut trust = TrustStore::open(updates.join(TRUST)).map_err(|e| e.to_string())?;
        for root in &self.roots {
            trust.add_root(*root);
        }
        Ok(trust)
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
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::Invalid(reason) => f.write_str(reason),
            Refused::Incompatible(e) => f.write_str(&e.reason),
        }
    }
}

impl std::fmt::Display for Refused<String> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::Invalid(reason) | Refused::Incompatible(reason) => f.write_str(reason),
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
        let package = match verify_extension(trust, &bytes, None, host) {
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
        let installed = |name: &str| {
            std::fs::read(ext.join(name))
                .ok()
                .and_then(|bytes| nsh_package::verify_signature(&bytes).ok())
                .map(|header| header.app().build)
        };
        if installed(CURRENT).is_some_and(|build| build >= package.app.build) {
            continue;
        }
        let write = std::fs::create_dir_all(&ext)
            .and_then(|()| std::fs::write(ext.join("current.nshpkg.part"), &bytes))
            .and_then(|()| std::fs::rename(ext.join("current.nshpkg.part"), ext.join(CURRENT)));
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
    let open = |path: &Path| {
        std::fs::read(path)
            .map_err(|e| Refused::Invalid(format!("{}: {e}", path.display())))
            .and_then(|bytes| verify_extension(trust, &bytes, Some(id), host))
    };
    let installed = if current.exists() {
        match open(&current) {
            Ok(package) => Some(Ok(package)),
            Err(Refused::Incompatible(unloaded)) => {
                log::warn!("extensions: {id} does not run: {}", unloaded.reason);
                Some(Err(unloaded))
            }
            Err(Refused::Invalid(err)) => {
                log::warn!("extensions: the installed {id} does not run: {err}");
                remove(&current);
                None
            }
        }
    } else {
        None
    };
    let mut chosen = None;
    if next.exists() {
        match open(&next) {
            Ok(package) if matches!(&installed, Some(Ok(current)) if current.app.build >= package.app.build) =>
            {
                log::warn!(
                    "extensions: downloaded {id} build {} is not newer than the installed one",
                    package.app.build
                );
                remove(&next);
            }
            Ok(package) => match std::fs::rename(&next, &trying) {
                Ok(()) => chosen = Some((package, true)),
                Err(err) => log::error!("extensions: cannot start {id}'s trial: {err}"),
            },
            Err(err) => {
                log::warn!("extensions: downloaded {id} refused: {err}");
                remove(&next);
            }
        }
    }
    let (package, on_trial) = match (chosen, installed) {
        (Some(chosen), _) => chosen,
        (None, Some(Ok(package))) => (package, false),
        (None, Some(Err(unloaded))) => {
            clean_assets(dir, None);
            return Some(Err(unloaded));
        }
        (None, None) => {
            clean_assets(dir, None);
            return None;
        }
    };
    let assets = match unpack_extension(&package, dir) {
        Ok(assets) => assets,
        Err(err) => {
            log::error!("extensions: cannot write {id}'s assets: {err}");
            if on_trial {
                remove(&trying);
            }
            return None;
        }
    };
    clean_assets(dir, Some(&package.sha256));
    let trial = on_trial.then(|| {
        Arc::new(ExtensionTrial {
            dir: dir.to_owned(),
            updates: updates.to_owned(),
            roots: host.roots.clone(),
            receipt: package.receipt(),
            done: AtomicBool::new(false),
            lock: Mutex::new(()),
        }) as Arc<dyn Trial>
    });
    for ignored in &package.ignored {
        log::warn!("extension {id}: ignored {ignored}");
    }
    let code = match package.bytecode() {
        Some(bytecode) => BundleCode::Bytecode(bytecode.to_vec()),
        None => BundleCode::Source(package.source.clone()),
    };
    Some(Ok(LaunchedExtension {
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
    }))
}

/// Writes the assets of the verified extension `package` under
/// `dir/assets/<package hash>/ext/<id>/` (once per package): that
/// directory, or `None` when it has no assets.
fn unpack_extension(package: &VerifiedPackage, dir: &Path) -> Result<Option<PathBuf>, String> {
    if package.assets.is_empty() {
        return Ok(None);
    }
    let base = dir.join(ASSETS).join(&package.sha256);
    let done = base.join(".complete");
    if !done.exists() {
        let into = base.join(EXTENSIONS_URL).join(&package.app.id);
        for (path, data) in &package.assets {
            // Paths were checked (relative, no `..`) when the package was read.
            let dest = into.join(path);
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            std::fs::write(&dest, data).map_err(|e| format!("{}: {e}", dest.display()))?;
        }
        std::fs::write(&done, b"").map_err(|e| e.to_string())?;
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
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
}

/// The trial of an extension's `trying.nshpkg`: healthy, it becomes its
/// `current.nshpkg` and its build is accepted (keyed by its id); failed,
/// it is deleted. Neither touches the app's own files.
#[derive(Debug)]
struct ExtensionTrial {
    dir: PathBuf,
    updates: PathBuf,
    roots: Vec<PublicKey>,
    receipt: PackageReceipt,
    done: AtomicBool,
    lock: Mutex<()>,
}

impl ExtensionTrial {
    fn decide(&self) -> Option<std::sync::MutexGuard<'_, ()>> {
        let guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        (!self.done.swap(true, Ordering::SeqCst)).then_some(guard)
    }

    fn accept(&self) -> Result<(), String> {
        {
            let _trust = TRUST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let mut trust =
                TrustStore::open(self.updates.join(TRUST)).map_err(|e| e.to_string())?;
            for root in &self.roots {
                trust.add_root(*root);
            }
            trust
                .accept_receipt(&self.receipt)
                .map_err(|e| e.to_string())?;
        }
        std::fs::rename(self.dir.join(TRYING), self.dir.join(CURRENT)).map_err(|e| e.to_string())
    }
}

impl Trial for ExtensionTrial {
    fn healthy(&self) {
        let Some(_guard) = self.decide() else { return };
        match self.accept() {
            Ok(()) => log::info!(
                "extensions: {} build {} is healthy: installed",
                self.receipt.app.id,
                self.receipt.app.build
            ),
            Err(err) => log::error!("extensions: cannot install the healthy extension: {err}"),
        }
    }

    fn failed(&self, error: &AppError) {
        let Some(_guard) = self.decide() else { return };
        log::error!(
            "extensions: {} build {} failed ({}): the next launch goes back",
            self.receipt.app.id,
            self.receipt.app.build,
            error.message
        );
        remove(&self.dir.join(TRYING));
    }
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

        // Without a data directory, or roots, the shipped bundle runs.
        let plain = launch(shipped.clone(), &resources, None, &any_host());
        assert!(plain.package.is_none() && plain.bundle.updater_config.is_some());
        assert_eq!(plain.assets, resources.join("assets"));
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
        assert_eq!(launched.asset_dirs().len(), 3);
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
}
