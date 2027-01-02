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

use crate::{fold::RunView, sql};
use maka_agent_facts::durable::*;
use maka_event_log::{
    CommitTopic, StoreError,
    connection::Query,
    root_store::DataWriter,
    writeback::{Notification, Prepared, Statement},
};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex, Weak},
};
use tokio::sync::RwLock;

pub(crate) fn invalid(reason: impl Into<String>) -> StoreError {
    StoreError::InvalidTransition(reason.into())
}

/// A captured caller's data checks, never an authority token or a new admission.
#[derive(Clone)]
pub struct CallerFence {
    pub execution: ExecutionIdentity,
    pub expected_basis: Option<maka_sandbox::workspace::PermissionBasis>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CallerStatus {
    Current,
    Unavailable,
    AuthorizationChanged,
}
impl CallerFence {
    pub fn status(&self, connection: &Connection) -> Result<CallerStatus, StoreError> {
        if !crate::interactions::sql::active_session(connection, &self.execution.session_id)? {
            return Ok(CallerStatus::Unavailable);
        }
        if self.execution.is_automation() {
            return Ok(match self.expected_basis {
                Some(basis)
                    if crate::interactions::sql::current_basis(
                        connection,
                        &self.execution.session_id,
                    )? == Some(basis) =>
                {
                    CallerStatus::Current
                }
                _ => CallerStatus::AuthorizationChanged,
            });
        }
        let exists: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_runs WHERE run=?1 AND session=?2)",
            rusqlite::params![self.execution.run_id.to_string(), self.execution.session_id],
            |row| row.get(0),
        )?;
        if !exists {
            return Ok(CallerStatus::Unavailable);
        }
        let view = sql::load(connection, self.execution.run_id, &[], false)?;
        if view.run != self.execution.run_id
            || view.spec.session_id != self.execution.session_id
            || !matches!(view.spec.origin, RunOrigin::Local)
            || view.stopped
            || view.terminal.is_some()
        {
            return Ok(CallerStatus::Unavailable);
        }
        if let Some(expected) = self.expected_basis
            && (view.spec.permission_basis != expected
                || crate::interactions::sql::current_basis(connection, &self.execution.session_id)?
                    != Some(expected))
        {
            return Ok(CallerStatus::AuthorizationChanged);
        }
        Ok(CallerStatus::Current)
    }
}

mod admission;
mod calls;
mod content;
pub(crate) mod fallback;
mod local;
pub use local::LocalResult;
mod metadata;
pub(crate) use metadata::latest_message_backend;
pub use metadata::{NotificationAttention, NotificationState};
mod publication;
pub(crate) mod quiescence;
mod removal;
pub use content::{ContentBlob, ImmutableContentBody};
pub use publication::PublicationRead;
pub use quiescence::{
    SessionObligation, SessionQuiescence, SessionQuiescenceGuard, unarchived_descendants_in_tx,
};

/// A trusted native domain's read-only check on the original Root transaction.
/// It must not start effects, re-enter the writer, or reconstruct authority from data.
pub trait AdmissionGuard: Send + Sync {
    fn validate(&self, c: &Connection, run: RunId, spec: &RunSpec) -> Result<(), StoreError>;
}

pub(crate) trait WorkFactsWrite: Send + Sync {
    fn apply(&self, c: &Connection) -> Result<Prepared<()>, StoreError>;
}

impl<S: Statement<Value = (), Output = ()> + Sync> WorkFactsWrite for S {
    fn apply(&self, c: &Connection) -> Result<Prepared<()>, StoreError> {
        self.execute(c)
    }
}

/// Prepared once before admission. Retain this original object/id if observing
/// the commit becomes uncertain; constructing another Admission is another Run.
#[derive(Clone)]
pub struct Admission {
    pub(crate) run: RunId,
    pub(crate) id: FactId,
    pub(crate) spec: RunSpec,
    pub(crate) at: UnixMillis,
    pub(crate) contents: Vec<ContentBlob>,
    pub(crate) queue: Option<crate::queue::Consume>,
    pub(crate) guard: Option<Arc<dyn AdmissionGuard>>,
    pub(crate) work_facts_write: Option<Arc<dyn WorkFactsWrite>>,
    pub(crate) goal_completion_owner: Option<String>,
}
impl Admission {
    pub fn new(spec: RunSpec, at: UnixMillis, contents: Vec<ContentBlob>) -> Self {
        Self::with_identity(RunId::new(), spec, at, contents)
    }
    pub fn with_identity(
        run: RunId,
        spec: RunSpec,
        at: UnixMillis,
        contents: Vec<ContentBlob>,
    ) -> Self {
        Self {
            run,
            id: FactId::new(),
            spec,
            at,
            contents,
            queue: None,
            guard: None,
            work_facts_write: None,
            goal_completion_owner: None,
        }
    }
    /// Inert post-admission projection, not a receipt or a reservation. Only expose
    /// it as an admitted execution after the original Root transaction commits.
    pub fn preview(&self) -> Result<RunView, StoreError> {
        let blob = ContentBlob::json(&self.spec)?;
        let mut view = RunView::admitted(self.run, self.spec.clone())?;
        view.apply(&RecordedFact {
            schema_version: SCHEMA_VERSION,
            id: self.id,
            run: self.run,
            revision: 1,
            at: self.at,
            fact: Fact::RunAdmitted {
                spec: blob.reference().clone(),
            },
        })?;
        Ok(view)
    }
    pub fn with_guard(mut self, guard: Arc<dyn AdmissionGuard>) -> Self {
        self.guard = Some(guard);
        self
    }
    pub fn with_queue(mut self, consume: crate::queue::Consume) -> Self {
        self.queue = Some(consume);
        self
    }
    pub fn with_work_facts_delta(
        mut self,
        delta: ContentBlob,
        write: impl Statement<Value = (), Output = ()> + Sync,
    ) -> Self {
        self.spec.work_facts_delta = Some(delta.reference().clone());
        self.contents.push(delta);
        self.work_facts_write = Some(Arc::new(write));
        self
    }
    pub fn with_goal_completion_owner(mut self, owner: String) -> Self {
        self.goal_completion_owner = Some(owner);
        self
    }
    pub fn run(&self) -> RunId {
        self.run
    }
    pub fn fact_id(&self) -> FactId {
        self.id
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Change {
    pub id: FactId,
    pub at: UnixMillis,
    pub fact: Fact,
}
impl Change {
    pub fn new(fact: Fact, at: UnixMillis) -> Self {
        Self {
            id: FactId::new(),
            at,
            fact,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Head {
    pub revision: u64,
    pub control_version: u64,
}
impl From<&RunView> for Head {
    fn from(view: &RunView) -> Self {
        Self {
            revision: view.revision,
            control_version: view.control_version,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Commit {
    pub head: Head,
    pub facts: Vec<RecordedFact>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReadyRun {
    pub run: RunId,
    pub admission_sequence: u64,
    pub session_id: String,
    pub purpose: DriverPurpose,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DriverPurpose {
    Business,
    LateExternalCleanup { task: ExternalTaskId },
    LateModelCleanup,
}

#[derive(Clone, Debug)]
pub struct ModelCleanupItem {
    pub owner: RunOwner,
    pub execution: ExecutionIdentity,
    pub attempt: ModelAttemptId,
    pub step: StepId,
    pub request: ContentRef,
    pub upstream: serde_json::Value,
}
#[derive(Clone, Debug)]
pub struct CleanupFrontier {
    pub run: RunId,
    pub head: Head,
    pub owner: RunOwner,
    pub session_id: String,
    pub turn_id: String,
    pub backend: ContentRef,
    pub task: ExternalTaskId,
    pub descriptor: ContentRef,
    pub binding: Option<ContentRef>,
    pub cleanup: maka_plugin_core::operation::OperationCleanup,
    pub not_before: Option<UnixMillis>,
    pub has_creation_evidence: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AnswerPage {
    pub offset: u64,
    pub high_water: u64,
    pub text: String,
    pub next: Option<u64>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunObservation {
    pub view: RunView,
    pub answer: AnswerPage,
    pub pending_interactions: u64,
}

/// One domain per live native Root, explicitly shared across activations and
/// Store clones. It cannot be decoded from a RunSpec or a Root's serialized id.
#[derive(Clone)]
pub struct DriverDomain {
    inner: Arc<Domain>,
}
struct Domain {
    data: DataWriter,
    host_start: tokio::sync::OnceCell<u64>,
    /// Maps each RunId with live tickets to its per-Run driver slot.
    /// Held only for map lookup/insert/remove; never held across SQL or I/O.
    slots: Mutex<HashMap<RunId, Weak<RunSlot>>>,
}
impl Domain {
    fn slot(self: &Arc<Self>, run: RunId) -> Result<Arc<RunSlot>, StoreError> {
        let mut slots = self
            .slots
            .lock()
            .map_err(|_| invalid("poisoned driver domain"))?;
        if let Some(slot) = slots.get(&run).and_then(Weak::upgrade) {
            return Ok(slot);
        }
        let slot = Arc::new(RunSlot {
            run,
            domain: self.clone(),
            current: RwLock::new(Weak::new()),
            revision_hints: Mutex::new(RevisionHints::default()),
        });
        slots.insert(run, Arc::downgrade(&slot));
        Ok(slot)
    }

    fn live_slot(&self, run: RunId) -> Option<Arc<RunSlot>> {
        self.slots
            .lock()
            .ok()
            .and_then(|slots| slots.get(&run).and_then(Weak::upgrade))
    }

    async fn current_ticket(&self, run: RunId) -> Result<Option<Arc<Ticket>>, StoreError> {
        let slot = {
            let slots = self
                .slots
                .lock()
                .map_err(|_| invalid("poisoned driver domain"))?;
            slots.get(&run).and_then(Weak::upgrade)
        };
        let Some(slot) = slot else {
            return Ok(None);
        };
        Ok(slot.current.read().await.upgrade())
    }
}
#[derive(Default)]
struct RevisionHints {
    committed: u64,
    reserved: u64,
    in_flight: usize,
}

impl RevisionHints {
    fn reserve(&mut self, change_count: usize) -> Option<u64> {
        if change_count == 0 || self.committed == 0 {
            return None;
        }
        let base = self.reserved.max(self.committed);
        self.reserved = base.saturating_add(change_count as u64);
        self.in_flight += 1;
        Some(base)
    }

    fn release(&mut self) {
        self.in_flight = self.in_flight.saturating_sub(1);
        if self.in_flight == 0 {
            self.reserved = self.committed;
        }
    }

    fn record_committed(&mut self, revision: u64) {
        self.committed = self.committed.max(revision);
        if self.in_flight == 0 {
            self.reserved = self.committed;
        } else {
            self.reserved = self.reserved.max(self.committed);
        }
    }
}

struct HintReservation {
    slot: Arc<RunSlot>,
}

impl Drop for HintReservation {
    fn drop(&mut self) {
        if let Ok(mut hints) = self.slot.revision_hints.lock() {
            hints.release();
        }
    }
}

struct RunSlot {
    run: RunId,
    domain: Arc<Domain>,
    /// Shared-locked during SQL work on dedicated event-log worker threads;
    /// exclusively locked asynchronously during takeover so cancellation before
    /// acquiring the lock leaves the prior driver intact and acquiring the lock
    /// swaps and retires the prior driver within the same poll.
    current: RwLock<Weak<Ticket>>,
    /// Best-effort committed and speculatively reserved revision cursor used only
    /// to pre-encode unpinned facts off the writer thread; sql::append verifies
    /// exact revision match and falls back on any mismatch.
    revision_hints: Mutex<RevisionHints>,
}
impl Drop for RunSlot {
    fn drop(&mut self) {
        if let Ok(mut slots) = self.domain.slots.lock()
            && slots
                .get(&self.run)
                .is_some_and(|entry| std::ptr::eq(entry.as_ptr(), self))
        {
            slots.remove(&self.run);
        }
    }
}
impl RunSlot {
    fn reserve_hint(
        slot: &Arc<Self>,
        change_count: usize,
    ) -> (Option<u64>, Option<HintReservation>) {
        let Ok(mut hints) = slot.revision_hints.lock() else {
            return (None, None);
        };
        let Some(base) = hints.reserve(change_count) else {
            return (None, None);
        };
        drop(hints);
        (
            Some(base),
            Some(HintReservation {
                slot: Arc::clone(slot),
            }),
        )
    }

    fn record_committed(&self, revision: u64) {
        if let Ok(mut hints) = self.revision_hints.lock() {
            hints.record_committed(revision);
        }
    }

    async fn install(
        &self,
        ticket: &Arc<Ticket>,
        check_blocks: Option<DriverPurpose>,
    ) -> Option<DriverClaim> {
        let mut guard = self.current.write().await;
        let previous = guard.upgrade();
        let allowed = match check_blocks {
            Some(purpose) => !previous.as_ref().is_some_and(|old| old.blocks(purpose)),
            None => true,
        };
        if !allowed {
            return None;
        }
        *guard = Arc::downgrade(ticket);
        drop(guard);
        if let Some(previous) = previous {
            previous.retirement.cancel();
        }
        Some(DriverClaim {
            ticket: ticket.clone(),
        })
    }
}
struct Ticket {
    run: RunId,
    session: String,
    slot: Arc<RunSlot>,
    purpose: DriverPurpose,
    retirement: tokio_util::sync::CancellationToken,
    // Immutable publications may retain this ticket after its driver stops.
    active: std::sync::atomic::AtomicBool,
}
impl Ticket {
    fn domain(&self) -> &Arc<Domain> {
        &self.slot.domain
    }
    fn blocks(&self, requested: DriverPurpose) -> bool {
        match requested {
            DriverPurpose::LateExternalCleanup { .. } | DriverPurpose::LateModelCleanup => true,
            DriverPurpose::Business => {
                matches!(self.purpose, DriverPurpose::Business)
                    && self.active.load(std::sync::atomic::Ordering::Acquire)
            }
        }
    }
}
#[derive(Clone)]
pub struct DriverClaim {
    ticket: Arc<Ticket>,
}
impl DriverClaim {
    pub fn deactivate(&self) {
        self.ticket
            .active
            .store(false, std::sync::atomic::Ordering::Release);
    }
    pub fn purpose(&self) -> DriverPurpose {
        self.ticket.purpose
    }
    pub fn retirement(&self) -> tokio_util::sync::CancellationToken {
        self.ticket.retirement.clone()
    }
    pub fn run(&self) -> RunId {
        self.ticket.run
    }
    pub(crate) fn with_current<T>(
        &self,
        data: &DataWriter,
        f: impl FnOnce() -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        if !data.same_root(&self.ticket.domain().data) {
            return Err(invalid("driver claim belongs to another Root owner"));
        }
        let current = self.ticket.slot.current.blocking_read();
        if !Weak::ptr_eq(&current, &Arc::downgrade(&self.ticket)) {
            return Err(invalid("superseded driver claim"));
        }
        f()
    }
}
impl DriverDomain {
    pub fn new(data: DataWriter) -> Result<Self, StoreError> {
        if !data.same_root(&data) {
            return Err(invalid("closed driver Root"));
        }
        Ok(Self {
            inner: Arc::new(Domain {
                data,
                host_start: Default::default(),
                slots: Mutex::new(HashMap::new()),
            }),
        })
    }
}
#[derive(Clone)]
pub struct Store {
    data: DataWriter,
    domain: DriverDomain,
}
pub struct ProviderToolLookup {
    pub attempt: ModelAttemptId,
    pub call_id: String,
}

pub struct LiveAuthority<T> {
    pub verified_spec: Option<(RunSpec, ContentRef)>,
    pub session: Option<maka_event_log::sessions::SessionRecord<T>>,
    pub provider_tool: Option<(Option<crate::fold::Attempt>, Option<crate::fold::Tool>)>,
}

pub struct DriverToolAdmission {
    pub verified_spec: Option<(RunSpec, ContentRef)>,
    pub tool: Option<crate::fold::Tool>,
    pub admission_revision: Option<u64>,
}

struct LastFactSequence;
impl Query for LastFactSequence {
    type Output = u64;

    fn execute(self, c: &Connection) -> Result<u64, StoreError> {
        Ok(c.query_row(
            "SELECT coalesce(max(sequence),0) FROM agent_facts",
            [],
            |row| row.get(0),
        )?)
    }
}

struct PriorCellStart(RunId, FactId, u64);
impl Query for PriorCellStart {
    type Output = bool;

    fn execute(self, c: &Connection) -> Result<bool, StoreError> {
        Ok(c.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_facts WHERE id=? AND run=? AND sequence<=?)",
            rusqlite::params![self.1.to_string(), self.0.to_string(), self.2],
            |row| row.get(0),
        )?)
    }
}

impl Store {
    pub async fn capture_host_start(&self) -> Result<(), StoreError> {
        self.domain
            .inner
            .host_start
            .get_or_try_init(|| self.data.query(LastFactSequence))
            .await?;
        Ok(())
    }

    pub async fn cell_started_before_host(
        &self,
        run: RunId,
        cell: maka_agent_facts::cells::CellId,
    ) -> Result<bool, StoreError> {
        let Some(&through) = self.domain.inner.host_start.get() else {
            return Ok(false);
        };
        self.data
            .query(PriorCellStart(run, cell.started_fact_id(), through))
            .await
    }

    pub fn prepare_admission(
        &self,
        admission: Admission,
    ) -> maka_event_log::root_store::DataChange {
        self.data.prepare(Admit(admission))
    }
    pub fn with_data_writer(&self, data: DataWriter) -> Result<Self, StoreError> {
        self.validate_root(&data)?;
        Ok(Self {
            data,
            domain: self.domain.clone(),
        })
    }

    pub async fn imported_sessions(
        &self,
        owner: RunOwner,
        prefix: String,
        after: Option<String>,
        limit: u32,
    ) -> Result<crate::session_history::snapshot::ImportedSessions, StoreError> {
        self.data
            .query(crate::session_history::snapshot::ImportedSessionIds(
                owner, prefix, after, limit,
            ))
            .await
    }
    pub async fn latest_imported_sessions_by_source(
        &self,
        owner: RunOwner,
        prefix: String,
        adapter: String,
        external_session_ids: Vec<String>,
    ) -> Result<std::collections::HashMap<String, String>, StoreError> {
        self.data
            .query(
                crate::session_history::snapshot::LatestImportedSessionsBySource {
                    owner,
                    prefix,
                    adapter,
                    external_session_ids,
                },
            )
            .await
    }
    pub async fn publication_item(
        &self,
        run: RunId,
        key: maka_agent_facts::external_publication::ExternalPublicationKey,
    ) -> Result<Option<crate::external_publication::PublicationItem>, StoreError> {
        crate::cold_archive::query_run_or_thaw(
            &self.data,
            run,
            false,
            crate::external_publication::ReadItem(run, key),
        )
        .await
    }
    pub async fn publication_for_task(
        &self,
        run: RunId,
        task: ExternalTaskId,
    ) -> Result<Option<crate::external_publication::ExternalPublication>, StoreError> {
        crate::cold_archive::query_run_or_thaw(
            &self.data,
            run,
            false,
            crate::external_publication::ReadPublication(run, task),
        )
        .await
    }
    pub async fn compaction_fallback(
        &self,
        run: RunId,
        summary_step: StepId,
    ) -> Result<Option<StepId>, StoreError> {
        fallback::compaction_fallback(&self.data, run, summary_step).await
    }
    pub async fn compaction_progress(
        &self,
        run: RunId,
        current_main: StepId,
    ) -> Result<Option<FactId>, StoreError> {
        fallback::compaction_progress(&self.data, run, current_main).await
    }
    pub async fn ready_summary(
        &self,
        run: RunId,
        step: StepId,
        current_attempt: Option<ModelAttemptId>,
    ) -> Result<Option<ModelAttemptId>, StoreError> {
        self.data
            .query(fallback::ReadySummary(run, step, current_attempt))
            .await
    }
    pub async fn compaction_options(
        &self,
        run: RunId,
        capture: &ContentRef,
        key: Option<&ToolKey>,
    ) -> Result<maka_agent_facts::context::CompactionOptions, StoreError> {
        match key {
            Some(key) => {
                self.data
                    .query(sql::compaction::ReadCompactionOptions(
                        run,
                        capture.clone(),
                        key.clone(),
                    ))
                    .await
            }
            None => Ok(Default::default()),
        }
    }
    pub async fn count_matching_failed_proactive_summaries(
        &self,
        run: RunId,
        main_step: StepId,
        options: maka_agent_facts::context::CompactionOptions,
        stop_after: u64,
    ) -> Result<u64, StoreError> {
        self.data
            .query(sql::compaction::CountMatchingFailedProactiveSummaries {
                run,
                main_step,
                options,
                stop_after,
            })
            .await
    }
    pub async fn previous_proactive_summary(
        &self,
        view: &RunView,
    ) -> Result<Option<maka_agent_facts::context::SummaryOrigin>, StoreError> {
        let Some(step) = view.current_step else {
            return Ok(None);
        };
        self.data
            .query(sql::compaction::PreviousProactiveSummary(view.run, step))
            .await
    }
    pub async fn finished_or_stopped(
        &self,
        owner: RunOwner,
        runs: Vec<RunId>,
    ) -> Result<std::collections::BTreeSet<RunId>, StoreError> {
        metadata::finished_or_stopped(&self.data, owner, runs).await
    }
    pub async fn ensure_diagnostics(&self, owner: RunOwner) -> Result<(), StoreError> {
        crate::diagnostics::ensure_owner(&self.data, owner).await
    }
    pub fn diagnostics(
        &self,
        owner: RunOwner,
        session: String,
    ) -> Result<crate::diagnostics::DiagnosticsStore, StoreError> {
        crate::diagnostics::DiagnosticsStore::new(self.data.clone(), owner, session)
    }
    pub fn artifacts(&self) -> crate::artifacts::ArtifactStore {
        crate::artifacts::ArtifactStore::new(self.data.clone())
    }
    pub fn rooms(&self, owner: RunOwner) -> crate::room::RoomStore {
        crate::room::RoomStore::new(self.data.clone(), owner)
    }
    pub fn cells(&self) -> crate::cells::CellsStore {
        crate::cells::CellsStore::new(self.data.clone())
    }
    pub fn usage(&self) -> crate::usage::UsageStore {
        crate::usage::UsageStore::new(self.data.clone())
    }
    pub fn session_history(
        &self,
        owner: RunOwner,
        session: String,
    ) -> crate::session_history::SessionHistory {
        crate::session_history::SessionHistory::new(self.data.clone(), owner, session)
    }
    pub fn catalog(
        &self,
        owner: RunOwner,
        prefix: String,
    ) -> Result<crate::session_catalog::SessionCatalog, StoreError> {
        crate::session_catalog::SessionCatalog::new(self.data.clone(), owner, prefix)
    }
    pub fn recall(
        &self,
        owner: RunOwner,
        prefix: String,
    ) -> Result<crate::recall::RecallStore, StoreError> {
        crate::recall::RecallStore::new(self.data.clone(), owner, prefix)
    }
    pub async fn external_effect(
        &self,
        run: RunId,
        key: maka_agent_facts::external_effects::ExternalEffectKey,
    ) -> Result<Option<crate::external_effects::ExternalEffect>, StoreError> {
        crate::cold_archive::query_run_or_thaw(
            &self.data,
            run,
            false,
            crate::external_effects::ReadEffect(run, key),
        )
        .await
    }
    pub async fn observe_artifacts(
        &self,
        run: RunId,
        changes: Vec<Change>,
        contents: Vec<ContentBlob>,
        writes: Vec<maka_agent_facts::event::ProjectionArtifactWrite>,
    ) -> Result<Commit, StoreError> {
        let slot = self.domain.inner.live_slot(run);
        let (hint_revision, _hint_guard) = slot
            .as_ref()
            .map(|s| RunSlot::reserve_hint(s, changes.len()))
            .unwrap_or((None, None));
        self.data
            .write(ObserveArtifacts(Append {
                run,
                expected: None,
                hint_revision,
                slot,
                changes,
                contents,
                precomputed_facts: Vec::new(),
                steering: None,
                mode: Mode::Late,
                artifacts: crate::artifacts::ArtifactBatch::new(writes),
            }))
            .await
    }
    pub fn prepare_control(
        &self,
        run: RunId,
        head: Head,
        changes: Vec<Change>,
        contents: Vec<ContentBlob>,
    ) -> maka_event_log::root_store::DataChange {
        self.data.prepare(Append {
            run,
            expected: Some(head),
            hint_revision: None,
            slot: self.domain.inner.live_slot(run),
            changes,
            contents,
            precomputed_facts: Vec::new(),
            steering: None,
            mode: Mode::Control,
            artifacts: Default::default(),
        })
    }
    /// Stop this exact Run at its current head. The first Stop while latest also
    /// settles what is queued for the Session and reports that Session fence.
    pub fn stop_run_statement(
        &self,
        run: RunId,
        id: FactId,
        at: UnixMillis,
        requester: StopRequester,
    ) -> StopRun {
        StopRun {
            run,
            change: Change {
                id,
                at,
                fact: Fact::StopRequested {
                    diagnostic: match requester {
                        StopRequester::User => crate::queue::USER_STOP,
                        StopRequester::Session { .. } => crate::queue::SESSION_STOP,
                        StopRequester::Internal => "internal_stop",
                    }
                    .into(),
                    requester,
                },
            },
            retract_pending: true,
        }
    }
    pub async fn missing_external_returns(
        &self,
        spec: &RunSpec,
        scope: crate::external_effects::MissingReturnScope,
    ) -> Result<Vec<crate::external_effects::MissingReturn>, StoreError> {
        self.data
            .query(crate::external_effects::MissingReturns {
                owner: spec.owner.clone(),
                session: spec.session_id.clone(),
                binding: spec.permission_basis.binding.id,
                scope,
            })
            .await
    }

    pub async fn external_effect_descriptor(
        &self,
        run: RunId,
        key: maka_agent_facts::external_effects::ExternalEffectKey,
    ) -> Result<maka_agent_facts::external_effects::ExternalEffectDescriptor, StoreError> {
        crate::cold_archive::query_run_or_thaw(
            &self.data,
            run,
            false,
            crate::external_effects::ReadDescriptor(run, key),
        )
        .await
    }

    pub async fn read_external_return(
        &self,
        run: RunId,
        reference: ContentRef,
    ) -> Result<maka_agent_facts::external_effects::ExternalReturn, StoreError> {
        crate::cold_archive::query_run_or_thaw(
            &self.data,
            run,
            false,
            crate::external_effects::ReadReturn(run, reference),
        )
        .await
    }
    pub fn new(data: DataWriter, domain: DriverDomain) -> Result<Self, StoreError> {
        if !data.same_root(&domain.inner.data) {
            return Err(invalid("driver domain belongs to another Root owner"));
        }
        Ok(Self { data, domain })
    }
    async fn driver_mode(
        &self,
        claim: &DriverClaim,
        _changes: &[Change],
    ) -> Result<Mode, StoreError> {
        Ok(Mode::Driver(claim.clone()))
    }
    pub fn validate_root(&self, data: &DataWriter) -> Result<(), StoreError> {
        if self.data.same_root(data) {
            Ok(())
        } else {
            Err(invalid("Agent Store belongs to another Root owner"))
        }
    }
    pub fn interactions(&self) -> crate::interactions::InteractionsStore {
        crate::interactions::InteractionsStore::new(self.data.clone())
    }
    pub fn queue(&self) -> crate::queue::QueueStore {
        crate::queue::QueueStore::new(self.data.clone())
    }
    pub fn subscribe(&self) -> Result<tokio::sync::watch::Receiver<()>, StoreError> {
        self.data.subscribe_changes()
    }
    pub fn subscribe_driver(
        &self,
        claim: &DriverClaim,
    ) -> Result<maka_event_log::SessionSubscription, StoreError> {
        if !Arc::ptr_eq(&self.domain.inner, claim.ticket.domain()) {
            return Err(invalid("foreign driver claim"));
        }
        self.data.subscribe_session(&claim.ticket.session)
    }
    pub async fn driver_frontier(&self, claim: &DriverClaim) -> Result<RunView, StoreError> {
        self.read_driver(claim, DriverRead::Execute).await
    }
    /// Validate live business driver authority, Run spec identity, one admitted
    /// tool record, its canonical ToolAdmitted revision, and optional Run-owned
    /// content reference in a single shared-Root SQLite read snapshot.
    pub async fn driver_tool_admission(
        &self,
        claim: &DriverClaim,
        expected_spec: Option<ContentRef>,
        tool: ToolKey,
        verify_owned: Option<ContentRef>,
    ) -> Result<DriverToolAdmission, StoreError> {
        if !Arc::ptr_eq(&self.domain.inner, claim.ticket.domain()) {
            return Err(invalid("foreign driver claim"));
        }
        self.data
            .query(ReadDriverToolAdmission {
                claim: claim.clone(),
                expected_spec,
                tool,
                verify_owned,
            })
            .await
    }
    /// Validate live business driver authority, Run spec identity, visible Session
    /// record, optional Provider tool obligation, optional memory reads, and optional
    /// Run-owned content reference in a single shared-Root SQLite read snapshot.
    #[allow(clippy::too_many_arguments)]
    pub async fn check_live_authority<T: serde::de::DeserializeOwned + Send + 'static>(
        &self,
        claim: &DriverClaim,
        allow_stopped: bool,
        expected_spec: Option<ContentRef>,
        session_id: String,
        provider_tool: Option<ProviderToolLookup>,
        verify_owned: Option<ContentRef>,
    ) -> Result<LiveAuthority<T>, StoreError> {
        if !Arc::ptr_eq(&self.domain.inner, claim.ticket.domain()) {
            return Err(invalid("foreign driver claim"));
        }
        self.data
            .query(CheckLiveAuthority::<T> {
                claim: claim.clone(),
                allow_stopped,
                expected_spec,
                session_id,
                provider_tool,
                verify_owned,
                _session: std::marker::PhantomData,
            })
            .await
    }
    /// Read original obligations after Stop through the same current physical claim.
    /// This does not authorize new admission or dispatch.
    pub async fn original_driver_frontier(
        &self,
        claim: &DriverClaim,
    ) -> Result<RunView, StoreError> {
        self.read_driver(claim, DriverRead::ObserveOriginal).await
    }
    async fn read_driver(
        &self,
        claim: &DriverClaim,
        access: DriverRead,
    ) -> Result<RunView, StoreError> {
        if !Arc::ptr_eq(&self.domain.inner, claim.ticket.domain()) {
            return Err(invalid("foreign driver claim"));
        }
        self.data
            .query(ReadDriver {
                claim: claim.clone(),
                access,
            })
            .await
    }
    pub async fn find_run(&self, run: RunId) -> Result<Option<RunView>, StoreError> {
        crate::cold_archive::query_run_or_thaw(&self.data, run, false, FindRun(run)).await
    }
    /// Load a run only if it belongs to `(owner, session)`; checks scope inside the same
    /// snapshot before thawing so mismatched lookups never thaw another session's cold archive.
    pub async fn find_run_in_session(
        &self,
        owner: &RunOwner,
        session: &str,
        run: RunId,
    ) -> Result<Option<RunView>, StoreError> {
        let owner_json = serde_json::to_string(owner)?;
        for _ in 0..4 {
            match self
                .data
                .query(FindRunInSession {
                    owner_json: owner_json.clone(),
                    session: session.to_owned(),
                    run,
                })
                .await?
            {
                ScopedRunRead::Hot(view) => return Ok(view.map(|view| *view)),
                ScopedRunRead::Cold => {
                    let _ = crate::cold_archive::ensure_thawed(&self.data, owner, session).await?;
                }
            }
        }
        Err(invalid(
            "cold session archive refroze concurrently while reading scoped run",
        ))
    }
    /// Read all recorded step request refs and external steering descriptor refs for a Run
    /// in chronological order, including completed historical steps omitted by sparse frontiers.
    pub async fn run_steering_refs(
        &self,
        run: RunId,
    ) -> Result<crate::sql::RunSteeringRefs, StoreError> {
        crate::cold_archive::query_run_or_thaw(&self.data, run, false, ReadRunSteeringRefs(run))
            .await
    }
    /// Whether a tool outside `except` returned a result or an error in this Run,
    /// either as a direct call or inside a code cell. Calls made in the
    /// `current` model attempt do not count: that model has not seen their results.
    pub async fn run_tool_returned(
        &self,
        run: RunId,
        current: Option<ModelAttemptId>,
        except: &[&str],
    ) -> Result<bool, StoreError> {
        crate::cold_archive::query_run_or_thaw(
            &self.data,
            run,
            false,
            RunToolReturned {
                run,
                current: current.map(|attempt| attempt.to_string()),
                except: except.iter().map(|name| name.to_string()).collect(),
            },
        )
        .await
    }
    pub async fn fact(&self, run: RunId, id: FactId) -> Result<Option<RecordedFact>, StoreError> {
        crate::cold_archive::query_run_or_thaw(&self.data, run, false, ReadFact { run, id }).await
    }
    pub async fn fact_barrier(
        &self,
        run: RunId,
        id: FactId,
    ) -> Result<Option<RecordedFact>, StoreError> {
        crate::cold_archive::query_run_or_thaw(&self.data, run, true, ReadFact { run, id }).await
    }
    pub async fn ready_runs(
        &self,
        owner: RunOwner,
        at: UnixMillis,
        after: Option<u64>,
        limit: u32,
    ) -> Result<Vec<ReadyRun>, StoreError> {
        self.ready_runs_with_cause(owner, at, after, limit, ReadyCause::Ordinary)
            .await
    }
    pub async fn ready_runs_with_cause(
        &self,
        owner: RunOwner,
        at: UnixMillis,
        after: Option<u64>,
        limit: u32,
        cause: ReadyCause,
    ) -> Result<Vec<ReadyRun>, StoreError> {
        self.data
            .query(ReadReady {
                owner,
                at,
                after,
                limit,
                cause,
            })
            .await
    }
    pub async fn next_due_wait(&self, owner: RunOwner) -> Result<Option<UnixMillis>, StoreError> {
        self.data
            .query(ReadNextDue(owner, None, ReadyCause::Ordinary))
            .await
    }
    pub async fn next_due_after(
        &self,
        owner: RunOwner,
        at: UnixMillis,
    ) -> Result<Option<UnixMillis>, StoreError> {
        self.next_due_after_with_cause(owner, at, ReadyCause::Ordinary)
            .await
    }
    pub async fn next_due_after_with_cause(
        &self,
        owner: RunOwner,
        at: UnixMillis,
        cause: ReadyCause,
    ) -> Result<Option<UnixMillis>, StoreError> {
        self.data.query(ReadNextDue(owner, Some(at), cause)).await
    }
    pub async fn latest_run(&self, session: String) -> Result<Option<RunId>, StoreError> {
        self.data.query(ReadLatest(session)).await
    }
    pub async fn latest_runs(
        &self,
        sessions: Vec<String>,
    ) -> Result<BTreeMap<String, LatestRun>, StoreError> {
        if sessions.is_empty() {
            return Ok(BTreeMap::new());
        }
        self.data.query(ReadLatestRuns(sessions)).await
    }
    pub async fn latest_run_is_active(&self, session: String) -> Result<bool, StoreError> {
        self.data.query(ReadLatestIsActive(session)).await
    }
    pub async fn work(
        &self,
        run: RunId,
        offset: u64,
        limit: u32,
    ) -> Result<Option<RunObservation>, StoreError> {
        crate::cold_archive::query_run_or_thaw(
            &self.data,
            run,
            false,
            ReadWork { run, offset, limit },
        )
        .await
    }
    pub async fn admit(&self, admission: Admission) -> Result<Commit, StoreError> {
        self.data.write(Admit(admission)).await
    }
    /// The actual native owner explicitly replaces its previous physical driver.
    /// Nothing in the returned projection is sufficient to construct this token.
    pub async fn claim(&self, run: RunId) -> Result<DriverClaim, StoreError> {
        let view = self.frontier(run).await?;
        if !matches!(view.spec.origin, RunOrigin::Local) || view.terminal.is_some() {
            return Err(invalid("Run is not locally claimable"));
        }
        self.install_claim(run, view.spec.session_id, None).await
    }

    pub async fn admit_call(
        &self,
        spec: RunSpec,
        at: UnixMillis,
        contents: Vec<ContentBlob>,
    ) -> Result<(DriverClaim, Head), StoreError> {
        if !matches!(spec.origin, RunOrigin::Local)
            || !matches!(spec.backend, BackendSpec::Realtime { .. })
        {
            return Err(invalid("expected local realtime run"));
        }
        let run = RunId::new();
        let claim = self
            .install_claim(run, spec.session_id.clone(), Some(DriverPurpose::Business))
            .await?;
        let commit = self
            .admit(Admission::with_identity(run, spec, at, contents))
            .await?;
        Ok((claim, commit.head))
    }

    async fn install_claim(
        &self,
        run: RunId,
        session: String,
        check: Option<DriverPurpose>,
    ) -> Result<DriverClaim, StoreError> {
        let slot = self.domain.inner.slot(run)?;
        let ticket = Arc::new(Ticket {
            run,
            session,
            slot: slot.clone(),
            purpose: DriverPurpose::Business,
            retirement: tokio_util::sync::CancellationToken::new(),
            active: std::sync::atomic::AtomicBool::new(true),
        });
        slot.install(&ticket, check)
            .await
            .ok_or(StoreError::SessionBusy)
    }
    pub async fn reserve_driver(
        &self,
        run: RunId,
        purpose: DriverPurpose,
        retirement: tokio_util::sync::CancellationToken,
    ) -> Result<Option<DriverClaim>, StoreError> {
        if self
            .domain
            .inner
            .current_ticket(run)
            .await?
            .is_some_and(|old| old.blocks(purpose))
        {
            return Ok(None);
        }
        let session = match purpose {
            DriverPurpose::Business => {
                let view = self.frontier(run).await?;
                if !matches!(view.spec.origin, RunOrigin::Local) || view.terminal.is_some() {
                    return Ok(None);
                }
                view.spec.session_id
            }
            DriverPurpose::LateExternalCleanup { task } => {
                let view = self.data.query(ReadCleanup(run)).await?;
                if view.task != task
                    || view.cleanup == maka_plugin_core::operation::OperationCleanup::Confirmed
                {
                    return Ok(None);
                }
                view.session_id
            }
            DriverPurpose::LateModelCleanup => {
                let view = self.frontier(run).await?;
                if !matches!(view.spec.origin, RunOrigin::Local)
                    || !matches!(view.spec.backend, BackendSpec::Model { .. })
                {
                    return Ok(None);
                }
                view.spec.session_id
            }
        };
        let slot = self.domain.inner.slot(run)?;
        let ticket = Arc::new(Ticket {
            run,
            session,
            slot: slot.clone(),
            purpose,
            retirement: retirement.child_token(),
            active: std::sync::atomic::AtomicBool::new(true),
        });
        Ok(slot.install(&ticket, Some(purpose)).await)
    }
    pub async fn cleanup_frontier(
        &self,
        claim: &DriverClaim,
    ) -> Result<CleanupFrontier, StoreError> {
        if !Arc::ptr_eq(&self.domain.inner, claim.ticket.domain()) {
            return Err(invalid("foreign cleanup claim"));
        }
        self.data.query(ReadClaimedCleanup(claim.clone())).await
    }
    /// Narrow Cell child admission command: validates driver claim, Cell owner,
    /// operation/input identity, Stop, quarantine, finish, and approval validity
    /// atomically against the writer's current frontier without conflicting on
    /// unrelated sibling revision advances.
    pub async fn append_cell_child_admission(
        &self,
        claim: &DriverClaim,
        admission: CellChildAdmission,
        changes: Vec<Change>,
        contents: Vec<ContentBlob>,
    ) -> Result<CellChildAdmissionOutcome, StoreError> {
        if !Arc::ptr_eq(&self.domain.inner, claim.ticket.domain()) {
            return Err(invalid("foreign driver claim"));
        }
        if claim.purpose() != DriverPurpose::Business {
            return Err(invalid(
                "Cell child admission requires a business driver claim",
            ));
        }
        let (hint_revision, _hint_guard) = RunSlot::reserve_hint(&claim.ticket.slot, changes.len());
        self.data
            .write(AppendCellChildAdmission {
                run: claim.run(),
                claim: claim.clone(),
                admission,
                hint_revision,
                changes,
                contents,
                precomputed_facts: Vec::new(),
            })
            .await
    }
    pub async fn append(
        &self,
        claim: &DriverClaim,
        head: Head,
        changes: Vec<Change>,
        contents: Vec<ContentBlob>,
    ) -> Result<Commit, StoreError> {
        if !Arc::ptr_eq(&self.domain.inner, claim.ticket.domain()) {
            return Err(invalid("foreign driver claim"));
        }
        self.data
            .write(Append {
                run: claim.run(),
                expected: Some(head),
                hint_revision: None,
                slot: Some(claim.ticket.slot.clone()),
                mode: self.driver_mode(claim, &changes).await?,
                changes,
                contents,
                precomputed_facts: Vec::new(),
                steering: None,
                artifacts: Default::default(),
            })
            .await
    }
    /// Atomically commit a completed tool's original return/observation together
    /// with its canonical ToolResultAccepted under a live driver claim.
    /// Rejects cleanly if Stop, steering, risk cancellation, finish, or blockers raced.
    pub async fn append_driver_result(
        &self,
        claim: &DriverClaim,
        changes: Vec<Change>,
        contents: Vec<ContentBlob>,
    ) -> Result<Commit, StoreError> {
        if !Arc::ptr_eq(&self.domain.inner, claim.ticket.domain()) {
            return Err(invalid("foreign driver claim"));
        }
        let (hint_revision, _hint_guard) = RunSlot::reserve_hint(&claim.ticket.slot, changes.len());
        self.data
            .write(Append {
                run: claim.run(),
                expected: None,
                hint_revision,
                slot: Some(claim.ticket.slot.clone()),
                mode: self.driver_mode(claim, &changes).await?,
                changes,
                contents,
                precomputed_facts: Vec::new(),
                steering: None,
                artifacts: Default::default(),
            })
            .await
    }
    pub async fn append_steering(
        &self,
        claim: &DriverClaim,
        head: Head,
        changes: Vec<Change>,
        contents: Vec<ContentBlob>,
        consume: impl Into<crate::queue::SteeringAdmission>,
    ) -> Result<Commit, StoreError> {
        if !Arc::ptr_eq(&self.domain.inner, claim.ticket.domain()) {
            return Err(invalid("foreign driver claim"));
        }
        self.data
            .write(Append {
                run: claim.run(),
                expected: Some(head),
                hint_revision: None,
                slot: Some(claim.ticket.slot.clone()),
                mode: self.driver_mode(claim, &changes).await?,
                changes,
                contents,
                precomputed_facts: Vec::new(),
                steering: Some(consume.into()),
                artifacts: Default::default(),
            })
            .await
    }
    /// Human/control ingress still compares the exact canonical head. This API
    /// accepts control facts only; it cannot dispatch or charge a fresh attempt.
    pub async fn control(
        &self,
        run: RunId,
        head: Head,
        changes: Vec<Change>,
        contents: Vec<ContentBlob>,
    ) -> Result<Commit, StoreError> {
        self.data
            .write(Append {
                run,
                expected: Some(head),
                hint_revision: None,
                slot: self.domain.inner.live_slot(run),
                changes,
                contents,
                precomputed_facts: Vec::new(),
                steering: None,
                artifacts: Default::default(),
                mode: Mode::Control,
            })
            .await
    }
    /// Original admitted work can report late facts after Stop/driver replacement.
    /// Fold checks its original attempt/RecoveryRef; this creates no fresh grant.
    pub async fn observe(
        &self,
        run: RunId,
        changes: Vec<Change>,
        contents: Vec<ContentBlob>,
    ) -> Result<Commit, StoreError> {
        self.observe_with_head(run, None, changes, contents).await
    }
    /// Publish late facts derived from the given Run head, without a driver claim.
    pub async fn observe_at_head(
        &self,
        run: RunId,
        head: Head,
        changes: Vec<Change>,
        contents: Vec<ContentBlob>,
    ) -> Result<Commit, StoreError> {
        self.observe_with_head(run, Some(head), changes, contents)
            .await
    }
    async fn observe_with_head(
        &self,
        run: RunId,
        expected: Option<Head>,
        changes: Vec<Change>,
        contents: Vec<ContentBlob>,
    ) -> Result<Commit, StoreError> {
        let slot = self.domain.inner.live_slot(run);
        let (hint_revision, _hint_guard) = if expected.is_none() {
            slot.as_ref()
                .map(|s| RunSlot::reserve_hint(s, changes.len()))
                .unwrap_or((None, None))
        } else {
            (None, None)
        };
        self.data
            .write(Append {
                run,
                expected,
                hint_revision,
                slot,
                changes,
                contents,
                precomputed_facts: Vec::new(),
                steering: None,
                artifacts: Default::default(),
                mode: Mode::Late,
            })
            .await
    }
    pub async fn frontier(&self, run: RunId) -> Result<RunView, StoreError> {
        crate::cold_archive::query_run_or_thaw(&self.data, run, false, ReadFrontier(run)).await
    }
    pub async fn model_items(
        &self,
        run: RunId,
        attempt: ModelAttemptId,
        after_index: Option<u64>,
        limit: u32,
    ) -> Result<Vec<RecordedFact>, StoreError> {
        crate::cold_archive::query_run_or_thaw(
            &self.data,
            run,
            false,
            ReadModelItems {
                run,
                attempt,
                after_index,
                limit,
            },
        )
        .await
    }
    pub async fn model_reconciliation_runs(
        &self,
        owner: RunOwner,
        after: Option<u64>,
        limit: u32,
        cold_probe: bool,
    ) -> Result<Vec<ReadyRun>, StoreError> {
        self.data
            .query(ReadModelRuns(owner, after, limit, cold_probe))
            .await
    }
    pub async fn model_cleanups(
        &self,
        claim: &DriverClaim,
        after: Option<ModelAttemptId>,
        limit: u32,
        cold_probe: bool,
    ) -> Result<Vec<ModelCleanupItem>, StoreError> {
        if !Arc::ptr_eq(&self.domain.inner, claim.ticket.domain()) {
            return Err(invalid("foreign model cleanup claim"));
        }
        self.data
            .query(ReadModelCleanups(claim.clone(), after, limit, cold_probe))
            .await
    }
    pub async fn history(
        &self,
        run: RunId,
        after_revision: u64,
        limit: u32,
    ) -> Result<Vec<RecordedFact>, StoreError> {
        crate::cold_archive::query_run_or_thaw(
            &self.data,
            run,
            false,
            ReadHistory {
                run,
                after_revision,
                limit,
            },
        )
        .await
    }
    pub async fn tool_admission_revision(
        &self,
        run: RunId,
        tool: ToolKey,
    ) -> Result<Option<u64>, StoreError> {
        crate::cold_archive::query_run_or_thaw(
            &self.data,
            run,
            false,
            ReadToolAdmissionRevision(run, tool),
        )
        .await
    }
    pub async fn model_attempt(
        &self,
        run: RunId,
        attempt: ModelAttemptId,
    ) -> Result<crate::fold::Attempt, StoreError> {
        crate::cold_archive::query_run_or_thaw(
            &self.data,
            run,
            false,
            ReadModelAttempt(run, attempt),
        )
        .await
    }
    pub async fn step_requests(&self, run: RunId) -> Result<Vec<ContentRef>, StoreError> {
        crate::cold_archive::query_run_or_thaw(&self.data, run, false, ReadStepRequests(run)).await
    }
    pub async fn external_steering_descriptors(
        &self,
        run: RunId,
    ) -> Result<Vec<ContentRef>, StoreError> {
        crate::cold_archive::query_run_or_thaw(
            &self.data,
            run,
            false,
            ReadExternalSteeringDescriptors(run),
        )
        .await
    }
    pub async fn request(&self, run: RunId, step: StepId) -> Result<RequestSpec, StoreError> {
        crate::cold_archive::query_run_or_thaw(&self.data, run, false, ReadRequest { run, step })
            .await
    }
    pub async fn content(&self, run: RunId, reference: ContentRef) -> Result<Vec<u8>, StoreError> {
        crate::cold_archive::query_run_or_thaw(
            &self.data,
            run,
            false,
            ReadContent { run, reference },
        )
        .await
    }
    pub async fn verify_owned_content(
        &self,
        run: RunId,
        reference: ContentRef,
    ) -> Result<(), StoreError> {
        crate::cold_archive::query_run_or_thaw(
            &self.data,
            run,
            false,
            VerifyOwnedContent { run, reference },
        )
        .await
    }
    pub async fn due_waits(
        &self,
        at: UnixMillis,
        after: Option<(UnixMillis, RunId, WaitId)>,
        limit: u32,
    ) -> Result<Vec<(RunId, WaitId, crate::fold::Wait)>, StoreError> {
        self.data.query(ReadDue { at, after, limit }).await
    }
    pub async fn runs(
        &self,
        session: String,
        after: Option<RunId>,
        limit: u32,
    ) -> Result<Vec<RunId>, StoreError> {
        self.data
            .query(ReadRuns {
                session,
                after,
                limit,
            })
            .await
    }
    /// Replays canonical facts into disposable indexes in the existing writer
    /// transaction. Canonical contents/pins and original receipts are untouched.
    pub async fn rebuild(&self, run: RunId) -> Result<Head, StoreError> {
        self.data.write(Rebuild(run)).await
    }
}
/// Close the checkpoint's source and admit its successor in the same Root transaction.
struct Handoff {
    close: Append,
    next: Admit,
}
impl Statement for Handoff {
    type Value = <Append as Statement>::Value;
    type Output = ();
    fn retain(&self) -> Vec<Arc<dyn Send + Sync>> {
        let mut held = self.close.retain();
        held.extend(self.next.retain());
        held
    }
    fn allows_optimistic_batch(&self) -> bool {
        self.close.allows_optimistic_batch() && self.next.allows_optimistic_batch()
    }
    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let closed = self.close.execute(c)?;
        let admitted = self.next.execute(c)?;
        Ok(Prepared {
            value: closed.value,
            changed: true,
            notification: closed.notification.combine(admitted.notification),
        })
    }
    fn committed(value: Self::Value) {
        let _ = Append::committed(value);
    }
    fn isolated_rejection(error: &StoreError) -> bool {
        Admit::isolated_rejection(error)
    }
}
impl Store {
    pub async fn checkpoint_handoff(
        &self,
        claim: &DriverClaim,
        head: Head,
        baseline: ContentBlob,
        next: Admission,
    ) -> Result<impl Statement<Output = ()> + use<>, StoreError> {
        if !Arc::ptr_eq(&self.domain.inner, claim.ticket.domain())
            || next.spec.trigger
                != (Trigger::CheckpointHandoff {
                    source: claim.run(),
                })
        {
            return Err(invalid(
                "checkpoint handoff source differs from driver claim",
            ));
        }
        let at = next.at;
        Ok(Handoff {
            close: Append {
                run: claim.run(),
                expected: Some(head),
                hint_revision: None,
                slot: Some(claim.ticket.slot.clone()),
                changes: vec![
                    Change::new(
                        Fact::ContextCompacted {
                            baseline: baseline.reference().clone(),
                        },
                        at,
                    ),
                    Change::new(
                        Fact::RunTerminated {
                            terminal: Terminal::Completed,
                            diagnostic: None,
                        },
                        at,
                    ),
                ],
                contents: vec![baseline],
                precomputed_facts: Vec::new(),
                steering: None,
                mode: Mode::Driver(claim.clone()),
                artifacts: Default::default(),
            },
            next: Admit(next),
        })
    }
}

struct Admit(Admission);
impl Statement for Admit {
    const PREPARE_OFF_THREAD: bool = true;
    fn needs_prepare(&self) -> bool {
        self.0.contents.iter().any(ContentBlob::needs_encode)
    }
    fn prepare(mut self) -> Result<Self, StoreError> {
        for blob in &mut self.0.contents {
            blob.prepare_encoded()?;
        }
        Ok(self)
    }
    fn retain(&self) -> Vec<Arc<dyn Send + Sync>> {
        vec![Arc::new((
            self.0.contents.clone(),
            self.0.guard.clone(),
            self.0.work_facts_write.clone(),
        ))]
    }
    type Value = Commit;
    type Output = Commit;
    fn execute(&self, connection: &Connection) -> Result<Prepared<Commit>, StoreError> {
        let (value, changed) = sql::admit(connection, self.0.clone())?;
        let mut notification = sql::notification(connection, value.facts[0].run, changed)?;
        if changed {
            notification = notification.with_topic(CommitTopic::Queue);
            if let Some(write) = &self.0.work_facts_write {
                let cursors = write.apply(connection)?;
                if cursors.changed {
                    notification = notification.combine(cursors.notification);
                }
            }
        }
        Ok(Prepared {
            value,
            changed,
            notification,
        })
    }
    fn committed(value: Commit) -> Commit {
        value
    }
    fn isolated_rejection(error: &StoreError) -> bool {
        matches!(
            error,
            StoreError::InvalidTransition(_)
                | StoreError::EventConflict
                | StoreError::SessionBusy
                | StoreError::RevisionConflict { .. }
        )
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CellChildAdmission {
    pub cell: maka_agent_facts::cells::CellId,
    pub owner: maka_agent_facts::cells::CellOwner,
    pub operation: uuid::Uuid,
    pub input: ContentRef,
}

#[derive(Clone, Debug)]
pub enum CellChildAdmissionOutcome {
    Committed(Commit),
    Rejected(String),
}

struct AppendCellChildAdmission {
    run: RunId,
    claim: DriverClaim,
    admission: CellChildAdmission,
    hint_revision: Option<u64>,
    changes: Vec<Change>,
    contents: Vec<ContentBlob>,
    precomputed_facts: Vec<(u64, ContentBlob)>,
}

impl Statement for AppendCellChildAdmission {
    const PREPARE_OFF_THREAD: bool = true;
    fn needs_prepare(&self) -> bool {
        (self.hint_revision.is_some() && !self.changes.is_empty())
            || self.contents.iter().any(ContentBlob::needs_encode)
    }
    fn prepare(mut self) -> Result<Self, StoreError> {
        for blob in &mut self.contents {
            blob.prepare_encoded()?;
        }
        if let Some(mut next_rev) = self.hint_revision
            && !self.changes.is_empty()
        {
            let mut prepared = Vec::with_capacity(self.changes.len());
            for change in &self.changes {
                let Some(rev) = next_rev.checked_add(1) else {
                    break;
                };
                next_rev = rev;
                let recorded = RecordedFact {
                    schema_version: SCHEMA_VERSION,
                    id: change.id,
                    run: self.run,
                    revision: rev,
                    at: change.at,
                    fact: change.fact.clone(),
                };
                let mut blob = ContentBlob::json(&recorded)?;
                blob.prepare_encoded()?;
                prepared.push((rev, blob));
            }
            self.precomputed_facts = prepared;
        }
        Ok(self)
    }
    fn retain(&self) -> Vec<Arc<dyn Send + Sync>> {
        vec![Arc::new(self.contents.clone())]
    }
    type Value = (Arc<RunSlot>, CellChildAdmissionOutcome);
    type Output = CellChildAdmissionOutcome;
    fn execute(&self, connection: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let _current_guard = {
            let current = self.claim.ticket.slot.current.blocking_read();
            if !Weak::ptr_eq(&current, &Arc::downgrade(&self.claim.ticket)) {
                return Err(invalid("superseded driver claim"));
            }
            current
        };
        let empty_artifacts = crate::artifacts::ArtifactBatch::default();
        let (value, changed) = sql::append_cell_child_admission(
            connection,
            self.run,
            &self.admission,
            &self.changes,
            sql::AppendMaterial {
                contents: &self.contents,
                precomputed_facts: &self.precomputed_facts,
                artifacts: &empty_artifacts,
            },
        )?;
        let mut notification = sql::notification(connection, self.run, changed)?;
        if changed {
            notification = notification.with_topic(CommitTopic::RunScheduling);
        }
        Ok(Prepared {
            value: (self.claim.ticket.slot.clone(), value),
            changed,
            notification,
        })
    }
    fn committed((slot, value): Self::Value) -> Self::Output {
        if let CellChildAdmissionOutcome::Committed(commit) = &value {
            slot.record_committed(commit.head.revision);
        }
        value
    }
    fn isolated_rejection(error: &StoreError) -> bool {
        matches!(
            error,
            StoreError::InvalidTransition(_)
                | StoreError::EventConflict
                | StoreError::RevisionConflict { .. }
        )
    }
}

pub(crate) enum Mode {
    Historical,
    Driver(DriverClaim),
    Control,
    Late,
}
struct Append {
    run: RunId,
    expected: Option<Head>,
    hint_revision: Option<u64>,
    slot: Option<Arc<RunSlot>>,
    changes: Vec<Change>,
    contents: Vec<ContentBlob>,
    precomputed_facts: Vec<(u64, ContentBlob)>,
    steering: Option<crate::queue::SteeringAdmission>,
    mode: Mode,
    artifacts: crate::artifacts::ArtifactBatch,
}
impl Statement for Append {
    const PREPARE_OFF_THREAD: bool = true;
    fn needs_prepare(&self) -> bool {
        ((self.expected.is_some() || self.hint_revision.is_some()) && !self.changes.is_empty())
            || self.contents.iter().any(ContentBlob::needs_encode)
    }
    fn prepare(mut self) -> Result<Self, StoreError> {
        for blob in &mut self.contents {
            blob.prepare_encoded()?;
        }
        if let Some(mut next_rev) = self
            .expected
            .map(|head| head.revision)
            .or(self.hint_revision)
            && !self.changes.is_empty()
        {
            let mut prepared = Vec::with_capacity(self.changes.len());
            for change in &self.changes {
                let Some(rev) = next_rev.checked_add(1) else {
                    break;
                };
                next_rev = rev;
                let recorded = RecordedFact {
                    schema_version: SCHEMA_VERSION,
                    id: change.id,
                    run: self.run,
                    revision: rev,
                    at: change.at,
                    fact: change.fact.clone(),
                };
                let mut blob = ContentBlob::json(&recorded)?;
                blob.prepare_encoded()?;
                prepared.push((rev, blob));
            }
            self.precomputed_facts = prepared;
        }
        Ok(self)
    }
    fn retain(&self) -> Vec<Arc<dyn Send + Sync>> {
        vec![Arc::new(self.contents.clone())]
    }
    type Value = (Option<Arc<RunSlot>>, Commit);
    type Output = Commit;
    fn execute(&self, connection: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        // The per-Run slot lock orders takeover with SQL admission without serializing other Runs.
        let _current_guard = match &self.mode {
            Mode::Driver(claim) => {
                let current = claim.ticket.slot.current.blocking_read();
                if !Weak::ptr_eq(&current, &Arc::downgrade(&claim.ticket)) {
                    return Err(invalid("superseded driver claim"));
                }
                Some(current)
            }
            _ => None,
        };
        use crate::queue::SteeringAdmission;
        let (cut, update) = match &self.steering {
            Some(SteeringAdmission::Model { cut, update }) => (Some(cut), update.as_ref()),
            Some(SteeringAdmission::External(update)) => (None, Some(update)),
            None => (None, None),
        };
        let updated = update.map(|update| update.apply(connection)).transpose()?;
        let Prepared {
            value,
            changed,
            mut notification,
        } = sql::append(
            connection,
            self.run,
            self.expected,
            &self.changes,
            sql::AppendMaterial {
                contents: &self.contents,
                precomputed_facts: &self.precomputed_facts,
                artifacts: &self.artifacts,
            },
            &self.mode,
            cut,
        )?;
        if let Some(updated) = updated {
            notification = notification.combine(updated);
        }
        if changed {
            let finished = value.facts.iter().any(|fact| {
                matches!(
                    fact.fact,
                    Fact::StopRequested { .. } | Fact::RunTerminated { .. }
                )
            });
            if finished {
                notification = notification.with_topic(CommitTopic::RunFinished);
            }
            if finished
                || cut.is_some()
                || value
                    .facts
                    .iter()
                    .any(|fact| matches!(fact.fact, Fact::ExternalSteering { .. }))
            {
                notification = notification.with_topic(CommitTopic::Queue);
            }
            // Streaming evidence cannot make a parked Run runnable or move a
            // deadline. Publish other Run transitions for the recovery scheduler.
            if value.facts.iter().any(|fact| {
                !matches!(
                    fact.fact,
                    Fact::ModelObserved { .. }
                        | Fact::ModelFirstTokenObserved { .. }
                        | Fact::ExternalTaskObserved { .. }
                )
            }) {
                notification = notification.with_topic(CommitTopic::RunScheduling);
            }
        }
        Ok(Prepared {
            value: (self.slot.clone(), value),
            changed,
            notification,
        })
    }
    fn committed((slot, value): Self::Value) -> Commit {
        if let Some(slot) = slot {
            slot.record_committed(value.head.revision);
        }
        value
    }
    fn isolated_rejection(error: &StoreError) -> bool {
        Admit::isolated_rejection(error)
    }
}
struct ReadModelRuns(RunOwner, Option<u64>, u32, bool);
impl Query for ReadModelRuns {
    type Output = Vec<ReadyRun>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::model_reconciliation_runs(c, self.0, self.1, self.2, self.3)
    }
}
struct ReadModelCleanups(DriverClaim, Option<ModelAttemptId>, u32, bool);
impl Query for ReadModelCleanups {
    type Output = Vec<ModelCleanupItem>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        self.0.with_current(&self.0.ticket.domain().data, || {
            if self.0.purpose() != DriverPurpose::LateModelCleanup {
                return Err(invalid("not a model cleanup claim"));
            }
            sql::model_cleanups(c, self.0.run(), self.1, self.2, self.3)
        })
    }
}
#[derive(Clone)]
struct ReadFrontier(RunId);
struct ReadCleanup(RunId);
impl Query for ReadCleanup {
    type Output = CleanupFrontier;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::cleanup_frontier(c, self.0)
    }
}
struct ReadClaimedCleanup(DriverClaim);
impl Query for ReadClaimedCleanup {
    type Output = CleanupFrontier;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        self.0.with_current(&self.0.ticket.domain().data, || {
            let view = sql::cleanup_frontier(c, self.0.run())?;
            if self.0.purpose() != (DriverPurpose::LateExternalCleanup { task: view.task }) {
                return Err(invalid("not the original cleanup claim"));
            }
            Ok(view)
        })
    }
}
impl Query for ReadFrontier {
    type Output = RunView;
    fn execute(self, c: &Connection) -> Result<RunView, StoreError> {
        sql::load(c, self.0, &[], false)
    }
}
struct ReadHistory {
    run: RunId,
    after_revision: u64,
    limit: u32,
}
impl Query for ReadHistory {
    type Output = Vec<RecordedFact>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::history(c, self.run, self.after_revision, self.limit)
    }
}
struct ReadToolAdmissionRevision(RunId, ToolKey);
impl Query for ReadToolAdmissionRevision {
    type Output = Option<u64>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::tool_admission_revision(c, self.0, self.1)
    }
}
struct ReadModelAttempt(RunId, ModelAttemptId);
impl Query for ReadModelAttempt {
    type Output = crate::fold::Attempt;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::model_attempt(c, self.0, self.1)
    }
}
struct ReadRequest {
    run: RunId,
    step: StepId,
}
impl Query for ReadRequest {
    type Output = RequestSpec;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::request(c, self.run, self.step)
    }
}
struct ReadContent {
    run: RunId,
    reference: ContentRef,
}
impl Query for ReadContent {
    type Output = Vec<u8>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::owned_content(c, self.run, &self.reference)
    }
}
struct VerifyOwnedContent {
    run: RunId,
    reference: ContentRef,
}
impl Query for VerifyOwnedContent {
    type Output = ();
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::verify_owned_content(c, self.run, &self.reference)
    }
}
struct ReadDue {
    at: UnixMillis,
    after: Option<(UnixMillis, RunId, WaitId)>,
    limit: u32,
}
impl Query for ReadDue {
    type Output = Vec<(RunId, WaitId, crate::fold::Wait)>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::due(c, self.at, self.after, self.limit)
    }
}
struct ReadRuns {
    session: String,
    after: Option<RunId>,
    limit: u32,
}
impl Query for ReadRuns {
    type Output = Vec<RunId>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::runs(c, self.session, self.after, self.limit)
    }
}
struct Rebuild(RunId);
impl Statement for Rebuild {
    type Value = Head;
    type Output = Head;
    fn execute(&self, c: &Connection) -> Result<Prepared<Head>, StoreError> {
        Ok(Prepared {
            value: sql::rebuild(c, self.0)?,
            changed: true,
            notification: sql::notification(c, self.0, true)?
                .with_topic(CommitTopic::RunFinished)
                .with_topic(CommitTopic::RunScheduling)
                .with_topic(CommitTopic::Queue),
        })
    }
    fn committed(value: Head) -> Head {
        value
    }
    fn isolated_rejection(error: &StoreError) -> bool {
        Admit::isolated_rejection(error)
    }
}

#[derive(Clone)]
struct RunToolReturned {
    run: RunId,
    current: Option<String>,
    except: Vec<String>,
}
impl Query for RunToolReturned {
    type Output = bool;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let run = self.run.to_string();
        let direct: bool = c
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM (SELECT jsonb(maka_content_text(body,body_encoding)) AS doc FROM agent_tools WHERE run=?1 AND pending=0) WHERE json_extract(doc,'$.accepted.outcome.kind') IN ('succeeded','failed') AND json_extract(doc,'$.call.name') NOT IN (SELECT value FROM json_each(?2)) AND (?3 IS NULL OR json_extract(doc,'$.key.attempt')<>?3))",
            )?
            .query_row(
                rusqlite::params![run, serde_json::to_string(&self.except)?, self.current],
                |row| row.get(0),
            )?;
        if direct {
            return Ok(true);
        }
        let mut cells = c.prepare_cached(
            "SELECT body, body_encoding FROM agent_cells WHERE run=?1 AND (?2 IS NULL OR owner_attempt IS NOT ?2)",
        )?;
        let mut rows = cells.query(rusqlite::params![run, self.current])?;
        while let Some(row) = rows.next()? {
            let body = maka_event_log::content::decode_inline_text(row.get_ref(0)?, row.get(1)?)?;
            let cell: maka_agent_facts::cells::CellView = serde_json::from_str(&body)?;
            if cell
                .children
                .values()
                .any(|child| child.returned() && !self.except.contains(&child.name))
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}
struct ReadStepRequests(RunId);
impl Query for ReadStepRequests {
    type Output = Vec<ContentRef>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::step_requests(c, self.0)
    }
}
struct ReadExternalSteeringDescriptors(RunId);
impl Query for ReadExternalSteeringDescriptors {
    type Output = Vec<ContentRef>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::external_steering_descriptors(c, self.0)
    }
}
#[derive(Clone)]
struct FindRun(RunId);
impl Query for FindRun {
    type Output = Option<RunView>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        if sql::exists(c, self.0)? {
            Ok(Some(sql::load(c, self.0, &[], false)?))
        } else {
            Ok(None)
        }
    }
}
enum ScopedRunRead {
    Hot(Option<Box<RunView>>),
    Cold,
}
struct FindRunInSession {
    owner_json: String,
    session: String,
    run: RunId,
}
impl Query for FindRunInSession {
    type Output = ScopedRunRead;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let belongs: bool = c.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM agent_run_specs WHERE run=?1 AND owner=?2 AND session=?3)",
        )?.query_row(
            rusqlite::params![self.run.to_string(), &self.owner_json, &self.session],
            |row| row.get(0),
        )?;
        if !belongs {
            return Ok(ScopedRunRead::Hot(None));
        }
        if crate::cold_archive::is_archived_sync(c, &self.owner_json, &self.session)? {
            return Ok(ScopedRunRead::Cold);
        }
        Ok(ScopedRunRead::Hot(Some(Box::new(sql::load(
            c,
            self.run,
            &[],
            false,
        )?))))
    }
}
#[derive(Clone)]
struct ReadRunSteeringRefs(RunId);
impl Query for ReadRunSteeringRefs {
    type Output = crate::sql::RunSteeringRefs;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::run_steering_refs(c, self.0)
    }
}
#[derive(Clone)]
struct ReadFact {
    run: RunId,
    id: FactId,
}
impl Query for ReadFact {
    type Output = Option<RecordedFact>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::fact(c, self.run, self.id)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadyCause {
    Ordinary,
    CapabilitySourceChanged,
}

struct ReadReady {
    cause: ReadyCause,
    owner: RunOwner,
    at: UnixMillis,
    after: Option<u64>,
    limit: u32,
}
impl Query for ReadReady {
    type Output = Vec<ReadyRun>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::ready(c, self.owner, self.at, self.after, self.limit, self.cause)
    }
}
struct ReadNextDue(RunOwner, Option<UnixMillis>, ReadyCause);
impl Query for ReadNextDue {
    type Output = Option<UnixMillis>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::next_due(c, self.0, self.1, self.2)
    }
}
struct ReadLatestIsActive(String);
impl Query for ReadLatestIsActive {
    type Output = bool;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::latest_is_active(c, self.0)
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LatestRun {
    pub run: RunId,
    pub terminal: Option<Terminal>,
}
struct ReadLatest(String);
impl Query for ReadLatest {
    type Output = Option<RunId>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::latest(c, self.0)
    }
}
struct ReadLatestRuns(Vec<String>);
impl Query for ReadLatestRuns {
    type Output = BTreeMap<String, LatestRun>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::latest_runs(c, self.0)
    }
}
struct ReadWork {
    run: RunId,
    offset: u64,
    limit: u32,
}
impl Query for ReadWork {
    type Output = Option<RunObservation>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::work(c, self.run, self.offset, self.limit)
    }
}

enum DriverRead {
    Execute,
    ObserveOriginal,
}
struct ReadDriver {
    claim: DriverClaim,
    access: DriverRead,
}
impl Query for ReadDriver {
    type Output = RunView;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let current = self.claim.ticket.slot.current.blocking_read();
        if !Weak::ptr_eq(&current, &Arc::downgrade(&self.claim.ticket)) {
            return Err(invalid("superseded driver claim"));
        }
        let view = sql::load(c, self.claim.run(), &[], false)?;
        if self.claim.purpose() != DriverPurpose::Business
            || (matches!(self.access, DriverRead::Execute) && view.stopped)
            || view.terminal.is_some()
            || !matches!(view.spec.origin, RunOrigin::Local)
        {
            return Err(invalid("Run is no longer executable"));
        }
        Ok(view)
    }
}

struct ReadDriverToolAdmission {
    claim: DriverClaim,
    expected_spec: Option<ContentRef>,
    tool: ToolKey,
    verify_owned: Option<ContentRef>,
}
impl Query for ReadDriverToolAdmission {
    type Output = DriverToolAdmission;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let current = self.claim.ticket.slot.current.blocking_read();
        if !Weak::ptr_eq(&current, &Arc::downgrade(&self.claim.ticket)) {
            return Err(invalid("superseded driver claim"));
        }
        if self.claim.purpose() != DriverPurpose::Business {
            return Err(invalid("Run is no longer executable"));
        }
        let run = self.claim.run();
        let verified_spec = sql::check_live_header(c, run, false, self.expected_spec.as_ref())?;
        let tool = sql::read_tool_state(c, run, &self.tool)?;
        let admission_revision = if tool.as_ref().is_some_and(|t| t.admitted) {
            sql::tool_admission_revision(c, run, self.tool)?
        } else {
            None
        };
        if let Some(owned) = &self.verify_owned {
            sql::verify_owned_content(c, run, owned)?;
        }
        Ok(DriverToolAdmission {
            verified_spec,
            tool,
            admission_revision,
        })
    }
}

struct CheckLiveAuthority<T> {
    claim: DriverClaim,
    allow_stopped: bool,
    expected_spec: Option<ContentRef>,
    session_id: String,
    provider_tool: Option<ProviderToolLookup>,
    verify_owned: Option<ContentRef>,
    _session: std::marker::PhantomData<fn() -> T>,
}
impl<T: serde::de::DeserializeOwned + Send + 'static> Query for CheckLiveAuthority<T> {
    type Output = LiveAuthority<T>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let current = self.claim.ticket.slot.current.blocking_read();
        if !Weak::ptr_eq(&current, &Arc::downgrade(&self.claim.ticket)) {
            return Err(invalid("superseded driver claim"));
        }
        if self.claim.purpose() != DriverPurpose::Business {
            return Err(invalid("Run is no longer executable"));
        }
        let run = self.claim.run();
        let verified_spec =
            sql::check_live_header(c, run, self.allow_stopped, self.expected_spec.as_ref())?;
        let session = maka_event_log::sessions::read_visible_session::<T>(c, &self.session_id)?;
        let provider_tool = match self.provider_tool {
            Some(lookup) => Some(sql::read_provider_tool_state(
                c,
                run,
                lookup.attempt,
                &lookup.call_id,
            )?),
            None => None,
        };
        if let Some(owned) = &self.verify_owned {
            sql::verify_owned_content(c, run, owned)?;
        }
        Ok(LiveAuthority {
            verified_spec,
            session,
            provider_tool,
        })
    }
}

#[derive(Clone)]
struct ReadModelItems {
    run: RunId,
    attempt: ModelAttemptId,
    after_index: Option<u64>,
    limit: u32,
}
impl Query for ReadModelItems {
    type Output = Vec<RecordedFact>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::model_items(c, self.run, self.attempt, self.after_index, self.limit)
    }
}

struct ObserveArtifacts(Append);
impl Statement for ObserveArtifacts {
    type Value = <Append as Statement>::Value;
    type Output = Commit;
    const PREPARE_OFF_THREAD: bool = true;
    fn retain(&self) -> Vec<Arc<dyn Send + Sync>> {
        self.0.retain()
    }
    fn prepare(mut self) -> Result<Self, StoreError> {
        self.0.artifacts = self.0.artifacts.prepare()?;
        self.0 = self.0.prepare()?;
        Ok(self)
    }
    fn allows_optimistic_batch(&self) -> bool {
        self.0.allows_optimistic_batch()
    }
    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        self.0.execute(c)
    }
    fn committed(value: Self::Value) -> Commit {
        Append::committed(value)
    }
    fn isolated_rejection(error: &StoreError) -> bool {
        Admit::isolated_rejection(error)
    }
}
#[derive(Debug)]
pub enum StopOutcome {
    Inactive,
    AlreadyStopped,
    Requested { latest: bool },
}

pub struct StopRun {
    pub(crate) run: RunId,
    pub(crate) change: Change,
    pub(crate) retract_pending: bool,
}
impl Statement for StopRun {
    type Value = StopOutcome;
    type Output = StopOutcome;
    fn execute(&self, c: &Connection) -> Result<Prepared<StopOutcome>, StoreError> {
        if !matches!(self.change.fact, Fact::StopRequested { .. }) {
            return Err(invalid("latest-head control accepts StopRequested only"));
        }
        let view = sql::load(c, self.run, &[], false)?;
        if view.terminal.is_some() || view.stopped {
            return Ok(Prepared {
                value: if view.stopped {
                    StopOutcome::AlreadyStopped
                } else {
                    StopOutcome::Inactive
                },
                changed: false,
                notification: Notification::NONE,
            });
        }
        let latest =
            self.retract_pending && sql::latest(c, view.spec.session_id.clone())? == Some(self.run);
        if latest
            && let Fact::StopRequested { requester, .. } = &self.change.fact
            && !matches!(requester, StopRequester::Internal)
        {
            crate::queue::stop_queue(c, &view.spec.session_id, &self.change, requester)?;
        }
        let result = sql::append(
            c,
            self.run,
            Some(Head::from(&view)),
            std::slice::from_ref(&self.change),
            sql::AppendMaterial {
                contents: &[],
                precomputed_facts: &[],
                artifacts: &Default::default(),
            },
            &Mode::Control,
            None,
        )?;
        Ok(Prepared {
            value: StopOutcome::Requested { latest },
            changed: result.changed,
            notification: result
                .notification
                .with_topic(CommitTopic::RunFinished)
                .with_topic(CommitTopic::Queue),
        })
    }
    fn committed(value: StopOutcome) -> StopOutcome {
        value
    }
    fn isolated_rejection(error: &StoreError) -> bool {
        Admit::isolated_rejection(error)
    }
}
