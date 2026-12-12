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
    root::RootOwner,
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
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{sync::watch, time::Instant};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const SYNC_INTERVAL: Duration = Duration::from_secs(2);
const PROJECT_REFRESH: Duration = Duration::from_secs(30);
const CHECKPOINT_FLUSH_INTERVAL: Duration = Duration::from_secs(5);
const CHECKPOINT_FILE: &str = "mirror-sync-checkpoint.json";
const CHECKPOINT_VERSION: u32 = 1;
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MirrorSyncCheckpoint {
    version: u32,
    server_key: String,
    cursor: Uuid,
    projects: BTreeMap<String, Option<MirrorProject>>,
    sessions: BTreeMap<String, Option<KnownSession>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MirrorSyncCheckpointRef<'a> {
    version: u32,
    server_key: &'a str,
    cursor: Uuid,
    projects: BTreeMap<&'a str, Option<&'a MirrorProject>>,
    sessions: BTreeMap<&'a str, Option<&'a KnownSession>>,
}

struct CheckpointStore {
    root: Arc<RootOwner>,
    path: PathBuf,
    server_key: String,
    persisted_cursor: Option<Uuid>,
    last_persisted: Option<Instant>,
}

enum CheckpointLoad {
    Missing,
    Loaded(MirrorSyncCheckpoint),
    Corrupt(String),
    Io(io::Error),
}

impl CheckpointStore {
    fn new(root: Arc<RootOwner>, server_key: String) -> Self {
        let path = root.canonical_path().join(CHECKPOINT_FILE);
        Self {
            root,
            path,
            server_key,
            persisted_cursor: None,
            last_persisted: None,
        }
    }

    async fn load(&mut self, membership: &Membership) -> Option<MirrorSyncCheckpoint> {
        let path = self.path.clone();
        let outcome = match tokio::task::spawn_blocking(move || match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<MirrorSyncCheckpoint>(&bytes) {
                Ok(checkpoint) => CheckpointLoad::Loaded(checkpoint),
                Err(error) => CheckpointLoad::Corrupt(error.to_string()),
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => CheckpointLoad::Missing,
            Err(error) => CheckpointLoad::Io(error),
        })
        .await
        {
            Ok(outcome) => outcome,
            Err(error) => {
                log::debug!("could not join derived mirror sync checkpoint loader: {error}");
                return None;
            }
        };
        match outcome {
            CheckpointLoad::Missing => None,
            CheckpointLoad::Io(error) => {
                log::debug!("could not read derived mirror sync checkpoint: {error}");
                None
            }
            CheckpointLoad::Loaded(checkpoint)
                if checkpoint.version == CHECKPOINT_VERSION
                    && (checkpoint.server_key == self.server_key
                        || (membership.config_sync_key.is_none()
                            && membership
                                .server_urls
                                .iter()
                                .any(|url| url == &checkpoint.server_key))) =>
            {
                self.persisted_cursor = Some(checkpoint.cursor);
                self.last_persisted = Some(Instant::now());
                Some(checkpoint)
            }
            CheckpointLoad::Loaded(_) => {
                log::debug!("discarding mirror sync checkpoint with mismatched version or server");
                self.clear().await;
                None
            }
            CheckpointLoad::Corrupt(error) => {
                log::debug!("discarding corrupt derived mirror sync checkpoint: {error}");
                self.clear().await;
                None
            }
        }
    }

    async fn save(
        &mut self,
        cursor: Option<Uuid>,
        projects: &BTreeMap<String, Option<Arc<MirrorProject>>>,
        sessions: &BTreeMap<String, Option<Arc<KnownSession>>>,
        force: bool,
    ) {
        let Some(cursor) = cursor else {
            return;
        };
        if self.persisted_cursor == Some(cursor) {
            return;
        }
        if !force
            && self
                .last_persisted
                .is_some_and(|at| at.elapsed() < CHECKPOINT_FLUSH_INTERVAL)
        {
            return;
        }
        let projects_snap: Vec<(String, Option<Arc<MirrorProject>>)> = projects
            .iter()
            .map(|(id, project)| (id.clone(), project.as_ref().map(Arc::clone)))
            .collect();
        let sessions_snap: Vec<(String, Option<Arc<KnownSession>>)> = sessions
            .iter()
            .map(|(id, session)| (id.clone(), session.as_ref().map(Arc::clone)))
            .collect();
        if let Err(error) = write_checkpoint_atomic(
            self.root.clone(),
            self.path.clone(),
            self.server_key.clone(),
            cursor,
            projects_snap,
            sessions_snap,
        )
        .await
        {
            log::warn!("failed to persist derived mirror sync checkpoint: {error}");
            return;
        }
        self.persisted_cursor = Some(cursor);
        self.last_persisted = Some(Instant::now());
    }

    async fn clear(&mut self) {
        self.persisted_cursor = None;
        self.last_persisted = None;
        if let Err(error) = remove_checkpoint_atomic(self.root.clone(), self.path.clone()).await {
            log::debug!("failed to clear derived mirror sync checkpoint: {error}");
        }
    }
}

async fn write_checkpoint_atomic(
    root: Arc<RootOwner>,
    path: PathBuf,
    server_key: String,
    cursor: Uuid,
    projects: Vec<(String, Option<Arc<MirrorProject>>)>,
    sessions: Vec<(String, Option<Arc<KnownSession>>)>,
) -> io::Result<()> {
    tokio::task::spawn_blocking(move || -> io::Result<()> {
        root.validate_current()?;
        let payload = serde_json::to_vec(&MirrorSyncCheckpointRef {
            version: CHECKPOINT_VERSION,
            server_key: &server_key,
            cursor,
            projects: projects
                .iter()
                .map(|(id, project)| (id.as_str(), project.as_deref()))
                .collect(),
            sessions: sessions
                .iter()
                .map(|(id, session)| (id.as_str(), session.as_deref()))
                .collect(),
        })
        .map_err(io::Error::other)?;
        let dir = path.parent().unwrap_or_else(|| root.canonical_path());
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(&payload)?;
        file.as_file().sync_all()?;
        file.persist(&path).map_err(|error| error.error)?;
        #[cfg(unix)]
        std::fs::File::open(dir)?.sync_all()?;
        Ok(())
    })
    .await
    .map_err(io::Error::other)?
}

async fn remove_checkpoint_atomic(root: Arc<RootOwner>, path: PathBuf) -> io::Result<()> {
    tokio::task::spawn_blocking(move || -> io::Result<()> {
        root.validate_current()?;
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        }
        #[cfg(unix)]
        if let Some(dir) = path.parent() {
            std::fs::File::open(dir)?.sync_all()?;
        }
        Ok(())
    })
    .await
    .map_err(io::Error::other)?
}

pub(super) async fn run(
    host: &Host,
    store: &RootStore,
    socket: &Path,
    client: &MakaServerClient,
    membership: &Membership,
    stop: &CancellationToken,
) {
    let root = host.root_owner().clone();
    let settings_path = root.canonical_path().join("mirror.json");
    let fallback_key = client.server_url();
    let server_key = membership
        .config_sync_key
        .as_deref()
        .unwrap_or(fallback_key.as_str())
        .to_owned();
    let mut checkpoint_store = CheckpointStore::new(root, server_key);
    let hydrated = if membership.no_mirror {
        None
    } else {
        checkpoint_store.load(membership).await
    };
    let (cursor, projects, sessions) = match hydrated {
        Some(checkpoint) => (
            Some(checkpoint.cursor),
            checkpoint
                .projects
                .into_iter()
                .map(|(id, project)| (id, project.map(Arc::new)))
                .collect(),
            checkpoint
                .sessions
                .into_iter()
                .map(|(id, session)| (id, session.map(Arc::new)))
                .collect(),
        ),
        None => (None, BTreeMap::new(), BTreeMap::new()),
    };
    let mut source = None;
    let mut publisher = Publisher {
        client,
        token: &membership.host_token,
        cursor,
        projects,
        sessions,
        settings: None,
        server_policy: MirrorSyncPolicy::default(),
        project_refresh: Instant::now(),
        catalog_dirty: true,
        project_records: Vec::new(),
        checkpoint: Some(checkpoint_store),
    };
    let mut delay = SYNC_INTERVAL;
    loop {
        let result = stop
            .run_until_cancelled(async {
                let cursor_at_tick_start = publisher.cursor;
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
                    } else {
                        publisher.clear_checkpoint().await;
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
                let step = if publisher.server_policy.paused {
                    publisher.retract_while_paused(source, settings).await
                } else {
                    publisher.refresh(source, settings, status).await
                };
                // Flush throttled checkpoints immediately once activity settles on an idle tick.
                let settled = step.is_ok() && publisher.cursor == cursor_at_tick_start;
                publisher.persist_checkpoint(settled).await;
                step
            })
            .await;
        match result {
            None => {
                publisher.persist_checkpoint(true).await;
                return;
            }
            Some(Ok(())) => delay = SYNC_INTERVAL,
            Some(Err(error)) => {
                log::debug!("Maka Server mirror sync deferred: {error}");
                delay = (delay * 2).min(Duration::from_secs(20));
            }
        }
        tokio::select! {
            () = stop.cancelled() => {
                publisher.persist_checkpoint(true).await;
                return;
            }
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
        let mut client = Client::connect_internal(socket, epoch).await?;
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct KnownSession {
    item: CatalogSession,
    approvals_revision: Option<u64>,
    history: Option<HistoryState>,
}

struct Publisher<'a> {
    client: &'a MakaServerClient,
    token: &'a str,
    cursor: Option<Uuid>,
    projects: BTreeMap<String, Option<Arc<MirrorProject>>>,
    sessions: BTreeMap<String, Option<Arc<KnownSession>>>,
    settings: Option<Settings>,
    server_policy: MirrorSyncPolicy,
    project_refresh: Instant,
    catalog_dirty: bool,
    project_records: Vec<ProjectRecord>,
    checkpoint: Option<CheckpointStore>,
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
            self.clear_checkpoint().await;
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
        self.cursor = None;
        self.projects.clear();
        self.sessions.clear();
        self.clear_checkpoint().await;
        Ok(())
    }

    async fn persist_checkpoint(&mut self, force: bool) {
        if let Some(store) = self.checkpoint.as_mut() {
            store
                .save(self.cursor, &self.projects, &self.sessions, force)
                .await;
        }
    }

    async fn clear_checkpoint(&mut self) {
        if let Some(store) = self.checkpoint.as_mut() {
            store.clear().await;
        }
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
            let mut agent_client: Option<Client> = None;
            let loop_result: Result<(), HostError> = async {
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
                    self.refresh_session(source, &mut agent_client, item)
                        .await?;
                    self.persist_checkpoint(false).await;
                }
                Ok(())
            }
            .await;
            if let Some(mut client) = agent_client {
                let _ = client.close().await;
            }
            loop_result?;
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
                    .and_then(|existing| existing.as_deref())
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
                    .map(|project| (project.project_id.clone(), Some(Arc::new(project.clone())))),
            );
        }
        Ok(())
    }

    async fn refresh_session(
        &mut self,
        source: &Source<'_>,
        agent_client: &mut Option<Client>,
        mut item: CatalogSession,
    ) -> Result<(), HostError> {
        let id = item.session.session_id.clone();
        let cursor_before = self.cursor;
        // Retain the old read fences only while no partial delta has reached the server.
        let mut old = self.sessions.get_mut(&id).and_then(Option::take);
        let outcome = self
            .update_session(
                source,
                agent_client,
                &mut item,
                old.as_mut().map(Arc::make_mut),
            )
            .await;
        self.finish_session_refresh(id, item, cursor_before, old, outcome)
    }

    fn finish_session_refresh(
        &mut self,
        id: String,
        item: CatalogSession,
        cursor_before: Option<Uuid>,
        old: Option<Arc<KnownSession>>,
        outcome: Result<Option<(Option<HistoryState>, Option<u64>)>, HostError>,
    ) -> Result<(), HostError> {
        match outcome {
            Ok(Some((history, approvals_revision))) => {
                let history =
                    history.or_else(|| old.and_then(|known| Arc::unwrap_or_clone(known).history));
                self.sessions.insert(
                    id,
                    Some(Arc::new(KnownSession {
                        item,
                        approvals_revision,
                        history,
                    })),
                );
                Ok(())
            }
            Ok(None) => {
                self.sessions.remove(&id);
                self.catalog_dirty = true;
                Ok(())
            }
            Err(error) => {
                if self.cursor == cursor_before {
                    self.sessions.insert(id, old);
                } else {
                    // Partial deltas (e.g. metadata/approvals) already advanced the server cursor;
                    // mark this session unknown so the next refresh or restart forces full reconciliation.
                    self.sessions.insert(id, None);
                    self.catalog_dirty = true;
                }
                Err(error)
            }
        }
    }

    async fn update_session(
        &mut self,
        source: &Source<'_>,
        agent_client: &mut Option<Client>,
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
            match self
                .history(source, agent_client, &item.session, previous)
                .await?
            {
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

#[cfg(test)]
mod tests {
    use super::*;
    use history::{AgentHistory, Checkpoint, RoomCut, RoomHistory};
    use maka_agent_facts::history::HistoryRowAddress;
    use maka_agent_ports::session::history::{Cursor, HistoryField};
    use maka_agent_state::session_history::HistoryCut;
    use maka_event_log::root::RootNamespaces;
    use maka_remote_transport::maka_server::{MirrorInventory, MirrorSync};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn test_root(dir: &Path) -> Arc<RootOwner> {
        Arc::new(
            RootOwner::create(
                &dir.join("root"),
                &RootNamespaces {
                    ownership: dir.join("owners"),
                    control: dir.join("control"),
                },
            )
            .unwrap(),
        )
    }

    fn sample_sessions() -> BTreeMap<String, Option<KnownSession>> {
        let mut checkpoints = BTreeMap::new();
        checkpoints.insert(
            42,
            Checkpoint {
                cursor: Cursor {
                    field: HistoryField::Body,
                    position: HistoryRowAddress::Live {
                        sequence: 42,
                        fact: maka_agent_facts::durable::FactId::new(),
                        item_index: 0,
                    },
                    offset: 128,
                },
                count: 7,
            },
        );
        let mut sessions = BTreeMap::new();
        sessions.insert(
            "agent-1".into(),
            Some(KnownSession {
                item: CatalogSession {
                    session: MirrorSession {
                        session_id: "agent-1".into(),
                        project_id: Some("proj-1".into()),
                        title: "Alpha".into(),
                        kind: MirrorSessionKind::Agent,
                        activity: MirrorActivity::Idle,
                        archived: false,
                        pending_approvals_count: 0,
                        updated_at_ms: 1_700_000_000_000,
                    },
                    revision: 5,
                    tail: Some("msg-1".into()),
                    late_evidence: false,
                    late_sequence: Some(42),
                },
                approvals_revision: Some(2),
                history: Some(HistoryState::Agent(AgentHistory {
                    cut: HistoryCut {
                        owner: serde_json::from_value(serde_json::json!({
                            "deployment": Uuid::new_v4(),
                            "namespace": [Uuid::new_v4()]
                        }))
                        .unwrap(),
                        session: "agent-1".into(),
                        through_sequence: 42,
                        digest: "sha256:abc".into(),
                    },
                    checkpoints,
                })),
            }),
        );
        sessions.insert(
            "room-1".into(),
            Some(KnownSession {
                item: CatalogSession {
                    session: MirrorSession {
                        session_id: "room-1".into(),
                        project_id: None,
                        title: "Room".into(),
                        kind: MirrorSessionKind::Room,
                        activity: MirrorActivity::Idle,
                        archived: false,
                        pending_approvals_count: 0,
                        updated_at_ms: 1_700_000_000_100,
                    },
                    revision: 3,
                    tail: Some("rm-1".into()),
                    late_evidence: false,
                    late_sequence: None,
                },
                approvals_revision: None,
                history: Some(HistoryState::Room(RoomHistory {
                    cut: RoomCut {
                        through: 10,
                        revision: 3,
                        amendments: [7u8; 32],
                    },
                    tail: Some("rm-1".into()),
                    count: 4,
                })),
            }),
        );
        sessions
    }

    fn test_membership(server_url: &str, config_sync_key: Option<String>) -> Membership {
        let mut membership: Membership = serde_json::from_value(serde_json::json!({
            "rootId": "a".repeat(64),
            "peerId": "b".repeat(64),
            "serverUrl": server_url,
            "hostToken": "test-host-token",
            "relayUrls": [],
            "relayAuthToken": null,
            "allowInsecureHttp": true,
            "trust": "system"
        }))
        .unwrap();
        membership.config_sync_key = config_sync_key;
        membership
    }

    fn wrap_projects(
        projects: &BTreeMap<String, Option<MirrorProject>>,
    ) -> BTreeMap<String, Option<Arc<MirrorProject>>> {
        projects
            .iter()
            .map(|(k, v)| (k.clone(), v.clone().map(Arc::new)))
            .collect()
    }

    fn wrap_sessions(
        sessions: &BTreeMap<String, Option<KnownSession>>,
    ) -> BTreeMap<String, Option<Arc<KnownSession>>> {
        sessions
            .iter()
            .map(|(k, v)| (k.clone(), v.clone().map(Arc::new)))
            .collect()
    }

    #[tokio::test]
    async fn checkpoint_store_roundtrip_throttle_and_invalid_drop() {
        let temp = tempfile::tempdir().unwrap();
        let root = test_root(temp.path());
        let server_key = "builtin:/tmp/maka-server".to_owned();
        let membership = test_membership("http://127.0.0.1:9999", Some(server_key.clone()));
        let cursor = Uuid::new_v4();
        let projects = BTreeMap::from([(
            "proj-1".to_owned(),
            Some(MirrorProject {
                project_id: "proj-1".into(),
                name: "Maka".into(),
                path: Some("/work/maka".into()),
                repo_identity: None,
                updated_at_ms: 1_700_000_000_000,
            }),
        )]);
        let sessions = sample_sessions();
        let projects_arc = wrap_projects(&projects);
        let sessions_arc = wrap_sessions(&sessions);

        let mut store = CheckpointStore::new(root.clone(), server_key.clone());
        store
            .save(Some(cursor), &projects_arc, &sessions_arc, false)
            .await;
        assert_eq!(store.persisted_cursor, Some(cursor));
        assert!(store.path.exists());

        // Immediate non-forced save within CHECKPOINT_FLUSH_INTERVAL is coalesced.
        let cursor2 = Uuid::new_v4();
        store
            .save(Some(cursor2), &projects_arc, &sessions_arc, false)
            .await;
        assert_eq!(store.persisted_cursor, Some(cursor));

        // Forced save (e.g. idle settle or shutdown) flushes immediately.
        store
            .save(Some(cursor2), &projects_arc, &sessions_arc, true)
            .await;
        assert_eq!(store.persisted_cursor, Some(cursor2));

        let mut reloaded = CheckpointStore::new(root.clone(), server_key.clone());
        let cp = reloaded
            .load(&membership)
            .await
            .expect("expected valid checkpoint");
        assert_eq!(cp.cursor, cursor2);
        assert_eq!(cp.projects, projects);
        assert_eq!(cp.sessions, sessions);
        assert_eq!(reloaded.persisted_cursor, Some(cursor2));

        let mut other_server = CheckpointStore::new(root.clone(), "https://other.example".into());
        let other_membership = test_membership("https://other.example", None);
        assert!(other_server.load(&other_membership).await.is_none());
        assert!(!other_server.path.exists());

        std::fs::write(&store.path, b"{not-valid-json").unwrap();
        let mut corrupt = CheckpointStore::new(root.clone(), server_key.clone());
        assert!(corrupt.load(&membership).await.is_none());
        assert!(!corrupt.path.exists());

        std::fs::write(
            &store.path,
            serde_json::to_vec(&serde_json::json!({
                "version": CHECKPOINT_VERSION + 1,
                "serverKey": server_key,
                "cursor": cursor2,
                "projects": {},
                "sessions": {},
            }))
            .unwrap(),
        )
        .unwrap();
        let mut wrong_version = CheckpointStore::new(root.clone(), server_key);
        assert!(wrong_version.load(&membership).await.is_none());
        assert!(!wrong_version.path.exists());
    }

    async fn spawn_mock_mirror_sync_server(
        reply: MirrorSync,
    ) -> (String, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let body = serde_json::to_string(&reply).unwrap();
        let handle = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = socket.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(resp.as_bytes()).await.unwrap();
            req
        });
        (format!("http://{addr}"), handle)
    }

    #[tokio::test]
    async fn reconcile_resumes_with_matching_cursor_and_resets_on_cursor_rotation() {
        let temp = tempfile::tempdir().unwrap();
        let root = test_root(temp.path());
        let saved_cursor = Uuid::new_v4();
        let sessions = sample_sessions();
        let projects = BTreeMap::new();

        let (url_match, req_match) = spawn_mock_mirror_sync_server(MirrorSync {
            mirror_enabled: true,
            cursor: Some(saved_cursor),
            inventory: None,
            policy: None,
        })
        .await;
        let membership = test_membership(&url_match, None);
        let mut cp_store = CheckpointStore::new(root.clone(), url_match.clone());
        cp_store
            .save(
                Some(saved_cursor),
                &wrap_projects(&projects),
                &wrap_sessions(&sessions),
                true,
            )
            .await;

        let mut cp_reload = CheckpointStore::new(root.clone(), url_match.clone());
        let hydrated = cp_reload.load(&membership).await.unwrap();
        let client = membership.client().unwrap();
        let mut publisher = Publisher {
            client: &client,
            token: &membership.host_token,
            cursor: Some(hydrated.cursor),
            projects: wrap_projects(&hydrated.projects),
            sessions: wrap_sessions(&hydrated.sessions),
            settings: None,
            server_policy: MirrorSyncPolicy::default(),
            project_refresh: Instant::now(),
            catalog_dirty: true,
            project_records: Vec::new(),
            checkpoint: Some(cp_reload),
        };
        assert!(publisher.reconcile().await.unwrap());
        let sent_req = req_match.await.unwrap();
        assert!(
            sent_req.contains(&format!("cursor={saved_cursor}")),
            "expected saved cursor query param, got: {sent_req}"
        );
        assert_eq!(publisher.cursor, Some(saved_cursor));
        assert!(publisher.sessions["agent-1"].is_some());
        assert!(root.canonical_path().join(CHECKPOINT_FILE).exists());

        let rotated_cursor = Uuid::new_v4();
        let (url_rot, _req_rot) = spawn_mock_mirror_sync_server(MirrorSync {
            mirror_enabled: true,
            cursor: Some(rotated_cursor),
            inventory: Some(MirrorInventory {
                project_ids: Vec::new(),
                session_ids: vec!["agent-1".into()],
            }),
            policy: None,
        })
        .await;
        let rot_membership = test_membership(&url_rot, None);
        let rot_client = rot_membership.client().unwrap();
        let mut rot_publisher = Publisher {
            client: &rot_client,
            token: &rot_membership.host_token,
            cursor: Some(saved_cursor),
            projects: BTreeMap::new(),
            sessions: wrap_sessions(&sessions),
            settings: None,
            server_policy: MirrorSyncPolicy::default(),
            project_refresh: Instant::now(),
            catalog_dirty: false,
            project_records: Vec::new(),
            checkpoint: Some(CheckpointStore::new(root.clone(), url_rot)),
        };
        assert!(rot_publisher.reconcile().await.unwrap());
        assert_eq!(rot_publisher.cursor, Some(rotated_cursor));
        assert_eq!(rot_publisher.sessions.len(), 1);
        assert!(rot_publisher.sessions["agent-1"].is_none());
        assert!(!root.canonical_path().join(CHECKPOINT_FILE).exists());
    }

    #[tokio::test]
    async fn partial_publish_failure_marks_session_unknown_when_cursor_advanced() {
        let temp = tempfile::tempdir().unwrap();
        let root = test_root(temp.path());
        let server_url = "http://127.0.0.1:9999";
        let membership = test_membership(server_url, None);
        let client = membership.client().unwrap();
        let initial_cursor = Uuid::new_v4();
        let sessions = sample_sessions();
        let agent_item = sessions["agent-1"].as_ref().unwrap().item.clone();

        let mut publisher = Publisher {
            client: &client,
            token: &membership.host_token,
            cursor: Some(initial_cursor),
            projects: BTreeMap::new(),
            sessions: wrap_sessions(&sessions),
            settings: None,
            server_policy: MirrorSyncPolicy::default(),
            project_refresh: Instant::now(),
            catalog_dirty: false,
            project_records: Vec::new(),
            checkpoint: Some(CheckpointStore::new(root.clone(), server_url.into())),
        };

        let old_before = publisher.sessions.get_mut("agent-1").and_then(Option::take);
        assert!(
            publisher
                .finish_session_refresh(
                    "agent-1".into(),
                    agent_item.clone(),
                    Some(initial_cursor),
                    old_before,
                    Err("local read failed".into()),
                )
                .is_err()
        );
        assert!(publisher.sessions["agent-1"].is_some());
        assert!(!publisher.catalog_dirty);

        let old_partial = publisher.sessions.get_mut("agent-1").and_then(Option::take);
        let advanced_cursor = Uuid::new_v4();
        publisher.cursor = Some(advanced_cursor);
        assert!(
            publisher
                .finish_session_refresh(
                    "agent-1".into(),
                    agent_item,
                    Some(initial_cursor),
                    old_partial,
                    Err("history page failed".into()),
                )
                .is_err()
        );
        assert!(publisher.sessions["agent-1"].is_none());
        assert!(publisher.sessions["room-1"].is_some());
        assert!(publisher.catalog_dirty);

        publisher.persist_checkpoint(true).await;
        let mut reloaded = CheckpointStore::new(root, server_url.into());
        let cp = reloaded.load(&membership).await.unwrap();
        assert_eq!(cp.cursor, advanced_cursor);
        assert!(cp.sessions["agent-1"].is_none());
        assert!(cp.sessions["room-1"].is_some());
    }
}
