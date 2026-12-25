//! Keeps a generated workspace's `Cargo.lock` on the nsh it builds with.
//!
//! Built against a checkout or a nightly, the generated workspace patches
//! nsh's crates.io crates to it (`[patch.crates-io]`). A `Cargo.lock` written
//! before, by an nsh release or by an nsh that patched fewer crates, still
//! locks some of them at crates.io versions. Cargo then leaves the patches
//! out, or fails to select a version when a crates.io crate asks for a newer
//! `nsh-base` than the patched one. Updating just those packages lets Cargo
//! pick the patches again; nothing else in the lock moves.
//!
//! Built with a release, the generated crates ask crates.io for exactly that
//! release, but a crate whose requirement also accepts others
//! (`nsh-core = ">=0.7"`) gets whichever Cargo likes: the newest one without a
//! lock, the one an earlier nsh locked with it. [`share_release`] moves those
//! to the release too.

use std::{
    path::Path,
    process::{Command, Stdio},
};

/// The packages named in `names` that `lock` takes from a registry, as
/// `name@version` (what `cargo update -p` takes).
pub(crate) fn registry_packages(lock: &str, names: &[&str]) -> Vec<String> {
    let mut found = Vec::new();
    for entry in lock.split("[[package]]") {
        let value = |key: &str| {
            entry.lines().find_map(|line| {
                line.strip_prefix(key)?
                    .trim_start()
                    .strip_prefix('=')?
                    .trim()
                    .strip_prefix('"')?
                    .strip_suffix('"')
            })
        };
        let (Some(name), Some(version), Some(source)) =
            (value("name"), value("version"), value("source"))
        else {
            continue;
        };
        let registry = source.starts_with("registry+") || source.starts_with("sparse+");
        if registry && names.contains(&name) {
            found.push(format!("{name}@{version}"));
        }
    }
    found
}

/// Moves the packages of `names` that the workspace `ws`'s lock still takes
/// from crates.io onto the patches its manifest has for them, then warns
/// about any Cargo keeps on crates.io: an app crate asks for a version the
/// patched nsh (`version`) does not satisfy, and the build would mix two
/// nsh cores.
pub(crate) fn follow_patches(ws: &Path, names: &[&str], version: &str) {
    let lock = ws.join("Cargo.lock");
    let read = || std::fs::read_to_string(&lock).unwrap_or_default();
    let stale = registry_packages(&read(), names);
    if stale.is_empty() {
        return;
    }
    let mut cmd = crate::rust_app::cargo_command();
    cmd.arg("update")
        .arg("--manifest-path")
        .arg(ws.join("Cargo.toml"));
    for spec in &stale {
        cmd.args(["-p", spec]);
    }
    // Cargo's own output names every package it moves; a failure shows
    // again, with the reason, when the build resolves the workspace.
    let _ = cmd.stdout(Stdio::null()).stderr(Stdio::null()).status();
    let left = registry_packages(&read(), names);
    if !left.is_empty() {
        eprintln!(
            "warning: {} still come from crates.io, not from nsh {version} that builds the app: \
             a crate of the app asks for a newer version. Lower its requirement on nsh's crates \
             to one nsh {version} meets (\"{}\"), or build with a newer nsh.",
            left.join(", "),
            minor(version),
        );
    }
}

/// Has every crate of the workspace `ws` take nsh's crates (`names`) from
/// crates.io at `version`, the release its generated crates ask for, so the
/// app links one `nsh-core`. A lock without that `nsh-core` yet is resolved
/// here first, as the build would. Runs no Cargo command when `version`'s is
/// the only one in it.
///
/// A crate whose requirement does not accept `version` keeps the lock as it
/// is: the build stops with that crate's name (`rust_app::linked_twice`).
pub(crate) fn share_release(ws: &Path, names: &[&str], version: &str) {
    share_release_with(ws, names, version, crate::rust_app::cargo_command);
}

/// [`share_release`] with the `cargo` that `cargo` makes.
fn share_release_with(ws: &Path, names: &[&str], version: &str, cargo: impl Fn() -> Command) {
    let run = |args: &[&str]| {
        // Cargo reports a failure again, with the reason, when the build
        // resolves the workspace.
        let _ = cargo()
            .args(args)
            .arg("--manifest-path")
            .arg(ws.join("Cargo.toml"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    };
    let lock = ws.join("Cargo.lock");
    let read = |names: &[&str]| {
        registry_packages(&std::fs::read_to_string(&lock).unwrap_or_default(), names)
    };
    let shared = || read(&["nsh-core"]) == [format!("nsh-core@{version}")];
    if shared() {
        return;
    }
    // Brings the lock up to the manifests, moving nothing else: `--precise`
    // on one an earlier nsh wrote, without `version` in it yet, leaves some
    // crates on the other release.
    run(&["update", "--workspace"]);
    if shared() {
        return;
    }
    // All in one command: `nsh-base` of another release asks for that
    // release's `nsh-core`, so neither moves alone.
    let mut others = read(names);
    others.retain(|spec| !spec.ends_with(&format!("@{version}")));
    if others.is_empty() {
        return;
    }
    let mut args = vec!["update", "--precise", version];
    for spec in &others {
        args.extend(["-p", spec]);
    }
    run(&args);
}

/// `0.7` of `0.7.1`: the requirement any patch release of the series meets.
fn minor(version: &str) -> String {
    version.splitn(3, '.').take(2).collect::<Vec<_>>().join(".")
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCK: &str = r#"
[[package]]
name = "nsh-base"
version = "0.7.0"
source = "git+https://github.com/longbridge/nsh?rev=7d701ea6#7d701ea6"

[[package]]
name = "nsh-platform-tui"
version = "0.7.1"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "00"

[[package]]
name = "nsh-tui-host"
version = "0.7.1"
source = "sparse+https://index.crates.io/"

[[package]]
name = "serde"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "nsh-core"
version = "0.7.0"
"#;

    #[test]
    fn only_nsh_crates_from_a_registry_are_stale() {
        let names = ["nsh-base", "nsh-core", "nsh-platform-tui", "nsh-tui-host"];
        assert_eq!(
            registry_packages(LOCK, &names),
            ["nsh-platform-tui@0.7.1", "nsh-tui-host@0.7.1"]
        );
        assert!(registry_packages("", &names).is_empty());
    }

    /// Adds `name` at `version` to the index of the local registry `dir`
    /// (Cargo's `local-registry` source), depending on `dependencies`
    /// (names and requirements). Resolving reads nothing but the index.
    fn publish(dir: &Path, name: &str, version: &str, dependencies: &[(&str, &str)]) {
        use std::io::Write as _;

        let deps: Vec<_> = dependencies
            .iter()
            .map(|(name, req)| {
                serde_json::json!({
                    "name": name, "req": req, "features": [], "optional": false,
                    "default_features": true, "target": null, "kind": "normal"
                })
            })
            .collect();
        let line = serde_json::json!({
            "name": name, "vers": version, "deps": deps, "cksum": "0".repeat(64),
            "features": {}, "yanked": false
        });
        let index = dir.join("index").join(&name[..2]).join(&name[2..4]);
        std::fs::create_dir_all(&index).unwrap();
        let mut file = std::fs::File::options()
            .create(true)
            .append(true)
            .open(index.join(name))
            .unwrap();
        writeln!(file, "{line}").unwrap();
    }

    /// An nshm asking for `nsh-core >=0.7` takes the release the app builds
    /// with, not the newest one (a workspace with no lock) nor the one an
    /// earlier nsh locked (longbridge/nsh#7410).
    #[test]
    fn an_open_requirement_takes_the_release_that_builds_the_app() {
        let dir = std::env::temp_dir().join(format!("nsh-lock-share-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let registry = dir.join("registry");
        for version in ["0.8.0", "0.9.0", "0.10.1"] {
            let same = format!("^{version}");
            publish(&registry, "nsh-macros", version, &[]);
            publish(&registry, "nsh-core", version, &[("nsh-macros", &same)]);
            publish(&registry, "nsh-base", version, &[("nsh-core", &same)]);
        }
        let open = [("nsh-core", ">=0.7"), ("nsh-base", ">=0.7")];
        publish(&registry, "acme-icon", "0.2.4", &open);
        let ws = dir.join("ws");
        std::fs::create_dir_all(ws.join("src")).unwrap();
        std::fs::write(ws.join("src/lib.rs"), "").unwrap();
        let cargo = || {
            let mut cmd = Command::new(std::env::var_os("CARGO").unwrap_or("cargo".into()));
            cmd.args(["--config", "source.crates-io.replace-with='local'"])
                .arg("--config")
                .arg(format!(
                    "source.local.local-registry='{}'",
                    registry.to_string_lossy()
                ));
            cmd
        };
        let names = ["nsh-base", "nsh-core", "nsh-macros"];

        // No lock; then the app built with a later nsh, and an earlier one;
        // then a lock with none of nsh's crates.
        for (version, no_nsh) in [
            ("0.9.0", false),
            ("0.10.1", false),
            ("0.8.0", false),
            ("0.9.0", true),
        ] {
            if no_nsh {
                std::fs::write(ws.join("Cargo.lock"), "version = 4\n").unwrap();
            }
            std::fs::write(
                ws.join("Cargo.toml"),
                format!(
                    "[package]\nname = \"host\"\nversion = \"0.0.0\"\nedition = \"2021\"\n\n[workspace]\n\n[dependencies]\nnsh-core = \"={version}\"\nacme-icon = \"0.2\"\n"
                ),
            )
            .unwrap();
            share_release_with(&ws, &names, version, cargo);
            // Resolved as the build does next, moving nothing it need not.
            let resolved = cargo()
                .args(["update", "--workspace", "--manifest-path"])
                .arg(ws.join("Cargo.toml"))
                .output()
                .unwrap();
            assert!(
                resolved.status.success(),
                "{}",
                String::from_utf8_lossy(&resolved.stderr)
            );
            let lock = std::fs::read_to_string(ws.join("Cargo.lock")).unwrap();
            assert_eq!(
                registry_packages(&lock, &names),
                names.map(|name| format!("{name}@{version}"))
            );
        }
        // Nothing to move: no Cargo command.
        share_release_with(&ws, &names, "0.9.0", || panic!("runs Cargo"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_hint_asks_for_the_series() {
        assert_eq!(minor("0.7.1"), "0.7");
        assert_eq!(minor("1.2.3-nightly"), "1.2");
    }
}
