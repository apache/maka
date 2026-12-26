//! The app's crates and nsh's: where they come from, their dependencies and how they are retargeted.

use super::*;

/// A crate of the app (`nsh.json` `"rust"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AppCrate {
    /// Its package name (`gallery-native`).
    pub(super) package: String,
    /// Its directory.
    pub(super) dir: PathBuf,
    /// The Cargo features the app turns on (an nshm's `"features"` in
    /// `nsh.json`): the modules of it the app uses.
    pub(super) features: Vec<String>,
    /// How the app links it.
    pub(super) link: Link,
}

/// How the app links one of its crates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Link {
    /// `nsh.json` lists it, in `"rust"` or `"dependencies"`.
    Listed,
    /// An nshm one of the app's crates depends on through Cargo
    /// ([`cargo_nshm`]). Its features are the ones those crates turn on,
    /// so the generated crates ask for none, its defaults included. It is
    /// in a directory (`None`), or where `source`, the keys of its
    /// dependency line (`version = "0.6.1"`, `git = "…", branch = "main"`),
    /// says: the copy Cargo gives the app's crates, which the generated
    /// crates then share.
    Cargo(Option<String>),
    /// One of nsh's own nshm ([`OWN_NSHM`]) that nsh's version of it
    /// stands for: linked from where the workspace takes nsh's crates, with
    /// the keys of [`Nsh::keys`], so it shares their `nsh-core`. The crate's
    /// `dir` is a copy to read it from.
    Nsh(String),
}

impl AppCrate {
    /// The crate `package` in `dir`.
    pub(crate) fn new(package: String, dir: PathBuf) -> AppCrate {
        AppCrate {
            package,
            dir,
            features: Vec::new(),
            link: Link::Listed,
        }
    }

    /// The same crate with `features` on.
    pub(crate) fn with_features(mut self, features: Vec<String>) -> AppCrate {
        self.features = features;
        self
    }

    /// The same crate, one of nsh's own nshm ([`OWN_NSHM`]), linked from
    /// where `nsh` takes nsh's crates ([`Link::Nsh`]).
    pub(crate) fn linked_with(mut self, nsh: &Nsh) -> AppCrate {
        self.link = Link::Nsh(nsh.keys(&self.package));
        self
    }

    /// Whether the app links it from where `nsh.json` lists it, rather than
    /// as one of the app's crates depends on it through Cargo
    /// ([`cargo_nshm`]) or as nsh's own ([`Link::Nsh`]).
    pub(crate) fn is_listed(&self) -> bool {
        self.link == Link::Listed
    }

    /// Whether Cargo takes it from a registry or Git rather than a
    /// directory, or it is nsh's own: none of the app's code to watch or
    /// debug.
    pub(super) fn is_fetched(&self) -> bool {
        matches!(self.link, Link::Cargo(Some(_)) | Link::Nsh(_))
    }

    /// Whether it is one of nsh's own nshm ([`Link::Nsh`]).
    pub(crate) fn is_nsh(&self) -> bool {
        matches!(self.link, Link::Nsh(_))
    }

    /// What links it, for the comments of the generated code.
    pub(super) fn origin(&self) -> &'static str {
        match self.link {
            Link::Listed => "nsh.json \"rust\"",
            Link::Cargo(_) => "a Cargo dependency of the app's crates",
            Link::Nsh(_) => "nsh.json \"dependencies\", from nsh",
        }
    }

    /// Its package name.
    pub(crate) fn package(&self) -> &str {
        &self.package
    }

    /// Its directory.
    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    /// `cargo <subcommand>` for this crate, run in its directory: its own
    /// workspace and target directory, as `cargo` there would use.
    pub(crate) fn cargo(&self, subcommand: &str) -> Command {
        let mut cmd = cargo_command();
        cmd.arg(subcommand)
            .arg("--manifest-path")
            .arg(self.dir.join("Cargo.toml"))
            .current_dir(&self.dir);
        cmd
    }

    /// Whether the crate ships an SVG file under its `assets/` directory,
    /// which its `assets!()` builds only with nsh-core's `svg` feature.
    pub(crate) fn ships_svgs(&self) -> bool {
        fn ships(dir: &Path) -> bool {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return false;
            };
            entries.filter_map(Result::ok).any(|entry| {
                let path = entry.path();
                path.is_dir() && ships(&path)
                    || path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("svg"))
            })
        }
        ships(&self.dir.join("assets"))
    }

    /// Whether the crate's manifest depends on `nsh-core` directly (not as
    /// a dev-dependency), so `--features nsh-core/svg` names a dependency
    /// of its.
    pub(crate) fn declares_nsh_core(&self) -> bool {
        nsh_dependencies(self).is_ok_and(|deps| {
            deps.iter()
                .any(|dep| dep["name"].as_str() == Some("nsh-core"))
        })
    }

    /// The name the generated code links it by (`app_gallery_native`):
    /// one per crate, so each crate's entry is found in its own.
    pub(super) fn name(&self) -> String {
        format!("app_{}", self.package.replace('-', "_"))
    }

    /// Its line in the `[dependencies]` of a generated crate.
    pub(super) fn dependency(&self) -> String {
        self.dependency_at(&self.dir)
    }

    /// Its line in the `[dependencies]` of a generated crate, built from
    /// the manifest in `dir`.
    pub(super) fn dependency_at(&self, dir: &Path) -> String {
        match &self.link {
            Link::Listed => format!(
                "{} = {{ package = {:?}, path = {:?}{} }}",
                self.name(),
                self.package,
                dir.to_string_lossy(),
                features_value(&self.features)
            ),
            Link::Cargo(source) => {
                let source = source
                    .clone()
                    .unwrap_or_else(|| format!("path = {:?}", dir.to_string_lossy()));
                format!(
                    "{} = {{ package = {:?}, {source}, default-features = false }}",
                    self.name(),
                    self.package,
                )
            }
            Link::Nsh(source) => format!(
                "{} = {{ package = {:?}, {source}{} }}",
                self.name(),
                self.package,
                features_value(&self.features)
            ),
        }
    }
}

/// `, features = [...]` for a dependency's line, or nothing.
pub(crate) fn features_value(features: &[String]) -> String {
    if features.is_empty() {
        return String::new();
    }
    let list: Vec<String> = features.iter().map(|f| format!("{f:?}")).collect();
    format!(", features = [{}]", list.join(", "))
}

/// Where the generated workspace takes nsh's crates from: where the app's
/// crates take them from ([`Nsh::of`]), so the app and its hosts share one
/// core (or their component and registry types differ).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Nsh {
    /// crates.io, at this `nsh`'s version ([`VERSION`]): the app's crates
    /// ask for it (`nsh-core = "0.1.1"`, what `nsh init --template rust` writes).
    Registry,
    /// [`NSH_REPOSITORY`] at the installed nightly's own commit: an app
    /// with no crates of its own builds with the nsh that runs it.
    Nightly(&'static str),
    /// The checkout the app's crates depend on by path (`nsh init
    /// --template rust --nsh-source <dir>`): nsh's own examples, or an app
    /// trying changes to nsh, spelled as the app's crate spells it
    /// ([`checkout_of`]).
    Source(PathBuf),
    /// The Git checkout Cargo resolved for the app, its repository URL and
    /// the locked revision.
    Git {
        checkout: PathBuf,
        url: String,
        rev: Option<String>,
    },
}

/// The version of nsh's crates an app builds with: this command line's, as
/// the code it generates calls their API.
pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");

/// nsh's repository, where a nightly's crates come from.
pub(crate) const NSH_REPOSITORY: &str = "https://github.com/longbridge/nsh";

impl Nsh {
    /// The nsh this command line is: the checkout it was built in, the
    /// nightly's commit, or the release on crates.io.
    pub(crate) fn installed() -> anyhow::Result<Self> {
        Self::for_runner(
            crate::runtime::cli_checkout(),
            env!("NSH_CHANNEL"),
            env!("NSH_GIT_SHA_FULL"),
        )
    }

    /// Where an app whose own crates are `crates` takes nsh's crates from:
    /// where those crates do ([`Nsh::of`]), or, with none (a TSX app's
    /// runner, an app whose Rust is nshm only), this command line's
    /// ([`Nsh::installed`]), whose runtime runs the app.
    pub(crate) fn for_app(crates: &[AppCrate]) -> anyhow::Result<Self> {
        if crates.is_empty() {
            Self::installed()
        } else {
            Self::of(crates)?.or_installed(Self::installed)
        }
    }

    /// `self`, or for crates that ask for nsh from crates.io
    /// ([`Nsh::Registry`]) while this command line is a nightly or a
    /// checkout, `installed`: this `nsh` compiles the app's bundle, whose
    /// code calls the runtime of its own commit (`nsh:rt`'s exports among
    /// it), so the runner links nsh's crates from that commit too. From
    /// crates.io, they would be the last release's, and a bundle that
    /// imports what was added since fails to load. The crates' crates.io
    /// requirement is patched to it (or rewritten, [`retargeted`]).
    pub(super) fn or_installed(
        self,
        installed: impl FnOnce() -> anyhow::Result<Self>,
    ) -> anyhow::Result<Self> {
        match self {
            Self::Registry => installed(),
            nsh => Ok(nsh),
        }
    }

    /// The source of a runner generated for an app with no Rust crates.
    pub(super) fn for_runner(
        checkout: Option<PathBuf>,
        channel: &str,
        revision: &'static str,
    ) -> anyhow::Result<Self> {
        match (checkout, channel, revision) {
            (Some(dir), _, _) => Ok(Self::Source(dir)),
            (None, "nightly", "unknown") => bail!("this nightly has no source revision"),
            (None, "nightly", rev) => Ok(Self::Nightly(rev)),
            _ => Ok(Self::Registry),
        }
    }

    /// Where the app's `crates` take nsh's crates from, as their
    /// dependencies say (`cargo metadata --no-deps`): from crates.io, or by
    /// path from one checkout, whatever its version. A direct Git dependency
    /// Cargo resolves to a checkout uses that checkout, and a locked
    /// revision other than this `nsh`'s is warned about, naming both, and
    /// built as it is, never retargeted ([`Nsh::resolve`] is the
    /// resolution alone, for tests that use fixture checkouts). Mixed
    /// sources stop the command before a build fails on two `nsh-core`s.
    pub(super) fn of(crates: &[AppCrate]) -> anyhow::Result<Nsh> {
        Self::of_with(crates, env!("NSH_GIT_SHA_FULL"))
    }

    /// [`Nsh::of`] with the revision this `nsh` was built from, for tests.
    pub(super) fn of_with(crates: &[AppCrate], built: &str) -> anyhow::Result<Nsh> {
        let nsh = Self::resolve(crates)?;
        if let Nsh::Git { checkout, rev, .. } = &nsh
            && let Some(warning) = check_checkout(checkout, rev.as_deref(), built)
        {
            // Once a command: it finds the app's nsh more than once.
            static WARNED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
            let mut warned = WARNED.lock().unwrap_or_else(|e| e.into_inner());
            if !warned.contains(&warning) {
                crate::ui::warn(&warning);
                warned.push(warning);
            }
        }
        Ok(nsh)
    }

    /// The source the app's crates take nsh from, without checking that this
    /// binary is that source: tests resolve fixture Git checkouts.
    pub(super) fn resolve(crates: &[AppCrate]) -> anyhow::Result<Nsh> {
        // The first dependency on nsh seen, and what it is (for errors).
        let mut first: Option<(Nsh, String)> = None;
        for c in crates {
            for dep in nsh_dependencies(c)? {
                let name = dep["name"].as_str().unwrap_or_default();
                let req = dep["req"].as_str().unwrap_or("*");
                // A Git declaration Cargo never resolved (an optional
                // dependency no feature enables, or one gated to another
                // target) keeps no `path`: it is not built, so it says
                // nothing about where the app takes nsh from.
                if dep["path"].is_null()
                    && dep["source"]
                        .as_str()
                        .is_some_and(|source| source.starts_with("git+"))
                {
                    continue;
                }
                let (nsh, what) = match dep["path"].as_str() {
                    Some(path) => {
                        let checkout = checkout_of(Path::new(path)).with_context(|| {
                            format!(
                                "{} depends on {name} at {path}, which is in no nsh checkout",
                                c.package
                            )
                        })?;
                        let what =
                            format!("{} takes {name} from {}", c.package, checkout.display());
                        let nsh = match dep["git"].as_str() {
                            Some(url) => Nsh::Git {
                                checkout,
                                url: url.into(),
                                rev: dep["rev"].as_str().map(str::to_owned),
                            },
                            None => Nsh::Source(checkout),
                        };
                        (nsh, what)
                    }
                    None => (
                        Nsh::Registry,
                        format!("{} takes {name} {req} from crates.io", c.package),
                    ),
                };
                match &first {
                    None => first = Some((nsh, what)),
                    Some((seen, seen_what)) if *seen != nsh => bail!(
                        "{what}, but {seen_what}: the app's crates take nsh's crates from one place"
                    ),
                    Some(_) => {}
                }
            }
        }
        Ok(first.map_or(Nsh::Registry, |(nsh, _)| nsh))
    }

    /// The checkout, if it is one.
    pub(super) fn source(&self) -> Option<&Path> {
        match self {
            Nsh::Registry | Nsh::Nightly(_) => None,
            Nsh::Source(dir) | Nsh::Git { checkout: dir, .. } => Some(dir),
        }
    }

    /// The directory of nsh's crate `name` in the checkout, if it is one.
    pub(crate) fn crate_dir(&self, name: &str) -> Option<PathBuf> {
        self.source().map(|dir| nsh_crate(dir, name))
    }

    /// The dependency on nsh's crate `name` for a generated manifest, with
    /// `extra` keys (`, default-features = false`): `{ version = "=0.1.1" }`
    /// or `{ path = "…" }`.
    pub(super) fn dep(&self, name: &str, extra: &str) -> String {
        format!("{{ {}{extra} }}", self.keys(name))
    }

    /// The keys of a dependency line that take nsh's crate `name` from
    /// here: `version = "=0.1.1"`, `git = "…", rev = "…"` or `path = "…"`.
    pub(super) fn keys(&self, name: &str) -> String {
        match self {
            Nsh::Registry => format!("version = \"={VERSION}\""),
            Nsh::Nightly(rev) => format!("git = {NSH_REPOSITORY:?}, rev = {rev:?}"),
            Nsh::Source(dir) | Nsh::Git { checkout: dir, .. } => {
                format!("path = {:?}", nsh_crate(dir, name).to_string_lossy())
            }
        }
    }
}

/// What a generated crate names of a platform crate's features: all but `js`
/// and the standard JS modules, which a Rust app does not run, and those
/// only some platform crates have ([`rust_app_platform`]).
pub(crate) const RUST_APP_PLATFORM: &str = ", default-features = false, features = [\"shader\", \"editor\", \"emoji-picker\", \"highlight\", \"math\", \"plot\", \"rich-editor\", \"term\", \"websocket\", \"updater\", \"svg\"]";

/// The features [`rust_app_platform`] names for `platform`.
pub(super) fn rust_app_platform_features(platform: &str) -> Vec<&'static str> {
    let own: &[&str] = match platform {
        "nsh-platform-linux" => &["net", "sound", "webp"],
        "nsh-platform-windows" => &["net", "webp"],
        _ => &[],
    };
    let (_, list) = RUST_APP_PLATFORM
        .split_once('[')
        .expect("RUST_APP_PLATFORM lists features");
    list.trim_end_matches(']')
        .split(", ")
        .map(|f| f.trim_matches('"'))
        .chain(own.iter().copied())
        .collect()
}

/// How the `nsh init` template's crate names the platform crate
/// `platform`: only `svg` (an image's format depends on data, D-0695) and
/// Linux's and Windows' `net` (`fetch` and remote images), as a TSX app's
/// package keeps whatever it imports. `nsh run` turns every other feature
/// on and a package those the app's code uses ([`rust_runner_features`]),
/// so the editors, charts, shaders and the rest are not in every package
/// (#3961).
pub(crate) fn rust_template_platform(platform: &str) -> String {
    match platform {
        "nsh-platform-linux" | "nsh-platform-windows" => {
            ", default-features = false, features = [\"svg\", \"net\"]".to_owned()
        }
        _ => ", default-features = false, features = [\"svg\"]".to_owned(),
    }
}

/// [`RUST_APP_PLATFORM`] for the platform crate `platform` (Linux, macOS,
/// Windows, iOS, Android), with the features only it has: `net` (HTTP on
/// ureq) on Linux and Windows, whose `fetch` and remote images are not the
/// system's, as is not their `webp` (image-webp), and Linux's `sound`
/// (GStreamer).
/// Cargo resolves a workspace's
/// dependencies for every target, so a feature named on a crate that lacks
/// it fails every build of the generated workspace, a web one included.
pub(crate) fn rust_app_platform(platform: &str) -> String {
    let own = match platform {
        "nsh-platform-linux" => ", \"net\", \"sound\", \"webp\"]",
        "nsh-platform-windows" => ", \"net\", \"webp\"]",
        _ => return RUST_APP_PLATFORM.to_owned(),
    };
    RUST_APP_PLATFORM.replacen(']', own, 1)
}
/// `nsh-base`'s features the hosts and runners name: they show TextView's
/// code blocks highlighted, whatever `nsh-base`'s defaults are.
pub(super) const HIGHLIGHT: &str = ", features = [\"highlight\"]";

/// Whether the crate in `dir` depends on `name` (`[dependencies]`, on any
/// target; not dev or build dependencies), by its key or the table it
/// opens (`[dependencies.nsh-base]`). A renamed dependency (`package = …`)
/// is not told.
pub(super) fn declares(dir: &Path, name: &str) -> bool {
    let Ok(manifest) = fs::read_to_string(dir.join("Cargo.toml")) else {
        return false;
    };
    let normal = |table: &str| {
        table == "dependencies"
            || table.ends_with(".dependencies")
            || table.starts_with("dependencies.")
            || table.contains(".dependencies.")
    };
    toml_tables(&manifest).any(|(table, line)| {
        if !normal(table) {
            return false;
        }
        if table.rsplit('.').next() == Some(name) && !table.ends_with("dependencies") {
            return true;
        }
        line.split('=')
            .next()
            .and_then(|key| key.trim().split('.').next())
            .is_some_and(|key| key.trim().trim_matches('"') == name)
    })
}

/// The checkout of nsh the crate directory `path` is in: the nearest
/// directory above it with `crates/nsh-core` (GPUI's crates are in
/// `crates/gpui`, a level deeper).
///
/// The checkout keeps the spelling `path` has, symlinks unresolved: Cargo
/// identifies a path dependency by the path its manifest spells, so a
/// generated host naming the real path would build a second copy of nsh's
/// crates beside the app's crate, which names the linked one.
pub(super) fn checkout_of(path: &Path) -> Option<PathBuf> {
    let path = std::path::absolute(path).ok()?;
    path.ancestors()
        .find(|dir| dir.join("crates/nsh-core/Cargo.toml").is_file())
        .map(Path::to_path_buf)
}

/// What tells a Git pin of another nsh from this `nsh`, when it is one: the
/// checkout's locked revision against `built` when both are known, else its
/// workspace version against [`VERSION`]. It is only a warning (owner,
/// T-16006): nsh's crates keep working across nearby versions, so the app
/// builds with the nsh it pins. A pin that truly cannot work fails in its
/// build or, when this `nsh`'s bundle needs a runtime the pin lacks, when
/// the app starts; the warning before names both sides and the way out.
pub(super) fn check_checkout(checkout: &Path, rev: Option<&str>, built: &str) -> Option<String> {
    check_checkout_on(checkout, rev, built, env!("NSH_CHANNEL") == "nightly")
}

/// [`check_checkout`] for a build of this `nsh` on the nightly channel or
/// not, for tests.
pub(super) fn check_checkout_on(
    checkout: &Path,
    rev: Option<&str>,
    built: &str,
    nightly: bool,
) -> Option<String> {
    let rev = rev.map(str::to_owned).or_else(|| checkout_rev(checkout));
    match (rev.as_deref(), built) {
        (Some(rev), built) if built != "unknown" => (rev != built).then(|| {
            let pinned = checkout_version(checkout).ok();
            pin_mismatch(pinned.as_deref(), Some(rev), Some(built), nightly)
        }),
        _ => {
            // No version to compare either: nothing tells the two apart.
            let version = checkout_version(checkout).ok()?;
            (version != VERSION).then(|| {
                let built = (built != "unknown").then_some(built);
                pin_mismatch(Some(&version), rev.as_deref(), built, nightly)
            })
        }
    }
}

/// The warning for a Git pin of another nsh (#6516): each side's version,
/// the pinned checkout's (`pinned`, its `[workspace.package]`) and
/// [`VERSION`], with the short revision that tells two builds of one version
/// apart, or the pinned revision alone when the checkout has no version;
/// that the app builds with its pin; and `nsh update`, which moves the pin
/// to this `nsh`, or the `Cargo.toml` change that does the same by hand:
/// its revision when known (a build of a stable version need not be its
/// tag's commit), else its version's release tag.
fn pin_mismatch(
    pinned: Option<&str>,
    rev: Option<&str>,
    built: Option<&str>,
    nightly: bool,
) -> String {
    let short = |rev: &str| rev.get(..7).unwrap_or(rev).to_owned();
    let app = match (pinned, rev) {
        (Some(version), Some(rev)) => format!("nsh {version} ({})", short(rev)),
        (Some(version), None) => format!("nsh {version}"),
        (None, Some(rev)) => format!("nsh at revision {}", short(rev)),
        (None, None) => "another nsh".to_owned(),
    };
    let channel = if nightly { " nightly" } else { "" };
    let this = match built {
        Some(built) => format!("{VERSION}{channel} ({})", short(built)),
        None => format!("{VERSION}{channel}"),
    };
    let pin = match built {
        Some(built) => format!("rev = \"{built}\""),
        None => format!("tag = \"v{VERSION}\""),
    };
    format!(
        "this app pins {app} and this nsh is {this}; building it with {app}. \
         If it fails to build or run, `nsh update` moves the app to this nsh \
         (or set its nsh Git dependencies in Cargo.toml to `{pin}`)"
    )
}

/// The revision of the Git checkout `dir` (`git rev-parse HEAD`), when it is
/// one (`dir` holds the repository, as Cargo's checkouts do) and Git can
/// read it.
pub(super) fn checkout_rev(dir: &Path) -> Option<String> {
    if !dir.join(".git").exists() {
        return None;
    }
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "HEAD"])
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let rev = String::from_utf8(output.stdout).ok()?.trim().to_owned();
    (rev.len() == 40 && rev.bytes().all(|byte| byte.is_ascii_hexdigit())).then_some(rev)
}

/// The version of the nsh checkout `dir` (`[workspace.package]` of its
/// `Cargo.toml`), for a checkout Git cannot read.
pub(super) fn checkout_version(dir: &Path) -> anyhow::Result<String> {
    let manifest = dir.join("Cargo.toml");
    let text =
        fs::read_to_string(&manifest).with_context(|| format!("read {}", manifest.display()))?;
    let mut in_package = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_package = line == "[workspace.package]";
        } else if in_package
            && let Some(value) = line.strip_prefix("version")
            && let Some(value) = value.trim_start().strip_prefix('=')
        {
            return Ok(value.trim().trim_matches('"').to_owned());
        }
    }
    bail!("{}: no [workspace.package] version", manifest.display())
}

/// The root component of a Rust app (`nsh.json` `"root"`), as the
/// generated runners make it ([`root_fn`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RootConfig {
    /// Its path in the app's crate (`App`, `shell::Gallery`).
    pub(super) component: String,
    /// The theme's JSON file (`nsh.json` `"theme"`: a file, or its content
    /// written to the workspace), compiled into the runners.
    pub(super) theme: Option<PathBuf>,
    /// `"light"` / `"dark"`; `None`: the system's.
    pub(super) appearance: Option<String>,
    /// The app's id (`nsh.json` `"id"`), which names where it keeps its
    /// data.
    pub(super) app_id: Option<String>,
    /// `"statusBar"` (JSON, checked): the status bar's default.
    pub(super) status_bar: Option<String>,
    /// `"schemes"`' schemes (checked, lower case): the URL schemes the
    /// app claims.
    pub(super) url_schemes: Vec<String>,
    /// `"links"` as `{"links": [...]}` (JSON, checked: those it cannot read
    /// whole left out): the web links that open the app.
    pub(super) links: Option<String>,
    /// `"window"` (JSON, checked): the main window's launch options.
    pub(super) window: Option<String>,
    /// `"application"` (JSON, checked): the app's lifecycle options.
    pub(super) application: Option<String>,
    /// `"capabilities"` (JSON, as this NSH reads it: what it does not know
    /// left out): what the app may reach.
    pub(super) capabilities: Option<String>,
    /// The app's translations (`locales/`) as JSON, written to the
    /// workspace and compiled into the runners.
    pub(super) translations: Option<PathBuf>,
    /// What the root reports as the app (`appInfo()`'s JSON): `nsh.json`'s
    /// in development, the package's when this command packages
    /// ([`PACKAGE`]).
    pub(super) app_info: String,
}

/// Whether `entry` is a Rust app's (`entry::resolve` gives its `nsh.json`
/// when it declares a `"root"`): it runs with no JS.
pub(crate) fn is_root(entry: &Path) -> bool {
    entry
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("nsh.json"))
}

/// A workspace with no crates of the app's, for `nsh package` of a TSX
/// app: its release runner built here with only the native features its
/// bundle reaches, instead of the prebuilt one that has all of them. nsh's
/// crates come from the local checkout, the nightly commit, or the published release.
pub(crate) fn runner_only(entry: &Path) -> anyhow::Result<RustApp> {
    let entry = dunce::canonicalize(entry)
        .with_context(|| format!("entry not found: {}", entry.display()))?;
    // The app's directory: its `nsh.json`'s (`entry` may be below it).
    let dir = &nsh_bundler::app_dir::app_dir_of(&entry);
    let nsh = Nsh::for_app(&[])?;
    let watched = watched(&[], nsh.source());
    // A TSX app packaged from flags alone has no `nsh.json`: the runtime's.
    let manifest: Option<serde_json::Value> =
        match nsh_bundler::app_dir::read_optional(&dir.join("nsh.json")) {
            Ok(Some(text)) => Some(serde_json::from_str(&text).context("nsh.json is not JSON")?),
            Ok(None) => None,
            Err(e) => {
                return Err(e).with_context(|| format!("read {}", dir.join("nsh.json").display()));
            }
        };
    let minimums = match &manifest {
        Some(config) => AppleMinimums::of(config)?,
        None => AppleMinimums::default(),
    };
    let ios_simulator = IosSimulatorConfig::of(&entry, manifest.as_ref());
    let app = RustApp {
        dir: dir.to_owned(),
        workspace: dir.join(".nsh/rust"),
        nsh,
        crates: Vec::new(),
        watched,
        // A TSX app packaged from flags alone has no manifest of its own.
        watch_ignored: Vec::new(),
        root: None,
        retargeted: false,
        unify: true,
        modules: Vec::new(),
        minimums,
        ios_simulator,
        shared: false,
    };
    app.write_workspace()?;
    Ok(app)
}

/// A workspace that describes the crate `package` in `dir` alone, with
/// `features` on (`nsh compat record`): an nshm's own repository, with no
/// app around it. It is written in the crate's `.nsh/rust-describe` and
/// builds in the crate's `target`.
pub(crate) fn for_crate(
    dir: &Path,
    package: String,
    features: Vec<String>,
) -> anyhow::Result<RustApp> {
    let krate = AppCrate::new(package, dir.to_owned()).with_features(features);
    check_crates(&[(dir.display().to_string(), krate.clone())])?;
    let crates = vec![krate];
    let nsh = Nsh::for_app(&crates)?;
    let watched = watched(&crates, nsh.source());
    let retargeted = retargeted(&crates, &nsh)?;
    let app = RustApp {
        dir: dir.to_owned(),
        workspace: dir.join(".nsh/rust-describe"),
        nsh,
        crates,
        watched,
        watch_ignored: Vec::new(),
        root: None,
        retargeted,
        unify: false,
        modules: Vec::new(),
        minimums: AppleMinimums::default(),
        ios_simulator: IosSimulatorConfig::of(dir, None),
        shared: false,
    };
    app.write_workspace()?;
    Ok(app)
}

/// The `"rust"` crates of the app whose entry is `entry`, if it has any.
/// `unify`: the command builds programs for this machine besides the
/// describing one ([`RustApp::unify_features`]).
/// `target`: the one whose hosts or runtime the command builds, which
/// links only the nshm the app lists for it (`None`: every target,
/// [`crate::nshm::crates`]).
pub(crate) fn of(
    entry: &Path,
    unify: bool,
    target: Option<nsh_core::platform::Os>,
) -> anyhow::Result<Option<RustApp>> {
    let entry = dunce::canonicalize(entry)
        .with_context(|| format!("entry not found: {}", entry.display()))?;
    // The app's directory: its `nsh.json`'s (`entry` may be below it).
    let dir = &nsh_bundler::app_dir::app_dir_of(&entry);
    let Some(text) = nsh_bundler::app_dir::read_optional(&dir.join("nsh.json"))
        .with_context(|| format!("read {}", dir.join("nsh.json").display()))?
    else {
        return Ok(None);
    };
    let config: serde_json::Value = serde_json::from_str(&text).context("nsh.json is not JSON")?;
    let rust = config.get("rust");
    // The app's own crates, then the nshm it installed (`nsh add`):
    // one list of UI sets, checked together.
    let mut crates = match rust {
        Some(rust) => crates(dir, rust)?,
        None => Vec::new(),
    };
    // nsh's crates come from where the app's own crates take them; an
    // nshm's requirement on them is patched to that place. An app with
    // nshm only builds with this CLI's, as a TSX app's runner does
    // ([`runner_only`]). nsh's own nshm come from there too: found only
    // when the nshm need it.
    let found = std::cell::OnceCell::new();
    let nsh_of = || -> anyhow::Result<Nsh> {
        if let Some(nsh) = found.get() {
            return Ok(Nsh::clone(nsh));
        }
        let nsh = Nsh::for_app(&crates)?;
        Ok(found.get_or_init(|| nsh).clone())
    };
    let modules = crate::nshm::crates(dir, &config, &nsh_of, target)?;
    if rust.is_none() && modules.is_empty() {
        return Ok(None);
    }
    let nsh = nsh_of()?;
    // nsh's own nshm are linked as nsh's crates are, never patched.
    let module_patches = modules
        .iter()
        .filter(|(_, c)| !c.is_nsh())
        .map(|(url, c)| (url.clone(), c.package.clone(), c.dir.clone()))
        .collect();
    // The nshm the app's own crates depend on through Cargo: linked after
    // those `nsh.json` lists, so their entries run as an installed nshm's
    // do.
    let CargoModules {
        modules: found,
        app_root,
    } = cargo_nshm(&crates)?;
    if !modules.is_empty() || !found.is_empty() {
        let mut named: Vec<(String, AppCrate)> = crates
            .iter()
            .map(|c| (c.dir.display().to_string(), c.clone()))
            .collect();
        let installed: Vec<String> = modules.iter().map(|(_, c)| c.name()).collect();
        named.extend(modules);
        crates = with_found(named, &installed, found)?;
    }
    let own: Vec<AppCrate> = crates.iter().filter(|c| !c.is_fetched()).cloned().collect();
    let watched = watched(&own, nsh.source());
    let watch_ignored = crate::dev::ignored_dirs(
        &config
            .get("watch")
            .and_then(|w| serde_json::from_value::<crate::package::WatchConfig>(w.clone()).ok())
            .map(|w| w.ignore)
            .unwrap_or_default(),
        dir,
    );
    let minimums = AppleMinimums::of(&config)?;
    let ios_simulator = IosSimulatorConfig::of(&entry, Some(&config));
    // Only installed nshm, with a released or nightly nsh: nothing of the
    // build is the app's, so every app with these nshm shares it.
    let installed = nsh_bundler::nshm::installed_dir().and_then(|d| dunce::canonicalize(d).ok());
    let shared = rust.is_none()
        && !is_root(&entry)
        && matches!(nsh, Nsh::Registry | Nsh::Nightly(_))
        && !crates.is_empty()
        && crates
            .iter()
            .all(|c| installed.as_ref().is_some_and(|d| c.dir.starts_with(d)));
    let workspace = if shared {
        // Another target can still link a local crate and use the app's
        // workspace, including its Cargo.lock and built host.
        let workspace = shared_workspace(&crates, unify, &minimums)?;
        if IN_PREBUILD.load(std::sync::atomic::Ordering::Relaxed) {
            hold_prebuild(&workspace)?;
        } else {
            wait_for_prebuild(&workspace)?;
        }
        workspace
    } else {
        // `check` and `build` describe the app without the features
        // `test`/`run`/`dev` unify (and the reverse): `unify_features`
        // writes a different hack for each, so keying one directory by the
        // mode keeps the two from rewriting each other's hack — and Cargo
        // from rebuilding its crates every switch. One-time cost: each
        // mode's first build in the other's directory compiles fresh.
        dir.join(if unify {
            ".nsh/rust".to_owned()
        } else {
            ".nsh/rust-describe".to_owned()
        })
    };
    let retargeted = retargeted(&crates, &nsh)?;
    let root = if is_root(&entry) {
        Some(root_config(dir, &config, &workspace, target)?)
    } else {
        None
    };
    let app = RustApp {
        dir: dir.to_owned(),
        workspace,
        nsh,
        crates,
        watched,
        watch_ignored,
        root,
        retargeted,
        unify,
        modules: module_patches,
        minimums,
        ios_simulator,
        shared,
    };
    // The app's own crates contribute the root, or without any the nshm it
    // takes by path. Installed modules alone have none, and retargeted
    // crates use rewritten dependencies.
    // Seed before write_workspace invokes Cargo for patches and feature
    // unification. If staging or publishing fails, Cargo can still resolve
    // the workspace from scratch.
    if !retargeted && !app.workspace.join("Cargo.lock").exists() {
        let root = match rust {
            Some(_) => Ok(app_root),
            None => path_nshm_root(&app.crates, installed.as_deref()),
        };
        let seeded = root.and_then(|root| match root {
            Some(root) => Ok(seed_lock(&app.workspace, &root)?),
            None => Ok(()),
        });
        if let Err(error) = seeded {
            ui::debug(format!(
                "could not seed the generated Cargo.lock: {error:#}"
            ));
        }
    }
    app.write_workspace()?;
    Ok(Some(app))
}

/// The crates `rust` (`nsh.json` `"rust"` of the app in `dir`) lists: a
/// crate's directory or a list of them. Each is checked as the workspace
/// is written: two of the same package or the same specifier
/// (`#[native_module("…")]`, [`specifier_of`]) would make two sets one
/// import cannot tell apart.
pub(super) fn crates(dir: &Path, rust: &serde_json::Value) -> anyhow::Result<Vec<AppCrate>> {
    const WHAT: &str = "nsh.json: \"rust\" is the path of the app's crate (\".\", \"native\") or a list of them (\"native/charts\", \"native/storage\")";
    let paths: Vec<&str> = match rust {
        serde_json::Value::String(path) => vec![path],
        serde_json::Value::Array(paths) if !paths.is_empty() => paths
            .iter()
            .map(|p| p.as_str().context(WHAT))
            .collect::<anyhow::Result<_>>()?,
        _ => bail!(WHAT),
    };
    let mut crates: Vec<(String, AppCrate)> = Vec::new();
    for path in paths {
        let dir = dunce::canonicalize(dir.join(path))
            .with_context(|| format!("nsh.json: \"rust\": no crate at {path}"))?;
        let package = package_name(&dir.join("Cargo.toml"))?;
        crates.push((path.to_owned(), AppCrate::new(package, dir)));
    }
    check_crates(&crates)?;
    Ok(crates.into_iter().map(|(_, c)| c).collect())
}

/// Checks the crates the app links (`"rust"`'s and the nshm's, each
/// with how `nsh.json` names it): two of the same directory, package or
/// specifier (`#[native_module("…")]`, [`specifier_of`]) would make two
/// sets one import cannot tell apart.
pub(crate) fn check_crates(crates: &[(String, AppCrate)]) -> anyhow::Result<()> {
    for (i, (path, krate)) in crates.iter().enumerate() {
        let before = &crates[..i];
        if let Some((other, _)) = before.iter().find(|(_, c)| c.dir == krate.dir) {
            bail!("nsh.json: \"rust\" lists the crate {other} twice ({path})");
        }
        // Cargo takes `-` and `_` in names as one: so do the names the
        // generated code links the crates by.
        if let Some((other, first)) = before.iter().find(|(_, c)| c.name() == krate.name()) {
            let same = if first.package == krate.package {
                format!("are both the package `{}`", krate.package)
            } else {
                format!(
                    "are the packages `{}` and `{}`, one name to Cargo",
                    first.package, krate.package
                )
            };
            bail!(
                "nsh.json: {other} and {path} {same}: give each crate a [package] name of its own"
            );
        }
    }
    let mut specifiers: Vec<(&str, String)> = Vec::new();
    for (path, krate) in crates {
        let Some(specifier) = specifier_of(&krate.dir) else {
            continue;
        };
        if let Some((other, _)) = specifiers.iter().find(|(_, s)| *s == specifier) {
            bail!(
                "nsh.json: {other} and {path} both have `#[native_module({specifier:?})]`: give each crate a specifier of its own, the one its TSX imports it by"
            );
        }
        specifiers.push((path, specifier));
    }
    Ok(())
}

/// The specifier of the `#[native_module("…")]` at the root of the crate
/// in `dir` (its `[lib] path`, or `src/lib.rs`), if it has one; the build
/// fails on a crate without one ([`RustApp::app_sets`]).
pub(crate) fn specifier_of(dir: &Path) -> Option<String> {
    let code = lib_source(dir)?;
    code.lines().find_map(|line| {
        const ATTR: &str = "native_module";
        let attr = line.trim().strip_prefix("#[")?;
        let rest = attr[attr.find(ATTR)? + ATTR.len()..].trim_start();
        let rest = rest.strip_prefix('(')?.trim_start().strip_prefix('"')?;
        Some(rest[..rest.find('"')?].to_owned())
    })
}

/// The source of the root of the crate in `dir`: its `[lib] path`, or
/// `src/lib.rs`.
pub(super) fn lib_source(dir: &Path) -> Option<String> {
    let manifest = fs::read_to_string(dir.join("Cargo.toml")).ok()?;
    let lib = toml_tables(&manifest)
        .find_map(|(table, line)| {
            (table == "lib")
                .then(|| toml_string(line, "path"))
                .flatten()
        })
        .unwrap_or_else(|| "src/lib.rs".to_owned());
    fs::read_to_string(dir.join(lib)).ok()
}

/// Whether the crate in `dir` registers nothing: its root is `use` items of
/// nsh-core and the standard library, lint attributes and at most one
/// `#[native_module("…")]` entry with an empty body, and nothing else (no
/// `mod`, no other item, no `use` of another crate, which links it). Such a crate only carries an nshm's `nsh.json` and
/// TSX to crates.io, so the nshm is TSX-only ([`crate::nshm`]): linking it
/// would build a host for nothing. Anything this does not recognize counts as
/// registering something.
pub(crate) fn registers_nothing(dir: &Path) -> bool {
    lib_source(dir).is_some_and(|code| {
        // A root that names `native_module` in a form [`specifier_of`] does
        // not read (an attribute over several lines) is not taken for none.
        is_empty_entry(&code) || !code.contains("native_module")
    })
}

pub(super) fn is_empty_entry(code: &str) -> bool {
    let code = without_comments(code);
    let mut rest = code.trim_start();
    let mut entry = false;
    while !rest.is_empty() {
        // `use …;`, `pub use …;`, `pub(crate) use …;`.
        let item = rest
            .strip_prefix("pub(crate)")
            .or_else(|| rest.strip_prefix("pub"))
            .unwrap_or(rest)
            .trim_start();
        if let Some(path) = item
            .strip_prefix("use")
            .filter(|p| p.starts_with(char::is_whitespace))
        {
            let Some(end) = path.find(';') else {
                return false;
            };
            // Only nsh-core's and the standard library's names: a `use` of
            // another crate links it, and it may register on its own.
            let used: String = path[..end].split_whitespace().collect();
            let used = used.strip_prefix("::").unwrap_or(&used);
            let std = ["nsh_core::", "std::", "core::", "alloc::"];
            if !std.iter().any(|p| used.starts_with(p)) || used.contains("as_") {
                return false;
            }
            rest = path[end + 1..].trim_start();
            continue;
        }
        let Some(attr) = rest.strip_prefix('#') else {
            break;
        };
        let (inner, attr) = match attr.strip_prefix('!') {
            Some(a) => (true, a),
            None => (false, attr),
        };
        let Some(end) = closing_bracket(attr) else {
            return false;
        };
        let body: String = attr[1..end].split_whitespace().collect();
        let lint = ["allow(", "warn(", "deny(", "forbid(", "expect("];
        if !inner && !entry && body.contains("native_module(") {
            entry = true;
        } else if !(inner && lint.iter().any(|l| body.starts_with(l))) {
            return false;
        }
        rest = attr[end + 1..].trim_start();
    }
    if !entry {
        return false;
    }
    // What is left is the entry: `[pub] fn name(args) {}`, and nothing after.
    let rest: String = rest.split_whitespace().collect::<Vec<_>>().join(" ");
    let rest = rest.strip_prefix("pub ").unwrap_or(&rest);
    let Some(rest) = rest.strip_prefix("fn ") else {
        return false;
    };
    let Some(open) = rest.find('(') else {
        return false;
    };
    let name = rest[..open].trim();
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return false;
    }
    let Some(close) = rest[open..].find(')') else {
        return false;
    };
    let args = &rest[open + 1..open + close];
    if args.contains(['{', '}', ';']) {
        return false;
    }
    let body: String = rest[open + close + 1..].split_whitespace().collect();
    body == "{}"
}

/// `code` without its `//` and `/* */` comments (string literals are not
/// told apart: a `//` inside one makes the code look like something else,
/// which only ever counts as registering something).
pub(super) fn without_comments(code: &str) -> String {
    let mut out = String::with_capacity(code.len());
    let mut rest = code;
    while let Some(i) = rest.find('/') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        if tail.starts_with("//") {
            rest = tail.find('\n').map_or("", |n| &tail[n..]);
        } else if let Some(block) = tail.strip_prefix("/*") {
            out.push(' ');
            rest = block.find("*/").map_or("", |n| &block[n + 2..]);
        } else {
            out.push('/');
            rest = &tail[1..];
        }
    }
    out.push_str(rest);
    out
}

/// The index of the `]` closing the attribute `attr` opens with `[`.
pub(super) fn closing_bracket(attr: &str) -> Option<usize> {
    if !attr.starts_with('[') {
        return None;
    }
    let mut depth = 0usize;
    for (i, c) in attr.char_indices() {
        match c {
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

pub(super) struct CargoModules {
    pub(super) modules: Vec<(String, AppCrate)>,
    pub(super) app_root: Option<PathBuf>,
}

/// The nshm the app's `crates` depend on through Cargo, transitively,
/// each with how errors name it: the packages of their dependency graph
/// (normal dependencies, on any target; not nsh's own crates) that depend
/// on nsh-core and have a `#[native_module("…")]` at their root, which is
/// how `nsh add` tells an nshm ([`specifier_of`]). Each package once, in
/// the order of their names (then of Cargo's ids: versions and sources),
/// linked from where Cargo takes it for the app's crates ([`Link::Cargo`]).
pub(super) fn cargo_nshm(crates: &[AppCrate]) -> anyhow::Result<CargoModules> {
    let mut app_root = None;
    let mut found: Vec<(String, String, AppCrate)> = Vec::new();
    for (i, c) in crates.iter().enumerate() {
        let manifest = c.dir.join("Cargo.toml");
        let output = cargo_command()
            .args(["metadata", "--format-version", "1", "--manifest-path"])
            .arg(&manifest)
            .output()
            .context("run cargo metadata (is Rust installed?)")?;
        if !output.status.success() {
            bail!(
                "cargo cannot resolve the dependencies of {}:\n{}",
                manifest.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        let metadata: serde_json::Value =
            serde_json::from_slice(&output.stdout).context("cargo metadata's output")?;
        if let Some(message) = stale_nsh_core(&metadata, env!("CARGO_PKG_VERSION")) {
            bail!("{message}");
        }
        // A missing root or any disagreement rules out sharing the lock.
        let root = metadata["workspace_root"].as_str().map(Path::new);
        if i == 0 {
            app_root = root.filter(|path| path.is_absolute()).map(Path::to_owned);
        } else if root != app_root.as_deref() {
            app_root = None;
        }
        for (id, label, krate) in nshm_in(&metadata, &manifest)? {
            if !found.iter().any(|(seen, ..)| *seen == id) {
                found.push((id, label, krate));
            }
        }
    }
    found.sort_by(|(a, _, x), (b, _, y)| (&x.package, a).cmp(&(&y.package, b)));
    let modules = found
        .into_iter()
        .map(|(_, label, krate)| (label, krate))
        .collect();
    Ok(CargoModules { modules, app_root })
}

/// The Cargo workspace whose lock a new generated workspace starts from
/// when the app has no crate of its own: the one of the nshm among `crates`
/// that it takes by path (not from `installed`, the nshm of crates.io and
/// Git, nor from nsh). `None` without any, when they are of several
/// workspaces or when theirs has no lock.
///
/// Reads only: unlike [`cargo_nshm`] it neither resolves the crates'
/// dependencies nor writes a lock beside them.
pub(super) fn path_nshm_root(
    crates: &[AppCrate],
    installed: Option<&Path>,
) -> anyhow::Result<Option<PathBuf>> {
    let mut local = crates
        .iter()
        .filter(|c| !c.is_nsh() && !installed.is_some_and(|dir| c.dir.starts_with(dir)));
    let Some(first) = local.next() else {
        return Ok(None);
    };
    let root_of = |c: &AppCrate| -> anyhow::Result<PathBuf> {
        let metadata = declared_metadata(&c.dir)?;
        let root = metadata["workspace_root"].as_str();
        Ok(root.context("cargo metadata has no workspace root")?.into())
    };
    let root = root_of(first)?;
    for c in local {
        if root_of(c)? != root {
            return Ok(None);
        }
    }
    if !root.join("Cargo.lock").try_exists()? {
        return Ok(None);
    }
    // Nothing has read this lock yet. One Cargo cannot (left with conflict
    // markers by a merge) would fail this build, and the later ones too: the
    // generated workspace keeps its copy when the original is corrected.
    // `cargo pkgid` reads the lock and changes nothing.
    let output = cargo_command()
        .args(["pkgid", "--manifest-path"])
        .arg(first.dir.join("Cargo.toml"))
        .output()
        .context("run cargo pkgid")?;
    if !output.status.success() {
        bail!("{}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(Some(root))
}

/// What stops a build of the workspace at `workspace` that links two
/// `nsh-core` (its `Cargo.lock` holds both): a crate it reaches through
/// another (an nshm a local crate depends on, which nsh does not build for
/// this version as it does those `nsh.json` lists) asks for another one.
/// The build succeeds, and the copy whose runtime never starts panics at
/// its first call ("no reactive runtime"). `None` with one `nsh-core`.
pub(super) fn linked_twice(workspace: &Path, triple: Option<&str>) -> Option<String> {
    let lock = fs::read_to_string(workspace.join("Cargo.lock")).ok()?;
    let mut versions = nsh_core_versions(&lock);
    if versions.len() < 2 {
        return None;
    }
    versions.sort();
    let which = workspace_stale_nsh_core(workspace, triple).unwrap_or_else(|| {
        "a crate of the app's dependencies asks for another nsh-core than this nsh's".to_owned()
    });
    Some(format!(
        "the app would link nsh-core {}: the older one's runtime never starts, so its calls panic\n{which}",
        versions.join(" and ")
    ))
}

/// The target this machine's Rust compiles for (`rustc -vV`'s `host`).
pub(super) fn host_triple() -> Option<String> {
    let output = Command::new("rustc").arg("-vV").output().ok()?;
    String::from_utf8(output.stdout)
        .ok()?
        .lines()
        .find_map(|l| l.strip_prefix("host: ").map(str::to_owned))
}

/// The versions of `nsh-core` in Cargo.lock text `lock`.
pub(super) fn nsh_core_versions(lock: &str) -> Vec<String> {
    let mut lines = lock.lines().map(str::trim);
    let mut versions = Vec::new();
    while let Some(line) = lines.next() {
        if line == "name = \"nsh-core\""
            && let Some(version) = lines
                .next()
                .and_then(|l| l.strip_prefix("version = \""))
                .and_then(|v| v.strip_suffix('"'))
        {
            versions.push(version.to_owned());
        }
    }
    versions
}

/// [`stale_nsh_core`] for the workspace at `workspace` as built for
/// `triple` (`None`: this machine), `None` when Cargo cannot describe it.
/// Offline, Cargo has the packages of the targets built already only: the
/// description is of the one built.
pub(super) fn workspace_stale_nsh_core(workspace: &Path, triple: Option<&str>) -> Option<String> {
    let triple = match triple {
        Some(triple) => triple.to_owned(),
        None => host_triple()?,
    };
    let output = cargo_command()
        .args([
            "metadata",
            "--format-version",
            "1",
            "--offline",
            "--filter-platform",
            &triple,
            "--manifest-path",
        ])
        .arg(workspace.join("Cargo.toml"))
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let metadata = serde_json::from_slice(&output.stdout).ok()?;
    stale_nsh_core(&metadata, env!("CARGO_PKG_VERSION"))
}

/// The packages in `metadata` (an nshm the app depends on, transitively)
/// that require an nsh-core this NSH (`version`) is not: Cargo would build
/// both and fail minutes later on mismatched types. `None` when every
/// requirement accepts this NSH; a nightly counts as its release.
pub(super) fn stale_nsh_core(metadata: &serde_json::Value, version: &str) -> Option<String> {
    let mut version = semver::Version::parse(version).ok()?;
    version.pre = semver::Prerelease::EMPTY;
    // A requirement that rejects this nsh but accepts a later release of it
    // (a patch or a minor up, same major) is one upgrading this nsh fixes
    // (`nsh upgrade`); the rest need the dependencies raised.
    let newer = |parsed: &semver::VersionReq| {
        let mut candidate = version.clone();
        candidate.patch += 1;
        candidate.pre = semver::Prerelease::EMPTY;
        candidate.build = semver::BuildMetadata::EMPTY;
        parsed.matches(&candidate) || {
            candidate.minor += 1;
            candidate.patch = 0;
            parsed.matches(&candidate)
        }
    };
    let mut updateable = false;
    let mut stale: Vec<String> = metadata["packages"]
        .as_array()?
        .iter()
        .filter_map(|package| {
            let req = package["dependencies"].as_array()?.iter().find_map(|d| {
                (d["name"].as_str() == Some("nsh-core") && d["kind"].is_null())
                    .then(|| d["req"].as_str())?
            })?;
            let parsed = semver::VersionReq::parse(req).ok()?;
            (!parsed.matches(&version)).then(|| {
                updateable = updateable || newer(&parsed);
                format!(
                    "  {} {} requires nsh-core {req}",
                    package["name"].as_str().unwrap_or("?"),
                    package["version"].as_str().unwrap_or("?")
                )
            })
        })
        .collect();
    if stale.is_empty() {
        return None;
    }
    stale.sort();
    stale.dedup();
    let mut message = format!(
        "these dependencies are built for another nsh; this is nsh {version}:\n{}\n\
         update them to a release for nsh {}.{} (in nsh.json and Cargo.toml)",
        stale.join("\n"),
        version.major,
        version.minor
    );
    if updateable {
        message.push_str("\nor upgrade this nsh to that release (`nsh upgrade`)");
    } else {
        message.push_str(&format!(
            "\nrun `nsh update` to raise your own crates to nsh {}.{}; other crates need a release of their own for it",
            version.major, version.minor
        ));
    }
    Some(message)
}

/// The nshm in the dependency graph of the package at `manifest`, as
/// `cargo metadata` (with its dependencies) gives it in `metadata`: each
/// with its Cargo id and how errors name it ([`cargo_nshm`]).
pub(super) fn nshm_in(
    metadata: &serde_json::Value,
    manifest: &Path,
) -> anyhow::Result<Vec<(String, String, AppCrate)>> {
    let packages = metadata["packages"]
        .as_array()
        .context("cargo metadata packages")?;
    let package = |id: &str| packages.iter().find(|p| p["id"] == id);
    let manifest = dunce::canonicalize(manifest)?;
    let root = packages
        .iter()
        .find(|p| {
            p["manifest_path"]
                .as_str()
                .and_then(|m| dunce::canonicalize(m).ok())
                .is_some_and(|m| m == manifest)
        })
        .with_context(|| format!("cargo metadata has no package at {}", manifest.display()))?;
    let root_id = root["id"].as_str().context("cargo metadata package id")?;
    let nodes = metadata["resolve"]["nodes"]
        .as_array()
        .context("cargo metadata dependency graph")?;
    // What the root links: normal dependencies, not dev or build ones.
    let mut reached = vec![root_id];
    let mut next = 0;
    while let Some(id) = reached.get(next).copied() {
        next += 1;
        let deps = nodes
            .iter()
            .find(|n| n["id"] == id)
            .and_then(|n| n["deps"].as_array())
            .into_iter()
            .flatten();
        for dep in deps {
            let normal = dep["dep_kinds"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|k| k["kind"].is_null());
            if let Some(pkg) = dep["pkg"].as_str()
                && normal
                && !reached.contains(&pkg)
            {
                reached.push(pkg);
            }
        }
    }
    let root_name = root["name"].as_str().unwrap_or_default();
    let mut found = Vec::new();
    for id in &reached[1..] {
        let p = package(id).with_context(|| format!("cargo metadata has no package {id}"))?;
        let name = p["name"].as_str().context("cargo metadata package name")?;
        // `#[native_module]` expands to `::nsh_core::…`: an nshm depends on
        // nsh-core itself.
        let on_core = p["dependencies"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|d| d["name"] == "nsh-core" && d["kind"].is_null());
        if NSH_CRATES.contains(&name) || !on_core {
            continue;
        }
        let dir = Path::new(
            p["manifest_path"]
                .as_str()
                .context("cargo metadata manifest")?,
        )
        .parent()
        .context("cargo metadata manifest directory")?;
        let dir = dunce::canonicalize(dir).unwrap_or_else(|_| dir.to_owned());
        if specifier_of(&dir).is_none() {
            continue;
        }
        let version = p["version"].as_str().unwrap_or_default();
        let link = Link::Cargo(cargo_source(p)?);
        let mut krate = AppCrate::new(name.to_owned(), dir);
        krate.link = link;
        found.push((
            (*id).to_owned(),
            format!("{name} {version} (a Cargo dependency of {root_name})"),
            krate,
        ));
    }
    Ok(found)
}

/// The keys of a dependency line on the package `p` of `cargo metadata`
/// that take it from where Cargo did: `None` for a directory, its version
/// for a registry (with the registry's index unless it is crates.io), its
/// repository and reference for Git ([`git_keys`]).
pub(super) fn cargo_source(p: &serde_json::Value) -> anyhow::Result<Option<String>> {
    const CRATES_IO: &[&str] = &[
        "registry+https://github.com/rust-lang/crates.io-index",
        "sparse+https://index.crates.io/",
    ];
    let Some(source) = p["source"].as_str() else {
        return Ok(None);
    };
    let version = p["version"].as_str().context("cargo metadata version")?;
    if let Some(git) = source.strip_prefix("git+") {
        return Ok(Some(git_keys(git)));
    }
    if CRATES_IO.contains(&source) {
        return Ok(Some(format!("version = {version:?}")));
    }
    let index = source
        .strip_prefix("registry+")
        .or(source.starts_with("sparse+").then_some(source))
        .with_context(|| {
            format!(
                "{} comes from {source}, a source nsh cannot link",
                p["name"].as_str().unwrap_or_default()
            )
        })?;
    Ok(Some(format!(
        "version = {version:?}, registry-index = {index:?}"
    )))
}

/// `git = "<url>"` and the reference (`, branch = "main"`) of the Git
/// source `<url>?<query>#<commit>` of `cargo metadata` (after `git+`): the
/// one source Cargo takes the app's dependency from, so a generated
/// dependency with these keys shares its package.
pub(super) fn git_keys(source: &str) -> String {
    let source = source.split('#').next().unwrap_or(source);
    let (url, query) = source.split_once('?').unwrap_or((source, ""));
    let reference = query
        .split_once('=')
        .map(|(key, value)| format!(", {key} = {value:?}"))
        .unwrap_or_default();
    format!("git = {url:?}{reference}")
}

/// The crates `listed` (those `nsh.json` lists, each with how it names
/// it: `"rust"`'s, then `"dependencies"`'s, whose names are `installed`),
/// with the nshm `found` in their Cargo dependencies after them
/// ([`cargo_nshm`]), checked together ([`check_crates`]). One `nsh.json`
/// lists as well is linked once, as `nsh.json` lists it: the same
/// directory, or an nshm of `"dependencies"` by its package, to whose
/// installed copy the generated workspace sends the app's Cargo dependency
/// ([`RustApp::write_workspace_manifest`]).
pub(super) fn with_found(
    mut listed: Vec<(String, AppCrate)>,
    installed: &[String],
    found: Vec<(String, AppCrate)>,
) -> anyhow::Result<Vec<AppCrate>> {
    let found: Vec<_> = found
        .into_iter()
        .filter(|(_, c)| {
            !listed.iter().any(|(_, l)| l.dir == c.dir) && !installed.contains(&c.name())
        })
        .collect();
    listed.extend(found);
    check_crates(&listed)?;
    Ok(listed.into_iter().map(|(_, c)| c).collect())
}

/// The directories of the app's Rust code: those of `crates` and of the
/// local crates they depend on by path, transitively, except nsh's own (in
/// the checkout `source`).
pub(super) fn watched(crates: &[AppCrate], source: Option<&Path>) -> Vec<PathBuf> {
    let source = source.map(|s| dunce::canonicalize(s).unwrap_or_else(|_| s.to_owned()));
    let mut dirs: Vec<PathBuf> = crates.iter().map(|c| c.dir.clone()).collect();
    let mut next = 0;
    while let Some(dir) = dirs.get(next) {
        next += 1;
        for dep in path_dependencies(dir) {
            if let Ok(dep) = dunce::canonicalize(dep)
                && !source.as_ref().is_some_and(|s| dep.starts_with(s))
                && !dirs.contains(&dep)
            {
                dirs.push(dep);
            }
        }
    }
    dirs
}

/// The directories of the path dependencies (`path = "../shared"`) of the
/// crate in `dir`, those it builds with (`[dependencies]`,
/// `[build-dependencies]`, per target too).
pub(super) fn path_dependencies(dir: &Path) -> Vec<PathBuf> {
    let Ok(manifest) = fs::read_to_string(dir.join("Cargo.toml")) else {
        return Vec::new();
    };
    toml_tables(&manifest)
        .filter(|(table, _)| {
            table
                .split('.')
                .any(|part| part == "dependencies" || part == "build-dependencies")
        })
        .filter_map(|(_, line)| toml_string(line, "path"))
        .map(|path| dir.join(path))
        .collect()
}

/// The lines of the TOML document `text` outside table headers, with the
/// name of the table each is in (`dependencies`, `dependencies.shared`,
/// `target.'cfg(unix)'.dependencies`), trimmed.
pub(crate) fn toml_tables(text: &str) -> impl Iterator<Item = (&str, &str)> {
    let mut table = "";
    text.lines().filter_map(move |line| {
        let line = line.trim();
        if line.starts_with('[') {
            table = line.trim_start_matches('[');
            table = table.split(']').next().unwrap_or_default().trim();
            return None;
        }
        Some((table, line))
    })
}

/// The string value of `key` in the TOML `line` (`key = "…"`, also within
/// an inline table: `shared = { path = "../shared" }`).
pub(crate) fn toml_string(line: &str, key: &str) -> Option<String> {
    let mut rest = line;
    while let Some(at) = rest.find(key) {
        let before = rest[..at].trim_end();
        let after = rest[at + key.len()..].trim_start();
        rest = &rest[at + key.len()..];
        if !(before.is_empty() || before.ends_with('{') || before.ends_with(',')) {
            continue;
        }
        let Some(value) = after.strip_prefix('=') else {
            continue;
        };
        let value = value.trim_start();
        let quote = value.chars().next().filter(|c| *c == '"' || *c == '\'')?;
        let value = &value[1..];
        return Some(value[..value.find(quote)?].to_owned());
    }
    None
}

/// The `"root"` of the app's `config` (its `nsh.json`, in `dir`) with its
/// `"theme"`, `"appearance"` and `"statusBar"`.
pub(super) fn root_config(
    dir: &Path,
    config: &serde_json::Value,
    workspace: &Path,
    target: Option<nsh_core::platform::Os>,
) -> anyhow::Result<RootConfig> {
    let component = config
        .get("root")
        .and_then(|r| r.as_str())
        .context("nsh.json: \"root\" is the path of the app's root component in its crate")?
        .trim()
        .to_owned();
    let ident = |s: &str| {
        s.chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_')
            && s.chars().all(|c| c.is_alphanumeric() || c == '_')
    };
    if !component.split("::").all(ident) {
        bail!("nsh.json: \"root\": {component:?} is not a Rust path (`App`, `shell::Gallery`)");
    }
    let theme = match config.get("theme") {
        None => None,
        Some(serde_json::Value::String(file)) => Some(
            dunce::canonicalize(dir.join(file))
                .with_context(|| format!("nsh.json: theme: no {file}"))?,
        ),
        Some(inline) => {
            let path = workspace.join("theme.json");
            write(&path, &inline.to_string())?;
            Some(path)
        }
    };
    if let Some(theme) = &theme {
        let json = nsh_bundler::app_dir::read(theme)?;
        let (_, ignored) = nsh_base::Theme::from_json_lenient(&json)
            .map_err(|e| anyhow::anyhow!("nsh.json: theme: {e}"))?;
        for what in ignored {
            crate::ui::warn(format_args!(
                "nsh.json: theme: {what}, ignored (one of a newer NSH, or a typo)"
            ));
        }
    }
    let appearance = match config.get("appearance").and_then(|a| a.as_str()) {
        None | Some("system") => None,
        Some(a @ ("light" | "dark")) => Some(a.to_owned()),
        Some(other) => {
            crate::ui::warn(format_args!(
                "nsh.json: appearance: {other:?} is not \"light\", \"dark\" or \"system\", ignored (one of a newer NSH, or a typo)"
            ));
            None
        }
    };
    let status_bar = match config.get("statusBar") {
        None => None,
        Some(v) => {
            let (_, ignored) = nsh_core::StatusBarSetting::from_json_lenient(v);
            for what in ignored {
                crate::ui::warn(format_args!(
                    "nsh.json: statusBar: {what}, ignored (one of a newer NSH, or a typo)"
                ));
            }
            Some(v.to_string())
        }
    };
    let mut url_schemes = match config.get("schemes") {
        None => Vec::new(),
        Some(v) => {
            let (schemes, ignored) = nsh_core::url_scheme::schemes_from_json_lenient(v);
            for what in ignored {
                crate::ui::warn(format_args!(
                    "nsh.json: {what}, ignored (one of a newer NSH, or a typo)"
                ));
            }
            schemes
        }
    };
    // The files it opens come as `file:` URLs (`nsh_core::file_type`).
    if nsh_core::file_type::declares_file_types(config) {
        url_schemes.push(nsh_core::file_type::FILE_SCHEME.to_owned());
    }
    let links = match config.get("links") {
        None => None,
        Some(v) => {
            let (links, ignored) = nsh_core::url_scheme::AppLinks::from_json_lenient(
                &serde_json::json!({ "links": v }),
            );
            for what in ignored {
                crate::ui::warn(format_args!(
                    "nsh.json: {what}, ignored (one of a newer NSH, or a typo)"
                ));
            }
            (!links.web().is_empty()).then(|| links.to_json().to_string())
        }
    };
    let window = match config.get("window") {
        None => None,
        Some(v) => {
            nsh_core::desktop::MainWindowOptions::from_json(v)
                .map_err(|e| anyhow::anyhow!("nsh.json: window: {e}"))?;
            Some(v.to_string())
        }
    };
    let application = match config.get("application") {
        None => None,
        Some(v) => {
            nsh_core::desktop::ApplicationOptions::from_json(v)
                .map_err(|e| anyhow::anyhow!("nsh.json: application: {e}"))?;
            Some(v.to_string())
        }
    };
    // Read as a TSX app's are (`nsh_bundler::capabilities`): what this NSH
    // does not know is not granted.
    let capabilities = match config.get("capabilities") {
        None => None,
        Some(v) => {
            let (capabilities, dropped) = nsh_core::access::Capabilities::from_json_lenient(v)
                .map_err(|e| anyhow::anyhow!("nsh.json: {e}"))?;
            for what in dropped {
                crate::ui::warn(format_args!(
                    "nsh.json: {what}, not granted (one of a newer NSH, or a typo)"
                ));
            }
            Some(capabilities.to_json().to_string())
        }
    };
    let translations = nsh_i18n::read_translations(dir).map_err(|e| anyhow::anyhow!(e))?;
    let translations = if translations.is_empty() {
        None
    } else {
        let path = workspace.join("translations.json");
        write(&path, &nsh_i18n::translations_json(&translations))?;
        Some(path)
    };
    let package = PACKAGE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let entry = dir.join("nsh.json");
    let android_id = if target == Some(nsh_core::platform::Os::Android) {
        crate::package::configured_id(
            config.get("id").and_then(serde_json::Value::as_str),
            target,
            package.as_ref().and_then(|p| p.id.as_deref()),
        )?
    } else {
        None
    };
    let app_info = app_info_json(dir, config, package, android_id.as_deref())?;
    Ok(RootConfig {
        component,
        theme,
        appearance,
        // The already-read `config` above is authoritative; this re-read is
        // only a fallback for the id, so a race leaves it out as before.
        app_id: android_id.or_else(|| crate::package::app_id(&entry).ok()),
        status_bar,
        url_schemes,
        links,
        window,
        application,
        capabilities,
        translations,
        app_info,
    })
}

/// What a Rust app's root reports as the app (`appInfo()`'s JSON): in
/// development (`nsh run`, `nsh dev`, `nsh test`) `nsh.json`'s `"id"`,
/// `"name"`, `"version"` and `"build"` (`null` where it gives none), as a
/// TSX app's development build reports them; when this command packages
/// ([`PACKAGE`]: `package`), the package's identity with the defaults the
/// package writers use, and not a development build. The workspace is
/// written again by every command, so a runner never keeps another
/// command's.
pub(super) fn app_info_json(
    dir: &Path,
    config: &serde_json::Value,
    package: Option<PackageIdentity>,
    android_id: Option<&str>,
) -> anyhow::Result<String> {
    let info = match package {
        Some(identity) => {
            let entry = dir.join("nsh.json");
            let mut app = crate::package::read_config(&entry)?;
            app.id = android_id.map(str::to_owned).or(identity.id).or(app.id);
            app.name = identity.name.or(app.name);
            app.version = identity.version.or(app.version);
            app.build = identity.build.or(app.build);
            let info = crate::build::app_info(&entry, &app);
            serde_json::json!({
                "id": info.id,
                "name": info.name,
                "version": info.version,
                "build": info.build,
                "development": false,
            })
        }
        None => {
            let text = |key: &str| config.get(key).and_then(|v| v.as_str());
            serde_json::json!({
                "id": android_id.or_else(|| text("id")),
                "name": text("name"),
                "version": text("version"),
                "build": config.get("build").and_then(|v| v.as_u64()),
                "development": true,
            })
        }
    };
    Ok(info.to_string())
}

/// nsh's own nshm: released with nsh's crates, at their version. An app
/// asking for one by version takes the one of the nsh it builds with
/// ([`Nsh`]), from where that nsh's crates come.
pub(crate) const OWN_NSHM: &[&str] = &["nsh-extra"];

/// nsh's crates an app's crate may depend on ([`Nsh::of`]; built against a
/// checkout, `[patch.crates-io]` sends them to it).
pub(crate) const NSH_CRATES: &[&str] = &[
    "nsh-macros",
    "nsh-core",
    "nsh-base",
    "nsh-package",
    "nsh-js",
    "nsh-engine",
    "nsh-gpu",
    "nsh-testing",
    "nsh-bundler",
    "nsh-dev",
    "nsh-platform-apple",
    "nsh-platform-ios",
    "nsh-platform-android",
    "nsh-platform-linux",
    "nsh-platform-macos",
    "nsh-platform-windows",
    "nsh-platform-web",
    "nsh-platform-gpui",
    "nsh-gpui-host",
    "nsh-platform-tui",
    "nsh-i18n",
    "nsh-updater",
    "nsh-tui-host",
    "nsh-ios-host",
    "nsh-ios-app",
    "nsh-linux-host",
    "nsh-linux-app",
    "nsh-macos-host",
    "nsh-macos-app",
    "nsh-windows-host",
    "nsh-windows-app",
];

/// The dependencies of the app's crate `c` on nsh's crates, as `cargo
/// metadata --no-deps` gives them (`name`, `req`, `path` for one by path).
pub(super) fn nsh_dependencies(c: &AppCrate) -> anyhow::Result<Vec<serde_json::Value>> {
    let manifest = c.dir.join("Cargo.toml");
    let output = cargo_command()
        .args([
            "metadata",
            "--no-deps",
            "--format-version",
            "1",
            "--manifest-path",
        ])
        .arg(&manifest)
        .output()
        .context("run cargo metadata (is Rust installed?)")?;
    if !output.status.success() {
        bail!(
            "nsh.json: \"rust\": cargo cannot read {}:\n{}",
            manifest.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let metadata: serde_json::Value =
        serde_json::from_slice(&output.stdout).context("cargo metadata's output")?;
    let package = metadata["packages"]
        .as_array()
        .and_then(|packages| {
            packages
                .iter()
                .find(|p| p["name"].as_str() == Some(&c.package))
        })
        .with_context(|| format!("cargo metadata has no package {}", c.package))?;
    let mut dependencies: Vec<_> = package["dependencies"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|dep| {
            dep["name"]
                .as_str()
                .is_some_and(|n| NSH_CRATES.contains(&n))
                // The generated workspace never compiles the app crate's
                // dev-dependencies (write_retargeted skips them too).
                && dep["kind"].as_str() != Some("dev")
        })
        .cloned()
        .collect();
    let git = dependencies.iter().any(|dep| {
        dep["source"]
            .as_str()
            .is_some_and(|s| s.starts_with("git+"))
    });
    // A crates.io declaration can still build another nsh: the workspace's
    // `[patch]` (or a `.cargo/config.toml`'s, which Cargo.lock records)
    // sends it to Git or a path. Taken for crates.io, the generated runner
    // would link nsh's crates from crates.io beside a patched `nsh-core`,
    // and run bundles this nsh compiled on an older runtime.
    let registry = dependencies
        .iter()
        .any(|dep| dep["path"].is_null() && !dep["source"].is_null());
    let patched = registry
        && metadata["workspace_root"]
            .as_str()
            .is_some_and(|root| nsh_patched(Path::new(root)));
    if git || patched {
        // --no-deps reports declarations, not the locked Git checkout or
        // registry dependencies redirected by the app's [patch] tables.
        let output = cargo_command()
            .args(["metadata", "--format-version", "1", "--manifest-path"])
            .arg(&manifest)
            .output()
            .context("resolve the app's nsh Git dependencies")?;
        if !output.status.success() {
            bail!(
                "cargo cannot resolve {}:\n{}",
                manifest.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        let resolved: serde_json::Value =
            serde_json::from_slice(&output.stdout).context("cargo metadata's resolved output")?;
        resolve_git_dependencies(&mut dependencies, &resolved, &c.package)?;
    }
    Ok(dependencies)
}

/// Whether the Cargo workspace at `root` may take nsh's crates from
/// elsewhere than where its members declare them: its manifest has a
/// `[patch]` table, or its Cargo.lock has one of nsh's crates from Git or
/// a path (a `[patch]` in a `.cargo/config.toml` leaves only that).
pub(super) fn nsh_patched(root: &Path) -> bool {
    let manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap_or_default();
    let lock = fs::read_to_string(root.join("Cargo.lock")).unwrap_or_default();
    has_patch_table(&manifest) || locks_nsh_elsewhere(&lock)
}

/// Whether the manifest `text` has a `[patch.<source>]` table.
pub(super) fn has_patch_table(text: &str) -> bool {
    text.lines().any(|line| {
        let line = line.trim_start();
        line.starts_with("[patch.") || line.starts_with("[patch]")
    })
}

/// Whether the lock file `text` has one of nsh's crates from anywhere but a
/// registry: Git (`source = "git+…"`) or a path (no `source`).
pub(super) fn locks_nsh_elsewhere(text: &str) -> bool {
    text.split("[[package]]").skip(1).any(|package| {
        let value = |key: &str| {
            package.lines().find_map(|line| {
                let (k, v) = line.split_once('=')?;
                (k.trim() == key).then(|| v.trim().trim_matches('"').to_owned())
            })
        };
        value("name").is_some_and(|name| NSH_CRATES.contains(&name.as_str()))
            && value("source").is_none_or(|source| !source.starts_with("registry+"))
    })
}

/// Replace Git declarations and patched registry declarations with Cargo's
/// resolved checkout, keeping the repository URL for generated patches and
/// the locked revision for [`check_checkout`].
pub(super) fn resolve_git_dependencies(
    dependencies: &mut [serde_json::Value],
    metadata: &serde_json::Value,
    package: &str,
) -> anyhow::Result<()> {
    let packages = metadata["packages"]
        .as_array()
        .context("cargo metadata packages")?;
    let app = packages
        .iter()
        .find(|p| p["name"] == package)
        .context("cargo metadata app package")?;
    let node = metadata["resolve"]["nodes"]
        .as_array()
        .and_then(|nodes| nodes.iter().find(|node| node["id"] == app["id"]))
        .context("cargo metadata app dependencies")?;
    for dep in dependencies {
        // An edge's `name` is how the app's code names the dependency: its
        // rename, else the package's library name, which need not be the
        // package's (`nsh-platform-android`'s is `nsh`). The package the
        // edge resolves to says which dependency it is; a rename tells
        // apart two dependencies on one package.
        let package = dep["name"].as_str().unwrap_or_default();
        let rename = dep["rename"].as_str().map(|r| r.replace('-', "_"));
        let Some(resolved) = node["deps"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|edge| {
                rename
                    .as_deref()
                    .is_none_or(|rename| edge["name"] == rename)
            })
            .find_map(|edge| {
                packages
                    .iter()
                    .find(|p| p["id"] == edge["pkg"] && p["name"] == package)
            })
        else {
            continue;
        };
        if let Some(source) = resolved["source"]
            .as_str()
            .and_then(|s| s.strip_prefix("git+"))
        {
            // `git+<url>?<query>#<commit>`: the commit Cargo locked.
            let (source, revision) = match source.rsplit_once('#') {
                Some((source, revision))
                    if revision.len() == 40
                        && revision.bytes().all(|byte| byte.is_ascii_hexdigit()) =>
                {
                    (source, Some(revision))
                }
                _ => (source, None),
            };
            let url = source.split('?').next().context("Git repository URL")?;
            let path = Path::new(
                resolved["manifest_path"]
                    .as_str()
                    .context("Git manifest path")?,
            )
            .parent()
            .context("Git crate directory")?;
            dep["path"] = path.to_string_lossy().as_ref().into();
            dep["git"] = url.into();
            if let Some(revision) = revision {
                dep["rev"] = revision.into();
            }
        } else if resolved["source"].is_null() && dep["path"].is_null() {
            // A crates.io declaration a `[patch]` sends to a path: the
            // checkout there, as a path declaration would be.
            let path = Path::new(
                resolved["manifest_path"]
                    .as_str()
                    .context("patched manifest path")?,
            )
            .parent()
            .context("patched crate directory")?;
            dep["path"] = path.to_string_lossy().as_ref().into();
        }
    }
    Ok(())
}

/// What `cargo metadata --no-deps` gives for the crate in `dir`: the
/// packages of its workspace as they are declared.
fn declared_metadata(dir: &Path) -> anyhow::Result<serde_json::Value> {
    let manifest = dir.join("Cargo.toml");
    let output = cargo_command()
        .args([
            "metadata",
            "--no-deps",
            "--format-version",
            "1",
            "--manifest-path",
        ])
        .arg(&manifest)
        .output()
        .context("run cargo metadata")?;
    if !output.status.success() {
        bail!(
            "cargo cannot read {}:\n{}",
            manifest.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    serde_json::from_slice(&output.stdout).context("cargo metadata's output")
}

/// The package in the directory `dir`, as `cargo metadata --no-deps` gives
/// it, with its inherited values resolved.
pub(super) fn package_metadata(dir: &Path) -> anyhow::Result<serde_json::Value> {
    let manifest = dir.join("Cargo.toml");
    let metadata = declared_metadata(dir)?;
    let path = dunce::canonicalize(&manifest)?;
    metadata["packages"]
        .as_array()
        .and_then(|packages| {
            packages.iter().find(|p| {
                p["manifest_path"]
                    .as_str()
                    .and_then(|m| dunce::canonicalize(m).ok())
                    .is_some_and(|m| m == path)
            })
        })
        .cloned()
        .with_context(|| format!("cargo metadata has no package at {}", manifest.display()))
}

/// Whether the declared dependency `dep` is on nsh's crates.
pub(super) fn is_nsh(dep: &serde_json::Value) -> bool {
    dep["name"]
        .as_str()
        .is_some_and(|name| NSH_CRATES.contains(&name))
}

/// Whether the app's crates (its nshm among them) declare a crates.io
/// requirement on nsh that the version the workspace takes nsh's crates at
/// does not satisfy: [`VERSION`] from crates.io or a nightly, the
/// checkout's own version built against one. The `[patch.crates-io]` to a
/// checkout or a nightly only replaces a requirement its version meets:
/// an nshm asking for `^0.7` of a 0.8 checkout would otherwise build a
/// second `nsh-core` from crates.io beside it. A direct Git dependency
/// Cargo resolved to a checkout is decided earlier in [`Nsh::of`]; one
/// Cargo did not resolve (an optional dependency no feature enables) is
/// not built.
pub(super) fn retargeted(crates: &[AppCrate], nsh: &Nsh) -> anyhow::Result<bool> {
    let registry_only = *nsh != Nsh::Registry;
    let this = match nsh.source() {
        Some(checkout) => checkout_version(checkout)?,
        None => VERSION.to_owned(),
    };
    let this = semver::Version::parse(&this).context("nsh's own version")?;
    // nsh's own nshm resolves at the version of the nsh that builds it
    // (`nshm::resolve`). Installed from nsh's repository it is only its
    // crate and the workspace's manifest, which Cargo cannot load alone:
    // the `nsh-core` its `nsh-core.workspace` points at is not there
    // (longbridge/nsh#4142). Such a copy is not read.
    for c in crates
        .iter()
        .filter(|c| !c.is_nsh() && !is_own_nshm_copy(c))
    {
        let package = package_metadata(&c.dir)?;
        let other = package["dependencies"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|dep| is_nsh(dep) && dep["kind"].as_str() != Some("dev"))
            .filter(|dep| {
                !registry_only
                    || (dep["path"].is_null()
                        && dep["source"]
                            .as_str()
                            .is_none_or(|s| s.starts_with("registry+")))
            })
            .any(|dep| {
                !dep["req"]
                    .as_str()
                    .and_then(|r| semver::VersionReq::parse(r).ok())
                    .is_some_and(|r| r.matches(&this))
            });
        if other {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether `c` is one of nsh's own nshm ([`OWN_NSHM`]) installed from
/// nsh's repository: its crate beside no `nsh-core` of the same workspace.
pub(super) fn is_own_nshm_copy(c: &AppCrate) -> bool {
    OWN_NSHM.contains(&c.package.as_str())
        && !c
            .dir
            .with_file_name("nsh-core")
            .join("Cargo.toml")
            .is_file()
}

/// The value of a dependency of a retargeted manifest: `{ … }`, with what
/// the app's manifest says of it, on nsh's crates at this version, and the
/// local crates that use nsh at their retargeted manifests.
pub(super) fn retargeted_dependency(
    dep: &serde_json::Value,
    nsh: &Nsh,
    local: Option<&Path>,
) -> String {
    let name = dep["name"].as_str().unwrap_or_default();
    // Only a renamed dependency needs `package`: with it, Cargo names the
    // crate after the key instead of its library, so `nsh-platform-android`
    // (`[lib] name = "nsh"`) would stop being `nsh` (#5281).
    let mut extra = if dep["rename"].is_string() {
        format!(", package = {name:?}")
    } else {
        String::new()
    };
    if dep["uses_default_features"].as_bool() == Some(false) {
        extra.push_str(", default-features = false");
    }
    if dep["optional"].as_bool() == Some(true) {
        extra.push_str(", optional = true");
    }
    if dep["features"].as_array().is_some_and(|f| !f.is_empty()) {
        extra.push_str(&format!(", features = {}", dep["features"]));
    }
    if is_nsh(dep) {
        return nsh.dep(name, &extra);
    }
    if let Some(dir) = local {
        return format!("{{ path = {:?}{extra} }}", dir.to_string_lossy());
    }
    if let Some(path) = dep["path"].as_str() {
        return format!("{{ path = {path:?}{extra} }}");
    }
    if let Some(source) = dep["source"].as_str().and_then(|s| s.strip_prefix("git+")) {
        return format!("{{ {}{extra} }}", git_keys(source));
    }
    let registry = dep["registry"]
        .as_str()
        .map(|r| format!(", registry-index = {r:?}"))
        .unwrap_or_default();
    format!("{{ version = {}{registry}{extra} }}", dep["req"])
}

/// Writes the manifest of the app's crate in `dir` at `<ws>/app-crates/<its
/// package>` and gives that directory: the same package, sources and
/// features, with its nsh dependencies at this version, so an app that asks
/// for another version shares one core with the generated code without its
/// own `Cargo.toml` changing. A local crate it depends on that uses nsh gets
/// one too. Written from `cargo metadata`, so inherited values are resolved.
pub(super) fn write_retargeted(ws: &Path, dir: &Path, nsh: &Nsh) -> anyhow::Result<PathBuf> {
    let package = package_metadata(dir)?;
    let name = package["name"].as_str().context("package name")?;
    let out = ws.join("app-crates").join(name);
    let targets = package["targets"].as_array().context("package targets")?;
    let kinds = |t: &serde_json::Value, kind: &str| {
        t["kind"]
            .as_array()
            .is_some_and(|k| k.iter().any(|v| v == kind))
    };
    let lib = targets
        .iter()
        .find(|t| {
            ["lib", "rlib", "dylib", "cdylib", "staticlib", "proc-macro"]
                .iter()
                .any(|kind| kinds(t, kind))
        })
        .with_context(|| format!("{name} has no library"))?;
    let mut text = format!(
        "# Generated by nsh from {}: do not edit.\n[package]\nname = {name:?}\nversion = {}\nedition = {}\n",
        dir.join("Cargo.toml").display(),
        package["version"],
        package["edition"],
    );
    if package["links"].is_string() {
        text.push_str(&format!("links = {}\n", package["links"]));
    }
    match targets.iter().find(|t| kinds(t, "custom-build")) {
        Some(build) => text.push_str(&format!("build = {}\n", build["src_path"])),
        None => text.push_str("build = false\n"),
    }
    text.push_str(&format!(
        "\n[lib]\nname = {}\npath = {}\ncrate-type = {}\n\n[features]\n",
        lib["name"], lib["src_path"], lib["crate_types"],
    ));
    if let Some(features) = package["features"].as_object() {
        for (feature, enables) in features {
            text.push_str(&format!("{feature:?} = {enables}\n"));
        }
    }
    let mut tables = std::collections::BTreeMap::<String, String>::new();
    for dep in package["dependencies"].as_array().into_iter().flatten() {
        let kind = dep["kind"].as_str();
        if kind == Some("dev") {
            continue;
        }
        let local = match dep["path"].as_str() {
            Some(path) if !is_nsh(dep) => {
                let path = Path::new(path);
                let uses_nsh = package_metadata(path)?["dependencies"]
                    .as_array()
                    .is_some_and(|deps| deps.iter().any(is_nsh));
                if uses_nsh {
                    Some(write_retargeted(ws, path, nsh)?)
                } else {
                    None
                }
            }
            _ => None,
        };
        let table = if kind == Some("build") {
            "build-dependencies"
        } else {
            "dependencies"
        };
        let table = match dep["target"].as_str() {
            Some(target) => format!("target.{target:?}.{table}"),
            None => table.to_owned(),
        };
        let key = dep["rename"]
            .as_str()
            .or(dep["name"].as_str())
            .unwrap_or_default();
        tables.entry(table).or_default().push_str(&format!(
            "{key:?} = {}\n",
            retargeted_dependency(dep, nsh, local.as_deref())
        ));
    }
    for (table, lines) in tables {
        text.push_str(&format!("\n[{table}]\n{lines}"));
    }
    write(&out.join("Cargo.toml"), &text)?;
    // Where the crate's own folder is, for what the generated folder
    // stands in for: `assets!` (`nsh-macros` `assets.rs`) and the crate's
    // build script, which Cargo gives this folder as `CARGO_MANIFEST_DIR`.
    // A documented contract (`website/docs/nshm.md`, "Build scripts"):
    // its name and content, an absolute path in UTF-8, stay.
    write(&out.join("nsh-source-dir"), &dir.to_string_lossy())?;
    Ok(out)
}

/// The `name` of the `[package]` of `manifest`.
pub(crate) fn package_name(manifest: &Path) -> anyhow::Result<String> {
    let text = fs::read_to_string(manifest)
        .with_context(|| format!("nsh.json: \"rust\": no {}", manifest.display()))?;
    let mut in_package = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_package = line == "[package]";
        } else if in_package
            && let Some(value) = line.strip_prefix("name")
            && let Some(value) = value.trim_start().strip_prefix('=')
        {
            return Ok(value.trim().trim_matches('"').to_owned());
        }
    }
    bail!("{}: no [package] name", manifest.display())
}

/// The name of a generated crate and its binary: `nsh-app-<package>-<what>`
/// for one crate (`nsh-app-gallery-native-describe`), and for several the
/// first crate's package and the first 8 hex digits of the SHA-256 of all
/// of them, sorted (`nsh-app-charts-ef5aa537-describe` for `charts` and
/// `storage`). The name stays as short with twelve crates as with two:
/// MSVC's `link.exe` cannot open paths over 260 characters, even with
/// Windows' long paths on, and `target\debug\deps\<name>.exe` is one.
pub(super) fn bin_name(packages: &[&str], what: &str) -> String {
    match packages {
        [] | [_] => format!("nsh-app-{}-{what}", packages.join("-")),
        [first, ..] => {
            let mut sorted = packages.to_vec();
            sorted.sort_unstable();
            let digest = Sha256::digest(sorted.join("\n"));
            let hex: String = digest.iter().take(4).map(|b| format!("{b:02x}")).collect();
            format!("nsh-app-{first}-{hex}-{what}")
        }
    }
}

/// Start Cargo from versions the app already locked. Once the workspace
/// has its own lock, even a changed app lock must leave the runner's
/// additional dependencies alone.
pub(super) fn seed_lock(workspace: &Path, root: &Path) -> std::io::Result<()> {
    use std::io::{ErrorKind, Write as _};

    let lock = workspace.join("Cargo.lock");
    if lock.try_exists()? {
        return Ok(());
    }
    let source = root.join("Cargo.lock");
    let contents = match fs::read(&source) {
        Ok(contents) => contents,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    fs::create_dir_all(workspace)?;
    // Publish a complete, independent copy without replacing a lock a
    // concurrent build has already created. Never link the app lock itself.
    let partial = partial_path(&lock);
    let mut file = fs::File::create_new(&partial)?;
    let written = file.write_all(&contents);
    drop(file);
    let result = written.and_then(|()| fs::hard_link(&partial, &lock));
    let _ = fs::remove_file(partial);
    result
}
