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

use maka_agent_api::role::{
    RoleAvailability, RoleBackend, RoleDelete, RoleDetail, RoleLocation, RolePermissions, RoleRead,
    RoleResult, RoleSave, RoleSlug, RoleWorkspace, RolesRead, RolesView,
};
use maka_agent_facts::{
    configuration::{
        CatalogMutationResult, ConnectionCatalogEntry, ConnectionCatalogEntryDraft,
        ConnectionVersionBasis, CreateCatalogConnectionInput, RemoveCatalogConnectionInput,
        policy::{MessagePredictionSettings, RuntimePolicy, RuntimePolicyMutationResult},
        validation::{normalize_draft, revision},
    },
    execution::ThinkingLevel,
    language::LanguagePreference,
};
use maka_config::ConfigurationStore;
use maka_event_log::{root::RootOwner, root_store::RootStore};
use maka_host_runtime::{
    HostError,
    application::host::{Client, Host},
};
use maka_plugin_core::operation::{OperationCleanup, OperationOutcome, OperationResult, Receipt};
use maka_providers::catalog::{Catalog, Snapshot};
use maka_remote_transport::maka_server::{
    MakaServerClient, SharedConfig, SharedConfigSnapshot, SharedConnection, SharedSettings,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{self, Write},
    path::Path,
    sync::Arc,
    time::Duration,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::super::mirror_sync::query;

const INTERVAL: Duration = Duration::from_secs(5);

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AdoptionState {
    server_url: String,
    adopted: Option<SharedConfigSnapshot>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_failure: Option<AdoptionFailure>,
}

#[derive(PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AdoptionFailure {
    target_revision: u64,
    reason: String,
}

/// Reset persisted `shared-config.json` when switching to a different server or built-in
/// state_dir so stale shared skills from the previous instance cannot remain discoverable on disk.
/// Propagates persistence errors to the caller so switching fails closed rather than silently
/// keeping stale shared skills.
pub(super) async fn reset_if_different_server(
    root: &Arc<RootOwner>,
    state_key: &str,
) -> Result<(), HostError> {
    let path = root.canonical_path().join(maka_skills::SHARED_CONFIG_STATE);
    match read::<AdoptionState>(&path).await? {
        Some(existing) if existing.server_url != state_key => {
            let fresh = AdoptionState {
                server_url: state_key.to_owned(),
                adopted: None,
                last_failure: None,
            };
            write(root, &path, &fresh).await
        }
        _ => Ok(()),
    }
}

/// Remove persisted Server-owned shared-config adoption state when leaving a Maka Server so
/// previously adopted shared skills are no longer discovered on disk.
pub(super) async fn clear_adopted(root: &Arc<RootOwner>) -> Result<(), HostError> {
    let owner = root.clone();
    tokio::task::spawn_blocking(move || -> io::Result<()> {
        owner.validate_current()?;
        let dir = owner.canonical_path();
        match std::fs::remove_file(dir.join(maka_skills::SHARED_CONFIG_STATE)) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        }
        #[cfg(unix)]
        std::fs::File::open(dir)?.sync_all()?;
        Ok(())
    })
    .await??;
    Ok(())
}

pub(super) async fn run(
    host: &Arc<Host>,
    root_store: &RootStore,
    socket: &Path,
    provider_catalog: &Catalog,
    client: &MakaServerClient,
    membership: &crate::server::Membership,
    stop: &CancellationToken,
) {
    let fallback_key = client.server_url();
    let state_key = membership
        .config_sync_key
        .as_deref()
        .unwrap_or(fallback_key.as_str());
    let token = membership.host_token.as_str();
    let root = host.root_owner();
    let path = root.canonical_path().join(maka_skills::SHARED_CONFIG_STATE);
    let mut state = loop {
        match read::<AdoptionState>(&path).await {
            Ok(Some(existing))
                if existing.server_url == state_key
                    || (membership.config_sync_key.is_none()
                        && membership
                            .server_urls
                            .iter()
                            .any(|url| url == &existing.server_url)) =>
            {
                break existing;
            }
            Ok(previous) => {
                let fresh = AdoptionState {
                    server_url: state_key.to_owned(),
                    adopted: None,
                    last_failure: None,
                };
                if previous.is_some()
                    && let Err(error) = write(root, &path, &fresh).await
                {
                    log::warn!(
                        "Could not reset local shared configuration state for new server (will retry): {error}"
                    );
                    if stop
                        .run_until_cancelled(tokio::time::sleep(INTERVAL))
                        .await
                        .is_none()
                    {
                        return;
                    }
                    continue;
                }
                break fresh;
            }
            Err(error) => {
                log::warn!("Could not read local shared configuration state: {error}");
                return;
            }
        }
    };

    let mut delay = INTERVAL;
    loop {
        let revision = state.adopted.as_ref().map(|snapshot| snapshot.revision);
        let Some(result) = stop
            .run_until_cancelled(client.latest_config(token, revision))
            .await
        else {
            return;
        };
        delay = match result {
            Ok(Some(snapshot)) => {
                let target_revision = snapshot.revision;
                let next = AdoptionState {
                    server_url: state.server_url.clone(),
                    adopted: Some(snapshot),
                    last_failure: None,
                };
                let result = adopt(host, root_store, socket, provider_catalog, &path, &next)
                    .await
                    .map(|()| state = next);
                match result {
                    Ok(()) => INTERVAL,
                    Err(error) => {
                        log::warn!(
                            "Maka Server shared configuration adoption failed for revision {target_revision} (adopted {revision:?}): {error}"
                        );
                        let failure = AdoptionFailure {
                            target_revision,
                            reason: error.to_string(),
                        };
                        if state.last_failure.as_ref() != Some(&failure) {
                            state.last_failure = Some(failure);
                            if let Err(error) = write(root, &path, &state).await {
                                log::warn!(
                                    "Could not record shared configuration adoption status: {error}"
                                );
                                state.last_failure = None;
                            }
                        }
                        (delay * 2).min(Duration::from_secs(30))
                    }
                }
            }
            Ok(None) => INTERVAL,
            Err(error) => {
                log::warn!("Could not fetch Maka Server shared configuration: {error}");
                (delay * 2).min(Duration::from_secs(30))
            }
        };
        tokio::select! {
            () = stop.cancelled() => return,
            () = tokio::time::sleep(delay) => {}
        }
    }
}

async fn write(
    owner: &Arc<RootOwner>,
    path: &Path,
    state: &AdoptionState,
) -> Result<(), HostError> {
    let owner = owner.clone();
    let path = path.to_owned();
    let data = serde_json::to_vec(state)?;
    tokio::task::spawn_blocking(move || -> Result<(), HostError> {
        owner.validate_current()?;
        let dir = owner.canonical_path();
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(&data)?;
        file.as_file().sync_all()?;
        file.persist(path)?;
        // Readers can observe the revision as soon as the rename succeeds.
        #[cfg(unix)]
        if let Err(error) = std::fs::File::open(dir).and_then(|dir| dir.sync_all()) {
            log::warn!("Could not sync shared configuration directory after publishing: {error}");
        }
        Ok(())
    })
    .await?
}

async fn read<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, HostError> {
    match tokio::fs::read(path).await {
        Ok(data) => Ok(Some(serde_json::from_slice(&data)?)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

async fn adopt(
    host: &Arc<Host>,
    root_store: &RootStore,
    socket: &Path,
    provider_catalog: &Catalog,
    path: &Path,
    next: &AdoptionState,
) -> Result<(), HostError> {
    let config = &next.adopted.as_ref().expect("revision to adopt").config;
    let preferences = Preferences::try_from(&config.settings)
        .map_err(|error| format!("invalid shared Settings: {error}"))?;
    for skill in &config.skills {
        maka_skills::validate_shared_skill(&skill.name, &skill.markdown)?;
    }
    let root = host.root_owner();
    let store = ConfigurationStore::for_root(root.clone()).await?;
    let mut client = None;
    let mut undo = CatalogUndo::default();
    let result = async {
        let current = store.runtime_policy().await?;
        let mut policy = current.policy.clone();
        preferences.apply(&mut policy);
        let policy_changed = policy != current.policy;
        if policy_changed {
            revision(current.revision + 2, false)?;
        }
        if !config.connection_templates.is_empty()
            || !config.model_aliases.is_empty()
            || !config.presets.is_empty()
        {
            let client = client.insert(Client::connect_internal(socket, host.epoch()).await?);
            adopt_catalog(&store, client, provider_catalog, config, &mut undo).await?;
        }
        let policy_revision = if policy_changed {
            Some(committed(
                store
                    .replace_runtime_policy(current.revision, policy)
                    .await?,
            )?)
        } else {
            None
        };
        if let Err(error) = write(root, path, next).await {
            if let Some(revision) = policy_revision {
                let restored = store
                    .replace_runtime_policy(revision, current.policy)
                    .await
                    .map_err(HostError::from)
                    .and_then(committed);
                if let Err(rollback) = restored {
                    return Err(format!("{error}; Settings rollback failed: {rollback}").into());
                }
            }
            return Err(error);
        }
        Ok(())
    }
    .await;
    let result = if let Some(client) = &mut client {
        let result = match result {
            Err(error) => Err(undo.rollback(root_store, client, error).await),
            Ok(()) => Ok(()),
        };
        if let Err(error) = client.close().await {
            log::warn!("Could not close shared configuration Host client: {error}");
        }
        result
    } else {
        result
    };
    if let Err(error) = store.close().await {
        log::warn!("Could not close shared configuration Settings store: {error}");
    }
    result
}

struct Preferences<'a> {
    language: Option<LanguagePreference>,
    predictions: Option<MessagePredictionSettings>,
    compaction_prompt: Option<&'a String>,
    display_name: Option<&'a String>,
}

fn decode_string<T: DeserializeOwned>(value: &Option<String>) -> Result<Option<T>, HostError> {
    value
        .as_ref()
        .map(|value| serde_json::from_value(Value::String(value.clone())))
        .transpose()
        .map_err(Into::into)
}

impl<'a> TryFrom<&'a SharedSettings> for Preferences<'a> {
    type Error = HostError;

    fn try_from(settings: &'a SharedSettings) -> Result<Self, HostError> {
        let predictions = settings
            .predictions
            .clone()
            .map(serde_json::from_value::<MessagePredictionSettings>)
            .transpose()?;
        if let Some(value) = &predictions {
            value.validate()?;
        }
        Ok(Self {
            language: decode_string(&settings.language)?,
            predictions,
            compaction_prompt: settings.compaction_prompt.as_ref(),
            display_name: settings.display_name.as_ref(),
        })
    }
}

impl Preferences<'_> {
    fn apply(self, policy: &mut RuntimePolicy) {
        if let Some(language) = self.language {
            policy.language = Some(language);
        }
        if let Some(predictions) = self.predictions {
            policy.predictions = predictions;
        }
        if let Some(prompt) = self.compaction_prompt {
            policy.compaction_prompt = Some(prompt.clone());
        }
        if let Some(name) = self.display_name {
            policy.personalization.display_name.clone_from(name);
        }
    }
}

fn committed(result: RuntimePolicyMutationResult) -> Result<u64, HostError> {
    match result {
        RuntimePolicyMutationResult::Committed { revision } => Ok(revision),
        _ => Err("local Settings changed during adoption".into()),
    }
}

fn connection_draft(
    template: &SharedConnection,
    snapshot: &Arc<Snapshot>,
) -> Result<ConnectionCatalogEntryDraft, HostError> {
    let raw_configuration = match &template.base_url {
        Some(base_url) => json!({"baseUrl": base_url}),
        None => json!({}),
    };
    let provider = serde_json::from_value(serde_json::to_value(&template.provider)?)?;
    let configuration =
        maka_providers::definition(&provider, snapshot.clone())?.configure(raw_configuration)?;
    let mut draft = ConnectionCatalogEntryDraft {
        slug: template.slug.clone(),
        name: template.name.clone(),
        provider,
        configuration,
        enabled: true,
        enabled_model_ids: template.enabled_model_ids.clone(),
        model_overrides: template
            .model_overrides
            .as_ref()
            .map(|overrides| serde_json::from_value(serde_json::to_value(overrides)?))
            .transpose()?,
        request_body_overlay: None,
    };
    normalize_draft(&mut draft)?;
    Ok(draft)
}

async fn adopt_catalog(
    store: &ConfigurationStore,
    client: &Client,
    provider_catalog: &Catalog,
    config: &SharedConfig,
    undo: &mut CatalogUndo,
) -> Result<(), HostError> {
    let snapshot = provider_catalog
        .snapshot
        .read()
        .await
        .as_ref()
        .map_err(Clone::clone)?
        .clone();
    let catalog = store.catalog().await?;
    let mut connections: BTreeMap<_, _> = catalog
        .connections
        .into_iter()
        .map(|row| (row.slug.clone(), row))
        .collect();
    let mut templates = Vec::new();
    for template in &config.connection_templates {
        let draft = connection_draft(template, &snapshot).map_err(|error| {
            format!(
                "invalid shared connection template {}: {error}",
                template.slug
            )
        })?;
        if let std::collections::btree_map::Entry::Vacant(entry) =
            connections.entry(draft.slug.clone())
        {
            entry.insert(draft.clone().into_entry(Uuid::new_v4().to_string()));
            templates.push(draft);
        }
    }
    // Leave revision space to remove every connection this adoption creates.
    revision(catalog.revision + 2 * templates.len() as u64, false)?;
    for (alias, target) in &config.model_aliases {
        if !connections.contains_key(&target.connection_slug) {
            return Err(format!(
                "shared model alias {alias} refers to unavailable local connection {}",
                target.connection_slug
            )
            .into());
        }
    }
    let roles = prepare_roles(client, config, &connections, &snapshot).await?;

    let mut revision = catalog.revision;
    for template in templates {
        let slug = template.slug.clone();
        match mutate(
            client,
            "settings",
            "create",
            serde_json::to_value(CreateCatalogConnectionInput {
                expected_catalog_revision: revision,
                connection: template,
            })?,
        )
        .await?
        {
            CatalogMutationResult::Committed {
                catalog_revision,
                connection: Some(row),
            } => {
                revision = catalog_revision;
                connections
                    .get_mut(&slug)
                    .expect("prepared connection template")
                    .connection_id
                    .clone_from(&row.connection_id);
                undo.connections.push(row);
            }
            rejection => {
                return Err(format!(
                    "Settings rejected shared connection template {slug}: {rejection:?}"
                )
                .into());
            }
        }
    }
    for (slug, change) in roles {
        undo.roles.push(change.apply(client, slug).await?);
    }
    Ok(())
}

async fn prepare_roles<'a>(
    client: &Client,
    config: &'a SharedConfig,
    connections: &BTreeMap<String, ConnectionCatalogEntry>,
    snapshot: &Arc<Snapshot>,
) -> Result<Vec<(&'a str, RoleChange)>, HostError> {
    if config.presets.is_empty() {
        return Ok(Vec::new());
    }
    let view: RolesView =
        query(client, "roles", serde_json::to_value(RolesRead::default())?).await?;
    let personal: Vec<_> = view
        .roles
        .into_iter()
        .filter(|role| role.location == RoleLocation::UserMaka)
        .collect();
    let saved_by_name: BTreeMap<_, _> = personal
        .iter()
        .map(|role| (role.name.clone(), role.slug.clone()))
        .collect();
    let mut used_slugs: std::collections::HashSet<RoleSlug> =
        personal.iter().map(|role| role.slug.clone()).collect();
    let mut prepared = Vec::with_capacity(config.presets.len());
    for preset in &config.presets {
        let target = config
            .model_aliases
            .get(&preset.model_alias)
            .ok_or("shared preset model alias is missing")?;
        let row = &connections[&target.connection_slug];
        let thinking_level = decode_string::<ThinkingLevel>(&preset.thinking_level)?;
        let backend = RoleBackend::Model {
            host_root_id: None,
            connection: target.connection_slug.clone(),
            model_id: target.model_id.clone(),
            service_tier: target.service_tier.clone(),
            thinking_level,
        };
        let (slug, existing_match) = if let Some(matched_slug) = saved_by_name.get(&preset.name) {
            (matched_slug.clone(), true)
        } else {
            let base = RoleSlug::from_name(&preset.name);
            let mut candidate = base.clone();
            let mut suffix = 2u32;
            while used_slugs.contains(&candidate) {
                let next = format!("{}-{}", base.as_str(), suffix);
                candidate =
                    RoleSlug::parse(&next).unwrap_or_else(|_| RoleSlug(format!("role-{suffix}")));
                suffix += 1;
            }
            used_slugs.insert(candidate.clone());
            (candidate, false)
        };
        let current = if existing_match {
            let detail: Option<RoleDetail> = query(
                client,
                "role",
                serde_json::to_value(RoleRead {
                    slug: slug.clone(),
                    location: Some(RoleLocation::UserMaka),
                    session_id: None,
                    workspace: None,
                })?,
            )
            .await?;
            Some(detail.ok_or("local role changed during adoption")?)
        } else {
            None
        };
        if current
            .as_ref()
            .is_none_or(|current| current.summary.backend.as_ref() != Some(&backend))
        {
            let availability = maka_agent_native::role_model_availability(
                row,
                &target.model_id,
                thinking_level,
                snapshot.clone(),
            )
            .await;
            if !matches!(availability, RoleAvailability::Available) {
                return Err(
                    format!("invalid shared preset {}: {availability:?}", preset.name).into(),
                );
            }
        }
        if let Some(current) = &current
            && current.summary.name == preset.name
            && current.summary.description == preset.description
            && current.instruction == preset.instruction
            && current.summary.backend.as_ref() == Some(&backend)
            && current.summary.enabled == preset.enabled
        {
            continue;
        }
        let save = RoleSave {
            host_capability_ceiling: current
                .as_ref()
                .and_then(|d| d.summary.host_capability_ceiling),
            slug,
            location: RoleLocation::UserMaka,
            session_id: None,
            workspace: None,
            expected_digest: current.as_ref().map(|d| d.digest.clone()),
            rename_from: None,
            name: preset.name.clone(),
            description: preset.description.clone(),
            instruction: preset.instruction.clone(),
            backend: Some(backend),
            permissions: current
                .as_ref()
                .map(|d| d.summary.permissions)
                .unwrap_or(RolePermissions::Inherit),
            workspace_mode: current
                .as_ref()
                .map(|d| d.summary.workspace)
                .unwrap_or(RoleWorkspace::Same),
            skills: current
                .as_ref()
                .map(|d| d.summary.skills.clone())
                .unwrap_or_default(),
            enabled: preset.enabled,
        };
        prepared.push((
            target.connection_slug.as_str(),
            RoleChange {
                input: save,
                previous: current,
            },
        ));
    }
    Ok(prepared)
}

struct RoleChange {
    input: RoleSave,
    previous: Option<RoleDetail>,
}

impl RoleChange {
    async fn apply(self, client: &Client, _connection_slug: &str) -> Result<RoleUndo, HostError> {
        let result: RoleResult = mutate(
            client,
            maka_agent_api::EXPORT,
            "saveRole",
            serde_json::to_value(self.input)?,
        )
        .await?;
        let RoleResult::Saved { role } = result else {
            return Err(format!("Agent rejected shared role: {result:?}").into());
        };
        Ok(match self.previous {
            Some(previous) => RoleUndo::Restore {
                previous: Box::new(previous),
                expected_digest: role.digest,
            },
            None => RoleUndo::Delete(RoleDelete {
                slug: role.summary.slug,
                location: role.summary.location,
                session_id: None,
                workspace: None,
                expected_digest: Some(role.digest),
            }),
        })
    }
}

enum RoleUndo {
    Delete(RoleDelete),
    Restore {
        previous: Box<RoleDetail>,
        expected_digest: String,
    },
}

impl RoleUndo {
    async fn rollback(self, _store: &RootStore, client: &Client) -> Result<(), HostError> {
        let result: RoleResult = match self {
            Self::Delete(input) => {
                mutate(
                    client,
                    maka_agent_api::EXPORT,
                    "deleteRole",
                    serde_json::to_value(input)?,
                )
                .await?
            }
            Self::Restore {
                previous,
                expected_digest,
            } => {
                mutate(
                    client,
                    maka_agent_api::EXPORT,
                    "saveRole",
                    serde_json::to_value(RoleSave {
                        slug: previous.summary.slug,
                        location: previous.summary.location,
                        session_id: None,
                        workspace: None,
                        expected_digest: Some(expected_digest),
                        rename_from: None,
                        name: previous.summary.name,
                        description: previous.summary.description,
                        instruction: previous.instruction,
                        backend: previous.summary.backend,
                        permissions: previous.summary.permissions,
                        host_capability_ceiling: previous.summary.host_capability_ceiling,
                        workspace_mode: previous.summary.workspace,
                        skills: previous.summary.skills,
                        enabled: previous.summary.enabled,
                    })?,
                )
                .await?
            }
        };
        match result {
            RoleResult::Saved { .. } | RoleResult::Deleted { .. } | RoleResult::NotFound => Ok(()),
            result => Err(format!("Agent rejected role rollback: {result:?}").into()),
        }
    }
}

#[derive(Default)]
struct CatalogUndo {
    roles: Vec<RoleUndo>,
    connections: Vec<ConnectionVersionBasis>,
}

impl CatalogUndo {
    async fn rollback(self, store: &RootStore, client: &Client, error: HostError) -> HostError {
        let mut failures = Vec::new();
        for role in self.roles.into_iter().rev() {
            if let Err(error) = role.rollback(store, client).await {
                failures.push(error.to_string());
            }
        }
        for expected in self.connections.into_iter().rev() {
            let result = mutate(
                client,
                "settings",
                "remove",
                json!(RemoveCatalogConnectionInput { expected }),
            )
            .await;
            match result {
                Ok(CatalogMutationResult::Committed { .. }) => {}
                Ok(result) => {
                    failures.push(format!("Settings rejected connection rollback: {result:?}"))
                }
                Err(error) => failures.push(error.to_string()),
            }
        }
        if failures.is_empty() {
            error
        } else {
            format!("{error}; catalog rollback failed: {}", failures.join("; ")).into()
        }
    }
}

async fn mutate<T: DeserializeOwned>(
    client: &Client,
    endpoint: &str,
    method: &str,
    input: Value,
) -> Result<T, HostError> {
    use maka_host_runtime::application::transport::Reply;

    let mut call = client
        .call(endpoint, method.into(), input, Default::default())
        .await?;
    call.start().await?;
    match call.receive().await? {
        Reply::Prepared { .. } => {}
        Reply::Aborted { reason, cleanup } => {
            cleanup?;
            return Err(reason.into());
        }
        _ => {
            call.close().await?;
            return Err("unexpected shared configuration mutation preparation".into());
        }
    }
    match call.confirm(Value::Null).await? {
        Reply::Mutation { reply, cleanup } => {
            cleanup?;
            match reply.receipt {
                Receipt::Recorded {
                    outcome: OperationOutcome::Returned { result },
                    cleanup: OperationCleanup::Confirmed,
                } => match result {
                    OperationResult::Success { value } => Ok(serde_json::from_value(value)?),
                    OperationResult::Failure { diagnostic } => Err(diagnostic.into()),
                },
                _ => Err("shared configuration mutation outcome is unconfirmed".into()),
            }
        }
        Reply::Aborted { reason, cleanup } => {
            cleanup?;
            Err(reason.into())
        }
        _ => {
            call.close().await?;
            Err("unexpected shared configuration mutation reply".into())
        }
    }
}
