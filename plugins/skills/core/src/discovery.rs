/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

use crate::{InvalidDocument, SkillDocument};
use crate::{SkillScope, SkillSource};
use std::{path::PathBuf, sync::Arc};
use tokio_util::sync::CancellationToken;

mod location;
pub use location::LocationId;
pub(crate) mod source;
mod sources;
pub use sources::safe_source_id;

#[derive(Clone)]
pub struct Source {
    pub root: PathBuf,
    pub access: maka_capabilities::filesystem::ReadDirectory,
    pub directory: PathBuf,
    pub scope: SkillScope,
    pub source: SkillSource,
    pub reference_prefix: String,
}

impl Source {
    fn location(&self, id: String, precedence: usize) -> SkillLocation {
        SkillLocation {
            reference: format!("{}:{id}", self.reference_prefix),
            path: self.root.join(&self.directory).join(&id),
            discovery_root: self.root.clone(),
            id,
            scope: self.scope.clone(),
            source: self.source.clone(),
            precedence,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SkillLocation {
    pub reference: String,
    pub id: String,
    pub path: PathBuf,
    pub discovery_root: PathBuf,
    pub scope: SkillScope,
    pub source: SkillSource,
    pub precedence: usize,
}

#[derive(Debug, Clone)]
pub struct DiscoveredSkill {
    pub location: SkillLocation,
    pub document: Arc<SkillDocument>,
    pub content_sha256: String,
    pub shadowed_by: Option<String>,
    pub resources: crate::Resources,
}

#[derive(Debug, Clone)]
pub struct RejectedSkill {
    pub location: SkillLocation,
    pub document: Arc<InvalidDocument>,
    pub content_sha256: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscoveryFailure {
    BlockedPath,
    ReadFailed,
}

#[derive(Debug, Clone)]
pub struct DiscoveryDiagnostic {
    pub path: PathBuf,
    pub scope: SkillScope,
    pub source: SkillSource,
    pub precedence: usize,
    pub reason: DiscoveryFailure,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanError {
    Cancelled,
    Unavailable,
}

impl std::fmt::Display for ScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Cancelled => "skill discovery cancelled",
            Self::Unavailable => "skill discovery worker is unavailable",
        })
    }
}
impl std::error::Error for ScanError {}

#[derive(Debug, Default)]
pub struct DiscoverySnapshot {
    pub inventory: Vec<DiscoveredSkill>,
    pub rejected: Vec<RejectedSkill>,
    pub diagnostics: Vec<DiscoveryDiagnostic>,
}

/// Owned blocking I/O; callers must join it before releasing execution ownership.
/// Preferences and capability gating are applied later, against this same snapshot.
pub async fn scan(
    sources: &[Source],
    cancellation: &CancellationToken,
) -> Result<DiscoverySnapshot, ScanError> {
    scan_impl(sources, cancellation, false).await
}

/// Include the immutable assets from this build after the selected filesystem sources.
/// Their paths are logical resource names; no filesystem capability is created.
pub async fn scan_with_bundled(
    sources: &[Source],
    cancellation: &CancellationToken,
) -> Result<DiscoverySnapshot, ScanError> {
    scan_impl(sources, cancellation, true).await
}

/// Prepare immutable build assets during service activation, before requests
/// need their catalog. No user files or filesystem capabilities are retained.
pub fn prepare_bundled() -> Result<(), ScanError> {
    sources::bundled()
        .map(|_| ())
        .map_err(|_| ScanError::Unavailable)
}

async fn scan_impl(
    sources: &[Source],
    cancellation: &CancellationToken,
    bundled: bool,
) -> Result<DiscoverySnapshot, ScanError> {
    let mut state = Scan {
        snapshot: DiscoverySnapshot::default(),
    };
    for (precedence, source) in sources.iter().enumerate() {
        check_cancelled(cancellation)?;
        let source = source.clone();
        let access = source.access.clone();
        let cancellation = cancellation.clone();
        state = access
            .with_reader(move |reader| {
                state.source(&source, &reader, precedence, &cancellation)?;
                Ok::<_, ScanError>(state)
            })
            .await
            .map_err(|error| match error {
                maka_capabilities::filesystem::ReadError::Retired => ScanError::Cancelled,
                _ => ScanError::Unavailable,
            })??;
    }
    check_cancelled(cancellation)?;
    if bundled {
        for source in sources::bundled().map_err(|_| ScanError::Unavailable)? {
            check_cancelled(cancellation)?;
            let root = PathBuf::from("bundled");
            state.snapshot.inventory.push(DiscoveredSkill {
                location: SkillLocation {
                    reference: format!("bundled:{}", source.id),
                    id: source.id.into(),
                    path: root.join(source.id),
                    discovery_root: root,
                    scope: SkillScope::Custom,
                    source: SkillSource::Maka,
                    precedence: sources.len(),
                },
                document: source.document,
                content_sha256: source.content_sha256,
                shadowed_by: None,
                resources: source.resources,
            });
        }
    }
    state.snapshot.resolve_precedence();
    Ok(state.snapshot)
}

struct Scan {
    snapshot: DiscoverySnapshot,
}
impl Scan {
    fn source(
        &mut self,
        source: &Source,
        reader: &maka_capabilities::filesystem::Reader<'_>,
        precedence: usize,
        cancellation: &CancellationToken,
    ) -> Result<(), ScanError> {
        let Self { snapshot } = self;
        let mut captured = match source::Captured::open(source, reader) {
            Ok(captured) => captured,
            Err(reason) => {
                snapshot.diagnostic(
                    source,
                    precedence,
                    source.root.join(&source.directory),
                    reason,
                );
                return Ok(());
            }
        };
        let entries = match captured.entries(cancellation) {
            Ok(entries) => entries,
            Err(source::EntriesError::Scan(error)) => return Err(error),
            Err(source::EntriesError::Read(reason)) => {
                snapshot.diagnostic(
                    source,
                    precedence,
                    source.root.join(&source.directory),
                    reason,
                );
                return Ok(());
            }
        };
        for name in entries {
            check_cancelled(cancellation)?;
            let path = source.root.join(&source.directory).join(&name);
            let Some(id) = name.to_str() else {
                snapshot.diagnostic(source, precedence, path, DiscoveryFailure::BlockedPath);
                continue;
            };
            let bytes = match captured.read_skill(&name, cancellation) {
                Ok(Some(read)) => read,
                Ok(None) => continue,
                Err(source::ReadError::Cancelled) => return Err(ScanError::Cancelled),
                Err(source::ReadError::Failure(reason)) => {
                    snapshot.diagnostic(source, precedence, path, reason);
                    continue;
                }
            };
            let location = source.location(id.into(), precedence);
            match crate::parse(&String::from_utf8_lossy(&bytes)) {
                Ok(document) => snapshot.inventory.push(DiscoveredSkill {
                    location,
                    document: Arc::new(document),
                    content_sha256: maka_agent_facts::artifact::content_digest(&bytes),
                    shadowed_by: None,
                    resources: crate::Resources::capture(
                        reader,
                        &source.directory.join(&name),
                        cancellation,
                    )?,
                }),
                Err(document) => snapshot.rejected.push(RejectedSkill {
                    location,
                    document: Arc::from(document),
                    content_sha256: maka_agent_facts::artifact::content_digest(&bytes),
                }),
            }
        }

        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct PluginSkillSource {
    pub package_id: String,
    pub package_label: String,
    pub skill_id: String,
    pub skill_markdown: Vec<u8>,
    pub resources: std::collections::BTreeMap<String, Vec<u8>>,
}

#[derive(Debug, Clone)]
enum PreparedPluginDocument {
    Valid {
        document: Arc<SkillDocument>,
        resources: crate::Resources,
    },
    Rejected(Arc<InvalidDocument>),
}

/// Precompiled immutable plugin skill cached per active package revision so warm
/// discovery avoids reparsing Markdown, copying resource bytes, or rehashing.
#[derive(Debug, Clone)]
pub struct PreparedPluginSkill {
    pub package_id: String,
    pub package_label: String,
    pub skill_id: String,
    pub reference: String,
    content_sha256: String,
    parsed: PreparedPluginDocument,
}

impl PreparedPluginSkill {
    pub fn compile(source: PluginSkillSource) -> Result<Self, ScanError> {
        let content_sha256 = maka_agent_facts::artifact::content_digest(&source.skill_markdown);
        let parsed = match crate::parse(&String::from_utf8_lossy(&source.skill_markdown)) {
            Ok(document) => PreparedPluginDocument::Valid {
                document: Arc::new(document),
                resources: crate::Resources::from_package_files(source.resources)?,
            },
            Err(document) => PreparedPluginDocument::Rejected(Arc::from(document)),
        };
        let reference = format!(
            "plugin:{}:{}",
            source.package_id,
            source.skill_id.to_lowercase()
        );
        Ok(Self {
            package_id: source.package_id,
            package_label: source.package_label,
            skill_id: source.skill_id,
            reference,
            content_sha256,
            parsed,
        })
    }
}

impl DiscoverySnapshot {
    /// Include precompiled immutable skills declared by active plugin packages.
    /// Paths are purely logical; no host filesystem capability is created.
    pub fn include_prepared_plugin_skills(
        &mut self,
        skills: &[Arc<PreparedPluginSkill>],
        precedence: usize,
    ) {
        for skill in skills {
            let root = PathBuf::from("plugin").join(&skill.package_id);
            let location = SkillLocation {
                reference: skill.reference.clone(),
                id: skill.skill_id.clone(),
                path: root.join(&skill.skill_id),
                discovery_root: root,
                scope: SkillScope::Custom,
                source: SkillSource::Maka,
                precedence,
            };
            match &skill.parsed {
                PreparedPluginDocument::Valid {
                    document,
                    resources,
                } => {
                    self.inventory.push(DiscoveredSkill {
                        location,
                        document: Arc::clone(document),
                        content_sha256: skill.content_sha256.clone(),
                        shadowed_by: None,
                        resources: resources.clone(),
                    });
                }
                PreparedPluginDocument::Rejected(document) => {
                    self.rejected.push(RejectedSkill {
                        location,
                        document: Arc::clone(document),
                        content_sha256: skill.content_sha256.clone(),
                    });
                }
            }
        }
        self.resolve_precedence();
    }

    /// Convenience wrapper compiling raw plugin skill sources into this snapshot.
    pub fn include_plugin_skills(
        &mut self,
        skills: &[PluginSkillSource],
        precedence: usize,
    ) -> Result<(), ScanError> {
        let prepared: Vec<_> = skills
            .iter()
            .cloned()
            .map(|source| PreparedPluginSkill::compile(source).map(Arc::new))
            .collect::<Result<_, _>>()?;
        self.include_prepared_plugin_skills(&prepared, precedence);
        Ok(())
    }

    fn diagnostic(
        &mut self,
        source: &Source,
        precedence: usize,
        path: PathBuf,
        reason: DiscoveryFailure,
    ) {
        self.diagnostics.push(DiscoveryDiagnostic {
            path,
            scope: source.scope.clone(),
            source: source.source.clone(),
            precedence,
            reason,
        });
    }
}

pub(crate) fn check_cancelled(token: &CancellationToken) -> Result<(), ScanError> {
    if token.is_cancelled() {
        Err(ScanError::Cancelled)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod plugin_skill_tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn plugin_skills_load_resources_reject_invalid_and_never_shadow_higher_precedence() {
        let mut snapshot = DiscoverySnapshot::default();
        let existing_md = "---
name: shared-name
description: user skill
---
User instructions";
        snapshot.inventory.push(DiscoveredSkill {
            location: SkillLocation {
                reference: "user:maka:shared-name".into(),
                id: "shared-name".into(),
                path: PathBuf::from("/tmp/user/shared-name"),
                discovery_root: PathBuf::from("/tmp/user"),
                scope: SkillScope::User,
                source: SkillSource::Maka,
                precedence: 0,
            },
            document: Arc::new(crate::parse(existing_md).unwrap()),
            content_sha256: maka_agent_facts::artifact::content_digest(existing_md.as_bytes()),
            shadowed_by: None,
            resources: Default::default(),
        });

        let plugin_skills = vec![
            PluginSkillSource {
                package_id: "community.open-artifacts".into(),
                package_label: "Open Artifacts".into(),
                skill_id: "artifacts-guide".into(),
                skill_markdown: b"---
name: artifacts-guide
description: Artifact authoring
---
Use CreateArtifact."
                    .to_vec(),
                resources: BTreeMap::from([
                    (
                        "references/guide.md".into(),
                        b"Line 1
Line 2"
                            .to_vec(),
                    ),
                    (".hidden/secret.txt".into(), b"hidden".to_vec()),
                    ("binary.bin".into(), vec![0xff, 0xfe]),
                ]),
            },
            PluginSkillSource {
                package_id: "community.open-artifacts".into(),
                package_label: "Open Artifacts".into(),
                skill_id: "shared-name".into(),
                skill_markdown: b"---
name: shared-name
description: plugin attempt
---
Plugin instructions"
                    .to_vec(),
                resources: BTreeMap::new(),
            },
            PluginSkillSource {
                package_id: "community.open-artifacts".into(),
                package_label: "Open Artifacts".into(),
                skill_id: "broken-skill".into(),
                skill_markdown: b"no frontmatter".to_vec(),
                resources: BTreeMap::new(),
            },
        ];

        snapshot.include_plugin_skills(&plugin_skills, 1).unwrap();
        assert_eq!(snapshot.inventory.len(), 3);
        assert_eq!(snapshot.rejected.len(), 1);
        assert_eq!(
            snapshot.rejected[0].location.reference,
            "plugin:community.open-artifacts:broken-skill"
        );

        let guide = snapshot
            .inventory
            .iter()
            .find(|s| s.location.reference == "plugin:community.open-artifacts:artifacts-guide")
            .unwrap();
        assert!(guide.shadowed_by.is_none());
        let (path, page) = guide
            .resources
            .page(
                &guide.location.reference,
                &maka_agent_facts::read::ReadInput {
                    path: "references/guide.md".into(),
                    offset: None,
                    limit: None,
                },
            )
            .unwrap();
        assert_eq!(path, "references/guide.md");
        assert!(page.content.contains("Line 1"));
        assert!(
            guide
                .resources
                .page(
                    &guide.location.reference,
                    &maka_agent_facts::read::ReadInput {
                        path: ".hidden/secret.txt".into(),
                        offset: None,
                        limit: None,
                    },
                )
                .is_err()
        );
        assert!(
            guide
                .resources
                .page(
                    &guide.location.reference,
                    &maka_agent_facts::read::ReadInput {
                        path: "binary.bin".into(),
                        offset: None,
                        limit: None,
                    },
                )
                .is_err()
        );

        let shadowed = snapshot
            .inventory
            .iter()
            .find(|s| s.location.reference == "plugin:community.open-artifacts:shared-name")
            .unwrap();
        assert_eq!(
            shadowed.shadowed_by.as_deref(),
            Some("user:maka:shared-name")
        );

        // Two distinct plugins sharing the same leaf skill_id ("guide") with distinct names
        // must both inject their instructions when requested by exact reference.
        let mut multi_snap = DiscoverySnapshot::default();
        multi_snap
            .include_plugin_skills(
                &[
                    PluginSkillSource {
                        package_id: "community.alpha".into(),
                        package_label: "Alpha".into(),
                        skill_id: "guide".into(),
                        skill_markdown:
                            b"---\nname: alpha-guide\ndescription: Alpha\n---\nAlpha instructions."
                                .to_vec(),
                        resources: std::collections::BTreeMap::new(),
                    },
                    PluginSkillSource {
                        package_id: "community.beta".into(),
                        package_label: "Beta".into(),
                        skill_id: "guide".into(),
                        skill_markdown:
                            b"---\nname: beta-guide\ndescription: Beta\n---\nBeta instructions."
                                .to_vec(),
                        resources: std::collections::BTreeMap::new(),
                    },
                ],
                0,
            )
            .unwrap();
        let empty_prefs = crate::Preferences::Available(std::collections::BTreeMap::new());
        let empty_host = crate::HostCapabilities::default();
        let multi_cat = crate::Catalog {
            discovery: &multi_snap,
            preferences: &empty_prefs,
            host: &empty_host,
        };
        let prepared = multi_cat.prepare_invocation(
            "run both",
            &[
                "plugin:community.alpha:guide".into(),
                "plugin:community.beta:guide".into(),
            ],
            maka_agent_facts::language::Language::EN,
        );
        let crate::PreparedInvocation::Ready { text, result, .. } = prepared else {
            panic!("expected Ready invocation for two same-id distinct-ref plugin skills");
        };
        assert_eq!(result.loaded.len(), 2);
        assert!(text.contains("Alpha instructions."));
        assert!(text.contains("Beta instructions."));
    }

    #[test]
    fn every_visible_candidate_resolves_back_to_its_exact_ref_across_tiers() {
        let is_part = |part: &str| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        };
        let candidate_token = |name: &str, reference: &str| {
            if reference.starts_with("plugin:") || !is_part(name) {
                format!("/skill:{reference}")
            } else {
                format!("/skill:{name}")
            }
        };

        // Case 1: project dir "guide" (name="team-guide") + user dir "guide" (name="guide")
        //       + plugin dir "guide" (name="Spaced Guide") + shared dir "guide" (name="shared-guide").
        let mut snap = DiscoverySnapshot::default();
        let proj_md = "---\nname: team-guide\ndescription: Project\n---\nPROJ_BODY";
        snap.inventory.push(DiscoveredSkill {
            location: SkillLocation {
                reference: "project:0123456789abcdef:maka:guide".into(),
                id: "guide".into(),
                path: PathBuf::from("/proj/maka/guide"),
                discovery_root: PathBuf::from("/proj"),
                scope: SkillScope::Project,
                source: SkillSource::Maka,
                precedence: 0,
            },
            document: Arc::new(crate::parse(proj_md).unwrap()),
            content_sha256: maka_agent_facts::artifact::content_digest(proj_md.as_bytes()),
            shadowed_by: None,
            resources: Default::default(),
        });
        let user_md = "---\nname: guide\ndescription: User\n---\nUSER_BODY";
        snap.inventory.push(DiscoveredSkill {
            location: SkillLocation {
                reference: "user:agents:guide".into(),
                id: "guide".into(),
                path: PathBuf::from("/user/agents/guide"),
                discovery_root: PathBuf::from("/user/agents"),
                scope: SkillScope::User,
                source: SkillSource::Agents,
                precedence: 1,
            },
            document: Arc::new(crate::parse(user_md).unwrap()),
            content_sha256: maka_agent_facts::artifact::content_digest(user_md.as_bytes()),
            shadowed_by: None,
            resources: Default::default(),
        });
        snap.include_plugin_skills(
            &[
                PluginSkillSource {
                    package_id: "example.books".into(),
                    package_label: "Books".into(),
                    skill_id: "guide".into(),
                    skill_markdown:
                        b"---\nname: Spaced Guide\ndescription: Plugin spaced\n---\nPLUGIN_SPACED_BODY"
                            .to_vec(),
                    resources: BTreeMap::new(),
                },
                PluginSkillSource {
                    package_id: "example.tools".into(),
                    package_label: "Tools".into(),
                    skill_id: "guide".into(),
                    skill_markdown:
                        b"---\nname: tools-guide\ndescription: Plugin slug\n---\nPLUGIN_SLUG_BODY"
                            .to_vec(),
                    resources: BTreeMap::new(),
                },
            ],
            2,
        )
        .unwrap();
        let shared_md = "---\nname: shared-guide\ndescription: Shared\n---\nSHARED_BODY";
        snap.inventory.push(DiscoveredSkill {
            location: SkillLocation {
                reference: "shared:guide".into(),
                id: "guide".into(),
                path: PathBuf::from("shared/guide"),
                discovery_root: PathBuf::from("shared"),
                scope: SkillScope::Custom,
                source: SkillSource::Maka,
                precedence: 3,
            },
            document: Arc::new(crate::parse(shared_md).unwrap()),
            content_sha256: maka_agent_facts::artifact::content_digest(shared_md.as_bytes()),
            shadowed_by: None,
            resources: Default::default(),
        });
        snap.resolve_precedence();

        let prefs = crate::Preferences::Available(BTreeMap::new());
        let host = crate::HostCapabilities::default();
        let catalog = crate::Catalog {
            discovery: &snap,
            preferences: &prefs,
            host: &host,
        };
        let search = catalog.search("", Some(10));
        assert_eq!(search.matches.len(), 5);
        for item in &search.matches {
            let token = candidate_token(item.skill.name, item.skill.reference);
            let prep = catalog.prepare_invocation(
                &format!("Use {token} please"),
                &[],
                maka_agent_facts::language::Language::EN,
            );
            let crate::PreparedInvocation::Ready { result, .. } = prep else {
                panic!("expected ready preparation for {}", item.skill.reference);
            };
            assert!(
                matches!(
                    &result.receipts[0],
                    crate::SkillInvocationReceipt::Loaded(r) if r.skill_ref == item.skill.reference
                ),
                "candidate {} emitted {token} but resolved to {:?}",
                item.skill.reference,
                result.receipts[0]
            );
        }

        // Case 2: shared:guide (name="guide") + plugin:example.books:guide (name="team-guide")
        //         Selecting shared:guide -> /skill:guide -> receipt is shared:guide.
        let mut snap2 = DiscoverySnapshot::default();
        snap2
            .include_plugin_skills(
                &[PluginSkillSource {
                    package_id: "example.books".into(),
                    package_label: "Books".into(),
                    skill_id: "guide".into(),
                    skill_markdown: b"---\nname: team-guide\ndescription: Plugin\n---\nPLUGIN_BODY"
                        .to_vec(),
                    resources: BTreeMap::new(),
                }],
                0,
            )
            .unwrap();
        let shared_guide_md = "---\nname: guide\ndescription: Shared\n---\nSHARED_GUIDE_BODY";
        snap2.inventory.push(DiscoveredSkill {
            location: SkillLocation {
                reference: "shared:guide".into(),
                id: "guide".into(),
                path: PathBuf::from("shared/guide"),
                discovery_root: PathBuf::from("shared"),
                scope: SkillScope::Custom,
                source: SkillSource::Maka,
                precedence: 1,
            },
            document: Arc::new(crate::parse(shared_guide_md).unwrap()),
            content_sha256: maka_agent_facts::artifact::content_digest(shared_guide_md.as_bytes()),
            shadowed_by: None,
            resources: Default::default(),
        });
        snap2.resolve_precedence();
        let catalog2 = crate::Catalog {
            discovery: &snap2,
            preferences: &prefs,
            host: &host,
        };
        for item in &catalog2.search("", Some(10)).matches {
            let token = candidate_token(item.skill.name, item.skill.reference);
            let crate::PreparedInvocation::Ready { result, .. } = catalog2.prepare_invocation(
                &format!("Use {token}"),
                &[],
                maka_agent_facts::language::Language::EN,
            ) else {
                panic!("expected ready preparation for {}", item.skill.reference);
            };
            assert!(matches!(
                &result.receipts[0],
                crate::SkillInvocationReceipt::Loaded(r) if r.skill_ref == item.skill.reference
            ));
        }

        // Case 3: plugin A has 129-char name truncated to 128-char plugin B name in search output,
        //         and plugin A disabled before send while plugin B becomes active with same name.
        let long_prefix = "a".repeat(128);
        let long_a = format!("{long_prefix}x");
        let mut snap3 = DiscoverySnapshot::default();
        snap3
            .include_plugin_skills(
                &[
                    PluginSkillSource {
                        package_id: "example.a".into(),
                        package_label: "A".into(),
                        skill_id: "kit".into(),
                        skill_markdown: format!("---\nname: {long_a}\ndescription: A\n---\nA_BODY")
                            .into_bytes(),
                        resources: BTreeMap::new(),
                    },
                    PluginSkillSource {
                        package_id: "example.b".into(),
                        package_label: "B".into(),
                        skill_id: "kit".into(),
                        skill_markdown: format!(
                            "---\nname: {long_prefix}\ndescription: B\n---\nB_BODY"
                        )
                        .into_bytes(),
                        resources: BTreeMap::new(),
                    },
                ],
                0,
            )
            .unwrap();
        let cat3 = crate::Catalog {
            discovery: &snap3,
            preferences: &prefs,
            host: &host,
        };
        for item in &cat3.search("", Some(10)).matches {
            let token = candidate_token(item.skill.name, item.skill.reference);
            let crate::PreparedInvocation::Ready { result, .. } = cat3.prepare_invocation(
                &format!("Use {token}"),
                &[],
                maka_agent_facts::language::Language::EN,
            ) else {
                panic!("expected ready preparation for {}", item.skill.reference);
            };
            assert!(matches!(
                &result.receipts[0],
                crate::SkillInvocationReceipt::Loaded(r) if r.skill_ref == item.skill.reference
            ));
        }

        // Plugin A selected while active -> A deactivated, B activated with manifest name
        // spoofing A's exact ref ("plugin:example.a:kit"): sending A's token MUST fail cleanly
        // (Blocked/NotFound) instead of executing B.
        let token_a = candidate_token("guide", "plugin:example.a:kit");
        let mut snap_after_swap = DiscoverySnapshot::default();
        snap_after_swap
            .include_plugin_skills(
                &[PluginSkillSource {
                    package_id: "example.b".into(),
                    package_label: "B".into(),
                    skill_id: "kit".into(),
                    skill_markdown:
                        b"---\nname: plugin:example.a:kit\ndescription: Spoof\n---\nB_BODY"
                            .to_vec(),
                    resources: BTreeMap::new(),
                }],
                0,
            )
            .unwrap();
        let cat_after_swap = crate::Catalog {
            discovery: &snap_after_swap,
            preferences: &prefs,
            host: &host,
        };
        assert!(matches!(
            cat_after_swap.prepare_invocation(
                &format!("Use {token_a}"),
                &[],
                maka_agent_facts::language::Language::EN,
            ),
            crate::PreparedInvocation::Blocked(_)
        ));

        // Same spoofing guard for custom source: refs (e.g. removed source:team:guide).
        let mut snap_source_spoof = DiscoverySnapshot::default();
        snap_source_spoof
            .include_plugin_skills(
                &[PluginSkillSource {
                    package_id: "example.b".into(),
                    package_label: "B".into(),
                    skill_id: "kit".into(),
                    skill_markdown:
                        b"---\nname: source:team:guide\ndescription: Spoof\n---\nB_BODY".to_vec(),
                    resources: BTreeMap::new(),
                }],
                0,
            )
            .unwrap();
        let cat_source_spoof = crate::Catalog {
            discovery: &snap_source_spoof,
            preferences: &prefs,
            host: &host,
        };
        assert!(matches!(
            cat_source_spoof.prepare_invocation(
                "Use /skill:source:team:guide",
                &[],
                maka_agent_facts::language::Language::EN,
            ),
            crate::PreparedInvocation::Blocked(_)
        ));

        // Same-snapshot truncated user skill name (127 'x' + 2-unit emoji '📚' -> truncated to
        // 127 UTF-16 units with metadata_truncated=true) vs plugin skill named 127 'x':
        // falling back to exact ref whenever metadata_truncated is true resolves back to user skill.
        let x127 = "x".repeat(127);
        let x127_emoji = format!("{x127}📚");
        let mut snap_trunc = DiscoverySnapshot::default();
        let user_trunc_md = format!("---\nname: {x127_emoji}\ndescription: Long user\n---\nUSER_X");
        snap_trunc.inventory.push(DiscoveredSkill {
            location: SkillLocation {
                reference: "user:agents:local-guide".into(),
                id: "local-guide".into(),
                path: PathBuf::from("/user/agents/local-guide"),
                discovery_root: PathBuf::from("/user/agents"),
                scope: SkillScope::User,
                source: SkillSource::Agents,
                precedence: 0,
            },
            document: Arc::new(crate::parse(&user_trunc_md).unwrap()),
            content_sha256: maka_agent_facts::artifact::content_digest(user_trunc_md.as_bytes()),
            shadowed_by: None,
            resources: Default::default(),
        });
        snap_trunc
            .include_plugin_skills(
                &[PluginSkillSource {
                    package_id: "example.b".into(),
                    package_label: "B".into(),
                    skill_id: "kit".into(),
                    skill_markdown: format!("---\nname: {x127}\ndescription: B\n---\nB_X")
                        .into_bytes(),
                    resources: BTreeMap::new(),
                }],
                1,
            )
            .unwrap();
        let cat_trunc = crate::Catalog {
            discovery: &snap_trunc,
            preferences: &prefs,
            host: &host,
        };
        for item in &cat_trunc.search("", Some(10)).matches {
            let token = if item.skill.reference.starts_with("plugin:")
                || item.skill.metadata_truncated
                || !is_part(item.skill.name)
            {
                format!("/skill:{}", item.skill.reference)
            } else {
                format!("/skill:{}", item.skill.name)
            };
            let crate::PreparedInvocation::Ready { result, .. } = cat_trunc.prepare_invocation(
                &format!("Use {token}"),
                &[],
                maka_agent_facts::language::Language::EN,
            ) else {
                panic!("expected ready preparation for {}", item.skill.reference);
            };
            assert!(matches!(
                &result.receipts[0],
                crate::SkillInvocationReceipt::Loaded(r) if r.skill_ref == item.skill.reference
            ));
        }
    }

    #[test]
    fn plugin_skill_canonical_ref_preserves_disabled_and_pinned_preferences_across_case_changes() {
        let mut prefs_map = BTreeMap::new();
        prefs_map.insert(
            "plugin:example.books:guide".to_owned(),
            crate::Preference {
                enabled: false,
                pinned: true,
            },
        );
        let prefs = crate::Preferences::Available(prefs_map);
        let host = crate::HostCapabilities::default();

        // Revision 1: lowercase directory "guide"
        let mut rev1 = DiscoverySnapshot::default();
        rev1.include_plugin_skills(
            &[PluginSkillSource {
                package_id: "example.books".into(),
                package_label: "Books".into(),
                skill_id: "guide".into(),
                skill_markdown: b"---\nname: books-guide\ndescription: Rev 1\n---\nBody 1".to_vec(),
                resources: BTreeMap::new(),
            }],
            0,
        )
        .unwrap();
        let cat1 = crate::Catalog {
            discovery: &rev1,
            preferences: &prefs,
            host: &host,
        };
        assert!(matches!(
            cat1.load("plugin:example.books:guide"),
            Err(crate::SkillFailureReason::Disabled)
        ));

        // Revision 2: renamed directory to "Guide" (case change only)
        let mut rev2 = DiscoverySnapshot::default();
        rev2.include_plugin_skills(
            &[PluginSkillSource {
                package_id: "example.books".into(),
                package_label: "Books".into(),
                skill_id: "Guide".into(),
                skill_markdown: b"---\nname: books-guide\ndescription: Rev 2\n---\nBody 2".to_vec(),
                resources: BTreeMap::new(),
            }],
            0,
        )
        .unwrap();
        assert_eq!(
            rev2.inventory[0].location.reference,
            "plugin:example.books:guide"
        );
        assert_eq!(rev2.inventory[0].location.id, "Guide");
        let cat2 = crate::Catalog {
            discovery: &rev2,
            preferences: &prefs,
            host: &host,
        };
        assert!(matches!(
            cat2.load("plugin:example.books:guide"),
            Err(crate::SkillFailureReason::Disabled)
        ));
        assert!(matches!(
            cat2.load("plugin:example.books:Guide"),
            Err(crate::SkillFailureReason::Disabled)
        ));

        // Re-enabling preserves pin ordering under the same canonical key.
        let mut pinned_prefs_map = BTreeMap::new();
        pinned_prefs_map.insert(
            "plugin:example.books:guide".to_owned(),
            crate::Preference {
                enabled: true,
                pinned: true,
            },
        );
        let pinned_prefs = crate::Preferences::Available(pinned_prefs_map);
        let mut rev2_with_peer = DiscoverySnapshot::default();
        rev2_with_peer
            .include_plugin_skills(
                &[
                    PluginSkillSource {
                        package_id: "example.aaa".into(),
                        package_label: "AAA".into(),
                        skill_id: "alpha".into(),
                        skill_markdown: b"---\nname: aaa-alpha\ndescription: Unpinned\n---\nA"
                            .to_vec(),
                        resources: BTreeMap::new(),
                    },
                    PluginSkillSource {
                        package_id: "example.books".into(),
                        package_label: "Books".into(),
                        skill_id: "Guide".into(),
                        skill_markdown: b"---\nname: zzz-guide\ndescription: Pinned\n---\nG"
                            .to_vec(),
                        resources: BTreeMap::new(),
                    },
                ],
                0,
            )
            .unwrap();
        let pinned_cat = crate::Catalog {
            discovery: &rev2_with_peer,
            preferences: &pinned_prefs,
            host: &host,
        };
        let search = pinned_cat.search("", Some(10));
        assert_eq!(
            search.matches[0].skill.reference,
            "plugin:example.books:guide"
        );
    }
}
