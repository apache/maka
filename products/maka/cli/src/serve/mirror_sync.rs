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
const SESSION_RETRY_BASE: Duration = Duration::from_secs(20);
const SESSION_RETRY_MAX: Duration = Duration::from_secs(300);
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
    Loaded {
        checkpoint: MirrorSyncCheckpoint,
        trimmed: bool,
    },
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
                Ok(mut checkpoint) => {
                    let mut trimmed = false;
                    for known in checkpoint.sessions.values_mut().flatten() {
                        if let Some(HistoryState::Agent(history)) = known.history.as_mut() {
                            trimmed |= history.trim_to_anchors();
                        }
                    }
                    CheckpointLoad::Loaded {
                        checkpoint,
                        trimmed,
                    }
                }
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
            CheckpointLoad::Loaded {
                checkpoint,
                trimmed,
            } if checkpoint.version == CHECKPOINT_VERSION
                && (checkpoint.server_key == self.server_key
                    || (membership.config_sync_key.is_none()
                        && membership
                            .server_urls
                            .iter()
                            .any(|url| url == &checkpoint.server_key))) =>
            {
                if !trimmed {
                    self.persisted_cursor = Some(checkpoint.cursor);
                    self.last_persisted = Some(Instant::now());
                }
                Some(checkpoint)
            }
            CheckpointLoad::Loaded { .. } => {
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
        supports_history_digests: false,
        reconciling: false,
        remote_history_digests: BTreeMap::new(),
        failed_sessions: BTreeMap::new(),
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
                        publisher.reset_local_state().await;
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
            // Do not persist a checkpoint when cancelled mid-tick: an in-flight session push
            // may have advanced self.cursor before updating self.sessions.
            None => return,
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

pub(super) enum SyncStepError {
    Session(HostError),
    Transport(HostError),
}

impl SyncStepError {
    fn into_host_error(self) -> HostError {
        match self {
            Self::Session(error) | Self::Transport(error) => error,
        }
    }
}

struct FailedSession {
    item: CatalogSession,
    approvals_revision: Option<u64>,
    attempts: u32,
    next_retry_at: Instant,
}

struct Publisher<'a> {
    client: &'a MakaServerClient,
    token: &'a str,
    cursor: Option<Uuid>,
    projects: BTreeMap<String, Option<Arc<MirrorProject>>>,
    sessions: BTreeMap<String, Option<Arc<KnownSession>>>,
    pub(super) supports_history_digests: bool,
    reconciling: bool,
    remote_history_digests: BTreeMap<String, String>,
    failed_sessions: BTreeMap<String, FailedSession>,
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
        self.supports_history_digests = status.supports_history_digests;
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
            self.remote_history_digests = inventory.history_digests;
            self.reconciling = !self.remote_history_digests.is_empty();
            self.failed_sessions.clear();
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
        self.reset_local_state().await;
        Ok(())
    }

    async fn reset_local_state(&mut self) {
        self.cursor = None;
        self.projects.clear();
        self.sessions.clear();
        self.reconciling = false;
        self.remote_history_digests.clear();
        self.failed_sessions.clear();
        self.clear_checkpoint().await;
    }

    async fn persist_checkpoint(&mut self, force: bool) {
        if self.reconciling {
            return;
        }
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
            self.failed_sessions
                .retain(|id, _| local_permitted.contains_key(id));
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
        let now = Instant::now();
        let retry_due = self
            .failed_sessions
            .values()
            .any(|failed| failed.next_retry_at <= now);
        self.catalog_dirty |= data_changed || settings_changed || !enabled || retry_due;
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
            self.failed_sessions
                .retain(|id, _| local_permitted.contains_key(id));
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
                        self.failed_sessions.remove(&item.session.session_id);
                        continue;
                    }
                    let session_id = item.session.session_id.clone();
                    let current_approvals_revision = if item.session.activity
                        == MirrorActivity::Waiting
                        && self.failed_sessions.contains_key(&session_id)
                    {
                        InteractionsStore::new(source.data.clone())
                            .pending(&session_id)
                            .await
                            .ok()
                            .map(|page| page.revision)
                    } else {
                        None
                    };
                    if self
                        .failed_sessions
                        .get(&session_id)
                        .is_some_and(|failed| {
                            failed.item == item
                                && failed.next_retry_at > now
                                && (item.session.activity != MirrorActivity::Waiting
                                    || failed.approvals_revision == current_approvals_revision)
                        })
                    {
                        continue;
                    }
                    let snapshot = item.clone();
                    match self.refresh_session(source, &mut agent_client, item).await {
                        Ok(()) => {
                            self.failed_sessions.remove(&session_id);
                            self.persist_checkpoint(false).await;
                        }
                        Err(SyncStepError::Transport(error)) => return Err(error),
                        Err(SyncStepError::Session(error)) => {
                            let approvals_revision =
                                if snapshot.session.activity == MirrorActivity::Waiting {
                                    InteractionsStore::new(source.data.clone())
                                        .pending(&session_id)
                                        .await
                                        .ok()
                                        .map(|page| page.revision)
                                } else {
                                    None
                                };
                            let attempts = self
                                .failed_sessions
                                .get(&session_id)
                                .filter(|failed| {
                                    failed.item == snapshot
                                        && failed.approvals_revision == approvals_revision
                                })
                                .map_or(1, |failed| failed.attempts.saturating_add(1));
                            let backoff = SESSION_RETRY_BASE
                                .saturating_mul(1u32 << (attempts - 1).min(4))
                                .min(SESSION_RETRY_MAX);
                            log::warn!(
                                "Maka Server mirror sync skipped failing session {session_id} (retry in {}s): {error}",
                                backoff.as_secs()
                            );
                            self.failed_sessions.insert(
                                session_id,
                                FailedSession {
                                    item: snapshot,
                                    approvals_revision,
                                    attempts,
                                    next_retry_at: Instant::now() + backoff,
                                },
                            );
                        }
                    }
                }
                Ok(())
            }
            .await;
            if let Some(mut client) = agent_client {
                let _ = client.close().await;
            }
            loop_result?;
            self.reconciling = false;
            self.remote_history_digests
                .retain(|id, _| self.failed_sessions.contains_key(id));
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
    ) -> Result<(), SyncStepError> {
        let id = item.session.session_id.clone();
        let cursor_before = self.cursor;
        // Retain the old read fences only while no partial delta has reached the server.
        let mut old = self.sessions.get_mut(&id).and_then(Option::take);
        match self
            .update_session(
                source,
                agent_client,
                &mut item,
                old.as_mut().map(Arc::make_mut),
            )
            .await
        {
            Ok(Some((history, approvals_revision))) => {
                self.remote_history_digests.remove(&id);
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
                self.remote_history_digests.remove(&id);
                self.sessions.remove(&id);
                self.catalog_dirty = true;
                Ok(())
            }
            Err(error) => {
                if self.cursor == cursor_before {
                    if let Some(slot) = self.sessions.get_mut(&id) {
                        *slot = old;
                    }
                } else {
                    // Partial deltas already advanced the server cursor; mark this session
                    // unknown so the next refresh or restart forces full reconciliation.
                    self.remote_history_digests.remove(&id);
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
    ) -> Result<Option<(Option<HistoryState>, Option<u64>)>, SyncStepError> {
        let id = &item.session.session_id;
        let previous_approvals = old.as_deref().and_then(|known| known.approvals_revision);
        let (approvals_revision, approvals) = if old.is_none()
            || item.session.activity == MirrorActivity::Waiting
            || old
                .as_deref()
                .is_some_and(|known| known.item.session.pending_approvals_count != 0)
        {
            approvals(source, id, previous_approvals)
                .await
                .map_err(SyncStepError::Session)?
        } else {
            (None, None)
        };
        item.session.pending_approvals_count =
            match &approvals {
                Some(snapshot) => snapshot.entries.len().try_into().map_err(
                    |error: std::num::TryFromIntError| SyncStepError::Session(error.into()),
                )?,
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
        if !source.permits(id).await.map_err(SyncStepError::Transport)? {
            self.remove_session(id)
                .await
                .map_err(SyncStepError::Transport)?;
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
            .await
            .map_err(SyncStepError::Transport)?;
        }
        let history = if needs_history {
            let previous = old.and_then(|known| known.history.as_mut());
            let remote_digest = if previous.is_none() {
                self.remote_history_digests.get(id).cloned()
            } else {
                None
            };
            match self
                .history(
                    source,
                    agent_client,
                    &item.session,
                    previous,
                    remote_digest.as_deref(),
                )
                .await?
            {
                HistoryUpdate::Published(state) => Some(state),
                HistoryUpdate::Unchanged => None,
                HistoryUpdate::Excluded => {
                    self.remove_session(id)
                        .await
                        .map_err(SyncStepError::Transport)?;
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
                self.remote_history_digests.remove(id);
                self.failed_sessions.remove(id);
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
    query_step(client, method, input)
        .await
        .map_err(SyncStepError::into_host_error)
}

pub(super) async fn query_step<T: DeserializeOwned>(
    client: &Client,
    method: &str,
    input: Value,
) -> Result<T, SyncStepError> {
    let mut call = client
        .call(ENDPOINT, method.into(), input, Default::default())
        .await
        .map_err(|error| SyncStepError::Transport(error.into()))?;
    call.start()
        .await
        .map_err(|error| SyncStepError::Transport(error.into()))?;
    match call
        .receive()
        .await
        .map_err(|error| SyncStepError::Transport(error.into()))?
    {
        Reply::Finished { result, cleanup } => {
            cleanup.map_err(|error| SyncStepError::Transport(error.into()))?;
            let value = result.map_err(|error| SyncStepError::Session(error.into()))?;
            serde_json::from_value(value).map_err(|error| SyncStepError::Session(error.into()))
        }
        Reply::Aborted { reason, cleanup } => {
            cleanup.map_err(|error| SyncStepError::Transport(error.into()))?;
            Err(SyncStepError::Session(reason.into()))
        }
        _ => {
            call.close()
                .await
                .map_err(|error| SyncStepError::Transport(error.into()))?;
            Err(SyncStepError::Transport(
                format!("unexpected reply for Agent {method}").into(),
            ))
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

        // Oversized legacy checkpoints (>2 anchors) are trimmed on load and flushed on next save.
        let mut bloated_sessions = sample_sessions();
        if let Some(Some(known)) = bloated_sessions.get_mut("agent-1")
            && let Some(HistoryState::Agent(history)) = known.history.as_mut()
        {
            let base = history.checkpoints.values().next().unwrap().clone();
            for seq in 10u64..20 {
                history.checkpoints.insert(seq, base.clone());
            }
            assert!(history.checkpoints.len() > 2);
        }
        let bloated_arc = wrap_sessions(&bloated_sessions);
        let mut writer = CheckpointStore::new(root.clone(), server_key.clone());
        writer
            .save(Some(cursor2), &projects_arc, &bloated_arc, true)
            .await;

        let mut trimmed_loader = CheckpointStore::new(root.clone(), server_key.clone());
        let trimmed = trimmed_loader
            .load(&membership)
            .await
            .expect("expected trimmed legacy checkpoint");
        assert_eq!(trimmed_loader.persisted_cursor, None);
        let Some(Some(known)) = trimmed.sessions.get("agent-1") else {
            panic!("missing agent-1");
        };
        let Some(HistoryState::Agent(history)) = known.history.as_ref() else {
            panic!("missing agent history");
        };
        assert_eq!(history.checkpoints.len(), 2);
        assert_eq!(
            history.checkpoints.keys().copied().collect::<Vec<_>>(),
            vec![19, 42]
        );
        let trimmed_arc = wrap_sessions(&trimmed.sessions);
        trimmed_loader
            .save(Some(cursor2), &projects_arc, &trimmed_arc, false)
            .await;
        assert_eq!(trimmed_loader.persisted_cursor, Some(cursor2));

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
}
