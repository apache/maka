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

//! Agent catalog reads join Root metadata and Agent indexes in one snapshot.
//! User read/provenance decisions have their own immutable canonical journal.
use crate::{session_history::HistoryCut, store::invalid};
use maka_agent_facts::{durable::*, room::RoomParticipantActivity, session::Lineage};
use maka_event_log::{
    StoreError,
    connection::Query,
    root_store::DataWriter,
    sessions::{CatalogFilter, CatalogScope, SessionRecord},
    writeback::{Notification, Prepared, Statement},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

const CATALOG_SCHEMA_VERSION: u32 = 1;

fn sqlite_integer(value: u64) -> Result<i64, StoreError> {
    i64::try_from(value).map_err(|_| invalid("catalog integer exceeds SQLite range"))
}
fn unsigned_integer(value: i64) -> Result<u64, StoreError> {
    u64::try_from(value).map_err(|_| invalid("negative stored catalog integer"))
}

mod composition;
pub use composition::ControlledStatement;
mod index;
mod planned;
mod query;
pub(crate) use index::{
    fact_message, has_unknown_effects, index_batch, index_fact, index_run, refresh_activity_at,
    refresh_snapshot_activity, run_status,
};
pub use index::{mark_archived_worker_read_in_tx, mark_worker_run_read_in_tx};
pub use planned::PlannedCatalog;
pub(crate) use planned::SourceSummary;
pub(crate) use query::{member_activity_sql, read_member_activity, records_in_snapshot};

pub fn promote_to_conversations(
    c: &Connection,
    session: &str,
    source_room: Option<(&str, &str)>,
) -> Result<bool, StoreError> {
    let (root, room) = source_room.unzip();
    let changed = c
        .prepare_cached(
            "UPDATE session_control SET configuration=json_remove(configuration,'$.homeRoom')
             WHERE id=?1 AND json_extract(configuration,'$.homeRoom') IS NOT NULL
               AND (?2 IS NULL OR NOT EXISTS (
                   SELECT 1 FROM agent_joined_remote_rooms j
                   WHERE j.membership_id=json_extract(session_control.configuration,'$.homeRoom.membershipId')
                     AND j.home_root_id=?2 AND j.room_id=?3
               ))",
        )?
        .execute(params![session, root, room])?
        != 0;
    if changed {
        maka_event_log::sessions::advance_revision(c, session)?;
    }
    Ok(changed)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub enum ActivityFilter {
    #[default]
    All,
    NeedsYou,
    Active,
    ActiveOrUnread,
}
#[derive(Clone, Debug, Serialize)]
pub struct Filter {
    pub base: CatalogFilter,
    pub activity: ActivityFilter,
    pub room: Option<bool>,
    pub side: SideQuestions,
    pub exclude_incognito: bool,
    pub grouped_only: bool,
    /// Leave out conversations a schedule started; the schedule keeps their history.
    pub exclude_scheduled: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomeRoom {
    pub session_id: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionMetadata {
    pub id: String,
    pub is_room: bool,
    pub home_room: Option<HomeRoom>,
    pub title: String,
    pub workspace_path: Option<String>,
    pub parent_session_id: Option<String>,
    pub ancestor_ids: Vec<String>,
    pub archived: bool,
}
/// Which sessions a read keeps with respect to side questions.
#[derive(Clone, Debug, Serialize)]
pub enum SideQuestions {
    /// Side questions and other sessions alike.
    Any,
    /// Leave out side questions whose parent conversation still exists,
    /// except while one waits for the user. One whose parent was removed is
    /// listed as an ordinary conversation.
    Hidden,
    /// Only the side questions of this parent.
    Of(String),
}
#[derive(Clone, Debug)]
pub enum Position {
    Start,
    At(String),
    After(String),
    Before(String),
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadState {
    pub has_unread: bool,
    #[serde(default)]
    pub unread_count: u64,
    pub last_read_message_id: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub recorded_at: u64,
    pub preview: Option<String>,
    pub tail_message_id: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunStatus {
    pub run: RunId,
    pub terminal: Option<Terminal>,
    pub stopped: bool,
    pub blocked: bool,
    pub unknown_effects: bool,
    pub cleanup_pending: bool,
    pub late_sequence: u64,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub latest: Option<RunStatus>,
    pub working: bool,
    pub blocked: bool,
    pub unknown_effects: bool,
    pub cleanup_pending: bool,
    pub late_evidence: bool,
    pub pending_interaction_since: Option<u64>,
}
#[derive(Clone, Debug)]
pub struct Record {
    pub metadata: SessionRecord,
    pub is_room: bool,
    pub home_room: Option<HomeRoom>,
    pub room_activity: RoomParticipantActivity,
    pub room_agents: Option<u32>,
    pub room_revision: Option<u64>,
    pub muted: bool,
    pub has_active_children: bool,
    pub baka_chat: Option<bool>,
    pub ancestor_ids: Vec<String>,
    pub parent_title: Option<String>,
    pub group_id: Option<String>,
    pub control_revision: u64,
    pub status: Status,
    pub read_state: ReadState,
    pub last_message: Option<Message>,
    pub lineage: Option<Lineage>,
}
#[derive(Clone, Debug)]
pub struct Page {
    pub revision: String,
    pub sessions: Vec<Record>,
    pub pending_session_count: u64,
    pub total_count: Option<u64>,
    pub next_cursor: Option<String>,
    pub previous_cursor: Option<String>,
}
#[derive(Clone, Debug)]
pub struct IdPage {
    pub revision: String,
    pub sessions: Vec<Record>,
    pub next_after_id: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ControlEdit {
    EstablishLineage {
        lineage: Lineage,
        source: HistoryCut,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ControlCommand {
    pub id: FactId,
    pub at: UnixMillis,
    pub expected_revision: u64,
    pub edit: ControlEdit,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[expect(
    clippy::large_enum_variant,
    reason = "Catalog facts are serialized individually; keep lineage payloads inline"
)]
enum Event {
    ReadThrough {
        message_id: Option<String>,
        through_sequence: u64,
    },
    LineageEstablished {
        lineage: Lineage,
        source: HistoryCut,
    },
}
#[derive(Clone)]
pub struct SessionCatalog {
    data: DataWriter,
    owner: RunOwner,
    id_prefix: String,
    stop: Option<tokio_util::sync::CancellationToken>,
}
impl SessionCatalog {
    pub fn new(data: DataWriter, owner: RunOwner, id_prefix: String) -> Result<Self, StoreError> {
        maka_agent_facts::interaction::entity_id(&id_prefix).map_err(invalid)?;
        if owner.deployment.is_nil() {
            return Err(invalid("nil catalog deployment"));
        }
        Ok(Self {
            data,
            owner,
            id_prefix,
            stop: None,
        })
    }
    pub fn with_cancellation(mut self, stop: tokio_util::sync::CancellationToken) -> Self {
        self.stop = Some(stop);
        self
    }
    pub async fn revision(
        &self,
        scope: CatalogScope,
        filter: Filter,
    ) -> Result<String, StoreError> {
        self.data
            .query(ReadRevision {
                catalog: self.clone(),
                scope,
                filter,
            })
            .await
    }
    pub async fn structure_revision(
        &self,
        scope: CatalogScope,
        filter: Filter,
    ) -> Result<String, StoreError> {
        self.data
            .query(ReadStructureRevision {
                catalog: self.clone(),
                scope,
                filter,
            })
            .await
    }
    pub async fn page(
        &self,
        scope: CatalogScope,
        expected_revision: Option<String>,
        position: Position,
        filter: Filter,
        limit: u32,
    ) -> Result<Page, StoreError> {
        crate::session_history::snapshot::run_with_snapshot_rebuild(self.stop.as_ref(), || {
            self.data.query(ReadPage {
                catalog: self.clone(),
                scope: scope.clone(),
                expected_revision: expected_revision.clone(),
                position: position.clone(),
                filter: filter.clone(),
                limit,
            })
        })
        .await
    }
    pub(crate) fn id_scan_scope_and_filter(id_prefix: Option<String>) -> (CatalogScope, Filter) {
        let scope = match id_prefix {
            Some(prefix) => CatalogScope::IdPrefix(prefix),
            None => CatalogScope::Profile,
        };
        let filter = Filter {
            base: CatalogFilter {
                roots_only: false,
                archived_only: false,
                include_archived: true,
            },
            activity: ActivityFilter::All,
            room: None,
            side: SideQuestions::Any,
            exclude_incognito: false,
            grouped_only: false,
            exclude_scheduled: false,
        };
        (scope, filter)
    }
    pub async fn revision_by_id(&self, id_prefix: Option<String>) -> Result<String, StoreError> {
        let (scope, filter) = Self::id_scan_scope_and_filter(id_prefix);
        self.revision(scope, filter).await
    }
    pub async fn page_by_id(
        &self,
        id_prefix: Option<String>,
        expected_revision: Option<String>,
        after_id: Option<String>,
        limit: u32,
    ) -> Result<IdPage, StoreError> {
        crate::session_history::snapshot::run_with_snapshot_rebuild(self.stop.as_ref(), || {
            self.data.query(ReadPageById {
                catalog: self.clone(),
                id_prefix: id_prefix.clone(),
                expected_revision: expected_revision.clone(),
                after_id: after_id.clone(),
                limit,
            })
        })
        .await
    }
    /// O(1) primary-key lookup of a session's stored lineage in `agent_catalog_controls`.
    pub async fn lineage(&self, session: &str) -> Result<Option<Lineage>, StoreError> {
        self.check_session(session)?;
        self.data
            .query(ReadLineage {
                catalog: self.clone(),
                session: session.to_owned(),
            })
            .await
    }
    pub async fn record(&self, session: &str) -> Result<Option<Record>, StoreError> {
        self.check_session(session)?;
        crate::session_history::snapshot::run_with_snapshot_rebuild(self.stop.as_ref(), || {
            self.data.query(ReadRecord {
                catalog: self.clone(),
                session: session.to_owned(),
            })
        })
        .await
    }
    pub async fn metadata_batch(
        &self,
        session_ids: Vec<String>,
    ) -> Result<Vec<SessionMetadata>, StoreError> {
        for session in &session_ids {
            self.check_session(session)?;
        }
        self.data
            .query(ReadMetadataBatch {
                catalog: self.clone(),
                session_ids,
            })
            .await
    }
    pub fn record_in_tx(
        &self,
        c: &Connection,
        session: &str,
    ) -> Result<Option<Record>, StoreError> {
        self.check_session(session)?;
        Ok(query::records_in_snapshot(c, self, &[session.to_owned()])
            .map_err(|error| {
                error.into_store("snapshot catalog index is unavailable; cold rebuild required")
            })?
            .into_iter()
            .next())
    }
    pub fn mark_read_in_tx(
        &self,
        c: &Connection,
        session: &str,
        id: FactId,
        at: UnixMillis,
        expected_message_id: Option<&str>,
    ) -> Result<Option<(Record, bool)>, StoreError> {
        index::mark_read(c, self, session, id, at, expected_message_id)
    }
    pub fn control_statement(&self, session: String, command: ControlCommand) -> ControlStatement {
        ControlStatement(self.clone(), session, command)
    }
    pub async fn apply(&self, session: String, command: ControlCommand) -> Result<u64, StoreError> {
        self.data
            .write(self.control_statement(session, command))
            .await
    }
    pub async fn rebuild(&self, session: String) -> Result<(), StoreError> {
        self.data.write(Rebuild(self.clone(), session)).await
    }
    fn owner_key(&self) -> Result<String, StoreError> {
        Ok(serde_json::to_string(&self.owner)?)
    }
    fn check_session(&self, session: &str) -> Result<(), StoreError> {
        maka_agent_facts::interaction::entity_id(session).map_err(invalid)?;
        if !session.starts_with(&self.id_prefix) {
            return Err(invalid("foreign catalog session"));
        }
        Ok(())
    }
}
struct ReadLineage {
    catalog: SessionCatalog,
    session: String,
}
impl Query for ReadLineage {
    type Output = Option<Lineage>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let owner = self.catalog.owner_key()?;
        let raw: Option<Option<String>> = c
            .prepare_cached(
                "SELECT lineage FROM agent_catalog_controls WHERE owner=?1 AND session=?2",
            )?
            .query_row(params![owner, self.session], |row| row.get(0))
            .optional()?;
        raw.flatten()
            .map(|json| serde_json::from_str(&json).map_err(StoreError::from))
            .transpose()
    }
}
struct ReadRecord {
    catalog: SessionCatalog,
    session: String,
}
impl Query for ReadRecord {
    type Output = crate::session_history::snapshot::IndexedRead<Option<Record>>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        query::record(c, self)
    }
}
struct ReadMetadataBatch {
    catalog: SessionCatalog,
    session_ids: Vec<String>,
}
impl Query for ReadMetadataBatch {
    type Output = Vec<SessionMetadata>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        query::metadata_batch(c, &self.catalog, &self.session_ids)
    }
}
struct ReadRevision {
    catalog: SessionCatalog,
    scope: CatalogScope,
    filter: Filter,
}
impl Query for ReadRevision {
    type Output = String;
    fn execute(self, c: &Connection) -> Result<String, StoreError> {
        query::revision(c, &self.catalog, &self.scope, &self.filter)
    }
}
struct ReadStructureRevision {
    catalog: SessionCatalog,
    scope: CatalogScope,
    filter: Filter,
}
impl Query for ReadStructureRevision {
    type Output = String;
    fn execute(self, c: &Connection) -> Result<String, StoreError> {
        query::structure_revision(c, &self.catalog, &self.scope, &self.filter)
    }
}
struct ReadPage {
    catalog: SessionCatalog,
    scope: CatalogScope,
    expected_revision: Option<String>,
    position: Position,
    filter: Filter,
    limit: u32,
}
impl Query for ReadPage {
    type Output = crate::session_history::snapshot::IndexedRead<Page>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        query::page(c, self)
    }
}
struct ReadPageById {
    catalog: SessionCatalog,
    id_prefix: Option<String>,
    expected_revision: Option<String>,
    after_id: Option<String>,
    limit: u32,
}
impl Query for ReadPageById {
    type Output = crate::session_history::snapshot::IndexedRead<IdPage>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        query::page_by_id(c, self)
    }
}
pub struct ControlStatement(SessionCatalog, String, ControlCommand);
impl Statement for ControlStatement {
    type Value = u64;
    type Output = u64;
    fn execute(&self, c: &Connection) -> Result<Prepared<u64>, StoreError> {
        let (value, changed) = index::control(c, &self.0, &self.1, self.2.clone())?;
        Ok(Prepared {
            value,
            changed,
            notification: Notification::METADATA.with_sessions([self.1.clone()]),
        })
    }
    fn committed(value: u64) -> u64 {
        value
    }
    fn isolated_rejection(e: &StoreError) -> bool {
        matches!(
            e,
            StoreError::InvalidTransition(_)
                | StoreError::EventConflict
                | StoreError::RevisionConflict { .. }
                | StoreError::SessionNotFound
        )
    }
}
struct Rebuild(SessionCatalog, String);
impl Statement for Rebuild {
    type Value = ();
    type Output = ();
    fn execute(&self, c: &Connection) -> Result<Prepared<()>, StoreError> {
        index::rebuild(c, &self.0, &self.1)?;
        Ok(Prepared {
            value: (),
            changed: true,
            notification: Notification::METADATA.with_sessions([self.1.clone()]),
        })
    }
    fn committed(_: ()) {}
    fn isolated_rejection(e: &StoreError) -> bool {
        matches!(
            e,
            StoreError::InvalidTransition(_) | StoreError::EventConflict
        )
    }
}

const PROGRESS_SQL: &str = "SELECT max(
    COALESCE((SELECT sequence FROM agent_catalog_messages WHERE owner=?1 AND session=?2 ORDER BY sequence DESC LIMIT 1),0),
    COALESCE((SELECT terminal_sequence FROM agent_catalog_sessions WHERE owner=?1 AND session=?2),0)),
    COALESCE((SELECT revision FROM agent_queue_heads WHERE session=?2),0)";

pub struct SessionProgress {
    pub record: Record,
    pub output_sequence: u64,
    pub queue_revision: u64,
    pub queued: bool,
    pub held: bool,
}

struct ReadProgress {
    catalog: SessionCatalog,
    sessions: Vec<String>,
}

impl SessionCatalog {
    pub async fn progress(
        &self,
        sessions: Vec<String>,
    ) -> Result<Vec<SessionProgress>, StoreError> {
        crate::session_history::snapshot::run_with_snapshot_rebuild(self.stop.as_ref(), || {
            self.data.query(ReadProgress {
                catalog: self.clone(),
                sessions: sessions.clone(),
            })
        })
        .await
    }
}

impl Query for ReadProgress {
    type Output = crate::session_history::snapshot::IndexedRead<Vec<SessionProgress>>;

    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        use crate::session_history::snapshot::{IndexedRead, IndexedReadError};
        let records = match query::records_in_snapshot(c, &self.catalog, &self.sessions) {
            Ok(records) => records,
            Err(IndexedReadError::NeedsRebuild(stale)) => {
                return Ok(IndexedRead::NeedsRebuild(stale));
            }
            Err(IndexedReadError::Store(error)) => return Err(error),
        };
        let owner = self.catalog.owner_key()?;
        let mut stmt = c.prepare_cached(
            &format!("{PROGRESS_SQL},
                EXISTS(SELECT 1 FROM agent_queue_items WHERE session=?2 AND state='pending' AND lane<>'held'),
                EXISTS(SELECT 1 FROM agent_queue_items WHERE ?3 AND session=?2 AND state='pending' AND lane='held')"),
        )?;
        let mut result = Vec::with_capacity(records.len());
        for record in records {
            let id = &record.metadata.id;
            let stopped = record.status.latest.as_ref().is_some_and(|run| run.stopped);
            let (output_sequence, queue_revision, queued, held) = stmt
                .query_row(params![owner, id, stopped], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })?;
            result.push(SessionProgress {
                record,
                output_sequence,
                queue_revision,
                queued,
                held,
            });
        }
        Ok(IndexedRead::Ready(result))
    }
}

pub struct SessionUpdate {
    pub queue_revision: u64,
    pub finished: Option<(RunId, Terminal)>,
    pub user_preview: Option<maka_agent_facts::message::WorkUserProgress>,
}

struct ReadUpdates {
    after: std::collections::BTreeMap<String, u64>,
}

impl SessionCatalog {
    pub async fn updates(
        &self,
        after: std::collections::BTreeMap<String, u64>,
    ) -> Result<std::collections::BTreeMap<String, SessionUpdate>, StoreError> {
        for id in after.keys() {
            self.check_session(id)?;
        }
        self.data.query(ReadUpdates { after }).await
    }
}

impl Query for ReadUpdates {
    type Output = std::collections::BTreeMap<String, SessionUpdate>;

    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let mut runs = crate::sql::latest_runs(c, self.after.keys().cloned().collect())?;
        let mut stmt = c.prepare_cached(
            "SELECT COALESCE((SELECT revision FROM agent_queue_heads WHERE session=?1),0)",
        )?;
        let mut updates = std::collections::BTreeMap::new();
        for (id, after) in self.after {
            let queue_revision = stmt.query_row([&id], |r| r.get(0))?;
            let user_preview = if queue_revision > after {
                crate::queue::delivered_user_preview(c, &id, after)?
            } else {
                None
            };
            let finished = runs
                .remove(&id)
                .and_then(|run| run.terminal.map(|terminal| (run.run, terminal)));
            updates.insert(
                id,
                SessionUpdate {
                    queue_revision,
                    finished,
                    user_preview,
                },
            );
        }
        Ok(updates)
    }
}
