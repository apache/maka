//! A package's requirements of the app that runs it, and what an app
//! offers.
//!
//! A package's header names the lowest runtime that runs it (`minRuntime`),
//! the Rust nshm it calls into (`requires`, by crate name) and the optional
//! runtime parts it cannot load without (`parts`): its [`Requirements`]. A
//! host describes itself as a [`HostProfile`]: its runtime version, the
//! nshm it links and the runtime parts it has. [`HostProfile::check`]
//! compares the two; the runtime, an updater choosing from a feed and a
//! distribution service all use it, so they agree on what runs where.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// A package's requirement of one Rust nshm (its crate is the key it is
/// listed under).
///
/// Met when the host links the crate at a version that is semver
/// compatible with [`version`](Self::version) and not lower, a caret on the
/// version numbers: `0.3.0` takes `0.3.x` from `0.3.0` on, not `0.4.0`;
/// `1.2.0` takes `1.x` from `1.2.0` on; `0.0.3` only `0.0.3`. Pre-release
/// and build suffixes are ignored, as for the minimum runtime.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub struct NshmRequirement {
    /// The lowest version that has what the package uses,
    /// `MAJOR.MINOR.PATCH`.
    pub version: String,
    /// The package runs without the nshm: a host that does not link it
    /// passes, one that links an incompatible version does not.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub optional: bool,
}

impl NshmRequirement {
    /// Version `version` or a compatible newer one, required.
    pub fn new(version: impl Into<String>) -> NshmRequirement {
        NshmRequirement {
            version: version.into(),
            optional: false,
        }
    }

    /// Whether the package also runs on a host that does not link the
    /// nshm (default: false).
    pub fn optional(mut self, optional: bool) -> NshmRequirement {
        self.optional = optional;
        self
    }
}

/// Every requirement a package has of its host, as its header states them.
///
/// Serialized with the header's names (`minRuntime`, `requires`, `parts`),
/// each omitted when empty, so a feed entry can carry it as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Requirements {
    /// The lowest runtime that runs it (`0.2.0`). A package header always
    /// has one; requirements a service builds itself may leave it out,
    /// which needs no particular runtime.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_runtime: Option<String>,
    /// The Rust nshm it calls into, by crate name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub requires: BTreeMap<String, NshmRequirement>,
    /// The optional runtime parts it does not load without (`plot`,
    /// `rich-editor`). Parts whose absence only degrades it are not listed.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub parts: BTreeSet<String>,
}

impl Requirements {
    /// Runtime `min_runtime` or newer, and nothing else.
    pub fn new(min_runtime: impl Into<String>) -> Requirements {
        Requirements {
            min_runtime: Some(min_runtime.into()),
            ..Requirements::default()
        }
    }

    /// Also requires nshm crate `name` as `requirement` says.
    pub fn require(
        mut self,
        name: impl Into<String>,
        requirement: NshmRequirement,
    ) -> Requirements {
        self.requires.insert(name.into(), requirement);
        self
    }

    /// Also requires runtime part `part`.
    pub fn part(mut self, part: impl Into<String>) -> Requirements {
        self.parts.insert(part.into());
        self
    }
}

/// One Rust nshm a host links.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct LinkedNshm {
    /// Its crate name, the key packages list it under.
    pub name: String,
    /// Its crate version (`0.3.1`).
    pub version: String,
}

impl LinkedNshm {
    /// Crate `name` at `version`.
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> LinkedNshm {
        LinkedNshm {
            name: name.into(),
            version: version.into(),
        }
    }
}

/// What a host offers the packages it runs. Plain data: a host may send it
/// to the service it gets packages from, which checks with the same
/// [`HostProfile::check`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct HostProfile {
    /// Its runtime's version ([`crate::RUNTIME_VERSION`] where it runs).
    pub runtime: String,
    /// The Rust nshm it links. A crate may be linked at more than one
    /// version (semver incompatible ones side by side).
    #[serde(default)]
    pub nshm: Vec<LinkedNshm>,
    /// The optional runtime parts it has.
    #[serde(default)]
    pub parts: BTreeSet<String>,
}

impl HostProfile {
    /// A host on runtime `runtime` that links no nshm and has no optional
    /// parts.
    pub fn new(runtime: impl Into<String>) -> HostProfile {
        HostProfile {
            runtime: runtime.into(),
            nshm: Vec::new(),
            parts: BTreeSet::new(),
        }
    }

    /// Also links `nshm`.
    pub fn link(mut self, nshm: LinkedNshm) -> HostProfile {
        self.nshm.push(nshm);
        self
    }

    /// Also has runtime part `part`.
    pub fn part(mut self, part: impl Into<String>) -> HostProfile {
        self.parts.insert(part.into());
        self
    }

    /// Whether this host runs a package with `requirements`: `Ok`, or
    /// every requirement it does not meet. A version either side cannot
    /// read is not met (it cannot be shown to be compatible).
    pub fn check(&self, requirements: &Requirements) -> Result<(), Unsatisfied> {
        let mut unmet = Vec::new();
        if let Some(min_runtime) = &requirements.min_runtime
            && !crate::version_at_least(&self.runtime, min_runtime)
        {
            unmet.push(Unmet::RuntimeTooOld {
                needs: min_runtime.clone(),
                runtime: self.runtime.clone(),
            });
        }
        for (name, requirement) in &requirements.requires {
            let linked: Vec<&str> = self
                .nshm
                .iter()
                .filter(|n| n.name == *name)
                .map(|n| n.version.as_str())
                .collect();
            if linked.is_empty() {
                if !requirement.optional {
                    unmet.push(Unmet::NshmMissing {
                        name: name.clone(),
                        needs: requirement.version.clone(),
                    });
                }
                continue;
            }
            let fits: Vec<Fit> = linked
                .iter()
                .map(|have| fit(have, &requirement.version))
                .collect();
            if fits.contains(&Fit::Met) {
                continue;
            }
            let linked = linked.iter().map(|v| (*v).to_owned()).collect();
            let needs = requirement.version.clone();
            let name = name.clone();
            unmet.push(if fits.contains(&Fit::Older) {
                Unmet::NshmTooOld {
                    name,
                    needs,
                    linked,
                }
            } else {
                Unmet::NshmIncompatible {
                    name,
                    needs,
                    linked,
                }
            });
        }
        for part in &requirements.parts {
            if !self.parts.contains(part) {
                unmet.push(Unmet::PartMissing { part: part.clone() });
            }
        }
        if unmet.is_empty() {
            Ok(())
        } else {
            Err(Unsatisfied { unmet })
        }
    }
}

/// How a linked version fits a required one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fit {
    /// Compatible and not lower.
    Met,
    /// Compatible, but lower.
    Older,
    /// Another compatibility range, or a version that cannot be read.
    Incompatible,
}

/// How version `have` fits requirement `needs` (see [`NshmRequirement`]).
fn fit(have: &str, needs: &str) -> Fit {
    let (Some(have), Some(needs)) = (crate::version_parts(have), crate::version_parts(needs))
    else {
        return Fit::Incompatible;
    };
    // The leftmost number that is not 0 says what is compatible.
    let range = match needs {
        [0, 0, _] => 3,
        [0, _, _] => 2,
        _ => 1,
    };
    if have[..range] != needs[..range] {
        Fit::Incompatible
    } else if have >= needs {
        Fit::Met
    } else {
        Fit::Older
    }
}

/// A host does not meet a package's requirements: every unmet one.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{}", list(.unmet))]
#[non_exhaustive]
pub struct Unsatisfied {
    /// What is not met, in the order runtime, nshm (by crate name), parts.
    pub unmet: Vec<Unmet>,
}

fn list(unmet: &[Unmet]) -> String {
    let all: Vec<String> = unmet.iter().map(ToString::to_string).collect();
    format!("this host cannot run the package: {}", all.join("; "))
}

/// One requirement a host does not meet.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unmet {
    /// The runtime is older than the package's minimum.
    #[error("it needs runtime {needs} or newer; the host runs {runtime}")]
    #[non_exhaustive]
    RuntimeTooOld {
        /// What the package requires.
        needs: String,
        /// The host's runtime.
        runtime: String,
    },
    /// A required nshm is not linked.
    #[error(
        "it needs `{name}` {needs} or a compatible newer version, which the host does not link"
    )]
    #[non_exhaustive]
    NshmMissing {
        /// Its crate name.
        name: String,
        /// The version the package requires.
        needs: String,
    },
    /// An nshm is linked at a compatible version lower than the package's.
    #[error("it needs `{name}` {needs} or a compatible newer version; the host links {}", .linked.join(", "))]
    #[non_exhaustive]
    NshmTooOld {
        /// Its crate name.
        name: String,
        /// The version the package requires.
        needs: String,
        /// The versions the host links.
        linked: Vec<String>,
    },
    /// An nshm is linked only at incompatible versions (another major, or
    /// another minor below 1.0), or at versions that cannot be read.
    #[error("it needs `{name}` {needs} or a compatible newer version; the host links {}, which is not compatible", .linked.join(", "))]
    #[non_exhaustive]
    NshmIncompatible {
        /// Its crate name.
        name: String,
        /// The version the package requires.
        needs: String,
        /// The versions the host links.
        linked: Vec<String>,
    },
    /// A runtime part the package requires was left out of the host.
    #[error("it needs the runtime part `{part}`, which the host was built without")]
    #[non_exhaustive]
    PartMissing {
        /// The part's name.
        part: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host() -> HostProfile {
        HostProfile::new("0.9.0")
            .link(LinkedNshm::new("acme-ui", "0.3.2"))
            .link(LinkedNshm::new("acme-icons", "1.4.0"))
            .link(LinkedNshm::new("tiny", "0.0.3"))
            .part("plot")
    }

    fn unmet(needs: &Requirements) -> Vec<Unmet> {
        host().check(needs).unwrap_err().unmet
    }

    #[test]
    fn the_runtime_must_be_new_enough() {
        assert!(host().check(&Requirements::new("0.9.0")).is_ok());
        assert!(host().check(&Requirements::new("0.8.5-beta.1")).is_ok());
        assert_eq!(
            unmet(&Requirements::new("0.10.0")),
            [Unmet::RuntimeTooOld {
                needs: "0.10.0".into(),
                runtime: "0.9.0".into()
            }]
        );
        // Unreadable is not met.
        assert!(host().check(&Requirements::new("abc")).is_err());
    }

    #[test]
    fn no_min_runtime_needs_no_runtime() {
        assert!(host().check(&Requirements::default()).is_ok());
        let mut needs = Requirements::default();
        needs.parts.insert("editor".into());
        assert_eq!(
            unmet(&needs),
            [Unmet::PartMissing {
                part: "editor".into()
            }]
        );
    }

    #[test]
    fn nshm_versions_are_compatible_and_not_lower() {
        let needs = |name: &str, version: &str| {
            Requirements::new("0.1.0").require(name, NshmRequirement::new(version))
        };
        // Below 1.0 the minor is the compatibility range.
        for ok in ["0.3.0", "0.3.2", "0.3.2-beta.1", "0.3.2+abc"] {
            assert!(host().check(&needs("acme-ui", ok)).is_ok(), "{ok}");
        }
        assert_eq!(
            unmet(&needs("acme-ui", "0.3.3")),
            [Unmet::NshmTooOld {
                name: "acme-ui".into(),
                needs: "0.3.3".into(),
                linked: vec!["0.3.2".into()]
            }]
        );
        for incompatible in ["0.4.0", "0.2.0", "1.0.0"] {
            assert!(
                matches!(
                    &unmet(&needs("acme-ui", incompatible))[..],
                    [Unmet::NshmIncompatible { .. }]
                ),
                "{incompatible}"
            );
        }
        // From 1.0 on the major is.
        for ok in ["1.0.0", "1.2.0", "1.4.0"] {
            assert!(host().check(&needs("acme-icons", ok)).is_ok(), "{ok}");
        }
        assert!(matches!(
            &unmet(&needs("acme-icons", "1.5.0"))[..],
            [Unmet::NshmTooOld { .. }]
        ));
        assert!(matches!(
            &unmet(&needs("acme-icons", "2.0.0"))[..],
            [Unmet::NshmIncompatible { .. }]
        ));
        assert!(matches!(
            &unmet(&needs("acme-icons", "0.9.0"))[..],
            [Unmet::NshmIncompatible { .. }]
        ));
        // Below 0.1 only the same patch is.
        assert!(host().check(&needs("tiny", "0.0.3")).is_ok());
        for incompatible in ["0.0.2", "0.0.4"] {
            assert!(
                matches!(
                    &unmet(&needs("tiny", incompatible))[..],
                    [Unmet::NshmIncompatible { .. }]
                ),
                "{incompatible}"
            );
        }
        // A version that cannot be read is not met, on either side.
        for bad in ["abc", "", "0.3.x", "0.3.0.1", "0.3.99999999999999999999"] {
            assert!(
                matches!(
                    &unmet(&needs("acme-ui", bad))[..],
                    [Unmet::NshmIncompatible { .. }]
                ),
                "{bad:?}"
            );
        }
        // Missing parts count as 0, as for the minimum runtime (signers
        // write all three).
        assert!(host().check(&needs("acme-ui", "0.3")).is_ok());
        let odd = HostProfile::new("0.9.0").link(LinkedNshm::new("acme-ui", "next"));
        assert!(matches!(
            &odd.check(&needs("acme-ui", "0.3.0")).unwrap_err().unmet[..],
            [Unmet::NshmIncompatible { .. }]
        ));
    }

    #[test]
    fn missing_nshm_fail_unless_optional() {
        let required =
            Requirements::new("0.1.0").require("acme-chart", NshmRequirement::new("0.1.0"));
        assert_eq!(
            unmet(&required),
            [Unmet::NshmMissing {
                name: "acme-chart".into(),
                needs: "0.1.0".into()
            }]
        );
        let optional = Requirements::new("0.1.0")
            .require("acme-chart", NshmRequirement::new("0.1.0").optional(true));
        assert!(host().check(&optional).is_ok());
        // Optional, but linked at an incompatible or older version: not met.
        let optional = Requirements::new("0.1.0")
            .require("acme-ui", NshmRequirement::new("0.4.0").optional(true))
            .require("acme-icons", NshmRequirement::new("1.5.0").optional(true));
        assert!(matches!(
            &unmet(&optional)[..],
            [Unmet::NshmTooOld { name, .. }, Unmet::NshmIncompatible { .. }] if name == "acme-icons"
        ));
    }

    /// A crate linked at two incompatible versions meets a requirement
    /// either one meets.
    #[test]
    fn any_linked_version_may_meet_it() {
        let host = host().link(LinkedNshm::new("acme-ui", "0.4.1"));
        for ok in ["0.3.1", "0.4.0"] {
            let needs = Requirements::new("0.1.0").require("acme-ui", NshmRequirement::new(ok));
            assert!(host.check(&needs).is_ok(), "{ok}");
        }
        let needs = Requirements::new("0.1.0").require("acme-ui", NshmRequirement::new("0.4.2"));
        assert_eq!(
            host.check(&needs).unwrap_err().unmet,
            [Unmet::NshmTooOld {
                name: "acme-ui".into(),
                needs: "0.4.2".into(),
                linked: vec!["0.3.2".into(), "0.4.1".into()]
            }]
        );
    }

    #[test]
    fn parts_must_be_there() {
        assert!(
            host()
                .check(&Requirements::new("0.1.0").part("plot"))
                .is_ok()
        );
        assert_eq!(
            unmet(&Requirements::new("0.1.0").part("plot").part("rich-editor")),
            [Unmet::PartMissing {
                part: "rich-editor".into()
            }]
        );
    }

    /// Every unmet requirement is listed, not only the first.
    #[test]
    fn every_unmet_requirement_is_listed() {
        let needs = Requirements::new("1.0.0")
            .require("acme-ui", NshmRequirement::new("0.5.0"))
            .require("acme-chart", NshmRequirement::new("0.1.0"))
            .part("term");
        let err = host().check(&needs).unwrap_err();
        assert_eq!(err.unmet.len(), 4, "{err:?}");
        assert!(matches!(err.unmet[0], Unmet::RuntimeTooOld { .. }));
        // By crate name.
        assert!(matches!(&err.unmet[1], Unmet::NshmMissing { name, .. } if name == "acme-chart"));
        assert!(matches!(&err.unmet[2], Unmet::NshmIncompatible { name, .. } if name == "acme-ui"));
        assert!(matches!(err.unmet[3], Unmet::PartMissing { .. }));
        let text = err.to_string();
        for part in [
            "runtime 1.0.0",
            "`acme-chart`",
            "`acme-ui` 0.5.0",
            "0.3.2",
            "`term`",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
    }

    #[test]
    fn profiles_and_requirements_serialize() {
        let json = serde_json::to_value(host()).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "runtime": "0.9.0",
                "nshm": [
                    { "name": "acme-ui", "version": "0.3.2" },
                    { "name": "acme-icons", "version": "1.4.0" },
                    { "name": "tiny", "version": "0.0.3" },
                ],
                "parts": ["plot"],
            })
        );
        assert_eq!(serde_json::from_value::<HostProfile>(json).unwrap(), host());

        let needs = Requirements::new("0.9.0")
            .require("acme-ui", NshmRequirement::new("0.3.0"))
            .require("acme-chart", NshmRequirement::new("0.1.0").optional(true))
            .part("plot");
        let json = serde_json::to_value(&needs).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "minRuntime": "0.9.0",
                "requires": {
                    "acme-chart": { "version": "0.1.0", "optional": true },
                    "acme-ui": { "version": "0.3.0" },
                },
                "parts": ["plot"],
            })
        );
        assert_eq!(serde_json::from_value::<Requirements>(json).unwrap(), needs);
        // Empty ones are left out.
        assert_eq!(
            serde_json::to_value(Requirements::new("0.9.0")).unwrap(),
            serde_json::json!({ "minRuntime": "0.9.0" })
        );
        // So is the minimum runtime, which a service may not know.
        assert_eq!(
            serde_json::to_value(Requirements::default()).unwrap(),
            serde_json::json!({})
        );
        assert_eq!(
            serde_json::from_str::<Requirements>(r#"{"parts":["plot"]}"#).unwrap(),
            Requirements::default().part("plot")
        );
    }
}
