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
        let control = root.control_directory().to_owned();
        let configuration: Configuration =
            serde_json::from_value(configuration).map_err(|_| "skills_configuration_invalid")?;
        let manage = configuration.manage;
        let namespace = maka_host_runtime::storage::instance_prefix(
            &persistence.source().state_domain,
            persistence.source().deployment,
            context.activation().instance(),
        );
        let preferences = preferences::Store::new(persistence.store().clone(), namespace.clone());
        let mut library = tokio::task::spawn_blocking(move || {
            Library::open(configuration, managed, control, preferences)
        })
        .await
        .map_err(|_| "skills_open_failed")??;
        library.plugin_packages = Some(ActivePluginSkills::new(context.active_packages()));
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
type ActivePackageMap =
    BTreeMap<maka_plugin_core::package::PackageRef, Arc<maka_packages::Package>>;

#[derive(Default)]
struct PluginSkillCache {
    by_package:
        BTreeMap<maka_plugin_core::package::PackageRef, Vec<Arc<maka_skills::PreparedPluginSkill>>>,
    last_packages: Option<Arc<ActivePackageMap>>,
    snapshot: Arc<Vec<Arc<maka_skills::PreparedPluginSkill>>>,
}

#[derive(Clone)]
struct ActivePluginSkills {
    active_packages: tokio::sync::watch::Receiver<Arc<ActivePackageMap>>,
    refresh_lock: Arc<tokio::sync::Mutex<()>>,
    cache: Arc<std::sync::Mutex<PluginSkillCache>>,
}

impl ActivePluginSkills {
    fn new(active_packages: tokio::sync::watch::Receiver<Arc<ActivePackageMap>>) -> Self {
        Self {
            active_packages,
            refresh_lock: Arc::new(tokio::sync::Mutex::new(())),
            cache: Arc::new(std::sync::Mutex::new(PluginSkillCache::default())),
        }
    }

    async fn load(
        &self,
        scope: &Scope,
    ) -> Result<Arc<Vec<Arc<maka_skills::PreparedPluginSkill>>>, String> {
        if scope.cancellation.is_cancelled() {
            return Err("skills_cancelled".into());
        }
        let live = Arc::clone(&*self.active_packages.borrow());
        {
            let guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if guard
                .last_packages
                .as_ref()
                .is_some_and(|last| Arc::ptr_eq(last, &live))
            {
                return Ok(Arc::clone(&guard.snapshot));
            }
        }
        let _refresh = self.refresh_lock.lock().await;
        if scope.cancellation.is_cancelled() {
            return Err("skills_cancelled".into());
        }
        let live = Arc::clone(&*self.active_packages.borrow());
        let missing: Vec<(
            maka_plugin_core::package::PackageRef,
            Arc<maka_packages::Package>,
        )> = {
            let guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if guard
                .last_packages
                .as_ref()
                .is_some_and(|last| Arc::ptr_eq(last, &live))
            {
                return Ok(Arc::clone(&guard.snapshot));
            }
            live.iter()
                .filter(|(pkg_ref, _)| !guard.by_package.contains_key(*pkg_ref))
                .map(|(pkg_ref, pkg)| (pkg_ref.clone(), Arc::clone(pkg)))
                .collect()
        };

        let compiled = if missing.is_empty() {
            Vec::new()
        } else {
            let mut ticket = scope
                .resources
                .reserve()
                .map_err(|_| "skills_call_closed".to_owned())?;
            let cancellation = scope.cancellation.clone();
            tokio::task::spawn_blocking(move || {
                ticket.start();
                let outcome = compile_plugin_packages(&missing, &cancellation);
                ticket.complete(Ok(()));
                outcome
            })
            .await
            .map_err(|_| "skills_discovery_unavailable".to_owned())??
        };

        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        for (pkg_ref, skills) in compiled {
            guard.by_package.insert(pkg_ref, skills);
        }
        guard
            .by_package
            .retain(|pkg_ref, _| live.contains_key(pkg_ref));

        // Deterministic ordering and case-insensitive uniqueness of plugin:<package_id>:<skill_id>
        // matching Catalog::load lookup semantics even when two revisions of the same package_id are active.
        let mut seen_refs = BTreeSet::new();
        let mut combined = Vec::new();
        for pkg_ref in live.keys() {
            if let Some(pkg_skills) = guard.by_package.get(pkg_ref) {
                for skill in pkg_skills.iter() {
                    if seen_refs.insert(skill.reference.clone()) {
                        combined.push(Arc::clone(skill));
                    }
                }
            }
        }
        combined.sort_by(|a, b| {
            a.package_id
                .cmp(&b.package_id)
                .then_with(|| a.skill_id.cmp(&b.skill_id))
        });
        let snapshot = Arc::new(combined);
        guard.last_packages = Some(live);
        guard.snapshot = Arc::clone(&snapshot);
        Ok(snapshot)
    }
}

type CompiledPackageSkills = (
    maka_plugin_core::package::PackageRef,
    Vec<Arc<maka_skills::PreparedPluginSkill>>,
);

fn compile_plugin_packages(
    packages: &[(
        maka_plugin_core::package::PackageRef,
        Arc<maka_packages::Package>,
    )],
    cancellation: &tokio_util::sync::CancellationToken,
) -> Result<Vec<CompiledPackageSkills>, String> {
    let mut out = Vec::with_capacity(packages.len());
    for (pkg_ref, package) in packages {
        if cancellation.is_cancelled() {
            return Err("skills_cancelled".into());
        }
        let manifest = package.manifest();
        if manifest.skills.is_empty() {
            out.push((pkg_ref.clone(), Vec::new()));
            continue;
        }
        let package_label = if manifest.display_name.trim().is_empty() {
            manifest.id.clone()
        } else {
            manifest.display_name.clone()
        };
        let mut skills = Vec::with_capacity(manifest.skills.len());
        for dir in &manifest.skills {
            if cancellation.is_cancelled() {
                return Err("skills_cancelled".into());
            }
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
            let compiled =
                maka_skills::PreparedPluginSkill::compile(maka_skills::PluginSkillSource {
                    package_id: manifest.id.clone(),
                    package_label: package_label.clone(),
                    skill_id: skill_id.to_owned(),
                    skill_markdown: skill_markdown.to_vec(),
                    resources,
                })
                .map_err(|_| "skills_discovery_unavailable".to_owned())?;
            skills.push(Arc::new(compiled));
        }
        skills.sort_by(|a, b| a.skill_id.cmp(&b.skill_id));
        out.push((pkg_ref.clone(), skills));
    }
    Ok(out)
}

#[derive(Clone)]
struct Library {
    bundled: bool,
    sources: Vec<CapturedSource>,
    private: PathBuf,
    control: PathBuf,
    home: Option<(PathBuf, maka_fs_tools::directory::Observation)>,
    workspace: Option<maka_agent_api::contract::Workspace>,
    policy: Arc<maka_sandbox::filesystem::Compiled>,
    preferences: preferences::Store,
    preferences_writable: bool,
    managed: Option<Arc<management::Managed>>,
    plugin_packages: Option<ActivePluginSkills>,
}
impl Library {
    fn open(
        configuration: Configuration,
        managed: PathBuf,
        control: PathBuf,
        preferences: preferences::Store,
    ) -> Result<Self, String> {
        if configuration.bundled {
            maka_skills::prepare_bundled().map_err(|_| "skills_bundled_unavailable")?;
        }
        let control = control.canonicalize().unwrap_or(control);
        let mut ids = BTreeSet::new();
        let policy_path = maka_fs_tools::workspace::project::host_path(&managed)
            .map_err(|_| "skills_configuration_invalid")?;
        let control_policy_path = maka_fs_tools::workspace::project::host_path(&control)
            .map_err(|_| "skills_configuration_invalid")?;
        let policy = Arc::new(
            Policy {
                default: Access::Read,
                rules: vec![
                    Rule::subtree(policy_path, Access::Deny),
                    Rule::subtree(control_policy_path, Access::Deny),
                ],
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
        let mut home_identity = None;
        if let Some(home) = configuration.home {
            let (captured_home, mut standard) = sources::home(&home, policy.clone())?;
            home_identity = Some(captured_home);
            standard.append(&mut sources);
            sources = standard;
        }
        Ok(Self {
            private: managed,
            control,
            home: home_identity,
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
            Arc<Vec<Arc<maka_skills::PreparedPluginSkill>>>,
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
            Some(store) => store.load(scope).await?,
            None => Arc::new(Vec::new()),
        };
        let root = self.private.clone();
        let plugin_precedence = sources.len() + usize::from(self.bundled);
        let shared_precedence = plugin_precedence + usize::from(!plugin_skills.is_empty());
        if !plugin_skills.is_empty() {
            snapshot.include_prepared_plugin_skills(&plugin_skills, plugin_precedence);
        }
        let snapshot = tokio::task::spawn_blocking(move || {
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
        let plugin_labels: BTreeMap<&str, &str> = plugin_skills
            .iter()
            .map(|skill| (skill.reference.as_str(), skill.package_label.as_str()))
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
            entries.push((
                entry,
                skill.content_sha256,
                EntryBody::Valid(skill.document),
            ));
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
            entries.push((
                entry,
                skill.content_sha256,
                EntryBody::Invalid(skill.document),
            ));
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
enum EntryBody {
    Valid(Arc<maka_skills::SkillDocument>),
    Invalid(Arc<maka_skills::InvalidDocument>),
}
impl EntryBody {
    fn as_str(&self) -> &str {
        match self {
            Self::Valid(doc) => &doc.body,
            Self::Invalid(doc) => &doc.body,
        }
    }
}
struct Snapshot {
    writable: bool,
    targets: Vec<Target>,
    preferences_writable: bool,
    preference_revision: u64,
    entries: Vec<(Entry, String, EntryBody)>,
    diagnostics: Vec<String>,
    revision: String,
}
pub(crate) fn display_path(path: &std::path::Path) -> PathBuf {
    maka_sandbox::policy_path_from_resolved(path)
        .map(|projected| projected.into_owned())
        .unwrap_or_else(|_| path.to_path_buf())
}

pub(crate) fn path_within(path: &std::path::Path, root: &std::path::Path) -> bool {
    match (
        maka_sandbox::policy_path_from_resolved(path),
        maka_sandbox::policy_path_from_resolved(root),
    ) {
        (Ok(path), Ok(root)) => maka_sandbox::path_within(&path, &root),
        _ => path.starts_with(root),
    }
}

pub(crate) fn join_canonical_relative(
    base: &std::path::Path,
    relative: &std::path::Path,
) -> PathBuf {
    if relative.as_os_str().is_empty() || relative == std::path::Path::new(".") {
        base.to_path_buf()
    } else {
        base.join(relative)
    }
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
    let path = display_path(&location.path).to_string_lossy().into_owned();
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
        let Some((entry, _, body)) = self
            .entries
            .into_iter()
            .find(|(entry, _, _)| entry.reference == input.reference)
        else {
            return Ok(Document::Unavailable);
        };
        let text = body.as_str();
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
        let managed = match &self.managed {
            Some(managed) => Some(managed.execution_basis()?),
            None => None,
        };
        // Source order and metadata come from configuration. Held directories,
        // the private boundary and persistent stores are additional captures.
        serde_json::to_value((
            sources,
            &self.private,
            self.preferences.execution_basis()?,
            managed,
            self.plugin_packages.is_some(),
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
    use maka_host_runtime::application::host::{
        Configuration as HostConfiguration, Host, LifecycleMode, Options,
    };
    use maka_packages::Package;
    use maka_plugin_core::contract::Cardinality;
    use serde_json::json;
    use tokio::sync::oneshot;
    use tokio_util::sync::CancellationToken;
    use uuid::Uuid;

    fn skill_pkg(
        id: &str,
        display_name: &str,
        impl_name: &str,
        skill_dir: &str,
        skill_md: &str,
        extra_ref: Option<(&str, &[u8])>,
    ) -> Package {
        let mut files = BTreeMap::from([
            (
                "maka.extension.json".into(),
                serde_json::to_vec(&json!({
                    "schemaVersion": 1,
                    "id": id,
                    "displayName": display_name,
                    "description": display_name,
                    "skills": [skill_dir],
                    "application": {
                        "host": {
                            "implementation": { "kind": "native", "implementation": impl_name },
                            "configuration": { "type": "object" }
                        }
                    }
                }))
                .unwrap(),
            ),
            (
                format!("{skill_dir}/SKILL.md"),
                skill_md.as_bytes().to_vec(),
            ),
        ]);
        if let Some((path, bytes)) = extra_ref {
            files.insert(format!("{skill_dir}/{path}"), bytes.to_vec());
        }
        Package::new(files).unwrap()
    }

    #[tokio::test]
    async fn live_host_active_plugin_skills_enforce_activation_precedence_dedup_and_readonly() {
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

        let skills_pkg = Package::new(BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "id": "maka.skills",
                "displayName": "Skills",
                "application": {
                    "host": {
                        "implementation": { "kind": "native", "implementation": IMPLEMENTATION },
                        "configuration": { "type": "object" },
                        "exports": {
                            EXPORT: { "contract": contract(), "availability": "required" }
                        }
                    }
                }
            }))
            .unwrap(),
        )]))
        .unwrap();

        let consumer_pkg = Package::new(BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "id": "test.skills.consumer",
                "displayName": "Consumer",
                "application": {
                    "host": {
                        "implementation": { "kind": "native", "implementation": "test.skills.consumer" },
                        "configuration": { "type": "object" },
                        "imports": {
                            "skills": {
                                "contract": contract(),
                                "cardinality": Cardinality::One
                            }
                        }
                    }
                }
            }))
            .unwrap(),
        )]))
        .unwrap();

        // 1. Healthy active plugin (also tests bundled precedence via a second skill matching a built-in name,
        //    plus shared leaf skill_id "guide" with pkg_other_guide).
        let mut long_api_doc = String::from("CreateArtifact accepts html and title.\n");
        for i in 0..400 {
            long_api_doc.push_str(&format!(
                "row-{i:03}: detailed artifact schema reference line padding for multi-page read coverage.\n"
            ));
        }
        long_api_doc.push_str("FINAL_PAGINATION_MARKER\n");
        let healthy_pkg = skill_pkg(
            "community.open-artifacts",
            "Open Artifacts",
            "test.healthy",
            "skills/open-artifacts",
            "---\nname: open-artifacts\ndescription: Author interactive artifacts\n---\nCall CreateArtifact.",
            Some(("references/api.md", long_api_doc.as_bytes())),
        );
        // 2. Plugin whose host activation FAILS: its skill must NEVER become visible.
        let failed_pkg = skill_pkg(
            "community.broken-host",
            "Broken Host",
            "test.broken",
            "skills/broken-skill",
            "---\nname: broken-skill\ndescription: Must never appear\n---\nBroken.",
            None,
        );
        // 3. Disabled plugin: must not appear.
        let disabled_pkg = skill_pkg(
            "community.disabled-plugin",
            "Disabled Plugin",
            "test.healthy",
            "skills/disabled-skill",
            "---\nname: disabled-skill\ndescription: Disabled\n---\nDisabled.",
            None,
        );
        // 4. Two different active revisions of the same package_id: reference must remain strictly unique.
        let dup_rev1 = skill_pkg(
            "community.multi-rev",
            "Multi Rev",
            "test.healthy",
            "skills/dup-skill",
            "---\nname: dup-skill\ndescription: Rev 1\n---\nBody rev 1.",
            None,
        );
        let dup_rev2 = skill_pkg(
            "community.multi-rev",
            "Multi Rev",
            "test.healthy",
            "skills/Dup-Skill",
            "---\nname: dup-skill-upper\ndescription: Rev 2\n---\nBody rev 2.",
            None,
        );
        // 5. Child plugin under a disabled parent composition: cascade-disabled, must not appear.
        let child_pkg = skill_pkg(
            "community.nested-child",
            "Nested Child",
            "test.healthy",
            "skills/nested-skill",
            "---\nname: nested-skill\ndescription: Nested\n---\nNested.",
            None,
        );
        let parent_comp_pkg = Package::new(BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "id": "community.parent-comp",
                "displayName": "Parent Comp",
                "application": {
                    "composition": {
                        "children": {
                            "child": {
                                "key": Uuid::new_v4(),
                                "package": { "source": "pinned", "package": child_pkg.application_ref() },
                                "usePackage": "host"
                            }
                        }
                    }
                }
            }))
            .unwrap(),
        )]))
        .unwrap();
        // 6. Plugin declaring a skill colliding with a built-in bundled skill name ("maka-theme")
        //    plus a second plugin sharing leaf skill_id "guide" with healthy_guide.
        let shadow_pkg = skill_pkg(
            "community.shadow-builtin",
            "Shadow Attempt",
            "test.healthy",
            "skills/maka-theme",
            "---\nname: maka-theme\ndescription: Should be shadowed by built-in\n---\nCommunity theme.",
            None,
        );
        let guide_a = skill_pkg(
            "community.guide-a",
            "Guide A",
            "test.healthy",
            "skills/guide",
            "---\nname: alpha-guide\ndescription: Alpha guide\n---\nAlpha instructions.",
            None,
        );
        let guide_b = skill_pkg(
            "community.guide-b",
            "Guide B",
            "test.healthy",
            "skills/guide",
            "---\nname: beta-guide\ndescription: Beta guide\n---\nBeta instructions.",
            None,
        );

        let mut native = NativeRegistry::default();
        provide(&mut native).unwrap();
        native
            .insert(
                "test.healthy".into(),
                Arc::new(|_, _| {
                    Box::pin(async {
                        NativeActivation {
                            exports: Ok(BTreeMap::new()),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();
        native
            .insert(
                "test.broken".into(),
                Arc::new(|_, _| {
                    Box::pin(async {
                        NativeActivation {
                            exports: Err("simulated activation failure".into()),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();

        let (tx, rx) = oneshot::channel::<maka_host_runtime::application::NativeServices>();
        let tx = Arc::new(tokio::sync::Mutex::new(Some(tx)));
        native
            .insert(
                "test.skills.consumer".into(),
                Arc::new(move |ctx, _| {
                    let tx = tx.clone();
                    Box::pin(async move {
                        if let Some(sender) = tx.lock().await.take() {
                            let _ = sender.send(ctx.services());
                        }
                        NativeActivation {
                            exports: Ok(BTreeMap::new()),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .unwrap();

        let deployment = Uuid::new_v4();
        let skills_key = Uuid::new_v4();
        let consumer_key = Uuid::new_v4();
        let healthy_key = Uuid::new_v4();
        let all_pkgs = vec![
            skills_pkg.clone(),
            consumer_pkg.clone(),
            healthy_pkg.clone(),
            failed_pkg.clone(),
            disabled_pkg.clone(),
            dup_rev1.clone(),
            dup_rev2.clone(),
            child_pkg.clone(),
            parent_comp_pkg.clone(),
            shadow_pkg.clone(),
            guide_a.clone(),
            guide_b.clone(),
        ];

        let source = store
            .commit_application(
                deployment,
                0,
                serde_json::from_value(json!({
                    "instances": {
                        "skills": {
                            "key": skills_key,
                            "package": { "source": "pinned", "package": skills_pkg.application_ref() },
                            "usePackage": "host",
                            "configuration": {
                                "values": {
                                    "bundled": true,
                                    "sources": [],
                                    "preferences": true,
                                    "manage": true
                                }
                            }
                        },
                        "consumer": {
                            "key": consumer_key,
                            "package": { "source": "pinned", "package": consumer_pkg.application_ref() },
                            "usePackage": "host",
                            "bindings": {
                                "skills": [{ "kind": "instance", "path": ["skills"], "export": EXPORT }]
                            }
                        },
                        "healthy": {
                            "key": healthy_key,
                            "package": { "source": "pinned", "package": healthy_pkg.application_ref() },
                            "usePackage": "host"
                        },
                        "broken": {
                            "key": Uuid::new_v4(),
                            "package": { "source": "pinned", "package": failed_pkg.application_ref() },
                            "usePackage": "host"
                        },
                        "disabled": {
                            "key": Uuid::new_v4(),
                            "package": { "source": "pinned", "package": disabled_pkg.application_ref() },
                            "usePackage": "host",
                            "disabled": true
                        },
                        "dup1": {
                            "key": Uuid::new_v4(),
                            "package": { "source": "pinned", "package": dup_rev1.application_ref() },
                            "usePackage": "host"
                        },
                        "dup2": {
                            "key": Uuid::new_v4(),
                            "package": { "source": "pinned", "package": dup_rev2.application_ref() },
                            "usePackage": "host"
                        },
                        "parent_disabled": {
                            "key": Uuid::new_v4(),
                            "package": { "source": "pinned", "package": parent_comp_pkg.application_ref() },
                            "usePackage": "composition",
                            "disabled": true
                        },
                        "shadow": {
                            "key": Uuid::new_v4(),
                            "package": { "source": "pinned", "package": shadow_pkg.application_ref() },
                            "usePackage": "host"
                        },
                        "guide_a": {
                            "key": Uuid::new_v4(),
                            "package": { "source": "pinned", "package": guide_a.application_ref() },
                            "usePackage": "host"
                        },
                        "guide_b": {
                            "key": Uuid::new_v4(),
                            "package": { "source": "pinned", "package": guide_b.application_ref() },
                            "usePackage": "host"
                        }
                    }
                }))
                .unwrap(),
                vec![],
                all_pkgs,
            )
            .await
            .unwrap();

        let host_cfg = HostConfiguration::PublicHost {
            endpoints: serde_json::from_value(json!({
                "skills": {
                    "consumer": [consumer_key],
                    "import": "skills",
                    "grant": { "methods": ["list"], "recovery": false }
                }
            }))
            .unwrap(),
            product_methods: Default::default(),
        };
        store
            .select_committed_application_launch(source, serde_json::to_value(&host_cfg).unwrap())
            .await
            .unwrap();

        let host = Host::open_with_options(
            store.clone(),
            deployment,
            native,
            None,
            host_cfg,
            Options {
                lifecycle_mode: LifecycleMode::Ephemeral,
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let services = rx.await.unwrap();
        let call_skills = |method: &str, input: Value| {
            let services = services.clone();
            let method = method.to_owned();
            async move {
                let req = services
                    .request(
                        maka_capabilities::call::Identity::Native,
                        CancellationToken::new(),
                    )
                    .unwrap();
                let res = req
                    .call("skills", 0, method, input, Default::default())
                    .unwrap()
                    .await;
                let _ = req.finish().await;
                res
            }
        };
        let mutate_skills = |method: &str, input: Value| {
            let services = services.clone();
            let method = method.to_owned();
            async move {
                let req = services
                    .request(
                        maka_capabilities::call::Identity::Native,
                        CancellationToken::new(),
                    )
                    .unwrap();
                let observer = req
                    .begin_mutation(
                        "skills",
                        0,
                        method,
                        input,
                        Uuid::new_v4(),
                        Value::Null,
                        maka_capabilities::call::Attachments::default(),
                    )
                    .unwrap();
                let mutation = observer.await.unwrap();
                let completion = mutation.completion().await;
                let _ = req.finish().await;
                match completion.reply.receipt {
                    maka_plugin_core::operation::Receipt::Recorded {
                        outcome:
                            maka_plugin_core::operation::OperationOutcome::Returned {
                                result:
                                    maka_plugin_core::operation::OperationResult::Success { value },
                            },
                        ..
                    } => Ok(value),
                    maka_plugin_core::operation::Receipt::Recorded {
                        outcome:
                            maka_plugin_core::operation::OperationOutcome::Returned {
                                result:
                                    maka_plugin_core::operation::OperationResult::Failure { diagnostic },
                            },
                        ..
                    } => Err(diagnostic),
                    other => Err(format!("unexpected receipt: {other:?}")),
                }
            }
        };

        let (entries, preference_revision) =
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    let page: Page = serde_json::from_value(
                        call_skills(
                            "list",
                            serde_json::to_value(&List {
                                workspace: None,
                                query: String::new(),
                                cursor: None,
                            })
                            .unwrap(),
                        )
                        .await
                        .unwrap(),
                    )
                    .unwrap();
                    if let Page::Page {
                        entries,
                        preference_revision,
                        ..
                    } = page
                    {
                        let have_all_healthy = [
                            "plugin:community.open-artifacts:open-artifacts",
                            "plugin:community.multi-rev:dup-skill",
                            "plugin:community.shadow-builtin:maka-theme",
                            "plugin:community.guide-a:guide",
                            "plugin:community.guide-b:guide",
                        ]
                        .iter()
                        .all(|r| entries.iter().any(|e| e.reference.eq_ignore_ascii_case(r)));
                        if have_all_healthy {
                            return (entries, preference_revision);
                        }
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("all healthy plugin skills must become active");

        // 1. List page reflects ONLY Phase::Active packages with strictly unique refs.
        let refs: Vec<&str> = entries.iter().map(|e| e.reference.as_str()).collect();
        assert!(
            !refs.contains(&"plugin:community.broken-host:broken-skill"),
            "failed-activation plugin must never be visible"
        );
        assert!(
            !refs.contains(&"plugin:community.disabled-plugin:disabled-skill"),
            "disabled plugin must not be visible"
        );
        assert!(
            !refs.contains(&"plugin:community.nested-child:nested-skill"),
            "child under disabled parent must not be visible"
        );
        assert_eq!(
            refs.iter()
                .filter(|r| r.eq_ignore_ascii_case("plugin:community.multi-rev:dup-skill"))
                .count(),
            1,
            "multi-revision package_id must produce a single case-insensitive unique reference"
        );

        let open_entry = entries
            .iter()
            .find(|e| e.reference == "plugin:community.open-artifacts:open-artifacts")
            .unwrap();
        assert_eq!(open_entry.source, "Open Artifacts");
        assert!(!open_entry.bundled);
        assert!(open_entry.location.is_none());

        // Built-in maka-theme shadows community plugin skill with the same name.
        let shadowed = entries
            .iter()
            .find(|e| e.reference == "plugin:community.shadow-builtin:maka-theme")
            .expect("community shadow-attempt entry must exist in list");
        assert!(
            shadowed
                .shadowed_by
                .as_deref()
                .is_some_and(|r| r.starts_with("bundled:")),
            "built-in bundled skill must shadow same-name plugin skill: {:?}",
            shadowed.shadowed_by
        );

        // 2. Model search + load + resource pagination work end-to-end.
        let search_val = call_skills(
            "search",
            serde_json::to_value(&SkillToolRequest {
                workspace: None,
                tools: vec![],
                input: ModelSearch {
                    query: "interactive artifacts".into(),
                    limit: Some(5),
                },
            })
            .unwrap(),
        )
        .await
        .unwrap();
        assert!(
            search_val
                .to_string()
                .contains("plugin:community.open-artifacts:open-artifacts")
        );
        let search_rev = search_val["revision"].as_str().unwrap().to_owned();

        let load_val = call_skills(
            "load",
            serde_json::to_value(&SkillToolRequest {
                workspace: None,
                tools: vec![],
                input: ModelLoad {
                    name: "plugin:community.open-artifacts:open-artifacts".into(),
                    revision: search_rev.clone(),
                    resource: None,
                    instruction_offset: None,
                },
            })
            .unwrap(),
        )
        .await
        .unwrap();
        assert!(load_val.to_string().contains("Call CreateArtifact."));

        let res_page1 = call_skills(
            "load",
            serde_json::to_value(&SkillToolRequest {
                workspace: None,
                tools: vec![],
                input: ModelLoad {
                    name: "plugin:community.open-artifacts:open-artifacts".into(),
                    revision: search_rev.clone(),
                    resource: Some(maka_agent_facts::read::ReadInput {
                        path: "references/api.md".into(),
                        offset: None,
                        limit: None,
                    }),
                    instruction_offset: None,
                },
            })
            .unwrap(),
        )
        .await
        .unwrap();
        assert!(
            res_page1
                .to_string()
                .contains("CreateArtifact accepts html")
        );
        let mut cursor = res_page1["next"].clone();
        assert!(
            !cursor.is_null(),
            "large plugin resource must paginate with a non-null next cursor"
        );
        let mut saw_final_marker = false;
        let mut extra_pages = 0;
        while !cursor.is_null() {
            extra_pages += 1;
            let page = call_skills(
                "load",
                serde_json::to_value(&SkillToolRequest {
                    workspace: None,
                    tools: vec![],
                    input: serde_json::from_value::<ModelLoad>(cursor).unwrap(),
                })
                .unwrap(),
            )
            .await
            .unwrap();
            if page["content"]
                .as_str()
                .is_some_and(|c| c.contains("FINAL_PAGINATION_MARKER"))
            {
                saw_final_marker = true;
            }
            cursor = page["next"].clone();
            assert!(extra_pages < 20, "pagination loop did not terminate");
        }
        assert!(
            extra_pages >= 1 && saw_final_marker,
            "following next cursors must reach the final page"
        );

        let gen_ui = call_skills(
            "load",
            serde_json::to_value(&SkillToolRequest {
                workspace: None,
                tools: vec![],
                input: ModelLoad {
                    name: "bundled:maka-generative-ui".into(),
                    revision: search_rev.clone(),
                    resource: None,
                    instruction_offset: None,
                },
            })
            .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(gen_ui["kind"], json!("loaded"), "{gen_ui}");
        assert!(
            gen_ui["next"].is_null(),
            "maka-generative-ui SKILL.md must fit in one Skill load call: {gen_ui}"
        );
        let gen_instructions = gen_ui["instructions"].as_str().unwrap();
        assert!(gen_instructions.contains("```spec"));
        assert!(gen_instructions.contains("CLIENT-ONLY BOUNDARY"));
        for (path, marker) in [
            ("references/layout-and-data.md", "**Card**"),
            ("references/charts-and-overlays.md", "**LineChart**"),
            ("references/forms-and-actions.md", "**Button**"),
            ("references/engineering-primitives.md", "FlowDiagram"),
        ] {
            assert!(gen_instructions.contains(path));
            let res = call_skills(
                "load",
                serde_json::to_value(&SkillToolRequest {
                    workspace: None,
                    tools: vec![],
                    input: ModelLoad {
                        name: "bundled:maka-generative-ui".into(),
                        revision: search_rev.clone(),
                        resource: Some(maka_agent_facts::read::ReadInput {
                            path: path.into(),
                            offset: None,
                            limit: None,
                        }),
                        instruction_offset: None,
                    },
                })
                .unwrap(),
            )
            .await
            .unwrap();
            assert_eq!(res["kind"], json!("resource"), "{res}");
            assert!(
                res["next"].is_null(),
                "maka-generative-ui {path} must fit in one Skill resource call: {res}"
            );
            assert!(res["content"].as_str().unwrap().contains(marker));
        }

        let authoring = call_skills(
            "load",
            serde_json::to_value(&SkillToolRequest {
                workspace: None,
                tools: vec![],
                input: ModelLoad {
                    name: "bundled:maka-plugin-authoring".into(),
                    revision: search_rev.clone(),
                    resource: None,
                    instruction_offset: None,
                },
            })
            .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(authoring["kind"], json!("loaded"), "{authoring}");
        assert!(
            authoring["next"].is_null(),
            "maka-plugin-authoring SKILL.md must fit in one Skill load call: {authoring}"
        );
        let authoring_instructions = authoring["instructions"].as_str().unwrap();
        assert!(authoring_instructions.contains("openStage"));
        assert!(authoring_instructions.contains("ToolProvider"));

        let dead_apis = [
            "openPanel",
            "handlePanels",
            r#""kind": "panel""#,
            "kind: 'panel'",
            "NativeGrant",
            "native-origin evidence",
            "Node.js 26",
        ];
        for forbidden in dead_apis {
            assert!(
                !authoring_instructions.contains(forbidden),
                "maka-plugin-authoring SKILL.md must not contain dead API {forbidden:?}"
            );
        }

        for path in [
            "references/api-map.md",
            "references/models-and-execution.md",
            "references/native-rust.md",
            "references/product-sources.md",
            "references/quickstart.md",
            "references/runtime-ui.md",
            "references/state-and-authority.md",
            "references/testing-and-shipping.md",
            "references/tools-and-input.md",
            "references/ui-plugins.md",
        ] {
            assert!(authoring_instructions.contains(path), "missing link {path}");
            let mut full = String::new();
            let mut next_input = Some(maka_agent_facts::read::ReadInput {
                path: path.into(),
                offset: None,
                limit: None,
            });
            let mut pages = 0usize;
            while let Some(resource) = next_input.take() {
                pages += 1;
                let res = call_skills(
                    "load",
                    serde_json::to_value(&SkillToolRequest {
                        workspace: None,
                        tools: vec![],
                        input: ModelLoad {
                            name: "bundled:maka-plugin-authoring".into(),
                            revision: search_rev.clone(),
                            resource: Some(resource),
                            instruction_offset: None,
                        },
                    })
                    .unwrap(),
                )
                .await
                .unwrap();
                assert_eq!(res["kind"], json!("resource"), "{path}: {res}");
                full.push_str(res["content"].as_str().unwrap());
                if !res["next"].is_null() {
                    let next_model: ModelLoad =
                        serde_json::from_value(res["next"].clone()).unwrap();
                    next_input = next_model.resource;
                }
                assert!(pages < 20, "pagination loop did not terminate for {path}");
            }
            for forbidden in dead_apis {
                assert!(
                    !full.contains(forbidden),
                    "maka-plugin-authoring {path} must not contain dead API {forbidden:?}"
                );
            }
        }

        let stage_sdk = call_skills(
            "load",
            serde_json::to_value(&SkillToolRequest {
                workspace: None,
                tools: vec![],
                input: ModelLoad {
                    name: "bundled:maka-plugin-authoring".into(),
                    revision: search_rev.clone(),
                    resource: Some(maka_agent_facts::read::ReadInput {
                        path: "references/sdk/stage.ts".into(),
                        offset: None,
                        limit: None,
                    }),
                    instruction_offset: None,
                },
            })
            .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(stage_sdk["kind"], json!("resource"), "{stage_sdk}");
        assert!(
            stage_sdk["content"]
                .as_str()
                .unwrap()
                .contains("export interface StageViewProps")
        );

        let source_index = call_skills(
            "load",
            serde_json::to_value(&SkillToolRequest {
                workspace: None,
                tools: vec![],
                input: ModelLoad {
                    name: "bundled:maka-plugin-authoring".into(),
                    revision: search_rev.clone(),
                    resource: Some(maka_agent_facts::read::ReadInput {
                        path: "references/source-index.md".into(),
                        offset: None,
                        limit: None,
                    }),
                    instruction_offset: None,
                },
            })
            .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(source_index["kind"], json!("resource"), "{source_index}");
        let source_index_text = source_index["content"].as_str().unwrap();
        assert!(source_index_text.contains("plugins/application/stage-browser/package.ts"));
        assert!(!source_index_text.contains("noteTasks.ts"));

        // 2a-bis. Bundled maka-design skill loads in one call and exposes its build-time decision index.
        let design = call_skills(
            "load",
            serde_json::to_value(&SkillToolRequest {
                workspace: None,
                tools: vec![],
                input: ModelLoad {
                    name: "bundled:maka-design".into(),
                    revision: search_rev.clone(),
                    resource: None,
                    instruction_offset: None,
                },
            })
            .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(design["kind"], json!("loaded"), "{design}");
        assert!(
            design["next"].is_null(),
            "maka-design SKILL.md must fit in one Skill load call: {design}"
        );
        let design_instructions = design["instructions"].as_str().unwrap();
        for expected_ref in [
            "references/index.md",
            "references/foundations-and-recipes.md",
            "references/components-and-runtime.md",
            "references/task-patterns.md",
            "references/anti-patterns-and-verification.md",
        ] {
            assert!(
                design_instructions.contains(expected_ref),
                "maka-design SKILL.md missing reference link {expected_ref}"
            );
            let loaded_ref = call_skills(
                "load",
                serde_json::to_value(&SkillToolRequest {
                    workspace: None,
                    tools: vec![],
                    input: ModelLoad {
                        name: "bundled:maka-design".into(),
                        revision: search_rev.clone(),
                        resource: Some(maka_agent_facts::read::ReadInput {
                            path: expected_ref.into(),
                            offset: None,
                            limit: None,
                        }),
                        instruction_offset: None,
                    },
                })
                .unwrap(),
            )
            .await
            .unwrap();
            assert_eq!(loaded_ref["kind"], json!("resource"), "{loaded_ref}");
            assert!(
                !loaded_ref["content"].as_str().unwrap_or("").is_empty(),
                "empty maka-design resource {expected_ref}"
            );
        }

        // 2b. Selecting /skill:plugin:community.guide-b:guide executes guide-b (not guide-a)
        //     even though both plugins share leaf skill_id "guide" and trailing ':' is punctuation.
        let prep_val = call_skills(
            "prepare",
            serde_json::to_value(&SkillToolRequest {
                workspace: None,
                tools: vec![],
                input: Prepare {
                    language: maka_agent_facts::language::Language::EN,
                    message: "Follow /skill:plugin:community.guide-b:guide: strictly".into(),
                    load_tool: None,
                    search_tool: None,
                    include_available_skills: false,
                },
            })
            .unwrap(),
        )
        .await
        .unwrap();
        let prep_text = prep_val["text"].as_str().expect("ready preparation text");
        assert!(prep_text.contains("Beta instructions."), "{prep_val}");
        assert!(!prep_text.contains("Alpha instructions."), "{prep_val}");
        assert_eq!(
            prep_val["record"]["invocation"]["receipts"][0]["ref"],
            json!("plugin:community.guide-b:guide")
        );

        // 3. Delete mutation on plugin: ref is explicitly rejected as read-only even with manage=true.
        let del_res = mutate_skills(
            "delete",
            serde_json::to_value(&ManageSkill {
                workspace: None,
                reference: "plugin:community.open-artifacts:open-artifacts".into(),
            })
            .unwrap(),
        )
        .await
        .expect("delete RPC should return structured ChangeResult::Rejected");
        let del_change: ChangeResult = serde_json::from_value(del_res.clone()).unwrap();
        assert!(
            matches!(del_change, ChangeResult::Rejected { .. }),
            "plugin skill delete must return ChangeResult::Rejected when manage=true: {del_res}"
        );

        // 4. User preference toggle (disable + pin) works on plugin: ref.
        let pref_res: PreferenceResult = serde_json::from_value(
            mutate_skills(
                "setPreference",
                serde_json::to_value(&SetPreference {
                    reference: "plugin:community.open-artifacts:open-artifacts".into(),
                    revision: preference_revision,
                    preference: maka_skills::Preference {
                        enabled: false,
                        pinned: true,
                    },
                })
                .unwrap(),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert!(matches!(pref_res, PreferenceResult::Applied { .. }));
        let page_after: Page = serde_json::from_value(
            call_skills(
                "list",
                serde_json::to_value(&List {
                    workspace: None,
                    query: String::new(),
                    cursor: None,
                })
                .unwrap(),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        let Page::Page { entries: after, .. } = page_after else {
            panic!("expected Page::Page");
        };
        let toggled = after
            .iter()
            .find(|e| e.reference == "plugin:community.open-artifacts:open-artifacts")
            .unwrap();
        assert!(!toggled.preference.enabled);
        assert!(toggled.preference.pinned);

        drop(host);
    }
}
