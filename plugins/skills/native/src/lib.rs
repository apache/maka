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

//! Ordinary skill library service, reusing the original capability-scoped discovery/parser.
//! Files are data; neither references nor declared tools authorize execution.
use maka_skills_api::contract;
mod management;
mod model;
mod preferences;
mod preparation;
mod registrations;
mod remote;
use contract::*;
use futures_util::future::BoxFuture;
use maka_capabilities::call::Scope;
use maka_capabilities::filesystem::ReadRoot;
use maka_host_runtime::application::{
    Context, Handler, HandlerError, HandlerResult, HandlerValue, NativeActivation, NativeContext,
    NativeOwner, NativeRegistry,
};
use maka_sandbox::filesystem::{Access, Policy, Rule};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Arc,
};

mod sources;
use sources::CapturedSource;

use maka_skills_api::{EXPORT, IMPLEMENTATION};
// Even maximally escaped control bytes leave room for metadata in the JSON budget.
const TEXT_BYTES: usize = 4096;

pub fn provide(registry: &mut NativeRegistry) -> Result<(), String> {
    registry.insert(
        maka_skills_api::IMPLEMENTATION.into(),
        Arc::new(|context, configuration| Box::pin(activate(context, configuration))),
    )
}
async fn activate(context: NativeContext, configuration: Value) -> NativeActivation {
    let opened = async {
        let persistence = context.persistence().ok_or("skills_require_persistence")?;
        let root = persistence
            .store()
            .owned_root()
            .map_err(|_| "skills_root_unavailable")?;
        let managed = root.canonical_path().to_owned();
        let configuration: Configuration =
            serde_json::from_value(configuration).map_err(|_| "skills_configuration_invalid")?;
        let manage = configuration.manage;
        let namespace = maka_host_runtime::storage::instance_prefix(
            &persistence.source().state_domain,
            persistence.source().deployment,
            context.activation().instance(),
        );
        let preferences = preferences::Store::new(persistence.store().clone(), namespace.clone());
        let mut library =
            tokio::task::spawn_blocking(move || Library::open(configuration, managed, preferences))
                .await
                .map_err(|_| "skills_open_failed")??;
        library.plugin_packages = Some(PluginSkillStore::new(
            persistence.store().clone(),
            persistence.source().deployment,
        ));
        if manage {
            library.managed = Some(management::Managed::open(root, persistence.store().clone()));
        }
        Ok::<_, String>(library)
    }
    .await;
    match opened {
        Ok(owner) => {
            let owner = Arc::new(owner);
            NativeActivation {
                exports: Ok(BTreeMap::from([(
                    EXPORT.into(),
                    maka_plugin_core::runtime::Published {
                        contract: contract(),
                        value: owner.clone() as Arc<dyn Handler>,
                    },
                )])),
                owner,
            }
        }
        Err(error) => NativeActivation {
            exports: Err(error),
            owner: Arc::new(()),
        },
    }
}
struct CachedPluginSkills {
    revision: u64,
    skills: Arc<Vec<maka_skills::PluginSkillSource>>,
}

#[derive(Clone)]
struct PluginSkillStore {
    store: Arc<maka_event_log::root_store::RootStore>,
    deployment: uuid::Uuid,
    cache: Arc<tokio::sync::Mutex<Option<CachedPluginSkills>>>,
}

impl PluginSkillStore {
    fn new(store: Arc<maka_event_log::root_store::RootStore>, deployment: uuid::Uuid) -> Self {
        Self {
            store,
            deployment,
            cache: Arc::new(tokio::sync::Mutex::new(None)),
        }
    }

    async fn load(
        &self,
        cancellation: &tokio_util::sync::CancellationToken,
    ) -> Result<Arc<Vec<maka_skills::PluginSkillSource>>, String> {
        if cancellation.is_cancelled() {
            return Err("skills_cancelled".into());
        }
        let Some(head) = self
            .store
            .application_head(self.deployment)
            .await
            .map_err(|_| "skills_discovery_unavailable".to_owned())?
        else {
            return Ok(Arc::new(Vec::new()));
        };
        if let Some(cached) = self.cache.lock().await.as_ref()
            && cached.revision == head.revision
        {
            return Ok(cached.skills.clone());
        }
        let Some(loaded) = self
            .store
            .load_application_at(&head)
            .await
            .map_err(|_| "skills_discovery_unavailable".to_owned())?
        else {
            return Ok(Arc::new(Vec::new()));
        };
        let skills = tokio::task::spawn_blocking(move || extract_plugin_skills(&loaded))
            .await
            .map_err(|_| "skills_discovery_unavailable".to_owned())?;
        let skills = Arc::new(skills);
        let mut guard = self.cache.lock().await;
        if guard
            .as_ref()
            .is_none_or(|cached| cached.revision < head.revision)
        {
            *guard = Some(CachedPluginSkills {
                revision: head.revision,
                skills: skills.clone(),
            });
        }
        Ok(skills)
    }
}

fn extract_plugin_skills(
    loaded: &maka_event_log::applications::LoadedDeployment,
) -> Vec<maka_skills::PluginSkillSource> {
    let enabled_packages: BTreeSet<(&str, &str)> = loaded
        .plan()
        .instances()
        .values()
        .filter(|instance| !instance.disabled)
        .map(|instance| {
            (
                instance.package.id.as_str(),
                instance.package.revision.as_str(),
            )
        })
        .collect();
    let mut seen = BTreeSet::new();
    let mut skills = Vec::new();
    for package in loaded.packages() {
        let manifest = package.manifest();
        if manifest.skills.is_empty() {
            continue;
        }
        let key = (manifest.id.as_str(), package.digest());
        if !enabled_packages.contains(&key) || !seen.insert(key) {
            continue;
        }
        let package_label = if manifest.display_name.trim().is_empty() {
            manifest.id.clone()
        } else {
            manifest.display_name.clone()
        };
        for dir in &manifest.skills {
            let Some(skill_id) = dir.rsplit('/').next().filter(|id| !id.is_empty()) else {
                continue;
            };
            let entry_path = format!("{dir}/SKILL.md");
            let Some(skill_markdown) = package.file(&entry_path) else {
                continue;
            };
            let prefix = format!("{dir}/");
            let resources = package
                .files()
                .iter()
                .filter_map(|(path, bytes)| {
                    let relative = path.strip_prefix(&prefix)?;
                    if relative == "SKILL.md" {
                        return None;
                    }
                    Some((relative.to_owned(), bytes.clone()))
                })
                .collect();
            skills.push(maka_skills::PluginSkillSource {
                package_id: manifest.id.clone(),
                package_label: package_label.clone(),
                skill_id: skill_id.to_owned(),
                skill_markdown: skill_markdown.to_vec(),
                resources,
            });
        }
    }
    skills.sort_by(|a, b| {
        a.package_id
            .cmp(&b.package_id)
            .then_with(|| a.skill_id.cmp(&b.skill_id))
    });
    skills
}

#[derive(Clone)]
struct Library {
    bundled: bool,
    sources: Vec<CapturedSource>,
    projects: Vec<maka_workspace_support::Root>,
    private: PathBuf,
    workspace: Option<maka_agent_api::contract::Workspace>,
    policy: Arc<maka_sandbox::filesystem::Compiled>,
    preferences: preferences::Store,
    preferences_writable: bool,
    managed: Option<Arc<management::Managed>>,
    plugin_packages: Option<PluginSkillStore>,
}
impl Library {
    fn open(
        configuration: Configuration,
        managed: PathBuf,
        preferences: preferences::Store,
    ) -> Result<Self, String> {
        if configuration.bundled {
            maka_skills::prepare_bundled().map_err(|_| "skills_bundled_unavailable")?;
        }
        let mut ids = BTreeSet::new();
        let policy_path = maka_fs_tools::workspace::project::host_path(&managed)
            .map_err(|_| "skills_configuration_invalid")?;
        let policy = Arc::new(
            Policy {
                default: Access::Read,
                rules: vec![Rule::subtree(policy_path, Access::Deny)],
                deny_globs: vec![],
            }
            .compile()
            .map_err(|_| "skills_configuration_invalid")?,
        );
        let mut sources = Vec::new();
        for source in configuration.sources {
            if source.id.is_empty()
                || !source
                    .id
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_' || c == b'-')
                || !source.id.as_bytes()[0].is_ascii_alphanumeric()
                || !ids.insert(source.id.clone())
                || source.label.trim().is_empty()
                || !std::path::Path::new(&source.path).is_absolute()
            {
                return Err("skills_configuration_invalid".into());
            }
            let root = ReadRoot::capture(&source.path)
                .map_err(|_| "skills_source_unavailable")?
                .restrict(policy.clone())
                .map_err(|_| "skills_source_unavailable")?;
            sources.push(CapturedSource::custom(source, root));
        }
        if let Some(home) = configuration.home {
            let mut standard = sources::home(&home, policy.clone())?;
            standard.append(&mut sources);
            sources = standard;
        }
        let projects = maka_workspace_support::open_projects(configuration.project_roots, &managed)
            .map_err(|_| "skills_configuration_invalid")?;
        Ok(Self {
            projects,
            private: managed,
            workspace: None,
            policy,
            bundled: configuration.bundled,
            sources,
            preferences,
            preferences_writable: configuration.preferences,
            managed: None,
            plugin_packages: None,
        })
    }
    async fn discover(&self, scope: &Scope) -> Result<maka_skills::DiscoverySnapshot, String> {
        self.discover_with_plugins(scope)
            .await
            .map(|(snapshot, _)| snapshot)
    }
    async fn discover_with_plugins(
        &self,
        scope: &Scope,
    ) -> Result<
        (
            maka_skills::DiscoverySnapshot,
            Arc<Vec<maka_skills::PluginSkillSource>>,
        ),
        String,
    > {
        let sources: Vec<_> = self
            .sources
            .iter()
            .map(|source| source.bind(scope))
            .collect();
        let snapshot = if self.bundled {
            maka_skills::scan_with_bundled(&sources, &scope.cancellation).await
        } else {
            maka_skills::scan(&sources, &scope.cancellation).await
        };
        let mut snapshot = snapshot.map_err(|_| "skills_discovery_unavailable".to_owned())?;
        let plugin_skills = match &self.plugin_packages {
            Some(store) => store.load(&scope.cancellation).await?,
            None => Arc::new(Vec::new()),
        };
        let root = self.private.clone();
        let plugin_precedence = sources.len() + usize::from(self.bundled);
        let shared_precedence = plugin_precedence + usize::from(!plugin_skills.is_empty());
        let plugin_for_scan = plugin_skills.clone();
        let snapshot = tokio::task::spawn_blocking(move || {
            if !plugin_for_scan.is_empty() {
                snapshot
                    .include_plugin_skills(&plugin_for_scan, plugin_precedence)
                    .map_err(|_| "skills_discovery_unavailable".to_owned())?;
            }
            snapshot.include_shared_skills(&root, shared_precedence)?;
            Ok::<_, String>(snapshot)
        })
        .await
        .map_err(|error| error.to_string())??;
        Ok((snapshot, plugin_skills))
    }
    async fn snapshot(&self, scope: &Scope) -> Result<Snapshot, String> {
        let (discovery, plugin_skills) = self.discover_with_plugins(scope).await?;
        let installations = match &self.managed {
            Some(managed) => managed.registrations.list().await?,
            None => BTreeMap::new(),
        };
        let preferences = self.preferences.read(scope).await?;
        let plugin_labels: BTreeMap<String, &str> = plugin_skills
            .iter()
            .map(|skill| {
                (
                    format!("plugin:{}:{}", skill.package_id, skill.skill_id),
                    skill.package_label.as_str(),
                )
            })
            .collect();
        let label = |reference: &str| {
            if reference.starts_with("bundled:") {
                return "Built-in";
            }
            if reference.starts_with("shared:") {
                return "Maka Server";
            }
            if let Some(plugin_label) = plugin_labels.get(reference) {
                return *plugin_label;
            }
            self.sources
                .iter()
                .find(|source| source.contains(reference))
                .map(|source| source.metadata.label.as_str())
                .unwrap_or("")
        };
        let mut entries = Vec::new();
        for skill in discovery.inventory {
            let entry = entry(
                &skill.location,
                label(&skill.location.reference),
                &skill.document.manifest.name,
                &skill.document.manifest.description,
                true,
                skill.shadowed_by,
                &skill.document.issues,
            );
            entries.push((entry, skill.content_sha256, skill.document.body));
        }
        for skill in discovery.rejected {
            let entry = entry(
                &skill.location,
                label(&skill.location.reference),
                skill
                    .document
                    .manifest
                    .name
                    .as_deref()
                    .unwrap_or(&skill.location.id),
                skill.document.manifest.description.as_deref().unwrap_or(""),
                false,
                None,
                &skill.document.issues,
            );
            entries.push((entry, skill.content_sha256, skill.document.body));
        }
        for (entry, _, _) in &mut entries {
            entry.location = self
                .sources
                .iter()
                .find(|source| source.contains(&entry.reference))
                .and_then(|source| source.location);
            entry.installation = installations.get(&entry.path).cloned();
            entry.preference = preferences
                .entries
                .get(&entry.reference)
                .copied()
                .unwrap_or_default();
        }
        entries.sort_by(|a, b| a.0.reference.cmp(&b.0.reference));
        let diagnostics: Vec<_> = discovery
            .diagnostics
            .iter()
            .map(|diagnostic| {
                let label = self
                    .sources
                    .get(diagnostic.precedence)
                    .map(|source| source.metadata.label.as_str())
                    .unwrap_or("Built-in");
                format!("{label}: {:?}", diagnostic.reason)
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let revision = maka_agent_facts::artifact::content_digest(
            &serde_json::to_vec(&(
                &self.workspace,
                self.managed.is_some(),
                self.preferences_writable,
                preferences.revision,
                self.sources
                    .iter()
                    .map(|source| (&source.metadata, &source.directory, &source.prefix))
                    .collect::<Vec<_>>(),
                entries
                    .iter()
                    .map(|(entry, digest, _)| (entry, digest))
                    .collect::<Vec<_>>(),
                &diagnostics,
            ))
            .map_err(|_| "skills_encoding_failed")?,
        );
        Ok(Snapshot {
            writable: self.managed.is_some(),
            targets: self
                .sources
                .iter()
                .filter_map(|source| {
                    source.location.map(|location| Target {
                        location,
                        path: source.metadata.path.clone(),
                    })
                })
                .collect(),
            preferences_writable: self.preferences_writable,
            preference_revision: preferences.revision,
            entries,
            diagnostics,
            revision,
        })
    }
}
struct Snapshot {
    writable: bool,
    targets: Vec<Target>,
    preferences_writable: bool,
    preference_revision: u64,
    entries: Vec<(Entry, String, String)>,
    diagnostics: Vec<String>,
    revision: String,
}
fn bound(value: &str, limit: usize) -> String {
    let mut end = value.len().min(limit);
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_owned()
}
fn entry(
    location: &maka_skills::SkillLocation,
    source: &str,
    name: &str,
    description: &str,
    valid: bool,
    shadowed_by: Option<String>,
    issues: &[maka_skills::Issue],
) -> Entry {
    let reference = &location.reference;
    let path = location.path.to_string_lossy().into_owned();
    Entry {
        location: None,
        installation: None,
        path,
        bundled: reference.starts_with("bundled:"),
        preference: Default::default(),
        reference: reference.clone(),
        source: source.into(),
        name: name.into(),
        description: description.into(),
        valid,
        shadowed_by,
        issues: issues.iter().map(|issue| issue.message.clone()).collect(),
    }
}
impl Snapshot {
    fn list(self, input: List) -> Result<Page, String> {
        let query = input.query.to_lowercase();
        let filtered: Vec<_> = self
            .entries
            .into_iter()
            .filter(|(entry, _, _)| {
                query.split_whitespace().all(|term| {
                    format!(
                        "{} {} {} {}",
                        entry.reference, entry.source, entry.name, entry.description
                    )
                    .to_lowercase()
                    .contains(term)
                })
            })
            .map(|(entry, _, _)| entry)
            .collect();
        let offset = match input.cursor {
            Some(cursor) if cursor.revision != self.revision => return Ok(Page::Changed),
            Some(cursor) if cursor.query != input.query => {
                return Err("skills_cursor_invalid".into());
            }
            Some(cursor) => cursor.offset,
            None => 0,
        };
        if offset > filtered.len() {
            return Err("skills_cursor_invalid".into());
        }
        let mut entries = Vec::new();
        let after = |n| {
            (offset + n < filtered.len()).then(|| Cursor {
                revision: self.revision.clone(),
                query: input.query.clone(),
                offset: offset + n,
            })
        };
        for entry in filtered.iter().skip(offset).take(32) {
            entries.push(entry.clone());
            let page = Page::Page {
                writable: self.writable,
                targets: self.targets.clone(),
                preferences_writable: self.preferences_writable,
                preference_revision: self.preference_revision,
                revision: self.revision.clone(),
                entries: entries.clone(),
                after: after(entries.len()),
                diagnostics: self.diagnostics.clone(),
            };
            if entries.len() > 1 && !maka_workspace_support::fits(&page) {
                entries.pop();
                break;
            }
        }
        let after = after(entries.len());
        Ok(Page::Page {
            writable: self.writable,
            targets: self.targets,
            preferences_writable: self.preferences_writable,
            preference_revision: self.preference_revision,
            revision: self.revision,
            after,
            entries,
            diagnostics: self.diagnostics,
        })
    }
    fn read(self, input: Read) -> Result<Document, String> {
        if input.revision != self.revision {
            return Ok(Document::Changed);
        }
        let Some((entry, _, text)) = self
            .entries
            .into_iter()
            .find(|(entry, _, _)| entry.reference == input.reference)
        else {
            return Ok(Document::Unavailable);
        };
        let start = input.offset;
        if start > text.len() || !text.is_char_boundary(start) {
            return Err("skills_position_invalid".into());
        }
        let mut end = (start + TEXT_BYTES).min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let mut before = start.saturating_sub(TEXT_BYTES);
        while !text.is_char_boundary(before) {
            before += 1;
        }
        Ok(Document::Page {
            writable: self.writable && entry.location.is_some(),
            preferences_writable: self.preferences_writable,
            preference_revision: self.preference_revision,
            entry: Box::new(entry),
            revision: self.revision,
            text: text[start..end].into(),
            offset: start,
            before: (start > 0).then_some(before),
            after: (end < text.len()).then_some(end),
            total_bytes: text.len(),
        })
    }
}
fn encode(value: impl Serialize) -> Result<Value, String> {
    let value = serde_json::to_value(value).map_err(|_| "skills_encoding_failed")?;
    Ok(value)
}
impl Handler for Library {
    fn call(
        &self,
        method: String,
        input: Value,
        context: Context,
    ) -> BoxFuture<'static, HandlerResult> {
        let library = self.clone();
        if method == "setPreference" {
            return Box::pin(async move {
                let input: SetPreference = serde_json::from_value(input)
                    .map_err(|_| HandlerError::from("skills_preference_invalid"))?;
                context
                    .operation()
                    .ok_or("skills_mutation_required")
                    .map_err(HandlerError::from)?;
                if !library.preferences_writable {
                    return encode(PreferenceResult::Rejected {
                        reason: "read_only_preferences".into(),
                    })
                    .map(HandlerValue::Json)
                    .map_err(HandlerError::from);
                }
                let change = library
                    .preferences
                    .set(input, context.scope())
                    .map_err(HandlerError::from)?;
                context.complete_result(change).map_err(HandlerError::from)
            });
        }
        let result = async move {
            match method.as_str() {
                "candidates" => library.candidates(input, context.scope()).await,
                "prepare" | "search" | "load" => {
                    library.model(&method, input, context.scope()).await
                }
                "list" => {
                    let input =
                        serde_json::from_value(input).map_err(|_| "skills_query_invalid")?;
                    let input: List = input;
                    let library = library
                        .for_workspace(input.workspace.clone(), context.scope())
                        .await?;
                    encode(library.snapshot(context.scope()).await?.list(input)?)
                }
                "read" => {
                    let input =
                        serde_json::from_value(input).map_err(|_| "skills_query_invalid")?;
                    let input: Read = input;
                    let library = library
                        .for_workspace(input.workspace.clone(), context.scope())
                        .await?;
                    encode(library.snapshot(context.scope()).await?.read(input)?)
                }
                "discoverSource" | "install" | "update" | "delete" => {
                    if context.scope().identity.agent().is_some() {
                        return Err("skills_user_action_required".into());
                    }
                    if method != "discoverSource" {
                        context.operation().ok_or("skills_mutation_required")?;
                    }
                    match method.as_str() {
                        "discoverSource" => {
                            let input: DiscoverSource =
                                serde_json::from_value(input).map_err(|error| error.to_string())?;
                            let library = library
                                .for_workspace(input.workspace.clone(), context.scope())
                                .await?;
                            encode(library.discover_source(input, context.scope()).await?)
                        }
                        "install" => {
                            let input: Install =
                                serde_json::from_value(input).map_err(|error| error.to_string())?;
                            let library = library
                                .for_workspace(input.workspace.clone(), context.scope())
                                .await?;
                            encode(library.install(input, context.scope()).await?)
                        }
                        _ => {
                            let input: ManageSkill =
                                serde_json::from_value(input).map_err(|error| error.to_string())?;
                            let library = library
                                .for_workspace(input.workspace.clone(), context.scope())
                                .await?;
                            encode(
                                library
                                    .manage_skill(input, method == "update", context.scope())
                                    .await?,
                            )
                        }
                    }
                }
                _ => Err("skills_method_unavailable".into()),
            }
        };
        Box::pin(async move {
            let result: std::result::Result<Value, String> = result.await;
            result.map(HandlerValue::Json).map_err(HandlerError::from)
        })
    }
}
impl NativeOwner for Library {
    fn execution_basis(&self) -> Option<Value> {
        let sources = self
            .sources
            .iter()
            .map(|source| source.root.execution_basis())
            .collect::<std::io::Result<Vec<_>>>()
            .ok()?;
        let projects = self
            .projects
            .iter()
            .map(maka_workspace_support::Root::execution_basis)
            .collect::<std::io::Result<Vec<_>>>()
            .ok()?;
        let managed = match &self.managed {
            Some(managed) => Some(managed.execution_basis()?),
            None => None,
        };
        // Source order and metadata come from configuration. Held directories,
        // the private boundary and persistent stores are additional captures.
        serde_json::to_value((
            sources,
            projects,
            &self.private,
            self.preferences.execution_basis()?,
            managed,
        ))
        .ok()
    }
    fn prepare_retirement(
        &self,
    ) -> Option<Box<dyn maka_host_runtime::application::NativeRetirement>> {
        Some(Box::new(()))
    }
    fn close(&self) -> BoxFuture<'static, Result<(), String>> {
        // All reads retain their original call's resource group. No independent
        // background scan, process, watcher or mutable catalog is owned here.
        Box::pin(async { Ok(()) })
    }
}

#[cfg(test)]
mod plugin_skills_tests {
    use super::*;
    use maka_event_log::{
        ROOT_MIGRATIONS,
        root::{RootNamespaces, RootOwner, private_directory},
        root_store::RootStore,
    };
    use maka_packages::Package;
    use serde_json::json;
    use tokio_util::sync::CancellationToken;
    use uuid::Uuid;

    #[tokio::test]
    async fn active_plugin_skills_appear_in_snapshot_and_vanish_when_disabled() {
        let dir = tempfile::tempdir().unwrap();
        let root_dir = dir.path().join("root");
        private_directory(&root_dir).unwrap();
        let root = Arc::new(
            RootOwner::create(
                &root_dir,
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .unwrap(),
        );
        let store = Arc::new(
            RootStore::open(root.clone(), ROOT_MIGRATIONS)
                .await
                .unwrap(),
        );

        let pkg = Package::new(BTreeMap::from([
            (
                "maka.extension.json".into(),
                serde_json::to_vec(&json!({
                    "schemaVersion": 1,
                    "id": "community.open-artifacts",
                    "displayName": "Open Artifacts",
                    "description": "Artifacts plugin",
                    "skills": ["skills/open-artifacts"],
                    "application": {
                        "host": {
                            "implementation": { "kind": "native", "implementation": "example.host" },
                            "configuration": { "type": "object" }
                        }
                    }
                }))
                .unwrap(),
            ),
            (
                "skills/open-artifacts/SKILL.md".into(),
                b"---
name: open-artifacts
description: Author interactive artifacts
---
Call CreateArtifact."
                    .to_vec(),
            ),
            (
                "skills/open-artifacts/references/api.md".into(),
                b"CreateArtifact accepts html and title.".to_vec(),
            ),
        ]))
        .unwrap();

        let deployment = Uuid::new_v4();
        let instance_key = Uuid::new_v4();
        let commit_state = |store: &Arc<RootStore>, expected: u64, disabled: bool| {
            let pkg = pkg.clone();
            let store = store.clone();
            async move {
                store
                    .commit_application(
                        deployment,
                        expected,
                        serde_json::from_value(json!({
                            "instances": {
                                "artifacts": {
                                    "key": instance_key,
                                    "package": { "source": "pinned", "package": pkg.application_ref() },
                                    "usePackage": "host",
                                    "disabled": disabled
                                }
                            }
                        }))
                        .unwrap(),
                        vec![],
                        vec![pkg],
                    )
                    .await
                    .unwrap()
            }
        };

        let rev1 = commit_state(&store, 0, false).await;
        assert_eq!(rev1.revision, 1);

        let managed = root.canonical_path().to_owned();
        let preferences = preferences::Store::new(store.clone(), "skills:test:".into());
        let mut library = Library::open(
            Configuration {
                bundled: false,
                home: None,
                sources: vec![],
                project_roots: vec![],
                preferences: true,
                manage: false,
            },
            managed,
            preferences,
        )
        .unwrap();
        library.plugin_packages = Some(PluginSkillStore::new(store.clone(), deployment));

        let issuer = maka_capabilities::call::Issuer::default();
        let scope = issuer
            .issue(
                maka_capabilities::call::Identity::Native,
                CancellationToken::new(),
            )
            .unwrap();

        // 1. Enabled plugin contributes its skill and bundled resources.
        let snap1 = library.snapshot(&scope).await.unwrap();
        let (entry, _, body) = snap1
            .entries
            .iter()
            .find(|(e, _, _)| e.reference == "plugin:community.open-artifacts:open-artifacts")
            .expect("plugin skill must be discovered when plugin is enabled");
        assert_eq!(entry.source, "Open Artifacts");
        assert_eq!(entry.name, "open-artifacts");
        assert!(!entry.bundled);
        assert!(entry.location.is_none());
        assert!(body.contains("Call CreateArtifact."));

        let snap1_rev = snap1.revision.clone();
        let doc = snap1
            .read(Read {
                workspace: None,
                revision: snap1_rev,
                reference: "plugin:community.open-artifacts:open-artifacts".into(),
                offset: 0,
            })
            .unwrap();
        let Document::Page {
            writable,
            preferences_writable,
            ..
        } = doc
        else {
            panic!("expected Document::Page");
        };
        assert!(!writable, "plugin skill must not be editable on disk");
        assert!(preferences_writable);

        let disc1 = library.discover(&scope).await.unwrap();
        let skill = disc1
            .inventory
            .iter()
            .find(|s| s.location.reference == "plugin:community.open-artifacts:open-artifacts")
            .unwrap();
        let (_, page) = skill
            .resources
            .page(
                &skill.location.reference,
                &maka_agent_facts::read::ReadInput {
                    path: "references/api.md".into(),
                    offset: None,
                    limit: None,
                },
            )
            .unwrap();
        assert!(page.content.contains("CreateArtifact accepts html"));

        // 2. Disabling the plugin invalidates the revision cache and removes the skill.
        let rev2 = commit_state(&store, 1, true).await;
        assert_eq!(rev2.revision, 2);
        let snap2 = library.snapshot(&scope).await.unwrap();
        assert!(
            !snap2
                .entries
                .iter()
                .any(|(e, _, _)| e.reference == "plugin:community.open-artifacts:open-artifacts")
        );

        // 3. Re-enabling restores the skill immediately.
        let rev3 = commit_state(&store, 2, false).await;
        assert_eq!(rev3.revision, 3);
        let snap3 = library.snapshot(&scope).await.unwrap();
        assert!(
            snap3
                .entries
                .iter()
                .any(|(e, _, _)| e.reference == "plugin:community.open-artifacts:open-artifacts")
        );
    }
}
