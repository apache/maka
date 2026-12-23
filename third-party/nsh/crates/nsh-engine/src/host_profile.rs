//! What a host offers the packages it runs (`host_profile`), from the
//! UI sets it serves: the runtime's version, the Rust nshm those sets come
//! from and the optional parts they provide. A host checks a package's
//! needs against it (`nsh_package::HostProfile::check`), or sends it to the
//! service it gets packages from.

#[cfg(feature = "js-core")]
use nsh_core::element::Registry;
#[cfg(feature = "js-core")]
use nsh_package::{HostProfile, LinkedNshm};

/// Every optional runtime part a host can report: those a package does
/// not load without (importing them fails when the runtime lacks them), as
/// a package's `parts` lists them. `nsh/base`'s parts go by their names
/// in `nsh_base::parts` (`rich-editor` for `rich_editor`), the standard
/// modules by theirs (`zlib`), and each module of `nsh-extra` as
/// `extra-<module>`. Parts whose absence only degrades an app (`shader`,
/// `highlight`, `math`, `svg`, `websocket`…) are not reported.
pub const HOST_PARTS: &[&str] = &[
    "editor",
    "diff",
    "rich-editor",
    "plot",
    "term",
    "emoji-picker",
    "zlib",
    "crypto",
    "extra-camera",
    "extra-location",
    "extra-photos",
    "extra-push",
    "extra-share",
    "extra-speech",
];

/// The profile of a host that serves `sets`, the UI sets its engines
/// serve (`EngineConfig::ui_sets`, the runtime's own included or not).
///
/// - Every set made by `#[native_module]`, submodules included, is listed
///   under the crate that defines it, at its version; a submodule that
///   records no crate counts as its parent's. A crate at one version is one
///   entry. The app's own crate (`nsh.json` `"rust"`) is listed too, as the
///   runtime cannot tell it apart; packages do not require it. The
///   runtime's own sets (`nsh`, `nsh/base`) record no crate and are not
///   listed.
/// - The parts are those the sets provide as registered
///   (`nsh/base`'s editor, diff view, rich editor, charts, terminal and
///   emoji picker, and `nsh-extra`'s modules, when this host registers
///   them) and the standard modules this runtime has (`zlib`, `crypto`).
#[cfg(feature = "js-core")]
pub fn host_profile(sets: &[Registry]) -> HostProfile {
    let mut profile = HostProfile::new(nsh_package::RUNTIME_VERSION);
    for top in sets {
        for set in top.sets() {
            for part in set.provided() {
                // A part outside the list is a misspelling in NSH's own crates.
                debug_assert!(HOST_PARTS.contains(part), "`{part}` is not in HOST_PARTS");
                if HOST_PARTS.contains(part) {
                    profile.parts.insert((*part).to_owned());
                }
            }
            let Some(krate) = set.defining_crate().or(top.defining_crate()) else {
                continue;
            };
            let listed = profile
                .nshm
                .iter()
                .any(|n| n.name == krate.name && n.version == krate.version);
            if !listed {
                profile
                    .nshm
                    .push(LinkedNshm::new(krate.name, krate.version));
            }
        }
    }
    for part in nsh_js::STANDARD_PARTS {
        profile.parts.insert((*part).to_owned());
    }
    profile
}

#[cfg(all(test, feature = "js-core"))]
mod tests {
    use nsh_core::element::{Registry, SetCrate};

    use super::*;

    /// A set of crate `acme-ui` 0.3.1 imported as `specifier`.
    fn acme(specifier: &'static str) -> Registry {
        let mut set = Registry::ui_set(specifier);
        set.defined_by(SetCrate::new("acme-ui", "0.3.1"));
        set
    }

    #[test]
    fn lists_each_linked_crate_once() {
        let mut ui = acme("acme-ui");
        ui.submodule(Registry::ui_set("acme-ui/chart"));
        let mut other = Registry::ui_set("acme-extra");
        other.defined_by(SetCrate::new("acme-extra", "1.2.0"));
        let sets = [nsh_base::registry(), ui, acme("acme-ui/icons"), other];
        let profile = host_profile(&sets);
        assert_eq!(profile.runtime, nsh_package::RUNTIME_VERSION);
        assert_eq!(
            profile.nshm,
            [
                LinkedNshm::new("acme-ui", "0.3.1"),
                LinkedNshm::new("acme-extra", "1.2.0"),
            ]
        );
    }

    /// A set that adds another crate's set as a submodule lists that crate
    /// too, under its own name and version.
    #[test]
    fn a_submodule_of_another_crate_is_listed_under_its_own_crate() {
        let mut charts = Registry::ui_set("acme-ui/charts");
        charts.defined_by(SetCrate::new("acme-charts", "2.0.0"));
        let mut ui = acme("acme-ui");
        ui.submodule(charts);
        assert_eq!(
            host_profile(&[ui]).nshm,
            [
                LinkedNshm::new("acme-ui", "0.3.1"),
                LinkedNshm::new("acme-charts", "2.0.0"),
            ]
        );
    }

    #[test]
    fn a_crate_at_two_versions_is_two_entries() {
        let mut old = Registry::ui_set("acme-ui-old");
        old.defined_by(SetCrate::new("acme-ui", "0.2.0"));
        let profile = host_profile(&[acme("acme-ui"), old]);
        let versions: Vec<&str> = profile.nshm.iter().map(|n| n.version.as_str()).collect();
        assert_eq!(versions, ["0.3.1", "0.2.0"]);
    }

    #[test]
    fn reports_the_parts_the_sets_provide() {
        // The dev-dependency on nsh-base has every part.
        let profile = host_profile(&[nsh_base::registry()]);
        for part in [
            "editor",
            "diff",
            "rich-editor",
            "plot",
            "term",
            "emoji-picker",
        ] {
            assert!(profile.parts.contains(part), "{part}");
        }
        for part in nsh_js::STANDARD_PARTS {
            assert!(profile.parts.contains(*part), "{part}");
        }
        // A runtime that registers none of nsh/base's optional parts
        // reports none of them, whatever it was built with.
        let core = nsh_base::registry_of([nsh_base::parts::core as nsh_base::parts::Part]);
        let profile = host_profile(&[core]);
        let parts: Vec<&str> = profile.parts.iter().map(String::as_str).collect();
        assert_eq!(parts, {
            let mut standard = nsh_js::STANDARD_PARTS.to_vec();
            standard.sort();
            standard
        });
        assert!(profile.nshm.is_empty());
    }

    /// Every part nsh-base provides is one a host reports (nsh-extra's
    /// own tests check its modules).
    #[test]
    fn nsh_base_provides_only_host_parts() {
        for set in nsh_base::registry().sets() {
            for part in set.provided() {
                assert!(HOST_PARTS.contains(part), "{part}");
            }
        }
    }

    #[test]
    fn reports_the_modules_of_nsh_extra_it_registers() {
        let mut extra = Registry::ui_set("nsh-extra");
        extra.defined_by(SetCrate::new("nsh-extra", nsh_package::RUNTIME_VERSION));
        extra.provides("extra-camera");
        let profile = host_profile(&[extra]);
        assert!(profile.parts.contains("extra-camera"));
        assert!(!profile.parts.contains("extra-speech"));
    }

    /// A misspelt part is caught where it is recorded, not dropped.
    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "is not in HOST_PARTS")]
    fn a_part_outside_the_list_is_caught() {
        let mut set = acme("acme-ui");
        set.provides("rich_editor");
        host_profile(&[set]);
    }
}
