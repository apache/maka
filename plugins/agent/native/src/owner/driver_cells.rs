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
    Owner, RunAccess,
    driver::{LocalCompletion, PreparedTool},
    now,
};
use asyncband::completion::{self, Completion};
use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use maka_agent_engine::{
    RunError,
    cleanup::Evidence,
    ports::{CellObservation, CellPorts, HistoricalCellPort},
};
use maka_agent_facts::{
    artifact::{PublishedArtifact, ToolReturn},
    cells::{
        CellChild, CellEvent, CellId, CellInterruption, CellOwner, CellRejection,
        CellReturnedResult, CellStatus, CellView, CellVmBinding, StoredCellReturn,
    },
    durable::{
        BlockerId, BlockerKind, ContentRef, ExecutionIdentity, Fact, FactId, SCHEMA_VERSION,
        ToolKey, UnixMillis,
    },
    event::ProjectionArtifactWrite,
    tool_call::{RejectionKind, ToolCallIdentity, ToolOrigin, ToolSettlement},
    tool_output::{ToolOutput, ToolSuccess},
    tools::{EffectCustody, ToolCallContext, ToolError, ToolFuture},
};
use maka_agent_state::fold::RunView;
use maka_agent_state::{
    Change, ContentBlob, Head, artifacts::ArtifactStore, cells::CellsStore, fold::tool_key,
};
use maka_capabilities::call::Identity;
use maka_host_runtime::application::{NativeRequest, NativeServices};
use maka_plugin_core::operation::{OperationCleanup, OperationReply, Receipt};
use maka_tools::{
    CellChange, CellContent, CellFuture, CellPersistence, ChildToolOutput, CodeCells, CodeExecutor,
    ToolCatalog,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    panic::AssertUnwindSafe,
    sync::{Arc, Mutex},
    time::SystemTime,
};
use tokio::sync::oneshot;
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use uuid::Uuid;

/// One physical Run's actual handles. This is not a serialized CellOwner or a recovery grant.
#[derive(Clone)]
pub(super) struct RunCells {
    owner: Arc<Owner>,
    access: Arc<RunAccess>,
    cells: CellsStore,
    state: maka_agent_state::Store,
    pub(super) coordinator: CodeCells,
    executor: CodeExecutor,
    closures: Arc<Mutex<BTreeMap<CellId, PendingVmPublication>>>,
    publications: Arc<Mutex<BTreeMap<FactId, Arc<OriginalPublication>>>>,
    owned: Arc<Mutex<BTreeSet<CellId>>>,
    effects: Arc<Mutex<BTreeMap<(CellId, Uuid), EffectCustody>>>,
    readers: Arc<Mutex<Vec<Arc<NativeRequest>>>>,
    workers: CellWorkers,
    cleanup: Evidence,
}
#[derive(Clone, Default)]
struct CellWorkers {
    vm: TaskTracker,
    child: TaskTracker,
    in_flight_children: Arc<std::sync::atomic::AtomicUsize>,
    vm_signal_armed: Arc<std::sync::atomic::AtomicBool>,
    child_signal_armed: Arc<std::sync::atomic::AtomicBool>,
}
struct InFlightChildGuard {
    count: Arc<std::sync::atomic::AtomicUsize>,
}
impl Drop for InFlightChildGuard {
    fn drop(&mut self) {
        self.count.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    }
}
struct SignalArmedGuard {
    armed: Arc<std::sync::atomic::AtomicBool>,
}
impl Drop for SignalArmedGuard {
    fn drop(&mut self) {
        self.armed
            .store(false, std::sync::atomic::Ordering::Release);
    }
}
impl CellWorkers {
    fn enter_child_invocation(&self) -> InFlightChildGuard {
        self.in_flight_children
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        InFlightChildGuard {
            count: self.in_flight_children.clone(),
        }
    }
    fn has_in_flight_children(&self) -> bool {
        self.in_flight_children
            .load(std::sync::atomic::Ordering::Acquire)
            > 0
    }
    fn has_original_workers(&self) -> bool {
        !self.vm.is_empty() || !self.child.is_empty()
    }
    fn close_original_workers(&self) {
        self.vm.close();
        self.child.close();
    }
    async fn join_original_workers(&self, coordinator_idle: bool) {
        self.vm.close();
        self.vm.wait().await;
        self.child.close();
        if coordinator_idle && !self.has_in_flight_children() {
            // Safe once in-flight children hit zero: only synchronous task drop can remain.
            self.child.wait().await;
        }
    }
    fn original_cleanup_signals(&self) -> Vec<BoxFuture<'static, ()>> {
        let mut signals: Vec<BoxFuture<'static, ()>> = Vec::new();
        for (tracker, armed) in [
            (&self.vm, &self.vm_signal_armed),
            (&self.child, &self.child_signal_armed),
        ] {
            if !tracker.is_empty() && !armed.swap(true, std::sync::atomic::Ordering::AcqRel) {
                let tracker = tracker.clone();
                tracker.close();
                let guard = SignalArmedGuard {
                    armed: armed.clone(),
                };
                signals.push(Box::pin(async move {
                    let _guard = guard;
                    tracker.wait().await;
                }));
            }
        }
        signals
    }
}
struct OriginalPublication {
    changes: Vec<Change>,
    contents: Vec<ContentBlob>,
    artifacts: Vec<ProjectionArtifactWrite>,
    admission: bool,
    local: Option<LocalCompletion>,
    settling: tokio::sync::Mutex<PublicationState>,
}
#[derive(Clone)]
enum PublicationOutcome {
    Published { sequence: u64 },
    BusinessFailed { sequence: u64, message: String },
    Rejected { message: String },
}
impl PublicationOutcome {
    fn sequence(&self) -> Option<u64> {
        match self {
            Self::Published { sequence } | Self::BusinessFailed { sequence, .. } => Some(*sequence),
            Self::Rejected { .. } => None,
        }
    }
}
enum PublicationState {
    Pending {
        attempted: bool,
        resubmitted: bool,
    },
    Rejected {
        publication: Arc<OriginalPublication>,
        message: String,
    },
    Settled(PublicationOutcome),
}
struct PendingVmPublication {
    original: Arc<VmPublication>,
    result: Completion<Result<(), ToolError>>,
}
struct VmPublication {
    cell: CellId,
    owner: CellOwner,
    vm: Option<CellVmBinding>,
    proof: maka_code_runtime::RuntimeVmGoneProof,
    id: FactId,
    at: UnixMillis,
    batch: Mutex<Option<(Vec<Change>, ContentBlob)>>,
    resubmitted: Mutex<bool>,
}
impl RunCells {
    pub(super) fn new(
        owner: Arc<Owner>,
        access: Arc<RunAccess>,
        executor: CodeExecutor,
        cleanup: Evidence,
    ) -> Result<Arc<Self>, ToolError> {
        owner
            .store
            .session_for_work(access.custody().as_ref(), &access.execution().session_id)
            .map_err(persistence)?;
        if access.spec().owner != owner.run_owner() {
            return Err(persistence(
                "Cell Run owner differs from the actual Native owner",
            ));
        }
        let data = owner
            .store
            .data_writer_for_work(access.custody().as_ref(), &access.execution().session_id)
            .map_err(persistence)?;
        let state = owner
            .durable
            .with_data_writer(data.clone())
            .map_err(persistence)?;
        let runtime = tokio::runtime::Handle::current();
        let artifacts = ArtifactStore::new(data.clone());
        let cells = CellsStore::new(data);
        let reader = cells.reader(access.execution().session_id.clone(), runtime.clone());
        let authorizer = Arc::new(RunImageAuthorizer {
            artifacts,
            run: access.execution().run_id,
            runtime,
        });
        let coordinator = CodeCells::with_image_authorizer(
            executor.clone(),
            maka_code_runtime::CellStore::new(reader),
            authorizer,
        );
        Ok(Arc::new(Self {
            owner,
            access,
            cells,
            state,
            coordinator,
            executor,
            closures: Arc::default(),
            publications: Arc::default(),
            owned: Arc::default(),
            effects: Arc::default(),
            readers: Arc::default(),
            workers: CellWorkers::default(),
            cleanup,
        }))
    }
    pub(super) fn physical_changes(
        &self,
    ) -> (
        tokio::sync::watch::Receiver<()>,
        tokio::sync::watch::Receiver<()>,
        tokio::sync::watch::Receiver<()>,
    ) {
        let (javascript, python) = self.executor.physical_changes();
        (javascript, python, self.coordinator.physical_changes())
    }
    fn enter_child_invocation(&self) -> InFlightChildGuard {
        self.workers.enter_child_invocation()
    }
    pub(super) fn has_original_workers(&self) -> bool {
        self.workers.has_original_workers()
    }
    pub(super) fn close_original_workers(&self) {
        self.workers.close_original_workers();
    }
    pub(super) async fn join_original_workers(&self) {
        self.coordinator.join_local_teardown().await;
        self.workers
            .join_original_workers(
                self.coordinator.is_idle() && !self.coordinator.has_active_nested_tools(),
            )
            .await;
    }
    pub(super) fn original_cleanup_signals(&self) -> Vec<BoxFuture<'static, ()>> {
        self.workers.original_cleanup_signals()
    }
    pub(super) async fn original_cleanup_confirmed(&self) -> Result<bool, RunError> {
        self.coordinator.cancel();
        self.close_original_workers();
        if !self.coordinator.is_idle() || self.has_original_workers() {
            return Ok(false);
        }
        // Shutdown joins the original coordinator tasks; its historical error is not positive or negative cleanup truth.
        let _shutdown = self.coordinator.shutdown().await;
        if !self.coordinator.is_idle() || self.has_original_workers() {
            return Ok(false);
        }
        let publications: Vec<_> = self
            .publications
            .lock()
            .map_err(|e| RunError::Tool(persistence(e)))?
            .values()
            .cloned()
            .collect();
        for original in publications {
            self.settle_publication(&original)
                .await
                .map_err(RunError::Tool)?;
        }
        let closures: Vec<_> = self
            .closures
            .lock()
            .map_err(|e| RunError::Tool(persistence(e)))?
            .values()
            .map(|entry| entry.original.clone())
            .collect();
        for original in closures {
            self.publish_vm_gone(&original)
                .await
                .map_err(RunError::Tool)?;
            self.executor.release_binding(original.proof.binding());
            self.closures
                .lock()
                .map_err(|e| RunError::Tool(persistence(e)))?
                .remove(&original.cell);
        }
        self.finish_readers().await.map_err(RunError::Tool)?;
        let owned: Vec<_> = self
            .owned
            .lock()
            .map_err(|error| RunError::Tool(persistence(error)))?
            .iter()
            .copied()
            .collect();
        for cell in owned {
            let Some(current) = self
                .cells
                .read(&self.access.execution().session_id, cell)
                .await
                .map_err(|error| RunError::Tool(persistence(error)))?
            else {
                // Actual VM creation is after Started ACK. Only the original writer can prove this attempt never started.
                let original = self
                    .state
                    .publication(
                        self.access.execution().run_id,
                        vec![cell.started_fact_id()],
                        None,
                    )
                    .await
                    .map_err(|error| RunError::Tool(persistence(error)))?;
                if !original.facts.is_empty() {
                    return Err(RunError::InvalidInput(
                        "Original Cell projection is unavailable".into(),
                    ));
                }
                self.owned
                    .lock()
                    .map_err(|error| RunError::Tool(persistence(error)))?
                    .remove(&cell);
                continue;
            };
            if current.owner.run() != Some(self.access.execution().run_id) {
                return Err(RunError::InvalidInput(
                    "Cell cleanup differs from its original Run".into(),
                ));
            }
            for (operation, child) in &current.children {
                if child.admitted && !child.physical_cleanup_confirmed() {
                    self.recover_child(cell, *operation, child)
                        .await
                        .map_err(RunError::Tool)?;
                }
            }
            let current = self
                .cells
                .read(&self.access.execution().session_id, cell)
                .await
                .map_err(|error| RunError::Tool(persistence(error)))?
                .ok_or_else(|| {
                    RunError::InvalidInput("Original Cell cleanup projection is unavailable".into())
                })?;
            if !self
                .observe_vm_closure(&current)
                .await
                .map_err(RunError::Tool)?
            {
                return Ok(false);
            }
            let closed = self
                .cells
                .read(&self.access.execution().session_id, cell)
                .await
                .map_err(|error| RunError::Tool(persistence(error)))?
                .ok_or_else(|| {
                    RunError::InvalidInput("Original Cell closure projection is unavailable".into())
                })?;
            if !closed.physical_cleanup_confirmed() {
                return Ok(false);
            }
            for operation in closed.children.keys() {
                self.release_child_if_confirmed(cell, *operation)
                    .await
                    .map_err(RunError::Tool)?;
            }
            self.owned
                .lock()
                .map_err(|error| RunError::Tool(persistence(error)))?
                .remove(&cell);
        }
        let publications = self
            .publications
            .lock()
            .map_err(|error| RunError::Tool(persistence(error)))?
            .is_empty();
        let closures = self
            .closures
            .lock()
            .map_err(|error| RunError::Tool(persistence(error)))?
            .is_empty();
        let effects = self
            .effects
            .lock()
            .map_err(|error| RunError::Tool(persistence(error)))?
            .is_empty();
        let readers = self
            .readers
            .lock()
            .map_err(|error| RunError::Tool(persistence(error)))?
            .is_empty();
        Ok(publications && closures && effects && readers)
    }
    pub(super) async fn prepare(
        self: &Arc<Self>,
        parent: ToolCallContext,
        name: &str,
        input: &Value,
        catalog: ToolCatalog,
        cancellation: CancellationToken,
        steering: CancellationToken,
    ) -> Result<
        (
            maka_agent_facts::tools::PreparedEffect,
            super::driver::DispatchSource,
        ),
        maka_agent_facts::tool_call::ToolRejection,
    > {
        let port = NativeCellPort::new(self.clone(), parent)
            .await
            .map_err(
                |error| maka_agent_facts::tool_call::ToolRejection::PreparationFailed {
                    message: error.to_string(),
                },
            )?;
        let effect =
            self.coordinator
                .prepare(name, input, catalog, port.clone(), cancellation, steering)?;
        let source = if name == "wait" {
            super::driver::DispatchSource::CellWait(OwnedCellWait { port })
        } else {
            super::driver::DispatchSource::CellExec
        };
        Ok((effect, source))
    }
    pub(super) async fn prepare_external(
        self: &Arc<Self>,
        context: ToolCallContext,
        name: &str,
        input: &Value,
        catalog: ToolCatalog,
        cancellation: CancellationToken,
    ) -> Result<maka_agent_facts::tools::PreparedEffect, maka_agent_facts::tool_call::ToolRejection>
    {
        let port = NativeCellPort::new(self.clone(), context)
            .await
            .map_err(
                |error| maka_agent_facts::tool_call::ToolRejection::PreparationFailed {
                    message: error.to_string(),
                },
            )?;
        self.coordinator.prepare(
            name,
            input,
            catalog,
            port,
            cancellation,
            CancellationToken::new(),
        )
    }
    fn now(&self) -> UnixMillis {
        UnixMillis(now().try_into().expect("Unix milliseconds"))
    }
    fn check_work(&self) -> Result<(), ToolError> {
        self.owner
            .store
            .session_for_work(
                self.access.custody().as_ref(),
                &self.access.execution().session_id,
            )
            .map_err(persistence)?;
        Ok(())
    }
    fn retain_publication(
        &self,
        changes: Vec<Change>,
        contents: Vec<ContentBlob>,
        artifacts: Vec<ProjectionArtifactWrite>,
        admission: bool,
        local: Option<LocalCompletion>,
    ) -> Result<Arc<OriginalPublication>, ToolError> {
        let key = changes
            .first()
            .ok_or_else(|| persistence("Empty original Cell publication"))?
            .id;
        let mut pending = self.publications.lock().map_err(persistence)?;
        if let Some(original) = pending.get(&key) {
            if original.admission != admission
                || original.changes.len() != changes.len()
                || original
                    .changes
                    .iter()
                    .zip(&changes)
                    .any(|(a, b)| a.id != b.id || a.at != b.at || a.fact != b.fact)
            {
                return Err(persistence("Original Cell publication identity conflicts"));
            }
            return Ok(original.clone());
        }
        let original = Arc::new(OriginalPublication {
            changes,
            contents,
            artifacts,
            admission,
            local,
            settling: tokio::sync::Mutex::new(PublicationState::Pending {
                attempted: admission,
                resubmitted: false,
            }),
        });
        pending.insert(key, original.clone());
        Ok(original)
    }
    fn release_publication(&self, original: &OriginalPublication) -> Result<(), ToolError> {
        self.publications
            .lock()
            .map_err(persistence)?
            .remove(&original.changes[0].id);
        Ok(())
    }
    async fn claim_resubmission(&self, original: &OriginalPublication) -> Result<bool, ToolError> {
        let mut settling = original.settling.lock().await;
        match &mut *settling {
            PublicationState::Pending { resubmitted, .. } => {
                if *resubmitted {
                    Ok(false)
                } else {
                    *resubmitted = true;
                    Ok(true)
                }
            }
            _ => Ok(false),
        }
    }
    async fn publish(
        &self,
        changes: Vec<Change>,
        contents: Vec<ContentBlob>,
        artifacts: Vec<ProjectionArtifactWrite>,
    ) -> Result<u64, ToolError> {
        let original = self.retain_publication(changes, contents, artifacts, false, None)?;
        match self.settle_publication(&original).await? {
            PublicationOutcome::Published { sequence } => Ok(sequence),
            PublicationOutcome::BusinessFailed { message, .. }
            | PublicationOutcome::Rejected { message } => Err(ToolError::Failed(message)),
        }
    }
    async fn settle_publication(
        &self,
        original: &OriginalPublication,
    ) -> Result<PublicationOutcome, ToolError> {
        let mut settling = original.settling.lock().await;
        loop {
            match &*settling {
                PublicationState::Settled(outcome) => {
                    let outcome = outcome.clone();
                    self.release_publication(original)?;
                    return Ok(outcome);
                }
                PublicationState::Rejected {
                    publication,
                    message,
                } => {
                    let sequence = Box::pin(self.settle_publication(publication))
                        .await?
                        .sequence()
                        .ok_or_else(|| {
                            persistence("Rejected local publication failed to settle")
                        })?;
                    let outcome = PublicationOutcome::BusinessFailed {
                        sequence,
                        message: message.clone(),
                    };
                    *settling = PublicationState::Settled(outcome.clone());
                    self.release_publication(original)?;
                    return Ok(outcome);
                }
                PublicationState::Pending {
                    attempted: true,
                    resubmitted,
                } => {
                    let resubmitted = *resubmitted;
                    if let Some(sequence) = self.observe_original(&original.changes).await? {
                        let outcome = PublicationOutcome::Published { sequence };
                        *settling = PublicationState::Settled(outcome.clone());
                        self.release_publication(original)?;
                        return Ok(outcome);
                    }
                    if resubmitted && !original.admission {
                        return Err(persistence(
                            "Original Cell publication outcome remains unknown",
                        ));
                    }
                }
                PublicationState::Pending {
                    attempted: false, ..
                } => {}
            }
            if original.admission {
                let outcome = PublicationOutcome::Rejected {
                    message: "An ended Cell observer cannot re-admit original work".into(),
                };
                *settling = PublicationState::Settled(outcome.clone());
                self.release_publication(original)?;
                return Ok(outcome);
            }
            // A previous attempt is retried at most once after its original FIFO proved no commit.
            let resubmitted = matches!(
                &*settling,
                PublicationState::Pending {
                    attempted: true,
                    ..
                }
            );
            *settling = PublicationState::Pending {
                attempted: true,
                resubmitted,
            };
            let committed = match &original.local {
                Some(local) => {
                    local
                        .publish(
                            &self.state,
                            &self.access,
                            &original.changes[0],
                            &original.contents,
                            &original.artifacts,
                        )
                        .await
                }
                None => {
                    self.state
                        .observe_artifacts(
                            self.access.execution().run_id,
                            original.changes.clone(),
                            original.contents.clone(),
                            original.artifacts.clone(),
                        )
                        .await
                }
            };
            match committed {
                Ok(commit) => {
                    let outcome = PublicationOutcome::Published {
                        sequence: commit.head.revision,
                    };
                    *settling = PublicationState::Settled(outcome.clone());
                    self.release_publication(original)?;
                    return Ok(outcome);
                }
                Err(error)
                    if matches!(
                        error.underlying(),
                        maka_event_log::StoreError::CommitUnknown(_)
                            | maka_event_log::StoreError::OperationUnknown
                    ) => {}
                Err(error)
                    if original
                        .local
                        .as_ref()
                        .is_some_and(|local| local.rejected(&error)) =>
                {
                    let Fact::Cell {
                        event:
                            CellEvent::LocalChildReturned {
                                cell, operation, ..
                            },
                    } = &original.changes[0].fact
                    else {
                        return Err(persistence(
                            "Local business publication has no original Cell child",
                        ));
                    };
                    let message = error.to_string();
                    let result = ContentBlob::json(&ToolReturn {
                        schema_version: SCHEMA_VERSION,
                        artifacts: vec![],
                        body: CellReturnedResult {
                            output: ToolOutput::Text(message.clone()),
                            projection: Some(
                                maka_agent_facts::tool_output::DurableToolProjection::Text {
                                    text: message.clone(),
                                },
                            ),
                            is_error: true,
                        },
                    })
                    .map_err(persistence)?;
                    let failure = Change::new(
                        Fact::Cell {
                            event: CellEvent::LocalChildReturned {
                                cell: *cell,
                                operation: *operation,
                                result: result.reference().clone(),
                                is_error: true,
                                settlement: ToolSettlement::Failed,
                            },
                        },
                        UnixMillis(now().try_into().expect("Unix milliseconds")),
                    );
                    let publication =
                        self.retain_publication(vec![failure], vec![result], vec![], false, None)?;
                    *settling = PublicationState::Rejected {
                        publication,
                        message,
                    };
                }
                Err(ref error)
                    if let Some(message) = rejected_completed_message(original, error) =>
                {
                    let outcome = PublicationOutcome::Rejected {
                        message: message.to_owned(),
                    };
                    *settling = PublicationState::Settled(outcome.clone());
                    self.release_publication(original)?;
                    return Ok(outcome);
                }
                Err(error) => return Err(persistence(error)),
            }
        }
    }
    async fn observe_original(&self, changes: &[Change]) -> Result<Option<u64>, ToolError> {
        let observed = self
            .state
            .publication(
                self.access.execution().run_id,
                changes.iter().map(|change| change.id).collect(),
                None,
            )
            .await
            .map_err(persistence)?;
        if observed.facts.is_empty() {
            return Ok(None);
        }
        if observed.facts.len() != changes.len() {
            return Err(persistence(maka_event_log::StoreError::EventConflict));
        }
        let mut revision = 0;
        for (change, recorded) in changes.iter().zip(&observed.facts) {
            if recorded.run != self.access.execution().run_id
                || recorded.id != change.id
                || recorded.schema_version != SCHEMA_VERSION
                || recorded.at != change.at
                || recorded.fact != change.fact
            {
                return Err(persistence(maka_event_log::StoreError::EventConflict));
            }
            revision = revision.max(recorded.revision);
        }
        Ok(Some(revision))
    }
    async fn record_reply(
        &self,
        cell: CellId,
        operation: Uuid,
        reply: OperationReply,
    ) -> Result<(), ToolError> {
        let current = self
            .cells
            .read(&self.access.execution().session_id, cell)
            .await
            .map_err(persistence)?
            .ok_or_else(|| persistence("Cell not recorded"))?;
        let child = current
            .children
            .get(&operation)
            .ok_or_else(|| persistence("Cell child not recorded"))?;
        let recovered = crate::tools::recovered_operation(&reply);
        let (recorded, material) = maka_agent_state::operation::prepare_reply(reply)
            .await
            .map_err(persistence)?;
        let observed_same = child.reference.as_ref() == Some(&recorded.reference)
            && child.reply.as_ref() == Some(&recorded);
        let host_result = match recovered {
            Some((is_error, projection)) if child.provider_result.is_none() => {
                let blob = maka_agent_state::operation::recovered_cell_return(
                    &recorded, is_error, projection,
                )
                .map_err(persistence)?;
                Some((is_error, blob))
            }
            _ => None,
        };
        if observed_same && host_result.is_none() {
            return Ok(());
        }
        let at = self.now();
        let mut changes = Vec::new();
        let mut contents = Vec::new();
        if child.reference.is_none() {
            changes.push(Change::new(
                Fact::Cell {
                    event: CellEvent::ChildBound {
                        cell,
                        operation,
                        reference: recorded.reference.clone(),
                    },
                },
                at,
            ));
        }
        if !observed_same {
            changes.push(Change::new(
                Fact::Cell {
                    event: CellEvent::ChildObserved {
                        cell,
                        operation,
                        reply: recorded,
                    },
                },
                at,
            ));
            contents.extend(material);
        }
        if let Some((is_error, blob)) = host_result {
            changes.push(Change::new(
                Fact::Cell {
                    event: CellEvent::ChildResultRecorded {
                        cell,
                        operation,
                        result: blob.reference().clone(),
                        is_error,
                    },
                },
                at,
            ));
            contents.push(blob);
        }
        self.publish(changes, contents, vec![]).await?;
        Ok(())
    }
    /// Observation always uses the actual current scope. A historical operation
    /// UUID selects an original CallerIntent, never permission for fresh dispatch.
    async fn finish_readers(&self) -> Result<(), ToolError> {
        let readers = self.readers.lock().map_err(persistence)?.clone();
        for reader in readers {
            reader
                .finish()
                .await
                .map_err(ToolError::CleanupUnconfirmed)?;
            self.readers
                .lock()
                .map_err(persistence)?
                .retain(|original| !Arc::ptr_eq(original, &reader));
        }
        Ok(())
    }
    async fn release_child_if_confirmed(
        &self,
        cell: CellId,
        operation: Uuid,
    ) -> Result<(), ToolError> {
        let current = self
            .cells
            .read(&self.access.execution().session_id, cell)
            .await
            .map_err(persistence)?
            .ok_or_else(|| persistence("Original Cell effect projection is unavailable"))?;
        let child = current
            .children
            .get(&operation)
            .ok_or_else(|| persistence("Original Cell child disappeared"))?;
        if child.physical_cleanup_confirmed() {
            let custody = self
                .effects
                .lock()
                .map_err(persistence)?
                .remove(&(cell, operation));
            drop(custody);
        }
        Ok(())
    }
    async fn recover_child(
        &self,
        cell: CellId,
        operation: Uuid,
        child: &CellChild,
    ) -> Result<Option<OperationReply>, ToolError> {
        self.finish_readers().await?;
        self.check_work()?;
        let execution = self.access.execution();
        let view = self
            .state
            .frontier(execution.run_id)
            .await
            .map_err(persistence)?;
        if view.run != execution.run_id
            || view.spec != *self.access.spec()
            || view.spec.session_id != execution.session_id
            || view.spec.turn_id != execution.turn_id
            || view.spec.owner != self.owner.run_owner()
        {
            return Err(ToolError::OutcomeUnknown(
                "Cell recovery differs from the original actual Run".into(),
            ));
        }
        let canonical = self
            .cells
            .read(&execution.session_id, cell)
            .await
            .map_err(persistence)?
            .ok_or_else(|| ToolError::OutcomeUnknown("Original Cell is unavailable".into()))?;
        if canonical.id != cell
            || canonical.owner.run() != Some(execution.run_id)
            || canonical.owner.cell_id() != Some(cell)
        {
            return Err(ToolError::OutcomeUnknown(
                "Cell owner belongs to another original Run".into(),
            ));
        }
        let original = canonical.children.get(&operation).ok_or_else(|| {
            ToolError::OutcomeUnknown("Original admitted Cell child is unavailable".into())
        })?;
        if !original.admitted
            || original.rejected.is_some()
            || !child.admitted
            || child.rejected.is_some()
            || original.name != child.name
            || original.semantics != child.semantics
            || original.input != child.input
            || original.resources != child.resources
            || child
                .reference
                .as_ref()
                .is_some_and(|reference| original.reference.as_ref() != Some(reference))
        {
            return Err(ToolError::OutcomeUnknown(
                "Cell recovery differs from its canonical child".into(),
            ));
        }
        let child = original;
        let selection = self
            .owner
            .selection_snapshot(
                &self.state,
                execution.run_id,
                &self.access.spec().tool_selection,
            )
            .await
            .map_err(persistence)?;
        let Some(selected) = self
            .owner
            .child_service(&selection, &canonical, child)
            .map_err(ToolError::OutcomeUnknown)?
        else {
            return Ok(None);
        };
        let operation_id = child_operation(cell, operation);
        let request = Arc::new(
            selected
                .1
                .request_with_work(
                    Identity::Agent {
                        execution: execution.clone(),
                        operation_id: Some(operation_id.clone()),
                    },
                    self.owner.stop.child_token(),
                    self.access.custody().clone(),
                )
                .map_err(ToolError::Failed)?,
        );
        self.readers
            .lock()
            .map_err(persistence)?
            .push(request.clone());
        let result = async {
            let Some(intent) = child_intent(&request, execution, &operation_id).await? else {
                if unbound_external_child(&canonical, child) {
                    return Ok(None);
                }
                return Err(ToolError::OutcomeUnknown(
                    "Original Cell CallerIntent is unavailable".into(),
                ));
            };
            if child
                .reference
                .as_ref()
                .is_some_and(|reference| reference != &intent.reference)
                || child
                    .reply
                    .as_ref()
                    .is_some_and(|reply| reply.reference != intent.reference)
            {
                return Err(ToolError::OutcomeUnknown(
                    "Cell CallerIntent differs from its canonical child reference".into(),
                ));
            }
            selection
                .validate_recovery_service(
                    &self.owner.services,
                    &self.owner.tool_basis,
                    &intent,
                    execution,
                    &operation_id,
                    &selected,
                )
                .map_err(ToolError::OutcomeUnknown)?;
            let reference = intent.reference;
            let receipt = match request
                .recover(reference.clone())
                .map_err(persistence)?
                .await
                .map_err(persistence)?
            {
                Some(observation) => Receipt::Recorded {
                    outcome: observation.outcome,
                    cleanup: observation.cleanup,
                },
                None if child.reply.is_some() => return Ok(None),
                None => Receipt::NotRecorded,
            };
            Ok(Some(OperationReply { reference, receipt }))
        }
        .await;
        let cleanup = request.finish().await;
        if cleanup.is_ok() {
            self.readers
                .lock()
                .map_err(persistence)?
                .retain(|original| !Arc::ptr_eq(original, &request));
        }
        if let Ok(Some(reply)) = &result {
            self.record_reply(cell, operation, reply.clone()).await?;
        }
        if let Err(error) = cleanup {
            return Err(ToolError::CleanupUnconfirmed(format!(
                "Cell observation cleanup: {error}; original observation: {}",
                result
                    .as_ref()
                    .err()
                    .map_or("recorded".into(), ToString::to_string)
            )));
        }
        result
    }
    async fn child_result(
        &self,
        cell: CellId,
        child: &CellChild,
    ) -> Result<ChildToolOutput, ToolError> {
        if child
            .local_result
            .as_ref()
            .is_some_and(|result| result.settlement == ToolSettlement::Unknown)
        {
            return Err(ToolError::OutcomeUnknown(
                "Original local Cell result remains unknown".into(),
            ));
        }
        if let Some(rejected) = &child.rejected {
            return Err(ToolError::Failed(rejected.diagnostic.clone()));
        }
        let mut recorded_projection = None;
        if let Some(result) = child
            .provider_result
            .as_ref()
            .or(child.local_result.as_ref())
        {
            let bytes = self
                .cells
                .content(
                    &self.access.execution().session_id,
                    cell,
                    result.result.clone(),
                )
                .await
                .map_err(persistence)?;
            let returned: ToolReturn<StoredCellReturn> =
                tokio::task::spawn_blocking(move || serde_json::from_slice(&bytes))
                    .await
                    .map_err(persistence)?
                    .map_err(persistence)?;
            returned.validate().map_err(persistence)?;
            if child.provider_result.is_none() {
                let StoredCellReturn::Inline(body) = returned.body else {
                    return Err(persistence(
                        "local Cell return cannot contain a Host operation",
                    ));
                };
                if result.settlement == ToolSettlement::Failed {
                    let message = match body.output {
                        ToolOutput::Text(text) => text,
                        other => other
                            .into_code_value()
                            .map_err(ToolError::Failed)?
                            .to_string(),
                    };
                    return Err(ToolError::Failed(message));
                }
                return Ok(ChildToolOutput::from(body.output));
            }
            if child.reply.is_none() {
                return Err(persistence("Cell Host result lost original receipt"));
            }
            if let StoredCellReturn::Operation(body) = returned.body {
                recorded_projection = Some(body.projection);
            }
        }
        if let Some(reply) = &child.reply {
            let reply = self
                .cells
                .operation_reply(&self.access.execution().session_id, cell, reply.clone())
                .await
                .map_err(persistence)?;
            return operation_output_with_images(
                reply,
                recorded_projection.map(OperationImageProjection::Stored),
            );
        }
        Err(ToolError::OutcomeUnknown(
            "Original Cell child has no recorded outcome; it will not be resent".into(),
        ))
    }
    async fn quarantine(&self, cell: CellId) -> Result<(), ToolError> {
        let current = self
            .cells
            .read(&self.access.execution().session_id, cell)
            .await
            .map_err(persistence)?;
        // No new Cell/child was admitted when preparation failed before Started.
        let Some(current) = current else {
            return Ok(());
        };
        if current.owner.run() != Some(self.access.execution().run_id) {
            return Err(persistence("Cell quarantine belongs to another actual Run"));
        }
        let identity = |kind: &str| -> Uuid {
            let digest = Sha256::digest(
                serde_json::to_vec(&(
                    "maka.cell-quarantine.v1",
                    kind,
                    self.access.execution().run_id,
                    cell,
                ))
                .expect("Cell quarantine identity"),
            );
            Uuid::from_bytes(digest[..16].try_into().expect("SHA256 prefix"))
        };
        let blocker = BlockerId::try_from(identity("blocker")).map_err(persistence)?;
        let id = FactId::try_from(identity("fact")).map_err(persistence)?;
        let fact = Fact::Blocked {
            blocker,
            reason: BlockerKind::CodeCellRecoveryUnavailable {
                cell: cell.to_string(),
            },
        };
        let change = Change {
            id,
            at: self.now(),
            fact,
        };
        let mut retained: Option<Arc<OriginalPublication>> = None;
        loop {
            // A risk decision never permits this old script to resume; nor may
            // its late observer reintroduce a second blocker for the same Cell.
            if let Some(original) = self
                .state
                .fact(self.access.execution().run_id, id)
                .await
                .map_err(persistence)?
            {
                if original.fact != change.fact {
                    return Err(persistence("Cell quarantine identity conflict"));
                }
                if let Some(original) = retained {
                    self.release_publication(&original)?;
                }
                return Ok(());
            }
            let view = self.access.original_frontier().await.map_err(persistence)?;
            if view.terminal.is_some() {
                if retained.is_some() {
                    return Err(persistence(
                        "Cell quarantine publication outcome remains unknown",
                    ));
                }
                return Ok(());
            }
            match self
                .state
                .append(
                    self.access.claim(),
                    Head::from(&view),
                    vec![change.clone()],
                    vec![],
                )
                .await
            {
                Ok(_) => {
                    if let Some(original) = retained {
                        self.release_publication(&original)?;
                    }
                    return Ok(());
                }
                Err(error)
                    if matches!(
                        error.underlying(),
                        maka_event_log::StoreError::RevisionConflict { .. }
                    ) =>
                {
                    continue;
                }
                Err(error)
                    if matches!(
                        error.underlying(),
                        maka_event_log::StoreError::CommitUnknown(_)
                            | maka_event_log::StoreError::OperationUnknown
                    ) =>
                {
                    let original = match retained.clone() {
                        Some(original) => original,
                        None => {
                            let original = self.retain_publication(
                                vec![change.clone()],
                                vec![],
                                vec![],
                                true,
                                None,
                            )?;
                            retained = Some(original.clone());
                            original
                        }
                    };
                    match self.observe_original(&original.changes).await? {
                        Some(_) => {
                            self.release_publication(&original)?;
                            return Ok(());
                        }
                        None => {
                            if self.claim_resubmission(&original).await? {
                                continue;
                            }
                            return Err(persistence(
                                "Cell quarantine publication outcome remains unknown",
                            ));
                        }
                    }
                }
                Err(error) => return Err(persistence(error)),
            }
        }
    }
    fn pending_vm_publication(
        &self,
        cell: CellId,
    ) -> Result<Option<Completion<Result<(), ToolError>>>, ToolError> {
        Ok(self
            .closures
            .lock()
            .map_err(persistence)?
            .get(&cell)
            .map(|pending| pending.result.clone()))
    }
    async fn record_vm_gone(
        &self,
        cell: &CellView,
        binding: &maka_code_runtime::VmBinding,
        proof: maka_code_runtime::RuntimeVmGoneProof,
    ) -> Result<(), ToolError> {
        if proof.binding().runtime != binding.runtime
            || proof.binding().version != binding.version
            || proof.binding().descriptor != binding.descriptor
        {
            return Err(persistence(
                "VM closure proof differs from the original binding",
            ));
        }
        let result = {
            let mut pending = self.closures.lock().map_err(persistence)?;
            match pending.entry(cell.id) {
                std::collections::btree_map::Entry::Occupied(entry) => {
                    if entry.get().original.vm != cell.vm {
                        return Err(persistence("Pending VM closure binding changed"));
                    }
                    entry.get().result.clone()
                }
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let original = Arc::new(VmPublication {
                        cell: cell.id,
                        owner: cell.owner.clone(),
                        vm: cell.vm.clone(),
                        proof,
                        id: FactId::new(),
                        at: self.now(),
                        batch: Mutex::new(None),
                        resubmitted: Mutex::new(false),
                    });
                    let (complete, result) = completion::new();
                    entry.insert(PendingVmPublication {
                        original: original.clone(),
                        result: result.clone(),
                    });
                    let run = self.clone();
                    self.workers.vm.spawn(async move {
                        let outcome = AssertUnwindSafe(run.publish_vm_gone(&original))
                            .catch_unwind()
                            .await
                            .unwrap_or_else(|_| {
                                Err(ToolError::CleanupUnconfirmed("Original VM publication worker panicked".into()))
                            });
                        if outcome.is_ok() {
                            run.executor.release_binding(original.proof.binding());
                            match run.closures.lock() {
                                Ok(mut pending) => { pending.remove(&original.cell); }
                                Err(error) => tracing::error!(%error, cell = %original.cell, "Confirmed VM publication bookkeeping is poisoned"),
                            }
                        } else if let Err(error) = &outcome {
                            run.cleanup.observe_tool(error);
                        }
                        let _ = complete.complete(outcome);
                    });
                    result
                }
            }
        };
        result
            .wait()
            .await
            .map_err(|_| {
                ToolError::CleanupUnconfirmed("Original VM publication worker disappeared".into())
            })?
            .clone()
    }
    async fn publish_vm_gone(&self, original: &VmPublication) -> Result<(), ToolError> {
        let retained = original.batch.lock().map_err(persistence)?.clone();
        let replay = if let Some((changes, _)) = retained {
            if self.observe_original(&changes).await?.is_some() {
                return Ok(());
            }
            {
                let mut resubmitted = original.resubmitted.lock().map_err(persistence)?;
                if *resubmitted {
                    return Err(persistence(
                        "Original VM closure publication outcome remains unknown",
                    ));
                }
                *resubmitted = true;
            }
            // After the original writer proves no commit, resample the children
            // before late publication. The retained snapshot may have lost a head race.
            true
        } else {
            false
        };
        let run = self.access.execution().run_id;
        let mut snapshot = None;
        loop {
            // Read the head first: any write between this read and the Cell
            // snapshot (or publication) must invalidate the batch.
            let current = if replay {
                self.state.frontier(run).await
            } else {
                self.state
                    .original_driver_frontier(self.access.claim())
                    .await
            }
            .map_err(persistence)?;
            let head = Head::from(&current);
            let cell = self
                .cells
                .read(&self.access.execution().session_id, original.cell)
                .await
                .map_err(persistence)?
                .ok_or_else(|| persistence("Original Cell disappeared"))?;
            if cell.vm != original.vm || cell.owner != original.owner {
                return Err(persistence(
                    "Original VM descriptor changed before closure publication",
                ));
            }
            if !matches!(cell.status, CellStatus::Running) {
                return Ok(());
            }
            if snapshot
                .as_ref()
                .is_none_or(|prior| prior != &cell.children)
            {
                let mut changes = Vec::new();
                let mut settled = cell.children.clone();
                for (&operation, child) in &mut settled {
                    if !child.admitted && child.rejected.is_none() {
                        let rejection = CellRejection {
                            reason: RejectionKind::Cancelled,
                            diagnostic: "Original VM exited before child admission".into(),
                        };
                        changes.push(Change::new(
                            Fact::Cell {
                                event: CellEvent::ChildRejected {
                                    cell: cell.id,
                                    operation,
                                    reason: rejection.reason,
                                    diagnostic: rejection.diagnostic.clone(),
                                },
                            },
                            original.at,
                        ));
                        child.rejected = Some(rejection);
                    }
                }
                let witness = match original.proof.process() {
                    Some(process) => format!("process is confirmed gone: {:?}", process.identity()),
                    None => "original VM was dropped and its actual worker thread joined".into(),
                };
                let report = CellInterruption {
                    cell: cell.id,
                    diagnostic: format!(
                        "Original VM closure confirmed; runtime={} version={}: {witness}",
                        original.proof.binding().runtime,
                        original.proof.binding().version
                    ),
                    children: settled,
                    prior_output: None,
                };
                let blob = tokio::task::spawn_blocking(move || ContentBlob::json(&report))
                    .await
                    .map_err(persistence)?
                    .map_err(persistence)?;
                changes.push(Change {
                    id: original.id,
                    at: original.at,
                    fact: Fact::Cell {
                        event: CellEvent::Interrupted {
                            cell: cell.id,
                            report: blob.reference().clone(),
                        },
                    },
                });
                *original.batch.lock().map_err(persistence)? = Some((changes, blob));
                snapshot = Some(cell.children);
            }
            let (changes, blob) = original
                .batch
                .lock()
                .map_err(persistence)?
                .as_ref()
                .ok_or_else(|| persistence("Original VM publication was not prepared"))?
                .clone();
            let committed = if replay {
                self.state
                    .observe_at_head(run, head, changes.clone(), vec![blob])
                    .await
            } else {
                self.state
                    .append(self.access.claim(), head, changes.clone(), vec![blob])
                    .await
            };
            match committed {
                Ok(_) => return Ok(()),
                // This rejection proves no write. A changed child snapshot can
                // replace the batch while keeping the interruption identity/time.
                Err(error)
                    if matches!(
                        error.underlying(),
                        maka_event_log::StoreError::RevisionConflict { .. }
                    ) =>
                {
                    continue;
                }
                Err(error)
                    if matches!(
                        error.underlying(),
                        maka_event_log::StoreError::CommitUnknown(_)
                            | maka_event_log::StoreError::OperationUnknown
                    ) =>
                {
                    match self.observe_original(&changes).await? {
                        Some(_) => return Ok(()),
                        None => {
                            let mut resubmitted =
                                original.resubmitted.lock().map_err(persistence)?;
                            if *resubmitted {
                                return Err(persistence(
                                    "Original VM closure publication outcome remains unknown",
                                ));
                            }
                            *resubmitted = true;
                            continue;
                        }
                    }
                }
                Err(error) => return Err(persistence(error)),
            }
        }
    }
    async fn observe_vm_closure(&self, canonical: &CellView) -> Result<bool, ToolError> {
        if canonical.owner.run() != Some(self.access.execution().run_id) {
            return Err(persistence("Original VM observer belongs to another Run"));
        }
        if self.coordinator.has_live(canonical.id) {
            return Ok(false);
        }
        if !matches!(canonical.status, CellStatus::Running) {
            return Ok(canonical.vm_uncertainty.is_none());
        }
        if let Some(pending) = self.pending_vm_publication(canonical.id)? {
            pending
                .wait()
                .await
                .map_err(|_| {
                    ToolError::CleanupUnconfirmed(
                        "Original VM publication worker disappeared".into(),
                    )
                })?
                .clone()?;
            return Ok(true);
        }
        let Some(binding) =
            original_vm_binding(&self.cells, &self.access.execution().session_id, canonical)
                .await?
        else {
            return Ok(false);
        };
        match self.executor.observe_binding(&binding).await {
            maka_code_runtime::RuntimeVmObservation::Gone(proof) => {
                self.record_vm_gone(canonical, &binding, proof).await?;
                Ok(true)
            }
            maka_code_runtime::RuntimeVmObservation::Alive => Ok(false),
            maka_code_runtime::RuntimeVmObservation::Unobservable { diagnostic } => {
                tracing::warn!(cell=%canonical.id,%diagnostic,"Original Cell VM lifetime is unobservable");
                Ok(false)
            }
        }
    }
    pub(super) async fn read_current(&self, cell: CellId) -> Result<Option<CellView>, ToolError> {
        self.check_work()?;
        let Some(view) = self
            .cells
            .read(&self.access.execution().session_id, cell)
            .await
            .map_err(persistence)?
        else {
            return Ok(None);
        };
        if self.coordinator.has_live(cell) {
            return Ok(Some(view));
        }
        if view.owner.run() == Some(self.access.execution().run_id) {
            for (operation, child) in &view.children {
                if needs_observation(child) {
                    self.recover_child(cell, *operation, child).await?;
                }
            }
            return self
                .cells
                .read(&self.access.execution().session_id, cell)
                .await
                .map_err(persistence);
        }
        Ok(Some(view))
    }
}

#[derive(Clone)]
pub(super) struct NativeCellPort {
    run: Arc<RunCells>,
    parent: ToolCallContext,
    owner: CellOwner,
    admission_closed: CancellationToken,
    observed_cell: Arc<std::sync::OnceLock<CellId>>,
}

pub(super) struct OwnedCellWait {
    port: Arc<NativeCellPort>,
}
impl OwnedCellWait {
    pub(super) async fn settlement(
        &self,
        access: &Arc<RunAccess>,
        key: &ToolKey,
        cells_cleanup_confirmed: bool,
    ) -> Result<Option<ToolSettlement>, RunError> {
        if !Arc::ptr_eq(access, &self.port.run.access)
            || self.port.parent.execution != *access.execution()
            || self
                .port
                .parent
                .custody
                .as_ref()
                .is_none_or(|custody| !Arc::ptr_eq(custody, access.custody()))
            || self.port.parent.call.tool_call_id != key.call
            || !matches!(&self.port.owner, CellOwner::Agent { link, .. }
                if link.run == access.execution().run_id && link.attempt == key.attempt)
            || self.port.parent.operation_id != format!("{}:{}", key.attempt, key.call)
        {
            return Err(RunError::InvalidInput(
                "Cell wait source differs from its original control".into(),
            ));
        }
        if !cells_cleanup_confirmed {
            return Ok(None);
        }
        self.port.run.check_work().map_err(RunError::Tool)?;
        let view = self
            .port
            .run
            .state
            .frontier(access.execution().run_id)
            .await?;
        if view.run != access.execution().run_id
            || view.spec != *access.spec()
            || view.spec.session_id != access.execution().session_id
            || view.spec.turn_id != access.execution().turn_id
            || view.attempts.get(&key.attempt).is_none_or(|attempt| {
                !matches!(&self.port.owner,
                    CellOwner::Agent { link, .. } if attempt.step == link.step)
            })
        {
            return Err(RunError::InvalidInput(
                "Cell wait observation differs from its original Run".into(),
            ));
        }
        let tool = view
            .tools
            .get(&tool_key(key))
            .ok_or_else(|| RunError::InvalidInput("Original Cell wait is unavailable".into()))?;
        if tool.key != *key
            || tool.call.id != key.call
            || !tool.admitted
            || tool.original.is_some()
            || tool.call.provider_executed
        {
            return Err(RunError::InvalidInput(
                "Cell wait has a different original admission".into(),
            ));
        }
        let Some(cell) = self.port.observed_cell.get().copied() else {
            // This actual prepared wait has returned, and never entered its port.
            // Wait cannot create a VM; no claim is made about any other Cell.
            return Ok(Some(ToolSettlement::Failed));
        };
        let canonical = self
            .port
            .run
            .cells
            .read(&access.execution().session_id, cell)
            .await?;
        Ok(Some(match canonical {
            Some(cell)
                if !matches!(cell.status, CellStatus::Running)
                    && cell.children.values().all(CellChild::known)
                    && !cell.blocks_effect_admission() =>
            {
                ToolSettlement::Failed
            }
            // Source physical closure does not resolve logical Cell uncertainty.
            _ => ToolSettlement::Unknown,
        }))
    }
}
impl NativeCellPort {
    async fn new(run: Arc<RunCells>, parent: ToolCallContext) -> Result<Arc<Self>, ToolError> {
        run.access.check_context(&parent).await?;
        let view = run.access.original_frontier().await.map_err(persistence)?;
        if view.stopped || view.terminal.is_some() {
            return Err(ToolError::Failed("Cell admission is stopped".into()));
        }
        let owner = match &parent.call.origin {
            ToolOrigin::Provider { link } => {
                let key = ToolKey {
                    attempt: link.attempt,
                    call: parent.call.tool_call_id.clone(),
                };
                if link.run != view.run
                    || parent.operation_id != format!("{}:{}", key.attempt, key.call)
                    || view
                        .attempts
                        .get(&link.attempt)
                        .is_none_or(|attempt| attempt.step != link.step)
                    || !view.tools.contains_key(&tool_key(&key))
                {
                    return Err(ToolError::Failed(
                        "Cell parent differs from its provider call".into(),
                    ));
                }
                CellOwner::Agent {
                    link: *link,
                    call: key.call,
                }
            }
            ToolOrigin::External {
                task, operation, ..
            } => {
                let key = maka_agent_facts::external_effects::ExternalEffectKey {
                    task: *task,
                    operation: *operation,
                };
                let original = run
                    .state
                    .external_effect_descriptor(view.run, key)
                    .await
                    .map_err(persistence)?;
                if original.origin != parent.call.origin
                    || original.operation_id != parent.operation_id
                {
                    return Err(ToolError::Failed(
                        "Cell parent differs from its external call".into(),
                    ));
                }
                CellOwner::External { run: view.run, key }
            }
            _ => return Err(ToolError::Failed("Cell parent is unavailable".into())),
        };
        Ok(Arc::new(Self {
            run,
            parent,
            owner,
            admission_closed: CancellationToken::new(),
            observed_cell: Arc::default(),
        }))
    }
    fn cell_owner(&self) -> CellOwner {
        self.owner.clone()
    }

    async fn original_cell(&self, cell: CellId) -> Result<CellView, ToolError> {
        self.run.check_work()?;
        let view = self
            .run
            .cells
            .read(&self.run.access.execution().session_id, cell)
            .await
            .map_err(persistence)?
            .ok_or_else(|| persistence("Cell not recorded"))?;
        if view.owner != self.cell_owner() {
            return Err(persistence(
                "Cell belongs to a different original provider call",
            ));
        }
        Ok(view)
    }
    async fn commit(
        &self,
        changes: Vec<CellChange>,
        contents: Vec<CellContent>,
    ) -> Result<u64, ToolError> {
        self.run.check_work()?;
        let mut started = BTreeSet::new();
        for change in &changes {
            match &change.event {
                CellEvent::Started { cell, owner, .. } => {
                    if *owner != self.cell_owner() {
                        return Err(persistence(
                            "CellStarted owner differs from the actual provider call",
                        ));
                    }
                    started.insert(*cell);
                }
                event if !started.contains(&event.cell()) => {
                    self.original_cell(event.cell()).await?;
                }
                _ => {}
            }
        }
        let admission = changes.iter().any(|change| change.event.is_admission());
        if changes.iter().any(|change| {
            matches!(
                change.event,
                CellEvent::ResultAccepted { .. }
                    | CellEvent::FinalNotificationQueued { .. }
                    | CellEvent::SessionValuePublished { .. }
                    | CellEvent::LoadedToolsPublished { .. }
                    | CellEvent::NotificationConsumed { .. }
            )
        }) {
            return Err(persistence(
                "Cell worker cannot publish session acceptance or consume notifications",
            ));
        }
        let contents = tokio::task::spawn_blocking(move || {
            contents
                .into_iter()
                .map(|content| {
                    let blob = ContentBlob::new(content.bytes);
                    if blob.reference() != &content.reference {
                        return Err(persistence("Cell immutable content differs"));
                    }
                    Ok(blob)
                })
                .collect::<Result<Vec<_>, ToolError>>()
        })
        .await
        .map_err(persistence)??;
        let changes: Vec<_> = changes
            .into_iter()
            .map(|change| Change {
                id: change.id,
                at: change.at,
                fact: Fact::Cell {
                    event: change.event,
                },
            })
            .collect();
        if !admission {
            return self.run.publish(changes, contents, vec![]).await;
        }
        for change in &changes {
            if let Fact::Cell {
                event: CellEvent::Started { cell, .. },
            } = &change.fact
            {
                self.run.owned.lock().map_err(persistence)?.insert(*cell);
            }
        }
        let mut retained: Option<Arc<OriginalPublication>> = None;
        loop {
            let view = self
                .run
                .access
                .original_frontier()
                .await
                .map_err(persistence)?;
            if self.admission_closed.is_cancelled()
                || !self.run.cleanup.confirmed()
                || view.stopped
                || view.terminal.is_some()
            {
                if retained.is_some() {
                    return Err(persistence(
                        "Cell admission publication outcome remains unknown",
                    ));
                }
                return Err(ToolError::Failed("Cell admission is stopped".into()));
            }
            if let Err(error) = view.check_effect_admission() {
                if retained.is_some() {
                    return Err(persistence(
                        "Cell admission publication outcome remains unknown",
                    ));
                }
                return Err(ToolError::Failed(format!(
                    "Cell admission is quarantined: {error}"
                )));
            }
            match self
                .run
                .state
                .append(
                    self.run.access.claim(),
                    Head::from(&view),
                    changes.clone(),
                    contents.clone(),
                )
                .await
            {
                Ok(commit) => {
                    if let Some(original) = retained {
                        self.run.release_publication(&original)?;
                    }
                    return Ok(commit.head.revision);
                }
                Err(error)
                    if matches!(
                        error.underlying(),
                        maka_event_log::StoreError::RevisionConflict { .. }
                    ) =>
                {
                    continue;
                }
                Err(error)
                    if matches!(
                        error.underlying(),
                        maka_event_log::StoreError::CommitUnknown(_)
                            | maka_event_log::StoreError::OperationUnknown
                    ) =>
                {
                    let original = match retained.clone() {
                        Some(original) => original,
                        None => {
                            let original = self.run.retain_publication(
                                changes.clone(),
                                contents.clone(),
                                vec![],
                                true,
                                None,
                            )?;
                            retained = Some(original.clone());
                            original
                        }
                    };
                    match self.run.observe_original(&original.changes).await? {
                        Some(revision) => {
                            self.run.release_publication(&original)?;
                            return Ok(revision);
                        }
                        None => {
                            if self.run.claim_resubmission(&original).await? {
                                continue;
                            }
                            return Err(persistence(
                                "Cell admission publication outcome remains unknown",
                            ));
                        }
                    }
                }
                Err(error) => return Err(persistence(error)),
            }
        }
    }

    async fn commit_child_admission(
        &self,
        cell: CellId,
        operation: Uuid,
        input: ContentRef,
        changes: Vec<CellChange>,
        contents: Vec<CellContent>,
    ) -> Result<u64, ChildAdmissionCommitError> {
        self.run
            .check_work()
            .map_err(ChildAdmissionCommitError::Other)?;
        let contents = tokio::task::spawn_blocking(move || {
            contents
                .into_iter()
                .map(|content| {
                    let blob = ContentBlob::new(content.bytes);
                    if blob.reference() != &content.reference {
                        return Err(persistence("Cell immutable content differs"));
                    }
                    Ok(blob)
                })
                .collect::<Result<Vec<_>, ToolError>>()
        })
        .await
        .map_err(|error| ChildAdmissionCommitError::Other(persistence(error)))?
        .map_err(ChildAdmissionCommitError::Other)?;
        let changes: Vec<_> = changes
            .into_iter()
            .map(|change| Change {
                id: change.id,
                at: change.at,
                fact: Fact::Cell {
                    event: change.event,
                },
            })
            .collect();
        let admission = maka_agent_state::CellChildAdmission {
            cell,
            owner: self.cell_owner(),
            operation,
            input,
        };
        let mut retained: Option<Arc<OriginalPublication>> = None;
        loop {
            if self.admission_closed.is_cancelled() || !self.run.cleanup.confirmed() {
                if retained.is_some() {
                    return Err(ChildAdmissionCommitError::Other(persistence(
                        "Cell child admission publication outcome remains unknown",
                    )));
                }
                return Err(ChildAdmissionCommitError::PolicyRejected(
                    "Cell admission is stopped".into(),
                ));
            }
            if let Err(reason) = self.run.access.check_owner_live() {
                if retained.is_some() {
                    return Err(ChildAdmissionCommitError::Other(persistence(
                        "Cell child admission publication outcome remains unknown",
                    )));
                }
                return Err(ChildAdmissionCommitError::LifecycleClosed(reason));
            }
            match self
                .run
                .state
                .append_cell_child_admission(
                    self.run.access.claim(),
                    admission.clone(),
                    changes.clone(),
                    contents.clone(),
                )
                .await
            {
                Ok(maka_agent_state::CellChildAdmissionOutcome::Committed(commit)) => {
                    if let Some(original) = retained {
                        self.run
                            .release_publication(&original)
                            .map_err(ChildAdmissionCommitError::Other)?;
                    }
                    return Ok(commit
                        .facts
                        .last()
                        .map(|fact| fact.revision)
                        .unwrap_or(commit.head.revision));
                }
                Ok(maka_agent_state::CellChildAdmissionOutcome::Rejected(reason)) => {
                    if let Some(original) = retained {
                        self.run
                            .release_publication(&original)
                            .map_err(ChildAdmissionCommitError::Other)?;
                    }
                    return Err(ChildAdmissionCommitError::PolicyRejected(reason));
                }
                Err(error)
                    if matches!(
                        error.underlying(),
                        maka_event_log::StoreError::CommitUnknown(_)
                            | maka_event_log::StoreError::OperationUnknown
                    ) =>
                {
                    let original = match retained.clone() {
                        Some(original) => original,
                        None => {
                            let original = self
                                .run
                                .retain_publication(
                                    changes.clone(),
                                    contents.clone(),
                                    vec![],
                                    true,
                                    None,
                                )
                                .map_err(ChildAdmissionCommitError::Other)?;
                            retained = Some(original.clone());
                            original
                        }
                    };
                    match self
                        .run
                        .observe_original(&original.changes)
                        .await
                        .map_err(ChildAdmissionCommitError::Other)?
                    {
                        Some(revision) => {
                            self.run
                                .release_publication(&original)
                                .map_err(ChildAdmissionCommitError::Other)?;
                            return Ok(revision);
                        }
                        None => {
                            if self
                                .run
                                .claim_resubmission(&original)
                                .await
                                .map_err(ChildAdmissionCommitError::Other)?
                            {
                                continue;
                            }
                            return Err(ChildAdmissionCommitError::Other(persistence(
                                "Cell child admission publication outcome remains unknown",
                            )));
                        }
                    }
                }
                Err(error) => return Err(ChildAdmissionCommitError::Other(persistence(error))),
            }
        }
    }

    fn change(&self, event: CellEvent) -> CellChange {
        CellChange::new(event, self.now())
    }
    fn child_context(&self, cell: CellId, operation: Uuid) -> ToolCallContext {
        ToolCallContext {
            execution: self.run.access.execution().clone(),
            operation_id: child_operation(cell, operation),
            call: ToolCallIdentity {
                tool_call_id: operation.to_string(),
                origin: ToolOrigin::CodeCell {
                    cell,
                    owner: self.cell_owner(),
                    parent_operation_id: self.parent.operation_id.clone(),
                    parent_tool_call_id: self.parent.call.tool_call_id.clone(),
                },
            },
            custody: Some(self.run.access.custody().clone()),
        }
    }

    async fn invoke_child(
        &self,
        cell: CellId,
        operation: Uuid,
        name: String,
        input: Value,
        catalog: ToolCatalog,
        cancellation: CancellationToken,
    ) -> Result<ChildToolOutput, ToolError> {
        let view = self.original_cell(cell).await?;
        if let Some(child) = view.children.get(&operation) {
            if child.name != name {
                return Err(persistence("Cell child operation identity reused"));
            }
            let bytes = self
                .run
                .cells
                .content(
                    &self.run.access.execution().session_id,
                    cell,
                    child.input.clone(),
                )
                .await
                .map_err(persistence)?;
            if serde_json::from_slice::<Value>(&bytes).map_err(persistence)? != input {
                return Err(persistence("Cell child original input changed"));
            }
            if needs_observation(child) {
                self.run.recover_child(cell, operation, child).await?;
            }
            let current = self.original_cell(cell).await?;
            return self
                .run
                .child_result(cell, &current.children[&operation])
                .await;
        }
        if self.admission_closed.is_cancelled()
            || cancellation.is_cancelled()
            || !self.run.cleanup.confirmed()
            || !matches!(view.status, CellStatus::Running)
        {
            return Err(ToolError::Failed("Cell child admission is closed".into()));
        }
        self.run.access.require_execution().await?;
        self.run
            .access
            .check_tool(&self.child_context(cell, operation), &name)
            .await?;
        let (input, content) = tokio::task::spawn_blocking(move || {
            CellContent::json(&input).map(|content| (input, content))
        })
        .await
        .map_err(persistence)??;
        let semantics = catalog
            .semantics(&name)
            .map_err(|error| ToolError::Failed(error.to_string()))?;
        let input_ref = content.reference.clone();
        self.commit_child_admission(
            cell,
            operation,
            input_ref.clone(),
            vec![self.change(CellEvent::ChildPrepared {
                cell,
                operation,
                name: name.clone(),
                semantics,
                input: input_ref.clone(),
                resources: vec![],
            })],
            vec![content],
        )
        .await
        .map_err(ChildAdmissionCommitError::into_tool_error)?;
        let progress = self
            .run
            .access
            .worker_progress()
            .map(|run| (run, super::worker_progress::tool(&name, &input)));
        let prepared = match PreparedTool::prepare(
            &self.run.owner,
            &self.run.access,
            &catalog,
            name,
            input,
            self.child_context(cell, operation),
            cancellation.clone(),
            semantics,
        )
        .await
        {
            Ok(prepared) => prepared,
            Err(error) => {
                self.commit(
                    vec![self.change(CellEvent::ChildRejected {
                        cell,
                        operation,
                        diagnostic: error.to_string(),
                        reason: error.kind(),
                    })],
                    vec![],
                )
                .await?;
                return Err(ToolError::Failed(error.to_string()));
            }
        };
        let current = self.original_cell(cell).await?;
        if current.finish_requested() {
            let diagnostic = "Cell finish outcome prevents fresh child admission";
            self.commit(
                vec![self.change(CellEvent::ChildRejected {
                    cell,
                    operation,
                    reason: RejectionKind::PolicyDenied,
                    diagnostic: diagnostic.into(),
                })],
                vec![],
            )
            .await?;
            return Err(ToolError::Failed(diagnostic.into()));
        }
        let child = &current.children[&operation];
        if let Some(approval) = prepared.approval_id()
            && !child.approvals.contains_key(&approval)
        {
            return Err(persistence(
                "Prepared Cell approval differs from its original established interaction",
            ));
        }
        let display = prepared.display(self.run.access.spec().language.tag());
        let mut admitted = vec![self.change(CellEvent::ChildDisplayRecorded {
            cell,
            operation,
            display,
        })];
        for (approval, consumed) in &child.approvals {
            if !consumed {
                admitted.push(self.change(CellEvent::ChildApprovalConsumed {
                    cell,
                    operation,
                    approval: *approval,
                }));
            }
        }
        admitted.push(self.change(CellEvent::ChildAdmitted { cell, operation }));
        let sequence = match self
            .commit_child_admission(cell, operation, input_ref, admitted, vec![])
            .await
        {
            Ok(sequence) => sequence,
            Err(ChildAdmissionCommitError::PolicyRejected(reason)) => {
                let error = ToolError::Failed(reason);
                self.commit(
                    vec![self.change(CellEvent::ChildRejected {
                        cell,
                        operation,
                        reason: RejectionKind::PolicyDenied,
                        diagnostic: error.to_string(),
                    })],
                    vec![],
                )
                .await?;
                return Err(error);
            }
            Err(ChildAdmissionCommitError::LifecycleClosed(reason)) => {
                self.commit(
                    vec![self.change(CellEvent::ChildRejected {
                        cell,
                        operation,
                        reason: RejectionKind::Cancelled,
                        diagnostic: reason.clone(),
                    })],
                    vec![],
                )
                .await?;
                return Err(persistence(reason));
            }
            Err(ChildAdmissionCommitError::Other(error)) => return Err(error),
        };
        let PreparedTool { effect, local, .. } = prepared;
        let running = match effect.begin(sequence, cancellation) {
            Ok(running) => running,
            Err(error) => return self.persist_return(cell, operation, Err(error), None).await,
        };
        let _progress = progress.map(|(run, hint)| run.track(format!("cell/{operation}"), hint));
        let (custody, future) = running.execute();
        self.run.owned.lock().map_err(persistence)?.insert(cell);
        self.run
            .effects
            .lock()
            .map_err(persistence)?
            .insert((cell, operation), custody);
        let result = AssertUnwindSafe(future)
            .catch_unwind()
            .await
            .unwrap_or_else(|_| {
                Err(ToolError::OutcomeUnknown(
                    "Cell child worker panicked".into(),
                ))
            });
        let result = AssertUnwindSafe(self.persist_return(cell, operation, result, local))
            .catch_unwind()
            .await
            .unwrap_or_else(|_| {
                Err(ToolError::OutcomeUnknown(
                    "Cell publication panicked".into(),
                ))
            });
        let result = self.fence_uncertain(cell, result).await;
        self.run.release_child_if_confirmed(cell, operation).await?;
        result
    }
    async fn fence_uncertain(
        &self,
        cell: CellId,
        result: Result<ChildToolOutput, ToolError>,
    ) -> Result<ChildToolOutput, ToolError> {
        if let Err(error) = &result
            && uncertain(error)
        {
            self.admission_closed.cancel();
            self.run.cleanup.observe_tool(error);
            if let Err(failure) = self.run.quarantine(cell).await {
                let failure = ToolError::CleanupUnconfirmed(format!(
                    "Original Cell remains quarantined locally; canonical quarantine could not be confirmed: {failure}; original: {error}"
                ));
                self.run.cleanup.observe_tool(&failure);
                return Err(failure);
            }
        }
        result
    }

    async fn persist_return(
        &self,
        cell: CellId,
        operation: Uuid,
        result: Result<ToolSuccess, ToolError>,
        local: Option<LocalCompletion>,
    ) -> Result<ChildToolOutput, ToolError> {
        let local = if result.is_ok() { local } else { None };
        let mut local_error = None;
        let (success, settlement) = match result {
            Ok(success) => (success, ToolSettlement::Returned),
            Err(
                error @ (ToolError::OperationUnknown { .. }
                | ToolError::OperationCleanupUnconfirmed { .. }),
            ) => {
                let (ToolError::OperationUnknown { observation, .. }
                | ToolError::OperationCleanupUnconfirmed { observation, .. }) = &error
                else {
                    unreachable!()
                };
                self.run
                    .record_reply(cell, operation, *observation.clone())
                    .await?;
                return Err(error);
            }
            Err(
                error @ (ToolError::OutcomeUnknown(_)
                | ToolError::CleanupUnconfirmed(_)
                | ToolError::Persistence(_)),
            ) => return Err(error),
            Err(error) => {
                let value =
                    ToolSuccess::from(ToolOutput::Text(error.to_string())).reporting_error(true);
                local_error = Some(error);
                (value, ToolSettlement::Failed)
            }
        };
        let execution = self.run.access.execution().clone();
        let PreparedChildReturn {
            blob,
            value,
            projected_images,
            is_error,
            observed,
            material,
            artifacts,
        } = tokio::task::spawn_blocking(move || {
            prepare_child_return(success, &execution, cell, operation)
        })
        .await
        .map_err(persistence)??;
        let mut changes = Vec::new();
        let event = if let Some(reply) = observed {
            let current = self.original_cell(cell).await?;
            let child = current
                .children
                .get(&operation)
                .ok_or_else(|| persistence("Cell child not recorded"))?;
            if child.reference.is_none() {
                changes.push(Change::new(
                    Fact::Cell {
                        event: CellEvent::ChildBound {
                            cell,
                            operation,
                            reference: reply.reference.clone(),
                        },
                    },
                    self.now(),
                ));
            }
            changes.push(Change::new(
                Fact::Cell {
                    event: CellEvent::ChildObserved {
                        cell,
                        operation,
                        reply,
                    },
                },
                self.now(),
            ));
            CellEvent::ChildResultRecorded {
                cell,
                operation,
                result: blob.reference().clone(),
                is_error,
            }
        } else {
            CellEvent::LocalChildReturned {
                cell,
                operation,
                result: blob.reference().clone(),
                is_error,
                settlement,
            }
        };
        changes.push(Change::new(Fact::Cell { event }, self.now()));
        let contents = std::iter::once(blob).chain(material).collect();
        if let Some(local) = local {
            let original =
                self.run
                    .retain_publication(changes, contents, artifacts, false, Some(local))?;
            if let PublicationOutcome::BusinessFailed { message, .. } =
                self.run.settle_publication(&original).await?
            {
                return Err(ToolError::Failed(message));
            }
        } else {
            self.run.publish(changes, contents, artifacts).await?;
        }
        if let Some(error) = local_error {
            return Err(error);
        }
        match value {
            ToolOutput::Operation(reply) => operation_output_with_images(
                *reply,
                projected_images.map(OperationImageProjection::Prepared),
            ),
            value => Ok(ChildToolOutput::from(value)),
        }
    }
}

pub(super) enum ProjectedImages {
    Ready(Vec<maka_agent_facts::tool_output::ImageOutput>),
    Failed,
}

pub(super) enum OperationImageProjection {
    Prepared(ProjectedImages),
    Stored(maka_agent_facts::tool_output::OperationProjection),
}

fn is_tool_provider_call(reply: &OperationReply) -> bool {
    reply.reference.contract.name == maka_agent_api::tool_provider::CONTRACT_NAME
        && reply.reference.contract.version == 1
        && reply.reference.method == "callTool"
}

fn extract_projected_images(
    projection: &maka_agent_facts::tool_output::DurableToolProjection,
) -> Option<ProjectedImages> {
    use maka_agent_facts::tool_output::{DurableToolProjection, ProjectionPart};
    match projection {
        DurableToolProjection::Content { parts } => {
            let images: Vec<_> = parts
                .iter()
                .filter_map(|part| match part {
                    ProjectionPart::Artifact { image } => Some(image.clone()),
                    _ => None,
                })
                .collect();
            Some(ProjectedImages::Ready(images))
        }
        DurableToolProjection::Failure => Some(ProjectedImages::Failed),
        _ => None,
    }
}

pub(super) struct PreparedChildReturn {
    pub(super) blob: ContentBlob,
    value: ToolOutput,
    projected_images: Option<ProjectedImages>,
    pub(super) is_error: bool,
    pub(super) observed: Option<maka_agent_facts::operation::RecordedOperationReply>,
    pub(super) material: Option<ContentBlob>,
    artifacts: Vec<maka_agent_facts::event::ProjectionArtifactWrite>,
}

pub(super) fn prepare_child_return(
    success: ToolSuccess,
    execution: &ExecutionIdentity,
    cell: CellId,
    operation: Uuid,
) -> Result<PreparedChildReturn, ToolError> {
    use maka_agent_facts::tool_output::{OperationProjection, StoredOperationReturn};
    let normalized = success
        .into_durable(
            &child_operation(cell, operation),
            SystemTime::now(),
            execution,
        )
        .map_err(persistence)?;
    let artifacts = normalized
        .artifacts
        .iter()
        .map(|artifact| {
            let evidence = artifact.evidence();
            PublishedArtifact {
                artifact: artifact.artifact().clone(),
                payload: ContentRef {
                    digest: evidence.digest,
                    bytes: evidence.bytes,
                },
            }
        })
        .collect();
    let is_error = normalized.is_error;
    let (blob, value, projected_images, observed, material) = match normalized.output {
        ToolOutput::Operation(reply) => {
            let projected_images =
                if is_tool_provider_call(&reply) || crate::tools::computer::is_call(&reply) {
                    extract_projected_images(&normalized.projection)
                } else {
                    None
                };
            let (recorded, material) =
                maka_agent_state::operation::record_reply((*reply).clone()).map_err(persistence)?;
            let blob = ContentBlob::json(&ToolReturn {
                schema_version: SCHEMA_VERSION,
                artifacts,
                body: StoredOperationReturn {
                    operation: recorded.clone(),
                    projection: OperationProjection::record(&reply, normalized.projection)
                        .map_err(persistence)?,
                    is_error,
                    loaded_tools: Default::default(),
                },
            })
            .map_err(persistence)?;
            (
                blob,
                ToolOutput::Operation(reply),
                projected_images,
                Some(recorded),
                material,
            )
        }
        output => {
            let returned = ToolReturn {
                schema_version: SCHEMA_VERSION,
                artifacts,
                body: CellReturnedResult {
                    output,
                    projection: Some(normalized.projection),
                    is_error,
                },
            };
            let blob = ContentBlob::json(&returned).map_err(persistence)?;
            (blob, returned.body.output, None, None, None)
        }
    };
    Ok(PreparedChildReturn {
        blob,
        value,
        projected_images,
        is_error,
        observed,
        material,
        artifacts: normalized.artifacts,
    })
}

impl CellPersistence for NativeCellPort {
    fn owner(&self) -> CellOwner {
        self.cell_owner()
    }
    fn now(&self) -> UnixMillis {
        UnixMillis(now().try_into().expect("Unix milliseconds"))
    }
    fn append(&self, changes: Vec<CellChange>, contents: Vec<CellContent>) -> CellFuture<'_, ()> {
        Box::pin(async move { self.commit(changes, contents).await.map(|_| ()) })
    }
    fn read(&self, cell: CellId) -> CellFuture<'_, Option<CellView>> {
        Box::pin(async move {
            self.run.check_work()?;
            if self.observed_cell.get_or_init(|| cell) != &cell {
                return Err(persistence(
                    "Cell control changed its original observation target",
                ));
            }
            self.run.read_current(cell).await
        })
    }
    fn content(&self, cell: CellId, reference: ContentRef) -> CellFuture<'_, Vec<u8>> {
        Box::pin(async move {
            self.run.check_work()?;
            self.run
                .cells
                .content(&self.run.access.execution().session_id, cell, reference)
                .await
                .map_err(persistence)
        })
    }
    fn invoke(
        &self,
        cell: CellId,
        operation: Uuid,
        name: String,
        input: Value,
        catalog: ToolCatalog,
        cancellation: CancellationToken,
    ) -> ToolFuture<ChildToolOutput> {
        let port = self.clone();
        Box::pin(async move {
            let (send, receive) = oneshot::channel();
            let workers = port.run.workers.child.clone();
            let in_flight = port.run.enter_child_invocation();
            workers.spawn(async move {
                let result = {
                    let _in_flight = in_flight;
                    let result = AssertUnwindSafe(port.invoke_child(
                        cell,
                        operation,
                        name,
                        input,
                        catalog,
                        cancellation,
                    ))
                    .catch_unwind()
                    .await
                    .unwrap_or_else(|_| {
                        Err(ToolError::OutcomeUnknown(
                            "Cell child worker panicked".into(),
                        ))
                    });
                    port.fence_uncertain(cell, result).await
                };
                let _ = send.send(result);
            });
            receive.await.map_err(|_| {
                ToolError::OutcomeUnknown("Original Cell worker observation closed".into())
            })?
        })
    }
}
fn child_operation(cell: CellId, operation: Uuid) -> String {
    format!("cell:{cell}:{operation}")
}
enum ChildAdmissionCommitError {
    PolicyRejected(String),
    LifecycleClosed(String),
    Other(ToolError),
}

impl ChildAdmissionCommitError {
    fn into_tool_error(self) -> ToolError {
        match self {
            Self::PolicyRejected(reason) => ToolError::Failed(reason),
            Self::LifecycleClosed(reason) => persistence(reason),
            Self::Other(error) => error,
        }
    }
}

fn persistence(error: impl std::fmt::Display) -> ToolError {
    ToolError::Persistence(error.to_string())
}
#[cfg(test)]
pub(super) fn operation_output(
    reply: OperationReply,
    projection: Option<OperationImageProjection>,
) -> Result<ToolOutput, ToolError> {
    operation_output_with_images(reply, projection).map(|returned| returned.output)
}

pub(super) fn operation_output_with_images(
    reply: OperationReply,
    projection: Option<OperationImageProjection>,
) -> Result<ChildToolOutput, ToolError> {
    use maka_plugin_core::operation::{OperationOutcome, OperationResult};
    if !matches!(
        &reply.receipt,
        Receipt::Recorded {
            outcome: OperationOutcome::Returned { .. } | OperationOutcome::NotExecuted { .. },
            ..
        }
    ) {
        return Err(ToolError::OperationUnknown {
            message: "Original Cell child outcome remains unknown".into(),
            observation: Box::new(reply),
        });
    }
    if !matches!(
        &reply.receipt,
        Receipt::Recorded {
            cleanup: OperationCleanup::Confirmed,
            ..
        }
    ) {
        return Err(ToolError::OperationCleanupUnconfirmed {
            message: "Original Cell child cleanup is not confirmed".into(),
            observation: Box::new(reply),
        });
    }
    if crate::tools::computer::is_call(&reply) {
        let images = match projection {
            Some(OperationImageProjection::Prepared(images)) => Some(images),
            Some(OperationImageProjection::Stored(
                maka_agent_facts::tool_output::OperationProjection::Inline { projection },
            )) => extract_projected_images(&projection),
            Some(OperationImageProjection::Stored(_)) => None,
            None => None,
        };
        return match images {
            Some(ProjectedImages::Ready(images)) => {
                let [image] = images
                    .try_into()
                    .map_err(|_| persistence("Expected one Computer frame"))?;
                Ok(ChildToolOutput::computer_frame(Box::new(reply), image))
            }
            None => Ok(ChildToolOutput::from(ToolOutput::Operation(Box::new(
                reply,
            )))),
            _ => Err(persistence("Invalid Computer frame projection")),
        };
    }
    if is_tool_provider_call(&reply) {
        let resolved_images = match projection {
            Some(OperationImageProjection::Prepared(images)) => Some(images),
            Some(OperationImageProjection::Stored(stored)) => {
                // Resolve only for ToolProvider replies that actually carry images.
                let has_images = matches!(
                    &reply.receipt,
                    Receipt::Recorded {
                        outcome: OperationOutcome::Returned {
                            result: OperationResult::Success { value },
                        },
                        ..
                    } if value
                        .get("images")
                        .and_then(Value::as_array)
                        .is_some_and(|images| !images.is_empty())
                );
                if has_images {
                    let resolved = stored.resolve(&reply).map_err(persistence)?;
                    extract_projected_images(&resolved)
                } else {
                    None
                }
            }
            None => None,
        };
        return match reply.receipt {
            Receipt::Recorded {
                outcome:
                    OperationOutcome::Returned {
                        result: OperationResult::Success { value },
                    },
                ..
            } => {
                let out: maka_agent_api::tool_provider::CallToolOutput =
                    serde_json::from_value(value).map_err(|error| {
                        ToolError::Failed(format!("invalid plugin tool output: {error}"))
                    })?;
                if out.is_error {
                    let message = out
                        .content
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| out.content.to_string());
                    Err(ToolError::Failed(message))
                } else if !out.images.is_empty() {
                    match resolved_images {
                        Some(ProjectedImages::Ready(images)) => {
                            if images.len() != out.images.len() {
                                return Err(ToolError::Failed(
                                    "plugin tool returned invalid image output".into(),
                                ));
                            }
                            let mut blocks = Vec::with_capacity(images.len() + 1);
                            let structured_content = match out.content {
                                Value::Null => None,
                                Value::String(text) => {
                                    if !text.is_empty() {
                                        blocks.push(serde_json::json!({
                                            "type": "text",
                                            "text": text,
                                        }));
                                    }
                                    None
                                }
                                other => Some(other),
                            };
                            for image in &images {
                                blocks.push(image.to_json());
                            }
                            let mut response = serde_json::Map::new();
                            response.insert("content".into(), Value::Array(blocks));
                            if let Some(structured) = structured_content {
                                response.insert("structuredContent".into(), structured);
                            }
                            Ok(ChildToolOutput {
                                output: ToolOutput::Json(Value::Object(response)),
                                images,
                            })
                        }
                        Some(ProjectedImages::Failed) => Err(ToolError::Failed(
                            "plugin tool returned invalid image output".into(),
                        )),
                        None => Err(ToolError::OutcomeUnknown(
                            "plugin tool image projection is unavailable".into(),
                        )),
                    }
                } else {
                    Ok(ChildToolOutput::from(ToolOutput::Json(out.content)))
                }
            }
            Receipt::Recorded {
                outcome:
                    OperationOutcome::Returned {
                        result: OperationResult::Failure { diagnostic },
                    },
                ..
            } => Err(ToolError::Failed(diagnostic)),
            Receipt::Recorded {
                outcome: OperationOutcome::NotExecuted { .. },
                ..
            } => Err(ToolError::Failed(
                "plugin tool call was not executed".into(),
            )),
            _ => unreachable!("outcome verified above"),
        };
    }
    Ok(ChildToolOutput::from(ToolOutput::Operation(Box::new(
        reply,
    ))))
}

fn needs_observation(child: &CellChild) -> bool {
    child.admitted
        && child
            .local_result
            .as_ref()
            .is_none_or(|result| result.settlement == ToolSettlement::Unknown)
        && child.rejected.is_none()
        && (!child.known() || !child.cleanup_terminal())
}

// Only top-level InvalidTransition comes from this statement's own isolated rejection;
// StoreError::Shared means a peer statement aborted the DataWriter batch.
fn rejected_completed_message<'a>(
    original: &OriginalPublication,
    error: &'a maka_event_log::StoreError,
) -> Option<&'a str> {
    if original.local.is_none()
        && original.changes.len() == 1
        && matches!(
            original.changes[0].fact,
            Fact::Cell {
                event: CellEvent::Completed { .. }
            }
        )
        && let maka_event_log::StoreError::InvalidTransition(reason) = error
    {
        Some(reason.as_str())
    } else {
        None
    }
}

struct RunImageAuthorizer {
    artifacts: ArtifactStore,
    run: maka_agent_facts::durable::RunId,
    runtime: tokio::runtime::Handle,
}

impl maka_code_runtime::ImageAuthorizer for RunImageAuthorizer {
    fn verify(
        &self,
        image: &maka_agent_facts::tool_output::ImageOutput,
    ) -> Result<(), maka_code_runtime::ImageAuthorizationError> {
        self.verify_media(image, maka_agent_facts::artifact::ArtifactKind::Image)
    }

    fn verify_media(
        &self,
        image: &maka_agent_facts::tool_output::ImageOutput,
        expected_kind: maka_agent_facts::artifact::ArtifactKind,
    ) -> Result<(), maka_code_runtime::ImageAuthorizationError> {
        let artifacts = self.artifacts.clone();
        let run = self.run;
        let image = image.clone();
        let (reply, observed) = std::sync::mpsc::sync_channel(1);
        self.runtime.spawn(async move {
            let _ = reply.send(artifacts.verify_cell_media(run, image, expected_kind).await);
        });
        let result = observed.recv().map_err(|_| {
            maka_code_runtime::ImageAuthorizationError::Unavailable(
                "canonical artifact verifier closed".into(),
            )
        })?;
        match result {
            Ok(()) => Ok(()),
            Err(maka_event_log::StoreError::InvalidTransition(reason)) => {
                Err(maka_code_runtime::ImageAuthorizationError::Rejected(reason))
            }
            Err(error) => Err(maka_code_runtime::ImageAuthorizationError::Unavailable(
                error.to_string(),
            )),
        }
    }
}

fn uncertain(error: &ToolError) -> bool {
    matches!(
        error,
        ToolError::OutcomeUnknown(_)
            | ToolError::OperationUnknown { .. }
            | ToolError::Persistence(_)
            | ToolError::CleanupUnconfirmed(_)
            | ToolError::OperationCleanupUnconfirmed { .. }
    )
}

async fn original_vm_binding(
    cells: &CellsStore,
    session: &str,
    cell: &CellView,
) -> Result<Option<maka_code_runtime::VmBinding>, ToolError> {
    let Some(vm) = &cell.vm else {
        return Ok(None);
    };
    let bytes = cells
        .content(session, cell.id, vm.descriptor.clone())
        .await
        .map_err(persistence)?;
    let descriptor = match tokio::task::spawn_blocking(move || serde_json::from_slice(&bytes))
        .await
        .map_err(persistence)?
    {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(cell=%cell.id,%error,"Original Cell VM descriptor cannot be decoded");
            return Ok(None);
        }
    };
    Ok(Some(maka_code_runtime::VmBinding {
        runtime: vm.runtime.clone(),
        version: vm.version,
        descriptor,
    }))
}

fn unbound_external_child(cell: &CellView, child: &CellChild) -> bool {
    matches!(cell.owner, CellOwner::External { .. })
        && child.reference.is_none()
        && child.reply.is_none()
        && child.local_result.is_none()
        && child.provider_result.is_none()
}

async fn child_intent(
    request: &NativeRequest,
    execution: &ExecutionIdentity,
    operation_id: &str,
) -> Result<Option<maka_event_log::applications::intents::CallerIntent>, ToolError> {
    let id = crate::tools::operation_uuid(execution, operation_id);
    let intent = request
        .lookup_intent(id)
        .map_err(persistence)?
        .await
        .map_err(persistence)?;
    if intent
        .as_ref()
        .is_some_and(|intent| intent.reference.operation != id)
    {
        return Err(ToolError::OutcomeUnknown(
            "Cell CallerIntent differs from its original operation".into(),
        ));
    }
    Ok(intent)
}

impl Owner {
    fn child_service(
        &self,
        selection: &crate::tools::SelectionSnapshot,
        cell: &CellView,
        child: &CellChild,
    ) -> Result<Option<(crate::tools::SelectedTool, NativeServices)>, String> {
        let selected = selection.selected_service(&self.services, &self.tool_basis, &child.name)?;
        if selected.is_some() {
            return Ok(selected);
        }
        if unbound_external_child(cell, child)
            && !selection.direct_only.contains(&child.name)
            && !selection.internal_bindings.contains_key(&child.name)
            && let Some(current) = self
                .tools
                .as_catalog()
                .nested_prepared_definition(&child.name, child.semantics)
            && selection.definitions.iter().any(|original| {
                original.name == child.name && super::driver::same_tool_contract(original, current)
            })
        {
            return Ok(None);
        }
        Err("Cell child has no original selected native service".into())
    }

    async fn confirm_child_gaps(&self, view: &RunView, cell: &CellView) -> Result<bool, RunError> {
        if cell.children.is_empty() {
            return Ok(true);
        }
        let selection = self
            .selection_snapshot(&self.durable, view.run, &view.spec.tool_selection)
            .await?;
        let execution = ExecutionIdentity {
            session_id: view.spec.session_id.clone(),
            turn_id: view.spec.turn_id.clone(),
            run_id: view.run,
        };
        for (&operation, child) in &cell.children {
            if child.known() && child.physical_cleanup_confirmed() {
                continue;
            }
            if !child.admitted || !unbound_external_child(cell, child) {
                return Ok(false);
            }
            let services = match self.child_service(&selection, cell, child) {
                Ok(Some((_, services))) => services,
                Ok(None) => continue,
                Err(diagnostic) => {
                    tracing::warn!(cell=%cell.id, %operation, %diagnostic, "Original Cell child cannot be verified");
                    return Ok(false);
                }
            };
            let operation_id = child_operation(cell.id, operation);
            let request = services
                .request(
                    Identity::Agent {
                        execution: execution.clone(),
                        operation_id: Some(operation_id.clone()),
                    },
                    self.stop.child_token(),
                )
                .map_err(ToolError::Failed)?;
            let intent = child_intent(&request, &execution, &operation_id).await;
            request
                .finish()
                .await
                .map_err(ToolError::CleanupUnconfirmed)?;
            if intent?.is_some() {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

impl HistoricalCellPort for Owner {
    fn observe_interruption<'a>(
        &'a self,
        view: &'a RunView,
        cell: &'a CellView,
    ) -> BoxFuture<'a, Result<Option<CellInterruption>, RunError>> {
        Box::pin(async move {
            if view.spec.owner != self.run_owner() {
                return Ok(None);
            }
            let Some(binding) =
                original_vm_binding(&self.durable.cells(), &view.spec.session_id, cell).await?
            else {
                return Ok(None);
            };
            if binding.runtime != maka_code_runtime::JAVASCRIPT_VM {
                return Ok(None);
            }
            let proof = match maka_code_runtime::observe_binding(&binding).await {
                maka_code_runtime::RuntimeVmObservation::Gone(proof) => proof,
                maka_code_runtime::RuntimeVmObservation::Alive => return Ok(None),
                maka_code_runtime::RuntimeVmObservation::Unobservable { diagnostic } => {
                    tracing::warn!(cell=%cell.id, %diagnostic, "Original Cell VM lifetime is unobservable");
                    return Ok(None);
                }
            };
            let Some(process) = proof.process() else {
                return Ok(None);
            };
            if !self.confirm_child_gaps(view, cell).await? {
                return Ok(None);
            }
            Ok(Some(CellInterruption {
                cell: cell.id,
                diagnostic: format!(
                    "Original VM process is confirmed gone: {:?}",
                    process.identity()
                ),
                children: cell.children.clone(),
                prior_output: None,
            }))
        })
    }
}

impl CellPorts for RunCells {
    fn observe_original_cell<'a>(
        &'a self,
        view: &'a RunView,
        cell: &'a CellView,
    ) -> BoxFuture<'a, Result<CellObservation, RunError>> {
        Box::pin(async move {
            if view.run != self.access.execution().run_id || cell.owner.run() != Some(view.run) {
                return Err(RunError::InvalidInput(
                    "Cell observer differs from its actual Run".into(),
                ));
            }
            let mut physical = self.coordinator.physical_changes();
            loop {
                physical.borrow_and_update();
                if !self.coordinator.has_live(cell.id) {
                    break;
                }
                if !self.coordinator.is_cancelled() {
                    return Ok(CellObservation::Live);
                }
                tokio::select! {
                    _ = self.owner.stop.cancelled() => {
                        return Err(RunError::Tool(ToolError::Failed("Original Cell observation stopped".into())));
                    }
                    changed = physical.changed() => {
                        changed.map_err(|error| RunError::Tool(persistence(error)))?;
                    }
                }
            }
            let canonical = self
                .read_current(cell.id)
                .await
                .map_err(RunError::Tool)?
                .ok_or_else(|| RunError::InvalidInput("Original Cell is unavailable".into()))?;
            if self
                .observe_vm_closure(&canonical)
                .await
                .map_err(RunError::Tool)?
            {
                Ok(CellObservation::Recorded)
            } else {
                Err(RunError::from(BlockerKind::CodeCellRecoveryUnavailable {
                    cell: cell.id.to_string(),
                }))
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::{
        artifact::{Artifact, ArtifactKind, ArtifactSource},
        attachment::StorageRef,
        cells::{CellObservation, CellPriorOutput, SessionPublication},
        durable::{RunOwner, RunSpec, Terminal},
        tool_output::ImageOutput,
    };
    use maka_agent_state::{
        Admission, DriverDomain, Store as AgentStateStore,
        artifacts::{SessionScope, Upload},
    };
    use maka_code_runtime::{CellOutput, ImageAuthorizationError, ImageAuthorizer};
    use maka_event_log::{
        ROOT_MIGRATIONS, StoreError,
        root::{RootNamespaces, RootOwner},
        root_store::RootStore,
    };
    use serde_json::json;

    fn test_run_spec(
        session: &str,
        owner: &RunOwner,
        turn: &str,
        placeholder: &ContentRef,
        input: &ContentRef,
    ) -> RunSpec {
        serde_json::from_value(json!({
            "schemaVersion": SCHEMA_VERSION,
            "sessionId": session,
            "owner": owner,
            "turnId": turn,
            "origin": { "kind": "local" },
            "trigger": { "kind": "message", "message_id": turn },
            "workspace": "/",
            "permissionBasis": {
                "boundaryRevision": 0,
                "binding": { "id": Uuid::new_v4(), "permissionEpoch": 0 }
            },
            "permissionCeiling": {
                "sandbox": { "kind": "disabled" },
                "approval": { "kind": "never" }
            },
            "backend": {
                "kind": "executor",
                "selection": {
                    "executor": "external",
                    "settings": {}
                },
                "descriptor": placeholder
            },
            "collaboration": "agent",
            "language": "en",
            "toolDiscovery": false,
            "memoryAdmission": "disabled",
            "automaticMemoryEpoch": null,
            "systemPrompt": placeholder,
            "toolSelection": placeholder,
            "input": input,
            "budget": { "retries": 0 }
        }))
        .expect("build test RunSpec")
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn real_store_image_authorizer_and_completed_rejection_preserve_followup_admission() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = Arc::new(
            RootOwner::create(
                &temp.path().join("root"),
                &RootNamespaces {
                    ownership: temp.path().join("ownership"),
                    control: temp.path().join("control"),
                },
            )
            .expect("create isolated root"),
        );
        let mut migrations = ROOT_MIGRATIONS.to_vec();
        migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
        let root_store = RootStore::open(root, &migrations)
            .await
            .expect("open root store");
        let data = root_store.data_writer().expect("data writer");
        let state = AgentStateStore::new(
            data.clone(),
            DriverDomain::new(data.clone()).expect("driver domain"),
        )
        .expect("agent state");
        let artifacts = ArtifactStore::new(data);

        let owner: RunOwner = serde_json::from_value(json!({
            "deployment": Uuid::new_v4(),
            "namespace": [Uuid::new_v4()]
        }))
        .expect("build RunOwner");
        let session = "session-native-boundary";
        let placeholder = ContentBlob::json(&json!({})).expect("placeholder blob");
        let placeholder_ref = placeholder.reference().clone();
        let input_blob = ContentBlob::json(&maka_agent_facts::input::RunInput::Message {
            content: "hello".into(),
            request_fingerprint: None,
            source_messages: vec![],
        })
        .expect("input blob");
        let input_ref = input_blob.reference().clone();

        // Register a same-session user upload (e.g. later surfaced by Recall).
        let png_bytes = b"\x89PNG\r\n\x1a\nfake-png".to_vec();
        let logical_id = "upload-png-1";
        let upload_id = maka_agent_facts::artifact::upload_artifact_id(session, logical_id);
        let upload_artifact = Artifact {
            id: upload_id.clone(),
            session_id: session.into(),
            turn_id: format!("upload_{logical_id}"),
            created_at: 1_796_804_700_000,
            name: "photo.png".into(),
            kind: ArtifactKind::Image,
            size_bytes: png_bytes.len() as u64,
            mime_type: Some("image/png".into()),
            source: ArtifactSource::UserUpload,
            summary: Some(maka_agent_facts::artifact::content_digest(&png_bytes)),
        };
        let upload = Upload::new(
            SessionScope {
                owner: owner.clone(),
                session: session.into(),
            },
            "upload-op-1".into(),
            logical_id.into(),
            upload_artifact,
            png_bytes,
        );
        artifacts.upload(upload).await.expect("commit upload");

        let pdf_bytes = b"%PDF-1.4\n%fake-pdf".to_vec();
        let pdf_logical_id = "upload-pdf-1";
        let pdf_upload_id = maka_agent_facts::artifact::upload_artifact_id(session, pdf_logical_id);
        let pdf_artifact = Artifact {
            id: pdf_upload_id.clone(),
            session_id: session.into(),
            turn_id: format!("upload_{pdf_logical_id}"),
            created_at: 1_796_804_700_001,
            name: "spec.pdf".into(),
            kind: ArtifactKind::Pdf,
            size_bytes: pdf_bytes.len() as u64,
            mime_type: Some("application/pdf".into()),
            source: ArtifactSource::UserUpload,
            summary: Some(maka_agent_facts::artifact::content_digest(&pdf_bytes)),
        };
        artifacts
            .upload(Upload::new(
                SessionScope {
                    owner: owner.clone(),
                    session: session.into(),
                },
                "upload-op-pdf".into(),
                pdf_logical_id.into(),
                pdf_artifact,
                pdf_bytes,
            ))
            .await
            .expect("commit pdf upload");

        // Admit Run 1 and terminate it.
        let run1_spec = test_run_spec(session, &owner, "turn-1", &placeholder_ref, &input_ref);
        let run1_admission = Admission::new(
            run1_spec,
            UnixMillis(1),
            vec![placeholder.clone(), input_blob.clone()],
        );
        let run1 = run1_admission.run();
        let run1_commit = state.admit(run1_admission).await.expect("admit run 1");
        let run1_claim = state.claim(run1).await.expect("claim run 1");
        state
            .append(
                &run1_claim,
                run1_commit.head,
                vec![Change::new(
                    Fact::RunTerminated {
                        terminal: Terminal::Completed,
                        diagnostic: None,
                    },
                    UnixMillis(2),
                )],
                vec![],
            )
            .await
            .expect("terminate run 1");

        // Admit Run 2 and verify RunImageAuthorizer matches canonical store scope.
        let run2_spec = test_run_spec(session, &owner, "turn-2", &placeholder_ref, &input_ref);
        let run2_admission = Admission::new(
            run2_spec,
            UnixMillis(3),
            vec![placeholder.clone(), input_blob.clone()],
        );
        let run2 = run2_admission.run();
        let run2_commit = state.admit(run2_admission).await.expect("admit run 2");
        let run2_claim = state.claim(run2).await.expect("claim run 2");

        let authorizer = RunImageAuthorizer {
            artifacts: artifacts.clone(),
            run: run2,
            runtime: tokio::runtime::Handle::current(),
        };
        let uploaded_img = ImageOutput {
            detail: None,
            mime_type: "image/png".into(),
            reference: StorageRef::SessionFile {
                session_id: session.into(),
                relative_path: upload_id.clone(),
            },
        };
        let tampered_mime = ImageOutput {
            detail: None,
            mime_type: "image/jpeg".into(),
            reference: uploaded_img.reference.clone(),
        };
        let forged_img = ImageOutput {
            detail: None,
            mime_type: "image/png".into(),
            reference: StorageRef::SessionFile {
                session_id: session.into(),
                relative_path: "tool-projection-from-earlier-run".into(),
            },
        };
        let foreign_img = ImageOutput {
            detail: None,
            mime_type: "image/png".into(),
            reference: StorageRef::SessionFile {
                session_id: "other-session".into(),
                relative_path: upload_id,
            },
        };
        let pdf_as_img = ImageOutput {
            detail: None,
            mime_type: "application/pdf".into(),
            reference: StorageRef::SessionFile {
                session_id: session.into(),
                relative_path: pdf_upload_id,
            },
        };

        let verify_result = tokio::task::spawn_blocking(move || {
            let ok = authorizer.verify(&uploaded_img);
            let bad_mime = authorizer.verify(&tampered_mime);
            let bad_forged = authorizer.verify(&forged_img);
            let bad_foreign = authorizer.verify(&foreign_img);
            let bad_pdf = authorizer.verify(&pdf_as_img);
            (ok, bad_mime, bad_forged, bad_foreign, bad_pdf)
        })
        .await
        .expect("blocking verify");

        assert_eq!(verify_result.0, Ok(()));
        assert!(matches!(
            verify_result.1,
            Err(ImageAuthorizationError::Rejected(msg)) if msg.contains("MIME")
        ));
        assert!(matches!(
            verify_result.2,
            Err(ImageAuthorizationError::Rejected(msg)) if msg.contains("artifact evidence")
        ));
        assert!(matches!(
            verify_result.3,
            Err(ImageAuthorizationError::Rejected(msg)) if msg.contains("session copy")
        ));
        assert!(matches!(
            verify_result.4,
            Err(ImageAuthorizationError::Rejected(msg)) if msg.contains("supported image artifact")
        ));

        // Start a real cell on Run 2, attempt to publish a Completed event with a forged image
        // through real SQLite observe_artifacts, and verify it yields an isolated InvalidTransition.
        let task_id = maka_agent_facts::durable::ExternalTaskId::new();
        let effect_key = maka_agent_facts::external_effects::ExternalEffectKey {
            task: task_id,
            operation: Uuid::new_v4(),
        };
        let source_blob = ContentBlob::new(b"text('hi')".to_vec());
        let vm_blob = ContentBlob::json(&json!({ "pid": 1 })).expect("vm descriptor");
        let activation = Uuid::new_v4();
        let task_desc_blob = ContentBlob::json(&json!({
            "protocol": "maka.native-executor-task",
            "source": {
                "executor_id": "external",
                "package_id": "maka.agent.agent",
                "entry_id": "external",
                "activation": activation
            },
            "payload": {}
        }))
        .expect("task desc");
        let def_blob = ContentBlob::json(&json!({
            "name": "exec",
            "description": "run script",
            "inputSchema": { "type": "object" }
        }))
        .expect("tool def blob");
        let effect_desc_blob = ContentBlob::json(&json!({
            "schemaVersion": SCHEMA_VERSION,
            "protocol": "maka.external-host-effect",
            "execution": {
                "sessionId": session,
                "turnId": "turn-2",
                "runId": run2
            },
            "key": effect_key,
            "origin": {
                "kind": "external",
                "task": task_id,
                "operation": effect_key.operation,
                "package_id": "maka.agent.agent",
                "entry_id": "external",
                "activation": activation
            },
            "operationId": format!("external:{}:{}", task_id, effect_key.operation),
            "name": "exec",
            "input": { "code": "text('hi')" },
            "definitionRef": def_blob.reference(),
            "catalogDigest": placeholder_ref.digest,
            "resources": []
        }))
        .expect("effect desc");
        let cell_owner = CellOwner::External {
            run: run2,
            key: effect_key,
        };
        let cell_id = cell_owner.cell_id().expect("external cell id");
        let task_head = state
            .append(
                &run2_claim,
                run2_commit.head,
                vec![
                    Change::new(
                        Fact::ExternalTaskPrepared {
                            task: task_id,
                            descriptor: task_desc_blob.reference().clone(),
                            live_workspace: false,
                        },
                        UnixMillis(4),
                    ),
                    Change::new(Fact::ExternalTaskAdmitted { task: task_id }, UnixMillis(5)),
                ],
                vec![task_desc_blob],
            )
            .await
            .expect("admit external task")
            .head;
        let started_head = state
            .append(
                &run2_claim,
                task_head,
                vec![
                    Change::new(
                        Fact::ExternalEffect {
                            event:
                                maka_agent_facts::external_effects::ExternalEffectEvent::Prepared {
                                    key: effect_key,
                                    descriptor: effect_desc_blob.reference().clone(),
                                },
                        },
                        UnixMillis(6),
                    ),
                    Change::new(
                        Fact::ExternalEffect {
                            event:
                                maka_agent_facts::external_effects::ExternalEffectEvent::Admitted {
                                    key: effect_key,
                                    approval: None,
                                },
                        },
                        UnixMillis(7),
                    ),
                    Change {
                        id: cell_id.started_fact_id(),
                        at: UnixMillis(8),
                        fact: Fact::Cell {
                            event: CellEvent::Started {
                                cell: cell_id,
                                owner: cell_owner,
                                source: source_blob.reference().clone(),
                            },
                        },
                    },
                    Change::new(
                        Fact::Cell {
                            event: CellEvent::VmBound {
                                cell: cell_id,
                                binding: CellVmBinding {
                                    runtime: "maka.javascript.v8-host".into(),
                                    version: 1,
                                    descriptor: vm_blob.reference().clone(),
                                },
                            },
                        },
                        UnixMillis(9),
                    ),
                ],
                vec![def_blob, effect_desc_blob, source_blob, vm_blob],
            )
            .await
            .expect("start cell on run 2")
            .head;

        let bad_completed_obs = CellObservation::Completed {
            cell_id,
            content: vec![CellOutput::Image {
                image: ImageOutput {
                    detail: None,
                    mime_type: "image/png".into(),
                    reference: StorageRef::SessionFile {
                        session_id: session.into(),
                        relative_path: "tool-projection-missing".into(),
                    },
                },
            }],
            result: json!({ "ok": true }),
        };
        let bad_completed_blob = ContentBlob::json(&bad_completed_obs).expect("completed blob");
        let completed_change = Change::new(
            Fact::Cell {
                event: CellEvent::Completed {
                    cell: cell_id,
                    result: bad_completed_blob.reference().clone(),
                    publication: SessionPublication {
                        values: BTreeMap::new(),
                        loaded_tools: None,
                    },
                },
            },
            UnixMillis(6),
        );
        let original = OriginalPublication {
            changes: vec![completed_change.clone()],
            contents: vec![bad_completed_blob.clone()],
            artifacts: vec![],
            admission: false,
            local: None,
            settling: tokio::sync::Mutex::new(PublicationState::Pending {
                attempted: true,
                resubmitted: false,
            }),
        };

        let store_err = state
            .observe_artifacts(
                run2,
                vec![completed_change],
                vec![bad_completed_blob],
                vec![],
            )
            .await
            .expect_err("SQLite artifacts::cell::completed must reject missing artifact");
        assert!(
            rejected_completed_message(&original, &store_err)
                .is_some_and(|msg| msg.contains("lacks original Run/session artifact evidence")),
            "real top-level InvalidTransition must classify as deterministic rejection: {store_err}"
        );

        // Peer batch abort wrapped in StoreError::Shared must NOT be misclassified as Rejected.
        let shared_peer_abort = StoreError::Shared(Arc::new(store_err));
        assert_eq!(
            rejected_completed_message(&original, &shared_peer_abort),
            None,
            "StoreError::Shared from a peer statement abort must never discard a completed cell"
        );
        let rollback_failed = StoreError::RollbackFailed {
            cause: Arc::new(StoreError::InvalidTransition("bad image".into())),
            cleanup: rusqlite::Error::InvalidQuery,
        };
        assert_eq!(
            rejected_completed_message(&original, &rollback_failed),
            None
        );

        // Settle the rejected cell as Interrupted and terminate Run 2 -> blocks_followup stays false
        // and Run 3 admission succeeds cleanly.
        let interruption_blob = ContentBlob::json(&CellInterruption {
            cell: cell_id,
            diagnostic: "Cell image lacks original Run/session artifact evidence".into(),
            children: BTreeMap::new(),
            prior_output: Some(CellPriorOutput { content: vec![] }),
        })
        .expect("interruption blob");
        let returned_blob = ContentBlob::json(
            &maka_agent_facts::external_effects::StoredExternalReturn::from_output(
                &ToolOutput::Text("interrupted".into()),
                true,
                &maka_agent_facts::tool_output::DurableToolProjection::Text {
                    text: "interrupted".into(),
                },
                vec![],
                None,
            ),
        )
        .expect("external return blob");
        state
            .append(
                &run2_claim,
                started_head,
                vec![
                    Change::new(
                        Fact::Cell {
                            event: CellEvent::Interrupted {
                                cell: cell_id,
                                report: interruption_blob.reference().clone(),
                            },
                        },
                        UnixMillis(10),
                    ),
                    Change::new(
                        Fact::ExternalEffect {
                            event:
                                maka_agent_facts::external_effects::ExternalEffectEvent::CleanupObserved {
                                    key: effect_key,
                                    cleanup: OperationCleanup::Confirmed,
                                },
                        },
                        UnixMillis(10),
                    ),
                    Change::new(
                        Fact::ExternalEffect {
                            event:
                                maka_agent_facts::external_effects::ExternalEffectEvent::Returned {
                                    key: effect_key,
                                    output: returned_blob.reference().clone(),
                                    finish_turn: false,
                                },
                        },
                        UnixMillis(11),
                    ),
                    Change::new(
                        Fact::ExternalTaskClosed {
                            task: task_id,
                            outcome: Terminal::Failed,
                            diagnostic: Some("cell interrupted".into()),
                            final_message: None,
                        },
                        UnixMillis(12),
                    ),
                    Change::new(
                        Fact::ExternalTaskCleanupObserved {
                            task: task_id,
                            cleanup: OperationCleanup::Confirmed,
                        },
                        UnixMillis(13),
                    ),
                    Change::new(
                        Fact::RunTerminated {
                            terminal: Terminal::Failed,
                            diagnostic: Some("cell interrupted".into()),
                        },
                        UnixMillis(14),
                    ),
                ],
                vec![interruption_blob, returned_blob],
            )
            .await
            .expect("settle cell as interrupted and complete run 2");

        let run2_view = state.frontier(run2).await.expect("read run 2 frontier");
        assert!(
            !run2_view.blocks_followup(),
            "settled Interrupted cell must never lock subsequent turns"
        );

        let run3_spec = test_run_spec(session, &owner, "turn-3", &placeholder_ref, &input_ref);
        let run3_admission =
            Admission::new(run3_spec, UnixMillis(9), vec![placeholder, input_blob]);
        state
            .admit(run3_admission)
            .await
            .expect("follow-up Run 3 admission must succeed");
    }

    #[tokio::test]
    async fn cell_workers_join_isolates_shared_driver_workers_and_never_blocks_on_stuck_child() {
        let driver_workers = TaskTracker::new();
        let (_driver_release_tx, driver_release_rx) = oneshot::channel::<()>();
        driver_workers.spawn(async move {
            let _ = driver_release_rx.await;
        });

        let cell_workers = CellWorkers::default();
        let (vm_release_tx, vm_release_rx) = oneshot::channel::<()>();
        cell_workers.vm.spawn(async move {
            let _ = vm_release_rx.await;
        });
        let (child_release_tx, child_release_rx) = oneshot::channel::<()>();
        let in_flight = cell_workers.enter_child_invocation();
        cell_workers.child.spawn(async move {
            let _in_flight = in_flight;
            let _ = child_release_rx.await;
        });

        // Releasing vm_workers lets join_original_workers return immediately without blocking
        // on either the stuck child worker or an unrelated shared driver TaskTracker.
        let _ = vm_release_tx.send(());
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            cell_workers.join_original_workers(true),
        )
        .await
        .expect("join_original_workers must not block on stuck child or shared driver workers");
        assert!(cell_workers.has_original_workers());
        assert!(!driver_workers.is_empty());

        // Once the child releases, join_original_workers drains child_workers too.
        let _ = child_release_tx.send(());
        tokio::time::timeout(std::time::Duration::from_secs(2), cell_workers.child.wait())
            .await
            .expect("released child worker must exit");
        cell_workers.join_original_workers(true).await;
        assert!(!cell_workers.has_original_workers());
    }

    #[tokio::test]
    async fn cell_workers_cleanup_signals_rearm_after_drop_or_completion_without_duplication() {
        let cell_workers = CellWorkers::default();
        let (vm_tx1, vm_rx1) = oneshot::channel::<()>();
        let (child_tx1, child_rx1) = oneshot::channel::<()>();
        cell_workers.vm.spawn(async move {
            let _ = vm_rx1.await;
        });
        cell_workers.child.spawn(async move {
            let _ = child_rx1.await;
        });

        let first = cell_workers.original_cleanup_signals();
        assert_eq!(first.len(), 2, "must arm one signal per non-empty pool");
        assert!(
            cell_workers.original_cleanup_signals().is_empty(),
            "must not duplicate signals while armed"
        );

        // Dropping armed signals resets their guards so subsequent polls can re-arm.
        drop(first);
        let mut second = cell_workers.original_cleanup_signals();
        assert_eq!(second.len(), 2, "dropped signals must re-arm");
        let _ = vm_tx1.send(());
        let _ = child_tx1.send(());
        for sig in second.drain(..) {
            tokio::time::timeout(std::time::Duration::from_secs(2), sig)
                .await
                .expect("signal must resolve after workers drain");
        }

        // Late-spawned worker after previous signal completed must still arm a fresh signal.
        let late_workers = TaskTracker::new();
        let (late_tx, late_rx) = oneshot::channel::<()>();
        late_workers.spawn(async move {
            let _ = late_rx.await;
        });
        let cell_workers = CellWorkers {
            vm: late_workers,
            ..cell_workers
        };
        let mut late = cell_workers.original_cleanup_signals();
        assert_eq!(
            late.len(),
            1,
            "completed signal must re-arm for late worker"
        );
        let _ = late_tx.send(());
        tokio::time::timeout(std::time::Duration::from_secs(2), late.remove(0))
            .await
            .expect("late signal must resolve");
    }
}
