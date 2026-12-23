//! The official nshm the prebuilt development host serves, so a TSX app
//! that uses only those runs without building Rust (nsh-docs
//! `dev/nshm.md`, "Dev-loop budget").
//!
//! The distribution's macOS host is built with its `nshm` feature: it links
//! `nsh-extra` with every module and `nsh-icon`'s `<Icon>` next to
//! `nsh/base`, and describes their sets when run with [`DESCRIBE`]. An app
//! with no crate of its own whose Rust nshm are all served ([`serves`]: `nsh-extra`, an
//! `nsh-icon` of the major version the host links and its icon sets, whose
//! Rust registers nothing) runs on that host as an
//! app without nshm does: no generated workspace, no Cargo. The app's
//! features still decide what it may import: the description leaves out
//! the modules of `nsh-extra` whose feature the app did not turn on.
//!
//! `nsh run` and `nsh dev` for macOS take this path, and so does `nsh
//! package --target macos` on Apple silicon when the prebuilt release
//! runner has them as parts ([`runner_serves`]): its link kit relinks it
//! with the modules of `nsh-extra` the app turns on and `nsh-icon` when the
//! app has it ([`runner_gates`]), and the kit's `nshm.json` holds what
//! `nsh-extra` declares for the package, the sections of the app's
//! features merged as Cargo's metadata would be ([`package_meta`]). The
//! other targets and an app with a crate of its own build as before.
//! `nsh-icon` is released on its own: an app locked to another major
//! version than [`NSH_ICON`] builds it.

use std::{
    io::Read as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use anyhow::Context as _;
use nsh_core::element::description::{Description, SetDescription};

use crate::rust_app::AppCrate;

/// The argument that makes the host describe the nshm it serves; keep in
/// sync with `crates/nsh-macos-host/src/main.rs`.
const DESCRIBE: &str = "--describe-nshm";

/// How long the host may take to describe the nshm it serves.
const DESCRIBE_TIMEOUT: Duration = Duration::from_secs(10);

/// The version requirement of `nsh-icon` the host links (the workspace's
/// `nsh-icon`): an app locked to a version it matches is served.
const NSH_ICON: &str = "^0.2";

/// The version of `nsh-icon` the prebuilt host and release runner link:
/// the workspace's, as `Cargo.lock` pins it.
const NSH_ICON_LINKED: &str = "0.2.4";

/// nsh-icon's icon sets (native-shell/nsh-icon `sets/`). Their icons reach TSX
/// as TS constants drawn by `nsh-icon`'s `<Icon>`; their
/// `#[native_module]` registers nothing and only makes the crate an nshm
/// (the Rust items are for Rust apps), so the host has nothing to link for
/// them.
const ICON_SETS: &[&str] = &[
    "nsh-icon-heroicons",
    "nsh-icon-lucide",
    "nsh-icon-phosphor",
    "nsh-icon-remix",
    "nsh-icon-tabler",
];

/// The file of a release runner's link kit with what the official nshm it
/// links declare (`[package.metadata.nsh]` by package, `cargo xtask dist`).
const KIT_NSHM: &str = "nshm.json";

/// The gate of `nsh-icon`'s part in the release runner
/// (`crates/nsh-macos-app/build.rs`).
const ICON_GATE: &str = "nsh_part_icon";

/// The served nshm of the app [`app_nshm`] took last: each package and
/// the features the app turns on.
static SERVED: Mutex<Vec<(String, Vec<String>)>> = Mutex::new(Vec::new());

/// The specifier apps import `nsh-extra`'s modules from, its package's
/// name.
pub(crate) const EXTRA_SPECIFIER: &str = "nsh-extra";

/// Each export of `nsh-extra` and the feature that makes it.
pub(crate) const EXTRA_EXPORTS: &[(&str, &str)] = &[
    ("Camera", "camera"),
    ("Location", "location"),
    ("Photos", "photos"),
    ("PhotosPicker", "photos"),
    ("Push", "push"),
    ("Share", "share"),
    ("Speech", "speech"),
    ("SpeechSession", "speech"),
];

/// The sets of the Rust nshm of the app whose entry is `entry`, linked for
/// `target`, when the development host serves every one of them ([`sets_of`]);
/// `None` when the app has a crate of its own, no Rust nshm, one the host
/// does not serve, or the host does not describe them.
pub(crate) fn app_nshm(
    entry: &Path,
    target: Option<nsh_core::platform::Os>,
) -> anyhow::Result<Option<Vec<SetDescription>>> {
    let Ok(entry) = dunce::canonicalize(entry) else {
        return Ok(None);
    };
    if crate::rust_app::is_root(&entry) {
        return Ok(None);
    }
    let dir = nsh_bundler::app_dir::app_dir_of(&entry);
    let Some(text) = nsh_bundler::app_dir::read_optional(&dir.join("nsh.json"))
        .with_context(|| format!("read {}", dir.join("nsh.json").display()))?
    else {
        return Ok(None);
    };
    let config: serde_json::Value = serde_json::from_str(&text).context("nsh.json is not JSON")?;
    if config.get("rust").is_some() {
        return Ok(None);
    }
    let nsh_of = || crate::rust_app::Nsh::for_app(&[]);
    let crates: Vec<AppCrate> = crate::nshm::crates(&dir, &config, &nsh_of, target)?
        .into_iter()
        .map(|(_, c)| c)
        .collect();
    if crates.is_empty() || !crates.iter().all(serves) {
        return Ok(None);
    }
    // A host that cannot say what it serves, or another nsh's, is one the
    // app's nshm are built for instead.
    match described() {
        Ok(d) if d.nsh == crate::rust_app::VERSION => {
            let sets = sets_of(d, &crates)?;
            *SERVED.lock().unwrap_or_else(|e| e.into_inner()) = crates
                .iter()
                .map(|c| (c.package().to_owned(), c.features().to_vec()))
                .collect();
            Ok(Some(sets))
        }
        Ok(d) => {
            crate::ui::warn(format!(
                "the development host is nsh {} and this nsh is {}: building the app's nshm",
                d.nsh,
                crate::rust_app::VERSION
            ));
            Ok(None)
        }
        Err(e) => {
            crate::ui::warn(format!("{e:#}: building the app's nshm"));
            Ok(None)
        }
    }
}

/// Whether the prebuilt host serves `krate`, an nshm of the app:
/// `nsh-extra` as nsh's own (not a fork by path or Git), and `nsh-icon`
/// and its icon sets ([`ICON_SETS`]) from crates.io at a version the
/// host's `nsh-icon` matches.
pub(crate) fn serves(krate: &AppCrate) -> bool {
    match krate.package() {
        "nsh-extra" => krate.is_nsh(),
        name if name == "nsh-icon" || ICON_SETS.contains(&name) => {
            // Installed from crates.io: `<nshm>/<name>/<version>`.
            let installed = nsh_bundler::nshm::installed_dir()
                .and_then(|d| dunce::canonicalize(d).ok())
                .map(|d| d.join(name));
            installed.is_some_and(|d| krate.dir().parent() == Some(d.as_path()))
                && krate
                    .dir()
                    .file_name()
                    .and_then(|v| v.to_str())
                    .is_some_and(icon_matches)
        }
        _ => false,
    }
}

/// The version of nshm `name` from `source` (as `nsh.lock` has them) that
/// the prebuilt runner links when it serves an app locked to `version`
/// ([`serves`]): `nsh-icon` from crates.io; `None` for nshm apps build.
pub(crate) fn runner_links(
    name: &str,
    source: Option<&str>,
    version: &str,
) -> Option<&'static str> {
    (name == "nsh-icon" && source == Some("crates.io") && icon_matches(version))
        .then_some(NSH_ICON_LINKED)
}

fn icon_matches(version: &str) -> bool {
    let (Ok(req), Ok(version)) = (
        semver::VersionReq::parse(NSH_ICON),
        semver::Version::parse(version),
    ) else {
        return false;
    };
    req.matches(&version)
}

/// The sets of `crates` (all [`serves`]) in `described`, as the host serves
/// them to this app: `nsh-extra` with only the modules of its features.
fn sets_of(described: &Description, crates: &[AppCrate]) -> anyhow::Result<Vec<SetDescription>> {
    let mut sets = Vec::new();
    for krate in crates {
        if ICON_SETS.contains(&krate.package()) {
            // Nothing native: their TSX comes from their `"exports"`.
            continue;
        }
        let mut set = described
            .sets
            .iter()
            .find(|s| s.specifier == krate.package())
            .cloned()
            .with_context(|| format!("the development host serves no {}", krate.package()))?;
        if krate.package() == "nsh-extra" {
            set.exports.retain(|e| {
                EXTRA_EXPORTS
                    .iter()
                    .find(|(name, _)| *name == e.name)
                    .is_none_or(|(_, feature)| krate.features().iter().any(|f| f == feature))
            });
        }
        sets.push(set);
    }
    Ok(sets)
}

/// The description of the nshm the development host serves, asked of it
/// once ([`DESCRIBE`]).
fn described() -> anyhow::Result<&'static Description> {
    static DESCRIBED: OnceLock<Description> = OnceLock::new();
    if let Some(d) = DESCRIBED.get() {
        return Ok(d);
    }
    let host = crate::runtime::file(crate::runtime::Platform::MacOs, false)?;
    // A host without the `nshm` feature (an older runtime) does not know
    // the argument and starts as a host: it gets [`DESCRIBE_TIMEOUT`].
    let mut child = Command::new(&host)
        .arg(DESCRIBE)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("run {}", host.display()))?;
    let mut stdout = child.stdout.take().context("no output of the host")?;
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        text
    });
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if started.elapsed() > DESCRIBE_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let text = reader.join().unwrap_or_default();
    anyhow::ensure!(
        status.is_some_and(|s| s.success()),
        "{} does not describe the nshm it serves",
        host.display()
    );
    let description = Description::from_json(&text)
        .map_err(|e| anyhow::anyhow!("the description of the host's nshm: {e}"))?;
    Ok(DESCRIBED.get_or_init(|| description))
}

/// Whether a host built for this command serves the nshm: the
/// distribution's (or `NSH_RUNTIME`'s) host, not one a checkout builds.
pub(crate) fn available() -> bool {
    cfg!(target_os = "macos")
        && (std::env::var_os("NSH_RUNTIME").is_some() || crate::runtime::cli_checkout().is_none())
}

/// The prebuilt release runner's link kit when it has the official nshm as
/// parts (the `nshm` feature of `nsh-macos-app`, built by `cargo xtask
/// dist` on Apple silicon): `nsh package --target macos` then packages an
/// app whose Rust nshm are all served with no Cargo.
pub(crate) fn runner_serves() -> Option<PathBuf> {
    if !cfg!(all(target_os = "macos", target_arch = "aarch64")) || !available() {
        return None;
    }
    let runner = crate::runtime::file(crate::runtime::Platform::MacOs, true).ok()?;
    let kit = crate::runner_link::kit_for(&runner)?;
    let args = std::fs::read_to_string(kit.join("link.rsp")).ok()?;
    (kit.join(KIT_NSHM).is_file() && args.contains(&format!("_{ICON_GATE}"))).then_some(kit)
}

/// Whether [`app_nshm`] served this command's app its Rust nshm.
pub(crate) fn served() -> bool {
    !SERVED.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
}

/// The gates of the release runner's parts the served nshm of the app need
/// ([`SERVED`]): `nsh_part_extra_<module>` for each module of `nsh-extra`
/// the app turns on, [`ICON_GATE`] for `nsh-icon` or one of its icon sets.
pub(crate) fn runner_gates() -> Vec<String> {
    gates_of(&SERVED.lock().unwrap_or_else(|e| e.into_inner()))
}

fn gates_of(served: &[(String, Vec<String>)]) -> Vec<String> {
    let mut gates = Vec::new();
    for (package, features) in served {
        match package.as_str() {
            "nsh-extra" => gates.extend(features.iter().map(|f| format!("nsh_part_extra_{f}"))),
            name if name == "nsh-icon" || ICON_SETS.contains(&name) => {
                gates.push(ICON_GATE.to_owned());
            }
            _ => {}
        }
    }
    gates.sort();
    gates.dedup();
    gates
}

/// What the served nshm of the app declare for its package, from `kit`'s
/// [`KIT_NSHM`]: `None` when [`app_nshm`] served the app nothing.
pub(crate) fn package_meta(kit: &Path) -> anyhow::Result<Option<crate::module_meta::ModuleMeta>> {
    let served = SERVED.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if served.is_empty() {
        return Ok(None);
    }
    let path = kit.join(KIT_NSHM);
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    let declared: serde_json::Value =
        serde_json::from_str(&text).with_context(|| format!("{} is not JSON", path.display()))?;
    let (meta, warnings) =
        crate::module_meta::ModuleMeta::from_metadata(&metadata_of(&declared, &served, kit))?;
    for warning in warnings {
        crate::ui::warn(warning);
    }
    Ok(Some(meta))
}

/// `cargo metadata`'s output as [`crate::module_meta::ModuleMeta::from_metadata`]
/// reads it, for the `served` packages that `declared` has metadata of, each
/// resolved with the features the app turns on.
fn metadata_of(
    declared: &serde_json::Value,
    served: &[(String, Vec<String>)],
    kit: &Path,
) -> serde_json::Value {
    let mut packages = Vec::new();
    let mut nodes = Vec::new();
    for (package, features) in served {
        let Some(nsh) = declared.get(package) else {
            continue;
        };
        packages.push(serde_json::json!({
            "id": package,
            "name": package,
            "metadata": { "nsh": nsh },
            "manifest_path": kit.join(package).join("Cargo.toml"),
        }));
        nodes.push(serde_json::json!({ "id": package, "features": features }));
    }
    serde_json::json!({ "packages": packages, "resolve": { "nodes": nodes } })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unreadable_config_is_an_error() {
        let dir = std::env::temp_dir().join(format!("nsh-runtime-nshm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("App.tsx");
        std::fs::write(&entry, "").unwrap();
        std::fs::write(dir.join("nsh.json"), b"{ \"name\": \"Caf\xe9\" }").unwrap();
        let error = app_nshm(&entry, None).unwrap_err();
        assert!(format!("{error:#}").contains("nsh.json"), "{error:#}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn serves_nsh_icon_of_the_linked_major_version() {
        assert!(icon_matches("0.2.1"));
        assert!(icon_matches("0.2.3"));
        assert!(!icon_matches("0.3.0"));
        assert!(!icon_matches("0.1.9"));
        assert!(!icon_matches("not a version"));
    }

    fn set(specifier: &str, exports: &[&str]) -> serde_json::Value {
        serde_json::json!({
            "specifier": specifier,
            "exports": exports.iter().map(|e| serde_json::json!({"name": e, "kind": "module"})).collect::<Vec<_>>(),
            "declarations": "",
            "reexports": { "values": [], "types": [] },
            "native_values": [],
            "assets": [],
            "undocumented": [],
        })
    }

    #[test]
    fn nsh_extra_serves_only_the_modules_the_app_turns_on() {
        let text = serde_json::json!({
            "format": nsh_core::element::description::FORMAT,
            "nsh": crate::rust_app::VERSION,
            "sets": [
                set("nsh-extra", &["Camera", "Location", "Photos", "PhotosPicker", "Push", "Share", "Speech"]),
                set("nsh-icon", &["Icon"]),
            ],
        });
        let described = Description::from_json(&text.to_string()).unwrap();
        let extra = AppCrate::new("nsh-extra".into(), "/x".into())
            .with_features(vec!["speech".into(), "photos".into()]);
        let icon = AppCrate::new("nsh-icon".into(), "/y".into());
        let sets = sets_of(&described, &[extra, icon.clone()]).unwrap();
        let names =
            |s: &SetDescription| s.exports.iter().map(|e| e.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&sets[0]), ["Photos", "PhotosPicker", "Speech"]);
        assert_eq!(names(&sets[1]), ["Icon"]);
        // Only the sets the app has; an icon set brings none of its own.
        let lucide = AppCrate::new("nsh-icon-lucide".into(), "/z".into());
        let only_icon = sets_of(&described, &[icon, lucide]).unwrap();
        assert_eq!(only_icon.len(), 1);
        assert_eq!(only_icon[0].specifier, "nsh-icon");
    }

    #[test]
    fn every_extra_feature_has_its_exports() {
        let manifest = include_str!("../../nsh-extra/Cargo.toml");
        let features = &manifest[manifest.find("[features]").unwrap()..];
        let features = &features[..features.find("\n[dependencies]").unwrap()];
        for line in features.lines() {
            let Some((name, _)) = line.split_once(" = [") else {
                continue;
            };
            if name == "default" {
                continue;
            }
            assert!(
                EXTRA_EXPORTS.iter().any(|(_, f)| *f == name),
                "EXTRA_EXPORTS has no export of nsh-extra's feature {name}"
            );
        }
    }

    #[test]
    fn extra_exports_name_existing_features() {
        let manifest = include_str!("../../nsh-extra/Cargo.toml");
        for (_, feature) in EXTRA_EXPORTS {
            assert!(
                manifest.contains(&format!("\n{feature} = [")),
                "nsh-extra has no feature {feature}"
            );
        }
    }

    /// The runner links the workspace's `nsh-icon`, a version it serves.
    #[test]
    fn the_runner_links_the_workspace_nsh_icon() {
        let lock =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.lock"))
                .unwrap();
        let locked = lock
            .split("[[package]]")
            .find(|p| p.contains("\nname = \"nsh-icon\"\n"))
            .and_then(|p| p.lines().find_map(|l| l.strip_prefix("version = ")))
            .map(|v| v.trim_matches('"'));
        assert_eq!(locked, Some(NSH_ICON_LINKED));
        assert!(icon_matches(NSH_ICON_LINKED));
        assert_eq!(
            runner_links("nsh-icon", Some("crates.io"), "0.2.9"),
            Some(NSH_ICON_LINKED)
        );
        assert_eq!(runner_links("nsh-icon", Some("crates.io"), "0.3.0"), None);
        assert_eq!(
            runner_links("nsh-icon", Some("git+https://example.com/icon"), "0.2.9"),
            None
        );
        assert_eq!(runner_links("nsh-extra", Some("crates.io"), "0.2.9"), None);
    }

    /// Each module of `nsh-extra` is the part `extra-<module>` a host
    /// reports (`nsh_engine::HOST_PARTS`), linked by the runner's gate for
    /// it, and every such part is a module.
    #[test]
    fn extra_modules_are_host_parts() {
        let features: Vec<&str> = EXTRA_EXPORTS.iter().map(|(_, f)| *f).collect();
        for feature in &features {
            let part = format!("extra-{feature}");
            assert!(
                nsh_engine::HOST_PARTS.contains(&part.as_str()),
                "a host does not report `{part}`"
            );
            let served = [("nsh-extra".to_owned(), vec![(*feature).to_owned()])];
            assert_eq!(gates_of(&served), [crate::native_features::gate_of(&part)]);
        }
        for part in nsh_engine::HOST_PARTS {
            if let Some(module) = part.strip_prefix("extra-") {
                assert!(
                    features.contains(&module),
                    "nsh-extra has no module {module}"
                );
            }
        }
    }

    #[test]
    fn the_runner_keeps_the_parts_of_the_served_nshm() {
        let served = vec![
            (
                "nsh-extra".to_owned(),
                vec!["speech".to_owned(), "share".to_owned()],
            ),
            ("nsh-icon".to_owned(), Vec::new()),
            ("nsh-icon-lucide".to_owned(), Vec::new()),
        ];
        assert_eq!(
            gates_of(&served),
            [
                "nsh_part_extra_share",
                "nsh_part_extra_speech",
                "nsh_part_icon"
            ]
        );
        let only_lucide = vec![("nsh-icon-lucide".to_owned(), Vec::new())];
        assert_eq!(gates_of(&only_lucide), ["nsh_part_icon"]);
        assert!(gates_of(&[("nsh-extra".to_owned(), Vec::new())]).is_empty());
    }

    #[test]
    fn the_package_takes_the_sections_of_the_features_on() {
        use crate::{module_meta::Platform, package::AppConfig};
        let declared = serde_json::json!({
            "nsh-extra": {
                "features": {
                    "speech": { "macos": {
                        "infoPlist": { "NSSpeechRecognitionUsageDescription": "speech" },
                        "entitlements": { "com.apple.security.device.audio-input": true },
                    } },
                    "location": { "macos": {
                        "infoPlist": { "NSLocationUsageDescription": "location" },
                    } },
                },
            },
        });
        let meta = |features: &[&str]| {
            let served = vec![(
                "nsh-extra".to_owned(),
                features.iter().map(|f| (*f).to_owned()).collect(),
            )];
            let json = metadata_of(&declared, &served, Path::new("/kit"));
            let (meta, _) = crate::module_meta::ModuleMeta::from_metadata(&json).unwrap();
            let mut config = AppConfig::default();
            meta.apply(&mut config, Platform::Macos).unwrap();
            config.macos
        };
        let speech = meta(&["speech"]);
        assert!(
            speech
                .info_plist
                .contains_key("NSSpeechRecognitionUsageDescription")
        );
        assert!(!speech.info_plist.contains_key("NSLocationUsageDescription"));
        assert!(
            speech
                .entitlements
                .contains_key("com.apple.security.device.audio-input")
        );
        let none = meta(&[]);
        assert!(none.info_plist.is_empty());
        assert!(none.entitlements.is_empty());
    }
}
