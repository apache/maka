//! What a package `nsh publish` signs needs of its host besides the
//! runtime (`nsh_package::Requirements`): the Rust nshm its bundle imports
//! (`requires`) and the runtime parts it does not load without
//! (`parts`), both worked out from what the bundle uses.
//!
//! - `requires`: each Rust nshm the app links ([`linked`]: those of its
//!   `nsh.lock`, and those its crates link through their `Cargo.toml`
//!   alone) whose specifier, or a submodule's under it, the bundle imports
//!   (every chunk), at the locked version (for one linked through Cargo,
//!   the version its set records, which its hosts report), the one the
//!   bundle was compiled against, or the
//!   version the prebuilt runner links when it serves the nshm at a lower
//!   one (`nsh-icon`, [`crate::runtime_nshm::runner_links`]), so the app's
//!   build from that runner runs the package. TSX nshm are inside the
//!   bundle, and the app's own crate and the runtime's modules ship with
//!   the host: none of them is listed. NSH's own nshm (`nsh-extra`,
//!   [`crate::rust_app::OWN_NSHM`]) are not listed either: their version
//!   is the runtime's, which `minRuntime` covers with its lowering; what a
//!   package needs of them is a module, a part. An nshm is required when
//!   the bundle imports it statically in any chunk, and optional when it
//!   reaches it only with a literal `import()`: a static import fails the
//!   load on a host without it, while `import()` rejects and the code goes
//!   on.
//! - `parts`: the parts a host reports (`nsh_engine::HOST_PARTS`)
//!   whose modules the bundle imports
//!   ([`native_features::imported_parts`]): those whose absence makes the
//!   package fail to load, `nsh/base`'s one by one and `nsh-extra`'s
//!   modules (`extra-<module>`). Only imports count: a global such as
//!   `crypto` that a host lacks fails when it is called, not when the
//!   package loads.
//!
//! Only what the bundle's imports tell is listed: a computed `import()`,
//! and `nsh/base` or `nsh-extra` taken whole, add nothing, and `nsh
//! publish` warns that the package's needs leave them out
//! ([`Needs::uncovered`]). Listing less leaves a host that lacks something
//! to refuse the package when it loads it, with a clear error; listing
//! more would refuse hosts that run it.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use nsh_package::NshmRequirement;

use crate::{native_features, nshm::LockedRust, rust_app::OWN_NSHM};

/// What a package needs besides the runtime.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Needs {
    /// The Rust nshm it calls into, by crate name.
    pub requires: BTreeMap<String, NshmRequirement>,
    /// The runtime parts it does not load without.
    pub parts: BTreeSet<String>,
    /// What the bundle may load that its imports do not tell, so neither
    /// list covers it: `None` when they tell everything.
    pub uncovered: Option<&'static str>,
}

impl Needs {
    /// Warns that what the package loads by [`Needs::uncovered`] is not
    /// in its needs.
    pub(crate) fn warn(&self) {
        if let Some(why) = self.uncovered {
            crate::ui::warn(format!(
                "{why}: the nshm and parts it loads that way are not in the package's needs, \
                 so a host without them refuses it when it loads it"
            ));
        }
    }
}

/// The Rust nshm the app in `dir` links: its `nsh.lock`'s
/// ([`crate::nshm::locked_rust`]), then those its crates link through
/// Cargo alone ([`crate::rust_app::nshm_linked_through_cargo`], from the
/// description of the app in `dir`). A host reports both kinds alike (each
/// set records its crate), so a package lists both.
pub(crate) fn linked(dir: &Path) -> anyhow::Result<Vec<LockedRust>> {
    Ok(with_cargo(
        crate::nshm::locked_rust(dir)?,
        crate::rust_app::nshm_linked_through_cargo(dir)?,
    ))
}

/// `locked` and those of `cargo` it does not name: an nshm both in the lock
/// and a Cargo dependency is linked once.
fn with_cargo(mut locked: Vec<LockedRust>, cargo: Vec<LockedRust>) -> Vec<LockedRust> {
    for n in cargo {
        if !locked.iter().any(|l| l.name == n.name) {
            locked.push(n);
        }
    }
    locked
}

/// What a package of a bundle that uses `uses` (`None`: not analyzed)
/// needs, `linked` the Rust nshm the app links ([`linked`]).
pub(crate) fn needs(uses: Option<&nsh_bundler::NativeUse>, linked: &[LockedRust]) -> Needs {
    let Some(uses) = uses else {
        return Needs {
            uncovered: Some("the bundle's imports were not read"),
            ..Needs::default()
        };
    };
    let requires = requires(uses, linked);
    let whole = |specifier: &str| {
        matches!(
            uses.imports.get(specifier),
            Some(nsh_bundler::Imported::All)
        )
    };
    let uncovered = if uses.computed_import {
        Some("the app loads modules by computed names, `import(name)`")
    } else if whole(nsh_base::SPECIFIER) {
        Some("the app takes nsh/base whole (`import * as`, `import(\"nsh/base\")`)")
    } else if whole(crate::runtime_nshm::EXTRA_SPECIFIER) {
        Some("the app takes nsh-extra whole (`import * as`, `import(\"nsh-extra\")`)")
    } else {
        None
    };
    Needs {
        requires,
        parts: native_features::imported_parts(uses)
            .into_iter()
            .map(str::to_owned)
            .collect(),
        uncovered,
    }
}

/// The Rust nshm of `linked` whose modules a bundle using `uses` imports
/// by literal specifiers, but NSH's own: optional when no import of them
/// is static.
fn requires(
    uses: &nsh_bundler::NativeUse,
    linked: &[LockedRust],
) -> BTreeMap<String, NshmRequirement> {
    // Each nshm imported, and whether any of its imports is static.
    let mut found: BTreeMap<&str, bool> = BTreeMap::new();
    for specifier in uses.imports.keys() {
        if let Some(n) = owner(specifier, linked) {
            *found.entry(n.name.as_str()).or_default() |= uses.static_imports.contains(specifier);
        }
    }
    linked
        .iter()
        .filter(|n| !OWN_NSHM.contains(&n.name.as_str()))
        .filter_map(|n| {
            let statically = *found.get(n.name.as_str())?;
            let requirement = NshmRequirement::new(version(n)).optional(!statically);
            Some((n.name.clone(), requirement))
        })
        .collect()
}

/// The version a package requires of `n`: the locked one, or the prebuilt
/// runner's when that runner serves `n` at a lower one.
fn version(n: &LockedRust) -> String {
    match crate::runtime_nshm::runner_links(&n.name, n.source.as_deref(), &n.version) {
        Some(runner) if !nsh_package::version_at_least(runner, &n.version) => runner.to_owned(),
        _ => n.version.clone(),
    }
}

/// The native modules `uses` imports that are neither the runtime's nor
/// NSH's own nshm: an nshm's or the host app's own crate's.
pub(crate) fn foreign_modules(uses: &nsh_bundler::NativeUse) -> Vec<&str> {
    uses.imports
        .keys()
        .map(String::as_str)
        .filter(|s| {
            !(*s == "nsh"
                || s.starts_with("nsh/")
                || s.starts_with("nsh:")
                || nsh_core::js::is_standard_module(s)
                || OWN_NSHM.contains(s))
        })
        .collect()
}

/// The nshm of `linked` that registers `specifier`: the one whose
/// specifier it is or is under (a submodule's), the longest when several
/// are.
fn owner<'a>(specifier: &str, linked: &'a [LockedRust]) -> Option<&'a LockedRust> {
    linked
        .iter()
        .filter(|n| {
            specifier == n.module
                || specifier
                    .strip_prefix(n.module.as_str())
                    .is_some_and(|rest| rest.starts_with('/'))
        })
        .max_by_key(|n| n.module.len())
}

/// How `nsh publish` prints what a package needs, the runtime
/// `min_runtime` or newer, the nshm `requires` and the parts `parts`:
/// `runtime >= 0.8.0, nshm acme-ui ^0.3.1, acme-maps ^1.0.0 (optional), parts editor, plot`.
pub(crate) fn text(
    min_runtime: &str,
    requires: &BTreeMap<String, NshmRequirement>,
    parts: &BTreeSet<String>,
) -> String {
    let mut text = format!("runtime >= {min_runtime}");
    if !requires.is_empty() {
        let nshm: Vec<String> = requires
            .iter()
            .map(|(name, r)| {
                let optional = if r.optional { " (optional)" } else { "" };
                format!("{name} ^{}{optional}", r.version)
            })
            .collect();
        text.push_str(&format!(", nshm {}", nshm.join(", ")));
    }
    if !parts.is_empty() {
        let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
        text.push_str(&format!(", parts {}", parts.join(", ")));
    }
    text
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn bundle(code: &str) -> nsh_bundler::NativeUse {
        let mut uses = nsh_bundler::NativeUse::default();
        uses.add(code, |s| {
            s == "nsh"
                || s == "zlib"
                || s == "crypto"
                || s == "nsh-extra"
                || s == "nsh-icon"
                || ["nsh/", "app/", "acme"].iter().any(|p| s.starts_with(p))
        });
        uses
    }

    /// An app in a temporary directory with `nsh.json` `config` and
    /// `nsh.lock` `lock`, its Rust nshm as [`crate::nshm::locked_rust`]
    /// reads them.
    /// Each call has a directory of its own: the tests run in parallel and
    /// several read the same app. `locked_rust` reads only the app's
    /// directory, nothing installed on the machine.
    fn locked(name: &str, config: serde_json::Value, lock: serde_json::Value) -> Vec<LockedRust> {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("nsh-requires-{name}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("nsh.json"), config.to_string()).unwrap();
        fs::write(dir.join(crate::nshm::LOCK), lock.to_string()).unwrap();
        let linked = crate::nshm::locked_rust(&dir).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        linked
    }

    /// An app with a Rust nshm (`acme-ui`, with a submodule), one linked
    /// only on some targets (`acme-maps`), one both Rust and TSX
    /// (`acme-gauge`), a TSX one (`acme-icons`) and NSH's own `nsh-extra`.
    fn app() -> Vec<LockedRust> {
        locked(
            "app",
            serde_json::json!({
                "rust": "native",
                "dependencies": {
                    "acme-ui": "^0.3",
                    "acme-maps": { "version": "^1", "targets": ["ios", "android"] },
                    "acme-gauge": "^1",
                    "acme-icons": { "github": "acme/icons", "version": "^2" },
                    "nsh-extra": { "version": "^0.8", "features": ["speech"] }
                }
            }),
            serde_json::json!({
                "version": 2,
                "packages": [
                    { "name": "acme-gauge", "version": "1.4.0", "source": "crates.io",
                      "module": "acme/gauge", "exports": { "acme-gauge": "src/index.tsx" } },
                    { "name": "acme-icons", "version": "2.1.0",
                      "source": "git+https://github.com/acme/icons?tag=v2.1.0",
                      "exports": { "acme-icons": "src/index.tsx" } },
                    { "name": "acme-maps", "version": "1.2.0", "source": "crates.io",
                      "module": "acme/maps" },
                    { "name": "acme-ui", "version": "0.3.4", "source": "crates.io",
                      "module": "acme/ui" },
                    { "name": "nsh-extra", "version": "0.8.1", "source": "crates.io",
                      "module": "nsh-extra" }
                ]
            }),
        )
    }

    fn names(needs: &Needs) -> Vec<&str> {
        needs.requires.keys().map(String::as_str).collect()
    }

    #[test]
    fn only_the_imported_rust_nshm_are_required() {
        let linked = app();
        // The TSX nshm is not a Rust one.
        assert_eq!(
            linked.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(),
            ["acme-gauge", "acme-maps", "acme-ui", "nsh-extra"]
        );
        // nsh's own modules and the app's own crate's (not in the lock):
        // nothing.
        let own = bundle(
            "import { View } from 'nsh'; import { Button } from 'nsh/base'; \
             import { Chart } from 'app/native'; View; Button; Chart;",
        );
        assert!(names(&needs(Some(&own), &linked)).is_empty());
        // A submodule's import requires its nshm; the others are left out.
        let sub = bundle("import { Grid } from 'acme/ui/grid'; Grid;");
        let n = needs(Some(&sub), &linked);
        assert_eq!(names(&n), ["acme-ui"]);
        // At the locked version.
        assert_eq!(n.requires["acme-ui"], NshmRequirement::new("0.3.4"));
        // The Rust module of an nshm that is TSX too, as its TSX, now in
        // the bundle, imports it.
        let both = bundle("import { gauge } from 'acme/gauge'; gauge;");
        assert_eq!(names(&needs(Some(&both), &linked)), ["acme-gauge"]);
        // A specifier that only starts like a module's is another one.
        let other = bundle("import { x } from 'acme/uix'; x;");
        assert!(names(&needs(Some(&other), &linked)).is_empty());
    }

    /// An nshm the app's crates link through Cargo alone is required as a
    /// locked one is, at the version its set records; one the lock pins too
    /// keeps the lock's, and NSH's own stay out.
    #[test]
    fn nshm_linked_through_cargo_are_required_too() {
        let cargo = |name: &str, version: &str, module: &str| LockedRust {
            name: name.into(),
            version: version.into(),
            source: None,
            module: module.into(),
            dir: None,
            commit: None,
        };
        let linked = with_cargo(
            app(),
            vec![
                cargo("acme-charts", "2.0.1", "acme/charts"),
                cargo("acme-ui", "0.3.9", "acme/ui"),
                cargo("nsh-extra", "0.8.1", "nsh-extra"),
            ],
        );
        assert_eq!(
            linked.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(),
            [
                "acme-gauge",
                "acme-maps",
                "acme-ui",
                "nsh-extra",
                "acme-charts"
            ]
        );
        let uses = bundle(
            "import { Chart } from 'acme/charts'; import { Grid } from 'acme/ui/grid'; \
             import { speak } from 'nsh-extra'; Chart; Grid; speak;",
        );
        let n = needs(Some(&uses), &linked);
        assert_eq!(names(&n), ["acme-charts", "acme-ui"]);
        assert_eq!(n.requires["acme-charts"], NshmRequirement::new("2.0.1"));
        assert_eq!(n.requires["acme-ui"], NshmRequirement::new("0.3.4"));
        // An app whose crates link none through Cargo: the lock's alone.
        assert_eq!(with_cargo(app(), Vec::new()), app());
    }

    /// `linked` takes the nshm an app's crates link through Cargo from the
    /// description of the app in the directory it is given: an extension's
    /// host (`nsh publish --extension --app <dir>`), not another app this
    /// process described, which may have been described after it. An app
    /// without crates of its own links none and is not described.
    #[test]
    fn nshm_linked_through_cargo_are_those_of_the_app_in_dir() {
        let root = std::env::temp_dir().join(format!("nsh-requires-cargo-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let app = |name: &str, config: serde_json::Value| {
            let dir = root.join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("nsh.json"), config.to_string()).unwrap();
            dir
        };
        let cargo = |name: &str, version: &str, module: &str| LockedRust {
            name: name.into(),
            version: version.into(),
            source: None,
            module: module.into(),
            dir: None,
            commit: None,
        };
        // The host's crate depends on `acme-charts` in its `Cargo.toml`
        // alone (no `nsh.lock`); another app, described after it, on
        // `acme-ui`. Each is recorded as describing it records it.
        let host = app(
            "host",
            serde_json::json!({
                "id": "com.example.host",
                "rust": "native",
                "extensions": { "api": "1.0", "roots": [] }
            }),
        );
        let other = app("other", serde_json::json!({ "rust": "native" }));
        crate::rust_app::set_cargo_nshm(
            &dunce::canonicalize(&host).unwrap(),
            vec![cargo("acme-charts", "2.0.1", "acme/charts")],
        );
        crate::rust_app::set_cargo_nshm(
            &dunce::canonicalize(&other).unwrap(),
            vec![cargo("acme-ui", "0.3.9", "acme/ui")],
        );
        let host_linked = linked(&host).unwrap();
        assert_eq!(host_linked, [cargo("acme-charts", "2.0.1", "acme/charts")]);
        assert_eq!(
            linked(&other).unwrap(),
            [cargo("acme-ui", "0.3.9", "acme/ui")]
        );
        // The extension's import of the host's Cargo-linked nshm is a
        // requirement at the version its set records.
        let uses = bundle("import { Chart } from 'acme/charts'; Chart;");
        let n = needs(Some(&uses), &host_linked);
        assert_eq!(names(&n), ["acme-charts"]);
        assert_eq!(n.requires["acme-charts"], NshmRequirement::new("2.0.1"));
        // No crates of its own, or no app: none, with nothing to describe.
        let plain = app("plain", serde_json::json!({ "id": "com.example.plain" }));
        assert!(linked(&plain).unwrap().is_empty());
        assert!(linked(&root.join("missing")).unwrap().is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    /// NSH's own nshm go with the runtime's version: never required, and
    /// their modules are parts.
    #[test]
    fn nsh_extra_is_parts_not_a_requirement() {
        let uses = bundle(
            "import { Speech, Camera } from 'nsh-extra'; import { Grid } from 'acme/ui'; \
             Speech; Camera; Grid;",
        );
        let n = needs(Some(&uses), &app());
        assert_eq!(names(&n), ["acme-ui"]);
        assert_eq!(
            n.parts,
            BTreeSet::from(["extra-camera".to_owned(), "extra-speech".to_owned()])
        );
        assert_eq!(n.uncovered, None);
        // `SpeechSession` is the speech module's too.
        let session = bundle("import { SpeechSession } from 'nsh-extra'; SpeechSession;");
        let n = needs(Some(&session), &app());
        assert_eq!(n.parts, BTreeSet::from(["extra-speech".to_owned()]));
        // Taken whole: no module is known, and that is uncovered.
        let whole = bundle("import * as extra from 'nsh-extra'; use(extra);");
        let n = needs(Some(&whole), &app());
        assert!(n.parts.is_empty(), "{:?}", n.parts);
        assert!(n.uncovered.is_some_and(|w| w.contains("nsh-extra")));
    }

    /// A computed `import()` lists only what the literal imports tell,
    /// in every chunk, and says the rest is not covered.
    #[test]
    fn computed_imports_add_nothing_and_are_uncovered() {
        let linked = app();
        let computed = bundle(
            "import { Grid } from 'acme/ui'; Grid; const m = 'acme/' + x; import(m); \
             import('acme/maps');",
        );
        let n = needs(Some(&computed), &linked);
        // The literal `import()` counts, as an optional nshm.
        assert_eq!(names(&n), ["acme-maps", "acme-ui"]);
        assert!(n.requires["acme-maps"].optional && !n.requires["acme-ui"].optional);
        assert!(n.parts.is_empty(), "{:?}", n.parts);
        assert!(n.uncovered.is_some_and(|w| w.contains("computed")));
        // `nsh/base` taken whole names no part, and is uncovered too.
        let whole = bundle("import * as base from 'nsh/base'; use(base);");
        let n = needs(Some(&whole), &linked);
        assert!(n.parts.is_empty(), "{:?}", n.parts);
        assert!(n.uncovered.is_some_and(|w| w.contains("nsh/base")));
        // Nothing read, nothing listed.
        let n = needs(None, &linked);
        assert!(n.requires.is_empty() && n.parts.is_empty() && n.uncovered.is_some());
        // Static imports alone: everything is covered.
        let plain = bundle("import { Grid } from 'acme/ui'; Grid;");
        assert_eq!(needs(Some(&plain), &linked).uncovered, None);
    }

    /// An iOS and Android app links `acme-maps` on both and `nsh-extra`
    /// everywhere: a static import of `acme-maps` makes it required, as
    /// every host of the app links it and the package does not load
    /// without it.
    #[test]
    fn an_nshm_imported_statically_is_required() {
        let linked = locked(
            "mobile",
            serde_json::json!({ "dependencies": {
                "acme-maps": { "version": "^1", "targets": ["ios", "android"] },
                "nsh-extra": { "version": "^0.8", "features": ["camera"] }
            } }),
            serde_json::json!({ "version": 2, "packages": [
                { "name": "acme-maps", "version": "1.2.0", "source": "crates.io",
                  "module": "acme/maps" },
                { "name": "nsh-extra", "version": "0.8.1", "source": "crates.io",
                  "module": "nsh-extra" }
            ] }),
        );
        let uses = bundle(
            "import { Map } from 'acme/maps'; import { Camera } from 'nsh-extra'; Map; Camera;",
        );
        let n = needs(Some(&uses), &linked);
        assert_eq!(n.requires["acme-maps"], NshmRequirement::new("1.2.0"));
        assert_eq!(names(&n), ["acme-maps"]);
        // Also loaded with `import()` elsewhere: still required.
        let both = bundle("import { Map } from 'acme/maps'; Map; import('acme/maps');");
        assert!(!needs(Some(&both), &linked).requires["acme-maps"].optional);
    }

    /// A macOS and iOS app reaches `acme-pay` (iOS only) only through
    /// `import()` behind a `platform.os` check: the package runs where it
    /// is not linked, so it is optional, from every chunk the bundle has.
    #[test]
    fn an_nshm_reached_only_with_import_calls_is_optional() {
        let linked = locked(
            "pay",
            serde_json::json!({ "dependencies": {
                "acme-pay": { "version": "^2", "targets": ["ios"] }
            } }),
            serde_json::json!({ "version": 2, "packages": [
                { "name": "acme-pay", "version": "2.0.0", "source": "crates.io",
                  "module": "acme/pay" }
            ] }),
        );
        let mut uses = bundle(
            "import { platform } from 'nsh'; \
             const pay = platform.os === 'ios' ? import('acme/pay/sheet') : null; pay;",
        );
        let n = needs(Some(&uses), &linked);
        assert_eq!(
            n.requires["acme-pay"],
            NshmRequirement::new("2.0.0").optional(true)
        );
        // A lazy chunk that imports it statically makes it required.
        uses.merge(&bundle("import { Pay } from 'acme/pay'; Pay;"));
        assert!(!needs(Some(&uses), &linked).requires["acme-pay"].optional);
    }

    /// An nshm the prebuilt runner serves is required at most at the
    /// version that runner links: the app's macOS build from it runs the
    /// package even when the lock pins a newer patch.
    #[test]
    fn an_nshm_the_runner_serves_is_required_at_most_at_its_version() {
        let lock = |version: &str, source: &str| {
            locked(
                "icon",
                serde_json::json!({ "dependencies": { "nsh-icon": "^0.2" } }),
                serde_json::json!({ "version": 2, "packages": [
                    { "name": "nsh-icon", "version": version, "source": source,
                      "module": "nsh-icon" }
                ] }),
            )
        };
        let uses = bundle("import { Icon } from 'nsh-icon'; Icon;");
        let required =
            |linked: &[LockedRust]| needs(Some(&uses), linked).requires["nsh-icon"].clone();
        let runner =
            crate::runtime_nshm::runner_links("nsh-icon", Some("crates.io"), "0.2.0").unwrap();
        // Newer than the runner's: the runner's.
        assert_eq!(
            required(&lock("0.2.999", "crates.io")),
            NshmRequirement::new(runner)
        );
        // Not newer: the locked one.
        assert_eq!(
            required(&lock("0.2.0", "crates.io")),
            NshmRequirement::new("0.2.0")
        );
        // A version or a source the runner does not serve: the locked one.
        assert_eq!(
            required(&lock("0.3.1", "crates.io")),
            NshmRequirement::new("0.3.1")
        );
        let git = "git+https://github.com/acme/nsh-icon?tag=v0.2.999";
        assert_eq!(
            required(&lock("0.2.999", git)),
            NshmRequirement::new("0.2.999")
        );
    }

    /// The native modules that are neither the runtime's nor NSH's own
    /// nshm, which only the host app's lock can attribute.
    #[test]
    fn foreign_modules_are_those_of_other_crates() {
        let uses = bundle(
            "import { View } from 'nsh'; import { Button } from 'nsh/base'; \
             import { inflate } from 'zlib'; import { Camera } from 'nsh-extra'; \
             import { Map } from 'acme/maps'; import { Chart } from 'app/native'; \
             View; Button; inflate; Camera; Map; Chart;",
        );
        assert_eq!(foreign_modules(&uses), ["acme/maps", "app/native"]);
        assert!(foreign_modules(&bundle("import { View } from 'nsh'; View;")).is_empty());
    }

    #[test]
    fn parts_are_the_load_failing_parts_imported() {
        let linked = app();
        let of = |code: &str| needs(Some(&bundle(code)), &linked).parts;
        // Degrade-only parts (`highlight`, `math`) are never listed.
        assert!(of("import { TextView } from 'nsh/base'; TextView;").is_empty());
        assert!(of("import { Button } from 'nsh/base'; Button;").is_empty());
        // The Editor and the DiffView are parts of their own.
        assert_eq!(
            of("import { Editor } from 'nsh/base'; Editor;"),
            BTreeSet::from(["editor".to_owned()])
        );
        assert_eq!(
            of("import { DiffView } from 'nsh/base'; DiffView;"),
            BTreeSet::from(["diff".to_owned()])
        );
        let f = of(
            "import { LinePlot } from 'nsh/base/plot'; import { inflate } from 'zlib'; LinePlot; inflate;",
        );
        assert!(f.contains("plot") && f.contains("zlib"), "{f:?}");
        assert_eq!(
            of("import { randomUUID } from 'crypto'; randomUUID;"),
            BTreeSet::from(["crypto".to_owned()])
        );
    }

    /// Globals do not make a part needed: a host without them fails the
    /// call, not the load.
    #[test]
    fn globals_need_no_part() {
        let uses = bundle("crypto.randomUUID(); const ws = new WebSocket('wss://a'); ws;");
        assert!(uses.global_crypto);
        let n = needs(Some(&uses), &app());
        assert!(n.parts.is_empty(), "{:?}", n.parts);
        assert_eq!(n.uncovered, None);
    }

    #[test]
    fn needs_are_printed() {
        let needs = Needs {
            requires: BTreeMap::from([
                ("acme-ui".to_owned(), NshmRequirement::new("0.3.4")),
                (
                    "acme-maps".to_owned(),
                    NshmRequirement::new("1.2.0").optional(true),
                ),
            ]),
            parts: BTreeSet::from(["editor".to_owned(), "extra-speech".to_owned()]),
            ..Needs::default()
        };
        assert_eq!(
            text("0.8.0", &needs.requires, &needs.parts),
            "runtime >= 0.8.0, nshm acme-maps ^1.2.0 (optional), acme-ui ^0.3.4, parts editor, extra-speech"
        );
        let none = Needs::default();
        assert_eq!(
            text("0.8.0", &none.requires, &none.parts),
            "runtime >= 0.8.0"
        );
    }
}
