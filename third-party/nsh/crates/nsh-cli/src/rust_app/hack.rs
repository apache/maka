//! The workspace hack: the features the app's programs share (`RustApp::unify_features`).

use super::*;

/// Uses the hack, for Cargo's `unused_dependencies`.
pub(super) const HACK_USE: &str =
    "\n// The features the app's programs share (`.nsh/rust/hack`).\nuse workspace_hack as _;\n";
/// What `<ws>/hack`'s dependencies were worked out from
/// ([`RustApp::write_hack`]).
pub(super) const HACK_KEY: &str = "hack/.key";
pub(super) const HACK_LIB_RS: &str = include_str!("templates/hack_lib.rs");

/// What `hack/.key` holds: `key` and the digest of the manifest it was
/// worked out for.
pub(super) fn hack_key_line(key: &str, manifest: &[u8]) -> String {
    format!("{key} {}", crate::hex(&Sha256::digest(manifest)))
}

/// The packages the describing program builds on its own, as
/// `(name, version)`: `cargo tree -p <describe>` resolves its features
/// alone, as `cargo build -p` does, with the hack empty.
pub(super) fn describe_packages(
    ws: &Path,
    describe: &str,
    triple: &str,
) -> Option<HashSet<(String, String)>> {
    let output = cargo_command()
        .args([
            "tree",
            "-p",
            describe,
            "-e",
            "normal,build",
            "--prefix",
            "none",
        ])
        .args(["-f", "{p}", "--target", triple, "--manifest-path"])
        .arg(ws.join("Cargo.toml"))
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let packages = parse_tree_packages(&text);
    (!packages.is_empty()).then_some(packages)
}

/// The `(name, version)` of each line of `cargo tree -f "{p}"`.
pub(super) fn parse_tree_packages(text: &str) -> HashSet<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let name = words.next()?;
            let version = words.next()?.strip_prefix('v')?;
            Some((name.to_owned(), version.to_owned()))
        })
        .collect()
}

/// Whether `cargo tree -f "{p}|{f}"` printed `package` with `feature` on.
pub(super) fn tree_has_feature(text: &str, package: &str, feature: &str) -> bool {
    text.lines().any(|line| {
        // A package shown before ends in ` (*)`.
        let line = line.trim_end_matches(" (*)");
        line.rsplit_once('|').is_some_and(|(p, features)| {
            p.split_whitespace().next() == Some(package)
                && features.split(',').any(|f| f == feature)
        })
    })
}

/// The `[target.'<triple>'.dependencies]` and `build-dependencies` of the
/// hack, from `cargo metadata`: every package the workspace member
/// `describe` depends on, normally or to build (`hack` itself left out),
/// with the features Cargo resolved for it; only what builds build scripts
/// as build dependencies.
///
/// Empty unless every one of those packages is one of `own`, what the
/// describing program builds on its own ([`describe_packages`]), and is
/// told apart from every other package by its name and version: features
/// the other programs turn on (`nsh-engine`'s `js`, which the test runner
/// and the hosts take) can add packages to the workspace's graph, and the
/// hack would make the describing program build them (a JS engine it never
/// links). Telling which features are safe would mean redoing Cargo's
/// feature resolution, so such a workspace goes without the hack and each
/// program builds its own copy, as before.
pub(super) fn hack_dependencies(
    metadata: &serde_json::Value,
    describe: &str,
    hack: &str,
    triple: &str,
    own: &HashSet<(String, String)>,
) -> String {
    use std::collections::{BTreeMap, HashMap};
    let packages: HashMap<&str, &serde_json::Value> = metadata["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| Some((p["id"].as_str()?, p)))
        .collect();
    let nodes: HashMap<&str, &serde_json::Value> = metadata["resolve"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|n| Some((n["id"].as_str()?, n)))
        .collect();
    let members: HashSet<&str> = metadata["workspace_members"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m.as_str())
        .collect();
    let name = |id: &str| packages.get(id).and_then(|p| p["name"].as_str());
    let Some(root) = members
        .iter()
        .copied()
        .find(|id| name(id) == Some(describe))
    else {
        return String::new();
    };
    // (package, whether it builds for a build script)
    let mut seen: HashSet<(&str, bool)> = HashSet::new();
    let mut stack = vec![(root, false)];
    while let Some((id, build)) = stack.pop() {
        if !seen.insert((id, build)) {
            continue;
        }
        let Some(node) = nodes.get(id) else { continue };
        // The dependencies only a host's feature turns on are the host's.
        let hosts = packages
            .get(id)
            .map(|p| host_only_dependencies(p, node))
            .unwrap_or_default();
        for dep in node["deps"].as_array().into_iter().flatten() {
            let Some(pkg) = dep["pkg"].as_str() else {
                continue;
            };
            if name(pkg) == Some(hack) || name(pkg).is_some_and(|n| hosts.contains(n)) {
                continue;
            }
            for kind in dep["dep_kinds"].as_array().into_iter().flatten() {
                match kind["kind"].as_str() {
                    None => stack.push((pkg, build)),
                    Some("build") => stack.push((pkg, true)),
                    _ => {}
                }
            }
        }
    }
    // `cargo tree` names a package by name and version only.
    fn identity(p: &serde_json::Value) -> Option<(&str, &str)> {
        Some((p["name"].as_str()?, p["version"].as_str()?))
    }
    let mut sources: HashMap<(&str, &str), usize> = HashMap::new();
    for p in packages.values() {
        if let Some(id) = identity(p) {
            *sources.entry(id).or_default() += 1;
        }
    }
    for &(id, _) in &seen {
        if id == root {
            continue;
        }
        let Some((name, version)) = packages.get(id).and_then(|p| identity(p)) else {
            return String::new();
        };
        if sources.get(&(name, version)) != Some(&1)
            || !own.contains(&(name.to_owned(), version.to_owned()))
        {
            return String::new();
        }
    }
    let mut normal = BTreeMap::new();
    let mut builds = BTreeMap::new();
    let mut keys: HashMap<String, usize> = HashMap::new();
    let mut key_of: HashMap<&str, String> = HashMap::new();
    let mut seen: Vec<(&str, bool)> = seen.into_iter().collect();
    seen.sort();
    for &(id, build) in &seen {
        if id == root {
            continue;
        }
        let Some(package) = packages.get(id) else {
            continue;
        };
        let Some(spec) = hack_spec(package, nodes.get(id).copied()) else {
            continue;
        };
        let key = key_of
            .entry(id)
            .or_insert_with(|| {
                let base = format!(
                    "{}-{}",
                    package["name"].as_str().unwrap_or_default(),
                    package["version"].as_str().unwrap_or_default()
                )
                .replace(['.', '+'], "-");
                let n = keys.entry(base.clone()).or_default();
                *n += 1;
                if *n == 1 { base } else { format!("{base}-{n}") }
            })
            .clone();
        if build {
            builds.insert(key, spec);
        } else {
            normal.insert(key, spec);
        }
    }
    let table = |deps: &BTreeMap<String, String>| {
        deps.iter()
            .map(|(key, spec)| format!("{key} = {spec}\n"))
            .collect::<String>()
    };
    format!(
        "\n[target.{triple:?}.dependencies]\n{}\n[target.{triple:?}.build-dependencies]\n{}",
        table(&normal),
        table(&builds)
    )
}

/// Features of the hosts and runners that need system libraries the
/// describing program and the headless runner never use: Linux's web
/// views (WebKitGTK). The hack leaves them out, with the optional
/// dependencies only they turn on, so `nsh test` builds without those
/// libraries; a Linux host builds the platform's crate (and an app crate
/// on it) once more with them.
pub(super) const HOST_ONLY_FEATURES: &[(&str, &str)] = &[("nsh-platform-linux", "webview")];

/// The [`HOST_ONLY_FEATURES`] of `package` (`cargo metadata`).
pub(super) fn host_only_features(
    package: &serde_json::Value,
) -> impl Iterator<Item = &'static str> + '_ {
    HOST_ONLY_FEATURES
        .iter()
        .filter(move |(name, _)| package["name"].as_str() == Some(name))
        .map(|&(_, feature)| feature)
}

/// The names of the packages `package`'s resolved `node` depends on only
/// through its [`HOST_ONLY_FEATURES`]: optional dependencies no other
/// feature it has turns on.
pub(super) fn host_only_dependencies<'a>(
    package: &'a serde_json::Value,
    node: &'a serde_json::Value,
) -> std::collections::HashSet<&'a str> {
    use std::collections::HashSet;
    let hosts: HashSet<&str> = host_only_features(package).collect();
    if hosts.is_empty() {
        return HashSet::new();
    }
    // The dependency each entry of a feature names: `dep:x`, `x`, `x/f`
    // or `x?/f`.
    let named = |feature: &str| -> Vec<&'a str> {
        package["features"][feature]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str())
            .map(|v| {
                let v = v.strip_prefix("dep:").unwrap_or(v);
                let v = v.split('/').next().unwrap_or(v);
                v.strip_suffix('?').unwrap_or(v)
            })
            .collect()
    };
    let (mut only, mut kept) = (HashSet::new(), HashSet::new());
    for feature in node["features"].as_array().into_iter().flatten() {
        let Some(feature) = feature.as_str() else {
            continue;
        };
        match hosts.contains(feature) {
            true => only.extend(named(feature)),
            false => kept.extend(named(feature)),
        }
    }
    package["dependencies"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|d| d["optional"].as_bool() == Some(true))
        .filter_map(|d| {
            let name = d["name"].as_str()?;
            let key = d["rename"].as_str().unwrap_or(name);
            (only.contains(key) && !kept.contains(key)).then_some(name)
        })
        .collect()
}

/// How the hack names `package` (`cargo metadata`), with the features its
/// node resolved but its [`HOST_ONLY_FEATURES`]: a crates.io version, a
/// path, or a Git source with the reference Cargo.lock has; `None` for
/// other registries.
pub(super) fn hack_spec(
    package: &serde_json::Value,
    node: Option<&serde_json::Value>,
) -> Option<String> {
    let name = package["name"].as_str()?;
    let features: Vec<String> = node
        .and_then(|n| n["features"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|f| f.as_str())
        .filter(|f| !host_only_features(package).any(|h| h == *f))
        .map(|f| format!("{f:?}"))
        .collect();
    let source = match package["source"].as_str() {
        None => {
            let dir = Path::new(package["manifest_path"].as_str()?).parent()?;
            format!("path = {:?}", dir.to_string_lossy())
        }
        Some(
            "registry+https://github.com/rust-lang/crates.io-index"
            | "sparse+https://index.crates.io/",
        ) => format!("version = \"{}\"", package["version"].as_str()?),
        Some(git) => {
            let url = git.strip_prefix("git+")?;
            let url = url.split('#').next()?;
            let (url, query) = url.split_once('?').unwrap_or((url, ""));
            let mut spec = format!("git = {url:?}");
            for pair in query.split('&').filter(|p| !p.is_empty()) {
                let (key, value) = pair.split_once('=')?;
                if !matches!(key, "branch" | "tag" | "rev") {
                    return None;
                }
                spec.push_str(&format!(", {key} = {value:?}"));
            }
            spec
        }
    };
    Some(format!(
        "{{ package = {name:?}, {source}, default-features = false, features = [{}] }}",
        features.join(", ")
    ))
}

impl RustApp {
    /// The dependency on `<ws>/hack` ([`Self::unify_features`]).
    pub(super) fn hack_dependency(&self) -> String {
        format!(
            "workspace-hack = {{ package = {:?}, path = \"../hack\" }}",
            self.bin("hack")
        )
    }

    /// Writes `<ws>/hack` with no dependencies, unless it is there under
    /// its current name: the name follows the app's crates ([`bin_name`]),
    /// and one left from before they changed is no package the other
    /// members' `workspace-hack` dependency finds.
    pub(super) fn write_hack_placeholder(&self, ws: &Path) -> anyhow::Result<()> {
        let current = fs::read_to_string(ws.join("hack/Cargo.toml")).unwrap_or_default();
        let name = format!("\nname = {:?}\n", self.bin("hack"));
        if current.contains(&name) {
            return Ok(());
        }
        self.write_hack(ws, "", "")
    }

    /// Writes `<ws>/hack` with `dependencies`, and `key`, what they were
    /// worked out from ([`Self::hack_key`]), beside it in `hack/.key`.
    ///
    /// The manifest holds no key: an empty hack is the same file whoever
    /// writes it, so `nsh check` and `nsh test` taking turns leave it alone
    /// when the features unified are none. `hack/.key` holds the digest of
    /// the manifest the key was worked out for too, so it names only that
    /// manifest, whatever another `nsh` writes over it meanwhile
    /// ([`Self::hack_is_current`]).
    pub(super) fn write_hack(
        &self,
        ws: &Path,
        key: &str,
        dependencies: &str,
    ) -> anyhow::Result<()> {
        write(&ws.join("hack/lib.rs"), HACK_LIB_RS)?;
        let contents = format!(
            "# Generated by nsh (`RustApp::unify_features`): do not edit.\n\
             [package]\nname = {:?}\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n\
             [lib]\npath = \"lib.rs\"\n{dependencies}",
            self.bin("hack"),
        );
        write(&ws.join("hack/Cargo.toml"), &contents)?;
        if key.is_empty() {
            return Ok(());
        }
        write(&ws.join(HACK_KEY), &hack_key_line(key, contents.as_bytes()))
    }

    /// Whether `<ws>/hack` is the one worked out for `key`: `hack/.key`
    /// names `key` and the manifest there now.
    pub(super) fn hack_is_current(ws: &Path, key: &str) -> bool {
        let (Ok(line), Ok(manifest)) = (
            fs::read_to_string(ws.join(HACK_KEY)),
            fs::read(ws.join("hack/Cargo.toml")),
        ) else {
            return false;
        };
        line == hack_key_line(key, &manifest)
    }

    /// Makes the describing program, the headless runner and this
    /// machine's development host build one copy of what they share.
    ///
    /// The CLI builds each with its own `cargo build -p`, and Cargo
    /// unifies features only within one invocation: each program resolved
    /// `nsh-core`, `nsh-base`, their dependencies and the app's crates with
    /// its own features, and built them once per program (#1684). `<ws>/hack`,
    /// which the three depend on, names every package of the describing
    /// program's dependency tree with the features Cargo unifies over the
    /// workspace (`cargo metadata`), as cargo-hakari does, for this
    /// machine's target only. Cargo's `resolver.feature-unification =
    /// "workspace"` will replace it once it is stable.
    ///
    /// Best effort: when Cargo cannot say, or when the workspace's features
    /// would make the describing program build a package it does not build
    /// on its own ([`hack_dependencies`]), the hack stays empty and each
    /// program builds as before. It stays empty too when only the
    /// describing program is built for this machine (`nsh build`, `nsh
    /// check`, a package or a host for another target): it has nothing to
    /// share, and the hack would give it the features of this machine's
    /// hosts and runners. Those that need system libraries only the hosts
    /// use (WebKitGTK for Linux's web views) the hack never names
    /// ([`HOST_ONLY_FEATURES`]): `nsh test` builds without them.
    pub(super) fn unify_features(&self, ws: &Path) {
        if !self.unify {
            // Written only when it differs: a filled hack, or one under the
            // name of the app's former crates.
            let _ = self.write_hack(ws, "", "");
            return;
        }
        let Some(triple) = crate::runtime::rustc_host(None) else {
            return;
        };
        let key = self.hack_key(ws, &triple);
        if Self::hack_is_current(ws, &key) {
            return;
        }
        // From an empty hack, so a feature only the former hack asked for
        // goes.
        if self.write_hack(ws, "", "").is_err() {
            return;
        }
        // What the describing program builds alone, with the hack empty.
        let Some(own) = describe_packages(ws, &self.bin("describe"), &triple) else {
            return;
        };
        let metadata = cargo_command()
            .args(["metadata", "--format-version", "1", "--filter-platform"])
            .arg(&triple)
            .arg("--manifest-path")
            .arg(ws.join("Cargo.toml"))
            .stderr(std::process::Stdio::null())
            .output();
        let Ok(output) = metadata else { return };
        if !output.status.success() {
            return;
        }
        let Ok(metadata) = serde_json::from_slice::<serde_json::Value>(&output.stdout) else {
            return;
        };
        let dependencies = hack_dependencies(
            &metadata,
            &self.bin("describe"),
            &self.bin("hack"),
            &triple,
            &own,
        );
        // Keyed after the hack is in Cargo.lock's terms: the key leaves out
        // the hack's own entry.
        let _ = self.write_hack(ws, &key, &dependencies);
    }

    /// What the hack depends on: the target, the workspace's manifests,
    /// the app's crates' manifests and Cargo.lock without the hack's entry.
    pub(super) fn hack_key(&self, ws: &Path, triple: &str) -> String {
        let mut hash = Sha256::new();
        hash.update(triple);
        hash.update(env!("CARGO_PKG_VERSION"));
        // How the hack is made: one made before it was checked against the
        // describing program's own packages is made again.
        hash.update("own packages");
        // What the hack leaves out: a hack written before a change to it
        // is written again.
        hash.update(format!("{HOST_ONLY_FEATURES:?}"));
        let mut manifests = vec![ws.join("Cargo.toml")];
        if let Ok(entries) = fs::read_dir(ws) {
            let mut members: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.file_name().is_some_and(|n| n != "hack"))
                .map(|p| p.join("Cargo.toml"))
                .collect();
            members.sort();
            manifests.extend(members);
        }
        manifests.extend(self.crates.iter().map(|c| c.dir.join("Cargo.toml")));
        for manifest in manifests {
            if let Ok(text) = fs::read(&manifest) {
                hash.update(manifest.to_string_lossy().as_bytes());
                hash.update(&text);
            }
        }
        let lock = fs::read_to_string(ws.join("Cargo.lock")).unwrap_or_default();
        let hack = format!("name = {:?}\n", self.bin("hack"));
        for entry in lock.split("[[package]]\n") {
            if !entry.starts_with(&hack) {
                hash.update(entry);
            }
        }
        crate::hex(&hash.finalize())
    }
}
