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

use super::{
    extraction::{AutomaticSource, SessionBackend, eligible_session},
    invalid,
    resolution::{ExtractionCommit, ExtractionGrant},
};
use crate::{interactions::sql::current_basis, recall::number, session_history::HistoryCut};
use maka_agent_facts::{
    durable::{
        BackendSpec, FactId, RunId, RunOrigin, RunOwner, RunSpec, Terminal, Trigger, UnixMillis,
    },
    execution::ModelBinding,
    memory::{
        AutomaticMemoryOutcome, AutomaticMemoryReceipt, AutomaticMemoryStatus, MemoryBatchResult,
        MemoryResult,
    },
};
use maka_event_log::{
    StoreError,
    connection::Query,
    writeback::{Notification, Prepared, Statement},
};
use maka_sandbox::workspace::PermissionBasis;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub trait CheckpointMemoryPolicy: Send + Sync {
    fn acquire(
        &self,
    ) -> maka_event_log::connection::BoxFuture<'_, Result<CheckpointMemoryAuthority, StoreError>>;
}

pub struct CheckpointMemoryAuthority {
    pub enabled_epoch: Option<u64>,
    pub guard: std::sync::Arc<dyn Send + Sync>,
}

pub(crate) mod revocation;
#[cfg(test)]
mod tests;

const RECEIPTS_PER_PAGE: usize = 20;
const FACTS_PER_CHUNK: i64 = 64;
pub const MAX_ACTIVE_CLAIMS: usize = 4;
const MAX_ATTEMPTS: u32 = 2;
const MAX_REASON_BYTES: usize = 512;

pub struct Status {
    pub owner: RunOwner,
    pub session: String,
    pub master_epoch: u64,
    pub before_sequence: Option<u64>,
}

pub struct SendState {
    pub owner: RunOwner,
    pub session: String,
}

pub struct Grant {
    pub enabled: bool,
    pub epoch: u64,
    pub master_epoch: u64,
    pub project: String,
    pub basis: PermissionBasis,
}

impl Query for SendState {
    type Output = (bool, Option<Grant>);

    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let (room, grant) = c.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM agent_rooms WHERE owner=?1 AND session=?2),
                    a.epoch,a.master_epoch,a.project,a.permission_basis,a.enabled
             FROM (SELECT 1) LEFT JOIN agent_memory_automatic_sessions a ON a.owner=?1 AND a.session=?2"
        )?.query_row(params![serde_json::to_string(&self.owner)?,self.session], |r| {
            let grant = match r.get::<_,Option<u64>>(1)? {
                Some(epoch) => Some((epoch,r.get::<_,u64>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?,r.get::<_,bool>(5)?)),
                None => None,
            };
            Ok((r.get(0)?,grant))
        })?;
        let grant = grant
            .map(
                |(epoch, master_epoch, project, basis, enabled)| -> Result<_, StoreError> {
                    Ok(Grant {
                        enabled,
                        epoch,
                        master_epoch,
                        project,
                        basis: serde_json::from_str(&basis)?,
                    })
                },
            )
            .transpose()?;
        Ok((room, grant))
    }
}

/// A global off/on cycle ends old coverage, while preserving the user's Session preference.
pub struct Renew {
    pub owner: RunOwner,
    pub session: String,
    pub grant: Grant,
    pub master_epoch: u64,
}
impl Statement for Renew {
    type Value = Option<u64>;
    type Output = Option<u64>;
    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let (room, grant) = (SendState {
            owner: self.owner.clone(),
            session: self.session.clone(),
        })
        .execute(c)?;
        let Some(grant) = grant else {
            return Ok(prepared(None, false));
        };
        if room
            || !grant.enabled
            || grant.project != self.grant.project
            || grant.basis != self.grant.basis
            || !binding_matches(
                c,
                &self.owner,
                &self.session,
                grant.basis,
                SessionBackend::IncomingModel,
            )?
        {
            return Ok(prepared(None, false));
        }
        if grant.master_epoch == self.master_epoch {
            // Another send may have renewed the same interval first. A fresh explicit
            // grant must never authorize a send already captured under the old grant.
            return Ok(prepared(
                (grant.epoch == self.grant.epoch + 1).then_some(grant.epoch),
                false,
            ));
        }
        if grant.epoch != self.grant.epoch || grant.master_epoch >= self.master_epoch {
            return Ok(prepared(None, false));
        }
        let owner = serde_json::to_string(&self.owner)?;
        let tail = revocation::history_tail(c, &owner, &self.session)?;
        skip_through(
            c,
            &owner,
            &self.session,
            tail,
            "automatic memory policy changed",
        )?;
        c.prepare_cached("DELETE FROM agent_memory_automatic_marks WHERE owner=? AND session=?")?
            .execute(params![owner, self.session])?;
        let epoch = c.prepare_cached("UPDATE agent_memory_automatic_sessions SET epoch=epoch+1, master_epoch=?3,enabled_after=?4 WHERE owner=?1 AND session=?2 RETURNING epoch")?
            .query_row(params![owner,self.session,number(self.master_epoch)?,tail], |r| r.get(0))?;
        let mut result = prepared(Some(epoch), true);
        result.notification = result.notification.with_sessions([self.session.clone()]);
        Ok(result)
    }
    fn committed(value: Self::Value) -> Self::Output {
        value
    }
    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}

impl Query for Status {
    type Output = (AutomaticMemoryStatus, Option<String>);
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        self.read(c, SessionBackend::Current)
    }
}

impl Status {
    fn read(
        self,
        c: &Connection,
        backend: SessionBackend,
    ) -> Result<(AutomaticMemoryStatus, Option<String>), StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        let master_epoch = number(self.master_epoch)?;
        let (granted, epoch, settled_through, pending_through, project, basis) = c
            .prepare_cached(
                "SELECT CASE WHEN master_epoch=?3 THEN enabled END,epoch,settled_through,
                        CASE WHEN master_epoch=?3 THEN pending_through END,
                        CASE WHEN master_epoch=?3 THEN project END,permission_basis
                 FROM agent_memory_automatic_sessions WHERE owner=?1 AND session=?2",
            )?
            .query_row(params![owner, self.session, master_epoch], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get::<_, Option<String>>(5)?,
                ))
            })
            .optional()?
            .unwrap_or((None, 0, 0, None, None, None));
        let enabled = match (granted, basis) {
            (None, _) => eligible_session(c, &self.owner, &self.session, backend)?,
            (Some(true), Some(basis)) => binding_matches(
                c,
                &self.owner,
                &self.session,
                serde_json::from_str(&basis)?,
                backend,
            )?,
            _ => false,
        };
        let mut status = AutomaticMemoryStatus {
            enabled,
            epoch,
            settled_through,
            pending_through: if enabled { pending_through } else { None },
            receipts: Vec::new(),
            next_before_sequence: None,
        };
        let mut query = c.prepare_cached(
            "SELECT after_sequence,through_sequence,outcome,reason,operation,attempts,result
             FROM agent_memory_automatic_receipts
             WHERE owner=?1 AND session=?2 AND through_sequence<=?3
             ORDER BY through_sequence DESC LIMIT ?4",
        )?;
        let mut rows = query.query(params![
            owner,
            self.session,
            self.before_sequence
                .map(|before| number(before.saturating_sub(1)))
                .transpose()?
                .unwrap_or(i64::MAX),
            RECEIPTS_PER_PAGE + 1,
        ])?;
        while let Some(row) = rows.next()? {
            if status.receipts.len() == RECEIPTS_PER_PAGE {
                status.next_before_sequence = status.receipts.last().map(|r| r.through_sequence);
                break;
            }
            status.receipts.push(AutomaticMemoryReceipt {
                after_sequence: row.get(0)?,
                through_sequence: row.get(1)?,
                outcome: match row.get_ref(2)?.as_str().map_err(rusqlite::Error::from)? {
                    "saved" => AutomaticMemoryOutcome::Saved,
                    "empty" => AutomaticMemoryOutcome::Empty,
                    "skipped" => AutomaticMemoryOutcome::Skipped {
                        reason: row.get(3)?,
                    },
                    "failed" => AutomaticMemoryOutcome::Failed {
                        reason: row.get(3)?,
                    },
                    _ => return Err(invalid("invalid automatic memory receipt outcome")),
                },
                operation_id: row
                    .get::<_, Option<String>>(4)?
                    .map(|op| uuid(&op))
                    .transpose()?,
                attempts: row.get(5)?,
                result: row
                    .get_ref(6)?
                    .as_str_or_null()
                    .map_err(rusqlite::Error::from)?
                    .map(serde_json::from_str)
                    .transpose()?,
            });
        }
        Ok((status, project))
    }
}

pub enum Selection {
    Inherit(String, PermissionBasis),
    Enable(String, PermissionBasis),
    Disable(Option<PermissionBasis>),
}

pub struct Set {
    pub owner: RunOwner,
    pub session: String,
    pub master_epoch: u64,
    pub selection: Selection,
    pub authority: std::sync::Arc<dyn Send + Sync>,
}

impl Statement for Set {
    type Value = AutomaticMemoryStatus;
    type Output = AutomaticMemoryStatus;
    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let backend = match self.selection {
            Selection::Inherit(..) => SessionBackend::IncomingModel,
            _ => SessionBackend::Current,
        };
        let grant = match &self.selection {
            Selection::Enable(project, basis) | Selection::Inherit(project, basis) => {
                check_binding(c, &self.owner, &self.session, *basis, backend)?;
                Some((project.clone(), serde_json::to_string(basis)?))
            }
            Selection::Disable(_) => None,
        };
        let owner = serde_json::to_string(&self.owner)?;
        let master_epoch = number(self.master_epoch)?;
        let current: Option<(bool, i64, (String, String))> = c.prepare_cached(
            "SELECT enabled,master_epoch,project,permission_basis FROM agent_memory_automatic_sessions WHERE owner=? AND session=?",
        )?.query_row(params![owner,self.session], |r| Ok((r.get(0)?,r.get(1)?,(r.get(2)?,r.get(3)?)))).optional()?;
        if current
            .as_ref()
            .is_some_and(|(_, previous, _)| *previous > master_epoch)
        {
            return Err(invalid("automatic memory master permission changed"));
        }
        let unchanged = current.as_ref().is_some_and(|(enabled, previous, pair)| {
            *previous == master_epoch
                && (*enabled && Some(pair) == grant.as_ref()
                    || !*enabled && matches!(self.selection, Selection::Inherit(..)))
        });
        let mut changed = false;
        if current
            .as_ref()
            .is_some_and(|(enabled, _, _)| *enabled && !unchanged)
        {
            changed = revocation::disable(c, &owner, &self.session)?;
        }
        if let Selection::Disable(initial) = &self.selection {
            if let Some(basis) = initial
                && current.is_none()
                && eligible_session(c, &self.owner, &self.session, backend)?
            {
                if current_basis(c, &self.session)? != Some(*basis) {
                    return Err(invalid("automatic memory session permission changed"));
                }
                c.prepare_cached(
                    "INSERT INTO agent_memory_automatic_sessions(owner,session,enabled,epoch,master_epoch,enabled_after,settled_through,project,permission_basis)
                     VALUES(?1,?2,0,1,?3,0,0,'',?4)"
                )?.execute(params![owner, self.session, master_epoch, serde_json::to_string(basis)?])?;
                changed = true;
            } else if changed || current.is_some_and(|(_, previous, _)| previous < master_epoch) {
                c.prepare_cached(
                    "UPDATE agent_memory_automatic_sessions SET master_epoch=?3 WHERE owner=?1 AND session=?2"
                )?.execute(params![owner, self.session, master_epoch])?;
                changed = true;
            }
        }
        if let Some((project, basis)) = grant.filter(|_| !unchanged) {
            // Session history is indexed in the canonical append transaction, so this
            // seek fences every fact committed before the grant without scanning Runs.
            let tail = revocation::history_tail(c, &owner, &self.session)?;
            let prior: i64 = c.prepare_cached(
                "INSERT INTO agent_memory_automatic_sessions(owner,session,enabled,epoch,master_epoch,enabled_after,settled_through,project,permission_basis)
                 VALUES(?1,?2,1,1,?3,0,0,?4,?5)
                 ON CONFLICT(owner,session) DO UPDATE SET enabled=1, epoch=epoch+1, master_epoch=excluded.master_epoch,
                    project=excluded.project,permission_basis=excluded.permission_basis
                 RETURNING settled_through",
            )?.query_row(params![owner,self.session,master_epoch,project,basis], |r| r.get(0))?;
            let boundary = prior.max(tail);
            c.prepare_cached(
                "UPDATE agent_memory_automatic_sessions SET enabled_after=?3,settled_through=?3
                 WHERE owner=?1 AND session=?2",
            )?
            .execute(params![owner, self.session, boundary])?;
            if boundary > prior {
                c.prepare_cached(
                    "INSERT INTO agent_memory_automatic_receipts
                        (owner,session,after_sequence,through_sequence,outcome,reason,attempts)
                     VALUES(?1,?2,?3,?4,'skipped','automatic memory was disabled',0)",
                )?
                .execute(params![owner, self.session, prior, boundary])?;
            }
            changed = true;
        }
        let status = Status {
            owner: self.owner.clone(),
            session: self.session.clone(),
            master_epoch: self.master_epoch,
            before_sequence: None,
        };
        let notification = if changed {
            Notification::NONE.with_sessions([status.session.clone()])
        } else {
            Notification::NONE
        };
        let (mut value, _) = status.read(c, backend)?;
        if matches!(self.selection, Selection::Disable(_)) {
            value.enabled = false;
        }
        Ok(Prepared {
            value,
            changed,
            notification,
        })
    }
    fn committed(value: Self::Value) -> Self::Output {
        value
    }
    fn isolated_rejection(error: &StoreError) -> bool {
        matches!(error, StoreError::InvalidTransition(_))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Route {
    run: RunId,
    binding: ModelBinding,
    permission_basis: PermissionBasis,
    project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    checkpoint: Option<Checkpoint>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Checkpoint {
    pub(crate) id: FactId,
    pub(crate) cut: HistoryCut,
}

impl Checkpoint {
    pub(super) fn check(&self, c: &Connection, chunk: &HistoryCut) -> Result<(), StoreError> {
        crate::session_history::validate_cut(c, &chunk.owner, &chunk.session, &self.cut)?;
        let retained = c.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM agent_session_history h JOIN agent_namespaces n ON n.id=h.namespace_id
             WHERE h.fact_id=?1 AND h.kind='context_compacted' AND n.owner=?2 AND n.session=?3 AND h.sequence>?4)",
        )?.query_row(params![self.id.to_string(), serde_json::to_string(&chunk.owner)?, chunk.session,
            number(self.cut.through_sequence)?], |r| r.get::<_, bool>(0))?;
        if !retained || chunk.through_sequence > self.cut.through_sequence {
            return Err(invalid(
                "automatic memory checkpoint is unavailable for this range",
            ));
        }
        Ok(())
    }
}

pub struct Mark {
    pub run: RunId,
    pub project: String,
    pub master_epoch: u64,
    pub authority: std::sync::Arc<dyn Send + Sync>,
}

impl Statement for Mark {
    type Value = bool;
    type Output = bool;
    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let run = self.run.to_string();
        let selection: Option<(u64, String, String)> = c.prepare_cached(
            "SELECT p.epoch,p.project,p.permission_basis FROM agent_run_specs s
             JOIN agent_runs r ON r.run=s.run
             JOIN agent_memory_automatic_sessions p ON p.owner=s.owner AND p.session=s.session
             WHERE s.run=?1 AND s.original_user_run=1 AND r.local=1 AND r.terminal IS NULL AND r.stopped=0
               AND p.enabled=1 AND p.master_epoch=?2 AND r.admission_sequence>p.enabled_after",
        )?.query_row(params![run,number(self.master_epoch)?], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        let Some((epoch, project, basis)) = selection else {
            return Ok(prepared(false, false));
        };
        let (spec, _) = crate::sql::spec(c, self.run)?;
        if spec.automatic_memory_epoch != Some(epoch)
            || !matches!(spec.trigger, Trigger::Message { .. })
            || !matches!(
                spec.memory_admission,
                maka_agent_facts::memory::MemoryAdmission::Enabled
                    | maka_agent_facts::memory::MemoryAdmission::Disabled
            )
            || serde_json::to_string(&spec.permission_basis)? != basis
        {
            return Ok(prepared(false, false));
        }
        let owner = serde_json::to_string(&spec.owner)?;
        if project != self.project {
            revocation::disable(c, &owner, &spec.session_id)?;
            let mut result = prepared(false, true);
            result.notification = result.notification.with_sessions([spec.session_id]);
            return Ok(result);
        }
        let BackendSpec::Model { binding, .. } = spec.backend else {
            return Ok(prepared(false, false));
        };
        if !eligible_session(c, &spec.owner, &spec.session_id, SessionBackend::Current)?
            || current_basis(c, &spec.session_id)? != Some(spec.permission_basis)
        {
            return Ok(prepared(false, false));
        }
        let route = Route {
            run: self.run,
            binding,
            permission_basis: spec.permission_basis,
            project: self.project.clone(),
            checkpoint: None,
        };
        let changed =
            c.prepare_cached(
                "INSERT INTO agent_memory_automatic_marks(run,owner,session,epoch,route)
             VALUES(?1,?2,?3,?4,?5) ON CONFLICT(run) DO NOTHING",
            )?
            .execute(params![
                run,
                owner,
                spec.session_id,
                epoch,
                serde_json::to_string(&route)?
            ])? != 0;
        Ok(prepared(true, changed))
    }
    fn committed(value: Self::Value) -> Self::Output {
        value
    }
    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}

pub(crate) fn checkpoint_run(spec: &RunSpec) -> bool {
    use maka_agent_facts::memory::MemoryAdmission::{Disabled, Enabled};
    matches!(spec.origin, RunOrigin::Local)
        && matches!(spec.backend, BackendSpec::Model { .. })
        && matches!(spec.memory_admission, Enabled | Disabled)
        && matches!(
            spec.trigger,
            Trigger::Message { .. }
                | Trigger::Continuation { .. }
                | Trigger::CheckpointHandoff { .. }
        )
}

pub(crate) fn checkpoint(
    c: &Connection,
    run: RunId,
    spec: &RunSpec,
    source_run: RunId,
    checkpoint: Checkpoint,
    master_epoch: u64,
    at: UnixMillis,
) -> Result<bool, StoreError> {
    let BackendSpec::Model { binding, .. } = &spec.backend else {
        return Ok(false);
    };
    let owner = serde_json::to_string(&spec.owner)?;
    let through = checkpoint.cut.through_sequence;
    let current: Option<(u64, String)> = c
        .prepare_cached(
            "SELECT epoch,project FROM agent_memory_automatic_sessions
         WHERE owner=?1 AND session=?2 AND enabled=1 AND permission_basis=?3
           AND ?4>coalesce(pending_through,settled_through) AND master_epoch=?5",
        )?
        .query_row(
            params![
                owner,
                spec.session_id,
                serde_json::to_string(&spec.permission_basis)?,
                number(through)?,
                number(master_epoch)?
            ],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((epoch, project)) = current else {
        return Ok(false);
    };
    if source_run != run {
        let (producer, _) = crate::sql::spec(c, source_run)?;
        if !checkpoint_run(&producer)
            || producer.permission_basis != spec.permission_basis
            || producer.workspace != spec.workspace
            || producer.owner != spec.owner
            || producer.session_id != spec.session_id
        {
            return Ok(false);
        }
    }
    if !binding_matches(
        c,
        &spec.owner,
        &spec.session_id,
        spec.permission_basis,
        SessionBackend::Current,
    )? {
        return Ok(false);
    }
    let route = Route {
        run,
        binding: binding.clone(),
        permission_basis: spec.permission_basis,
        project,
        checkpoint: Some(checkpoint),
    };
    enqueue(
        c,
        &owner,
        &spec.session_id,
        epoch,
        through,
        &serde_json::to_string(&route)?,
        at.0,
    )
}

pub(crate) fn terminate(
    c: &Connection,
    run: RunId,
    terminal: &Terminal,
    sequence: u64,
    at: i64,
) -> Result<bool, StoreError> {
    let mark: Option<(String,String,u64,String)> = c.prepare_cached(
        "DELETE FROM agent_memory_automatic_marks WHERE run=? RETURNING owner,session,epoch,route",
    )?.query_row([run.to_string()], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
    if let (Terminal::Completed, Some((owner, session, epoch, route))) = (terminal, mark) {
        return enqueue(c, &owner, &session, epoch, sequence, &route, at);
    }
    Ok(false)
}

fn enqueue(
    c: &Connection,
    owner: &str,
    session: &str,
    epoch: u64,
    sequence: u64,
    route: &str,
    at: i64,
) -> Result<bool, StoreError> {
    Ok(c.prepare_cached(
        "UPDATE agent_memory_automatic_sessions SET pending_through=?4,pending_route=?5, retry_at=CASE WHEN pending_through IS NULL THEN max(?6,0) ELSE retry_at END
         WHERE owner=?1 AND session=?2 AND epoch=?3 AND enabled=1
           AND ?4>coalesce(pending_through,settled_through)",
    )?.execute(params![owner, session, number(epoch)?, number(sequence)?, route, at])? != 0)
}

fn prepared<T>(value: T, changed: bool) -> Prepared<T> {
    Prepared {
        value,
        changed,
        notification: Notification::NONE,
    }
}

fn uuid(encoded: &str) -> Result<Uuid, StoreError> {
    Uuid::parse_str(encoded).map_err(|error| invalid(error.to_string()))
}

pub struct Ready {
    pub stop: CancellationToken,
    pub now: u64,
    pub owner: RunOwner,
}

#[derive(Clone)]
pub struct Work {
    pub run: RunId,
    pub binding: ModelBinding,
    pub permission_basis: PermissionBasis,
    pub project: String,
    pub master_epoch: u64,
    pub epoch: u64,
    pub after: u64,
    pub cut: HistoryCut,
    pub operation: Uuid,
    pub attempt: u32,
    checkpoint: Option<Checkpoint>,
}

impl Work {
    pub fn source(&self) -> AutomaticSource {
        AutomaticSource {
            permission_basis: self.permission_basis,
            epoch: self.epoch,
            checkpoint: self.checkpoint.clone(),
        }
    }
}

struct Active {
    epoch: u64,
    master_epoch: u64,
    after: u64,
    through: u64,
    digest: String,
    operation: Uuid,
    route: Route,
    attempt: u32,
}

impl Active {
    fn matches(&self, work: &Work) -> bool {
        self.epoch == work.epoch
            && self.master_epoch == work.master_epoch
            && self.after == work.after
            && self.through == work.cut.through_sequence
            && self.digest == work.cut.digest
            && self.operation == work.operation
            && self.attempt == work.attempt
            && self.route.run == work.run
            && self.route.binding == work.binding
            && self.route.permission_basis == work.permission_basis
            && self.route.project == work.project
            && self.route.checkpoint == work.checkpoint
    }

    fn into_work(self, owner: RunOwner, session: String) -> Work {
        Work {
            run: self.route.run,
            binding: self.route.binding,
            permission_basis: self.route.permission_basis,
            project: self.route.project,
            master_epoch: self.master_epoch,
            epoch: self.epoch,
            after: self.after,
            cut: HistoryCut {
                owner,
                session,
                through_sequence: self.through,
                digest: self.digest,
            },
            operation: self.operation,
            attempt: self.attempt,
            checkpoint: self.route.checkpoint,
        }
    }
}

fn active(c: &Connection, owner: &str, session: &str) -> Result<Option<Active>, StoreError> {
    type Row = (u64, u64, u64, u64, String, String, String, u32);
    let row: Option<Row> = c.prepare_cached(
        "SELECT epoch,master_epoch,settled_through,work_through,work_digest,work_operation,work_route,attempts
         FROM agent_memory_automatic_sessions WHERE owner=?1 AND session=?2 AND enabled=1 AND claimed=1",
    )?.query_row(params![owner,session], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?))).optional()?;
    row.map(
        |(epoch, master_epoch, after, through, digest, operation, route, attempt)| {
            Ok(Active {
                epoch,
                master_epoch,
                after,
                through,
                digest,
                operation: uuid(&operation)?,
                route: serde_json::from_str(&route)?,
                attempt,
            })
        },
    )
    .transpose()
}

#[derive(Clone)]
pub struct Claim {
    stop: CancellationToken,
    owner: RunOwner,
    pub session: String,
    after: u64,
    pending: u64,
    route: String,
    retry: bool,
    pub plan_project: String,
    pub permission_basis: PermissionBasis,
    pub master_epoch: u64,
    epoch: u64,
    pub run: RunId,
    pub through: Option<u64>,
    first_source: Option<u64>,
    checkpoint: Option<Checkpoint>,
    operation: Uuid,
    pub retry_at: u64,
    observed_at: u64,
}

impl Query for Ready {
    type Output = Option<Claim>;

    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        let mut ready = c.prepare_cached(
            "SELECT session,settled_through,pending_through,coalesce(work_route,pending_route),work_through IS NOT NULL,epoch,master_epoch,retry_at
             FROM agent_memory_automatic_sessions WHERE owner=? AND enabled=1 AND pending_through IS NOT NULL AND claimed=0
             ORDER BY retry_at,pending_through,session LIMIT 1"
        )?;
        let mut rows = ready.query([&owner])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let session: String = row.get(0)?;
        let after: u64 = row.get(1)?;
        let pending: u64 = row.get(2)?;
        let route: String = row.get(3)?;
        let retry: bool = row.get(4)?;
        let epoch: u64 = row.get(5)?;
        let master_epoch: u64 = row.get(6)?;
        let (through, first_source) = if retry {
            (None, None)
        } else {
            c.prepare_cached(
                "SELECT max(sequence), coalesce(min(sequence) FILTER (
                     WHERE kind IN ('run_admitted','step_prepared','external_task_prepared')
                 ), max(sequence)) FROM (
                     SELECT h.sequence,h.kind FROM agent_namespaces n JOIN agent_session_history h ON h.namespace_id=n.id
                     WHERE n.owner=?1 AND n.session=?2 AND h.sequence>?3 AND h.sequence<=?4
                     ORDER BY h.sequence LIMIT ?5
                 )"
            )?.query_row(params![owner,session,after,pending,FACTS_PER_CHUNK], |r| Ok((r.get(0)?, r.get(1)?)))?
        };
        let bound = serde_json::from_str::<Route>(&route)?;
        Ok(Some(Claim {
            stop: self.stop,
            owner: self.owner,
            session,
            after,
            pending,
            run: bound.run,
            plan_project: bound.project,
            checkpoint: bound.checkpoint,
            permission_basis: bound.permission_basis,
            epoch,
            master_epoch,
            route,
            retry,
            through,
            first_source,
            operation: Uuid::new_v4(),
            retry_at: row.get(7)?,
            observed_at: self.now,
        }))
    }
}

impl Claim {
    fn current(&self, c: &Connection) -> Result<bool, StoreError> {
        if self.stop.is_cancelled() {
            return Ok(false);
        }
        Ok(c.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM agent_memory_automatic_sessions
             WHERE owner=?1 AND session=?2 AND enabled=1 AND claimed=0 AND epoch=?7 AND settled_through=?3
             AND pending_through=?4 AND coalesce(work_route,pending_route)=?5 AND (work_through IS NOT NULL)=?6 AND retry_at=?9 AND retry_at<=?8)",
        )?.query_row(params![serde_json::to_string(&self.owner)?,self.session,self.after,self.pending,self.route,self.retry,self.epoch,number(self.observed_at)?,number(self.retry_at)?], |r| r.get(0))?)
    }

    pub fn fit(&self, through: u64, source_bytes: usize) -> FitClaim {
        FitClaim {
            plan: self.clone(),
            through,
            source_bytes,
        }
    }
}

pub struct FitClaim {
    plan: Claim,
    through: u64,
    source_bytes: usize,
}

impl FitClaim {
    pub async fn resolve(
        self,
        writer: &maka_event_log::root_store::DataWriter,
    ) -> Result<Option<u64>, StoreError> {
        crate::recall::ensure_session_caught_up_through(
            writer,
            &self.plan.owner,
            &self.plan.session,
            Some(self.through),
            Some(&self.plan.stop),
        )
        .await?;
        let prefix = self.plan.first_source.filter(|first| *first < self.through);
        match writer.query(self).await {
            Err(error)
                if prefix.is_some()
                    && super::extraction::automatic_source_cause(&error).is_some() =>
            {
                Ok(prefix)
            }
            result => result,
        }
    }
}

impl Query for FitClaim {
    type Output = Option<u64>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        use super::extraction::{Guard, MAX_PAGES, Page};
        let plan = self.plan;
        if !plan.current(c)? {
            return Ok(Some(self.through));
        }
        if !binding_matches(
            c,
            &plan.owner,
            &plan.session,
            plan.permission_basis,
            SessionBackend::Current,
        )? {
            return Ok(None);
        }
        let cut =
            crate::session_history::capture_at(c, &plan.owner, &plan.session, Some(self.through))?;
        let guard = Guard {
            cut,
            after: plan.after,
            background_steering_basis: Some(plan.permission_basis),
            automatic: Some(AutomaticSource {
                permission_basis: plan.permission_basis,
                epoch: plan.epoch,
                checkpoint: plan.checkpoint,
            }),
        };
        let mut before = None;
        let mut sizes = std::collections::BTreeMap::<u64, usize>::new();
        for _ in 0..MAX_PAGES {
            let page = Page {
                guard: guard.clone(),
                max_text_bytes: self.source_bytes,
                before,
            }
            .execute(c)?;
            for sequence in page.excluded_sequences {
                sizes.insert(sequence, self.source_bytes.saturating_add(1));
            }
            for source in page.sources {
                *sizes.entry(source.position().0).or_default() += source.proposal_bytes();
            }
            before = page.next;
            if before.is_none() {
                break;
            }
        }
        let mut used = 0usize;
        let split = if let Some((sequence, _)) = before {
            // Older pages have not been inspected. Choose an earlier prefix first.
            Some(sequence)
        } else {
            sizes
                .into_iter()
                .enumerate()
                .find_map(|(index, (sequence, size))| {
                    used = used.saturating_add(size);
                    (index > 0 && used > self.source_bytes).then_some(sequence)
                })
        };
        match split {
            Some(split) => {
                let ns = crate::namespace::find_owner_id(c, &plan.owner, &plan.session)?;
                Ok(Some(c.prepare_cached("SELECT coalesce(max(sequence),?3) FROM agent_session_history WHERE namespace_id=?1 AND sequence>?2 AND sequence<?3")?
                    .query_row(params![ns, plan.after, split], |r|r.get(0))?))
            }
            None => Ok(Some(self.through)),
        }
    }
}

impl Statement for Claim {
    type Value = Option<Work>;
    type Output = Option<Work>;
    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        let claimed: usize = c
            .prepare_cached(
            "SELECT count(*) FROM agent_memory_automatic_sessions INDEXED BY agent_memory_automatic_claimed
             WHERE owner=? AND claimed=1",
            )?
            .query_row([&owner], |r| r.get(0))?;
        if claimed >= MAX_ACTIVE_CLAIMS {
            return Ok(prepared(None, false));
        }
        let after = number(self.after)?;
        let pending = number(self.pending)?;
        let route = &self.route;
        if !self.current(c)? {
            return Ok(prepared(None, false));
        }
        if self.retry {
            c.prepare_cached(
                "UPDATE agent_memory_automatic_sessions SET attempts=attempts+1,claimed=1 WHERE owner=? AND session=?",
            )?.execute(params![owner,self.session])?;
        } else {
            let Some(through) = self.through else {
                c.prepare_cached(
                    "INSERT INTO agent_memory_automatic_receipts
                        (owner,session,after_sequence,through_sequence,outcome,reason,attempts)
                     VALUES(?1,?2,?3,?4,'failed','automatic memory source boundary is unavailable',0)",
                )?.execute(params![owner,self.session,after,pending])?;
                advance(c, &owner, &self.session, pending)?;
                let mut result = prepared(None, true);
                result.notification = result.notification.with_sessions([self.session.clone()]);
                return Ok(result);
            };
            let namespace = crate::namespace::find_owner_id(c, &self.owner, &self.session)?;
            let digest: String = c.prepare_cached(
                "SELECT prefix_digest FROM agent_session_history WHERE namespace_id=? AND sequence=?",
            )?.query_row(params![namespace,through], |r| crate::session_history::read_prefix_digest(r, 0))?;
            c.prepare_cached(
                "UPDATE agent_memory_automatic_sessions
                 SET work_through=?3,work_digest=?4,work_operation=?5,work_route=?6,attempts=1,claimed=1
                 WHERE owner=?1 AND session=?2",
            )?.execute(params![owner,self.session,through,digest,self.operation.to_string(),route])?;
        }
        let work = active(c, &owner, &self.session)?
            .ok_or_else(|| invalid("automatic memory claim is missing"))?;
        Ok(prepared(
            Some(work.into_work(self.owner.clone(), self.session.clone())),
            true,
        ))
    }
    fn committed(value: Self::Value) -> Self::Output {
        value
    }
    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}

pub enum PendingUpdate {
    Skip(String),
    RetryAt(u64),
}

pub struct UpdatePending {
    pub plan: Claim,
    pub update: PendingUpdate,
}

impl Statement for UpdatePending {
    type Value = ();
    type Output = ();

    fn execute(&self, c: &Connection) -> Result<Prepared<()>, StoreError> {
        let plan = &self.plan;
        if !plan.current(c)? {
            return Ok(prepared((), false));
        }
        let owner = serde_json::to_string(&plan.owner)?;
        let mut change = prepared((), true);
        match &self.update {
            PendingUpdate::Skip(reason) => {
                skip_through(c, &owner, &plan.session, number(plan.pending)?, reason)?;
                change.notification = change.notification.with_sessions([plan.session.clone()]);
            }
            PendingUpdate::RetryAt(at) => {
                c.prepare_cached("UPDATE agent_memory_automatic_sessions SET retry_at=?3 WHERE owner=?1 AND session=?2")?
                    .execute(params![owner, plan.session, number(*at)?])?;
            }
        }
        Ok(change)
    }
    fn committed(_: ()) {}
    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}

/// Preserve an existing operation's receipt separately from work never claimed.
fn skip_through(
    c: &Connection,
    owner: &str,
    session: &str,
    through: i64,
    reason: &str,
) -> Result<(), StoreError> {
    let (mut after, work, operation, attempts): (i64, Option<i64>, Option<String>, i64) = c
        .prepare_cached(
            "SELECT settled_through,work_through,work_operation,attempts
            FROM agent_memory_automatic_sessions WHERE owner=? AND session=?",
        )?
        .query_row(params![owner, session], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?;
    let mut receipt = c.prepare_cached(
        "INSERT INTO agent_memory_automatic_receipts
        (owner,session,after_sequence,through_sequence,outcome,reason,operation,attempts)
        VALUES(?,?,?,?,'skipped',?,?,?)",
    )?;
    if let Some(end) = work {
        receipt.execute(params![
            owner, session, after, end, reason, operation, attempts
        ])?;
        after = end;
    }
    if through > after {
        receipt.execute(params![
            owner,
            session,
            after,
            through,
            reason,
            Option::<String>::None,
            0
        ])?;
    }
    advance(c, owner, session, through.max(after))
}

pub struct Check {
    pub work: Work,
}

impl Query for Check {
    type Output = ();
    fn execute(self, c: &Connection) -> Result<(), StoreError> {
        check(c, &self.work)
    }
}

fn check(c: &Connection, work: &Work) -> Result<(), StoreError> {
    let owner = serde_json::to_string(&work.cut.owner)?;
    if !active(c, &owner, &work.cut.session)?.is_some_and(|active| active.matches(work)) {
        return Err(invalid("automatic memory claim is no longer current"));
    }
    check_binding(
        c,
        &work.cut.owner,
        &work.cut.session,
        work.permission_basis,
        SessionBackend::Current,
    )
}

fn check_binding(
    c: &Connection,
    owner: &RunOwner,
    session: &str,
    basis: PermissionBasis,
    backend: SessionBackend,
) -> Result<(), StoreError> {
    if !binding_matches(c, owner, session, basis, backend)? {
        return Err(invalid("automatic memory session permission changed"));
    }
    Ok(())
}

fn binding_matches(
    c: &Connection,
    owner: &RunOwner,
    session: &str,
    basis: PermissionBasis,
    backend: SessionBackend,
) -> Result<bool, StoreError> {
    Ok(eligible_session(c, owner, session, backend)? && current_basis(c, session)? == Some(basis))
}

pub(crate) fn check_usage(
    c: &Connection,
    owner: &RunOwner,
    session: &str,
    run: RunId,
    operation: Uuid,
    claim_attempt: u32,
) -> Result<(), StoreError> {
    let active = active(c, &serde_json::to_string(owner)?, session)?;
    match active {
        Some(work)
            if work.route.run == run
                && work.operation == operation
                && work.attempt == claim_attempt =>
        {
            check_binding(
                c,
                owner,
                session,
                work.route.permission_basis,
                SessionBackend::Current,
            )
        }
        _ => Err(invalid("automatic memory usage has no active claim")),
    }
}

pub struct WorkCommit {
    pub work: Work,
    pub extraction: ExtractionCommit,
    pub authority: std::sync::Arc<dyn Send + Sync>,
}

impl Statement for WorkCommit {
    type Value = MemoryBatchResult;
    type Output = MemoryBatchResult;
    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let owner = serde_json::to_string(&self.work.cut.owner)?;
        let session = &self.work.cut.session;
        let original: Option<Option<String>> = c.prepare_cached(
            "SELECT result FROM agent_memory_automatic_receipts
             WHERE operation=?1 AND owner=?2 AND session=?3 AND after_sequence=?4 AND through_sequence=?5",
        )?.query_row(params![self.work.operation.to_string(),owner,session,number(self.work.after)?,number(self.work.cut.through_sequence)?], |r| r.get(0)).optional()?;
        if let Some(Some(result)) = original {
            return Ok(prepared(serde_json::from_str(&result)?, false));
        }
        check(c, &self.work)?;
        let guard = &self.extraction.guard;
        if guard.history.cut != self.work.cut
            || guard.history.after != self.work.after
            || guard.history.automatic.as_ref() != Some(&self.work.source())
            || guard
                .history
                .background_steering_basis
                .is_some_and(|basis| basis != self.work.permission_basis)
            || guard.source.session_binding()
                != Some((session.as_str(), self.work.permission_basis))
            || guard.source.location != self.work.project
            || guard.destination.location != self.work.project
            || self
                .extraction
                .plan
                .as_ref()
                .is_some_and(|plan| plan.operation != self.work.operation)
            || self
                .extraction
                .grants
                .iter()
                .any(|grant| *grant != ExtractionGrant::Incidental)
        {
            return Err(invalid(
                "automatic memory extraction differs from its claim",
            ));
        }
        let mut result = self.extraction.execute(c)?;
        if let MemoryBatchResult::Committed { results } = &result.value {
            let saved = results.iter().any(|result| {
                matches!(
                    result,
                    MemoryResult::Created { .. }
                        | MemoryResult::Revised { .. }
                        | MemoryResult::EvidenceAdded { .. }
                )
            });
            settle(
                c,
                &owner,
                session,
                &self.work,
                if saved { "saved" } else { "empty" },
                None,
                Some(&serde_json::to_string(&result.value)?),
            )?;
            result.changed = true;
            result.notification = result.notification.with_sessions([session.clone()]);
        }
        Ok(result)
    }
    fn committed(value: Self::Value) -> Self::Output {
        value
    }
    fn isolated_rejection(error: &StoreError) -> bool {
        matches!(error, StoreError::InvalidTransition(_))
            || super::extraction::automatic_source_cause(error).is_some()
    }
}

pub enum FinishOutcome {
    Skipped(String),
    Failed { reason: String, retry_at: u64 },
    OverBudget(String),
}

pub struct Finish {
    pub work: Work,
    pub outcome: FinishOutcome,
}

impl Statement for Finish {
    type Value = bool;
    type Output = bool;
    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let owner = serde_json::to_string(&self.work.cut.owner)?;
        let session = &self.work.cut.session;
        if !active(c, &owner, session)?.is_some_and(|active| active.matches(&self.work)) {
            return Ok(prepared(false, false));
        }
        match &self.outcome {
            FinishOutcome::Skipped(reason) => settle(
                c,
                &owner,
                session,
                &self.work,
                "skipped",
                Some(reason),
                None,
            )?,
            FinishOutcome::OverBudget(reason) => {
                settle(c, &owner, session, &self.work, "failed", Some(reason), None)?
            }
            FinishOutcome::Failed { reason, retry_at } => {
                fail(c, &owner, session, &self.work, reason, *retry_at)?
            }
        }
        let mut result = prepared(true, true);
        result.notification = result.notification.with_sessions([session.clone()]);
        Ok(result)
    }
    fn committed(value: Self::Value) -> Self::Output {
        value
    }
    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}

pub struct InterruptedClaims {
    pub owner: RunOwner,
}

impl Query for InterruptedClaims {
    type Output = Vec<Work>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        let sessions: Vec<String> = c
            .prepare_cached(
                "SELECT session FROM agent_memory_automatic_sessions INDEXED BY agent_memory_automatic_claimed
                 WHERE owner=? AND claimed=1 LIMIT ?",
            )?
            .query_map(params![owner, MAX_ACTIVE_CLAIMS], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        sessions
            .into_iter()
            .map(|session| {
                let claim = active(c, &owner, &session)?
                    .ok_or_else(|| invalid("automatic memory recovery claim is missing"))?;
                Ok(claim.into_work(self.owner.clone(), session))
            })
            .collect()
    }
}

fn fail(
    c: &Connection,
    owner: &str,
    session: &str,
    work: &Work,
    reason: &str,
    retry_at: u64,
) -> Result<(), StoreError> {
    if work.attempt < MAX_ATTEMPTS {
        c.prepare_cached(
            "UPDATE agent_memory_automatic_sessions SET claimed=0,retry_at=?3 WHERE owner=?1 AND session=?2",
        )?
        .execute(params![owner, session, number(retry_at)?])?;
    } else {
        settle(c, owner, session, work, "failed", Some(reason), None)?;
    }
    Ok(())
}

fn settle(
    c: &Connection,
    owner: &str,
    session: &str,
    work: &Work,
    outcome: &str,
    reason: Option<&str>,
    result: Option<&str>,
) -> Result<(), StoreError> {
    let through = number(work.cut.through_sequence)?;
    let reason = reason.map(|reason| &reason[..reason.floor_char_boundary(MAX_REASON_BYTES)]);
    c.prepare_cached(
        "INSERT INTO agent_memory_automatic_receipts
            (owner,session,after_sequence,through_sequence,outcome,reason,operation,attempts,result)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
    )?
    .execute(params![
        owner,
        session,
        number(work.after)?,
        through,
        outcome,
        reason,
        work.operation.to_string(),
        work.attempt,
        result
    ])?;
    advance(c, owner, session, through)
}

fn advance(c: &Connection, owner: &str, session: &str, through: i64) -> Result<(), StoreError> {
    c.prepare_cached(
        "UPDATE agent_memory_automatic_sessions
         SET settled_through=?3,
             pending_through=CASE WHEN pending_through>?3 THEN pending_through END,
             pending_route=CASE WHEN pending_through>?3 THEN pending_route END,
             work_through=NULL,work_digest=NULL,work_operation=NULL,work_route=NULL,attempts=0,claimed=0,retry_at=CASE WHEN pending_through>?3 THEN retry_at ELSE 0 END
         WHERE owner=?1 AND session=?2",
    )?.execute(params![owner,session,through])?;
    Ok(())
}
