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

//! Session-owned requests exist before Run admission. Only the native owner
//! chooses delivery policy; these statements preserve its decisions and evidence.
use crate::{Change, ContentBlob, Head};
use maka_agent_facts::durable::*;
use maka_event_log::{
    CommitTopic, StoreError,
    connection::Query,
    root_store::DataWriter,
    writeback::{Notification, Prepared, Statement},
};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, sync::Arc};

mod sql;
mod submission;
pub(crate) use sql::{
    DeliveryTarget, Event, consume, consume_external_steering, consume_steering, deliver_held,
    delivered_user_preview, migrate_memory_admissions, read as read_queue,
    rebuild as rebuild_session, rebuild_queue_projections, release_steering, resolve,
    stop_completions, stop_queue,
};
pub use submission::{SubmissionKey, WithdrawMessage};

pub const GOAL_CONTROL_STOP: &str = "goal_control";
pub const USER_STOP: &str = "user_requested_stop";
pub const SESSION_STOP: &str = "session_requested_stop";
pub const STEERING_INTERRUPT: &str = "steering_interrupt";
pub const EXECUTOR_REPLACED: &str = "The external executor changed while the run was interrupted";

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RequestId(pub String);
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PreparedRequest {
    pub id: RequestId,
    pub message_id: String,
    pub spec: RunSpec,
    /// Original enqueue grant. Edits can narrow the grant on the current spec.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enqueue_memory_epoch: Option<u64>,
    /// Exact RootSourceMessage, including trusted attribution and submission digest.
    pub source: ContentRef,
    /// Native-owned immutable resource recovery descriptors, never live handles.
    pub resources: ContentRef,
    pub required_tools: BTreeSet<String>,
}
impl PreparedRequest {
    pub(crate) fn matches_run_input(&self, mut admitted: RunSpec) -> bool {
        admitted.memory_admission = self.spec.memory_admission;
        admitted
            .memory_projection
            .clone_from(&self.spec.memory_projection);
        admitted
            .tool_selection
            .clone_from(&self.spec.tool_selection);
        if self.spec.work_facts_delta.is_none() {
            admitted.work_facts_delta = None;
        }
        if matches!(self.spec.trigger, Trigger::Goal { .. })
            && self.spec.budget_basis.is_some()
            && admitted.budget_basis.is_some()
        {
            admitted.budget.tokens = self.spec.budget.tokens;
        }
        admitted == self.spec
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SteeringTarget {
    pub run: RunId,
    pub expected_head: Head,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Placement {
    Followup,
    Steering {
        run: RunId,
        expected_head: Head,
    },
    Completion {
        caller: RunId,
    },
    /// Queued by someone other than the user after the user stopped the
    /// Session. It waits for the Session's next Run instead of starting one.
    Held,
}
impl Placement {
    pub fn is_followup(&self) -> bool {
        matches!(self, Self::Followup | Self::Completion { .. })
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QueueEntry {
    pub request: PreparedRequest,
    pub placement: Placement,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Queue {
    pub revision: u64,
    pub entries: Vec<QueueEntry>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum QueueEdit {
    Enqueue {
        request: Box<PreparedRequest>,
        placement: Placement,
    },
    Update {
        request: Box<PreparedRequest>,
    },
    Retract {
        request: RequestId,
    },
    ClaimCompletion {
        request: RequestId,
        reader: RunId,
    },
    RetractAll,
    Promote {
        request: RequestId,
        target: SteeringTarget,
    },
    Reorder {
        requests: Vec<RequestId>,
    },
}
/// Construct once from the original native command identity. Re-observation
/// uses this identity and exact edit, not a new request or new Run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QueueCommand {
    pub id: FactId,
    pub at: UnixMillis,
    pub expected_revision: u64,
    pub edit: QueueEdit,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueCommit {
    pub revision: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MessageResolution {
    Missing,
    Pending,
    Cancelled,
    Delivered { run: RunId, shared: bool },
}
/// A frozen queue cut, consumed only by the Run/Step's own Root statement.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Consume {
    pub session: String,
    pub requests: Vec<RequestId>,
    pub expected_revision: u64,
}
pub trait SteeringUpdate: Send + Sync {
    fn apply(&self, connection: &Connection) -> Result<Notification, StoreError>;
}

#[derive(Clone)]
pub enum SteeringAdmission {
    Model {
        cut: Consume,
        update: Option<Arc<dyn SteeringUpdate>>,
    },
    External(Arc<dyn SteeringUpdate>),
}

impl From<Consume> for SteeringAdmission {
    fn from(cut: Consume) -> Self {
        Self::Model { cut, update: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadyCursor {
    pub session: String,
    pub position: i64,
    pub request: RequestId,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReadyEntry {
    pub cursor: ReadyCursor,
    pub entry: QueueEntry,
}

pub enum Followup {
    Queued(RunId),
    Interrupt { run: RunId, stop: FactId },
    Resume(InterruptHandoff),
}

impl Followup {
    fn original(&self) -> RunId {
        match *self {
            Self::Queued(run) | Self::Interrupt { run, .. } => run,
            Self::Resume(handoff) => handoff.interrupted,
        }
    }
}

/// The interrupted Run and the frontier at which a subsequent steer joined it.
#[derive(Clone, Copy)]
pub struct InterruptHandoff {
    interrupted: RunId,
    frontier: RunId,
}
impl InterruptHandoff {
    pub fn interrupted(self) -> RunId {
        self.interrupted
    }
}

#[derive(Clone)]
pub struct QueueStore {
    data: DataWriter,
}
pub fn retract_pending_in_transaction(
    c: &rusqlite::Connection,
    session: &str,
    message: &str,
    request: RequestId,
    at: UnixMillis,
) -> Result<bool, StoreError> {
    if !matches!(
        sql::resolve(c, session, message)?,
        MessageResolution::Pending
    ) {
        return Ok(false);
    }
    let current = sql::read(c, session, None)?;
    if !current
        .entries
        .iter()
        .any(|entry| entry.request.id == request)
    {
        return Ok(false);
    }
    let command = QueueCommand {
        id: sql::derived_id(
            b"schedule-delete-retract",
            &[session.as_bytes(), request.0.as_bytes()],
        ),
        at,
        expected_revision: current.revision,
        edit: QueueEdit::Retract { request },
    };
    let (_, changed) = sql::write(c, session, command, Vec::new(), None)?;
    Ok(changed)
}

/// Retract one pending queue request under a caller-chosen command identity.
/// Already-cancelled or never-pending requests are idempotent no-ops.
pub(crate) fn retract_pending_request(
    c: &Connection,
    session: &str,
    request: RequestId,
    command_id: FactId,
    at: UnixMillis,
) -> Result<bool, StoreError> {
    let is_pending: bool = c
        .prepare_cached(
            "SELECT EXISTS(
                 SELECT 1 FROM agent_queue_items
                 WHERE session=?1 AND request=?2 AND state='pending'
             )",
        )?
        .query_row(rusqlite::params![session, &request.0], |r| r.get(0))?;
    if !is_pending {
        return Ok(false);
    }
    let command = QueueCommand {
        id: command_id,
        at,
        expected_revision: sql::revision(c, session)?,
        edit: QueueEdit::Retract { request },
    };
    let (_, changed) = sql::write(c, session, command, Vec::new(), None)?;
    Ok(changed)
}

pub(crate) fn derived_fact_id(domain: &[u8], parts: &[&[u8]]) -> FactId {
    sql::derived_id(domain, parts)
}

impl QueueStore {
    pub fn new(data: DataWriter) -> Self {
        Self { data }
    }
    /// Stage a same-Root mutation for the Host's original provider receipt
    /// transaction. Preparing is inert and does not mint an execution grant.
    pub fn prepare(
        &self,
        session: String,
        command: QueueCommand,
        contents: Vec<ContentBlob>,
    ) -> maka_event_log::root_store::DataChange {
        self.data.prepare(PreparedEnqueue {
            session,
            command,
            contents,
            followup: None,
        })
    }
    pub async fn execute(
        &self,
        session: String,
        command: QueueCommand,
        contents: Vec<ContentBlob>,
    ) -> Result<QueueCommit, StoreError> {
        self.data
            .write(PreparedEnqueue {
                session,
                command,
                contents,
                followup: None,
            })
            .await
    }
    pub async fn revision(&self, session: String) -> Result<u64, StoreError> {
        self.data.query(ReadRevision(session)).await
    }
    pub async fn read(&self, session: String) -> Result<Queue, StoreError> {
        self.data.query(Read(session)).await
    }
    pub async fn admittable_followup(
        &self,
        owner: RunOwner,
        session: String,
        completion_owner: String,
    ) -> Result<Option<(u64, QueueEntry)>, StoreError> {
        self.data
            .query(ReadAdmittableFollowup(owner, session, completion_owner))
            .await
    }
    pub async fn consumed_worker_reports(
        &self,
        session: String,
        workers: Vec<(String, RunId)>,
    ) -> Result<BTreeSet<RunId>, StoreError> {
        self.data
            .query(ConsumedWorkerReports { session, workers })
            .await
    }
    pub async fn orphaned_worker_reports(
        &self,
        session: String,
        workers: Vec<(String, RunId)>,
        older_reviews: BTreeSet<RunId>,
    ) -> Result<BTreeSet<RunId>, StoreError> {
        self.data
            .query(OrphanedWorkerReports {
                session,
                workers,
                older_reviews,
            })
            .await
    }

    pub async fn entry(
        &self,
        session: String,
        request: RequestId,
    ) -> Result<Option<QueueEntry>, StoreError> {
        self.data.query(ReadEntry(session, request)).await
    }
    pub async fn claimable_completion(
        &self,
        session: String,
        request: RequestId,
        wake: Option<RequestId>,
    ) -> Result<Option<(u64, RequestId)>, StoreError> {
        self.data
            .query(ClaimableCompletion {
                session,
                request,
                wake,
            })
            .await
    }
    pub async fn worker_report_delivery(
        &self,
        session: String,
        worker: String,
        run: RunId,
        older_review: bool,
    ) -> Result<Option<RequestId>, StoreError> {
        self.data
            .query(WorkerReportDelivery(session, worker, run, older_review))
            .await
    }
    pub async fn has_effective_entry(
        &self,
        session: String,
        request: RequestId,
        older_review: bool,
    ) -> Result<bool, StoreError> {
        self.data
            .query(HasEffectiveEntry(session, request, older_review))
            .await
    }
    pub async fn entry_enqueued_at(
        &self,
        session: String,
        request: RequestId,
    ) -> Result<Option<UnixMillis>, StoreError> {
        self.data.query(ReadEntryEnqueuedAt(session, request)).await
    }
    pub async fn sole_delivery(
        &self,
        session: &str,
        run: RunId,
        message: &str,
    ) -> Result<bool, StoreError> {
        self.data
            .query(SoleDelivery(session.to_owned(), run, message.to_owned()))
            .await
    }
    pub async fn is_holding(&self, session: String) -> Result<bool, StoreError> {
        self.data.query(IsHolding(session)).await
    }
    /// Resolve the immutable source request by its submitted message identity.
    pub async fn message_entry(
        &self,
        session: String,
        message: String,
    ) -> Result<Option<QueueEntry>, StoreError> {
        self.data.query(ReadMessageEntry(session, message)).await
    }
    pub async fn resolve_message(
        &self,
        session: String,
        message: String,
    ) -> Result<MessageResolution, StoreError> {
        self.data.query(Resolve(session, message)).await
    }
    pub async fn message_work(
        &self,
        session: String,
        message: String,
        cursor: Option<(RunId, u64)>,
        limit: u32,
    ) -> Result<(MessageResolution, Option<crate::store::RunObservation>), StoreError> {
        self.data
            .query(MessageWork {
                session,
                message,
                cursor,
                limit,
            })
            .await
    }
    pub async fn content(
        &self,
        session: String,
        request: RequestId,
        reference: ContentRef,
    ) -> Result<Vec<u8>, StoreError> {
        self.data
            .query(ReadContent(session, request, reference))
            .await
    }
    /// Level-triggered keyset read. Wakeups are hints; committed readiness is SQL.
    pub async fn ready(
        &self,
        owner: RunOwner,
        after: Option<ReadyCursor>,
        limit: u32,
    ) -> Result<Vec<ReadyEntry>, StoreError> {
        self.data.query(Ready(owner, after, limit)).await
    }
    /// The queue revision at which this pending message already has steering priority.
    pub async fn pending_steer_revision(
        &self,
        session: String,
        request: RequestId,
        run: RunId,
    ) -> Result<Option<u64>, StoreError> {
        self.data
            .query(PendingSteerRevision {
                session,
                request,
                run,
            })
            .await
    }
    pub async fn interrupt_handoff(
        &self,
        view: &crate::fold::RunView,
    ) -> Result<Option<InterruptHandoff>, StoreError> {
        if !matches!(view.spec.backend, BackendSpec::Executor { .. }) {
            return Ok(None);
        }
        // Admission creates the successor Run before the executor binds its task.
        let message = if view.stopped {
            None
        } else if let Trigger::Message { message_id } = &view.spec.trigger
            && view.terminal.is_none()
            && view
                .external
                .as_ref()
                .is_none_or(|task| task.binding.is_none())
        {
            Some(message_id.clone())
        } else {
            return Ok(None);
        };
        self.data
            .query(ReadHandoff(view.spec.session_id.clone(), view.run, message))
            .await
    }
    pub async fn preserves_completions_after_stop(&self, run: RunId) -> Result<bool, StoreError> {
        self.data.query(PreservesCompletionsAfterStop(run)).await
    }
    pub async fn steering(&self, session: String, run: RunId) -> Result<Queue, StoreError> {
        self.data.query(Steering(session, run)).await
    }
    pub async fn has_pending_steering(
        &self,
        session: String,
        run: RunId,
    ) -> Result<bool, StoreError> {
        self.data.query(HasPendingSteering(session, run)).await
    }
    pub async fn rebuild(&self, session: String) -> Result<QueueCommit, StoreError> {
        self.data.write(Rebuild(session)).await
    }
    pub async fn recover_undelivered_steering(
        &self,
        owner: RunOwner,
        session: Option<String>,
        at: UnixMillis,
    ) -> Result<(), StoreError> {
        self.data
            .write(RecoverUndeliveredSteering { owner, session, at })
            .await
    }
}
struct RecoverUndeliveredSteering {
    owner: RunOwner,
    session: Option<String>,
    at: UnixMillis,
}
impl Statement for RecoverUndeliveredSteering {
    type Value = ();
    type Output = ();
    fn execute(&self, c: &Connection) -> Result<Prepared<()>, StoreError> {
        let sessions =
            sql::recover_undelivered_steering(c, &self.owner, self.session.as_deref(), self.at)?;
        Ok(Prepared {
            value: (),
            changed: !sessions.is_empty(),
            notification: if sessions.is_empty() {
                Notification::NONE
            } else {
                Notification::METADATA
                    .with_sessions(sessions)
                    .with_topic(CommitTopic::Queue)
            },
        })
    }
    fn committed(_: ()) {}
    fn isolated_rejection(error: &StoreError) -> bool {
        PreparedEnqueue::isolated_rejection(error)
    }
}
/// A captured admission that can share a transaction with its source message.
pub struct PreparedEnqueue {
    pub session: String,
    pub command: QueueCommand,
    pub contents: Vec<ContentBlob>,
    pub followup: Option<Followup>,
}
impl PreparedEnqueue {
    fn execute_with_command(
        &self,
        c: &Connection,
        command: QueueCommand,
    ) -> Result<Prepared<QueueCommit>, StoreError> {
        let at = command.at;
        let (value, changed) = sql::write(
            c,
            &self.session,
            command,
            self.contents.clone(),
            self.followup.as_ref(),
        )?;
        let mut notification = Notification::NONE;
        if changed {
            notification = Notification::METADATA
                .with_sessions([self.session.clone()])
                .with_topic(CommitTopic::Queue);
        }
        if changed && let Some(Followup::Interrupt { run, stop }) = self.followup {
            // The queue entry and Stop share the same Root receipt transaction.
            let stopped = crate::store::StopRun {
                run,
                change: Change {
                    id: stop,
                    at,
                    fact: Fact::StopRequested {
                        diagnostic: STEERING_INTERRUPT.into(),
                        requester: StopRequester::Internal,
                    },
                },
                retract_pending: false,
            }
            .execute(c)?;
            notification = notification.combine(stopped.notification);
        }
        Ok(Prepared {
            value,
            changed,
            notification,
        })
    }

    /// An independent append has no client-observed queue revision. Execute
    /// against the committed head without relaxing the captured Run/Stop fence
    /// or mutating `self` (so optimistic rollback + retry recomputes cleanly).
    pub fn execute_with_current_revision(
        &self,
        c: &Connection,
    ) -> Result<Prepared<QueueCommit>, StoreError> {
        let mut command = self.command.clone();
        command.expected_revision = sql::revision(c, &self.session)?;
        self.execute_with_command(c, command)
    }

    /// Execute a Room delivery inside the RoomPost transaction, refreshing target queue/Run
    /// heads (or falling back to Followup if the target Run just completed) so concurrent
    /// Room steering never drops deliveries due to a sub-millisecond Run step advancement.
    pub fn execute_for_room(&self, c: &Connection) -> Result<Prepared<QueueCommit>, StoreError> {
        let mut command = self.command.clone();
        if matches!(command.edit, QueueEdit::Enqueue { .. }) {
            sql::refresh_room_enqueue(c, &self.session, &mut command)?;
        }
        self.execute_with_command(c, command)
    }

    /// Execute a Baka inline choice response inside its atomic settlement transaction,
    /// refreshing queue revision and active Run head (falling back to Followup if the
    /// target Run stopped or completed). Returns `(prepared, steered)`.
    pub fn execute_for_baka_choice(
        &self,
        c: &Connection,
    ) -> Result<(Prepared<QueueCommit>, bool), StoreError> {
        let mut command = self.command.clone();
        let steered = if matches!(command.edit, QueueEdit::Enqueue { .. }) {
            sql::refresh_baka_choice_enqueue(c, &self.session, &mut command)?
        } else {
            false
        };
        let effective_followup = match self.followup.as_ref() {
            Some(Followup::Queued(run)) if sql::run_is_stopped(c, *run)? => None,
            other => other,
        };
        let at = command.at;
        let (value, changed) = sql::write(
            c,
            &self.session,
            command,
            self.contents.clone(),
            effective_followup,
        )?;
        let mut notification = Notification::NONE;
        if changed {
            notification = Notification::METADATA
                .with_sessions([self.session.clone()])
                .with_topic(CommitTopic::Queue);
        }
        if changed && let Some(&Followup::Interrupt { run, stop }) = effective_followup {
            let stopped = crate::store::StopRun {
                run,
                change: Change {
                    id: stop,
                    at,
                    fact: Fact::StopRequested {
                        diagnostic: STEERING_INTERRUPT.into(),
                        requester: StopRequester::Internal,
                    },
                },
                retract_pending: false,
            }
            .execute(c)?;
            notification = notification.combine(stopped.notification);
        }
        Ok((
            Prepared {
                value,
                changed,
                notification,
            },
            steered,
        ))
    }
}

impl Statement for PreparedEnqueue {
    type Value = QueueCommit;
    type Output = QueueCommit;
    fn retain(&self) -> Vec<Arc<dyn Send + Sync>> {
        vec![Arc::new(self.contents.clone())]
    }
    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        self.execute_with_command(c, self.command.clone())
    }
    fn committed(value: Self::Value) -> Self::Output {
        value
    }
    fn isolated_rejection(error: &StoreError) -> bool {
        matches!(
            error,
            StoreError::InvalidTransition(_)
                | StoreError::StatementRejected { .. }
                | StoreError::RevisionConflict { .. }
                | StoreError::EventConflict
        )
    }
}
struct Rebuild(String);
impl Statement for Rebuild {
    type Value = QueueCommit;
    type Output = QueueCommit;
    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        Ok(Prepared {
            value: sql::rebuild(c, &self.0)?,
            changed: true,
            notification: Notification::METADATA
                .with_sessions([self.0.clone()])
                .with_topic(CommitTopic::Queue),
        })
    }
    fn committed(value: Self::Value) -> Self::Output {
        value
    }
    fn isolated_rejection(error: &StoreError) -> bool {
        PreparedEnqueue::isolated_rejection(error)
    }
}
struct ReadAdmittableFollowup(RunOwner, String, String);
impl Query for ReadAdmittableFollowup {
    type Output = Option<(u64, QueueEntry)>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::admittable_followup(c, &self.0, &self.1, &self.2)
    }
}

struct ReadRevision(String);
impl Query for ReadRevision {
    type Output = u64;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::revision(c, &self.0)
    }
}
struct Read(String);
impl Query for Read {
    type Output = Queue;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::read(c, &self.0, None)
    }
}
struct Steering(String, RunId);
impl Query for Steering {
    type Output = Queue;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::read(c, &self.0, Some(self.1))
    }
}
struct PendingSteerRevision {
    session: String,
    request: RequestId,
    run: RunId,
}
impl Query for PendingSteerRevision {
    type Output = Option<u64>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        use rusqlite::{OptionalExtension, params};

        // Handoffs retain their original interrupted Run across restart and delivery.
        let mut statement = c.prepare_cached(
            "SELECT h.revision FROM agent_queue_items q JOIN agent_queue_heads h USING (session)
             WHERE q.session=?1 AND q.request=?2 AND q.state='pending'
               AND ((q.lane='steering' AND q.target_run=?3) OR (q.lane='followup' AND q.interrupted_run IS NOT NULL))",
        )?;
        statement
            .query_row(
                params![self.session, self.request.0, self.run.to_string()],
                |row| row.get(0),
            )
            .optional()?
            .map(sql::from_sql_integer)
            .transpose()
    }
}
struct ReadHandoff(String, RunId, Option<String>);
impl Query for ReadHandoff {
    type Output = Option<InterruptHandoff>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::interrupt_handoff(c, &self.0, self.1, self.2.as_deref())
    }
}
struct HasPendingSteering(String, RunId);
impl Query for HasPendingSteering {
    type Output = bool;
    fn execute(self, c: &Connection) -> Result<bool, StoreError> {
        c.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM agent_queue_items
             WHERE session=? AND target_run=? AND state='pending' AND lane='steering')",
        )?
        .query_row(rusqlite::params![self.0, self.1.to_string()], |row| {
            row.get(0)
        })
        .map_err(Into::into)
    }
}
struct ReadEntry(String, RequestId);
impl Query for ReadEntry {
    type Output = Option<QueueEntry>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::entry(c, &self.0, &self.1)
    }
}
struct ClaimableCompletion {
    session: String,
    request: RequestId,
    wake: Option<RequestId>,
}
impl Query for ClaimableCompletion {
    type Output = Option<(u64, RequestId)>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let revision = sql::revision(c, &self.session)?;
        let request = sql::claimable_completion(c, &self.session, self.request, self.wake)?;
        Ok(request.map(|request| (revision, request)))
    }
}
struct WorkerReportDelivery(String, String, RunId, bool);
impl Query for WorkerReportDelivery {
    type Output = Option<RequestId>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::worker_report_delivery(c, &self.0, &self.1, self.2, self.3)
    }
}
struct HasEffectiveEntry(String, RequestId, bool);
impl Query for HasEffectiveEntry {
    type Output = bool;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::has_effective_entry(c, &self.0, &self.1, self.2)
    }
}
struct ReadEntryEnqueuedAt(String, RequestId);
impl Query for ReadEntryEnqueuedAt {
    type Output = Option<UnixMillis>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::entry_enqueued_at(c, &self.0, &self.1)
    }
}
pub fn accepts_worker_result(
    db: &Connection,
    session: &str,
    caller: RunId,
    message: &str,
) -> Result<bool, StoreError> {
    Ok(!sql::holding(db, session)?
        && !sql::run_is_stopped(db, caller)?
        && sole_delivery(db, session, caller, message)?)
}

struct SoleDelivery(String, RunId, String);
impl Query for SoleDelivery {
    type Output = bool;
    fn execute(self, c: &Connection) -> Result<bool, StoreError> {
        sole_delivery(c, &self.0, self.1, &self.2)
    }
}

fn sole_delivery(
    c: &Connection,
    session: &str,
    run: RunId,
    message: &str,
) -> Result<bool, StoreError> {
    Ok(c.prepare_cached(
        "SELECT count(*)=1 AND count(CASE WHEN message=?3 AND shared=0 THEN 1 END)=1
             FROM agent_queue_items WHERE session=?1 AND accepted_run=?2",
    )?
    .query_row(
        rusqlite::params![session, run.to_string(), message],
        |row| row.get(0),
    )?)
}

struct IsHolding(String);
impl Query for IsHolding {
    type Output = bool;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::holding(c, &self.0)
    }
}
struct ConsumedWorkerReports {
    session: String,
    workers: Vec<(String, RunId)>,
}

const CONSUMED_WORKER_REPORTS_SQL: &str = "WITH RECURSIVE recipients(run) AS (
         SELECT accepted_run FROM agent_queue_items
         WHERE session=?1 AND request IN (?2,?3) AND accepted_run IS NOT NULL
         UNION
         SELECT s.run FROM recipients r
         CROSS JOIN agent_continuation_successors s ON s.source_run=r.run
         UNION
         SELECT q.accepted_run FROM recipients r
         CROSS JOIN agent_queue_items q
           ON q.session=?1 AND q.interrupted_run=r.run AND q.accepted_run IS NOT NULL
     )
     SELECT EXISTS(
         SELECT 1 FROM recipients r
         CROSS JOIN agent_runs a ON a.run=r.run
         WHERE a.session=?1 AND a.terminal=json_quote('completed')
           AND NOT EXISTS(SELECT 1 FROM agent_continuation_successors WHERE source_run=r.run)
     )";

impl Query for ConsumedWorkerReports {
    type Output = BTreeSet<RunId>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        use maka_agent_facts::message::{finished_run_identity, worker_wake_identity};
        let mut completed = c.prepare_cached(CONSUMED_WORKER_REPORTS_SQL)?;
        let mut consumed = BTreeSet::new();
        for (worker, run) in self.workers {
            let requests = [
                &self.session,
                &worker_wake_identity(&worker, run),
                &finished_run_identity(&worker, run),
            ];
            if completed.query_row(requests, |row| row.get::<_, bool>(0))? {
                consumed.insert(run);
            }
        }
        Ok(consumed)
    }
}

struct OrphanedWorkerReports {
    session: String,
    older_reviews: BTreeSet<RunId>,
    workers: Vec<(String, RunId)>,
}

impl Query for OrphanedWorkerReports {
    type Output = BTreeSet<RunId>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::orphaned_worker_reports(c, &self.session, &self.workers, &self.older_reviews)
    }
}

struct Resolve(String, String);
impl Query for Resolve {
    type Output = MessageResolution;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::resolve(c, &self.0, &self.1)
    }
}
struct MessageWork {
    session: String,
    message: String,
    cursor: Option<(RunId, u64)>,
    limit: u32,
}
impl Query for MessageWork {
    type Output = (MessageResolution, Option<crate::store::RunObservation>);
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let resolution = sql::resolve(c, &self.session, &self.message)?;
        let work = match resolution {
            MessageResolution::Delivered { run, .. }
                if self.cursor.is_none_or(|(id, _)| id == run) =>
            {
                crate::sql::work(
                    c,
                    run,
                    self.cursor.map_or(0, |(_, offset)| offset),
                    self.limit,
                )?
            }
            _ => None,
        };
        Ok((resolution, work))
    }
}
struct ReadContent(String, RequestId, ContentRef);
impl Query for ReadContent {
    type Output = Vec<u8>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::owned_content(c, &self.0, &self.1, &self.2)
    }
}
struct PreservesCompletionsAfterStop(RunId);
impl Query for PreservesCompletionsAfterStop {
    type Output = bool;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::preserves_completions_after_stop(c, self.0)
    }
}
struct Ready(RunOwner, Option<ReadyCursor>, u32);
impl Query for Ready {
    type Output = Vec<ReadyEntry>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::ready(c, &self.0, self.1.as_ref(), self.2)
    }
}

struct ReadMessageEntry(String, String);
impl Query for ReadMessageEntry {
    type Output = Option<QueueEntry>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::message_entry(c, &self.0, &self.1)
    }
}
#[cfg(test)]
mod tests {
    use super::CONSUMED_WORKER_REPORTS_SQL;
    use rusqlite::Connection;

    #[test]
    fn consumed_worker_reports_plan_drives_from_recipients_without_session_scans() {
        let conn = Connection::open_in_memory().expect("open memory sqlite");
        let migrations: Vec<_> = maka_event_log::ROOT_MIGRATIONS
            .iter()
            .chain(crate::MIGRATIONS)
            .copied()
            .collect();
        maka_event_log::migration::run(&conn, &migrations).expect("run migrations");

        let mut stmt = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {CONSUMED_WORKER_REPORTS_SQL}"))
            .expect("prepare explain");
        let plan: Vec<String> = stmt
            .query_map(["s_baka", "wake_id", "comp_id"], |row| {
                row.get::<_, String>(3)
            })
            .expect("query plan")
            .collect::<Result<_, _>>()
            .expect("collect plan");
        let joined = plan.join(
            "
",
        );
        assert!(
            joined.contains(
                "USING COVERING INDEX agent_queue_items_interrupted_run (session=? AND interrupted_run=?"
            ),
            "expected covering index lookup by (session, interrupted_run), got:\n{joined}"
        );
        assert!(
            joined.contains("SEARCH a USING INDEX sqlite_autoindex_agent_runs_1 (run=?)"),
            "expected agent_runs PK lookup driven by recipients, got:\n{joined}"
        );
        assert!(
            !joined.contains("agent_runs_session"),
            "final join must point-lookup agent_runs by run PK, not scan session:
{joined}"
        );
        assert!(
            !joined.contains("AUTOMATIC"),
            "query plan must not materialize automatic transient indexes:
{joined}"
        );
    }
}
