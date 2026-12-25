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

//! Read-only retirement preconditions over the existing transactional indexes.
use super::*;
use rusqlite::params;
use std::collections::{BTreeSet, HashMap, VecDeque};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionObligation {
    QueuedInput,
    /// Only messages waiting after a user Stop for the Session's next Run.
    HeldInput,
    LocalRun,
    Interaction,
    Model,
    Tool,
    Wait,
    ExternalTask,
    ExternalEffect,
    ExternalPublication,
    ExternalSteering,
    Cell,
    CellNotification,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionQuiescence {
    Quiescent,
    Busy(SessionObligation),
}
impl SessionQuiescence {
    pub fn is_quiescent(self) -> bool {
        matches!(self, Self::Quiescent)
    }
    /// Nothing but held messages remains, and a new Run would take them.
    pub fn admits_run(self) -> bool {
        matches!(
            self,
            Self::Quiescent | Self::Busy(SessionObligation::HeldInput)
        )
    }
}

/// An original-Root read capability, not an idle certificate. Retirement must
/// recheck it on the committing Connection and separately drain physical work.
#[derive(Clone)]
pub struct SessionQuiescenceGuard {
    data: DataWriter,
    owner: RunOwner,
    session: String,
}
impl Store {
    pub fn quiescence_guard(
        &self,
        owner: RunOwner,
        session: String,
    ) -> Result<SessionQuiescenceGuard, StoreError> {
        if owner.deployment.is_nil() || session.is_empty() {
            return Err(invalid("missing session quiescence namespace"));
        }
        owner
            .namespace
            .validate()
            .map_err(|e| invalid(e.to_string()))?;
        Ok(SessionQuiescenceGuard {
            data: self.data.clone(),
            owner,
            session,
        })
    }

    pub async fn session_quiescence(
        &self,
        owner: RunOwner,
        session: String,
    ) -> Result<SessionQuiescence, StoreError> {
        self.quiescence_guard(owner, session)?.observe().await
    }

    pub async fn unarchived_descendants(
        &self,
        prefix: &str,
        root_session: &str,
    ) -> Result<Vec<String>, StoreError> {
        self.data
            .query(ReadUnarchivedDescendants(
                prefix.to_owned(),
                root_session.to_owned(),
            ))
            .await
    }

    pub async fn session_tree_admits_run(
        &self,
        owner: RunOwner,
        session: String,
        completion_owner: String,
    ) -> Result<bool, StoreError> {
        self.data
            .query(ReadTreeAdmission(owner, session, completion_owner))
            .await
    }
}

struct ReadTreeAdmission(RunOwner, String, String);
impl Query for ReadTreeAdmission {
    type Output = bool;
    fn execute(self, c: &Connection) -> Result<bool, StoreError> {
        Ok(observe(c, &self.0, &self.1)?.admits_run()
            && descendants_idle(c, &self.0, &self.1, &self.2)?)
    }
}

pub(crate) fn descendants_idle(
    c: &Connection,
    owner: &RunOwner,
    session: &str,
    completion_owner: &str,
) -> Result<bool, StoreError> {
    // SQLite needs the recursive row to drive the expression-index probe without affinity.
    let mut statement = c.prepare_cached(
        "WITH RECURSIVE tree(id) AS (
           SELECT ?2
           UNION
           SELECT s.id FROM tree t
           CROSS JOIN session_control s ON json_extract(s.configuration,'$.parentSessionId')=+t.id
           CROSS JOIN session_creations r ON r.session_id=s.id AND r.ready=1 AND r.visible=1
           WHERE s.archived=0 AND substr(s.id,1,length(?3))=?3
             AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=s.id AND d.remove_session=1)
         )
         SELECT t.id, (
           EXISTS(SELECT 1 FROM agent_catalog_runs w WHERE w.owner=?1 AND w.session=t.id AND w.live=1)
           OR EXISTS(SELECT 1 FROM agent_queue_items q WHERE q.owner=?1 AND q.session=t.id AND q.state='pending' AND q.lane<>'held')
         ) FROM tree t WHERE t.id<>?2",
    )?;
    let owner = serde_json::to_string(owner)?;
    let mut rows = statement.query(params![owner, session, completion_owner])?;
    let mut descendants = std::collections::HashSet::<String>::new();
    while let Some(row) = rows.next()? {
        if row.get::<_, bool>(1)? {
            return Ok(false);
        }
        descendants.insert(row.get(0)?);
    }
    let mut held = c.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM agent_queue_items
         WHERE session=? AND message=? AND owner=? AND state='pending' AND lane='held')",
    )?;
    for worker in &descendants {
        if maka_event_log::root_store::completions::any_message_completion(
            c,
            completion_owner,
            worker,
            |recipient, message| {
                if recipient != session && !descendants.contains(recipient) {
                    return Ok(false);
                }
                let held: bool =
                    held.query_row(params![worker, message, owner], |row| row.get(0))?;
                Ok(!held)
            },
        )? {
            return Ok(false);
        }
    }
    Ok(true)
}
impl SessionQuiescenceGuard {
    /// The Root composition checks actual owner affinity against this writer;
    /// a serialized Root id or a Connection pointer is not that check.
    pub fn data_writer(&self) -> &DataWriter {
        &self.data
    }
    pub fn owner(&self) -> &RunOwner {
        &self.owner
    }
    pub fn session(&self) -> &str {
        &self.session
    }

    pub async fn observe(&self) -> Result<SessionQuiescence, StoreError> {
        self.data
            .query(ReadQuiescence(self.owner.clone(), self.session.clone()))
            .await
    }

    pub fn validate(&self, c: &Connection) -> Result<(), StoreError> {
        if observe(c, &self.owner, &self.session)?.is_quiescent() {
            Ok(())
        } else {
            Err(StoreError::SessionBusy)
        }
    }
}
struct ReadQuiescence(RunOwner, String);
impl Query for ReadQuiescence {
    type Output = SessionQuiescence;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        observe(c, &self.0, &self.1)
    }
}

struct ReadUnarchivedDescendants(String, String);
impl Query for ReadUnarchivedDescendants {
    type Output = Vec<String>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        unarchived_descendants_in_tx(c, &self.0, &self.1)
    }
}

pub fn unarchived_descendants_in_tx(
    c: &Connection,
    prefix: &str,
    root_session: &str,
) -> Result<Vec<String>, StoreError> {
    // Load all tucked side-question edges (`side = 1`) for this prefix once up front so
    // the BFS never rescans `agent_catalog_controls` per frontier node; worker children
    // still probe `session_control` via the `session_catalog_children` expression index.
    let mut side_stmt = c.prepare_cached(
        "SELECT COALESCE(json_extract(k.lineage,'$.origin.parent_session_id'),json_extract(k.lineage,'$.branch.parent_session_id')),
                s.id,
                s.archived
         FROM agent_catalog_controls k
         CROSS JOIN session_control s ON s.id=k.session
         CROSS JOIN session_creations c ON c.session_id=s.id AND c.ready=1 AND c.visible=1
         WHERE k.lineage IS NOT NULL
           AND COALESCE(json_extract(k.lineage,'$.origin.side'),json_extract(k.lineage,'$.branch.side'),0)=1
           AND substr(s.id,1,length(?1))=?1
           AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=s.id AND d.remove_session=1)",
    )?;
    let mut side_children: HashMap<String, Vec<(String, bool)>> = HashMap::new();
    let side_rows = side_stmt
        .query_map(params![prefix], |row| {
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)? != 0,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for (parent_id, id, archived) in side_rows {
        if let Some(parent_id) = parent_id {
            side_children
                .entry(parent_id)
                .or_default()
                .push((id, archived));
        }
    }
    let mut child_stmt = c.prepare_cached(
        "SELECT s.id, s.archived
         FROM session_control s
         CROSS JOIN session_creations c ON c.session_id=s.id AND c.ready=1 AND c.visible=1
         WHERE json_extract(s.configuration,'$.parentSessionId')=?2
           AND substr(s.id,1,length(?1))=?1
           AND NOT EXISTS(SELECT 1 FROM session_retirements d WHERE d.session_id=s.id AND d.remove_session=1)",
    )?;
    let mut visited = BTreeSet::new();
    let mut unarchived = BTreeSet::new();
    let mut frontier = VecDeque::new();
    visited.insert(root_session.to_owned());
    frontier.push_back(root_session.to_owned());
    while let Some(parent) = frontier.pop_front() {
        let rows = child_stmt
            .query_map(params![prefix, parent.as_str()], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? != 0))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        for (id, archived) in rows {
            if visited.insert(id.clone()) {
                if !archived {
                    unarchived.insert(id.clone());
                }
                frontier.push_back(id);
            }
        }
        if let Some(sides) = side_children.get(&parent) {
            for (id, archived) in sides {
                if visited.insert(id.clone()) {
                    if !*archived {
                        unarchived.insert(id.clone());
                    }
                    frontier.push_back(id.clone());
                }
            }
        }
    }
    Ok(unarchived.into_iter().collect())
}

pub(crate) fn observe(
    c: &Connection,
    owner: &RunOwner,
    session: &str,
) -> Result<SessionQuiescence, StoreError> {
    let owner = serde_json::to_string(owner)?;
    // Each check uses the existing session/run/pending indexes. Imported and
    // forked records are evidence, never local runtime obligations.
    let checks = [
        (
            SessionObligation::QueuedInput,
            "SELECT EXISTS(SELECT 1 FROM agent_queue_items WHERE owner=?1 AND session=?2 AND state='pending' AND lane<>'held')",
        ),
        (
            SessionObligation::LocalRun,
            "SELECT EXISTS(SELECT 1 FROM agent_runs WHERE owner=?1 AND session=?2 AND local=1 AND terminal IS NULL)",
        ),
        (
            SessionObligation::Interaction,
            "SELECT EXISTS(SELECT 1 FROM agent_interaction_pending p JOIN agent_interaction_requests i ON i.request=p.request JOIN agent_runs r ON r.run=i.run WHERE r.owner=?1 AND r.session=?2 AND r.local=1 AND r.stopped=0 AND r.terminal IS NULL)",
        ),
        (
            SessionObligation::Model,
            "SELECT EXISTS(SELECT 1 FROM agent_runs r WHERE r.owner=?1 AND r.session=?2 AND r.local=1 AND EXISTS(SELECT 1 FROM agent_attempts a WHERE a.run=r.run AND a.pending=1))",
        ),
        (
            SessionObligation::Wait,
            "SELECT EXISTS(SELECT 1 FROM agent_runs r WHERE r.owner=?1 AND r.session=?2 AND r.local=1 AND json_extract(r.terminal,'$') IS NOT 'cancelled' AND EXISTS(SELECT 1 FROM agent_waits w WHERE w.run=r.run AND w.pending=1))",
        ),
        (
            SessionObligation::ExternalTask,
            "SELECT EXISTS(SELECT 1 FROM agent_runs r LEFT JOIN agent_run_specs s ON s.run=r.run LEFT JOIN contents c ON c.id=s.spec_content_id WHERE r.owner=?1 AND r.session=?2 AND r.local=1 AND json_extract(r.external,'$.admitted')=1 AND (json_extract(r.external,'$.cleanup.kind') IS NOT 'confirmed' OR (json_extract(r.external,'$.closed') IS NULL AND json_extract(r.terminal,'$') IS NOT 'cancelled' AND NOT (r.terminal IS NOT NULL AND COALESCE(maka_content_text(c.payload,c.encoding)->>'$.backend.kind'='executor' AND maka_content_text(c.payload,c.encoding)->>'$.backend.selection.executor'='external',0)))))",
        ),
        (
            SessionObligation::ExternalSteering,
            "SELECT EXISTS(SELECT 1 FROM agent_runs r WHERE r.owner=?1 AND r.session=?2 AND r.local=1 AND EXISTS(SELECT 1 FROM agent_external_steering s WHERE s.run=r.run AND s.admitted_fact IS NULL))",
        ),
        (
            SessionObligation::CellNotification,
            "SELECT EXISTS(SELECT 1 FROM agent_cell_notifications n LEFT JOIN agent_runs r ON r.run=n.run WHERE n.session=?2 AND n.consumed_step IS NULL AND (n.run IS NULL OR (r.owner=?1 AND r.local=1 AND r.terminal IS NULL)))",
        ),
    ];
    for (obligation, sql) in checks {
        let busy: bool = c
            .prepare_cached(sql)?
            .query_row(params![&owner, session], |r| r.get(0))?;
        if busy {
            return Ok(SessionQuiescence::Busy(obligation));
        }
    }
    #[derive(Clone, Copy)]
    struct RunRetirement {
        closed_native_external: bool,
        settled_interrupted_host_calls: bool,
        tools_retired: bool,
    }
    let mut retirement_by_run: HashMap<RunId, RunRetirement> = HashMap::new();
    let mut run_retirement = |run: RunId| -> Result<RunRetirement, StoreError> {
        if let Some(&cached) = retirement_by_run.get(&run) {
            return Ok(cached);
        }
        let view = crate::sql::load(c, run, &[], false)?;
        let summary = RunRetirement {
            closed_native_external: view.is_sealed_closed_native_external(),
            settled_interrupted_host_calls: view.settled_interrupted_host_calls(),
            tools_retired: view.tools.values().all(|tool| view.tool_retired(tool)),
        };
        retirement_by_run.insert(run, summary);
        Ok(summary)
    };
    let mut pending_tools = c.prepare_cached(
        "SELECT r.run, r.terminal, maka_content_text(t.body, t.body_encoding) FROM agent_runs r JOIN agent_tools t ON t.run=r.run WHERE +r.owner=?1 AND r.session=?2 AND r.local=1 AND t.pending=1",
    )?;
    let mut tool_rows = pending_tools.query(params![&owner, session])?;
    while let Some(row) = tool_rows.next()? {
        let terminal: Option<Terminal> = row
            .get::<_, Option<String>>(1)?
            .map(|body| serde_json::from_str(&body))
            .transpose()?;
        if !matches!(terminal, Some(Terminal::Failed | Terminal::Cancelled)) {
            return Ok(SessionQuiescence::Busy(SessionObligation::Tool));
        }
        let tool: crate::fold::Tool = serde_json::from_str(&row.get::<_, String>(2)?)?;
        if tool.ended_unknown() || tool.call.provider_executed {
            continue;
        }
        let run: RunId = serde_json::from_value(serde_json::Value::String(row.get(0)?))?;
        if !run_retirement(run)?.tools_retired {
            return Ok(SessionQuiescence::Busy(SessionObligation::Tool));
        }
    }
    let mut effects = c.prepare_cached(
        "SELECT r.run, e.body FROM agent_runs r JOIN agent_external_effects e ON e.run=r.run WHERE +r.owner=?1 AND r.session=?2 AND r.local=1 AND e.pending=1",
    )?;
    let mut effect_rows = effects.query(params![&owner, session])?;
    while let Some(row) = effect_rows.next()? {
        let effect: crate::external_effects::ExternalEffect =
            serde_json::from_str(&row.get::<_, String>(1)?)?;
        if effect.unsettled() {
            if !(effect.missing_return.is_some() || effect.is_host_interaction()) {
                return Ok(SessionQuiescence::Busy(SessionObligation::ExternalEffect));
            }
            let run: RunId = serde_json::from_value(serde_json::Value::String(row.get(0)?))?;
            let summary = run_retirement(run)?;
            let retired = summary.closed_native_external
                && (effect.is_host_interaction()
                    || (effect.missing_return.is_some() && summary.settled_interrupted_host_calls));
            if !retired {
                return Ok(SessionQuiescence::Busy(SessionObligation::ExternalEffect));
            }
        }
    }
    let mut publications=c.prepare_cached("SELECT r.run FROM agent_runs r JOIN agent_external_publications p ON p.run=r.run WHERE r.owner=?1 AND r.session=?2 AND r.local=1")?;
    let mut publication_rows = publications.query(params![&owner, session])?;
    while let Some(row) = publication_rows.next()? {
        let run: RunId = serde_json::from_value(serde_json::Value::String(row.get(0)?))?;
        let view = crate::sql::load(c, run, &[], false)?;
        if !crate::external_publication::quiescent(&view) {
            return Ok(SessionQuiescence::Busy(
                SessionObligation::ExternalPublication,
            ));
        }
    }
    let mut cells=c.prepare_cached("SELECT c.run,maka_content_text(c.body,c.body_encoding),r.terminal FROM agent_cells c LEFT JOIN agent_runs r ON r.run=c.run WHERE c.session=?2 AND c.pending=1 AND (c.run IS NULL OR (r.owner=?1 AND r.local=1))")?;
    let mut rows = cells.query(params![&owner, session])?;
    while let Some(row) = rows.next()? {
        let cell: maka_agent_facts::cells::CellView =
            serde_json::from_str(&row.get::<_, String>(1)?)?;
        let terminal: Option<Terminal> = row
            .get::<_, Option<String>>(2)?
            .map(|body| serde_json::from_str(&body))
            .transpose()?;
        if cell.blocks_session_retirement(terminal.as_ref()) {
            let run = row
                .get::<_, Option<String>>(0)?
                .map(|id| serde_json::from_value::<RunId>(serde_json::Value::String(id)))
                .transpose()?;
            let retired = match run {
                Some(run) => run_retirement(run)?.settled_interrupted_host_calls,
                None => false,
            };
            if !retired {
                return Ok(SessionQuiescence::Busy(SessionObligation::Cell));
            }
        }
    }
    // Checked last so that HeldInput means nothing else is pending.
    let held: bool = c
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM agent_queue_items WHERE owner=?1 AND session=?2 AND state='pending' AND lane='held')")?
        .query_row(params![owner, session], |r| r.get(0))?;
    if held {
        return Ok(SessionQuiescence::Busy(SessionObligation::HeldInput));
    }
    Ok(SessionQuiescence::Quiescent)
}
