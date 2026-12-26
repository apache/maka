//! What an installed nshm says about itself.
//!
//! An nshm is a TSX nshm (an `nsh.json` with `"exports"` and no
//! `Cargo.toml`), a Rust nshm (a Cargo library with a `#[native_module]` at
//! its root), or both. A platform nshm (`"platform"`) is a crate whose
//! binary is the platform; its `#[native_module]` is optional. Its `nsh.json` is its manifest when it has
//! `"exports"` or `"platform"` (an app's `nsh.json` has neither), or when
//! there is no `Cargo.toml`:
//!
//! ```json
//! {
//!   "name": "acme-ui",
//!   "version": "1.4.0",
//!   "nsh": "^0.7",
//!   "exports": { "acme-ui": "src/index.tsx" },
//!   "dependencies": { "acme-icons": { "github": "acme/icons", "version": "^2" } }
//! }
//! ```

use std::{collections::BTreeMap, fs, path::Path};

use anyhow::{Context as _, bail};

use super::dep::{self, Dep, is_package_name};
use crate::rust_app;

/// An installed nshm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Manifest {
    /// Its package name.
    pub name: String,
    pub version: semver::Version,
    /// Its TSX: specifier → entry file, relative to its directory.
    pub exports: BTreeMap<String, String>,
    /// The nshm it depends on.
    pub dependencies: Vec<Dep>,
    /// The target it provides (`--target <platform>`): a platform nshm.
    pub platform: Option<String>,
    /// Its `#[native_module]` specifier: a Rust nshm.
    pub module: Option<String>,
}

impl Manifest {
    /// Reads the nshm in `dir`, `what` naming it in errors, and checks this
    /// NSH can use it.
    pub(crate) fn read(dir: &Path, what: &str) -> anyhow::Result<Self> {
        let cargo = dir.join("Cargo.toml");
        let cargo = cargo.is_file().then_some(cargo);
        let config: Option<serde_json::Value> =
            match nsh_bundler::app_dir::read_optional(&dir.join("nsh.json")) {
                Ok(Some(text)) => Some(
                    serde_json::from_str(&text)
                        .with_context(|| format!("{what}: nsh.json is not JSON"))?,
                ),
                Ok(None) => None,
                Err(e) => return Err(e).with_context(|| format!("{what}: read nsh.json")),
            };
        let config = config.filter(|c| {
            cargo.is_none() || c.get("exports").is_some() || c.get("platform").is_some()
        });
        let (mut name, mut version, mut module) = (None, None, None);
        if let Some(cargo) = &cargo {
            let text = fs::read_to_string(cargo)?;
            name = Some(rust_app::package_name(cargo)?);
            version = Some(
                package_version(&text)
                    .or_else(|| inherited_version(dir, &text))
                    .with_context(|| format!("{what}: Cargo.toml has no [package] version"))?,
            );
            // A platform nshm's crate builds the platform's binary and may
            // give the app no module of its own.
            let platform = config.as_ref().is_some_and(|c| c.get("platform").is_some());
            // A crate that only carries TSX `"exports"` to a registry (no
            // `#[native_module]`, or an entry that registers nothing) is a
            // TSX nshm: linking it would build a host for nothing.
            let exports = config
                .as_ref()
                .and_then(|c| c.get("exports")?.as_object())
                .is_some_and(|e| !e.is_empty());
            module = rust_app::specifier_of(dir)
                .filter(|_| !(exports && !platform && rust_app::registers_nothing(dir)));
            if module.is_none() && !platform && !exports {
                bail!("{what}: no #[native_module(\"...\")] at the crate's root: is this an nshm?");
            }
            let req = match nsh_core_requirement(&text, "dependencies") {
                Some(Requirement::Workspace) => workspace_manifest(dir)
                    .and_then(|root| nsh_core_requirement(&root, "workspace.dependencies")),
                req => req,
            };
            if let Some(Requirement::Version(req)) = req {
                check_nsh_core(&req, &format!("{what}: Cargo.toml: nsh-core"))?;
            }
        }
        let Some(config) = config else {
            if cargo.is_none() {
                bail!("{what}: not an nshm: it has neither nsh.json nor Cargo.toml");
            }
            return Self::finish(
                dir,
                what,
                name,
                version,
                BTreeMap::new(),
                Vec::new(),
                None,
                module,
            );
        };
        let field = |key: &str| config.get(key).and_then(|v| v.as_str()).map(str::to_owned);
        match (&name, field("name")) {
            (Some(cargo), Some(own)) if *cargo != own => {
                bail!("{what}: nsh.json names it {own:?}, Cargo.toml {cargo:?}")
            }
            (None, own) => name = own,
            _ => {}
        }
        match (&version, field("version")) {
            (Some(cargo), Some(own)) if *cargo != own => {
                bail!("{what}: nsh.json's version is {own}, Cargo.toml's {cargo}")
            }
            (None, own) => version = own,
            _ => {}
        }
        if let Some(req) = field("nsh") {
            check_nsh(&req, &format!("{what}: nsh.json: \"nsh\""))?;
        }
        let exports = match config.get("exports") {
            None => BTreeMap::new(),
            Some(v) => serde_json::from_value::<BTreeMap<String, String>>(v.clone()).with_context(
                || format!("{what}: nsh.json: \"exports\" maps specifiers to files"),
            )?,
        };
        let dependencies = dep::read_all(&config).map_err(|e| e.context(what.to_string()))?;
        if let Some(d) = dependencies.iter().find(|d| !d.targets.is_empty()) {
            bail!(
                "{what}: nsh.json: dependencies: {}: \"targets\" is the app's to choose, in its \
                 own nsh.json; an nshm's dependencies are linked wherever the nshm is",
                d.name
            );
        }
        let platform = field("platform");
        Self::finish(
            dir,
            what,
            name,
            version,
            exports,
            dependencies,
            platform,
            module,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn finish(
        dir: &Path,
        what: &str,
        name: Option<String>,
        version: Option<String>,
        exports: BTreeMap<String, String>,
        dependencies: Vec<Dep>,
        platform: Option<String>,
        module: Option<String>,
    ) -> anyhow::Result<Self> {
        let name = name.with_context(|| format!("{what}: nsh.json has no \"name\""))?;
        if !is_package_name(&name) {
            bail!("{what}: {name:?} is not a package name");
        }
        let version = version.with_context(|| format!("{what}: nsh.json has no \"version\""))?;
        let version = semver::Version::parse(&version)
            .with_context(|| format!("{what}: version {version:?} is not a semver version"))?;
        if module.is_none() && exports.is_empty() && platform.is_none() {
            bail!("{what}: nsh.json has no \"exports\": a TSX nshm names its entry files there");
        }
        for (specifier, file) in &exports {
            if specifier != &name && !specifier.starts_with(&format!("{name}/")) {
                bail!("{what}: exports: {specifier:?} is not {name:?} or below it ({name}/...)");
            }
            if Some(specifier) == module.as_ref() {
                bail!("{what}: exports: {specifier:?} is its Rust module's specifier too");
            }
            if Path::new(file).is_absolute() || file.split(['/', '\\']).any(|p| p == "..") {
                bail!("{what}: exports: {file:?} is not a file inside the nshm");
            }
            if !dir.join(file).is_file() {
                bail!("{what}: exports: {specifier}: no file {file}");
            }
        }
        if let Some(p) = &platform {
            if !dir.join("Cargo.toml").is_file() {
                bail!("{what}: \"platform\" is for an nshm with Rust (it builds the platform)");
            }
            if !crate::platforms::valid_name(p) {
                bail!("{what}: platform {p:?}: lower-case letters, digits and dashes");
            }
        }
        Ok(Manifest {
            name,
            version,
            exports,
            dependencies,
            platform,
            module,
        })
    }
}

/// Checks this NSH is a version `req` accepts.
fn check_nsh(req: &str, what: &str) -> anyhow::Result<()> {
    let parsed = semver::VersionReq::parse(req)
        .with_context(|| format!("{what}: {req:?} is not a version requirement"))?;
    let mut version = semver::Version::parse(env!("CARGO_PKG_VERSION"))?;
    // A nightly counts as its release, as an app's `"nsh"` does.
    version.pre = semver::Prerelease::EMPTY;
    if !parsed.matches(&version) {
        bail!("{what} requires nsh {req}; this is nsh {version}");
    }
    Ok(())
}

/// Checks this NSH can build an nshm whose crate asks for `nsh-core` `req`:
/// one written for this version or an earlier one. An earlier one is
/// retargeted to this version when it builds (`rust_app::write_retargeted`),
/// so an nshm keeps working across NSH releases without a release of its
/// own; only one that needs a later NSH than this is refused.
fn check_nsh_core(req: &str, what: &str) -> anyhow::Result<()> {
    let parsed = semver::VersionReq::parse(req)
        .with_context(|| format!("{what}: {req:?} is not a version requirement"))?;
    let mut version = semver::Version::parse(env!("CARGO_PKG_VERSION"))?;
    version.pre = semver::Prerelease::EMPTY;
    if parsed.matches(&version) || !needs_later(&parsed, &version) {
        return Ok(());
    }
    bail!("{what} requires nsh {req}; this is nsh {version}: update nsh")
}

/// Whether every version `req` accepts is later than `version`: its lower
/// bound (`^`, `~`, `=`, `>`, `>=`, or a bare version) is above it.
pub(crate) fn needs_later(req: &semver::VersionReq, version: &semver::Version) -> bool {
    use semver::Op;
    req.comparators.iter().any(|c| {
        let floor = semver::Version::new(c.major, c.minor.unwrap_or(0), c.patch.unwrap_or(0));
        match c.op {
            Op::Greater => {
                // `>0.8` is `>=0.9.0` and `>0.8.1` is `>=0.8.2`; so with an
                // exact version it is later when the floor is not below.
                match (c.minor, c.patch) {
                    (Some(_), Some(_)) => floor >= *version,
                    (Some(m), None) => semver::Version::new(c.major, m + 1, 0) > *version,
                    _ => semver::Version::new(c.major + 1, 0, 0) > *version,
                }
            }
            Op::Exact | Op::GreaterEq | Op::Tilde | Op::Caret | Op::Wildcard => floor > *version,
            _ => false,
        }
    })
}

/// The `[package]` version of the manifest `text`.
pub(crate) fn package_version(text: &str) -> Option<String> {
    let mut in_package = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_package = line == "[package]";
        } else if in_package && line.starts_with("version") {
            return rust_app::toml_string(line, "version");
        }
    }
    None
}

/// The version a crate in `dir` (manifest `text`) takes from its workspace
/// (`version.workspace = true`): `[workspace.package]`'s version in its
/// [`workspace_manifest`]. An nshm developed in a workspace (the app's
/// `"path"` dependency) has one.
fn inherited_version(dir: &Path, text: &str) -> Option<String> {
    let inherits = rust_app::toml_tables(text).any(|(table, line)| {
        let line = line.replace(' ', "");
        table == "package"
            && (line.starts_with("version.workspace=true")
                || line.starts_with("version={workspace=true"))
    });
    if !inherits {
        return None;
    }
    let root = workspace_manifest(dir)?;
    rust_app::toml_tables(&root)
        .find(|(table, line)| *table == "workspace.package" && line.starts_with("version"))
        .and_then(|(_, line)| rust_app::toml_string(line, "version"))
}

/// The manifest of the workspace the crate in `dir` belongs to, as Cargo
/// finds it: the nearest manifest from `dir` up with a `[workspace]`. That
/// is the crate's own when the crate is the workspace's root package.
fn workspace_manifest(dir: &Path) -> Option<String> {
    let dir = dir.canonicalize().ok()?;
    dir.ancestors().find_map(|d| {
        let text = fs::read_to_string(d.join("Cargo.toml")).ok()?;
        text.lines()
            .map(str::trim)
            .any(|l| l == "[workspace]" || l.starts_with("[workspace."))
            .then_some(text)
    })
}

/// How a manifest requires `nsh-core`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Requirement {
    /// A version requirement (`"0.6"`, `">=0.6, <0.8"`).
    Version(String),
    /// The workspace's (`nsh-core.workspace = true`), to be read from its
    /// `[workspace.dependencies]`.
    Workspace,
}

/// How `nsh-core` is required in the `table` of the manifest `text`
/// (`dependencies`, or a workspace root's `workspace.dependencies`):
/// `nsh-core = "0.6"`, `nsh-core = { version = "0.6", .. }`, or from the
/// workspace with `nsh-core.workspace = true` or `{ workspace = true, .. }`.
/// `None` when it names no version (`{ path = ".." }`) or is not there.
pub(crate) fn nsh_core_requirement(text: &str, table: &str) -> Option<Requirement> {
    // `[dependencies.nsh-core]`, as cargo publishes it (crates.io's
    // normalised manifests), or as written by hand.
    let sub = format!("{table}.nsh-core");
    for (in_table, line) in rust_app::toml_tables(text) {
        if in_table == sub {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.split(" #").next()?.trim();
            match key.trim() {
                "workspace" if value == "true" => return Some(Requirement::Workspace),
                "version" => {
                    return Some(Requirement::Version(
                        value.trim_matches(['"', '\'']).to_owned(),
                    ));
                }
                _ => continue,
            }
        }
        if in_table != table {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.replace(' ', "");
        let value = value.split(" #").next()?.trim();
        if key == "nsh-core.workspace" {
            return (value == "true").then_some(Requirement::Workspace);
        }
        if key != "nsh-core" {
            continue;
        }
        if !value.starts_with('{') {
            return Some(Requirement::Version(value.trim_matches('"').to_owned()));
        }
        if value.replace(' ', "").contains("workspace=true") {
            return Some(Requirement::Workspace);
        }
        return rust_app::toml_string(value, "version").map(Requirement::Version);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(label: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("nsh-manifest-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("src")).unwrap();
        d
    }

    #[test]
    fn an_unreadable_manifest_is_an_error() {
        let d = dir("unreadable");
        fs::write(d.join("nsh.json"), b"{ \"name\": \"Caf\xe9\" }").unwrap();
        let error = Manifest::read(&d, "acme-gauge").unwrap_err();
        assert!(format!("{error:#}").contains("invalid utf-8"), "{error:#}");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_workspace_member_takes_the_workspace_version() {
        let root = dir("workspace");
        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*\"]\n\n[workspace.package]\nversion = \"0.7.1\"\n",
        )
        .unwrap();
        let d = root.join("crates/acme-gauge");
        fs::create_dir_all(d.join("src")).unwrap();
        fs::write(
            d.join("src/lib.rs"),
            "#[native_module(\"acme-gauge\")]\nfn native(r: &mut Registry) {}\n",
        )
        .unwrap();
        for version in ["version.workspace = true", "version = { workspace = true }"] {
            fs::write(
                d.join("Cargo.toml"),
                format!("[package]\nname = \"acme-gauge\"\n{version}\n\n[dependencies]\nnsh-core.workspace = true\n"),
            )
            .unwrap();
            let m = Manifest::read(&d, "acme-gauge").unwrap();
            assert_eq!(m.version, semver::Version::new(0, 7, 1), "{version}");
        }
        // Outside a workspace nothing is inherited.
        fs::write(root.join("Cargo.toml"), "[package]\nname = \"other\"\n").unwrap();
        assert!(Manifest::read(&d, "acme-gauge").is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_tsx_nshm_is_read() {
        let d = dir("tsx");
        fs::write(d.join("src/index.tsx"), "export const a = 1;").unwrap();
        fs::write(
            d.join("nsh.json"),
            r#"{ "name": "acme-ui", "version": "1.4.0", "nsh": ">=0.1",
                "exports": { "acme-ui": "src/index.tsx" },
                "dependencies": { "acme-icons": { "github": "acme/icons", "version": "^2" } } }"#,
        )
        .unwrap();
        let m = Manifest::read(&d, "acme-ui").unwrap();
        assert_eq!(m.name, "acme-ui");
        assert_eq!(m.version.to_string(), "1.4.0");
        assert_eq!(m.exports["acme-ui"], "src/index.tsx");
        assert_eq!(m.dependencies[0].name, "acme-icons");
        assert_eq!(m.module, None);
        // An export outside it, of another name, or missing: refused.
        for exports in [
            r#"{ "acme-ui": "../x.tsx" }"#,
            r#"{ "other": "src/index.tsx" }"#,
            r#"{ "acme-ui": "src/none.tsx" }"#,
            r#"{}"#,
        ] {
            fs::write(
                d.join("nsh.json"),
                format!(r#"{{ "name": "acme-ui", "version": "1.4.0", "exports": {exports} }}"#),
            )
            .unwrap();
            assert!(Manifest::read(&d, "acme-ui").is_err(), "{exports}");
        }
        // The app chooses the targets of what it links, not an nshm.
        fs::write(
            d.join("nsh.json"),
            r#"{ "name": "acme-ui", "version": "1.4.0", "exports": { "acme-ui": "src/index.tsx" },
                "dependencies": { "nsh-extra": { "version": "^0.6", "targets": ["ios"] } } }"#,
        )
        .unwrap();
        let err = Manifest::read(&d, "acme-ui").unwrap_err().to_string();
        assert!(err.contains("\"targets\" is the app's to choose"), "{err}");
        // A newer NSH required.
        fs::write(
            d.join("nsh.json"),
            r#"{ "name": "acme-ui", "version": "1.4.0", "nsh": ">=99", "exports": { "acme-ui": "src/index.tsx" } }"#,
        )
        .unwrap();
        let err = Manifest::read(&d, "acme-ui").unwrap_err().to_string();
        assert!(err.contains("requires nsh >=99"), "{err}");
        fs::remove_dir_all(&d).unwrap();
        let empty = dir("empty");
        assert!(Manifest::read(&empty, "x").is_err());
        fs::remove_dir_all(&empty).unwrap();
    }

    #[test]
    fn a_rust_nshm_is_read_from_its_crate() {
        let d = dir("rust");
        fs::write(
            d.join("Cargo.toml"),
            "[package]\nname = \"acme-gauge\"\nversion = \"0.2.0\"\n\n[dependencies]\nnsh-core = \">=0.1\"\n",
        )
        .unwrap();
        fs::write(
            d.join("src/lib.rs"),
            "#[native_module(\"acme-gauge\")]\nfn native(r: &mut Registry) {}\n",
        )
        .unwrap();
        // An app's nsh.json beside it (a demo) is not its manifest.
        fs::write(
            d.join("nsh.json"),
            r#"{ "name": "Gauge Demo", "version": "9.0.0" }"#,
        )
        .unwrap();
        let m = Manifest::read(&d, "acme-gauge").unwrap();
        assert_eq!(m.name, "acme-gauge");
        assert_eq!(m.module.as_deref(), Some("acme-gauge"));
        assert!(m.dependencies.is_empty());
        // Nor are the demo's dependencies its own; an empty `"exports"` says
        // the file is the nshm's, and keeps it a Rust nshm.
        let dependencies = r#""dependencies": { "acme-camera": "^1" }"#;
        fs::write(d.join("nsh.json"), format!("{{ {dependencies} }}")).unwrap();
        let m = Manifest::read(&d, "acme-gauge").unwrap();
        assert!(m.dependencies.is_empty());
        fs::write(
            d.join("nsh.json"),
            format!(r#"{{ "exports": {{}}, {dependencies} }}"#),
        )
        .unwrap();
        let m = Manifest::read(&d, "acme-gauge").unwrap();
        assert_eq!(m.module.as_deref(), Some("acme-gauge"));
        assert_eq!(m.dependencies[0].name, "acme-camera");
        // A platform nshm.
        fs::write(
            d.join("nsh.json"),
            r#"{ "platform": "harmony", "exports": {} }"#,
        )
        .unwrap();
        let m = Manifest::read(&d, "acme-gauge").unwrap();
        assert_eq!(m.platform.as_deref(), Some("harmony"));
        // A platform nshm's crate needs no module of its own: it builds the
        // platform's binary.
        fs::write(d.join("src/lib.rs"), "pub fn backend() {}\n").unwrap();
        let m = Manifest::read(&d, "acme-gauge").unwrap();
        assert_eq!(m.platform.as_deref(), Some("harmony"));
        assert_eq!(m.module, None);
        fs::write(d.join("nsh.json"), r#"{ "exports": {} }"#).unwrap();
        assert!(Manifest::read(&d, "acme-gauge").is_err());
        fs::write(
            d.join("src/lib.rs"),
            "#[native_module(\"acme-gauge\")]\nfn native(r: &mut Registry) {}\n",
        )
        .unwrap();
        fs::write(
            d.join("nsh.json"),
            r#"{ "platform": "harmony", "exports": {} }"#,
        )
        .unwrap();
        fs::write(d.join("nsh.json"), r#"{ "name": "other", "exports": {} }"#).unwrap();
        assert!(Manifest::read(&d, "acme-gauge").is_err());
        fs::remove_dir_all(&d).unwrap();
    }

    /// A crate that only carries TSX to crates.io (nsmetry 0.1.1: an entry
    /// that registers nothing, or no `#[native_module]` at all) is a TSX
    /// nshm: no module, so the app links no Rust for it.
    #[test]
    fn a_crate_carrying_only_tsx_is_a_tsx_nshm() {
        let d = dir("carrier");
        fs::create_dir_all(d.join("native/src")).unwrap();
        fs::write(
            d.join("Cargo.toml"),
            "[package]\nname = \"acme-stats\"\nversion = \"0.1.1\"\n\n[lib]\npath = \"native/src/lib.rs\"\n\n[dependencies]\nnsh-core = \">=0.7\"\n",
        )
        .unwrap();
        fs::write(d.join("src/index.ts"), "export const track = () => {};\n").unwrap();
        fs::write(
            d.join("nsh.json"),
            r#"{ "name": "acme-stats", "version": "0.1.1", "exports": { "acme-stats": "src/index.ts" } }"#,
        )
        .unwrap();
        let lib = d.join("native/src/lib.rs");
        for root in [
            "use nsh_core::prelude::*;\n\n#[native_module(\"acme-stats/native\")]\nfn native(_registry: &mut Registry) {}\n",
            "//! Only the carrier of the TSX.\n",
        ] {
            fs::write(&lib, root).unwrap();
            let m = Manifest::read(&d, "acme-stats").unwrap();
            assert_eq!(m.module, None, "{root}");
            assert_eq!(m.exports["acme-stats"], "src/index.ts");
        }
        // An entry that registers something keeps it a Rust nshm.
        fs::write(
            &lib,
            "#[native_module(\"acme-stats/native\")]\nfn native(r: &mut Registry) { r.module::<Stats>(); }\n",
        )
        .unwrap();
        let m = Manifest::read(&d, "acme-stats").unwrap();
        assert_eq!(m.module.as_deref(), Some("acme-stats/native"));
        // Without exports, an empty entry is all it has: still its module.
        fs::remove_file(d.join("nsh.json")).unwrap();
        fs::write(
            &lib,
            "#[native_module(\"acme-stats/native\")]\nfn native(_r: &mut Registry) {}\n",
        )
        .unwrap();
        let m = Manifest::read(&d, "acme-stats").unwrap();
        assert_eq!(m.module.as_deref(), Some("acme-stats/native"));
        // And with neither, it is no nshm.
        fs::write(&lib, "pub fn x() {}\n").unwrap();
        assert!(Manifest::read(&d, "acme-stats").is_err());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn an_nshm_for_an_earlier_nsh_is_accepted_and_a_later_one_refused() {
        let v = semver::Version::new(0, 8, 0);
        let later = |r: &str| needs_later(&semver::VersionReq::parse(r).unwrap(), &v);
        for r in [
            "0.7.0", "^0.7", "~0.6.1", "=0.7.2", ">=0.5", ">0.6", "<0.8", "0.8", "*",
        ] {
            assert!(!later(r), "{r}");
        }
        for r in ["0.9", "^1", "=0.8.1", ">=0.9", ">0.8", ">0.8.0", "~0.9.0"] {
            assert!(later(r), "{r}");
        }
    }

    #[test]
    fn nsh_core_requirement_is_read() {
        let req = |t: &str| nsh_core_requirement(t, "dependencies");
        let version = |v: &str| Some(Requirement::Version(v.to_owned()));
        assert_eq!(req("[dependencies]\nnsh-core = \"0.6\"\n"), version("0.6"));
        assert_eq!(
            req("[dependencies]\nnsh-core = { version = \">=0.6, <0.8\", features = [\"x\"] }\n"),
            version(">=0.6, <0.8")
        );
        assert_eq!(req("[dev-dependencies]\nnsh-core = \"0.6\"\n"), None);
        // As cargo publishes it to crates.io.
        assert_eq!(
            req("[dependencies.nsh-core]\nversion = \"0.7.0\"\nfeatures = [\"x\"]\n"),
            version("0.7.0")
        );
        assert_eq!(
            req("[dependencies.nsh-core]\nworkspace = true\n"),
            Some(Requirement::Workspace)
        );
        assert_eq!(
            req("[dev-dependencies.nsh-core]\nversion = \"0.6\"\n"),
            None
        );
        assert_eq!(
            req("[dependencies]\nnsh-core = { path = \"../core\" }\n"),
            None
        );
        for line in [
            "nsh-core.workspace = true",
            "nsh-core = { workspace = true, features = [\"x\"] }",
        ] {
            assert_eq!(
                req(&format!("[dependencies]\n{line}\n")),
                Some(Requirement::Workspace),
                "{line}"
            );
        }
        assert_eq!(
            nsh_core_requirement(
                "[workspace.dependencies]\nnsh-core = { version = \"0.6\", path = \"crates/nsh-core\" }\n",
                "workspace.dependencies"
            ),
            version("0.6")
        );
    }

    /// An nshm that is its workspace's root package takes its version and its
    /// `nsh-core` requirement from its own `[workspace.*]` tables, and the
    /// requirement it inherits is checked as one it writes out.
    #[test]
    fn a_workspace_root_package_inherits_from_itself() {
        let d = dir("workspace-root");
        fs::write(
            d.join("src/lib.rs"),
            "#[native_module(\"acme-gauge\")]\nfn native(r: &mut Registry) {}\n",
        )
        .unwrap();
        let manifest = |nsh_core: &str| {
            format!(
                "[package]\nname = \"acme-gauge\"\nversion.workspace = true\n\n\
                 [dependencies]\nnsh-core.workspace = true\n\n\
                 [workspace]\nmembers = [\".\"]\n\n\
                 [workspace.package]\nversion = \"0.3.0\"\n\n\
                 [workspace.dependencies]\nnsh-core = \"{nsh_core}\"\n"
            )
        };
        fs::write(d.join("Cargo.toml"), manifest(">=0.1")).unwrap();
        let m = Manifest::read(&d, "acme-gauge").unwrap();
        assert_eq!(m.version, semver::Version::new(0, 3, 0));

        // Written for an earlier NSH: retargeted when it builds.
        fs::write(d.join("Cargo.toml"), manifest("0.1")).unwrap();
        assert!(Manifest::read(&d, "acme-gauge").is_ok());

        fs::write(d.join("Cargo.toml"), manifest(">=99")).unwrap();
        let err = Manifest::read(&d, "acme-gauge").unwrap_err().to_string();
        assert!(
            err.contains("nsh-core") && err.contains("update nsh"),
            "{err}"
        );
        fs::remove_dir_all(&d).unwrap();
    }
}
