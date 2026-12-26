//! nshm (NSH modules): packages that extend Native Shell apps, as crates
//! extend Rust programs. An app lists them in `nsh.json` `"dependencies"`
//! by package name; `nsh add`, `nsh remove` and `nsh update` edit that
//! list:
//!
//! ```json
//! { "dependencies": {
//!   "nsh-omarchy": "^0.3",
//!   "nsh-extra": { "version": "^0.6", "features": ["camera"] },
//!   "acme-ui": { "github": "acme/ui", "version": "^1.4" },
//!   "my-gauge": { "path": "../my-gauge" }
//! } }
//! ```
//!
//! Two kinds, one model ([`manifest`]):
//!
//! - A **Rust nshm** is a Cargo library with a `#[native_module]` at its
//!   root, published on crates.io (or Git). It is linked into the app's
//!   hosts like the app's own crates ([`crate::rust_app`]), so the app then
//!   builds with Rust.
//! - A **TSX nshm** is TSX in a Git repository (versions are its tags,
//!   `v1.4.0`), described by its `nsh.json` `"exports"`. The bundler
//!   compiles it into the app's bundle (`nsh_bundler::nshm`): no Rust, and
//!   it ships in the app's packages and over-the-air updates.
//!
//! An nshm may be both, depend on other nshm (its own `"dependencies"`) and
//! provide a target (`"platform"`, [`platform_program`]).
//!
//! The app's entry for a Rust nshm may name the targets it is linked for
//! (`"targets": ["macos", "ios"]`, by `platform.os` name; [`linked_for`]).
//! Resolution and the lock are the same for every target: only what a
//! command links changes, so a target that leaves an nshm out builds no
//! Rust of it, and the bundler refuses its static imports there unless
//! `"resolve"` `"alias"` names a stand-in (`nsh_bundler::nshm`).
//!
//! [`resolve`] settles one version of each package, transitively, and
//! `nsh.lock` beside `nsh.json` pins it (the app commits both); a build
//! takes only what the lock pins. Each version is installed once in
//! `~/.nsh/nshms/` ([`fetch`]) and shared by every app on the machine.
//!
//! nsh's own nshm (`nsh-extra`, [`rust_app::OWN_NSHM`]) are released with
//! nsh: one asked for by version is the one of the nsh the app builds with
//! ([`rust_app::Nsh`]), from where that nsh's crates come: crates.io at its
//! version, its nightly's commit, or its checkout.

mod cargo_toml;
mod dep;
mod fetch;
mod manifest;
mod resolve;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, bail};
pub(crate) use cargo_toml::relative;
use dep::Dep;
pub(crate) use dep::{Added, Origin, Ref};
pub(crate) use fetch::{Candidate, Fetch, Net, Unpublished, git};
use nsh_core::platform::Os;
use resolve::{Lock, Locked, Resolved};

use crate::rust_app::{self, AppCrate, Nsh};

/// Gives the nsh the app builds with ([`Nsh::for_app`]), asked only when one
/// of nsh's own nshm needs it.
pub(crate) type NshOf<'a> = dyn Fn() -> anyhow::Result<Nsh> + 'a;

/// The lock file beside `nsh.json`.
pub(crate) const LOCK: &str = nsh_bundler::nshm::LOCK;

/// A Cargo-style status line on stderr: `    Updating crates.io index`.
pub(crate) fn status(verb: &str, what: impl std::fmt::Display) {
    crate::ui::plain(format!(
        "{} {what}",
        crate::ui::green(format!("{verb:>12}"))
    ));
}

/// A status line to heed, in the same column: `        Note …`.
fn notice(verb: &str, what: impl std::fmt::Display) {
    crate::ui::plain(format!(
        "{} {what}",
        crate::ui::yellow(format!("{verb:>12}"))
    ));
}

/// Where nshm are installed.
pub(crate) fn root() -> anyhow::Result<PathBuf> {
    nsh_bundler::nshm::installed_dir().context("no home directory to install nshm in: set NSH_HOME")
}

/// The app's nshm, resolved where the lock no longer fits, installed and
/// locked (`nsh.lock` written when it changed). `config` is the `nsh.json`
/// in `dir`; `nsh` the nsh it builds with.
fn ensure(dir: &Path, config: &serde_json::Value, nsh: &NshOf) -> anyhow::Result<Vec<Resolved>> {
    let deps = dep::read_all(config)?;
    let lock = Lock::read(dir)?;
    if deps.is_empty() && lock.packages.is_empty() {
        return Ok(Vec::new());
    }
    let mut net = fetch::Net::new(root()?);
    let resolved = resolve::resolve(dir, &deps, &lock, &|_| false, nsh, &mut net)?;
    write_lock(dir, &lock, &resolved)?;
    Ok(resolved)
}

/// Writes the lock of `resolved` when it differs from `old`.
fn write_lock(dir: &Path, old: &Lock, resolved: &[Resolved]) -> anyhow::Result<()> {
    let new = Lock::of(resolved);
    if new != *old || !dir.join(LOCK).is_file() {
        if new.packages.is_empty() && !dir.join(LOCK).is_file() {
            return Ok(());
        }
        new.write(dir)?;
    }
    Ok(())
}

/// The id the generated workspace patches a Rust nshm by
/// ([`patch_table`]): its URL, its crate's name or its directory.
fn patch_id(r: &Resolved) -> String {
    match &r.origin {
        Origin::Registry => r.locked.name.clone(),
        Origin::Git { url, .. } => url.clone(),
        Origin::Path(p) => p.clone(),
    }
}

/// The Rust nshm of the app in `dir` (`config` its `nsh.json`, `nsh` the
/// nsh it builds with) linked for `target` (`None`: every target), each
/// installed at its locked version, with how the workspace patches it: its
/// TSX nshm are the bundler's. Resolved and locked first where needed.
pub(crate) fn crates(
    dir: &Path,
    config: &serde_json::Value,
    nsh: &NshOf,
    target: Option<Os>,
) -> anyhow::Result<Vec<(String, AppCrate)>> {
    let deps = dep::read_all(config)?;
    let resolved = ensure(dir, config, nsh)?;
    check_targets(&resolved, &deps)?;
    rust_crates(&resolved, &deps, Some(nsh), target)
}

/// The names of `packages` (the lock's, or a resolution's) linked for
/// `target`: those the app's entries for `target` ([`Dep::is_for`]) name,
/// and what they depend on, transitively. A package left out of one entry
/// is linked all the same when another linked one depends on it.
fn linked_for(deps: &[Dep], packages: &[&Locked], target: Option<Os>) -> BTreeSet<String> {
    let mut linked = BTreeSet::new();
    let mut queue: Vec<&str> = deps
        .iter()
        .filter(|d| d.is_for(target))
        .map(|d| d.name.as_str())
        .collect();
    while let Some(name) = queue.pop() {
        if !linked.insert(name.to_owned()) {
            continue;
        }
        if let Some(p) = packages.iter().find(|p| p.name == name) {
            queue.extend(p.dependencies.iter().map(String::as_str));
        }
    }
    linked
}

/// The Rust nshm of the app whose entry is `entry` that `target` leaves
/// out, by package name, as its `nsh.lock` has them.
pub(crate) fn left_out(entry: &Path, target: Option<Os>) -> anyhow::Result<Vec<String>> {
    let Ok(entry) = dunce::canonicalize(entry) else {
        return Ok(Vec::new());
    };
    let dir = nsh_bundler::app_dir::app_dir_of(&entry);
    let Some(text) = nsh_bundler::app_dir::read_optional(&dir.join("nsh.json"))
        .with_context(|| format!("read {}", dir.join("nsh.json").display()))?
    else {
        return Ok(Vec::new());
    };
    let config: serde_json::Value = serde_json::from_str(&text).context("nsh.json is not JSON")?;
    let deps = dep::read_all(&config)?;
    let lock = Lock::read(&dir)?;
    let packages: Vec<&Locked> = lock.packages.iter().collect();
    let linked = linked_for(&deps, &packages, target);
    Ok(lock
        .packages
        .iter()
        .filter(|p| p.module.is_some() && !linked.contains(&p.name))
        .map(|p| p.name.clone())
        .collect())
}

/// A Rust nshm the lock of an app pins ([`locked_rust`]), or one its
/// crates link through Cargo alone ([`crate::rust_app::nshm_linked_through_cargo`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LockedRust {
    /// Its package (crate) name.
    pub name: String,
    /// The version the lock pins.
    pub version: String,
    /// Where it comes from as the lock says (`crates.io`, `git+<url>`);
    /// `None` for a local directory, or for an nshm the app's crates link
    /// through Cargo alone ([`crate::rust_app::nshm_linked_through_cargo`]).
    pub source: Option<String>,
    /// Its `#[native_module]` specifier; its submodules are under it.
    pub module: String,
    /// The directory of the crate the app builds against: its installed
    /// copy, a local nshm's directory, or the crate Cargo resolved; `None`
    /// when not known (an installed copy without a home to find it in).
    pub dir: Option<PathBuf>,
    /// The commit the lock pins of an nshm from Git.
    pub commit: Option<String>,
}

/// The Rust nshm the lock of the app in `dir` pins, by name: what a
/// package built from the app may call into. Nothing without an
/// `nsh.json`.
pub(crate) fn locked_rust(dir: &Path) -> anyhow::Result<Vec<LockedRust>> {
    if nsh_bundler::app_dir::read_optional(&dir.join("nsh.json"))
        .with_context(|| format!("read {}", dir.join("nsh.json").display()))?
        .is_none()
    {
        return Ok(Vec::new());
    }
    let installed = nsh_bundler::nshm::installed_dir();
    Ok(Lock::read(dir)?
        .packages
        .into_iter()
        .filter_map(|p| {
            let source_dir = match (&p.path, &p.dir) {
                (Some(path), _) => Some(dir.join(path)),
                (None, Some(at)) => installed.as_ref().map(|root| root.join(at)),
                (None, None) => None,
            };
            Some(LockedRust {
                module: p.module?,
                name: p.name,
                version: p.version,
                source: p.source,
                dir: source_dir,
                commit: p.commit,
            })
        })
        .collect())
}

/// The version requirements the `nsh.json` of the app in `dir` puts on the
/// nshm it lists, by name: those that have one (`"^1.2"`, not `"*"`).
pub(crate) fn required_versions(dir: &Path) -> anyhow::Result<BTreeMap<String, String>> {
    let Some(text) = nsh_bundler::app_dir::read_optional(&dir.join("nsh.json"))
        .with_context(|| format!("read {}", dir.join("nsh.json").display()))?
    else {
        return Ok(BTreeMap::new());
    };
    let config: serde_json::Value = serde_json::from_str(&text).context("nsh.json is not JSON")?;
    Ok(dep::read_all(&config)?
        .into_iter()
        .filter_map(|d| Some((d.name, d.req?)))
        .collect())
}

/// The tag of the version of `n`, an nshm from Git, when the lock pins
/// another commit than that tag's: hosts report both as the one version,
/// so a package's requirement cannot tell them apart. Read from the
/// repository's clone under `root` (`~/.nsh/nshms`), offline: `None` when
/// it has no such tag, or no clone.
pub(crate) fn untagged_commit(root: &Path, n: &LockedRust) -> Option<String> {
    let Ok(Origin::Git { url, .. }) = Origin::from_lock(n.source.as_deref(), None) else {
        return None;
    };
    let commit = n.commit.as_deref()?;
    let repo = root.join(".git").join(fetch::repo_dir(&url));
    if !repo.is_dir() {
        return None;
    }
    for tag in [format!("v{}", n.version), n.version.clone()] {
        let reference = format!("refs/tags/{tag}^{{commit}}");
        if let Ok(tagged) = fetch::git(
            Some(&repo),
            &["rev-parse", "--verify", "--quiet", &reference],
        ) {
            return (tagged != commit).then_some(tag);
        }
    }
    None
}

/// Refuses `"targets"` on an entry whose nshm has no Rust: its TSX is in
/// the bundle, which is the same on every target.
fn check_targets(resolved: &[Resolved], deps: &[Dep]) -> anyhow::Result<()> {
    for d in deps.iter().filter(|d| !d.targets.is_empty()) {
        if let Some(r) = resolved.iter().find(|r| r.locked.name == d.name)
            && r.manifest.module.is_none()
        {
            bail!(
                "nsh.json: dependencies: {}: \"targets\" chooses where an nshm's Rust is \
                 linked, and {} has none: its TSX is part of the bundle on every target",
                d.name,
                d.name
            );
        }
    }
    Ok(())
}

/// The crates of the Rust nshm in `resolved` linked for `target`
/// ([`linked_for`]); nsh's own linked as nsh's crates are
/// ([`AppCrate::linked_with`]) when `nsh` says where from.
fn rust_crates(
    resolved: &[Resolved],
    deps: &[Dep],
    nsh: Option<&NshOf>,
    target: Option<Os>,
) -> anyhow::Result<Vec<(String, AppCrate)>> {
    let mut own = None;
    let packages: Vec<&Locked> = resolved.iter().map(|r| &r.locked).collect();
    let linked = linked_for(deps, &packages, target);
    resolved
        .iter()
        .filter(|r| r.manifest.module.is_some() && linked.contains(&r.locked.name))
        .map(|r| {
            let features = deps
                .iter()
                .find(|d| d.name == r.locked.name)
                .map(|d| d.features.clone())
                .unwrap_or_default();
            let mut krate =
                AppCrate::new(r.locked.name.clone(), r.dir.clone()).with_features(features);
            if r.own
                && let Some(nsh) = nsh
            {
                let nsh: &Nsh = match &own {
                    Some(n) => n,
                    None => own.insert(nsh()?),
                };
                krate = krate.linked_with(nsh);
            }
            Ok((patch_id(r), krate))
        })
        .collect()
}

/// The nsh the app `app` builds with: where its own crates take nsh's
/// crates from, or this command line's.
fn nsh_of(app: &App) -> anyhow::Result<Nsh> {
    let crates: Vec<AppCrate> = app.own_crates()?.into_iter().map(|(_, c)| c).collect();
    Nsh::for_app(&crates)
}

/// The `[patch]` table that sends the app's dependency on the nshm
/// named `id` (as [`crates`] names it) to its installed copy:
/// `Some(Some(url))` for Git, `Some(None)` for crates.io, `None` for a
/// directory, which the app's crate takes as it is.
pub(crate) fn patch_table(id: &str) -> Option<Option<&str>> {
    if id.contains("://") || id.starts_with("git@") || id.ends_with(".git") {
        Some(Some(id))
    } else if id.contains(['/', '\\', '.']) {
        None
    } else {
        Some(None)
    }
}

/// The app `nsh add` run in `dir` adds to: the nearest directory, `dir`
/// or one above it, with `nsh.json` (as `cargo add` finds `Cargo.toml`).
pub(crate) fn app_dir(dir: &Path) -> anyhow::Result<PathBuf> {
    dir.ancestors()
        .find(|d| d.join("nsh.json").exists())
        .map(Path::to_path_buf)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "this command works on an NSH app, but neither {} nor a directory above it \
                 has nsh.json; run it in the app's directory, or create an app first with \
                 `nsh init`",
                dir.display()
            )
        })
}

/// The app's files a command changes, put back when it fails.
struct Backup {
    files: Vec<(PathBuf, Option<Vec<u8>>)>,
}

impl Backup {
    fn of(paths: &[PathBuf]) -> Self {
        Backup {
            files: paths
                .iter()
                .map(|p| (p.clone(), fs::read(p).ok()))
                .collect(),
        }
    }

    fn add(&mut self, path: &Path) {
        if !self.files.iter().any(|(p, _)| p == path) {
            self.files.push((path.to_owned(), fs::read(path).ok()));
        }
    }

    fn restore(&self) -> anyhow::Result<()> {
        for (path, bytes) in &self.files {
            match bytes {
                Some(bytes) => fs::write(path, bytes)?,
                None => {
                    let _ = fs::remove_file(path);
                }
            }
        }
        Ok(())
    }
}

/// An app: its directory and `nsh.json`.
struct App {
    dir: PathBuf,
    config: serde_json::Value,
}

impl App {
    fn open(cwd: &Path) -> anyhow::Result<Self> {
        let dir = app_dir(cwd)?;
        let path = dir.join("nsh.json");
        let text = nsh_bundler::app_dir::read(&path)
            .with_context(|| format!("can't read {}", path.display()))?;
        let config = serde_json::from_str(&text).context("nsh.json is not JSON")?;
        Ok(App { dir, config })
    }

    /// Writes `deps` as its `"dependencies"`, keeping the order of those
    /// it had.
    fn write_dependencies(&mut self, deps: &[Dep]) -> anyhow::Result<()> {
        let mut map = serde_json::Map::new();
        for d in deps {
            if map.insert(d.name.clone(), d.value()).is_some() {
                bail!("nsh.json: dependencies: {} twice", d.name);
            }
        }
        let object = self
            .config
            .as_object_mut()
            .context("nsh.json is not an object")?;
        if map.is_empty() {
            object.remove("dependencies");
        } else {
            object.insert("dependencies".into(), map.into());
        }
        fs::write(
            self.dir.join("nsh.json"),
            serde_json::to_string_pretty(&self.config)? + "\n",
        )?;
        Ok(())
    }

    /// The directory of its own crate (the first of `"rust"`), if any.
    fn own_crate(&self) -> anyhow::Result<Option<PathBuf>> {
        let first = match self.config.get("rust") {
            Some(serde_json::Value::String(p)) => Some(p.clone()),
            Some(serde_json::Value::Array(ps)) => {
                ps.first().and_then(|p| p.as_str()).map(str::to_owned)
            }
            _ => None,
        };
        first
            .map(|p| {
                dunce::canonicalize(self.dir.join(&p))
                    .with_context(|| format!("nsh.json: \"rust\": no crate at {p}"))
            })
            .transpose()
    }

    /// Its own crates, named by their paths.
    fn own_crates(&self) -> anyhow::Result<Vec<(String, AppCrate)>> {
        let paths: Vec<String> = match self.config.get("rust") {
            Some(serde_json::Value::String(p)) => vec![p.clone()],
            Some(serde_json::Value::Array(ps)) => ps
                .iter()
                .filter_map(|p| p.as_str().map(str::to_owned))
                .collect(),
            _ => Vec::new(),
        };
        paths
            .into_iter()
            .map(|path| {
                let dir = dunce::canonicalize(self.dir.join(&path))
                    .with_context(|| format!("nsh.json: \"rust\": no crate at {path}"))?;
                let package = rust_app::package_name(&dir.join("Cargo.toml"))?;
                Ok((path, AppCrate::new(package, dir)))
            })
            .collect()
    }
}

/// Makes the app's own crate depend on the Rust nshm `r` (`use acme_ui::Gauge`)
/// with `features`, as `cargo add` would; nothing when the app has no crate.
fn depend_from_own_crate(
    app: &App,
    backup: &mut Backup,
    r: &Resolved,
    features: &[String],
) -> anyhow::Result<()> {
    let Some(crate_dir) = app.own_crate()? else {
        return Ok(());
    };
    let manifest = crate_dir.join("Cargo.toml");
    let place = match (&r.origin, &r.locked.commit) {
        (Origin::Git { url, .. }, Some(commit)) => cargo_toml::Place::Git {
            url: url.clone(),
            commit: commit.clone(),
        },
        (Origin::Registry, _) => cargo_toml::Place::Crate {
            version: r.locked.version.clone(),
        },
        _ => cargo_toml::Place::Path {
            path: relative(&crate_dir, &r.dir),
        },
    };
    let dependency = cargo_toml::Dependency {
        place,
        features: features.to_vec(),
    };
    let text = fs::read_to_string(&manifest)?;
    backup.add(&manifest);
    if let Some(new) = cargo_toml::with_dependency(&text, &r.locked.name, &dependency)? {
        fs::write(&manifest, new)?;
    }
    Ok(())
}

/// Says the app needs Rust now, when its nshm bring Rust in, it has no
/// crate of its own and `lock` (before the change) had no Rust nshm.
fn say_rust_needed(app: &App, lock: &Lock, resolved: &[Resolved]) {
    if app.config.get("rust").is_some() || lock.packages.iter().any(|p| p.module.is_some()) {
        return;
    }
    let rust: Vec<&str> = resolved
        .iter()
        .filter(|r| r.manifest.module.is_some())
        .map(|r| r.locked.name.as_str())
        .collect();
    if !rust.is_empty() {
        notice(
            "Note",
            format!(
                "{} {} Rust, so this app now builds with the Rust toolchain (https://rustup.rs)",
                rust.join(", "),
                if rust.len() == 1 { "has" } else { "have" },
            ),
        );
    }
}

/// Checks the app's crates and its Rust nshm together: a clash of
/// packages or modules is reported here, before a build.
fn check_rust(app: &App, resolved: &[Resolved], deps: &[Dep]) -> anyhow::Result<()> {
    let mut all = app.own_crates()?;
    all.extend(rust_crates(resolved, deps, None, None)?);
    if all.len() > 1 {
        rust_app::check_crates(&all)?;
    }
    Ok(())
}

/// `nsh add`: lists the nshm `added` in the `nsh.json` of the app in or
/// above `cwd` (replacing an entry of the same package, whose features it
/// keeps), resolves and locks it anew, and makes the app's own crate
/// depend on it when it has Rust. On an error the app's files are left as
/// they were.
pub(crate) fn add(cwd: &Path, added: Added) -> anyhow::Result<()> {
    let mut app = App::open(cwd)?;
    let mut backup = Backup::of(&[app.dir.join("nsh.json"), app.dir.join(LOCK)]);
    let result = add_to(&mut app, &mut backup, added);
    if result.is_err() {
        backup.restore()?;
    } else if let Ok(exe) = std::env::current_exe() {
        // The next `nsh run` finds the nshm built.
        rust_app::spawn_prebuild(&exe, &app.dir);
    }
    result.map_err(|e| e.context(format!("nsh add: nsh.json and {LOCK} are unchanged")))
}

fn add_to(app: &mut App, backup: &mut Backup, added: Added) -> anyhow::Result<()> {
    let mut net = fetch::Net::new(root()?);
    let mut req = added.req.clone();
    // Its package's name: crates.io's, else what the nshm says it is.
    let name = match (&added.name, &added.origin) {
        (Some(name), _) => name.clone(),
        (None, Origin::Path(p)) => {
            let dir = dunce::canonicalize(app.dir.join(p))
                .with_context(|| format!("no directory {p}"))?;
            manifest::Manifest::read(&dir, p)?.name
        }
        (None, origin) => {
            use fetch::Fetch as _;
            let candidates = net.candidates("", origin)?;
            let wanted = semver::VersionReq::parse(req.as_deref().unwrap_or("*"))?;
            let candidate = candidates
                .iter()
                .filter(|c| c.version.as_ref().is_none_or(|v| wanted.matches(v)))
                .max_by(|a, b| a.version.cmp(&b.version))
                .with_context(|| format!("no version of {} matches {wanted}", origin.describe()))?
                .clone();
            let rel = net.install("", origin, &candidate)?;
            let m = manifest::Manifest::read(&net.root().join(rel), &origin.describe())?;
            m.name
        }
    };
    let mut deps = dep::read_all(&app.config)?;
    let features = match deps.iter().find(|d| d.name == name) {
        Some(listed) => {
            let mut f = listed.features.clone();
            for x in &added.features {
                if !f.contains(x) {
                    f.push(x.clone());
                }
            }
            f
        }
        None => added.features.clone(),
    };
    // Added again, it keeps the targets it was listed for.
    let targets = deps
        .iter()
        .find(|d| d.name == name)
        .map(|d| d.targets.clone())
        .unwrap_or_default();
    let dep = Dep {
        name: name.clone(),
        origin: added.origin.clone(),
        req: req.clone(),
        features: features.clone(),
        targets,
    }
    .with_features(Vec::new())?;
    match deps.iter_mut().find(|d| d.name == name) {
        Some(listed) => *listed = dep,
        None => deps.push(dep),
    }
    let lock = Lock::read(&app.dir)?;
    // `nsh add` again: resolved anew, the newest its requirement accepts.
    let nsh = || nsh_of(app);
    let resolved = resolve::resolve(&app.dir, &deps, &lock, &|n| n == name, &nsh, &mut net)?;
    let this = resolved
        .iter()
        .find(|r| r.locked.name == name)
        .context("the nshm is not resolved")?
        .clone();
    // Listed without a version: what it resolved to, as `cargo add`
    // writes `^0.3.2`. A commit has no version to require; nsh's own nshm
    // has its nsh's.
    let versioned = match &this.origin {
        _ if this.own => true,
        Origin::Registry => true,
        Origin::Git { .. } => this
            .dir
            .file_name()
            .is_some_and(|n| n.to_string_lossy() == this.locked.version),
        Origin::Path(_) => false,
    };
    if req.is_none() && versioned {
        req = Some(format!("^{}", this.locked.version));
        if let Some(listed) = deps.iter_mut().find(|d| d.name == name) {
            listed.req = req.clone();
        }
    }
    if !added.features.is_empty() {
        if this.manifest.module.is_none() {
            bail!("{name} has no Rust, so no Cargo features to turn on");
        }
        let known = cargo_toml::crate_features(&this.dir)?;
        if let Some(unknown) = added.features.iter().find(|f| !known.contains(f)) {
            bail!(
                "`{unknown}` is not a feature of {name} (its features: {})",
                if known.is_empty() {
                    "none".to_owned()
                } else {
                    known.join(", ")
                }
            );
        }
    }
    check_rust(app, &resolved, &deps)?;
    check_targets(&resolved, &deps)?;
    app.write_dependencies(&deps)?;
    write_lock(&app.dir, &lock, &resolved)?;
    if this.manifest.module.is_some() {
        depend_from_own_crate(app, backup, &this, &features)?;
    }
    let from = match &this.origin {
        Origin::Path(p) => p.clone(),
        other => other.describe(),
    };
    status(
        "Added",
        format!("{name} v{} ({from}) to dependencies", this.locked.version),
    );
    let specifiers: Vec<String> = this
        .manifest
        .module
        .iter()
        .chain(this.manifest.exports.keys())
        .map(|s| format!("\"{s}\""))
        .collect();
    if !specifiers.is_empty() {
        status("Import", format!("from {}", specifiers.join(", ")));
    }
    say_rust_needed(app, &lock, &resolved);
    Ok(())
}

/// `nsh remove`: takes the nshm `names` out of the app's `nsh.json` (and
/// its own crate's `[dependencies]`), and locks what is left.
pub(crate) fn remove(cwd: &Path, names: &[String]) -> anyhow::Result<()> {
    let mut app = App::open(cwd)?;
    let mut backup = Backup::of(&[app.dir.join("nsh.json"), app.dir.join(LOCK)]);
    let result = (|| {
        let mut deps = dep::read_all(&app.config)?;
        for name in names {
            if !deps.iter().any(|d| &d.name == name) {
                let listed: Vec<&str> = deps.iter().map(|d| d.name.as_str()).collect();
                bail!(
                    "{name} is not a dependency of the app (its dependencies: {})",
                    if listed.is_empty() {
                        "none".to_owned()
                    } else {
                        listed.join(", ")
                    }
                );
            }
        }
        let lock = Lock::read(&app.dir)?;
        deps.retain(|d| !names.contains(&d.name));
        let mut net = fetch::Net::new(root()?);
        let nsh = || nsh_of(&app);
        let resolved = resolve::resolve(&app.dir, &deps, &lock, &|_| false, &nsh, &mut net)?;
        app.write_dependencies(&deps)?;
        write_lock(&app.dir, &lock, &resolved)?;
        if let Some(crate_dir) = app.own_crate()? {
            let manifest = crate_dir.join("Cargo.toml");
            for name in names {
                let rust = lock
                    .packages
                    .iter()
                    .any(|p| &p.name == name && p.module.is_some());
                // Unless another nshm still brings it in.
                let still = resolved.iter().any(|r| &r.locked.name == name);
                if rust && !still {
                    let text = fs::read_to_string(&manifest)?;
                    if let Some(new) = cargo_toml::without_dependency(&text, name) {
                        backup.add(&manifest);
                        fs::write(&manifest, new)?;
                    }
                }
            }
        }
        for name in names {
            status("Removed", name);
        }
        anyhow::Ok(())
    })();
    if result.is_err() {
        backup.restore()?;
    }
    result
}

/// `nsh update`: raises the app's own crates' requirements on nsh's crates
/// to this nsh and moves their Git pins to it ([`raise_own_crates`],
/// [`pin_own_crates_to_this_nsh`], when no `names` are given), then the
/// requirements in `nsh.json` of nsh's own
/// nshm ([`rust_app::OWN_NSHM`], which come with nsh, so only this nsh's
/// version can be taken) to this nsh's version (`"^0.8"` for nsh 0.8.x) when
/// they do not accept it, then [`relock`]s the nshm `names` (every one when
/// empty). `nsh.json` is restored when that fails.
pub(crate) fn update(cwd: &Path, names: &[String]) -> anyhow::Result<()> {
    let app = App::open(cwd)?;
    let (crates_raised, crates_pinned) = if names.is_empty() {
        (raise_own_crates(&app)?, pin_own_crates_to_this_nsh(&app)?)
    } else {
        (Vec::new(), Vec::new())
    };
    // Written already, so said whatever the nshm do.
    for r in crates_raised {
        status("Raised", r);
    }
    for p in crates_pinned {
        status("Pinned", p);
    }
    update_nshm(cwd, names)
}

/// Raises the requirements on nsh's own crates (nsh-core, nsh-base, …) in
/// the app's own crates' `Cargo.toml` (and their workspace's) to this nsh's
/// version when they do not accept it: those crates come with nsh, so only
/// this nsh's version can be built, as with nsh's own nshm in `nsh.json`.
/// What changed, as `path: name old -> new`.
fn raise_own_crates(app: &App) -> anyhow::Result<Vec<String>> {
    let mut version = semver::Version::parse(rust_app::VERSION).context("nsh's own version")?;
    version.pre = semver::Prerelease::EMPTY;
    let mut raised = Vec::new();
    for manifest in own_manifests(app)? {
        let text = fs::read_to_string(&manifest)?;
        if let Some((new, changes)) =
            cargo_toml::with_nsh_raised(&text, rust_app::NSH_CRATES, &version)
        {
            fs::write(&manifest, new)?;
            let shown = shown_manifest(app, &manifest);
            raised.extend(changes.into_iter().map(|c| format!("{c} ({shown})")));
        }
    }
    Ok(raised)
}

/// `manifest` relative to the app's directory, for messages.
fn shown_manifest(app: &App, manifest: &Path) -> String {
    let base = dunce::canonicalize(&app.dir).unwrap_or(app.dir.clone());
    manifest
        .strip_prefix(&base)
        .unwrap_or(manifest)
        .display()
        .to_string()
}

/// Points the app's own crates that take nsh's crates from Git at the
/// revision this `nsh` was built from, the one it was released with
/// (#6516): a stale `rev` or release tag in their `Cargo.toml` is rewritten
/// ([`cargo_toml::with_nsh_rev`]), and the revision Cargo locked for a
/// moving one (`tag = "nightly"`, a branch) is moved with
/// `cargo update -p nsh-core --precise`, so upgrading nsh and running
/// `nsh update` is all an app needs. What changed, as with
/// [`raise_own_crates`]. Nothing for a build without a known revision.
fn pin_own_crates_to_this_nsh(app: &App) -> anyhow::Result<Vec<String>> {
    pin_own_crates_to(app, env!("NSH_GIT_SHA_FULL"))
}

/// [`pin_own_crates_to_this_nsh`] for the revision `built`, for tests.
fn pin_own_crates_to(app: &App, built: &str) -> anyhow::Result<Vec<String>> {
    if built == "unknown" || built.len() != 40 {
        return Ok(Vec::new());
    }
    let mut version = semver::Version::parse(rust_app::VERSION).context("nsh's own version")?;
    version.pre = semver::Prerelease::EMPTY;
    let short = &built[..7];
    let mut changed = Vec::new();
    let manifests = own_manifests(app)?;
    for manifest in &manifests {
        let text = fs::read_to_string(manifest)?;
        if let Some((new, changes)) =
            cargo_toml::with_nsh_rev(&text, rust_app::NSH_CRATES, built, &version.to_string())
        {
            fs::write(manifest, new)?;
            let shown = shown_manifest(app, manifest);
            changed.extend(changes.into_iter().map(|c| format!("{c} ({shown})")));
        }
    }
    // Each workspace's lock, once: a member's is its workspace root's.
    let mut done: Vec<PathBuf> = Vec::new();
    for manifest in &manifests {
        let Some(dir) = manifest.parent() else {
            continue;
        };
        let base = dunce::canonicalize(&app.dir).unwrap_or(app.dir.clone());
        // Within the app: a lock above it is another project's.
        let Some(lock) = dir
            .ancestors()
            .take_while(|d| d.starts_with(&base))
            .map(|d| d.join("Cargo.lock"))
            .find(|l| l.is_file())
        else {
            continue;
        };
        if done.contains(&lock) {
            continue;
        }
        done.push(lock.clone());
        let Some(locked) = locked_git_nsh_core(&fs::read_to_string(&lock)?) else {
            continue;
        };
        if locked == built {
            continue;
        }
        // Check the rewritten manifests (not the stale Cargo.lock) for any
        // remaining `rev` pin that `with_nsh_rev` does not rewrite (such as a
        // `[dependencies.nsh-core]` subtable) so Cargo is not asked to override
        // an unrewritten pin.
        let lock_dir = lock.parent().unwrap_or(dir);
        let stale = manifests
            .iter()
            .filter(|m| m.starts_with(lock_dir))
            .find_map(|m| {
                let text = fs::read_to_string(m).ok()?;
                cargo_toml::stale_nsh_rev(&text, rust_app::NSH_CRATES, built)
                    .map(|crate_name| (m.clone(), crate_name))
            });
        if let Some((stale_manifest, crate_name)) = stale {
            let shown = shown_manifest(app, &stale_manifest);
            crate::ui::warn(format!(
                "{shown} pins {crate_name} by `rev`; set it to `rev = \"{built}\"`"
            ));
            continue;
        }
        let shown = shown_manifest(app, &lock);
        let output = rust_app::cargo_command()
            .args(["update", "-p", "nsh-core", "--precise", built])
            .current_dir(dir)
            .output()
            .context("running cargo update")?;
        if !output.status.success() {
            crate::ui::warn(format!(
                "could not move nsh-core in {shown} to this nsh's revision {short}: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
            continue;
        }
        changed.push(format!(
            "nsh {} -> {short} ({shown})",
            locked.get(..7).unwrap_or(&locked)
        ));
    }
    Ok(changed)
}

/// The commit `Cargo.lock` (its text `lock`) locks nsh-core at when it
/// takes it from Git.
fn locked_git_nsh_core(lock: &str) -> Option<String> {
    lock.split("[[package]]").find_map(|package| {
        let field = |key: &str| {
            package.lines().find_map(|l| {
                l.trim()
                    .strip_prefix(key)
                    .and_then(|v| v.trim_start().strip_prefix('='))
                    .map(|v| v.trim().trim_matches('"').to_owned())
            })
        };
        if field("name").as_deref() != Some("nsh-core") {
            return None;
        }
        let source = field("source")?;
        let (_, commit) = source.strip_prefix("git+")?.rsplit_once('#')?;
        Some(commit.to_owned())
    })
}

/// The `Cargo.toml` of the app's own crates, and of the workspaces above
/// them whose dependencies they may take (`nsh-core.workspace = true`).
fn own_manifests(app: &App) -> anyhow::Result<Vec<PathBuf>> {
    let mut manifests: Vec<PathBuf> = Vec::new();
    let dirs: Vec<PathBuf> = app
        .own_crates()?
        .into_iter()
        .map(|(path, _)| app.dir.join(path))
        .collect();
    for dir in dirs {
        let dir = dunce::canonicalize(&dir).unwrap_or(dir);
        let manifest = dir.join("Cargo.toml");
        if !manifests.contains(&manifest) {
            manifests.push(manifest.clone());
        }
        // `nsh-core.workspace = true` takes the workspace's requirement.
        // A crate that is its own workspace has none above it.
        let is_root = |m: &Path| {
            fs::read_to_string(m).is_ok_and(|t| {
                t.lines()
                    .map(str::trim)
                    .any(|l| l == "[workspace]" || l.starts_with("[workspace."))
            })
        };
        if !is_root(&manifest)
            && let Some(root) = dir
                .ancestors()
                .skip(1)
                .map(|d| d.join("Cargo.toml"))
                .find(|m| is_root(m))
            && !manifests.contains(&root)
        {
            manifests.push(root);
        }
    }
    Ok(manifests)
}

/// The nshm part of [`update`].
fn update_nshm(cwd: &Path, names: &[String]) -> anyhow::Result<()> {
    let mut app = App::open(cwd)?;
    let mut deps = dep::read_all(&app.config)?;
    let version = semver::Version::parse(rust_app::VERSION).context("nsh's own version")?;
    let wanted = format!("^{}.{}", version.major, version.minor);
    let mut raised = Vec::new();
    for d in &mut deps {
        if (names.is_empty() || names.contains(&d.name))
            && rust_app::OWN_NSHM.contains(&d.name.as_str())
            && d.origin == Origin::Registry
            && !d.version_req().matches(&version)
        {
            raised.push(format!(
                "{} {} -> {wanted}",
                d.name,
                d.req.as_deref().unwrap_or("*")
            ));
            d.req = Some(wanted.clone());
        }
    }
    if raised.is_empty() {
        let result = relock(cwd, names);
        if result.is_ok()
            && let Ok(exe) = std::env::current_exe()
        {
            rust_app::spawn_prebuild(&exe, &app.dir);
        }
        return result;
    }
    let config = app.dir.join("nsh.json");
    let original = fs::read(&config)?;
    app.write_dependencies(&deps)?;
    let result = relock(cwd, names);
    if result.is_err() {
        fs::write(&config, original)?;
    } else {
        for r in raised {
            status("Raised", r);
        }
        if let Ok(exe) = std::env::current_exe() {
            rust_app::spawn_prebuild(&exe, &app.dir);
        }
    }
    result
}

/// Resolves the nshm `names` (every one when empty) anew, to the newest
/// versions the app's and the nshm's requirements accept, and locks them,
/// as `cargo update` does; `nsh.json` stays as it is.
fn relock(cwd: &Path, names: &[String]) -> anyhow::Result<()> {
    let app = App::open(cwd)?;
    let mut backup = Backup::of(&[app.dir.join(LOCK)]);
    let result = (|| {
        let deps = dep::read_all(&app.config)?;
        let lock = Lock::read(&app.dir)?;
        for name in names {
            if !lock.packages.iter().any(|p| &p.name == name)
                && !deps.iter().any(|d| &d.name == name)
            {
                bail!("{name} is not an nshm of the app");
            }
        }
        let mut net = fetch::Net::new(root()?);
        let resolved = resolve::resolve(
            &app.dir,
            &deps,
            &lock,
            &|n| names.is_empty() || names.iter().any(|x| x == n),
            &|| nsh_of(&app),
            &mut net,
        )?;
        check_rust(&app, &resolved, &deps)?;
        write_lock(&app.dir, &lock, &resolved)?;
        let mut changed = false;
        for r in &resolved {
            let old = lock.packages.iter().find(|p| p.name == r.locked.name);
            match old {
                Some(old) if old.version == r.locked.version && old.commit == r.locked.commit => {}
                Some(old) => {
                    changed = true;
                    status(
                        "Upgrading",
                        format!(
                            "{} v{} -> v{}",
                            r.locked.name, old.version, r.locked.version
                        ),
                    );
                }
                None => {
                    changed = true;
                    status("Adding", format!("{} v{}", r.locked.name, r.locked.version));
                }
            }
            // The app's crate takes the new version too.
            if r.manifest.module.is_some()
                && deps.iter().any(|d| d.name == r.locked.name)
                && old.is_some_and(|o| o.version != r.locked.version || o.commit != r.locked.commit)
            {
                let features = deps
                    .iter()
                    .find(|d| d.name == r.locked.name)
                    .map(|d| d.features.clone())
                    .unwrap_or_default();
                depend_from_own_crate(&app, &mut backup, r, &features)?;
            }
        }
        for old in &lock.packages {
            if !resolved.iter().any(|r| r.locked.name == old.name) {
                changed = true;
                status("Removing", format!("{} v{}", old.name, old.version));
            }
        }
        if !changed {
            status(
                "Locked",
                "every nshm is at the newest version its requirements accept",
            );
        }
        anyhow::Ok(())
    })();
    if result.is_err() {
        backup.restore()?;
    }
    result
}

/// The executable of the platform `name` that a platform nshm of the app
/// in or above `cwd` provides, built when it is not: `None` when no nshm of
/// the app provides it.
///
/// The nshm is built from a copy in the app's `.nsh/platforms/<name>`, so
/// its build (its `Cargo.lock` and `target/`) stays the app's and the
/// installed copy every app shares stays as it was.
pub(crate) fn platform_program(cwd: &Path, name: &str) -> anyhow::Result<Option<PathBuf>> {
    let Ok(app) = App::open(cwd) else {
        return Ok(None);
    };
    if app.config.get("dependencies").is_none() {
        return Ok(None);
    }
    let resolved = ensure(&app.dir, &app.config, &|| nsh_of(&app))?;
    let Some(r) = resolved
        .iter()
        .find(|r| r.manifest.platform.as_deref() == Some(name))
    else {
        return Ok(None);
    };
    let build = app.dir.join(".nsh/platforms").join(name);
    let stamp = build.join(".nshm");
    let at = format!("{}@{}", r.locked.name, r.dir.display());
    if fs::read_to_string(&stamp).ok().as_deref() != Some(at.as_str()) {
        let _ = fs::remove_dir_all(&build);
        copy_dir(&r.dir, &build)?;
        fs::write(&stamp, &at)?;
    }
    own_workspace(&build.join("Cargo.toml"))?;
    let bin = format!("{}{name}", crate::platforms::PREFIX);
    status(
        "Building",
        format!("platform {name} ({} v{})", r.locked.name, r.locked.version),
    );
    let ok = rust_app::cargo_command()
        .args([
            "build",
            "--release",
            "--quiet",
            "--bin",
            &bin,
            "--manifest-path",
        ])
        .arg(build.join("Cargo.toml"))
        .status()
        .context("running cargo (is Rust installed?)")?
        .success();
    if !ok {
        bail!(
            "{} could not build the platform {name} (its binary `{bin}`)",
            r.locked.name
        );
    }
    let program = build
        .join("target/release")
        .join(format!("{bin}{}", std::env::consts::EXE_SUFFIX));
    if !program.is_file() {
        bail!(
            "{}: no {} after the build",
            r.locked.name,
            program.display()
        );
    }
    Ok(Some(program))
}

/// Makes the manifest at `path` the root of its own workspace: the copy in
/// `.nsh/platforms/<name>` lies inside the app's directory, and a Rust app's
/// `Cargo.toml` is a workspace root, which Cargo would take the copy to be
/// an undeclared member of. A platform from Git or a directory often has its
/// own `[workspace]`; one from crates.io never does, as `cargo package` drops
/// it from the manifest it publishes.
fn own_workspace(path: &Path) -> anyhow::Result<()> {
    let manifest =
        fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let has_workspace = manifest.lines().any(|line| {
        let line = line.trim_start();
        line.starts_with("[workspace]") || line.starts_with("[workspace.")
    });
    if !has_workspace {
        fs::write(path, format!("{manifest}\n[workspace]\n"))
            .with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(())
}

/// Copies the directory `from` to `to`, without its `target/`, `.git/` and
/// `.nsh/`: a platform nshm in a directory above the app (an example app in
/// the platform's repository, `{ "path": "../.." }`) holds the copy itself in
/// the app's `.nsh/platforms`.
fn copy_dir(from: &Path, to: &Path) -> anyhow::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let path = entry.path();
        let dest = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            if ["target", ".git", ".nsh"]
                .iter()
                .any(|n| entry.file_name() == *n)
            {
                continue;
            }
            copy_dir(&path, &dest)?;
        } else if kind.is_file() {
            fs::copy(&path, &dest).with_context(|| format!("copying {}", path.display()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_leave_builds_out() {
        let root = std::env::temp_dir().join(format!("nsh-copy-dir-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let from = root.join("platform");
        for dir in [
            "src",
            "target/release",
            ".git",
            "examples/app/.nsh/platforms/x",
        ] {
            fs::create_dir_all(from.join(dir)).unwrap();
        }
        fs::write(from.join("src/main.rs"), "fn main() {}").unwrap();
        fs::write(from.join("examples/app/nsh.json"), "{}").unwrap();
        // The app's copy lies inside the platform it copies.
        copy_dir(&from, &from.join("examples/app/.nsh/platforms/x")).unwrap();
        let to = from.join("examples/app/.nsh/platforms/x");
        assert!(to.join("src/main.rs").is_file());
        assert!(to.join("examples/app/nsh.json").is_file());
        assert!(!to.join("target").exists());
        assert!(!to.join(".git").exists());
        assert!(!to.join("examples/app/.nsh").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    /// A platform from crates.io, built inside a Rust app's workspace,
    /// builds on its own (Cargo's own check, not only the manifest's text).
    #[test]
    fn a_platform_copy_is_its_own_workspace() {
        let root = std::env::temp_dir().join(format!("nsh-own-workspace-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let app = root.join("app");
        let build = app.join(".nsh/platforms/x");
        fs::create_dir_all(app.join("src")).unwrap();
        fs::create_dir_all(build.join("src")).unwrap();
        fs::write(
            app.join("Cargo.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n",
        )
        .unwrap();
        fs::write(app.join("src/lib.rs"), "").unwrap();
        let platform =
            "[package]\nname = \"nsh-platform-x\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
        fs::write(build.join("Cargo.toml"), platform).unwrap();
        fs::write(build.join("src/main.rs"), "fn main() {}").unwrap();
        let metadata = || {
            rust_app::cargo_command()
                .args([
                    "metadata",
                    "--no-deps",
                    "--offline",
                    "--format-version",
                    "1",
                    "--manifest-path",
                ])
                .arg(build.join("Cargo.toml"))
                .output()
                .unwrap()
                .status
                .success()
        };
        assert!(!metadata(), "Cargo takes the copy into the app's workspace");
        own_workspace(&build.join("Cargo.toml")).unwrap();
        assert!(metadata());
        // Once is enough: a second build leaves the manifest as it is.
        let once = fs::read_to_string(build.join("Cargo.toml")).unwrap();
        own_workspace(&build.join("Cargo.toml")).unwrap();
        assert_eq!(fs::read_to_string(build.join("Cargo.toml")).unwrap(), once);
        // A platform's own workspace stays as it is.
        let ws = format!("{platform}\n[workspace]\nmembers = [\"crates/*\"]\n");
        fs::write(build.join("Cargo.toml"), &ws).unwrap();
        own_workspace(&build.join("Cargo.toml")).unwrap();
        assert_eq!(fs::read_to_string(build.join("Cargo.toml")).unwrap(), ws);
        fs::remove_dir_all(&root).unwrap();
    }

    /// What each target links: the entries for it and what they depend
    /// on; a package another linked one needs is linked everywhere it is.
    #[test]
    fn targets_choose_what_is_linked() {
        let deps = dep::read_all(&serde_json::json!({ "dependencies": {
            "nsh-extra": { "version": "^0.6", "targets": ["macos", "ios", "android"] },
            "acme-charts": { "version": "^1", "targets": ["web"] },
            "acme-ui": "^1"
        } }))
        .unwrap();
        let package = |name: &str, dependencies: &[&str]| Locked {
            name: name.into(),
            version: "1.0.0".into(),
            source: Some("crates.io".into()),
            path: None,
            commit: None,
            checksum: None,
            dir: None,
            module: Some(name.into()),
            exports: Default::default(),
            platform: None,
            dependencies: dependencies.iter().map(|d| (*d).to_owned()).collect(),
        };
        let lock = [
            package("acme-charts", &["acme-plot"]),
            package("acme-plot", &[]),
            package("acme-ui", &["acme-icons"]),
            package("acme-icons", &[]),
            package("nsh-extra", &[]),
        ];
        let packages: Vec<&Locked> = lock.iter().collect();
        let linked =
            |target| -> Vec<String> { linked_for(&deps, &packages, target).into_iter().collect() };
        assert_eq!(
            linked(Some(Os::Ios)),
            ["acme-icons", "acme-ui", "nsh-extra"]
        );
        assert_eq!(
            linked(Some(Os::Web)),
            ["acme-charts", "acme-icons", "acme-plot", "acme-ui"]
        );
        assert_eq!(linked(Some(Os::Linux)), ["acme-icons", "acme-ui"]);
        assert_eq!(linked(None).len(), 5);
        // An nshm a linked one depends on is linked, whatever the app's
        // own entry for it says.
        let deps = dep::read_all(&serde_json::json!({ "dependencies": {
            "acme-ui": "^1",
            "acme-icons": { "version": "^1", "targets": ["ios"] }
        } }))
        .unwrap();
        assert!(linked_for(&deps, &packages, Some(Os::Web)).contains("acme-icons"));
    }

    /// `nsh.lock` is the same on every target; what a target leaves out is
    /// read from it with `nsh.json`'s entries.
    #[test]
    fn left_out_reads_the_lock() {
        let app = std::env::temp_dir().join(format!("nsh-left-out-{}", std::process::id()));
        let _ = fs::remove_dir_all(&app);
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("App.tsx"), "").unwrap();
        fs::write(
            app.join("nsh.json"),
            r#"{ "dependencies": {
                "nsh-extra": { "version": "^0.6", "features": ["speech"], "targets": ["macos", "ios"] },
                "acme-ui": { "github": "acme/ui", "version": "^1" }
            } }"#,
        )
        .unwrap();
        let entry = app.join("App.tsx");
        // No lock yet: nothing to leave out.
        assert!(left_out(&entry, Some(Os::Web)).unwrap().is_empty());
        fs::write(
            app.join(LOCK),
            r#"{ "version": 2, "packages": [
                { "name": "acme-ui", "version": "1.0.0", "source": "git+https://github.com/acme/ui", "exports": { "acme-ui": "index.tsx" } },
                { "name": "nsh-extra", "version": "0.7.0", "source": "crates.io", "module": "nsh-extra" }
            ] }"#,
        )
        .unwrap();
        assert_eq!(left_out(&entry, Some(Os::Web)).unwrap(), ["nsh-extra"]);
        assert!(left_out(&entry, Some(Os::MacOs)).unwrap().is_empty());
        assert!(left_out(&entry, None).unwrap().is_empty());
        fs::remove_dir_all(&app).unwrap();
    }

    #[test]
    fn left_out_reports_an_unreadable_config() {
        let app =
            std::env::temp_dir().join(format!("nsh-left-out-unreadable-{}", std::process::id()));
        let _ = fs::remove_dir_all(&app);
        fs::create_dir_all(&app).unwrap();
        let entry = app.join("App.tsx");
        fs::write(&entry, "").unwrap();
        fs::write(app.join("nsh.json"), b"{ \"name\": \"Caf\xe9\" }").unwrap();
        let error = left_out(&entry, None).unwrap_err();
        assert!(format!("{error:#}").contains("nsh.json"), "{error:#}");
        fs::remove_dir_all(&app).unwrap();
    }

    #[test]
    fn add_finds_the_app_above() {
        let root = std::env::temp_dir().join(format!("nsh-app-dir-{}", std::process::id()));
        let src = root.join("app/src/ui");
        fs::create_dir_all(&src).unwrap();
        fs::write(root.join("app/nsh.json"), "{}").unwrap();
        assert_eq!(app_dir(&src).unwrap(), root.join("app"));
        let err = app_dir(&root).unwrap_err().to_string();
        assert!(err.contains("nsh init"), "{err}");
        assert!(!err.contains("os error"), "{err}");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn failed_remove_preserves_utf16_config() {
        let app = std::env::temp_dir().join(format!("nsh-remove-utf16-{}", std::process::id()));
        fs::create_dir_all(&app).unwrap();
        for little_endian in [true, false] {
            let config: Vec<u8> = "\u{feff}{ \"name\": \"Demo\" }\n"
                .encode_utf16()
                .flat_map(|unit| {
                    if little_endian {
                        unit.to_le_bytes()
                    } else {
                        unit.to_be_bytes()
                    }
                })
                .collect();
            fs::write(app.join("nsh.json"), &config).unwrap();
            let err = remove(&app, &["not-installed".into()])
                .unwrap_err()
                .to_string();
            assert!(err.contains("not-installed is not a dependency"), "{err}");
            assert_eq!(fs::read(app.join("nsh.json")).unwrap(), config);
            assert!(!app.join(LOCK).exists());
        }
        fs::remove_dir_all(&app).unwrap();
    }

    #[test]
    fn workspace_patches_follow_the_origin() {
        assert_eq!(
            patch_table("https://github.com/acme/ui"),
            Some(Some("https://github.com/acme/ui"))
        );
        assert_eq!(patch_table("nsh-omarchy"), Some(None));
        assert_eq!(patch_table("../ui"), None);
    }

    /// A TSX nshm from a Git repository, end to end: added by URL, listed
    /// with the version its newest tag has, installed once under
    /// `NSH_HOME`, locked, upgraded, removed.
    #[test]
    fn a_tsx_nshm_from_git_is_added_locked_and_removed() {
        if fetch::git(None, &["--version"]).is_err() {
            return;
        }
        let base = std::env::temp_dir().join(format!("nsh-nshm-e2e-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let repo = base.join("acme-ui");
        let app = base.join("app");
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("nsh.json"), "{ \"name\": \"Demo\" }\n").unwrap();
        let git = |args: &[&str]| fetch::git(Some(&repo), args).unwrap();
        let commit = |version: &str| {
            fs::write(
                repo.join("src/index.tsx"),
                format!("export const version = {version:?};\n"),
            )
            .unwrap();
            fs::write(
                repo.join("nsh.json"),
                format!(
                    r#"{{ "name": "acme-ui", "version": "{version}", "exports": {{ "acme-ui": "src/index.tsx" }} }}"#
                ),
            )
            .unwrap();
            git(&["add", "."]);
            git(&[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                version,
            ]);
            git(&["tag", &format!("v{version}")]);
        };
        git(&["init", "-q", "-b", "main"]);
        commit("1.0.0");
        // SAFETY: tests of this crate that read NSH_HOME run in this one test.
        unsafe { std::env::set_var("NSH_HOME", base.join("home")) };
        let url = format!("file://{}", repo.display());
        add(
            &app,
            Added::parse(Some(url.clone()), None, None, None, Vec::new()).unwrap(),
        )
        .unwrap();
        let config: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(app.join("nsh.json")).unwrap()).unwrap();
        assert_eq!(config["dependencies"]["acme-ui"]["git"], url);
        assert_eq!(config["dependencies"]["acme-ui"]["version"], "^1.0.0");
        let lock = Lock::read(&app).unwrap();
        assert_eq!(lock.packages[0].version, "1.0.0");
        let installed = base
            .join("home/nshms")
            .join(lock.packages[0].dir.as_ref().unwrap());
        assert!(
            installed.join("src/index.tsx").is_file(),
            "{}",
            installed.display()
        );
        // The bundler finds its TSX from the lock.
        let exports = nsh_bundler::nshm::exports(&app).unwrap();
        assert_eq!(exports[0].0, "acme-ui");
        assert!(exports[0].1.starts_with(&installed));
        // A build with the lock in place reads nothing new: unchanged.
        let again = crates(&app, &config, &|| Ok(Nsh::Registry), None).unwrap();
        assert!(again.is_empty(), "a TSX nshm is no crate");
        assert_eq!(Lock::read(&app).unwrap(), lock);
        // Its TSX is in the bundle of every target: no targets to choose.
        let mut targeted = config.clone();
        targeted["dependencies"]["acme-ui"]["targets"] = serde_json::json!(["web"]);
        let err = crates(&app, &targeted, &|| Ok(Nsh::Registry), Some(Os::Web))
            .unwrap_err()
            .to_string();
        assert!(err.contains("acme-ui has none"), "{err}");
        // A new version within the requirement: `nsh update` takes it.
        commit("1.1.0");
        update(&app, &[]).unwrap();
        assert_eq!(Lock::read(&app).unwrap().packages[0].version, "1.1.0");
        assert!(
            base.join("home/nshms")
                .join(repo_rel(&url))
                .join("1.0.0")
                .is_dir()
        );
        remove(&app, &["acme-ui".into()]).unwrap();
        let config: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(app.join("nsh.json")).unwrap()).unwrap();
        assert!(config.get("dependencies").is_none());
        assert!(Lock::read(&app).unwrap().packages.is_empty());
        assert!(remove(&app, &["acme-ui".into()]).is_err());
        // SAFETY: as above.
        unsafe { std::env::remove_var("NSH_HOME") };
        fs::remove_dir_all(&base).unwrap();
    }

    fn repo_rel(url: &str) -> String {
        fetch::repo_dir(url)
    }

    #[test]
    fn pin_own_crates_updates_cargo_lock_after_rewriting_rev() {
        if fetch::git(None, &["--version"]).is_err() {
            return;
        }
        let base =
            std::env::temp_dir().join(format!("nsh-pin-own-crates-lock-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        // Keep %20 literal in the repository name. On Unix a backslash is also
        // part of the name.
        let repo = base.join(if cfg!(unix) {
            r"nsh%20re\po"
        } else {
            "nsh%20repo"
        });
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::write(
            repo.join("Cargo.toml"),
            "[package]\nname = \"nsh-core\"\nversion = \"0.10.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        fs::write(repo.join("src/lib.rs"), "pub fn v() -> u32 { 1 }\n").unwrap();
        let git = |args: &[&str]| fetch::git(Some(&repo), args).unwrap();
        git(&["init", "-q", "-b", "main"]);
        git(&["add", "."]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "c1",
        ]);
        let c1 = git(&["rev-parse", "HEAD"]).trim().to_owned();
        fs::write(repo.join("src/lib.rs"), "pub fn v() -> u32 { 2 }\n").unwrap();
        git(&["add", "."]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "c2",
        ]);
        let c2 = git(&["rev-parse", "HEAD"]).trim().to_owned();
        let url = url::Url::from_file_path(&repo).unwrap();

        // Case 1: inline `rev` rewritten by `with_nsh_rev` must also update Cargo.lock.
        let app_dir = base.join("app-inline");
        let native = app_dir.join("native");
        fs::create_dir_all(native.join("src")).unwrap();
        fs::write(
            app_dir.join("nsh.json"),
            r#"{ "name": "Demo", "rust": "native" }"#,
        )
        .unwrap();
        fs::write(
            native.join("Cargo.toml"),
            format!(
                "[package]\nname = \"demo-native\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nnsh-core = {{ git = \"{url}\", rev = \"{c1}\" }}\n"
            ),
        )
        .unwrap();
        fs::write(
            native.join("src/lib.rs"),
            "pub fn f() -> u32 { nsh_core::v() }\n",
        )
        .unwrap();
        let status = rust_app::cargo_command()
            .args(["generate-lockfile"])
            .current_dir(&native)
            .output()
            .unwrap();
        assert!(
            status.status.success(),
            "{}",
            String::from_utf8_lossy(&status.stderr)
        );

        let app = App::open(&app_dir).unwrap();
        let changed = pin_own_crates_to(&app, &c2).unwrap();
        let manifest = fs::read_to_string(native.join("Cargo.toml")).unwrap();
        assert!(manifest.contains(&format!("rev = \"{c2}\"")), "{manifest}");
        let lock = fs::read_to_string(native.join("Cargo.lock")).unwrap();
        assert!(
            lock.contains(&format!("?rev={c2}#{c2}")),
            "expected Cargo.lock to move to {c2}, got:\n{lock}"
        );
        assert!(
            changed.iter().any(|c| c.contains("Cargo.lock")),
            "expected Cargo.lock change entry, got {changed:?}"
        );

        // Case 2: an unrewritten subtable `[dependencies.nsh-core]` rev pin
        // must not run `cargo update --precise` and corrupt Cargo.lock.
        let app_sub = base.join("app-subtable");
        let native_sub = app_sub.join("native");
        fs::create_dir_all(native_sub.join("src")).unwrap();
        fs::write(
            app_sub.join("nsh.json"),
            r#"{ "name": "Demo", "rust": "native" }"#,
        )
        .unwrap();
        fs::write(
            native_sub.join("Cargo.toml"),
            format!(
                "[package]\nname = \"demo-sub\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies.nsh-core]\ngit = \"{url}\"\nrev = \"{c1}\"\n"
            ),
        )
        .unwrap();
        fs::write(
            native_sub.join("src/lib.rs"),
            "pub fn f() -> u32 { nsh_core::v() }\n",
        )
        .unwrap();
        let status = rust_app::cargo_command()
            .args(["generate-lockfile"])
            .current_dir(&native_sub)
            .output()
            .unwrap();
        assert!(
            status.status.success(),
            "{}",
            String::from_utf8_lossy(&status.stderr)
        );

        let app_sub_open = App::open(&app_sub).unwrap();
        let changed_sub = pin_own_crates_to(&app_sub_open, &c2).unwrap();
        assert!(changed_sub.is_empty(), "{changed_sub:?}");
        let lock_sub = fs::read_to_string(native_sub.join("Cargo.lock")).unwrap();
        assert!(
            lock_sub.contains(&format!("?rev={c1}#{c1}")),
            "expected Cargo.lock to stay untouched at {c1}, got:\n{lock_sub}"
        );

        fs::remove_dir_all(&base).unwrap();
    }
}
