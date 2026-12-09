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
//! Product-owned immutable defaults, separated from the deployment's user overrides.
use super::{HostError, Input, Package, Sources, author_with_source, installation_with_source};
use maka_host_runtime::DirectoryRootSpec;
use maka_plugin_core::composition::{RootComposition, Template};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf};
use uuid::Uuid;

pub(super) const ID: &str = "maka.product.installation";
const METADATA: &str = "installation.json";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Environment {
    pub workspace: PathBuf,
    pub roots: Vec<DirectoryRootSpec>,
    pub home: Option<PathBuf>,
    pub helper: PathBuf,
    pub locale: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Metadata {
    pub release: String,
    pub environment: Environment,
    /// Logical product slots, independent of their current source aliases.
    pub identities: BTreeMap<String, Uuid>,
    // Observations of the product's publication defaults, never authority grants.
    pub endpoints: BTreeMap<String, maka_host_runtime::application::transport::HostEndpoint>,
}

/// This CLI's real file, so launching it through a symlink keeps the same baseline.
pub(super) fn helper() -> Result<PathBuf, HostError> {
    Ok(dunce::canonicalize(std::env::current_exe()?)?)
}

pub(super) fn metadata(package: &Package) -> Result<Metadata, HostError> {
    if package.application_ref().id != ID {
        return Err("not a product baseline package".into());
    }
    Ok(serde_json::from_slice(
        package
            .files()
            .get(METADATA)
            .ok_or("product baseline is missing its generation inputs")?,
    )?)
}

pub(super) fn wrapped(package: &Package) -> Input {
    Input {
        base: Some(RootComposition {
            package: package.application_ref(),
            parameters: BTreeMap::new(),
            overrides: Vec::new(),
            ui: None,
        }),
        instances: BTreeMap::new(),
        ui: None,
    }
}

pub(super) async fn generate(
    environment: Environment,
    deployment: Uuid,
    keys: BTreeMap<String, Uuid>,
    packages: &BTreeMap<String, Package>,
    source: &str,
    release: &str,
) -> Result<(Sources, Package), HostError> {
    let mut configuration = installation_with_source(
        json!({
            "workspace": environment.workspace,
            "helper": environment.helper, "home": environment.home, "locale": environment.locale,
        }),
        source,
    )
    .await?;
    let roots = serde_json::to_value(&environment.roots)?;
    if let Some(agent) = configuration.get_mut("agent") {
        agent["workspaceRoots"] = roots.clone();
    }
    configuration["skills"]["projectRoots"] = roots;
    let rules = Value::Array(
        environment
            .roots
            .iter()
            .map(|root| {
                maka_fs_tools::workspace::project::host_path(&root.path)
                    .map(|path| json!({"path":path,"scope":"subtree","access":"write"}))
            })
            .collect::<Result<_, _>>()?,
    );
    if let Some(processes) = configuration.get_mut("processes") {
        processes["filesystem"]["rules"] = rules;
    }
    configuration["keys"] = serde_json::to_value(keys)?;
    configuration["hostDeployment"] = serde_json::to_value(deployment)?;
    let (mut sources, authored, _) = author_with_source(configuration, packages, source).await?;
    if sources.host.base.is_some() {
        return Err("product authoring must return a flat composition".into());
    }
    let template = Template {
        ui: sources.host.ui.clone(),
        parameters: BTreeMap::new(),
        imports: BTreeMap::new(),
        exports: BTreeMap::new(),
        children: sources.host.instances.clone(),
    };
    let package = Package::new(BTreeMap::from([
        (
            "maka.extension.json".into(),
            serde_json::to_vec(&json!({
                "schemaVersion":1, "id":ID, "displayName":"Maka installation baseline",
                "application":{"composition":template}
            }))?,
        ),
        (
            METADATA.into(),
            serde_json::to_vec(&Metadata {
                release: release.into(),
                environment,
                identities: serde_json::from_value(authored["keys"].clone())?,
                endpoints: sources.endpoints.clone(),
            })?,
        ),
    ]))?;
    sources.host = wrapped(&package);
    Ok((sources, package))
}

fn installed_metadata(input: &Input, installed: &[Package]) -> Result<Option<Metadata>, HostError> {
    let Some(base) = input.base.as_ref().filter(|base| base.package.id == ID) else {
        return Ok(None);
    };
    let package = installed
        .iter()
        .find(|bytes| bytes.application_ref() == base.package)
        .ok_or("installed product baseline bytes missing")?;
    Ok(Some(metadata(package)?))
}

pub(super) fn is_current(
    input: &Input,
    installed: &[Package],
    release: &str,
) -> Result<bool, HostError> {
    let Some(metadata) = installed_metadata(input, installed)? else {
        return Ok(false);
    };
    Ok(metadata.release == release && metadata.environment.helper == helper()?)
}

pub(super) async fn rebase(
    input: &Input,
    installed: &[Package],
    bundled: &BTreeMap<String, Package>,
    deployment: Uuid,
    source: &str,
    release: &str,
) -> Result<Option<(Input, Package)>, HostError> {
    let Some(metadata) = installed_metadata(input, installed)? else {
        return Ok(None);
    };
    if metadata.release == release && metadata.environment.helper == helper()? {
        return Ok(None);
    }
    let adding_quick_notes = !metadata.identities.contains_key("quick-notes-ui");
    let mut environment = metadata.environment;
    environment.helper = helper()?;
    let (_, package) = generate(
        environment,
        deployment,
        metadata.identities,
        bundled,
        source,
        release,
    )
    .await?;
    let mut next = input.clone();
    next.base.as_mut().unwrap().package = package.application_ref();
    if adding_quick_notes {
        let library_disabled = next.base.as_ref().is_some_and(|base| {
            base.overrides
                .iter()
                .any(|entry| entry.path == ["quick-library-ui"] && entry.disabled == Some(true))
        });
        let notes_has_override = next.base.as_ref().is_some_and(|base| {
            base.overrides
                .iter()
                .any(|entry| entry.path == ["quick-notes-ui"] && entry.disabled.is_some())
        });
        if library_disabled && !notes_has_override {
            let path = vec!["quick-notes-ui".to_owned()];
            next.override_mut(&path)
                .map_err(|error| error.to_string())?
                .disabled = Some(true);
        }
    }
    Ok(Some((next, package)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_event_log::applications::PreparedApplication;
    use maka_plugin_core::composition::PackageUse;

    async fn assert_rebase_adds_ui_child(
        legacy_release: &str,
        package_id: &str,
        child_slot: &str,
        identity_slots: &[&str],
        expected_binding: &str,
        expected_contributions: &[&str],
    ) -> (Input, Vec<Package>, PreparedApplication) {
        let (bundled, authoring) = super::super::load_product().unwrap();
        let release = super::super::bundle_fingerprint().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let root_path = dunce::canonicalize(workspace.path()).unwrap();
        let environment = Environment {
            workspace: root_path.clone(),
            roots: vec![DirectoryRootSpec {
                label: "workspace".into(),
                path: root_path,
            }],
            home: None,
            helper: helper().unwrap(),
            locale: "en".into(),
        };
        let deployment = Uuid::new_v4();
        let (_, current_baseline) = generate(
            environment,
            deployment,
            BTreeMap::new(),
            &bundled,
            &authoring,
            &release,
        )
        .await
        .unwrap();

        let mut legacy_files = current_baseline.files().clone();
        let mut legacy_meta: Metadata =
            serde_json::from_slice(legacy_files.get(METADATA).unwrap()).unwrap();
        legacy_meta.release = legacy_release.into();
        for slot in identity_slots {
            legacy_meta.identities.remove(*slot);
        }
        let preserved_identities = legacy_meta.identities.clone();
        legacy_files.insert(METADATA.into(), serde_json::to_vec(&legacy_meta).unwrap());

        let mut legacy_manifest: Value =
            serde_json::from_slice(legacy_files.get("maka.extension.json").unwrap()).unwrap();
        legacy_manifest["application"]["composition"]["children"]
            .as_object_mut()
            .unwrap()
            .remove(child_slot);
        legacy_files.insert(
            "maka.extension.json".into(),
            serde_json::to_vec(&legacy_manifest).unwrap(),
        );

        let legacy_baseline = Package::new(legacy_files).unwrap();
        let legacy_input = wrapped(&legacy_baseline);
        let legacy_installed: Vec<Package> = bundled
            .values()
            .filter(|pkg| pkg.application_ref().id != package_id)
            .cloned()
            .chain([legacy_baseline])
            .collect();
        let legacy_prepared =
            PreparedApplication::new(legacy_input.clone(), Vec::new(), legacy_installed.clone())
                .unwrap();
        assert!(
            legacy_prepared
                .plan()
                .instances()
                .values()
                .all(|inst| inst.package.id != package_id)
        );

        let (rebased_input, rebased_baseline) = rebase(
            &legacy_input,
            &legacy_installed,
            &bundled,
            deployment,
            &authoring,
            &release,
        )
        .await
        .unwrap()
        .expect("outdated baseline must rebase");

        let rebased_meta = metadata(&rebased_baseline).unwrap();
        assert_eq!(rebased_meta.release, release);
        for (slot, id) in &preserved_identities {
            assert_eq!(
                rebased_meta.identities.get(slot),
                Some(id),
                "rebase must preserve identity for slot {slot}"
            );
        }
        for slot in identity_slots {
            assert!(
                rebased_meta.identities.contains_key(*slot),
                "rebased metadata must allocate identity for slot {slot}"
            );
        }

        let upgraded_packages: Vec<Package> = bundled
            .values()
            .cloned()
            .chain([rebased_baseline])
            .collect();
        let upgraded =
            PreparedApplication::new(rebased_input.clone(), Vec::new(), upgraded_packages.clone())
                .unwrap();
        let instance = upgraded
            .plan()
            .instances()
            .values()
            .find(|inst| inst.path == [child_slot])
            .unwrap_or_else(|| panic!("rebased deployment must include {child_slot}"));
        assert_eq!(instance.package.id, package_id);
        assert_eq!(instance.use_package, PackageUse::Ui);
        assert!(
            !instance
                .bindings
                .get(expected_binding)
                .map_or(true, Vec::is_empty),
            "{child_slot} must bind the {expected_binding} service"
        );
        let ui = instance
            .ui_entry()
            .unwrap_or_else(|| panic!("{child_slot} must expose a UI entry"));
        for contribution in expected_contributions {
            assert!(
                ui.contributions.contains_key(*contribution),
                "{child_slot} must contribute {contribution}"
            );
        }
        (rebased_input, upgraded_packages, upgraded)
    }

    #[tokio::test]
    async fn rebase_adds_quick_qa_ui_in_place_while_preserving_existing_identities() {
        let _ = assert_rebase_adds_ui_child(
            "pre-quick-qa-baseline",
            "maka.quick-qa",
            "quick-qa-ui",
            &["quick-qa", "quick-qa-ui"],
            "agent",
            &["tool", "question", "preferences"],
        )
        .await;
    }

    #[tokio::test]
    async fn rebase_adds_quick_chat_ui_in_place_while_preserving_existing_identities() {
        let (_, _, upgraded) = assert_rebase_adds_ui_child(
            "pre-quick-chat-baseline",
            "maka.quick-chat",
            "quick-chat-ui",
            &["quick-chat", "quick-chat-ui"],
            "agent",
            &["tool"],
        )
        .await;

        let conversations = upgraded
            .plan()
            .instances()
            .values()
            .find(|inst| inst.path == ["conversations-ui"])
            .expect("rebased deployment must keep conversations-ui");
        let conversations_ui = conversations
            .ui_entry()
            .expect("conversations-ui must expose a UI entry");
        assert!(
            !conversations_ui
                .contributions
                .contains_key("quickConversations"),
            "conversations-ui must no longer contribute quickConversations"
        );
    }

    #[tokio::test]
    async fn rebase_adds_quick_notes_ui_in_place_and_allows_disabling_core_notes() {
        let (mut disabled_input, upgraded_packages, upgraded) = assert_rebase_adds_ui_child(
            "pre-quick-notes-baseline",
            "maka.quick-notes",
            "quick-notes-ui",
            &["quick-notes", "quick-notes-ui"],
            "notes",
            &["tool"],
        )
        .await;

        let quick_library = upgraded
            .plan()
            .instances()
            .values()
            .find(|inst| inst.path == ["quick-library-ui"])
            .expect("rebased deployment must keep quick-library-ui");
        let quick_library_ui = quick_library
            .ui_entry()
            .expect("quick-library-ui must expose a UI entry");
        assert!(
            !quick_library_ui.contributions.contains_key("notes"),
            "quick-library-ui must no longer contribute notes"
        );
        assert!(
            !quick_library_ui.contributions.contains_key("notesSettings"),
            "quick-library-ui must no longer contribute notesSettings"
        );

        for path in [&["notes"][..], &["notes-ui"][..]] {
            let segments: Vec<String> = path.iter().map(|s| (*s).to_owned()).collect();
            disabled_input
                .override_mut(&segments)
                .expect("override slot for core notes")
                .disabled = Some(true);
        }
        let with_notes_disabled = PreparedApplication::new(
            disabled_input.clone(),
            Vec::new(),
            upgraded_packages.clone(),
        )
        .expect("disabling core notes must not be blocked by quick-notes-ui");
        let quick_notes = with_notes_disabled
            .plan()
            .instances()
            .values()
            .find(|inst| inst.path == ["quick-notes-ui"])
            .expect("quick-notes-ui must remain active when core notes is disabled");
        assert!(
            quick_notes
                .bindings
                .get("notes")
                .map_or(true, Vec::is_empty),
            "quick-notes-ui must drop its optional notes binding while core notes is disabled"
        );

        for path in [&["notes"][..], &["notes-ui"][..]] {
            let segments: Vec<String> = path.iter().map(|s| (*s).to_owned()).collect();
            disabled_input
                .override_mut(&segments)
                .expect("override slot for core notes")
                .disabled = Some(false);
        }
        let reenabled = PreparedApplication::new(disabled_input, Vec::new(), upgraded_packages)
            .expect("re-enabling core notes must restore quick-notes-ui binding");
        let quick_notes_restored = reenabled
            .plan()
            .instances()
            .values()
            .find(|inst| inst.path == ["quick-notes-ui"])
            .expect("quick-notes-ui must remain active after re-enabling notes");
        assert!(
            !quick_notes_restored
                .bindings
                .get("notes")
                .map_or(true, Vec::is_empty),
            "quick-notes-ui must restore its notes binding when core notes is re-enabled"
        );
    }

    #[tokio::test]
    async fn rebase_inherits_disabled_quick_library_for_newly_split_quick_notes() {
        let (bundled, authoring) = super::super::load_product().unwrap();
        let release = super::super::bundle_fingerprint().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let root_path = dunce::canonicalize(workspace.path()).unwrap();
        let environment = Environment {
            workspace: root_path.clone(),
            roots: vec![DirectoryRootSpec {
                label: "workspace".into(),
                path: root_path,
            }],
            home: None,
            helper: helper().unwrap(),
            locale: "en".into(),
        };
        let deployment = Uuid::new_v4();
        let (_, current_baseline) = generate(
            environment,
            deployment,
            BTreeMap::new(),
            &bundled,
            &authoring,
            &release,
        )
        .await
        .unwrap();

        let mut legacy_files = current_baseline.files().clone();
        let mut legacy_meta: Metadata =
            serde_json::from_slice(legacy_files.get(METADATA).unwrap()).unwrap();
        legacy_meta.release = "pre-quick-notes-disabled-library".into();
        legacy_meta.identities.remove("quick-notes");
        legacy_meta.identities.remove("quick-notes-ui");
        legacy_files.insert(METADATA.into(), serde_json::to_vec(&legacy_meta).unwrap());
        let mut legacy_manifest: Value =
            serde_json::from_slice(legacy_files.get("maka.extension.json").unwrap()).unwrap();
        legacy_manifest["application"]["composition"]["children"]
            .as_object_mut()
            .unwrap()
            .remove("quick-notes-ui");
        legacy_files.insert(
            "maka.extension.json".into(),
            serde_json::to_vec(&legacy_manifest).unwrap(),
        );

        let legacy_baseline = Package::new(legacy_files).unwrap();
        let mut legacy_input = wrapped(&legacy_baseline);
        legacy_input
            .override_mut(&["quick-library-ui".to_owned()])
            .unwrap()
            .disabled = Some(true);
        let legacy_installed: Vec<Package> = bundled
            .values()
            .filter(|pkg| pkg.application_ref().id != "maka.quick-notes")
            .cloned()
            .chain([legacy_baseline])
            .collect();

        let (mut rebased_input, rebased_baseline) = rebase(
            &legacy_input,
            &legacy_installed,
            &bundled,
            deployment,
            &authoring,
            &release,
        )
        .await
        .unwrap()
        .expect("outdated baseline must rebase");

        let packages: Vec<Package> = bundled
            .values()
            .cloned()
            .chain([rebased_baseline])
            .collect();
        let upgraded =
            PreparedApplication::new(rebased_input.clone(), Vec::new(), packages.clone()).unwrap();
        let quick_notes_disabled = upgraded
            .plan()
            .instances()
            .values()
            .find(|inst| inst.path == ["quick-notes-ui"])
            .expect("quick-notes-ui must exist after rebase");
        assert!(
            quick_notes_disabled.disabled,
            "quick-notes-ui must inherit explicit quick-library-ui disabled state on split"
        );

        // User can re-enable quick-notes-ui independently while keeping quick-library-ui disabled.
        rebased_input
            .override_mut(&["quick-notes-ui".to_owned()])
            .unwrap()
            .disabled = Some(false);
        let reenabled = PreparedApplication::new(rebased_input, Vec::new(), packages).unwrap();
        let quick_notes = reenabled
            .plan()
            .instances()
            .values()
            .find(|inst| inst.path == ["quick-notes-ui"])
            .unwrap();
        let quick_library = reenabled
            .plan()
            .instances()
            .values()
            .find(|inst| inst.path == ["quick-library-ui"])
            .unwrap();
        assert!(!quick_notes.disabled);
        assert!(quick_library.disabled);
    }
}
