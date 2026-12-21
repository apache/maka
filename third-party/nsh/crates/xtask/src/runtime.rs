//! An embedding app's own runtime crate (`--runtime` of `ios-embed` and
//! `android-embed`): a crate of another workspace that depends on this
//! checkout's platform crate and adds the app's UI sets (`ui_sets!`). The
//! tasks build it in place of the platform crate and pack it as they pack
//! the official runtime, with this checkout's Swift module or Java runtime.
//!
//! Those come from this checkout, so the crate must take NSH's crates from
//! it too: a path dependency on it, or a git dependency on its commit
//! ([`RuntimeCrate::resolve`] refuses anything else). Cargo reads profiles
//! only from the root of the workspace it builds, so the crate is built with
//! this workspace's profiles and Cargo configuration passed as `--config`
//! files ([`profiles`]), as the official runtime is built.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context as _, bail, ensure};

use crate::android::root;

/// The crate, as `cargo metadata` resolves it for one target.
pub(crate) struct RuntimeCrate {
    /// Its `Cargo.toml`.
    manifest: PathBuf,
    /// The name of its library (`-` as `_`), which names the files it builds.
    pub(crate) lib: String,
    /// Its name for the platform crate (the dependency's key), which the
    /// tasks enable the official build's features through.
    platform: String,
    /// The target directory of its workspace, where its builds go.
    pub(crate) target_dir: PathBuf,
    /// The `--config` files its builds get: this checkout's Cargo
    /// configuration and profiles.
    config: Vec<PathBuf>,
}

impl RuntimeCrate {
    /// The crate at `path` (its directory or `Cargo.toml`), which must
    /// depend on `platform` (`nsh-platform-ios`) for `triple` and take every
    /// crate of this workspace from this checkout. `packing`: the checkout's
    /// files (relative to its root) the tasks pack with the crate's build,
    /// which must be the commit's when the crate takes NSH from git.
    pub(crate) fn resolve(
        path: &Path,
        platform: &str,
        triple: &str,
        packing: &[&str],
    ) -> anyhow::Result<RuntimeCrate> {
        let manifest = if path.is_dir() {
            path.join("Cargo.toml")
        } else {
            path.to_owned()
        };
        let manifest = manifest
            .canonicalize()
            .with_context(|| format!("no runtime crate at {}", manifest.display()))?;
        let dir = manifest.parent().context("the crate's directory")?;
        let metadata = metadata(
            crate::cargo::command("metadata")
                .current_dir(dir)
                .args(["--format-version", "1", "--filter-platform", triple])
                .arg("--manifest-path")
                .arg(&manifest),
        )
        .with_context(|| format!("resolve the runtime crate {}", manifest.display()))?;
        let root_id = metadata["resolve"]["root"].as_str().with_context(|| {
            format!(
                "{} is a virtual workspace manifest: name the runtime crate's own Cargo.toml",
                manifest.display()
            )
        })?;
        let packages = metadata["packages"].as_array().context("no packages")?;
        let package = packages
            .iter()
            .find(|p| p["id"] == root_id)
            .context("the crate's package")?;
        let name = package["name"].as_str().unwrap_or_default();
        let lib = package["targets"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|t| {
                t["kind"].as_array().into_iter().flatten().any(|k| {
                    matches!(
                        k.as_str(),
                        Some("lib" | "rlib" | "staticlib" | "cdylib" | "dylib")
                    )
                })
            })
            .and_then(|t| t["name"].as_str())
            .with_context(|| format!("the runtime crate {name} has no library"))?
            .replace('-', "_");
        let key = package["dependencies"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|d| d["name"] == platform && d["kind"].is_null())
            .map(|d| {
                d["rename"]
                    .as_str()
                    .or(d["name"].as_str())
                    .unwrap_or(platform)
                    .to_owned()
            })
            .with_context(|| format!("the runtime crate {name} does not depend on {platform}"))?;
        check_sources(&dependencies(&metadata), &members()?, packing)
            .with_context(|| format!("the runtime crate {name} is not built from this checkout"))?;
        let target_dir = PathBuf::from(
            metadata["target_directory"]
                .as_str()
                .context("cargo metadata reports no target_directory")?,
        );
        let work = target_dir.join("nsh");
        fs::create_dir_all(&work)?;
        let profiles_file = work.join("nsh-profiles.toml");
        let text = fs::read_to_string(root().join("Cargo.toml"))?;
        fs::write(&profiles_file, profiles(&text))?;
        let mut config = Vec::new();
        let checkout_config = root().join(".cargo/config.toml");
        if checkout_config.exists() {
            config.push(checkout_config.canonicalize()?);
        }
        config.push(profiles_file);
        Ok(RuntimeCrate {
            manifest,
            lib,
            platform: key,
            target_dir,
            config,
        })
    }

    /// Points `cargo` (a `cargo <subcommand> --locked`) at the crate: in its
    /// directory, so that its own Cargo configuration applies, under this
    /// checkout's.
    pub(crate) fn apply(&self, cargo: &mut Command) {
        cargo.current_dir(self.manifest.parent().expect("a manifest's directory"));
        for config in &self.config {
            cargo.arg("--config").arg(config);
        }
        cargo.arg("--manifest-path").arg(&self.manifest);
    }

    /// `features` of the platform crate, as `--features` takes them for the
    /// crate's dependency.
    pub(crate) fn features(&self, features: &[&str]) -> String {
        features
            .iter()
            .map(|feature| format!("{}/{feature}", self.platform))
            .collect::<Vec<_>>()
            .join(",")
    }
}

/// The JSON of `cargo` (a `cargo metadata`).
fn metadata(cargo: &mut Command) -> anyhow::Result<serde_json::Value> {
    let output = cargo.output().context("run cargo metadata")?;
    ensure!(
        output.status.success(),
        "cargo metadata: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    serde_json::from_slice(&output.stdout).context("cargo metadata's output")
}

/// The packages of this workspace, by name: their manifests.
fn members() -> anyhow::Result<BTreeMap<String, PathBuf>> {
    let metadata = metadata(crate::cargo::command("metadata").current_dir(root()).args([
        "--format-version",
        "1",
        "--no-deps",
    ]))?;
    let mut members = BTreeMap::new();
    for package in metadata["packages"].as_array().into_iter().flatten() {
        if let (Some(name), Some(manifest)) =
            (package["name"].as_str(), package["manifest_path"].as_str())
        {
            let manifest = Path::new(manifest);
            members.insert(
                name.to_owned(),
                manifest.canonicalize().unwrap_or(manifest.to_owned()),
            );
        }
    }
    Ok(members)
}

/// The packages the root crate of `metadata` (a `cargo metadata
/// --filter-platform`) builds with: those its normal and build dependencies
/// reach in the resolved graph, without the crate itself. `packages` also
/// lists the other members of the crate's workspace and what they alone
/// use (the workspace's own `xtask`, say), which its build never sees.
fn dependencies(metadata: &serde_json::Value) -> Vec<&serde_json::Value> {
    let root = metadata["resolve"]["root"].as_str();
    let nodes: BTreeMap<_, _> = metadata["resolve"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|node| Some((node["id"].as_str()?, node)))
        .collect();
    let mut reached = BTreeSet::new();
    let mut queue: Vec<_> = root.into_iter().collect();
    while let Some(id) = queue.pop() {
        let Some(node) = nodes.get(id) else {
            continue;
        };
        for dep in node["deps"].as_array().into_iter().flatten() {
            // Dev-dependencies build the crate's tests, not its library.
            let built = dep["dep_kinds"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|kind| kind["kind"] != "dev");
            if let Some(pkg) = dep["pkg"].as_str()
                && built
                && Some(pkg) != root
                && reached.insert(pkg)
            {
                queue.push(pkg);
            }
        }
    }
    metadata["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|package| {
            package["id"]
                .as_str()
                .is_some_and(|id| reached.contains(id))
        })
        .collect()
}

/// Where `packages` (what a crate builds with, [`dependencies`]) take this
/// workspace's `members` from: each one this checkout's, as a path dependency or as
/// its commit from git, and then without changes to `packing`, the
/// checkout's files packed with the build.
fn check_sources(
    packages: &[&serde_json::Value],
    members: &BTreeMap<String, PathBuf>,
    packing: &[&str],
) -> anyhow::Result<()> {
    let mut head = None;
    for package in packages {
        let Some(name) = package["name"].as_str() else {
            continue;
        };
        let Some(expected) = members.get(name) else {
            continue;
        };
        match package["source"].as_str() {
            None => {
                let manifest = Path::new(package["manifest_path"].as_str().unwrap_or_default());
                let manifest = manifest.canonicalize().unwrap_or(manifest.to_owned());
                ensure!(
                    manifest == *expected,
                    "it takes {name} from {}, not from this checkout ({})",
                    manifest.display(),
                    expected.display()
                );
            }
            Some(source) if source.starts_with("git+") => {
                let commit = source.rsplit_once('#').map(|(_, c)| c).unwrap_or_default();
                let head = match &head {
                    Some(head) => head,
                    None => head.insert(git(&["rev-parse", "HEAD"])?),
                };
                ensure!(
                    commit == head.as_str(),
                    "it takes {name} from {source}, not from this checkout's commit {head}"
                );
            }
            Some(source)
                if source.ends_with("github.com/rust-lang/crates.io-index")
                    || source.ends_with("index.crates.io/") =>
            {
                let dir = expected.parent().unwrap_or(expected);
                bail!(
                    "it takes {name} from {source}: a crate built on a released {name} (a Rust \
                     nshm, say) takes this checkout's through the workspace's Cargo.toml:\n\
                     [patch.crates-io]\n{name} = {{ path = \"{}\" }}",
                    dir.display()
                )
            }
            Some(source) => bail!(
                "it takes {name} from {source}: depend on this checkout (a path) or its commit (git)"
            ),
        }
    }
    if head.is_some() {
        let mut args = vec!["status", "--porcelain", "--"];
        args.extend_from_slice(packing);
        let changes = git(&args)?;
        ensure!(
            changes.is_empty(),
            "it takes NSH's crates from this checkout's commit, and the checkout has changes \
             its build would be packed with:\n{changes}\ncommit them, or depend on the checkout by path"
        );
    }
    Ok(())
}

/// `git <args>` in this checkout: its output, trimmed.
fn git(args: &[&str]) -> anyhow::Result<String> {
    let output = Command::new("git")
        .current_dir(root())
        .args(args)
        .output()
        .context("run git")?;
    ensure!(
        output.status.success(),
        "git {}: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

/// The profile tables of `manifest` (this workspace's `Cargo.toml`: `[profile.release]`,
/// `[profile.release.package.<crate>]`, ...) as they are written, for a Cargo
/// configuration file: Cargo reads `[profile]` from configuration as well,
/// over the profiles of the workspace it builds. A table runs from its
/// header to the next one; the manifest writes its headers on lines of
/// their own, outside multi-line strings and arrays.
pub(crate) fn profiles(manifest: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for line in manifest.lines() {
        if let Some(header) = table_header(line) {
            inside = !header.array && header.keys.first().is_some_and(|key| key == "profile");
        }
        if inside {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// A table header (`[profile.release]`) or an array of tables (`[[bin]]`).
#[derive(Debug, PartialEq)]
struct Header {
    /// `[[...]]`.
    array: bool,
    /// Its dotted key, each segment unquoted: `["profile", "release"]`.
    keys: Vec<String>,
}

/// The header `line` is, if it is one: `[` or `[[`, a TOML dotted key (bare
/// segments or quoted strings, whitespace around the dots), `]` or `]]`,
/// and at most a comment.
fn table_header(line: &str) -> Option<Header> {
    let rest = line.trim_start().strip_prefix('[')?;
    let (array, mut rest) = match rest.strip_prefix('[') {
        Some(rest) => (true, rest),
        None => (false, rest),
    };
    let mut keys = Vec::new();
    loop {
        let (key, after) = key_segment(rest.trim_start())?;
        keys.push(key);
        rest = after.trim_start();
        match rest.strip_prefix('.') {
            Some(after) => rest = after,
            None => break,
        }
    }
    let close = if array { "]]" } else { "]" };
    let rest = rest.strip_prefix(close)?.trim_start();
    (rest.is_empty() || rest.starts_with('#')).then_some(Header { array, keys })
}

/// The key segment `text` starts with, unquoted, and what follows it.
fn key_segment(text: &str) -> Option<(String, &str)> {
    if let Some(literal) = text.strip_prefix('\'') {
        let (key, rest) = literal.split_once('\'')?;
        return Some((key.to_owned(), rest));
    }
    if let Some(basic) = text.strip_prefix('"') {
        let mut key = String::new();
        let mut chars = basic.char_indices();
        while let Some((i, c)) = chars.next() {
            match c {
                '"' => return Some((key, &basic[i + 1..])),
                '\\' => {
                    let (_, escape) = chars.next()?;
                    key.push(match escape {
                        'b' => '\u{8}',
                        't' => '\t',
                        'n' => '\n',
                        'f' => '\u{c}',
                        'r' => '\r',
                        'e' => '\u{1b}',
                        '"' | '\\' => escape,
                        'u' | 'U' => {
                            let digits = if escape == 'u' { 4 } else { 8 };
                            let hex: String = chars.by_ref().take(digits).map(|(_, c)| c).collect();
                            if hex.len() != digits {
                                return None;
                            }
                            char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?
                        }
                        _ => return None,
                    });
                }
                c => key.push(c),
            }
        }
        return None;
    }
    let len = text
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        .unwrap_or(text.len());
    (len > 0).then(|| (text[..len].to_owned(), &text[len..]))
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, path::PathBuf};

    use serde_json::json;

    use super::{Header, check_sources, dependencies, git, profiles, root, table_header};

    /// This checkout's `nsh-core` and `xtask`.
    fn members() -> BTreeMap<String, PathBuf> {
        ["nsh-core", "xtask"]
            .into_iter()
            .map(|name| {
                let manifest = root()
                    .join("crates")
                    .join(name)
                    .join("Cargo.toml")
                    .canonicalize()
                    .unwrap();
                (name.to_owned(), manifest)
            })
            .collect()
    }

    #[test]
    fn nsh_comes_from_this_checkout() {
        let core = root().join("crates/nsh-core/Cargo.toml");
        let ok = [
            json!({ "name": "nsh-core", "source": null, "manifest_path": core }),
            json!({ "name": "serde", "source": "registry+https://github.com/rust-lang/crates.io-index",
                    "manifest_path": "/registry/serde/Cargo.toml" }),
        ];
        check_sources(&ok.iter().collect::<Vec<_>>(), &members(), &[]).unwrap();

        let elsewhere = json!({ "name": "nsh-core", "source": null,
                                "manifest_path": "/elsewhere/nsh-core/Cargo.toml" });
        let error = check_sources(&[&elsewhere], &members(), &[])
            .unwrap_err()
            .to_string();
        assert!(error.contains("/elsewhere/nsh-core"), "{error}");

        // A Rust nshm built on a released nsh-core: the error says how to
        // give it this checkout's.
        let released = json!({ "name": "nsh-core",
                               "source": "registry+https://github.com/rust-lang/crates.io-index",
                               "manifest_path": "/registry/nsh-core/Cargo.toml" });
        let error = check_sources(&[&released], &members(), &[])
            .unwrap_err()
            .to_string();
        let dir = core.parent().unwrap().canonicalize().unwrap();
        assert!(error.contains("crates.io-index"), "{error}");
        assert!(
            error.contains(&format!(
                "[patch.crates-io]\nnsh-core = {{ path = \"{}\" }}",
                dir.display()
            )),
            "{error}"
        );
    }

    #[test]
    fn a_git_dependency_is_on_this_checkouts_commit() {
        let head = git(&["rev-parse", "HEAD"]).unwrap();
        let at = |commit: &str| {
            json!({ "name": "nsh-core",
                    "source": format!("git+https://example.com/nsh?rev=x#{commit}"),
                    "manifest_path": "/git/checkouts/nsh/crates/nsh-core/Cargo.toml" })
        };
        // A path with nothing in it: no changes to pack.
        let packing = ["crates/nsh-core/no-such-file"];
        check_sources(&[&at(&head)], &members(), &packing).unwrap();
        let other = "0".repeat(40);
        let error = check_sources(&[&at(&other)], &members(), &packing)
            .unwrap_err()
            .to_string();
        assert!(error.contains(&other) && error.contains(&head), "{error}");
    }

    /// An app workspace: `runtime` on this checkout's `nsh-core`, next to the
    /// workspace's own `xtask` (a member, named as this workspace's) and a
    /// tool on a released `nsh-core`. `runtime_deps`: what `runtime` also
    /// depends on, with its kind.
    fn app_metadata(runtime_deps: &[(&str, &str)]) -> serde_json::Value {
        let core = root().join("crates/nsh-core/Cargo.toml");
        let kind = |kind: &str| match kind {
            "normal" => json!([{ "kind": null, "target": null }]),
            kind => json!([{ "kind": kind, "target": null }]),
        };
        let mut deps = vec![json!({ "pkg": "core", "dep_kinds": kind("normal") })];
        deps.extend(
            runtime_deps
                .iter()
                .map(|(pkg, k)| json!({ "pkg": pkg, "dep_kinds": kind(k) })),
        );
        json!({
            "packages": [
                { "id": "runtime", "name": "app-runtime", "source": null,
                  "manifest_path": "/app/runtime/Cargo.toml" },
                { "id": "core", "name": "nsh-core", "source": null, "manifest_path": core },
                { "id": "xtask", "name": "xtask", "source": null,
                  "manifest_path": "/app/xtask/Cargo.toml" },
                { "id": "tool", "name": "app-tool", "source": null,
                  "manifest_path": "/app/tool/Cargo.toml" },
                { "id": "released", "name": "nsh-core",
                  "source": "registry+https://github.com/rust-lang/crates.io-index",
                  "manifest_path": "/registry/nsh-core/Cargo.toml" },
            ],
            "resolve": {
                "root": "runtime",
                "nodes": [
                    { "id": "runtime", "deps": deps },
                    { "id": "core", "deps": [] },
                    { "id": "xtask", "deps": [] },
                    { "id": "tool", "deps": [{ "pkg": "released", "dep_kinds": kind("normal") }] },
                    { "id": "released", "deps": [] },
                ],
            },
        })
    }

    fn ids(packages: &[&serde_json::Value]) -> Vec<String> {
        packages
            .iter()
            .map(|p| p["id"].as_str().unwrap().to_owned())
            .collect()
    }

    /// Only what the crate builds with must be this checkout's: the other
    /// members of its workspace, and what they use, are not built.
    #[test]
    fn only_the_crates_dependencies_are_checked() {
        let metadata = app_metadata(&[]);
        assert_eq!(ids(&dependencies(&metadata)), ["core"]);
        check_sources(&dependencies(&metadata), &members(), &[]).unwrap();

        // Tests only.
        let metadata = app_metadata(&[("xtask", "dev"), ("tool", "dev")]);
        assert_eq!(ids(&dependencies(&metadata)), ["core"]);

        let metadata = app_metadata(&[("xtask", "build")]);
        let error = check_sources(&dependencies(&metadata), &members(), &[])
            .unwrap_err()
            .to_string();
        assert!(error.contains("/app/xtask"), "{error}");

        let metadata = app_metadata(&[("tool", "normal")]);
        assert_eq!(ids(&dependencies(&metadata)), ["core", "tool", "released"]);
        let error = check_sources(&dependencies(&metadata), &members(), &[])
            .unwrap_err()
            .to_string();
        assert!(error.contains("crates.io-index"), "{error}");
    }

    #[test]
    fn profiles_keep_only_the_profile_tables() {
        let manifest = "\
[workspace]
members = [
    \"crates/*\",
]

[workspace.dependencies]
serde = \"1\"

[profile.release]
opt-level = 3
lto = \"fat\"

# Keep it fast in debug builds.
[profile.dev.package.taffy]
opt-level = 3

[patch.crates-io]
nsh-core = { path = \"crates/nsh-core\" }

[profile.release.package.syntect]
opt-level = \"s\"

[workspace.metadata.\"a/b\"]
x = 1

[profile.release.package.\"*\"]
opt-level = 2

[patch.\"https://github.com/x/y\"]
y = { path = \"y\" }

[profile.release.package.\"foo@1.0.0\"]
opt-level = 1

[ profile . web ]
inherits = \"release\"
['profile'.\"web\".build-override] # build scripts
strip = \"none\"

[[profile.bench]]
name = \"x\"
";
        assert_eq!(
            profiles(manifest),
            "\
[profile.release]
opt-level = 3
lto = \"fat\"

# Keep it fast in debug builds.
[profile.dev.package.taffy]
opt-level = 3

[profile.release.package.syntect]
opt-level = \"s\"

[profile.release.package.\"*\"]
opt-level = 2

[profile.release.package.\"foo@1.0.0\"]
opt-level = 1

[ profile . web ]
inherits = \"release\"
['profile'.\"web\".build-override] # build scripts
strip = \"none\"

"
        );
    }

    #[test]
    fn table_headers_are_told_from_arrays() {
        let header = |array, keys: &[&str]| {
            Some(Header {
                array,
                keys: keys.iter().map(|key| (*key).to_owned()).collect(),
            })
        };
        assert_eq!(
            table_header("[profile.release]"),
            header(false, &["profile", "release"])
        );
        assert_eq!(
            table_header("[ profile.release.package.\"a-b\" ] # size"),
            header(false, &["profile", "release", "package", "a-b"])
        );
        assert_eq!(
            table_header("[ profile . release ]"),
            header(false, &["profile", "release"])
        );
        assert_eq!(
            table_header("[profile.release.package.\"*\"]"),
            header(false, &["profile", "release", "package", "*"])
        );
        assert_eq!(
            table_header("[patch.\"https://github.com/x/y\"]"),
            header(false, &["patch", "https://github.com/x/y"])
        );
        assert_eq!(
            table_header("[\"pro\\u0066ile\".'a#b'.\"]\"]"),
            header(false, &["profile", "a#b", "]"])
        );
        assert_eq!(table_header("[[bin]]"), header(true, &["bin"]));
        assert_eq!(
            table_header("[[profile.release]]"),
            header(true, &["profile", "release"])
        );
        assert_eq!(table_header("    \"crates/*\","), None);
        assert_eq!(table_header("features = [\"a\", \"b\"]"), None);
        assert_eq!(table_header("[\"a\", \"b\"]"), None);
        assert_eq!(table_header("[1, 2],"), None);
        assert_eq!(table_header("[profile.]"), None);
        assert_eq!(table_header("[]"), None);
        assert_eq!(table_header("[profile.release] x"), None);
    }

    /// Cargo loads this workspace's profiles from the file the tasks give a
    /// runtime crate's build, with the settings the official runtime is
    /// built with: each profile builds a crate of its own with it.
    #[test]
    fn this_workspace_profiles_are_a_cargo_configuration() {
        let manifest = std::fs::read_to_string(root().join("Cargo.toml")).unwrap();
        let text = profiles(&manifest);
        assert!(text.starts_with("[profile."), "{text}");
        assert!(text.contains("lto = \"fat\""), "{text}");
        assert!(!text.contains("[workspace"), "{text}");
        assert!(!text.contains("[patch"), "{text}");
        let names: std::collections::BTreeSet<_> = text
            .lines()
            .filter_map(table_header)
            .filter_map(|header| header.keys.get(1).cloned())
            .collect();
        assert!(names.contains("release"), "{names:?}");

        let dir = std::env::temp_dir().join(format!("nsh-xtask-profiles-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"profiles\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[workspace]\n",
        )
        .unwrap();
        std::fs::write(dir.join("src/lib.rs"), "").unwrap();
        let file = dir.join("nsh-profiles.toml");
        std::fs::write(&file, &text).unwrap();
        let check = |profile: &str| {
            crate::cargo::unlocked("check")
                .current_dir(&dir)
                .args(["--offline", "--quiet", "--profile", profile, "--config"])
                .arg(&file)
                .env_remove("CARGO_TARGET_DIR")
                .env_remove("CARGO_BUILD_TARGET_DIR")
                .output()
                .unwrap()
        };
        let outputs: Vec<_> = names.iter().map(|name| (name, check(name))).collect();
        // Profiles Cargo would refuse: the check tells them.
        std::fs::write(&file, "[profile.release.package.\"*\"]\nlto = true\n").unwrap();
        let refused = check("release");
        std::fs::remove_dir_all(&dir).unwrap();
        for (name, output) in outputs {
            assert!(
                output.status.success(),
                "profile {name}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        assert!(!refused.status.success());
    }
}
