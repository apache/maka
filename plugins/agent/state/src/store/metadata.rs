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

use super::{Store, invalid};
use crate::{
    external_effects::ExternalEffect,
    external_publication,
    fold::{self, Attempt, ExternalTask, Tool},
};
use maka_agent_facts::operation::RecordedReceipt as Receipt;
use maka_agent_facts::{cells::CellView, durable::*, external_publication::ExternalPublicationKey};
use maka_event_log::{StoreError, connection::Query, root_store::DataWriter};
use maka_plugin_core::operation::OperationCleanup;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, de::DeserializeOwned};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug)]
pub struct NotificationState {
    pub session_id: String,
    pub stopped: bool,
    pub terminal: Option<Terminal>,
    pub attention: Option<NotificationAttention>,
}

#[derive(Debug)]
pub enum NotificationAttention {
    Interaction { request: String },
    Authority { blocker: BlockerId },
}

impl Store {
    /// Read only the indexed state needed by background notifications, once per Run.
    pub async fn notification_states(
        &self,
        owner: RunOwner,
        runs: BTreeSet<RunId>,
    ) -> Result<BTreeMap<RunId, NotificationState>, StoreError> {
        validate_owner(&owner)?;
        self.data.query(NotificationStates(owner, runs)).await
    }
    /// All pending interaction request IDs for each live Run, in the same
    /// `(created_at, request)` order as `notification_states`.
    pub async fn pending_interaction_requests(
        &self,
        owner: RunOwner,
        runs: BTreeSet<RunId>,
    ) -> Result<BTreeMap<RunId, Vec<String>>, StoreError> {
        validate_owner(&owner)?;
        self.data
            .query(PendingInteractionRequests(owner, runs))
            .await
    }
    /// Counts admitted operations, not the queue messages aggregated into each operation.
    pub async fn external_steering_admitted_batches(
        &self,
        execution: ExecutionIdentity,
        task: ExternalTaskId,
    ) -> Result<u64, StoreError> {
        self.data
            .query_barrier(ExternalSteeringAdmittedBatches { execution, task })
            .await
    }

    pub async fn latest_message_backend(
        &self,
        owner: RunOwner,
        session: String,
    ) -> Result<Option<(RunId, BackendSpec)>, StoreError> {
        validate_owner(&owner)?;
        if session.is_empty() {
            return Err(invalid("missing message backend session"));
        }
        self.data
            .query_barrier(LatestMessageBackend(owner, session))
            .await
    }

    /// Frozen durable references only. The Native catalog owner must separately
    /// protect snapshots acquired in memory across this read and its final GC.
    pub async fn referenced_mcp_revisions(
        &self,
        owner: RunOwner,
    ) -> Result<BTreeSet<String>, StoreError> {
        validate_owner(&owner)?;
        self.data.query_barrier(ReferencedMcpRevisions(owner)).await
    }
}

struct NotificationStates(RunOwner, BTreeSet<RunId>);
impl Query for NotificationStates {
    type Output = BTreeMap<RunId, NotificationState>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let mut statement = c.prepare_cached(RUN_STATES_SQL)?;
        let mut rows = statement.query([serde_json::to_string(&self.1)?])?;
        let mut states = BTreeMap::new();
        while let Some(row) = rows.next()? {
            let Some(state) = run_state(row, &self.0)? else {
                continue;
            };
            states.insert(
                state.run,
                NotificationState {
                    session_id: state.metadata.session_id,
                    stopped: state.stopped,
                    terminal: state.terminal,
                    attention: None,
                },
            );
        }
        let pending: BTreeMap<_, _> = states
            .iter()
            .filter(|(_, state)| !state.stopped && state.terminal.is_none())
            .map(|(run, state)| (run, &state.session_id))
            .collect();
        // Keep the outer lookup on pending requests, independent of answered history.
        let mut statement = c.prepare_cached(
            "SELECT wanted.key,
                (SELECT p.request FROM agent_interaction_pending p
                    CROSS JOIN agent_interaction_requests q ON q.request=p.request
                    WHERE p.session=wanted.value AND q.run=wanted.key
                    ORDER BY p.created_at,p.request LIMIT 1),
                (SELECT key FROM agent_blockers WHERE run=wanted.key AND pending=1
                    AND json_extract(body,'$.reason.kind')='current_authority_unavailable'
                    AND json_extract(body,'$.decision') IS NULL
                    AND json_extract(body,'$.resolvedBy') IS NULL ORDER BY key LIMIT 1)
             FROM json_each(?1) wanted",
        )?;
        let mut rows = statement.query([serde_json::to_string(&pending)?])?;
        while let Some(row) = rows.next()? {
            let run = run_id(row.get(0)?)?;
            let interaction: Option<String> = row.get(1)?;
            let authority: Option<String> = row.get(2)?;
            let attention = match (interaction, authority) {
                (Some(request), _) => Some(NotificationAttention::Interaction { request }),
                (_, Some(blocker)) => Some(NotificationAttention::Authority {
                    blocker: BlockerId::try_from(
                        uuid::Uuid::parse_str(&blocker)
                            .map_err(|_| invalid("invalid authority blocker id"))?,
                    )
                    .map_err(invalid)?,
                }),
                _ => None,
            };
            states.get_mut(&run).expect("requested Run").attention = attention;
        }
        Ok(states)
    }
}

struct PendingInteractionRequests(RunOwner, BTreeSet<RunId>);
impl Query for PendingInteractionRequests {
    type Output = BTreeMap<RunId, Vec<String>>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let mut statement = c.prepare_cached(RUN_STATES_SQL)?;
        let mut rows = statement.query([serde_json::to_string(&self.1)?])?;
        let mut pending = BTreeMap::new();
        while let Some(row) = rows.next()? {
            let Some(state) = run_state(row, &self.0)? else {
                continue;
            };
            if !state.stopped && state.terminal.is_none() {
                pending.insert(state.run, state.metadata.session_id);
            }
        }
        if pending.is_empty() {
            return Ok(BTreeMap::new());
        }
        let mut statement = c.prepare_cached(
            "SELECT wanted.key, p.request
             FROM json_each(?1) wanted
             CROSS JOIN agent_interaction_pending p
             CROSS JOIN agent_interaction_requests q ON q.request=p.request
             WHERE p.session=wanted.value AND q.run=wanted.key
             ORDER BY p.created_at, p.request",
        )?;
        let mut rows = statement.query([serde_json::to_string(&pending)?])?;
        let mut requests: BTreeMap<RunId, Vec<String>> = BTreeMap::new();
        while let Some(row) = rows.next()? {
            requests
                .entry(run_id(row.get(0)?)?)
                .or_default()
                .push(row.get(1)?);
        }
        Ok(requests)
    }
}

fn validate_owner(owner: &RunOwner) -> Result<(), StoreError> {
    if owner.deployment.is_nil() {
        return Err(invalid("missing metadata owner"));
    }
    owner
        .namespace
        .validate()
        .map_err(|e| invalid(e.to_string()))
}

// A read projection of small canonical fields, never a second executable RunSpec.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Metadata {
    schema_version: u32,
    owner: RunOwner,
    session_id: String,
    origin: RunOrigin,
    trigger: Trigger,
    mcp_revision: Option<String>,
}
fn metadata(body: &str, owner: &RunOwner, session: &str) -> Result<Metadata, StoreError> {
    let value: Metadata = serde_json::from_str(body)?;
    if value.schema_version != SCHEMA_VERSION
        || &value.owner != owner
        || value.session_id != session
    {
        return Err(invalid(
            "canonical metadata differs from its owner/session/schema",
        ));
    }
    Ok(value)
}
fn run_metadata(row: &Row<'_>, owner: &RunOwner) -> Result<Metadata, StoreError> {
    if row.get::<_, u32>(1)? != SCHEMA_VERSION
        || serde_json::from_str::<RunOwner>(&row.get::<_, String>(2)?)? != *owner
    {
        return Err(invalid("RunSpec index differs from its owner/schema"));
    }
    metadata(&row.get::<_, String>(4)?, owner, &row.get::<_, String>(3)?)
}
fn run_id(value: String) -> Result<RunId, StoreError> {
    Ok(serde_json::from_value(serde_json::Value::String(value))?)
}

struct ExternalSteeringAdmittedBatches {
    execution: ExecutionIdentity,
    task: ExternalTaskId,
}
impl Query for ExternalSteeringAdmittedBatches {
    type Output = u64;
    fn execute(self, c: &Connection) -> Result<u64, StoreError> {
        let mut statement = c.prepare_cached(
            "SELECT run,schema_version,owner,session,
             json_object('schemaVersion',json_extract(spec_doc,'$.schemaVersion'),
                         'owner',json_extract(spec_doc,'$.owner'),
                         'sessionId',json_extract(spec_doc,'$.sessionId'),
                         'origin',json_extract(spec_doc,'$.origin'),
                         'trigger',json_extract(spec_doc,'$.trigger'),
                         'mcpRevision',json_extract(spec_doc,'$.mcpRevision')),
             json_extract(spec_doc,'$.turnId'),r_schema_version,r_owner,r_session,r_local,
             ext_task,ext_admitted,steering_count,json_extract(spec_doc,'$.backend.kind')
             FROM (
               SELECT s.run,s.schema_version,s.owner,s.session,
                 jsonb(maka_content_text(b.payload,b.encoding)) AS spec_doc,
                 r.schema_version AS r_schema_version,r.owner AS r_owner,r.session AS r_session,r.local AS r_local,
                 json_extract(r.external,'$.task') AS ext_task,json_extract(r.external,'$.admitted') AS ext_admitted,
                 (SELECT COUNT(*) FROM agent_external_steering e
                  WHERE e.run=s.run AND e.task=?2 AND e.admitted_fact IS NOT NULL) AS steering_count
               FROM agent_run_specs s JOIN contents b ON b.id=s.spec_content_id
               JOIN agent_runs r ON r.run=s.run WHERE s.run=?1
             )",
        )?;
        let mut rows = statement.query(params![
            self.execution.run_id.to_string(),
            self.task.to_string()
        ])?;
        let row = rows
            .next()?
            .ok_or_else(|| invalid("original external steering Run is absent"))?;
        let owner: RunOwner = serde_json::from_str(&row.get::<_, String>(2)?)?;
        validate_owner(&owner)?;
        let spec = run_metadata(row, &owner)?;
        if spec.session_id != self.execution.session_id
            || row.get::<_, String>(5)? != self.execution.turn_id
            || !matches!(spec.origin, RunOrigin::Local)
            || row.get::<_, u32>(6)? != crate::sql::HEADER_SCHEMA_VERSION
            || serde_json::from_str::<RunOwner>(&row.get::<_, String>(7)?)? != owner
            || row.get::<_, String>(8)? != self.execution.session_id
            || !row.get::<_, bool>(9)?
            || row.get::<_, Option<String>>(10)?.as_deref() != Some(self.task.to_string().as_str())
            || row.get::<_, Option<bool>>(11)? != Some(true)
            || row.get::<_, String>(13)? != "executor"
        {
            return Err(invalid(
                "external steering proof differs from its original admitted Run/Task",
            ));
        }
        u64::try_from(row.get::<_, i64>(12)?)
            .map_err(|_| invalid("negative admitted external steering batch count"))
    }
}

struct LatestMessageBackend(RunOwner, String);
impl Query for LatestMessageBackend {
    type Output = Option<(RunId, BackendSpec)>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        latest_message_backend(c, &self.0, &self.1)
    }
}

pub(crate) fn latest_message_backend(
    c: &Connection,
    owner: &RunOwner,
    session: &str,
) -> Result<Option<(RunId, BackendSpec)>, StoreError> {
    let mut statement = c.prepare_cached(
        "WITH latest AS MATERIALIZED (
           SELECT k.run,s.schema_version,s.owner,s.session,
                  CASE WHEN b.id IS NOT NULL THEN jsonb(maka_content_text(b.payload,b.encoding)) END AS doc
           FROM agent_catalog_runs k LEFT JOIN agent_run_specs s ON s.run=k.run
           LEFT JOIN contents b ON b.id=s.spec_content_id
           WHERE k.owner=? AND k.session=? AND k.message_backend=1
           ORDER BY k.admission_sequence DESC LIMIT 1)
         SELECT run,schema_version,owner,session,
                json_object('schemaVersion',doc->'$.schemaVersion','owner',doc->'$.owner',
                            'sessionId',doc->'$.sessionId','origin',doc->'$.origin',
                            'trigger',doc->'$.trigger','mcpRevision',doc->'$.mcpRevision'),
                doc->'$.backend' FROM latest",
    )?;
    let mut rows = statement.query(params![serde_json::to_string(owner)?, session])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let spec = run_metadata(row, owner)?;
    if spec.session_id != session
        || !matches!(spec.origin, RunOrigin::Local)
        || !matches!(
            spec.trigger,
            Trigger::Message { .. } | Trigger::CheckpointHandoff { .. }
        )
    {
        return Err(invalid(
            "message backend index differs from canonical RunSpec",
        ));
    }
    Ok(Some((
        run_id(row.get(0)?)?,
        serde_json::from_str(&row.get::<_, String>(5)?)?,
    )))
}

struct ReferencedMcpRevisions(RunOwner);
impl Query for ReferencedMcpRevisions {
    type Output = BTreeSet<String>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let owner = serde_json::to_string(&self.0)?;
        let mut retained = BTreeSet::new();
        // Filter with the existing owner/run/pending indexes before reading any
        // frontier bodies; completed history alone is not an execution reference.
        let mut statement=c.prepare_cached("SELECT run,schema_version,owner,session,json_object('schemaVersion',json_extract(spec_doc,'$.schemaVersion'),'owner',json_extract(spec_doc,'$.owner'),'sessionId',json_extract(spec_doc,'$.sessionId'),'origin',json_extract(spec_doc,'$.origin'),'trigger',json_extract(spec_doc,'$.trigger'),'mcpRevision',json_extract(spec_doc,'$.mcpRevision')),terminal,external,r_schema_version,r_session,COALESCE(spec_doc->>'$.backend.kind'='executor' AND spec_doc->>'$.backend.selection.executor'='external',0) FROM (SELECT r.run,s.schema_version,s.owner,s.session,CASE WHEN b.id IS NOT NULL THEN jsonb(maka_content_text(b.payload,b.encoding)) END AS spec_doc,r.terminal,r.external,r.schema_version AS r_schema_version,r.session AS r_session FROM agent_runs r LEFT JOIN agent_run_specs s ON s.run=r.run LEFT JOIN contents b ON b.id=s.spec_content_id WHERE r.owner=?1 AND r.local=1 AND (r.terminal IS NULL OR r.external IS NOT NULL OR EXISTS(SELECT 1 FROM agent_attempts a WHERE a.run=r.run AND a.pending=1) OR EXISTS(SELECT 1 FROM agent_tools t WHERE t.run=r.run AND t.pending=1) OR EXISTS(SELECT 1 FROM agent_cells c WHERE c.run=r.run AND c.pending=1) OR EXISTS(SELECT 1 FROM agent_external_effects e WHERE e.run=r.run AND e.pending=1 AND json_extract(e.body,'$.admitted')=1) OR EXISTS(SELECT 1 FROM agent_external_publications p WHERE p.run=r.run)))")?;
        let mut rows = statement.query([&owner])?;
        while let Some(row) = rows.next()? {
            let spec = run_metadata(row, &self.0)?;
            if !matches!(spec.origin, RunOrigin::Local)
                || row.get::<_, u32>(7)? != crate::sql::HEADER_SCHEMA_VERSION
                || row.get::<_, String>(8)? != spec.session_id
            {
                return Err(invalid("local Run metadata differs from canonical RunSpec"));
            }
            let Some(revision) = spec.mcp_revision else {
                continue;
            };
            let terminal: Option<Terminal> = row
                .get::<_, Option<String>>(5)?
                .map(|v| serde_json::from_str(&v))
                .transpose()?;
            let needed = match terminal {
                None => true,
                Some(ref terminal) => terminal_needs_catalog(
                    c,
                    run_id(row.get(0)?)?,
                    terminal,
                    row.get::<_, Option<String>>(6)?.as_deref(),
                    row.get::<_, bool>(9)?,
                )?,
            };
            if needed {
                retained.insert(revision);
            }
        }
        let mut statement=c.prepare_cached("SELECT q.session,q.request,q.message,json_extract(q.entry_json,'$.request.id'),json_extract(q.entry_json,'$.request.messageId'),json_object('schemaVersion',json_extract(json_extract(q.entry_json,'$.request.spec'),'$.schemaVersion'),'owner',json_extract(json_extract(q.entry_json,'$.request.spec'),'$.owner'),'sessionId',json_extract(json_extract(q.entry_json,'$.request.spec'),'$.sessionId'),'origin',json_extract(json_extract(q.entry_json,'$.request.spec'),'$.origin'),'trigger',json_extract(json_extract(q.entry_json,'$.request.spec'),'$.trigger'),'mcpRevision',json_extract(json_extract(q.entry_json,'$.request.spec'),'$.mcpRevision')) FROM agent_queue_items q WHERE q.owner=?1 AND q.state='pending'")?;
        let mut rows = statement.query([owner])?;
        while let Some(row) = rows.next()? {
            let spec = metadata(
                &row.get::<_, String>(5)?,
                &self.0,
                &row.get::<_, String>(0)?,
            )?;
            let message: String = row.get(2)?;
            if !matches!(spec.origin, RunOrigin::Local)
                || !matches!(&spec.trigger,Trigger::Message{message_id} if message_id==&message)
                || row.get::<_, String>(1)? != row.get::<_, String>(3)?
                || message != row.get::<_, String>(4)?
            {
                return Err(invalid(
                    "pending queue entry differs from its original local request",
                ));
            }
            if let Some(revision) = spec.mcp_revision {
                retained.insert(revision);
            }
        }
        Ok(retained)
    }
}

fn any_pending<T: DeserializeOwned>(
    c: &Connection,
    run: RunId,
    query: &str,
    predicate: impl Fn(T) -> bool,
) -> Result<bool, StoreError> {
    let mut statement = c.prepare_cached(query)?;
    let mut rows = statement.query([run.to_string()])?;
    while let Some(row) = rows.next()? {
        if predicate(serde_json::from_str(&row.get::<_, String>(0)?)?) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn tool_needs_catalog(tool: Tool) -> bool {
    if tool.accepted.is_some() {
        return fold::tool_pending(&tool);
    }
    // Cancellation drops model delivery, not an original admission/effect or
    // cleanup. An unadmitted private call is not a catalog recovery obligation.
    fold::original_effect_unknown(&tool)
        || tool.original.is_some()
            && !matches!(
                &tool.receipt,
                Some(Receipt::Recorded {
                    cleanup: OperationCleanup::Confirmed,
                    ..
                })
            )
        || tool.admitted
            && tool.original.is_none()
            && tool.prohibited_before_host.is_none()
            && tool.local_returned.is_none()
}

fn terminal_needs_catalog(
    c: &Connection,
    run: RunId,
    terminal: &Terminal,
    external: Option<&str>,
    native_external: bool,
) -> Result<bool, StoreError> {
    if any_pending::<Attempt>(
        c,
        run,
        "SELECT maka_content_text(body,body_encoding) FROM agent_attempts WHERE run=? AND pending=1",
        |attempt| attempt.admission.is_some(),
    )? || any_pending::<Tool>(
        c,
        run,
        "SELECT maka_content_text(body,body_encoding) FROM agent_tools WHERE run=? AND pending=1",
        tool_needs_catalog,
    )? {
        return Ok(true);
    }
    let blocking_cells = any_pending::<CellView>(
        c,
        run,
        "SELECT maka_content_text(body,body_encoding) FROM agent_cells WHERE run=? AND pending=1",
        |cell| cell.blocks_session_retirement(Some(terminal)),
    )?;
    let unsettled_effects = any_pending::<ExternalEffect>(
        c,
        run,
        "SELECT body FROM agent_external_effects WHERE run=? AND pending=1",
        |effect| effect.unsettled(),
    )?;
    if blocking_cells || unsettled_effects {
        let view = crate::sql::load(c, run, &[], false)?;
        if (blocking_cells && !view.settled_interrupted_host_calls())
            || (unsettled_effects
                && view.external.as_ref().is_some_and(|task| {
                    task.effects
                        .values()
                        .any(|effect| !view.external_effect_retired(effect))
                }))
        {
            return Ok(true);
        }
    }
    if let Some(body) = external {
        let task: ExternalTask = serde_json::from_str(body)?;
        if task.admitted
            && (task.cleanup != OperationCleanup::Confirmed
                || (task.closed.is_none() && !native_external && *terminal != Terminal::Cancelled))
        {
            return Ok(true);
        }
    }
    let header: Option<String> = c
        .query_row(
            "SELECT body FROM agent_external_publications WHERE run=?",
            [run.to_string()],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(body) = header {
        let publication: external_publication::ExternalPublication = serde_json::from_str(&body)?;
        if publication.admitted > publication.settled {
            let key = ExternalPublicationKey {
                publication: publication.id,
                index: publication.settled,
            };
            let item = external_publication::ReadItem(run, key)
                .execute(c)?
                .ok_or_else(|| invalid("missing admitted publication frontier"))?;
            // Only the one admitted frontier, never all retained denied/history items.
            return Ok(!item.settled());
        }
    }
    // No consumer remains for pure waits, notices or unadmitted private drafts.
    Ok(false)
}

pub(super) async fn finished_or_stopped(
    data: &DataWriter,
    owner: RunOwner,
    runs: Vec<RunId>,
) -> Result<BTreeSet<RunId>, StoreError> {
    validate_owner(&owner)?;
    data.query_barrier(FinishedOrStopped(owner, runs.into_iter().collect()))
        .await
}

struct FinishedOrStopped(RunOwner, BTreeSet<RunId>);
impl Query for FinishedOrStopped {
    type Output = BTreeSet<RunId>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let mut statement = c.prepare_cached(RUN_STATES_SQL)?;
        let mut rows = statement.query([serde_json::to_string(&self.1)?])?;
        let mut finished = BTreeSet::new();
        while let Some(row) = rows.next()? {
            let Some(state) = run_state(row, &self.0)? else {
                continue;
            };
            if matches!(state.metadata.origin, RunOrigin::Local)
                && (state.stopped || state.terminal.is_some())
            {
                finished.insert(state.run);
            }
        }
        Ok(finished)
    }
}

struct RunState {
    run: RunId,
    metadata: Metadata,
    stopped: bool,
    terminal: Option<Terminal>,
}
// Each requested Run is a PK lookup; both readers share the same canonical identity check.
const RUN_STATES_SQL: &str = "SELECT value,schema_version,owner,session,
        json_object('schemaVersion',json_extract(spec_doc,'$.schemaVersion'),
            'owner',json_extract(spec_doc,'$.owner'),
            'sessionId',json_extract(spec_doc,'$.sessionId'),
            'origin',json_extract(spec_doc,'$.origin'),
            'trigger',json_extract(spec_doc,'$.trigger'),
            'mcpRevision',json_extract(spec_doc,'$.mcpRevision')),
        run,r_schema_version,r_owner,r_session,local,terminal,stopped
     FROM (
       SELECT wanted.value,s.schema_version,s.owner,s.session,
         CASE WHEN b.id IS NOT NULL THEN jsonb(maka_content_text(b.payload,b.encoding)) END AS spec_doc,
         r.run,r.schema_version AS r_schema_version,r.owner AS r_owner,r.session AS r_session,
         r.local,r.terminal,r.stopped
       FROM json_each(?1) wanted
       LEFT JOIN agent_run_specs s ON s.run=wanted.value
       LEFT JOIN contents b ON b.id=s.spec_content_id
       LEFT JOIN agent_runs r ON r.run=wanted.value
     )";

fn run_state(row: &Row<'_>, owner: &RunOwner) -> Result<Option<RunState>, StoreError> {
    let original: String = row.get(0)?;
    let runtime: Option<String> = row.get(5)?;
    if row.get::<_, Option<u32>>(1)?.is_none() {
        if runtime.is_some() {
            return Err(invalid("Run status has no original canonical RunSpec"));
        }
        return Ok(None);
    }
    let spec = run_metadata(row, owner)?;
    let Some(runtime) = runtime else {
        return Ok(None);
    };
    let local: bool = row.get(9)?;
    if runtime != original
        || row.get::<_, u32>(6)? != crate::sql::HEADER_SCHEMA_VERSION
        || serde_json::from_str::<RunOwner>(&row.get::<_, String>(7)?)? != *owner
        || row.get::<_, String>(8)? != spec.session_id
        || local != matches!(spec.origin, RunOrigin::Local)
    {
        return Err(invalid(
            "Run status differs from its canonical identity/owner/session/schema/origin",
        ));
    }
    let terminal: Option<Terminal> = row
        .get::<_, Option<String>>(10)?
        .map(|body| serde_json::from_str(&body))
        .transpose()?;
    Ok(Some(RunState {
        run: run_id(original)?,
        metadata: spec,
        stopped: row.get(11)?,
        terminal,
    }))
}
