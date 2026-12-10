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

mod history;
mod project;

use history::{HistoryState, HistoryUpdate};

use crate::server::Membership;
use maka_agent_api::session::StoredSessionConfiguration;
use maka_agent_facts::{durable::RunOwner, interaction::InteractionRequest};
use maka_agent_state::{
    interactions::InteractionsStore,
    session_catalog::{Filter, Position, Record, SessionCatalog, SideQuestions},
};
use maka_event_log::{
    projects::ProjectRecord,
    root_store::{DataWriter, RootStore},
    sessions::{CatalogFilter, CatalogScope},
};
use maka_host_runtime::{
    HostError,
    application::{
        host::{Client, Host},
        transport::Reply,
    },
    storage::instance_prefix,
};
use maka_remote_transport::maka_server::{
    MakaServerClient, MirrorActivity, MirrorApproval, MirrorApprovals, MirrorDelta, MirrorProject,
    MirrorPush, MirrorPushed, MirrorSession, MirrorSessionKind, MirrorSyncPolicy,
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
    time::Duration,
};
use tokio::{sync::watch, time::Instant};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const SYNC_INTERVAL: Duration = Duration::from_secs(2);
const PROJECT_REFRESH: Duration = Duration::from_secs(30);
const ENDPOINT: &str = maka_agent_api::EXPORT;

#[derive(Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Settings {
    #[serde(default)]
    disabled: bool,
    #[serde(default)]
    excluded_session_ids: BTreeSet<String>,
    #[serde(default)]
    project_groups: BTreeMap<String, String>,
}

impl Settings {
    async fn read(path: &Path) -> Result<Self, HostError> {
        match tokio::fs::read(path).await {
            Ok(data) => Ok(serde_json::from_slice(&data)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    fn permits(&self, id: &str, configuration: &StoredSessionConfiguration) -> bool {
        !self.disabled
            && !configuration.incognito
            && !configuration
                .labels
                .iter()
                .any(|label| label == "mirror:off")
            && !self.excluded_session_ids.contains(id)
    }
}

pub(super) async fn run(
    host: &Host,
    store: &RootStore,
    socket: &Path,
    client: &MakaServerClient,
    membership: &Membership,
    stop: &CancellationToken,
) {
    let settings_path = host.root_owner().canonical_path().join("mirror.json");
    let mut source = None;
    let mut publisher = Publisher {
        client,
        token: &membership.host_token,
        cursor: None,
        projects: BTreeMap::new(),
        sessions: BTreeMap::new(),
        settings: None,
        server_policy: MirrorSyncPolicy::default(),
        project_refresh: Instant::now(),
        catalog_dirty: true,
        project_records: Vec::new(),
    };
    let mut delay = SYNC_INTERVAL;
    loop {
        let result = stop
            .run_until_cancelled(async {
                let settings = if membership.no_mirror {
                    Settings {
                        disabled: true,
                        ..Settings::default()
                    }
                } else {
                    Settings::read(&settings_path).await?
                };
                let status = publisher.reconcile().await?;
                if settings.disabled {
                    if status {
                        publisher.disable().await?;
                    }
                    source = None;
                    return Ok(());
                }
                if publisher.server_policy.paused && publisher.sessions.is_empty() {
                    source = None;
                    return Ok(());
                }
                if source.is_none() {
                    source = Some(
                        Source::open(store, socket, host.epoch(), &settings_path, stop).await?,
                    );
                }
                let source = source.as_mut().expect("opened mirror source");
                if publisher.server_policy.paused {
                    publisher.retract_while_paused(source, settings).await
                } else {
                    publisher.refresh(source, settings, status).await
                }
            })
            .await;
        match result {
            None => return,
            Some(Ok(())) => delay = SYNC_INTERVAL,
            Some(Err(error)) => {
                log::debug!("Maka Server mirror sync deferred: {error}");
                delay = (delay * 2).min(Duration::from_secs(20));
            }
        }
        tokio::select! {
            () = stop.cancelled() => return,
            () = tokio::time::sleep(delay) => {}
        }
    }
}

struct Source<'a> {
    root: &'a RootStore,
    socket: &'a Path,
    epoch: Uuid,
    settings_path: &'a Path,
    data: DataWriter,
    owner: RunOwner,
    prefix: String,
    catalog: SessionCatalog,
    changes: watch::Receiver<()>,
}

impl<'a> Source<'a> {
    async fn open(
        store: &'a RootStore,
        socket: &'a Path,
        epoch: Uuid,
        settings_path: &'a Path,
        stop: &CancellationToken,
    ) -> Result<Self, HostError> {
        let mut client = Client::connect(socket, Some(epoch)).await?;
        let instance = client
            .catalogue()
            .select(ENDPOINT)?
            .description()
            .provider
            .clone();
        let source = client.source();
        let prefix = instance_prefix(&source.state_domain, source.deployment, &instance);
        let owner = RunOwner {
            deployment: source.deployment,
            namespace: instance,
        };
        client.close().await?;
        let data = store.data_writer()?;
        let catalog = SessionCatalog::new(data.clone(), owner.clone(), prefix.clone())?
            .with_cancellation(stop.clone());
        let changes = data.subscribe_changes()?;
        Ok(Self {
            root: store,
            socket,
            epoch,
            settings_path,
            data,
            owner,
            prefix,
            catalog,
            changes,
        })
    }

    async fn catalog(
        &self,
        settings: &Settings,
    ) -> Result<BTreeMap<String, CatalogSession>, HostError> {
        let scope = CatalogScope::IdPrefix(self.prefix.clone());
        let filter = Filter {
            base: CatalogFilter {
                roots_only: false,
                archived_only: false,
                include_archived: true,
            },
            needs_you_only: false,
            room: None,
            side: SideQuestions::Any,
            exclude_incognito: false,
            grouped_only: false,
        };
        let mut position = Position::Start;
        let mut revision = None;
        let mut sessions = BTreeMap::new();
        loop {
            let page = self
                .catalog
                .page(scope.clone(), revision, position, filter.clone(), 32)
                .await?;
            for record in page.sessions {
                let configuration = serde_json::from_value::<StoredSessionConfiguration>(
                    record.metadata.configuration.clone(),
                )?;
                if settings.permits(&record.metadata.id, &configuration) {
                    let item = CatalogSession::new(record, configuration)?;
                    sessions.insert(item.session.session_id.clone(), item);
                }
            }
            let Some(next) = page.next_cursor else {
                return Ok(sessions);
            };
            position = Position::After(next);
            revision = Some(page.revision);
        }
    }

    async fn permits(&self, id: &str) -> Result<bool, HostError> {
        let settings = Settings::read(self.settings_path).await?;
        let metadata = self
            .root
            .get_session::<StoredSessionConfiguration>(id)
            .await?;
        Ok(metadata.is_some_and(|metadata| settings.permits(id, &metadata.configuration)))
    }
}

struct CatalogSession {
    session: MirrorSession,
    revision: u64,
    tail: Option<String>,
    late_evidence: bool,
    late_sequence: Option<u64>,
}

impl CatalogSession {
    fn new(record: Record, configuration: StoredSessionConfiguration) -> Result<Self, HostError> {
        let metadata = record.metadata;
        let binding = metadata
            .workspace_binding
            .ok_or("Agent session has no workspace binding")?;
        let workspace =
            serde_json::from_value::<maka_agent_api::contract::Workspace>(binding.workspace)?;
        let activity = if record.status.pending_interaction_since.is_some() {
            MirrorActivity::Waiting
        } else if record.status.working {
            MirrorActivity::Working
        } else {
            MirrorActivity::Idle
        };
        let updated_at_ms = record
            .last_message
            .as_ref()
            .map_or(metadata.updated_at, |message| {
                metadata.updated_at.max(message.recorded_at)
            });
        Ok(Self {
            session: MirrorSession {
                session_id: metadata.id,
                project_id: workspace.project_id.map(|id| id.to_string()),
                title: configuration.title,
                kind: if record.is_room {
                    MirrorSessionKind::Room
                } else {
                    MirrorSessionKind::Agent
                },
                activity,
                archived: metadata.archived,
                pending_approvals_count: 0,
                updated_at_ms,
            },
            revision: metadata.revision,
            tail: record.last_message.map(|message| message.tail_message_id),
            late_evidence: record.status.late_evidence,
            late_sequence: record.status.latest.map(|run| run.late_sequence),
        })
    }
}

struct KnownSession {
    item: CatalogSession,
    approvals_revision: Option<u64>,
    history: Option<HistoryState>,
}

struct Publisher<'a> {
    client: &'a MakaServerClient,
    token: &'a str,
    cursor: Option<Uuid>,
    projects: BTreeMap<String, Option<MirrorProject>>,
    sessions: BTreeMap<String, Option<KnownSession>>,
    settings: Option<Settings>,
    server_policy: MirrorSyncPolicy,
    project_refresh: Instant,
    catalog_dirty: bool,
    project_records: Vec<ProjectRecord>,
}

impl Publisher<'_> {
    async fn reconcile(&mut self) -> Result<bool, HostError> {
        let status = self.client.mirror_sync(self.token, self.cursor).await?;
        let next_policy = status.policy.unwrap_or_default();
        if next_policy != self.server_policy {
            self.server_policy = next_policy;
            self.catalog_dirty = true;
        }
        if let Some(inventory) = status.inventory {
            self.cursor = status.cursor;
            self.projects = inventory
                .project_ids
                .into_iter()
                .map(|id| (id, None))
                .collect();
            self.sessions = inventory
                .session_ids
                .into_iter()
                .map(|id| (id, None))
                .collect();
            self.project_refresh = Instant::now();
            self.catalog_dirty = true;
        }
        Ok(status.mirror_enabled)
    }

    async fn send(&mut self, delta: MirrorDelta) -> Result<(), HostError> {
        let cursor = Uuid::new_v4();
        let reply = self
            .client
            .mirror_push(
                self.token,
                &MirrorPush::Update {
                    previous_cursor: self.cursor,
                    cursor,
                    delta: Box::new(delta),
                },
            )
            .await?;
        match reply {
            MirrorPushed::Applied { cursor: accepted } if accepted == cursor => {
                self.cursor = Some(accepted);
                Ok(())
            }
            MirrorPushed::CursorMismatch { .. } => Err("Maka Server mirror cursor changed".into()),
            _ => Err("unexpected Maka Server mirror push response".into()),
        }
    }

    async fn disable(&mut self) -> Result<(), HostError> {
        let reply = self
            .client
            .mirror_push(
                self.token,
                &MirrorPush::Disable {
                    previous_cursor: self.cursor,
                },
            )
            .await?;
        if !matches!(reply, MirrorPushed::Disabled) {
            return Err("unexpected Maka Server mirror disable response".into());
        }
        Ok(())
    }

    async fn retract_while_paused(
        &mut self,
        source: &mut Source<'_>,
        settings: Settings,
    ) -> Result<(), HostError> {
        let settings_changed = self.settings.as_ref() != Some(&settings);
        let data_changed = source.changes.has_changed()?;
        if data_changed {
            source.changes.borrow_and_update();
        }
        self.catalog_dirty |= data_changed || settings_changed;
        if self.catalog_dirty {
            let local_permitted = source.catalog(&settings).await?;
            let removed: Vec<_> = self
                .sessions
                .keys()
                .filter(|id| !local_permitted.contains_key(*id))
                .cloned()
                .collect();
            self.remove_sessions(&removed).await?;
            self.catalog_dirty = false;
        }
        self.settings = Some(settings);
        Ok(())
    }

    async fn refresh(
        &mut self,
        source: &mut Source<'_>,
        settings: Settings,
        enabled: bool,
    ) -> Result<(), HostError> {
        let settings_changed = self.settings.as_ref() != Some(&settings);
        let previous_cursor = self.cursor;
        let data_changed = source.changes.has_changed()?;
        if data_changed {
            source.changes.borrow_and_update();
        }
        self.catalog_dirty |= data_changed || settings_changed || !enabled;
        let mut sessions = None;
        if self.catalog_dirty {
            let excluded = self
                .sessions
                .keys()
                .filter(|id| settings.excluded_session_ids.contains(*id))
                .cloned()
                .collect::<Vec<_>>();
            self.remove_sessions(&excluded).await?;
            let local_permitted = source.catalog(&settings).await?;
            // Only emit removals for sessions deleted or excluded locally; server-side retention
            // policies are enforced using the server's own clock so a skewed Host clock cannot
            // delete unexpired mirrored copies.
            let removed: Vec<_> = self
                .sessions
                .keys()
                .filter(|id| !local_permitted.contains_key(*id))
                .cloned()
                .collect();
            self.remove_sessions(&removed).await?;
            sessions = Some(local_permitted);
        }
        let refresh_projects = self.project_refresh <= Instant::now() || settings_changed;
        if refresh_projects || self.catalog_dirty {
            let records = source
                .root
                .projects_with_identity_prefix(&format!("{}project:", source.prefix))
                .await?;
            if refresh_projects || self.project_records != records {
                self.refresh_projects(&records, &source.prefix, &settings)
                    .await?;
                self.project_records = records;
                self.project_refresh = Instant::now() + PROJECT_REFRESH;
            }
        }
        if let Some(sessions) = sessions {
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
            for (_, item) in sessions {
                let already_mirrored = self.sessions.contains_key(&item.session.session_id);
                let active = item.session.activity != MirrorActivity::Idle;
                // Only skip uploading sessions that are not yet on the server; for already-mirrored
                // sessions, always deliver metadata updates (such as archiving) so the server
                // enforces policy with its own clock and rotates synced_cursor on deletion.
                if !already_mirrored
                    && !self.server_policy.permits_session(
                        &item.session.session_id,
                        item.session.archived,
                        active,
                        item.session.updated_at_ms,
                        now_ms,
                    )
                {
                    continue;
                }
                self.refresh_session(source, item).await?;
            }
            self.catalog_dirty = false;
        }
        if self.cursor.is_none() || !enabled && self.cursor == previous_cursor {
            self.send(MirrorDelta::default()).await?;
        }
        self.settings = Some(settings);
        Ok(())
    }

    async fn refresh_projects(
        &mut self,
        records: &[ProjectRecord],
        prefix: &str,
        settings: &Settings,
    ) -> Result<(), HostError> {
        let current = project::collect(records, prefix, &settings.project_groups).await?;
        let removed: Vec<_> = self
            .projects
            .keys()
            .filter(|id| !current.contains_key(*id))
            .cloned()
            .collect();
        for ids in removed.chunks(128) {
            self.send(MirrorDelta {
                removed_project_ids: ids.to_vec(),
                ..Default::default()
            })
            .await?;
            for id in ids {
                self.projects.remove(id);
            }
        }
        let changed: Vec<_> = current
            .into_values()
            .filter(|project| {
                self.projects
                    .get(&project.project_id)
                    .and_then(Option::as_ref)
                    != Some(project)
            })
            .collect();
        for projects in changed.chunks(32) {
            self.send(MirrorDelta {
                projects: projects.to_vec(),
                ..Default::default()
            })
            .await?;
            self.projects.extend(
                projects
                    .iter()
                    .map(|project| (project.project_id.clone(), Some(project.clone()))),
            );
        }
        Ok(())
    }

    async fn refresh_session(
        &mut self,
        source: &Source<'_>,
        mut item: CatalogSession,
    ) -> Result<(), HostError> {
        let id = item.session.session_id.clone();
        // Retain the old read fences if a local read or push fails.
        let mut old = self.sessions.get_mut(&id).and_then(Option::take);
        match self.update_session(source, &mut item, old.as_mut()).await {
            Ok(Some((history, approvals_revision))) => {
                let history = history.or_else(|| old.and_then(|known| known.history));
                self.sessions.insert(
                    id,
                    Some(KnownSession {
                        item,
                        approvals_revision,
                        history,
                    }),
                );
                Ok(())
            }
            Ok(None) => {
                self.sessions.remove(&id);
                self.catalog_dirty = true;
                Ok(())
            }
            Err(error) => {
                self.sessions.insert(id, old);
                Err(error)
            }
        }
    }

    async fn update_session(
        &mut self,
        source: &Source<'_>,
        item: &mut CatalogSession,
        old: Option<&mut KnownSession>,
    ) -> Result<Option<(Option<HistoryState>, Option<u64>)>, HostError> {
        let id = &item.session.session_id;
        let previous_approvals = old.as_deref().and_then(|known| known.approvals_revision);
        let (approvals_revision, approvals) = if old.is_none()
            || item.session.activity == MirrorActivity::Waiting
            || old
                .as_deref()
                .is_some_and(|known| known.item.session.pending_approvals_count != 0)
        {
            approvals(source, id, previous_approvals).await?
        } else {
            (None, None)
        };
        item.session.pending_approvals_count = match &approvals {
            Some(snapshot) => snapshot.entries.len().try_into()?,
            None => old
                .as_deref()
                .map_or(0, |known| known.item.session.pending_approvals_count),
        };
        let needs_metadata = old
            .as_deref()
            .is_none_or(|known| known.item.session != item.session);
        let needs_history = old.as_deref().is_none_or(|known| {
            known.history.is_none()
                || item.session.kind == MirrorSessionKind::Room
                || item.session.activity == MirrorActivity::Working
                || known.item.session.activity == MirrorActivity::Working
                || item.revision != known.item.revision
                || item.tail != known.item.tail
                || item.late_evidence
                || item.late_sequence != known.item.late_sequence
                || item.session.updated_at_ms != known.item.session.updated_at_ms
        });
        if !needs_metadata && !needs_history && approvals.is_none() {
            return Ok(Some((None, approvals_revision)));
        }
        if !source.permits(id).await? {
            self.remove_session(id).await?;
            return Ok(None);
        }
        if needs_metadata || approvals.is_some() {
            self.send(MirrorDelta {
                sessions: needs_metadata
                    .then(|| item.session.clone())
                    .into_iter()
                    .collect(),
                approvals,
                ..Default::default()
            })
            .await?;
        }
        let history = if needs_history {
            let previous = old.and_then(|known| known.history.as_mut());
            match self.history(source, &item.session, previous).await? {
                HistoryUpdate::Published(state) => Some(state),
                HistoryUpdate::Unchanged => None,
                HistoryUpdate::Excluded => {
                    self.remove_session(id).await?;
                    return Ok(None);
                }
            }
        } else {
            None
        };
        Ok(Some((history, approvals_revision)))
    }

    async fn remove_session(&mut self, id: &str) -> Result<(), HostError> {
        self.send(MirrorDelta {
            removed_session_ids: vec![id.to_owned()],
            ..Default::default()
        })
        .await
    }

    async fn remove_sessions(&mut self, removed: &[String]) -> Result<(), HostError> {
        for ids in removed.chunks(128) {
            self.send(MirrorDelta {
                removed_session_ids: ids.to_vec(),
                ..Default::default()
            })
            .await?;
            for id in ids {
                self.sessions.remove(id);
            }
        }
        Ok(())
    }
}

async fn approvals(
    source: &Source<'_>,
    id: &str,
    previous: Option<u64>,
) -> Result<(Option<u64>, Option<MirrorApprovals>), HostError> {
    let store = InteractionsStore::new(source.data.clone());
    let mut page = store.pending(id).await?;
    let revision = page.revision;
    if previous == Some(revision) {
        return Ok((previous, None));
    }
    let mut entries = Vec::new();
    loop {
        entries.extend(page.records.into_iter().filter_map(|record| {
            let summary = match record.request {
                InteractionRequest::SessionApproval { .. } => "Session approval".to_owned(),
                InteractionRequest::ServiceApproval {
                    service, method, ..
                } => format!("Approve {service}.{method}"),
                InteractionRequest::Permissions { .. } => "Workspace permissions".to_owned(),
                InteractionRequest::ClientCapability { target, .. } => {
                    format!("Approve {}", target.tool_name)
                }
                InteractionRequest::ComputerApp { display, .. } => {
                    format!("Approve access to {}", display.name)
                }
                InteractionRequest::SystemPermission { application, .. } => {
                    format!("System permissions for {application}")
                }
                InteractionRequest::QuickToolsSettings { summary, .. } => {
                    format!("Quick tools settings: {summary}")
                }
                InteractionRequest::Question { .. } | InteractionRequest::Form { .. } => {
                    return None;
                }
            };
            Some(MirrorApproval {
                request_id: record.request_id,
                summary,
                created_at_ms: record.created_at,
            })
        }));
        let Some(after) = page.next else { break };
        page = store.pending_page(id, Some(after), 256).await?;
        if page.revision != revision {
            return Err(format!(
                "pending approvals changed from revision {revision} to {}",
                page.revision
            )
            .into());
        }
    }
    Ok((
        Some(revision),
        Some(MirrorApprovals {
            session_id: id.to_owned(),
            entries,
        }),
    ))
}

pub(super) async fn query<T: DeserializeOwned>(
    client: &Client,
    method: &str,
    input: Value,
) -> Result<T, HostError> {
    let mut call = client
        .call(ENDPOINT, method.into(), input, Default::default())
        .await?;
    call.start().await?;
    match call.receive().await? {
        Reply::Finished { result, cleanup } => {
            cleanup?;
            Ok(serde_json::from_value(result?)?)
        }
        Reply::Aborted { reason, cleanup } => {
            cleanup?;
            Err(reason.into())
        }
        _ => {
            call.close().await?;
            Err(format!("unexpected reply for Agent {method}").into())
        }
    }
}
