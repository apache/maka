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

//! Actual external Host effects: original capability, one admission, immutable evidence.
use super::{Owner, RunAccess, now};
use crate::executor::external::{HostEffects, HostToolReturn, TURN_ENDED};
use futures_util::{FutureExt, future::BoxFuture};
use maka_agent_engine::{RunError, cleanup::Evidence};
use maka_agent_facts::{
    durable::*,
    external_effects::{
        ExternalEffectDescriptor, ExternalEffectEvent, ExternalEffectKey, ExternalReturn,
        StoredExternalEffectDescriptor, StoredToolDefinition,
    },
    tool_call::{ToolOrigin, ToolSettlement},
    tool_output::{DurableToolProjection, ReturnedToolResult, ToolOutput, ToolSuccess},
    tools::{ToolCallContext, ToolDefinition, ToolError},
};
use maka_agent_state::{Change, ContentBlob, DriverClaim, Head, fold::RunView};
use maka_capabilities::call::Identity;
use maka_event_log::StoreError;
use maka_plugin_core::operation::{
    OperationCleanup, OperationOutcome, OperationReply, Receipt, RecoveryRef,
};
use maka_tools::ToolCatalog;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    panic::AssertUnwindSafe,
    sync::{Arc, Mutex},
    time::SystemTime,
};
use tokio::sync::oneshot;
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use uuid::Uuid;

const PROTOCOL: &str = "maka.external-host-effect";

type EffectReply = oneshot::Sender<Result<HostToolReturn, ToolError>>;

enum AppendError {
    RejectedBeforeCommit(ToolError),
    Uncertain(ToolError),
}

impl AppendError {
    fn into_tool_error(self) -> ToolError {
        match self {
            Self::RejectedBeforeCommit(error) | Self::Uncertain(error) => error,
        }
    }
}

#[derive(Clone)]
pub(super) struct NativeExternalEffects {
    owner: Arc<Owner>,
    state: maka_agent_state::Store,
    access: Arc<RunAccess>,
    claim: DriverClaim,
    cleanup: Evidence,
    workers: TaskTracker,
    pub(super) cells: Option<Arc<super::driver_cells::RunCells>>,
    observation: Arc<Mutex<Option<EffectReply>>>,
    retained: Arc<Mutex<Vec<Arc<RetainedBatch>>>>,
    calls: Arc<Mutex<Vec<Arc<tokio::sync::Mutex<OwnedCall>>>>>,
    active: Option<Arc<tokio::sync::Mutex<OwnedCall>>>,
    finish: CancellationToken,
    finish_claim: Arc<tokio::sync::Mutex<()>>,
    finishes_turn: bool,
}

struct RetainedBatch {
    changes: Vec<Change>,
    contents: Vec<ContentBlob>,
    artifacts: Vec<maka_agent_facts::event::ProjectionArtifactWrite>,
    admission: bool,
    acknowledged: std::sync::atomic::AtomicBool,
}
struct OwnedReader {
    request: Arc<maka_host_runtime::application::NativeRequest>,
    signal_armed: bool,
}
struct OwnedCall {
    key: ExternalEffectKey,
    custody: Option<Box<dyn Send>>,
    execution_owned: bool,
    observing_prior: bool,
    worker_done: bool,
    physical: bool,
    retained: Arc<Mutex<Vec<Arc<RetainedBatch>>>>,
    readers: Vec<OwnedReader>,
    host: Option<RecoveryRef>,
    observation: Option<OperationReply>,
}

impl OwnedCall {
    fn has_settlement(&self) -> bool {
        !self.execution_owned
            || self
                .retained
                .lock()
                .expect("external T2 material")
                .iter()
                .any(|batch| {
                    batch.changes.iter().any(|change| {
                        matches!(
                            &change.fact,
                            Fact::ExternalEffect {
                                event: ExternalEffectEvent::Observed { .. }
                                    | ExternalEffectEvent::Returned { .. }
                                    | ExternalEffectEvent::Rejected { .. }
                            }
                        )
                    })
                })
    }
}

impl NativeExternalEffects {
    pub(super) fn new(
        owner: Arc<Owner>,
        access: Arc<RunAccess>,
        claim: DriverClaim,
        cleanup: Evidence,
        workers: TaskTracker,
        cells: Option<Arc<super::driver_cells::RunCells>>,
    ) -> Result<Self, RunError> {
        let writer = owner
            .store
            .data_writer_for_work(access.custody().as_ref(), &access.execution().session_id)?;
        let state = owner.durable.with_data_writer(writer)?;
        Ok(Self {
            owner,
            state,
            access,
            claim,
            cleanup,
            workers,
            cells,
            observation: Arc::new(Mutex::new(None)),
            retained: Arc::new(Mutex::new(Vec::new())),
            calls: Arc::default(),
            active: None,
            finish: CancellationToken::new(),
            finish_claim: Arc::default(),
            finishes_turn: false,
        })
    }

    pub(super) fn has_retained(&self) -> bool {
        !self
            .calls
            .lock()
            .expect("original external sources")
            .is_empty()
    }
    pub(super) fn has_pending_publication(&self) -> bool {
        let calls = self
            .calls
            .lock()
            .expect("original external sources")
            .clone();
        calls.iter().any(|call| match call.try_lock() {
            Ok(source) => source
                .retained
                .lock()
                .expect("external T2 material")
                .iter()
                .any(|batch| !batch.acknowledged.load(std::sync::atomic::Ordering::SeqCst)),
            Err(_) => true,
        })
    }

    pub(super) fn belongs_to(&self, access: &Arc<RunAccess>) -> bool {
        Arc::ptr_eq(&self.access, access)
    }

    fn key(&self, context: &ToolCallContext) -> Result<ExternalEffectKey, ToolError> {
        if context.execution != *self.access.execution()
            || self.claim.run() != context.execution.run_id
            || context
                .custody
                .as_ref()
                .is_none_or(|custody| !Arc::ptr_eq(custody, self.access.custody()))
        {
            return Err(ToolError::Failed(
                "External Host call lacks original work custody".into(),
            ));
        }
        let ToolOrigin::External {
            task, operation, ..
        } = &context.call.origin
        else {
            return Err(ToolError::Failed(
                "External Host call lacks a typed task obligation".into(),
            ));
        };
        if context.operation_id != format!("external:{task}:{operation}")
            || context.call.tool_call_id != context.operation_id
        {
            return Err(ToolError::Failed(
                "External Host operation identity differs".into(),
            ));
        }
        Ok(ExternalEffectKey {
            task: *task,
            operation: *operation,
        })
    }

    async fn current(
        &self,
        context: &ToolCallContext,
        key: ExternalEffectKey,
        name: &str,
        cancellation: &CancellationToken,
    ) -> Result<RunView, ToolError> {
        if self.cells.is_some() && matches!(name, "exec" | "wait") {
            self.access.check_context(context).await?;
        } else {
            self.access.check_tool(context, name).await?;
        }
        let view = self.access.fresh().await.map_err(ToolError::Failed)?;
        let task = view
            .external
            .as_ref()
            .ok_or_else(|| ToolError::Failed("External task is missing".into()))?;
        if view.finish_requested() {
            return Err(ToolError::Failed(TURN_ENDED.into()));
        }
        if task.task != key.task
            || !task.admitted
            || task.closed.is_some()
            || view.stopped
            || view.terminal.is_some()
            || cancellation.is_cancelled()
        {
            return Err(ToolError::Failed(
                "External task no longer admits Host work".into(),
            ));
        }
        Ok(view)
    }

    async fn invoke_original(
        &self,
        catalog: ToolCatalog,
        context: ToolCallContext,
        definition: ToolDefinition,
        input: Value,
        cancellation: CancellationToken,
    ) -> Result<HostToolReturn, ToolError> {
        let name = definition.name.clone();
        let key = self.key(&context)?;
        let view = self.access.fresh().await.map_err(ToolError::Failed)?;
        let task = view
            .external
            .as_ref()
            .ok_or_else(|| ToolError::Failed("External task is missing".into()))?;
        if task.task != key.task || !task.admitted {
            return Err(ToolError::Failed(
                "External Host call has no admitted parent task".into(),
            ));
        }
        if let Some(effect) = self
            .state
            .external_effect(view.run, key)
            .await
            .map_err(persistence)?
        {
            if let Some(active) = &self.active {
                active.lock().await.observing_prior = true;
            }
            let descriptor = self
                .load_descriptor(self.claim.run(), effect.descriptor.clone())
                .await?;
            if descriptor.schema_version != SCHEMA_VERSION || descriptor.protocol != PROTOCOL {
                self.block(key).await?;
                return Err(ToolError::OutcomeUnknown(
                    "Original external Host effect protocol is unsupported".into(),
                ));
            }
            if descriptor.key != key
                || descriptor.execution != context.execution
                || descriptor.origin != context.call.origin
                || descriptor.operation_id != context.operation_id
                || descriptor.name != name
                || descriptor.input != input
            {
                return Err(ToolError::Failed(
                    "External operation differs from its original descriptor".into(),
                ));
            }
            if let Some(rejected) = &effect.rejected {
                return Err(ToolError::Failed(rejected.diagnostic.clone()));
            }
            if let Some(output) = &effect.returned {
                return self.read_return(key, output.clone()).await;
            }
            if effect.admitted {
                if self.reconcile_owned_original(key).await? {
                    let original = self
                        .state
                        .external_effect(view.run, key)
                        .await
                        .map_err(persistence)?
                        .ok_or_else(|| {
                            ToolError::Persistence("Original external effect disappeared".into())
                        })?;
                    if let Some(output) = original.returned {
                        return self.read_return(key, output).await;
                    }
                    return Err(ToolError::OutcomeUnknown(
                        "The original Host effect still owns its return publication".into(),
                    ));
                }
                return self
                    .recover(key, &descriptor, effect.reference.clone())
                    .await;
            }
            // A lost prepared owner is not restored from a current handler with the same name.
            self.block(key).await?;
            return Err(ToolError::OutcomeUnknown(
                "Original prepared Host effect is unavailable".into(),
            ));
        }
        // The outbox write precedes the durable finish fence. Only one finish
        // tool may cross that gap, including when its MCP client disconnects.
        let _finish_claim = if self.finishes_turn {
            Some(
                self.finish_claim
                    .try_lock()
                    .map_err(|_| ToolError::Failed(TURN_ENDED.into()))?,
            )
        } else {
            None
        };
        let progress_hint = self
            .access
            .worker_progress()
            .map(|_| super::worker_progress::tool(&name, &input));
        self.prepare_descriptor(
            &context,
            key,
            &catalog,
            definition,
            input.clone(),
            &cancellation,
        )
        .await?;
        let prepared = if let Some(cells) = &self.cells
            && matches!(name.as_str(), "exec" | "wait")
        {
            cells
                .prepare_external(
                    context.clone(),
                    &name,
                    &input,
                    catalog,
                    cancellation.clone(),
                )
                .await
        } else {
            match catalog.semantics(&name) {
                Ok(semantics) => super::driver::PreparedTool::prepare(
                    &self.owner,
                    &self.access,
                    &catalog,
                    name.clone(),
                    input,
                    context.clone(),
                    cancellation.clone(),
                    semantics,
                )
                .await
                .map(|prepared| prepared.effect),
                Err(rejection) => Err(rejection),
            }
        };
        let effect = match prepared {
            Ok(effect) => effect,
            Err(rejection) => {
                let diagnostic = rejection.to_string();
                self.observe(
                    vec![change(ExternalEffectEvent::Rejected {
                        key,
                        rejection_kind: rejection.kind(),
                        diagnostic: diagnostic.clone(),
                    })],
                    vec![],
                )
                .await?;
                return Err(ToolError::Failed(diagnostic));
            }
        };
        if let Err(error) = self.current(&context, key, &name, &cancellation).await {
            self.reject_before_admission(key, &cancellation, &error)
                .await;
            return Err(error);
        }
        // The prepared effect names its exact established interaction. The T1
        // transaction consumes that grant against the original descriptor.
        let approval = effect.approval_id();
        let display = effect.display(self.access.spec().language.tag());
        let display = change(ExternalEffectEvent::DisplayRecorded { key, display });
        let admitted = change(ExternalEffectEvent::Admitted { key, approval });
        let revision = match self
            .append(
                &context,
                key,
                &name,
                &cancellation,
                vec![display, admitted],
                vec![],
            )
            .await
        {
            Ok(revision) => revision,
            Err(AppendError::RejectedBeforeCommit(error)) => {
                self.reject_before_admission(key, &cancellation, &error)
                    .await;
                return Err(error);
            }
            Err(AppendError::Uncertain(error)) => return Err(error),
        };
        if cancellation.is_cancelled() {
            return self
                .settle(
                    key,
                    Err(ToolError::Failed(
                        "External Host call cancelled before execution".into(),
                    )),
                    ToolSettlement::Rejected,
                )
                .await;
        }
        let running = match effect.begin(revision, cancellation.clone()) {
            Ok(running) => running,
            Err(error) => {
                return self.settle(key, Err(error), ToolSettlement::Rejected).await;
            }
        };
        if let Err(error) = self.current(&context, key, &name, &cancellation).await {
            return self
                .settle_owned(key, Err(error), ToolSettlement::Rejected, running)
                .await;
        }
        let _progress = self
            .access
            .worker_progress()
            .zip(progress_hint)
            .map(|(run, hint)| run.track(context.operation_id.clone(), hint));
        let (custody, execution) = running.execute();
        let result = AssertUnwindSafe(execution)
            .catch_unwind()
            .await
            .unwrap_or_else(|_| {
                Err(ToolError::OutcomeUnknown(
                    "External Host worker panicked".into(),
                ))
            });
        self.settle_owned(key, result, ToolSettlement::Failed, custody)
            .await
    }

    async fn settle_owned<G: Send + 'static>(
        &self,
        key: ExternalEffectKey,
        result: Result<ToolSuccess, ToolError>,
        failure: ToolSettlement,
        custody: G,
    ) -> Result<HostToolReturn, ToolError> {
        let active = self
            .active
            .as_ref()
            .expect("original invocation owns its source");
        {
            let mut source = active.lock().await;
            source.execution_owned = true;
            source.physical = match &result {
                Err(ToolError::OperationUnknown { observation, .. }) => {
                    ended_unknown_reply(observation)
                }
                Err(
                    ToolError::OutcomeUnknown(_)
                    | ToolError::CleanupUnconfirmed(_)
                    | ToolError::OperationCleanupUnconfirmed { .. }
                    | ToolError::Persistence(_),
                ) => false,
                _ => true,
            };
            source.custody = Some(Box::new(custody));
        }
        // No shared-tracker task waits for its own Root settlement. The same
        // actual source and immutable T2 material stay in this Root-owned actor.
        self.settle(key, result, failure).await
    }

    async fn finish_request(
        &self,
        request: maka_host_runtime::application::NativeRequest,
    ) -> Result<(), ToolError> {
        if let Err(error) = request.finish().await {
            if let Some(active) = &self.active {
                active.lock().await.readers.push(OwnedReader {
                    request: Arc::new(request),
                    signal_armed: false,
                });
            }
            return Err(ToolError::CleanupUnconfirmed(error));
        }
        Ok(())
    }

    async fn original_cleanup(
        &self,
        key: ExternalEffectKey,
        reference: Option<RecoveryRef>,
    ) -> Result<bool, ToolError> {
        let Some((reference, request)) =
            self.recovery_request(key, None, reference.as_ref()).await?
        else {
            return Ok(false);
        };
        if let Some(active) = &self.active {
            active.lock().await.host = Some(reference.clone());
        }
        let reply = match request.recover(reference.clone()) {
            Ok(original) => original
                .await
                .map(|observation| {
                    observation.map(|observation| OperationReply {
                        reference,
                        receipt: Receipt::Recorded {
                            outcome: observation.outcome,
                            cleanup: observation.cleanup,
                        },
                    })
                })
                .map_err(ToolError::OutcomeUnknown),
            Err(error) => Err(ToolError::OutcomeUnknown(error)),
        };
        self.finish_request(request).await?;
        let Some(reply) = reply? else {
            return Ok(false);
        };
        let confirmed = matches!(
            &reply.receipt,
            Receipt::Recorded {
                cleanup: OperationCleanup::Confirmed,
                ..
            }
        );
        self.observe_reply(key, &reply).await?;
        if confirmed && let Some(active) = &self.active {
            active.lock().await.physical = true;
        }
        Ok(confirmed)
    }

    pub(super) async fn original_cleanup_signals(&self) -> Vec<BoxFuture<'static, ()>> {
        let calls = self
            .calls
            .lock()
            .expect("original external sources")
            .clone();
        let mut signals: Vec<BoxFuture<'static, ()>> = Vec::new();
        for call in calls {
            let Ok(mut call) = call.try_lock() else {
                continue;
            };
            for reader in call
                .readers
                .iter_mut()
                .filter(|reader| !reader.signal_armed)
            {
                let resources = reader.request.scope().resources.clone();
                reader.signal_armed = true;
                signals.push(Box::pin(async move {
                    let _historical_result = resources.settle().await;
                }));
            }
        }
        signals
    }

    pub(super) async fn original_cleanup_confirmed(&self) -> Result<bool, RunError> {
        let calls = self
            .calls
            .lock()
            .expect("original external sources")
            .clone();
        let mut first_error = None;
        let mut confirmed = true;
        for call in calls {
            match self.settle_call(&call).await {
                Ok(true) => self
                    .calls
                    .lock()
                    .expect("original external sources")
                    .retain(|owned| !Arc::ptr_eq(owned, &call)),
                Ok(false) => confirmed = false,
                Err(error) => {
                    first_error.get_or_insert(RunError::Tool(error));
                    confirmed = false;
                }
            }
        }
        if let Some(error) = first_error {
            return Err(error);
        }
        Ok(confirmed
            && self
                .calls
                .lock()
                .expect("original external sources")
                .is_empty())
    }

    async fn settle_call(
        &self,
        call: &Arc<tokio::sync::Mutex<OwnedCall>>,
    ) -> Result<bool, ToolError> {
        let (key, mut physical, retained, readers, host) = {
            let source = call.lock().await;
            if !source.worker_done {
                return Ok(false);
            }
            (
                source.key,
                source.physical,
                source.retained.clone(),
                source
                    .readers
                    .iter()
                    .map(|reader| reader.request.clone())
                    .collect::<Vec<_>>(),
                source.host.clone(),
            )
        };
        for reader in readers {
            if reader.scope().resources.has_pending() {
                return Ok(false);
            }
            reader
                .finish()
                .await
                .map_err(ToolError::CleanupUnconfirmed)?;
            call.lock()
                .await
                .readers
                .retain(|owned| !Arc::ptr_eq(&owned.request, &reader));
        }
        let mut actor = self.clone();
        actor.active = Some(call.clone());
        actor.retained = retained.clone();
        let batches = retained.lock().expect("external T2 material").clone();
        for batch in batches {
            actor.settle_batch(&batch).await?;
        }
        // A physical ACK does not prove that the settlement batch was captured.
        let has_settlement = call.lock().await.has_settlement();
        if !physical || !has_settlement {
            physical = actor.original_cleanup(key, host).await? || physical;
        }
        let batches = retained.lock().expect("external T2 material").clone();
        for batch in batches {
            actor.settle_batch(&batch).await?;
        }
        let custody = {
            let mut source = call.lock().await;
            if !physical || !source.readers.is_empty() || !source.has_settlement() {
                return Ok(false);
            }
            source.custody.take()
        };
        drop(custody);
        Ok(true)
    }

    async fn settle_batch(&self, batch: &RetainedBatch) -> Result<(), ToolError> {
        use std::sync::atomic::Ordering;
        if batch.acknowledged.load(Ordering::SeqCst) {
            return Ok(());
        }
        let mut resubmitted = false;
        let mut cause: Option<Arc<StoreError>> = None;
        loop {
            let publication = match self
                .state
                .publication(
                    self.claim.run(),
                    batch.changes.iter().map(|change| change.id).collect(),
                    None,
                )
                .await
            {
                Ok(publication) => publication,
                Err(error) => {
                    return Err(persistence(match &cause {
                        Some(cause) => StoreError::Shared(cause.clone()),
                        None => error,
                    }));
                }
            };
            if !publication.facts.is_empty() {
                if publication.facts.len() != batch.changes.len()
                    || !publication
                        .facts
                        .iter()
                        .zip(&batch.changes)
                        .all(|(fact, change)| {
                            fact.id == change.id
                                && fact.run == self.claim.run()
                                && fact.schema_version == SCHEMA_VERSION
                                && fact.at == change.at
                                && fact.fact == change.fact
                        })
                {
                    return Err(persistence(StoreError::EventConflict));
                }
                batch.acknowledged.store(true, Ordering::SeqCst);
                return Ok(());
            }
            // The original invocation has ended. Absent preparation/admission
            // cannot be revived as a fresh grant by its cleanup observer.
            if batch.admission {
                batch.acknowledged.store(true, Ordering::SeqCst);
                return Ok(());
            }
            if resubmitted {
                return Err(persistence(match &cause {
                    Some(cause) => StoreError::Shared(cause.clone()),
                    None => StoreError::OperationUnknown,
                }));
            }
            resubmitted = true;
            match self
                .state
                .observe_artifacts(
                    self.claim.run(),
                    batch.changes.clone(),
                    batch.contents.clone(),
                    batch.artifacts.clone(),
                )
                .await
            {
                Ok(_) => {
                    batch.acknowledged.store(true, Ordering::SeqCst);
                    return Ok(());
                }
                Err(error)
                    if matches!(
                        error.underlying(),
                        StoreError::CommitUnknown(_) | StoreError::OperationUnknown
                    ) =>
                {
                    cause = Some(Arc::new(error));
                }
                Err(error) => return Err(persistence(error)),
            }
        }
    }

    fn retain(
        &self,
        changes: &[Change],
        contents: &[ContentBlob],
        artifacts: &[maka_agent_facts::event::ProjectionArtifactWrite],
    ) -> Arc<RetainedBatch> {
        self.retain_batch(changes, contents, artifacts, false)
    }
    fn retain_batch(
        &self,
        changes: &[Change],
        contents: &[ContentBlob],
        artifacts: &[maka_agent_facts::event::ProjectionArtifactWrite],
        admission: bool,
    ) -> Arc<RetainedBatch> {
        let batch = Arc::new(RetainedBatch {
            changes: changes.to_vec(),
            contents: contents.to_vec(),
            artifacts: artifacts.to_vec(),
            admission,
            acknowledged: std::sync::atomic::AtomicBool::new(false),
        });
        self.retained
            .lock()
            .expect("external T2 material")
            .push(batch.clone());
        batch
    }

    async fn reconcile_owned_original(&self, key: ExternalEffectKey) -> Result<bool, ToolError> {
        let calls = self
            .calls
            .lock()
            .expect("original external sources")
            .clone();
        let mut owned = false;
        for call in calls {
            if self
                .active
                .as_ref()
                .is_some_and(|active| Arc::ptr_eq(active, &call))
            {
                continue;
            }
            let batches = {
                let source = call.lock().await;
                if source.key != key || source.observing_prior {
                    continue;
                }
                owned = true;

                source
                    .retained
                    .lock()
                    .expect("external T2 material")
                    .clone()
            };
            for batch in batches {
                self.settle_batch(&batch).await?;
            }
        }
        Ok(owned)
    }

    pub(super) async fn prepare_descriptor(
        &self,
        context: &ToolCallContext,
        key: ExternalEffectKey,
        catalog: &ToolCatalog,
        definition: ToolDefinition,
        input: Value,
        cancellation: &CancellationToken,
    ) -> Result<ContentRef, ToolError> {
        let name = definition.name.clone();
        let descriptor = ExternalEffectDescriptor {
            schema_version: SCHEMA_VERSION,
            protocol: PROTOCOL.into(),
            execution: context.execution.clone(),
            origin: context.call.origin.clone(),
            key,
            operation_id: context.operation_id.clone(),
            name: name.clone(),
            input,
            definition,
            catalog_digest: catalog.digest(),
            // Tool calls have no attached Host resource slots.
            resources: vec![],
        };
        let definition_blob = ContentBlob::json(&descriptor.definition).map_err(persistence)?;
        let stored = StoredExternalEffectDescriptor::with_definition_ref(
            &descriptor,
            definition_blob.reference().clone(),
        );
        let blob = ContentBlob::json(&stored).map_err(persistence)?;
        let reference = blob.reference().clone();
        let prepared = change(ExternalEffectEvent::Prepared {
            key,
            descriptor: reference.clone(),
        });
        self.append(
            context,
            key,
            &name,
            cancellation,
            vec![prepared],
            vec![blob, definition_blob],
        )
        .await
        .map_err(AppendError::into_tool_error)?;
        Ok(reference)
    }

    async fn load_descriptor(
        &self,
        run: RunId,
        reference: ContentRef,
    ) -> Result<ExternalEffectDescriptor, ToolError> {
        let bytes = self
            .state
            .content(run, reference)
            .await
            .map_err(persistence)?;
        let stored: StoredExternalEffectDescriptor =
            serde_json::from_slice(&bytes).map_err(persistence)?;
        let definition = match stored.definition {
            StoredToolDefinition::Inline(definition) => *definition,
            StoredToolDefinition::Ref(definition_ref) => {
                let definition_bytes = self
                    .state
                    .content(run, definition_ref)
                    .await
                    .map_err(persistence)?;
                serde_json::from_slice(&definition_bytes).map_err(persistence)?
            }
        };
        Ok(ExternalEffectDescriptor {
            schema_version: stored.schema_version,
            protocol: stored.protocol,
            execution: stored.execution,
            key: stored.key,
            origin: stored.origin,
            operation_id: stored.operation_id,
            name: stored.name,
            input: stored.input,
            definition,
            catalog_digest: stored.catalog_digest,
            resources: stored.resources,
        })
    }

    pub(super) async fn read_return(
        &self,
        key: ExternalEffectKey,
        reference: ContentRef,
    ) -> Result<HostToolReturn, ToolError> {
        let run = self.claim.run();
        let id = returned_fact_id(run, key);
        let original = self
            .state
            .fact_barrier(run, id)
            .await
            .map_err(persistence)?
            .ok_or_else(|| {
                ToolError::Persistence(
                    "Original canonical external return source is unavailable".into(),
                )
            })?;
        if original.run != run
            || original.id != id
            || original.schema_version != SCHEMA_VERSION
            || !matches!(&original.fact, Fact::ExternalEffect {
                event: ExternalEffectEvent::Returned { key: original_key, output, .. }
            } if *original_key == key && *output == reference)
        {
            return Err(persistence(StoreError::EventConflict));
        }
        let returned = self
            .state
            .read_external_return(run, reference)
            .await
            .map_err(persistence)?;
        Ok(render_return(id, returned))
    }

    async fn reject_before_admission(
        &self,
        key: ExternalEffectKey,
        cancellation: &CancellationToken,
        error: &ToolError,
    ) {
        let rejection_kind = if cancellation.is_cancelled() {
            maka_agent_facts::tool_call::RejectionKind::Cancelled
        } else {
            maka_agent_facts::tool_call::RejectionKind::PreparationFailed
        };
        // Best-effort cleanup: never retain in OwnedCall so deterministic
        // failures cannot mask the original admission error or stall cleanup.
        if let Err(observe_error) = self
            .state
            .observe(
                self.claim.run(),
                vec![change(ExternalEffectEvent::Rejected {
                    key,
                    rejection_kind,
                    diagnostic: error.to_string(),
                })],
                vec![],
            )
            .await
        {
            tracing::warn!(
                run = %self.claim.run(),
                task = %key.task,
                operation = %key.operation,
                error = %observe_error,
                "Best-effort pre-admission external effect rejection failed"
            );
        }
    }

    async fn append(
        &self,
        context: &ToolCallContext,
        key: ExternalEffectKey,
        name: &str,
        cancellation: &CancellationToken,
        changes: Vec<Change>,
        contents: Vec<ContentBlob>,
    ) -> Result<u64, AppendError> {
        let batch = self.retain_batch(&changes, &contents, &[], true);
        let drop_uncommitted = || {
            self.retained
                .lock()
                .expect("external T2 material")
                .retain(|retained| !Arc::ptr_eq(retained, &batch));
        };
        loop {
            let view = match self.current(context, key, name, cancellation).await {
                Ok(view) => view,
                Err(error) => {
                    drop_uncommitted();
                    return Err(AppendError::RejectedBeforeCommit(error));
                }
            };
            match self
                .state
                .append(
                    &self.claim,
                    Head::from(&view),
                    changes.clone(),
                    contents.clone(),
                )
                .await
            {
                Ok(commit) => {
                    batch
                        .acknowledged
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                    return Ok(commit
                        .facts
                        .last()
                        .expect("nonempty external effect transaction")
                        .revision);
                }
                Err(error) if matches!(error.underlying(), StoreError::RevisionConflict { .. }) => {
                    continue;
                }
                Err(error)
                    if !matches!(
                        error.underlying(),
                        StoreError::CommitUnknown(_) | StoreError::OperationUnknown
                    ) =>
                {
                    drop_uncommitted();
                    return Err(AppendError::RejectedBeforeCommit(persistence(error)));
                }
                Err(error) => {
                    return match self.reconcile(&changes, error).await {
                        Ok(revision) => {
                            batch
                                .acknowledged
                                .store(true, std::sync::atomic::Ordering::SeqCst);
                            Ok(revision)
                        }
                        Err(error) => Err(AppendError::Uncertain(error)),
                    };
                }
            }
        }
    }

    async fn reconcile(&self, changes: &[Change], error: StoreError) -> Result<u64, ToolError> {
        if !matches!(
            error.underlying(),
            StoreError::CommitUnknown(_) | StoreError::OperationUnknown
        ) {
            return Err(persistence(error));
        }
        let publication = self
            .state
            .publication(
                self.claim.run(),
                changes.iter().map(|change| change.id).collect(),
                None,
            )
            .await
            .map_err(persistence)?;
        if publication.facts.is_empty() {
            return Err(ToolError::OutcomeUnknown(error.to_string()));
        }
        if publication.facts.len() != changes.len()
            || !publication.facts.iter().zip(changes).all(|(fact, change)| {
                fact.id == change.id
                    && fact.run == self.claim.run()
                    && fact.schema_version == SCHEMA_VERSION
                    && fact.at == change.at
                    && fact.fact == change.fact
            })
        {
            return Err(persistence(StoreError::EventConflict));
        }
        Ok(publication
            .facts
            .last()
            .expect("nonempty original batch")
            .revision)
    }

    fn deliver(&self, result: Result<HostToolReturn, ToolError>) {
        if let Some(reply) = self
            .observation
            .lock()
            .expect("external effect observation")
            .take()
        {
            let _ = reply.send(result);
        }
    }

    async fn observe(
        &self,
        changes: Vec<Change>,
        contents: Vec<ContentBlob>,
    ) -> Result<(), ToolError> {
        let batch = self.retain(&changes, &contents, &[]);
        let result = match self
            .state
            .observe(self.claim.run(), changes.clone(), contents.clone())
            .await
        {
            Ok(_) => Ok(()),
            Err(error) => self.reconcile(&changes, error).await.map(|_| ()),
        };
        if result.is_ok() {
            batch
                .acknowledged
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        result
    }

    async fn block(&self, key: ExternalEffectKey) -> Result<(), ToolError> {
        // A late producer may publish evidence, but cannot make policy for a new driver.
        let event = Change::new(
            Fact::Blocked {
                blocker: BlockerId::new(),
                reason: BlockerKind::ExternalEffectUnknown {
                    task: key.task,
                    operation: key.operation,
                },
            },
            at(),
        );
        let batch = self.retain_batch(std::slice::from_ref(&event), &[], &[], true);
        loop {
            let view = match self.access.fresh().await {
                Ok(view) => view,
                Err(_) => return Ok(()),
            };
            if view.stopped
                || view.terminal.is_some()
                || view.blockers.values().any(|blocker| {
                    blocker.reason
                        == BlockerKind::ExternalEffectUnknown {
                            task: key.task,
                            operation: key.operation,
                        }
                        && blocker.decision.is_none()
                        && blocker.resolved_by.is_none()
                })
            {
                return Ok(());
            }
            match self
                .state
                .append(&self.claim, Head::from(&view), vec![event.clone()], vec![])
                .await
            {
                Ok(_) => {
                    batch
                        .acknowledged
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                    return Ok(());
                }
                Err(error) if matches!(error.underlying(), StoreError::RevisionConflict { .. }) => {
                    continue;
                }
                Err(error) => return self.reconcile(&[event], error).await.map(|_| ()),
            }
        }
    }

    async fn recovery_request(
        &self,
        key: ExternalEffectKey,
        expected_descriptor: Option<&ExternalEffectDescriptor>,
        expected_reference: Option<&RecoveryRef>,
    ) -> Result<Option<(RecoveryRef, maka_host_runtime::application::NativeRequest)>, ToolError>
    {
        let execution = self.access.execution();
        let view = self
            .state
            .frontier(self.claim.run())
            .await
            .map_err(persistence)?;
        if view.run != execution.run_id
            || view.spec != *self.access.spec()
            || view.spec.session_id != execution.session_id
            || view.spec.turn_id != execution.turn_id
            || view
                .external
                .as_ref()
                .is_none_or(|task| task.task != key.task || !task.admitted)
        {
            return Err(ToolError::OutcomeUnknown(
                "Original external parent task is unavailable".into(),
            ));
        }
        let effect = self
            .state
            .external_effect(view.run, key)
            .await
            .map_err(persistence)?
            .ok_or_else(|| {
                ToolError::OutcomeUnknown("Original external effect is unavailable".into())
            })?;
        if !effect.admitted || effect.rejected.is_some() {
            return Err(ToolError::OutcomeUnknown(
                "Original external effect has no admission".into(),
            ));
        }
        let descriptor = self.load_descriptor(view.run, effect.descriptor).await?;
        let operation_id = format!("external:{}:{}", key.task, key.operation);
        if descriptor.schema_version != SCHEMA_VERSION
            || descriptor.protocol != PROTOCOL
            || descriptor.execution != *execution
            || descriptor.key != key
            || !matches!(&descriptor.origin, ToolOrigin::External { task, operation, .. }
                if *task == key.task && *operation == key.operation)
            || descriptor.operation_id != operation_id
            || descriptor.definition.name != descriptor.name
            || !descriptor.resources.is_empty()
            || expected_descriptor.is_some_and(|expected| expected != &descriptor)
        {
            return Err(ToolError::OutcomeUnknown(
                "Original external effect descriptor differs".into(),
            ));
        }
        let selection = self
            .owner
            .selection_snapshot(&self.owner.durable, view.run, &view.spec.tool_selection)
            .await
            .map_err(persistence)?;
        if !selection.definitions.contains(&descriptor.definition) {
            return Err(ToolError::OutcomeUnknown(
                "Original external tool definition changed".into(),
            ));
        }
        let selected = selection
            .selected_service(
                &self.owner.services,
                &self.owner.tool_basis,
                &descriptor.name,
            )
            .map_err(ToolError::OutcomeUnknown)?
            .ok_or_else(|| {
                ToolError::OutcomeUnknown(
                    "Original external service selection is unavailable".into(),
                )
            })?;
        let operation = crate::tools::operation_uuid(execution, &operation_id);
        if effect
            .reference
            .as_ref()
            .is_some_and(|reference| reference.operation != operation)
            || expected_reference.is_some_and(|reference| {
                reference.operation != operation
                    || effect
                        .reference
                        .as_ref()
                        .is_some_and(|original| original != reference)
            })
        {
            return Err(ToolError::OutcomeUnknown(
                "Original external reference differs".into(),
            ));
        }
        let request = selected
            .1
            .request_with_work(
                Identity::Agent {
                    execution: execution.clone(),
                    operation_id: Some(operation_id.clone()),
                },
                CancellationToken::new(),
                self.access.custody().clone(),
            )
            .and_then(|request| {
                request.with_sandbox_floor(&self.access.spec().permission_ceiling.sandbox)
            })
            .map_err(ToolError::OutcomeUnknown)?;
        let intent = match request.lookup_intent(operation) {
            Ok(observer) => observer.await,
            Err(error) => Err(error),
        };
        let validated = (|| {
            let Some(intent) = intent.map_err(ToolError::OutcomeUnknown)? else {
                return if effect.reference.is_some() || expected_reference.is_some() {
                    Err(ToolError::OutcomeUnknown(
                        "Original external caller intent is unavailable".into(),
                    ))
                } else {
                    Ok(None)
                };
            };
            if intent.reference.operation != operation
                || effect
                    .reference
                    .as_ref()
                    .is_some_and(|reference| reference != &intent.reference)
                || expected_reference.is_some_and(|reference| reference != &intent.reference)
            {
                return Err(ToolError::OutcomeUnknown(
                    "External caller intent differs from original reference".into(),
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
            // The external bridge accepts only JSON service inputs. Decode the
            // same contract projection used by the original Service preparer.
            let declaration: crate::contract::ServiceTool =
                serde_json::from_value(intent.recovery["selection"].clone())
                    .map_err(persistence)?;
            if declaration.input != crate::contract::ToolInput::Json {
                return Err(ToolError::OutcomeUnknown(
                    "External original is not a JSON service input".into(),
                ));
            }
            let binding = self
                .owner
                .services
                .binding(&declaration.target)
                .map_err(ToolError::OutcomeUnknown)?;
            let maka_plugin_core::contract::Interface::Service { methods } =
                &binding.contract().interface
            else {
                return Err(ToolError::OutcomeUnknown(
                    "External original service contract changed".into(),
                ));
            };
            let method = methods.get(&declaration.method).ok_or_else(|| {
                ToolError::OutcomeUnknown("External original service method changed".into())
            })?;
            let (projection, _) =
                maka_tool_catalog::input::Projection::project(method.input.as_ref().clone());
            let input = projection
                .decode(descriptor.input.clone())
                .map_err(|error| ToolError::OutcomeUnknown(error.to_string()))?;
            if intent.recovery.get("input") != Some(&input) {
                return Err(ToolError::OutcomeUnknown(
                    "External original input differs from caller intent".into(),
                ));
            }
            Ok(Some(intent.reference))
        })();
        match validated {
            Ok(Some(reference)) => Ok(Some((reference, request))),
            result => {
                self.finish_request(request).await?;
                result.map(|_| None)
            }
        }
    }

    async fn recover(
        &self,
        key: ExternalEffectKey,
        descriptor: &ExternalEffectDescriptor,
        reference: Option<RecoveryRef>,
    ) -> Result<HostToolReturn, ToolError> {
        let (reference, request) = match self
            .recovery_request(key, Some(descriptor), reference.as_ref())
            .await
        {
            Ok(Some(original)) => original,
            Ok(None) => {
                self.block(key).await?;
                return Err(ToolError::OutcomeUnknown(
                    "Original admitted Host effect has no observable reference; it will not be reexecuted".into(),
                ));
            }
            Err(error) => {
                self.block(key).await?;
                return Err(error);
            }
        };
        let original = match request.recover(reference.clone()) {
            Ok(observer) => observer.await,
            Err(error) => Err(error),
        };
        let finished = self.finish_request(request).await;
        let reply = OperationReply {
            reference,
            receipt: match original {
                Ok(Some(observation)) => Receipt::Recorded {
                    outcome: observation.outcome,
                    cleanup: observation.cleanup,
                },
                Ok(None) => Receipt::NotRecorded,
                Err(diagnostic) => Receipt::Unavailable { diagnostic },
            },
        };
        self.observe_reply(key, &reply).await?;
        if let Err(failure) = finished {
            let error = ToolError::OperationCleanupUnconfirmed {
                message: failure.to_string(),
                observation: Box::new(reply),
            };
            self.cleanup.observe_tool(&error);
            self.block(key).await?;
            return Err(error);
        }
        if let Some(error) = operation_return_error(&reply) {
            self.cleanup.observe_tool(&error);
            if !ended_unknown_reply(&reply) {
                self.block(key).await?;
            }
            return Err(error);
        }
        let original = self
            .state
            .external_effect(self.claim.run(), key)
            .await
            .map_err(persistence)?
            .ok_or_else(|| ToolError::Persistence("Original external effect disappeared".into()))?;
        if let Some(reference) = original.returned {
            return self.read_return(key, reference).await;
        }
        Err(ToolError::Persistence(
            "Original canonical external return source is unavailable; receipt observation does not republish business output".into(),
        ))
    }

    async fn observe_reply(
        &self,
        key: ExternalEffectKey,
        reply: &OperationReply,
    ) -> Result<(), ToolError> {
        if let Some(active) = &self.active {
            let mut source = active.lock().await;
            // A successful tool wrapper is not the provider's physical ACK.
            if source.execution_owned
                && !matches!(
                    &reply.receipt,
                    Receipt::Recorded {
                        cleanup: OperationCleanup::Confirmed,
                        ..
                    }
                )
            {
                source.physical = false;
            }
            if source.observation.as_ref() == Some(reply) {
                return Ok(());
            }
            source.host = Some(reply.reference.clone());
        }
        let original = self
            .state
            .external_effect(self.claim.run(), key)
            .await
            .map_err(persistence)?
            .ok_or_else(|| ToolError::Persistence("Original external effect disappeared".into()))?;
        let mut changes = Vec::new();
        if original.reference.is_none() {
            changes.push(change(ExternalEffectEvent::Bound {
                key,
                reference: reply.reference.clone(),
            }));
        }
        if original.observation.as_ref() != Some(reply) {
            changes.push(change(ExternalEffectEvent::Observed {
                key,
                observation: reply.clone(),
            }));
        }
        if let Receipt::Recorded { cleanup, .. } = &reply.receipt
            && original.cleanup != *cleanup
        {
            changes.push(change(ExternalEffectEvent::CleanupObserved {
                key,
                cleanup: cleanup.clone(),
            }));
        }
        if !changes.is_empty() {
            self.observe(changes, vec![]).await?;
        }
        if let Some(active) = &self.active {
            active.lock().await.observation = Some(reply.clone());
        }
        Ok(())
    }

    pub(super) async fn settle(
        &self,
        key: ExternalEffectKey,
        result: Result<ToolSuccess, ToolError>,
        failure: ToolSettlement,
    ) -> Result<HostToolReturn, ToolError> {
        match result {
            Ok(success) => {
                let execution = self.access.execution().clone();
                let run = self.claim.run();
                let id = returned_fact_id(run, key);
                let (blob, artifacts, output, is_error, display_budget_chars, projection) =
                    tokio::task::spawn_blocking(move || {
                        let normalized = success
                            .into_durable(
                                &format!("external:{}:{}", key.task, key.operation),
                                SystemTime::now(),
                                &execution,
                            )
                            .map_err(|message| ToolError::OutcomeUnknown(message.into()))?;
                        // Strip inline observation and duplicate text projection only in the
                        // persisted wire copy for Completed cells; return the full unstripped
                        // output to live HostEffects::invoke callers.
                        let published_artifacts: Vec<_> = normalized
                            .artifacts
                            .iter()
                            .map(|write| {
                                let evidence = write.evidence();
                                maka_agent_facts::artifact::PublishedArtifact {
                                    artifact: write.artifact().clone(),
                                    payload: ContentRef {
                                        digest: evidence.digest,
                                        bytes: evidence.bytes,
                                    },
                                }
                            })
                            .collect();
                        let stored =
                            maka_agent_facts::external_effects::StoredExternalReturn::from_output(
                                &normalized.output,
                                normalized.is_error,
                                &normalized.projection,
                                published_artifacts,
                                normalized.display_budget_chars,
                            );
                        let blob = ContentBlob::json(&stored).map_err(persistence)?;
                        Ok::<_, ToolError>((
                            blob,
                            normalized.artifacts,
                            normalized.output,
                            normalized.is_error,
                            normalized.display_budget_chars,
                            normalized.projection,
                        ))
                    })
                    .await
                    .map_err(|error| {
                        ToolError::OutcomeUnknown(format!(
                            "Original return preparation failed: {error}"
                        ))
                    })??;
                if let ToolOutput::Operation(reply) = &output {
                    self.observe_reply(key, reply).await?;
                    if let Some(error) = operation_return_error(reply) {
                        self.cleanup.observe_tool(&error);
                        if !ended_unknown_reply(reply) {
                            self.block(key).await?;
                        }
                        return Err(error);
                    }
                }
                self.publish_return_blob(key, blob, artifacts, self.finishes_turn && !is_error)
                    .await?;
                Ok(HostToolReturn::Output {
                    id,
                    returned: ReturnedToolResult {
                        output,
                        is_error,
                        projection,
                        loaded_tools: Default::default(),
                        display_budget_chars,
                    },
                })
            }
            Err(
                error @ (ToolError::OperationUnknown { .. }
                | ToolError::OperationCleanupUnconfirmed { .. }),
            ) => {
                let observation = match &error {
                    ToolError::OperationUnknown { observation, .. }
                    | ToolError::OperationCleanupUnconfirmed { observation, .. } => observation,
                    _ => unreachable!(),
                };
                self.observe_reply(key, observation).await?;
                self.cleanup.observe_tool(&error);
                if !matches!(
                    &error,
                    ToolError::OperationUnknown { observation, .. }
                        if ended_unknown_reply(observation)
                ) {
                    self.block(key).await?;
                }
                Err(error)
            }
            Err(
                error @ (ToolError::OutcomeUnknown(_)
                | ToolError::CleanupUnconfirmed(_)
                | ToolError::Persistence(_)),
            ) => {
                self.cleanup.observe_tool(&error);
                if matches!(error, ToolError::OutcomeUnknown(_)) {
                    self.cleanup.observe_tool(&ToolError::CleanupUnconfirmed(
                        "External Host worker has no physical cleanup proof".into(),
                    ));
                }
                self.block(key).await?;
                Err(error)
            }
            Err(error) => {
                let id = returned_fact_id(self.claim.run(), key);
                let (blob, error) = tokio::task::spawn_blocking(move || {
                    let returned = ExternalReturn::Failure {
                        settlement: failure,
                        diagnostic: HostToolReturn::failure_diagnostic(&error).into_owned(),
                    };
                    let blob = ContentBlob::json(&returned).map_err(persistence)?;
                    Ok::<_, ToolError>((blob, error))
                })
                .await
                .map_err(|error| {
                    ToolError::OutcomeUnknown(format!(
                        "Original failure preparation failed: {error}"
                    ))
                })??;
                self.publish_return_blob(key, blob, vec![], false).await?;
                Ok(HostToolReturn::PersistedFailure { id, error })
            }
        }
    }

    async fn publish_return_blob(
        &self,
        key: ExternalEffectKey,
        blob: ContentBlob,
        artifacts: Vec<maka_agent_facts::event::ProjectionArtifactWrite>,
        finish_turn: bool,
    ) -> Result<(), ToolError> {
        let changes = vec![
            change(ExternalEffectEvent::CleanupObserved {
                key,
                cleanup: OperationCleanup::Confirmed,
            }),
            Change {
                id: returned_fact_id(self.claim.run(), key),
                at: at(),
                fact: Fact::ExternalEffect {
                    event: ExternalEffectEvent::Returned {
                        key,
                        output: blob.reference().clone(),
                        finish_turn,
                    },
                },
            },
        ];
        let batch = self.retain(&changes, std::slice::from_ref(&blob), &artifacts);
        let committed = match self
            .state
            .observe_artifacts(
                self.claim.run(),
                changes.clone(),
                vec![blob.clone()],
                artifacts.clone(),
            )
            .await
        {
            Ok(_) => Ok(()),
            Err(error) => self.reconcile(&changes, error).await.map(|_| ()),
        };
        if committed.is_ok() {
            if finish_turn {
                self.finish.cancel();
            }
            batch
                .acknowledged
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        drop((blob, artifacts));
        committed
    }
}

impl HostEffects for NativeExternalEffects {
    fn finish_signal(&self) -> CancellationToken {
        self.finish.clone()
    }

    fn content<'a>(
        &'a self,
        projection: &'a DurableToolProjection,
        is_error: bool,
        cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<maka_model::prompt::ContentPart>, String>> {
        use maka_agent_engine::preparation::{MediaSource, project_durable_projection};
        use maka_agent_state::artifacts::ArtifactScope;
        use maka_model::prompt::ToolOutput;

        Box::pin(async move {
            let spec = self.access.spec();
            let artifacts = self.state.artifacts();
            let view = self
                .state
                .frontier(self.claim.run())
                .await
                .map_err(|error| error.to_string())?;
            let media = MediaSource::LiveWithSession {
                artifacts: &artifacts,
                run: ArtifactScope {
                    owner: spec.owner.clone(),
                    session: spec.session_id.clone(),
                    run: view.run,
                    through: view.revision,
                },
            };
            let rendered = project_durable_projection(
                media,
                projection,
                is_error,
                spec.language,
                maka_agent_engine::preparation::MediaProjection::modalities_only(
                    maka_agent_facts::configuration::InputModalities {
                        image: true,
                        audio: true,
                        video: true,
                        pdf: true,
                    },
                ),
                &self.owner.services.model_preparation_resources(),
                cancellation,
            )
            .await
            .map_err(|error| error.to_string())?;
            match rendered {
                ToolOutput::Content(parts) => Ok(parts),
                _ => unreachable!("a media projection renders as content"),
            }
        })
    }

    fn invoke(
        &self,
        catalog: ToolCatalog,
        context: ToolCallContext,
        definition: ToolDefinition,
        input: Value,
        cancellation: CancellationToken,
    ) -> BoxFuture<'static, Result<HostToolReturn, ToolError>> {
        let key = match self.key(&context) {
            Ok(key) => key,
            Err(error) => return Box::pin(async move { Err(error) }),
        };
        let mut owner = self.clone();
        owner.finishes_turn = matches!(
            catalog.semantics(&definition.name),
            Ok(maka_agent_facts::tools::ToolSemantics::FinishTurn)
        );
        let (reply, observed) = oneshot::channel();
        owner.observation = Arc::new(Mutex::new(Some(reply)));
        owner.retained = Arc::new(Mutex::new(Vec::new()));
        let call = Arc::new(tokio::sync::Mutex::new(OwnedCall {
            key,
            custody: None,
            execution_owned: false,
            observing_prior: false,
            worker_done: false,
            physical: false,
            retained: owner.retained.clone(),
            readers: vec![],
            host: None,
            observation: None,
        }));
        owner.active = Some(call.clone());
        self.calls
            .lock()
            .expect("original external sources")
            .push(call.clone());
        // Admission, execution and T2 have one owner, independent of this observer's lifetime.
        self.workers.spawn(async move {
            let result = owner
                .invoke_original(catalog, context, definition, input, cancellation)
                .await;
            match &result {
                Ok(HostToolReturn::PersistedFailure { error, .. }) | Err(error) => {
                    owner.cleanup.observe_tool(error);
                }
                Ok(HostToolReturn::Output { .. }) => {}
            }
            {
                let mut source = call.lock().await;
                source.worker_done = true;
                // Observers own their readers and SQL, never the prior execution.
                if result.is_ok() || !source.execution_owned {
                    source.physical = true;
                }
            }
            // The common successful path already owns every T2 ACK. Release it
            // without retaining the whole successful tool history until Run end.
            let ready = {
                let source = call.lock().await;
                let acknowledged = source
                    .retained
                    .lock()
                    .expect("external T2 material")
                    .iter()
                    .all(|batch| batch.acknowledged.load(std::sync::atomic::Ordering::SeqCst));
                source.physical
                    && source.readers.is_empty()
                    && source.has_settlement()
                    && acknowledged
            };
            if ready {
                let custody = call.lock().await.custody.take();
                drop(custody);
                owner
                    .calls
                    .lock()
                    .expect("original external sources")
                    .retain(|owned| !Arc::ptr_eq(owned, &call));
            }
            owner.deliver(result);
        });
        Box::pin(async move {
            observed.await.map_err(|_| {
                ToolError::OutcomeUnknown("Original external Host observation closed".into())
            })?
        })
    }
}

fn returned_fact_id(run: RunId, key: ExternalEffectKey) -> FactId {
    let bytes = serde_json::to_vec(&("maka.external-host-return-fact.v1", run, key))
        .expect("external return identity");
    let digest = Sha256::digest(bytes);
    let mut bytes: [u8; 16] = digest[..16].try_into().expect("SHA256 prefix");
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    FactId::try_from(Uuid::from_bytes(bytes)).expect("nonnil external return fact identity")
}

fn render_return(id: FactId, returned: ExternalReturn) -> HostToolReturn {
    match returned {
        ExternalReturn::Output {
            output,
            is_error,
            projection,
            display_budget_chars,
            ..
        } => HostToolReturn::Output {
            id,
            returned: ReturnedToolResult {
                output,
                is_error,
                projection,
                loaded_tools: Default::default(),
                display_budget_chars,
            },
        },
        ExternalReturn::Failure { diagnostic, .. } => HostToolReturn::PersistedFailure {
            id,
            error: ToolError::Failed(diagnostic),
        },
    }
}

fn ended_unknown_reply(reply: &OperationReply) -> bool {
    maka_agent_facts::tool_output::ended_unknown_diagnostic(reply).is_some()
}

fn operation_return_error(reply: &OperationReply) -> Option<ToolError> {
    match &reply.receipt {
        Receipt::Recorded {
            cleanup: OperationCleanup::Unconfirmed | OperationCleanup::Failed { .. },
            ..
        } => Some(ToolError::OperationCleanupUnconfirmed {
            message: "Original Host operation cleanup is unconfirmed".into(),
            observation: Box::new(reply.clone()),
        }),
        Receipt::Recorded {
            outcome: OperationOutcome::Returned { .. } | OperationOutcome::NotExecuted { .. },
            cleanup: OperationCleanup::Confirmed,
        } => None,
        _ => Some(ToolError::OperationUnknown {
            message: "Original Host operation outcome is unknown".into(),
            observation: Box::new(reply.clone()),
        }),
    }
}

fn at() -> UnixMillis {
    UnixMillis(now().try_into().expect("Unix milliseconds"))
}
fn change(event: ExternalEffectEvent) -> Change {
    Change::new(Fact::ExternalEffect { event }, at())
}
fn persistence(error: impl std::fmt::Display) -> ToolError {
    ToolError::Persistence(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::external::HostEffects;
    use crate::remote_inference::{
        protocol::{Discovery, ModelServerFrame},
        write_frame,
    };
    use maka_agent_facts::{
        input::{DeliveredMessage, MessageInput, RunInput},
        message::{MessageDisposition, Placement, RootSourceMessage},
        tool_call::{RejectionKind, ToolCallIdentity},
        tools::{
            PreparationFuture, PreparedEffect, ToolHandler, ToolNesting, ToolPreparer,
            ToolSemantics,
        },
    };
    use maka_agent_state::{Admission, DriverDomain, Store};
    use maka_event_log::{
        ROOT_MIGRATIONS, RootStore,
        connection::Query,
        root::{RootNamespaces, RootOwner},
    };
    use maka_host_runtime::application::{
        Attachments, NativeActivation, NativeRegistry, NativeRequest, NativeServices,
        PeerRootSummary, RootCallError, RootRouter, RootStream, Subscription,
        host::{Configuration as HostConfiguration, Host, LifecycleMode, Options},
    };
    use maka_packages::Package;
    use maka_plugin_core::{
        contract::{Availability, Cardinality, Export, Import},
        operation::{OperationOutcome, OperationResult, Receipt},
        package::{Declaration, EntryDeclaration, Implementation},
    };
    use rusqlite::{Connection, OptionalExtension};
    use serde_json::json;
    use std::collections::BTreeMap;
    use tokio::sync::Notify;

    fn test_pkg(id: &str, declaration: Declaration) -> Package {
        let manifest = json!({
            "schemaVersion": 1,
            "id": id,
            "displayName": id,
            "description": "test",
            "application": declaration,
        });
        let files = BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&manifest).expect("manifest json"),
        )]);
        Package::new(files).expect("test package")
    }

    fn returned_result(
        reply: &maka_plugin_core::operation::OperationReply,
    ) -> Result<Value, String> {
        match &reply.receipt {
            Receipt::Recorded {
                outcome:
                    OperationOutcome::Returned {
                        result: OperationResult::Success { value },
                    },
                ..
            } => Ok(value.clone()),
            Receipt::Recorded {
                outcome:
                    OperationOutcome::Returned {
                        result: OperationResult::Failure { diagnostic },
                    },
                ..
            } => Err(diagnostic.clone()),
            other => panic!("unexpected operation receipt: {other:?}"),
        }
    }

    struct CatalogPeer(tokio::sync::mpsc::UnboundedSender<tokio::io::DuplexStream>);

    impl RootRouter for CatalogPeer {
        fn peers(&self) -> Vec<PeerRootSummary> {
            vec![PeerRootSummary {
                root_id: "peer".into(),
                name: "Peer".into(),
                online: true,
                underlying_root_id: None,
            }]
        }

        fn call<'a>(
            &'a self,
            _: &'a str,
            _: &'a str,
            _: &'a str,
            _: Value,
            _: Attachments,
            _: Option<Uuid>,
        ) -> BoxFuture<'a, Result<Value, RootCallError>> {
            unreachable!()
        }

        fn open_stream<'a>(
            &'a self,
            root: &'a str,
            channel: &'a str,
        ) -> BoxFuture<'a, Result<RootStream, RootCallError>> {
            assert_eq!(
                (root, channel),
                ("peer", crate::remote_inference::MODEL_CHANNEL)
            );
            let (client, peer) = tokio::io::duplex(4096);
            self.0.send(peer).unwrap();
            Box::pin(async move { Ok(Box::new(client) as RootStream) })
        }
    }

    fn zephyr_catalog(discovery: Discovery) -> ModelServerFrame {
        ModelServerFrame::Catalog {
            native: vec![
                serde_json::from_value(json!({
                    "selection": {"kind":"model", "connectionId":"cloud", "modelId":"zephyr"},
                    "sourceName":"Cloud", "label":"Zephyr", "thinkingLevels":[]
                }))
                .unwrap(),
            ],
            external: vec![],
            discovery,
        }
    }

    async fn watch_peer_models(
        host: &TestHost,
        stop: CancellationToken,
    ) -> (NativeRequest, Subscription) {
        let request = host
            .services
            .request(
                Identity::Remote {
                    request_id: Uuid::new_v4(),
                },
                stop,
            )
            .unwrap();
        let watch = request
            .subscribe(
                "agent",
                0,
                "watchModels".into(),
                json!({"query":"Zephyr"}),
                Attachments::new(),
            )
            .unwrap()
            .await
            .unwrap();
        (request, watch)
    }

    #[tokio::test]
    async fn model_picker_recovers_failed_discovery_and_settles_without_a_replacement() {
        use maka_agent_api::contract::{ModelsPage, ModelsRead};
        use tokio::time::{Duration, timeout};

        let (tx, mut streams) = tokio::sync::mpsc::unbounded_channel();
        let mut native = NativeRegistry::default();
        native.set_root_router(Arc::new(CatalogPeer(tx)));
        let host = TestHost::open(native).await;
        let stop = CancellationToken::new();
        let (request, mut watch) = watch_peer_models(&host, stop.clone()).await;
        let mut failed = streams.recv().await.unwrap();
        assert_eq!(watch.recv().await.unwrap()["refreshing"], true);
        write_frame(
            &mut failed,
            &ModelServerFrame::Catalog {
                native: vec![],
                external: vec![],
                discovery: Discovery::Failed,
            },
        )
        .await
        .unwrap();
        assert_eq!(watch.recv().await.unwrap()["refreshing"], false);
        assert!(streams.is_empty());

        let search = || {
            host.owner.models(
                ModelsRead::Start {
                    query: "Zephyr".into(),
                    limit: None,
                },
                &stop,
            )
        };
        for _ in 0..2 {
            assert!(matches!(
                search().await.unwrap(),
                ModelsPage::Ready {
                    refreshing: true,
                    ..
                }
            ));
        }
        let mut peer = timeout(Duration::from_secs(1), streams.recv())
            .await
            .unwrap()
            .unwrap();
        drop(failed);
        write_frame(&mut peer, &zephyr_catalog(Discovery::Ready))
            .await
            .unwrap();
        let ready = timeout(Duration::from_secs(1), watch.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ready["choices"][0]["label"], "Zephyr");
        assert_eq!(ready["refreshing"], false);
        assert!(streams.is_empty());

        write_frame(&mut peer, &ModelServerFrame::CatalogRetired)
            .await
            .unwrap();
        let retired = watch.recv().await.unwrap();
        assert_eq!(retired["choices"], json!([]));
        assert_eq!(retired["refreshing"], true);
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(11)).await;
        tokio::time::resume();
        let settled = timeout(Duration::from_secs(1), watch.recv())
            .await
            .expect("retired peer blocked the picker")
            .unwrap();
        assert_eq!(settled["refreshing"], false);
        assert_eq!(settled["choices"], json!([]));
        assert!(streams.is_empty());
        drop(watch);
        request.finish().await.unwrap();
    }

    #[tokio::test]
    async fn model_picker_streams_cached_page_before_peer_replies() {
        use crate::remote_inference::{FrameReader, protocol::ModelClientFrame};
        use maka_agent_api::contract::{ModelsPage, ModelsRead};
        use tokio::time::{Duration, timeout};

        let (tx, mut streams) = tokio::sync::mpsc::unbounded_channel();
        let mut native = NativeRegistry::default();
        native.set_root_router(Arc::new(CatalogPeer(tx)));
        let host = TestHost::open(native).await;
        let stop = CancellationToken::new();
        let (request, mut watch) = watch_peer_models(&host, stop.clone()).await;
        async fn settled(watch: &mut Subscription) -> Value {
            timeout(Duration::from_secs(5), async {
                loop {
                    let page = watch.recv().await.unwrap();
                    if page["refreshing"] == false {
                        return page;
                    }
                }
            })
            .await
            .expect("catalog refresh did not settle")
        }

        let failed = timeout(Duration::from_secs(5), streams.recv())
            .await
            .unwrap()
            .unwrap();
        let first = timeout(Duration::from_secs(1), watch.recv())
            .await
            .expect("watch blocked on peer")
            .unwrap();
        assert_eq!(first["kind"], "ready");
        assert_eq!(first["refreshing"], true);
        drop(failed);
        assert_eq!(settled(&mut watch).await["choices"], json!([]));
        let search = || {
            host.owner.models(
                ModelsRead::Start {
                    query: "Zephyr".into(),
                    limit: None,
                },
                &stop,
            )
        };
        for _ in 0..2 {
            let page = timeout(Duration::from_secs(1), search())
                .await
                .expect("search blocked on peer")
                .unwrap();
            assert!(
                matches!(page, ModelsPage::Ready { refreshing: true, choices, .. } if choices.is_empty())
            );
        }
        let mut peer = timeout(Duration::from_secs(1), streams.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            FrameReader::new(&mut peer)
                .read_frame::<ModelClientFrame>()
                .await
                .unwrap(),
            Some(ModelClientFrame::WatchCatalog)
        ));
        write_frame(&mut peer, &zephyr_catalog(Discovery::Refreshing))
            .await
            .unwrap();
        let pending = timeout(Duration::from_secs(1), watch.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(pending["refreshing"], true);
        assert_eq!(pending["choices"][0]["label"], "Zephyr");
        write_frame(&mut peer, &zephyr_catalog(Discovery::Ready))
            .await
            .unwrap();
        let updated = settled(&mut watch).await;
        assert_eq!(updated["choices"][0]["label"], "Zephyr");
        assert_eq!(updated["choices"][0]["hostRootId"], "peer");
        assert!(
            matches!(search().await.unwrap(), ModelsPage::Ready { refreshing: false, choices, .. } if choices.len() == 1 && choices[0].label == "Zephyr")
        );
        assert!(streams.is_empty());
        drop(watch);
        request.finish().await.unwrap();
    }

    struct TestHost {
        _temp: tempfile::TempDir,
        _host: Arc<Host>,
        owner: Arc<Owner>,
        services: NativeServices,
        root: Arc<RootStore>,
        state: Store,
    }

    impl TestHost {
        async fn open(mut native: NativeRegistry) -> Self {
            let temp = tempfile::tempdir().expect("tempdir");
            let root_owner = Arc::new(
                RootOwner::create(
                    &temp.path().join("root"),
                    &RootNamespaces {
                        ownership: temp.path().join("ownership"),
                        control: temp.path().join("control"),
                    },
                )
                .expect("create root"),
            );
            let mut migrations = ROOT_MIGRATIONS.to_vec();
            migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
            let root = Arc::new(
                RootStore::open(root_owner, &migrations)
                    .await
                    .expect("open store"),
            );
            let data = root.data_writer().expect("data writer");
            let state = Store::new(
                data.clone(),
                DriverDomain::new(data).expect("driver domain"),
            )
            .expect("agent state");

            let (svc_tx, svc_rx) = oneshot::channel();
            let svc_tx = Arc::new(Mutex::new(Some(svc_tx)));
            let (owner_tx, owner_rx) = oneshot::channel();
            let owner_tx = Arc::new(Mutex::new(Some(owner_tx)));

            let catalog = Arc::new(maka_providers::catalog::Catalog::new(
                maka_providers::catalog::Snapshot::bundled().expect("bundled catalog"),
            ));
            let helper = std::env::current_exe().expect("current exe");
            let state_for_agent = state.clone();

            native
                .insert(
                    crate::IMPLEMENTATION.into(),
                    Arc::new(move |context, configuration| {
                        let catalog = catalog.clone();
                        let state = state_for_agent.clone();
                        let helper = helper.clone();
                        let owner_tx = owner_tx.clone();
                        Box::pin(async move {
                            match Owner::open(
                                context,
                                configuration,
                                catalog,
                                state,
                                helper,
                                crate::Resources::default(),
                            )
                            .await
                            {
                                Ok(owner) => {
                                    if let Some(tx) = owner_tx.lock().expect("owner tx").take() {
                                        let _ = tx.send(owner.clone());
                                    }
                                    let service = Arc::new(crate::service::Agent(owner));
                                    NativeActivation {
                                        exports: Ok(BTreeMap::from([(
                                            crate::EXPORT.into(),
                                            maka_plugin_core::runtime::Published {
                                                contract: crate::contract(),
                                                value: service.clone()
                                                    as Arc<
                                                        dyn maka_host_runtime::application::Handler,
                                                    >,
                                            },
                                        )])),
                                        owner: service,
                                    }
                                }
                                Err(error) => error.activation(),
                            }
                        })
                    }),
                )
                .expect("insert agent");
            native
                .insert(
                    "test.gateway".into(),
                    Arc::new(move |ctx, _| {
                        let svc_tx = svc_tx.clone();
                        Box::pin(async move {
                            if let Some(tx) = svc_tx.lock().expect("svc tx").take() {
                                let _ = tx.send(ctx.services());
                            }
                            NativeActivation {
                                exports: Ok(BTreeMap::new()),
                                owner: Arc::new(()),
                            }
                        })
                    }),
                )
                .expect("insert gateway");

            let gateway_key = Uuid::from_u128(1);
            let configuration = HostConfiguration::PublicHost {
                endpoints: serde_json::from_value(json!({
                    "agent": {
                        "consumer": [gateway_key],
                        "import": "agent",
                        "grant": {
                            "methods": ["create", "fork"],
                            "recovery": false
                        }
                    }
                }))
                .expect("endpoints"),
                product_methods: Default::default(),
            };

            let agent_pkg = test_pkg(
                "test.agent",
                Declaration {
                    host: Some(EntryDeclaration {
                        implementation: Implementation::Native {
                            implementation: crate::IMPLEMENTATION.into(),
                        },
                        configuration: crate::configuration_schema().into(),
                        imports: BTreeMap::new(),
                        exports: BTreeMap::from([(
                            crate::EXPORT.into(),
                            Export {
                                contract: crate::contract(),
                                availability: Availability::Required,
                            },
                        )]),
                    }),
                    hosts: BTreeMap::new(),
                    ui: None,
                    composition: None,
                },
            );
            let gateway_pkg = test_pkg(
                "test.gateway",
                Declaration {
                    host: Some(EntryDeclaration {
                        implementation: Implementation::Native {
                            implementation: "test.gateway".into(),
                        },
                        configuration: json!({"type": "object"}).into(),
                        imports: BTreeMap::from([(
                            "agent".into(),
                            Import {
                                contract: crate::contract(),
                                cardinality: Cardinality::One,
                            },
                        )]),
                        exports: BTreeMap::new(),
                    }),
                    hosts: BTreeMap::new(),
                    ui: None,
                    composition: None,
                },
            );

            let deployment = Uuid::new_v4();
            let source = root
                .commit_application(
                    deployment,
                    0,
                    serde_json::from_value(json!({
                        "instances": {
                            "agent": {
                                "key": Uuid::from_u128(2),
                                "package": { "source": "pinned", "package": agent_pkg.application_ref() },
                                "usePackage": "host",
                                "configuration": {
                                    "values": {
                                        "permissions": {
                                            "access": "read_only",
                                            "requestPermissions": false
                                        },
                                        "tools": []
                                    }
                                }
                            },
                            "gateway": {
                                "key": gateway_key,
                                "package": { "source": "pinned", "package": gateway_pkg.application_ref() },
                                "usePackage": "host",
                                "bindings": {
                                    "agent": [{"kind": "instance", "path": ["agent"], "export": crate::EXPORT}]
                                }
                            }
                        }
                    }))
                    .expect("application spec"),
                    vec![],
                    vec![agent_pkg, gateway_pkg],
                )
                .await
                .expect("commit application");
            root.select_committed_application_launch(
                source,
                serde_json::to_value(&configuration).expect("host config json"),
            )
            .await
            .expect("select launch");

            let host = Host::open_with_options(
                root.clone(),
                deployment,
                native,
                None,
                configuration,
                Options {
                    lifecycle_mode: LifecycleMode::Ephemeral,
                    ..Default::default()
                },
            )
            .await
            .expect("open host");

            let owner = owner_rx.await.expect("owner");
            let services = svc_rx.await.expect("services");
            Self {
                _temp: temp,
                _host: host,
                owner,
                services,
                root,
                state,
            }
        }

        async fn mutate(&self, method: &str, payload: Value) -> Value {
            let req = self
                .services
                .request(
                    Identity::Remote {
                        request_id: Uuid::new_v4(),
                    },
                    CancellationToken::new(),
                )
                .expect("user request");
            let reply = req
                .mutate(
                    "agent",
                    0,
                    method.into(),
                    payload,
                    Uuid::new_v4(),
                    json!({}),
                    Attachments::new(),
                )
                .expect("mutate")
                .await
                .expect("reply");
            returned_result(&reply).expect("ok result")
        }

        async fn create_session(&self, title: &str) -> (String, u64) {
            let workspace = self._temp.path().join("ws");
            std::fs::create_dir_all(&workspace).expect("workspace dir");
            let created = self
                .mutate(
                    "create",
                    json!({
                        "title": title,
                        "labels": [],
                        "workspace": { "kind": "directory", "path": workspace.to_string_lossy() }
                    }),
                )
                .await;
            assert_eq!(created["kind"], "created", "create failed: {created}");
            (
                created["session"]["id"].as_str().expect("id").to_owned(),
                created["session"]["revision"].as_u64().expect("revision"),
            )
        }
    }

    struct WaitCancelPreparer {
        name: String,
        entered: Arc<Notify>,
    }

    impl ToolPreparer for WaitCancelPreparer {
        fn names(&self) -> Vec<String> {
            vec![self.name.clone()]
        }

        fn prepare(
            &self,
            _name: String,
            _input: Value,
            _context: ToolCallContext,
            cancellation: CancellationToken,
        ) -> PreparationFuture {
            let entered = self.entered.clone();
            Box::pin(async move {
                entered.notify_one();
                cancellation.cancelled().await;
                Ok(PreparedEffect::new(|_| {
                    Box::pin(async { unreachable!("cancelled before admission") })
                }))
            })
        }
    }

    struct MissingApprovalPreparer {
        name: String,
    }

    impl ToolPreparer for MissingApprovalPreparer {
        fn names(&self) -> Vec<String> {
            vec![self.name.clone()]
        }

        fn prepare(
            &self,
            _name: String,
            _input: Value,
            _context: ToolCallContext,
            _cancellation: CancellationToken,
        ) -> PreparationFuture {
            Box::pin(async move {
                Ok(PreparedEffect::new(|_| {
                    Box::pin(async { unreachable!("approval rejected before commit") })
                })
                .requiring_approval(ApprovalId::new()))
            })
        }
    }

    struct FinishRace {
        preparing: Notify,
        finished: CancellationToken,
    }

    impl ToolPreparer for FinishRace {
        fn names(&self) -> Vec<String> {
            vec!["parallel_probe".into(), "finish_probe".into()]
        }

        fn prepare(
            &self,
            name: String,
            _input: Value,
            _context: ToolCallContext,
            _cancellation: CancellationToken,
        ) -> PreparationFuture {
            if name == "parallel_probe" {
                self.preparing.notify_one();
                let finished = self.finished.clone();
                return Box::pin(async move {
                    finished.cancelled().await;
                    Ok(PreparedEffect::new(|_| {
                        unreachable!("executed after finish")
                    }))
                });
            }
            Box::pin(async {
                Ok(PreparedEffect::new(|_| {
                    Box::pin(async { Ok(json!("done").into()) })
                }))
            })
        }
    }

    struct ReadEffectRowPending(RunId, ExternalEffectKey);
    impl Query for ReadEffectRowPending {
        type Output = Option<bool>;
        fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
            let pending: Option<i64> = c
                .query_row(
                    "SELECT pending FROM agent_external_effects WHERE run=?1 AND operation=?2 AND task=?3",
                    rusqlite::params![
                        self.0.to_string(),
                        self.1.operation.to_string(),
                        self.1.task.to_string()
                    ],
                    |r| r.get(0),
                )
                .optional()?;
            Ok(pending.map(|value| value != 0))
        }
    }

    fn message_input_blob(prompt: &str) -> ContentBlob {
        let input_text = MessageInput::from(prompt.to_owned());
        let msg = RootSourceMessage {
            message: DeliveredMessage {
                message_id: format!("m-{}", Uuid::new_v4()),
                submitted_content_digest: input_text.content_digest().expect("digest"),
                content: input_text.clone(),
                origin: None,
            },
            unprepared_content: input_text,
            submitted_placement: Placement::CurrentTurn,
            disposition: MessageDisposition::Steering,
            submitted_intent: None,
            from_channel: false,
        };
        ContentBlob::json(&RunInput::Message {
            content: msg.message.content.clone(),
            request_fingerprint: None,
            source_messages: vec![msg],
        })
        .expect("input blob")
    }

    impl TestHost {
        async fn admit_external_task(
            &self,
            session_id: &str,
            prompt: &str,
            backend_desc: &ContentBlob,
            at_ms: i64,
        ) -> (
            RunId,
            Arc<RunSpec>,
            DriverClaim,
            Head,
            ExternalTaskId,
            String,
            ContentBlob,
        ) {
            let empty = ContentBlob::json(&json!({})).expect("empty blob");
            let input_blob = message_input_blob(prompt);
            let session = self.owner.session(session_id).await.expect("load session");
            let spec: RunSpec = serde_json::from_value(json!({
                "schemaVersion": SCHEMA_VERSION,
                "sessionId": session_id,
                "owner": self.owner.run_owner(),
                "turnId": Uuid::new_v4().to_string(),
                "origin": { "kind": "local" },
                "trigger": { "kind": "message", "message_id": format!("m-{}", Uuid::new_v4()) },
                "workspace": session.configuration.workspace.path,
                "permissionBasis": session.configuration.permission_basis(),
                "permissionCeiling": {
                    "sandbox": { "kind": "disabled" },
                    "approval": { "kind": "never" }
                },
                "backend": {
                    "kind": "executor",
                    "selection": {
                        "executor": "external",
                        "settings": { "runtime": "antigravity" }
                    },
                    "descriptor": backend_desc.reference()
                },
                "collaboration": "agent",
                "language": "en",
                "toolDiscovery": false,
                "memoryAdmission": "disabled",
                "automaticMemoryEpoch": null,
                "systemPrompt": empty.reference(),
                "toolSelection": empty.reference(),
                "input": input_blob.reference(),
                "budget": { "retries": 0 }
            }))
            .expect("external RunSpec");
            let spec = Arc::new(spec);
            let run = RunId::new();
            let _ordered = self.owner.runs.ordered(session_id).await;
            let head = self
                .state
                .admit(Admission::with_identity(
                    run,
                    (*spec).clone(),
                    UnixMillis(at_ms),
                    vec![input_blob, empty.clone(), backend_desc.clone()],
                ))
                .await
                .expect("admit run")
                .head;
            let claim = self.state.claim(run).await.expect("claim");
            let task = ExternalTaskId::new();
            let activation = Uuid::new_v4().to_string();
            let task_desc = ContentBlob::json(&json!({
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
            let head = self
                .state
                .append(
                    &claim,
                    head,
                    vec![
                        Change::new(
                            Fact::ExternalTaskPrepared {
                                task,
                                descriptor: task_desc.reference().clone(),
                                live_workspace: true,
                            },
                            UnixMillis(at_ms + 10),
                        ),
                        Change::new(Fact::ExternalTaskAdmitted { task }, UnixMillis(at_ms + 20)),
                    ],
                    vec![task_desc],
                )
                .await
                .expect("admit external task")
                .head;
            (run, spec, claim, head, task, activation, empty)
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn interrupted_unadmitted_external_effect_converges_to_rejected_without_pending_row() {
        let host = TestHost::open(NativeRegistry::default()).await;
        let (session_id, _) = host.create_session("External Cancel Convergence").await;
        let empty = ContentBlob::json(&json!({})).expect("empty blob");
        let (run, spec, claim, _head, task, activation, _) = host
            .admit_external_task(&session_id, "run tool", &empty, 1_000)
            .await;

        let current_session = host.owner.session(&session_id).await.expect("load session");
        let lease = host
            .owner
            .current_work_scope(&session_id, &current_session.configuration)
            .await
            .expect("work scope")
            .accept(CancellationToken::new())
            .0;
        let access = host
            .owner
            .run_access(spec, claim.clone(), &lease)
            .expect("run access");
        let workers = TaskTracker::new();
        let effects = NativeExternalEffects::new(
            host.owner.clone(),
            access.clone(),
            claim,
            Evidence::default(),
            workers.clone(),
            None,
        )
        .expect("external effects");

        let make_def = |name: &str| ToolDefinition {
            name: name.into(),
            description: "test tool".into(),
            input_schema: json!({"type": "object"}),
            output_schema: None,
            provider: None,
            freeform: None,
        };
        let make_context = |operation: Uuid| {
            let operation_id = format!("external:{task}:{operation}");
            ToolCallContext {
                execution: access.execution().clone(),
                operation_id: operation_id.clone(),
                call: ToolCallIdentity {
                    tool_call_id: operation_id,
                    origin: ToolOrigin::External {
                        task,
                        operation,
                        package_id: "maka.agent.agent".into(),
                        entry_id: "external".into(),
                        activation: activation.clone(),
                    },
                },
                custody: Some(access.custody().clone()),
            }
        };

        let entered = Arc::new(Notify::new());
        let def_cancel = make_def("cancel_probe");
        let catalog_cancel = ToolCatalog::new(std::iter::once(maka_tools::ToolRegistration {
            definition: def_cancel.clone(),
            nesting: ToolNesting::Nestable,
            semantics: ToolSemantics::Parallel,
            handler: ToolHandler::Prepared(Arc::new(WaitCancelPreparer {
                name: def_cancel.name.clone(),
                entered: entered.clone(),
            })),
        }))
        .expect("register cancel_probe");
        let op_cancel = Uuid::new_v4();
        let key_cancel = ExternalEffectKey {
            task,
            operation: op_cancel,
        };
        let cancel_token = CancellationToken::new();
        let invoke_cancel = effects.invoke(
            catalog_cancel,
            make_context(op_cancel),
            def_cancel,
            json!({}),
            cancel_token.clone(),
        );
        tokio::pin!(invoke_cancel);
        let cancel_result = tokio::select! {
            res = &mut invoke_cancel => res,
            _ = entered.notified() => {
                cancel_token.cancel();
                invoke_cancel.await
            }
        };
        assert!(cancel_result.is_err());

        let stored_cancel = host
            .state
            .external_effect(run, key_cancel)
            .await
            .expect("read cancel effect")
            .unwrap_or_else(|| {
                panic!("cancel effect not persisted; invoke returned: {cancel_result:?}")
            });
        assert!(!stored_cancel.admitted);
        assert_eq!(
            stored_cancel.rejected.as_ref().map(|r| r.kind),
            Some(RejectionKind::Cancelled)
        );
        assert!(!stored_cancel.pending());
        assert_eq!(
            host.root
                .data_writer()
                .expect("writer")
                .query_barrier(ReadEffectRowPending(run, key_cancel))
                .await
                .expect("query pending"),
            Some(false)
        );

        let def_reject = make_def("reject_probe");
        let catalog_reject = ToolCatalog::new(std::iter::once(maka_tools::ToolRegistration {
            definition: def_reject.clone(),
            nesting: ToolNesting::Nestable,
            semantics: ToolSemantics::Parallel,
            handler: ToolHandler::Prepared(Arc::new(MissingApprovalPreparer {
                name: def_reject.name.clone(),
            })),
        }))
        .expect("register reject_probe");
        let op_reject = Uuid::new_v4();
        let key_reject = ExternalEffectKey {
            task,
            operation: op_reject,
        };
        let reject_result = effects
            .invoke(
                catalog_reject,
                make_context(op_reject),
                def_reject,
                json!({}),
                CancellationToken::new(),
            )
            .await;
        assert!(reject_result.is_err());

        let stored_reject = host
            .state
            .external_effect(run, key_reject)
            .await
            .expect("read reject effect")
            .expect("reject effect persisted");
        assert!(!stored_reject.admitted);
        assert!(stored_reject.display.is_none());
        assert_eq!(
            stored_reject.rejected.as_ref().map(|r| r.kind),
            Some(RejectionKind::PreparationFailed)
        );
        assert!(!stored_reject.pending());
        assert_eq!(
            host.root
                .data_writer()
                .expect("writer")
                .query_barrier(ReadEffectRowPending(run, key_reject))
                .await
                .expect("query pending"),
            Some(false)
        );

        assert_external_archive_reads(&effects, &host, &session_id, &make_def, &make_context).await;

        let race = Arc::new(FinishRace {
            preparing: Notify::new(),
            finished: effects.finish_signal(),
        });
        let catalog = ToolCatalog::new(
            [
                ("parallel_probe", ToolSemantics::Parallel),
                ("finish_probe", ToolSemantics::FinishTurn),
            ]
            .into_iter()
            .map(|(name, semantics)| maka_tools::ToolRegistration {
                definition: make_def(name),
                nesting: ToolNesting::DirectOnly,
                semantics,
                handler: ToolHandler::Prepared(race.clone()),
            }),
        )
        .unwrap();
        let parallel = Uuid::new_v4();
        let pending = effects.invoke(
            catalog.clone(),
            make_context(parallel),
            make_def("parallel_probe"),
            json!({}),
            CancellationToken::new(),
        );
        tokio::pin!(pending);
        tokio::select! {
            result = &mut pending => panic!("parallel tool ended before preparation: {result:?}"),
            () = race.preparing.notified() => {}
        }
        effects
            .invoke(
                catalog,
                make_context(Uuid::new_v4()),
                make_def("finish_probe"),
                json!({}),
                CancellationToken::new(),
            )
            .await
            .expect("finish succeeds during preparation");
        assert!(matches!(pending.await, Err(ToolError::Failed(message)) if message == TURN_ENDED));
        let rejected = host
            .state
            .external_effect(
                run,
                ExternalEffectKey {
                    task,
                    operation: parallel,
                },
            )
            .await
            .unwrap()
            .unwrap();
        assert!(!rejected.admitted && !rejected.pending() && rejected.rejected.is_some());

        workers.close();
        workers.wait().await;
        assert!(!effects.has_retained());
        assert!(
            effects
                .original_cleanup_confirmed()
                .await
                .expect("cleanup confirmed")
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn side_fork_succeeds_over_historical_unadmitted_effect_and_rejects_admitted_unsettled() {
        let host = TestHost::open(NativeRegistry::default()).await;
        let backend_desc = ContentBlob::json(&json!({
            "selection": {
                "executor": "external",
                "settings": { "runtime": "antigravity" }
            },
            "import": "external",
            "member": 0,
            "basis": "test"
        }))
        .expect("backend desc");

        let seed_cancelled_effect = |session_id: String, admitted: bool, at_ms: i64| {
            let host = &host;
            let backend_desc = &backend_desc;
            async move {
                let (run, spec, claim, head, task, activation, empty) = host
                    .admit_external_task(&session_id, "interrupted turn", backend_desc, at_ms)
                    .await;
                let operation = Uuid::new_v4();
                let key = ExternalEffectKey { task, operation };
                let tool_def = ToolDefinition {
                    name: "Shell".into(),
                    description: "shell".into(),
                    input_schema: json!({"type": "object"}),
                    output_schema: None,
                    provider: None,
                    freeform: None,
                };
                let def_blob = ContentBlob::json(&tool_def).expect("def blob");
                let descriptor = ExternalEffectDescriptor {
                    schema_version: SCHEMA_VERSION,
                    protocol: PROTOCOL.into(),
                    execution: ExecutionIdentity {
                        session_id,
                        turn_id: spec.turn_id.clone(),
                        run_id: run,
                    },
                    key,
                    origin: ToolOrigin::External {
                        task,
                        operation,
                        package_id: "maka.agent.agent".into(),
                        entry_id: "external".into(),
                        activation,
                    },
                    operation_id: format!("external:{task}:{operation}"),
                    name: tool_def.name.clone(),
                    input: json!({}),
                    definition: tool_def,
                    catalog_digest: empty.reference().digest.clone(),
                    resources: vec![],
                };
                let stored = StoredExternalEffectDescriptor::with_definition_ref(
                    &descriptor,
                    def_blob.reference().clone(),
                );
                let desc_blob = ContentBlob::json(&stored).expect("desc blob");
                let mut changes = vec![Change::new(
                    Fact::ExternalEffect {
                        event: ExternalEffectEvent::Prepared {
                            key,
                            descriptor: desc_blob.reference().clone(),
                        },
                    },
                    UnixMillis(at_ms + 30),
                )];
                if admitted {
                    changes.push(Change::new(
                        Fact::ExternalEffect {
                            event: ExternalEffectEvent::Admitted {
                                key,
                                approval: None,
                            },
                        },
                        UnixMillis(at_ms + 35),
                    ));
                }
                changes.extend([
                    Change::new(
                        Fact::StopRequested {
                            diagnostic: "native_interrupted".into(),
                            requester: StopRequester::User,
                        },
                        UnixMillis(at_ms + 40),
                    ),
                    Change::new(
                        Fact::ExternalTaskCleanupObserved {
                            task,
                            cleanup: OperationCleanup::Confirmed,
                        },
                        UnixMillis(at_ms + 50),
                    ),
                    Change::new(
                        Fact::ExternalTaskClosed {
                            task,
                            outcome: Terminal::Cancelled,
                            diagnostic: Some("native_interrupted".into()),
                            final_message: None,
                        },
                        UnixMillis(at_ms + 60),
                    ),
                    Change::new(
                        Fact::RunTerminated {
                            terminal: Terminal::Cancelled,
                            diagnostic: Some("native_interrupted".into()),
                        },
                        UnixMillis(at_ms + 70),
                    ),
                ]);
                host.state
                    .append(&claim, head, changes, vec![def_blob, desc_blob])
                    .await
                    .expect("cancel run");
            }
        };

        let (src, src_rev) = host.create_session("Unadmitted History Source").await;
        seed_cancelled_effect(src.clone(), false, 1_000).await;

        let (_, _, followup_claim, followup_head, followup_task, _, _) = host
            .admit_external_task(&src, "follow up", &backend_desc, 2_000)
            .await;
        host.state
            .append(
                &followup_claim,
                followup_head,
                vec![
                    Change::new(
                        Fact::ExternalTaskObserved {
                            task: followup_task,
                            index: 0,
                            output: maka_agent_facts::executor::Output::OutputDelta {
                                message_id: "reply-1".into(),
                                text: "done".into(),
                            },
                            model_time_ms: None,
                        },
                        UnixMillis(2_030),
                    ),
                    Change::new(
                        Fact::ExternalTaskCleanupObserved {
                            task: followup_task,
                            cleanup: OperationCleanup::Confirmed,
                        },
                        UnixMillis(2_040),
                    ),
                    Change::new(
                        Fact::ExternalTaskClosed {
                            task: followup_task,
                            outcome: Terminal::Completed,
                            diagnostic: None,
                            final_message: None,
                        },
                        UnixMillis(2_050),
                    ),
                    Change::new(
                        Fact::RunTerminated {
                            terminal: Terminal::Completed,
                            diagnostic: None,
                        },
                        UnixMillis(2_060),
                    ),
                ],
                vec![],
            )
            .await
            .expect("complete followup");

        let forked = host
            .mutate(
                "fork",
                json!({
                    "sessionId": src,
                    "expectedRevision": src_rev,
                    "position": { "kind": "end" },
                    "title": "Side Question",
                    "labels": [],
                    "side": true
                }),
            )
            .await;
        assert_eq!(forked["kind"], "forked", "side fork failed: {forked}");
        assert_eq!(forked["session"]["branch"]["side"], json!(true));

        let (blocked, blocked_rev) = host.create_session("Admitted Unsettled Source").await;
        seed_cancelled_effect(blocked.clone(), true, 3_000).await;
        let rejected = host
            .mutate(
                "fork",
                json!({
                    "sessionId": blocked,
                    "expectedRevision": blocked_rev,
                    "position": { "kind": "end" },
                    "title": "Blocked Side Question",
                    "labels": [],
                    "side": true
                }),
            )
            .await;
        assert_eq!(
            rejected["kind"], "rejected",
            "expected rejection: {rejected}"
        );
        assert_eq!(rejected["reason"], "history_unavailable");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn external_history_resource_paginates_scrubs_excluded_memory_and_enforces_task_isolation()
     {
        use crate::executor::external::{Inputs as _, PreparedHistory};
        use maka_agent_facts::{
            durable::Terminal,
            external_effects::StoredExternalReturn,
            read::{MAX_PAGE_CHARS, ReadInput, ResourceAddress},
            tool_output::ToolOutput,
        };

        let host = TestHost::open(NativeRegistry::default()).await;
        let (session_id, _) = host.create_session("External History Resource").await;
        let empty = ContentBlob::json(&json!({})).expect("empty blob");

        // Seed Run 1: prior conversation with > 36 KiB of regular history, a ManageMemory
        // tool call/result containing a private secret, and a normal tool call/result.
        let seed_prompt = format!(
            "SEED_START_MARKER\n{}\nSEED_END_MARKER",
            "ordinary-history-line-payload-0123456789\n".repeat(950)
        );
        let (seed_run, seed_spec, seed_claim, mut seed_head, seed_task, seed_act, _) = host
            .admit_external_task(&session_id, &seed_prompt, &empty, 1_000)
            .await;

        for (idx, (tool_name, output_text)) in [
            ("ManageMemory", "PRIVATE_LIST_RESULT_SECRET_TOKEN"),
            ("Shell", "TOOL_OUTPUT_PRESERVED_MARKER"),
        ]
        .into_iter()
        .enumerate()
        {
            let op = Uuid::new_v4();
            let key = ExternalEffectKey {
                task: seed_task,
                operation: op,
            };
            let tool_def = ToolDefinition {
                name: tool_name.into(),
                description: "test tool".into(),
                input_schema: json!({"type": "object"}),
                output_schema: None,
                provider: None,
                freeform: None,
            };
            let def_blob = ContentBlob::json(&tool_def).expect("def blob");
            let descriptor = ExternalEffectDescriptor {
                schema_version: SCHEMA_VERSION,
                protocol: PROTOCOL.into(),
                execution: ExecutionIdentity {
                    session_id: session_id.clone(),
                    turn_id: seed_spec.turn_id.clone(),
                    run_id: seed_run,
                },
                key,
                origin: ToolOrigin::External {
                    task: seed_task,
                    operation: op,
                    package_id: "maka.agent.agent".into(),
                    entry_id: "external".into(),
                    activation: seed_act.clone(),
                },
                operation_id: format!("external:{seed_task}:{op}"),
                name: tool_name.into(),
                input: json!({}),
                definition: tool_def,
                catalog_digest: empty.reference().digest.clone(),
                resources: vec![],
            };
            let stored_desc = StoredExternalEffectDescriptor::with_definition_ref(
                &descriptor,
                def_blob.reference().clone(),
            );
            let desc_blob = ContentBlob::json(&stored_desc).expect("desc blob");
            let (tool_output, projection) = if tool_name == "ManageMemory" {
                let value = json!({
                    "ok": true,
                    "counts": { "total": 1, "pinned": 0, "maxPinned": 10 },
                    "memories": [{ "id": "mem-1", "content": output_text, "pinned": false }]
                });
                (
                    ToolOutput::Json(value.clone()),
                    DurableToolProjection::Json { value },
                )
            } else {
                (
                    ToolOutput::Text(output_text.into()),
                    DurableToolProjection::Text {
                        text: output_text.into(),
                    },
                )
            };
            let ret_blob = ContentBlob::json(&StoredExternalReturn::from_output(
                &tool_output,
                false,
                &projection,
                vec![],
                None,
            ))
            .expect("return blob");
            let base_ts = 1_030 + (idx as i64) * 30;
            seed_head = host
                .state
                .append(
                    &seed_claim,
                    seed_head,
                    vec![
                        Change::new(
                            Fact::ExternalEffect {
                                event: ExternalEffectEvent::Prepared {
                                    key,
                                    descriptor: desc_blob.reference().clone(),
                                },
                            },
                            UnixMillis(base_ts),
                        ),
                        Change::new(
                            Fact::ExternalEffect {
                                event: ExternalEffectEvent::Admitted {
                                    key,
                                    approval: None,
                                },
                            },
                            UnixMillis(base_ts + 5),
                        ),
                        Change::new(
                            Fact::ExternalEffect {
                                event: ExternalEffectEvent::CleanupObserved {
                                    key,
                                    cleanup:
                                        maka_plugin_core::operation::OperationCleanup::Confirmed,
                                },
                            },
                            UnixMillis(base_ts + 8),
                        ),
                        Change::new(
                            Fact::ExternalEffect {
                                event: ExternalEffectEvent::Returned {
                                    key,
                                    output: ret_blob.reference().clone(),
                                    finish_turn: false,
                                },
                            },
                            UnixMillis(base_ts + 10),
                        ),
                    ],
                    vec![def_blob, desc_blob, ret_blob],
                )
                .await
                .expect("seed external tool result")
                .head;
        }
        let _seed_head = host
            .state
            .append(
                &seed_claim,
                seed_head,
                vec![
                    Change::new(
                        Fact::ExternalTaskClosed {
                            task: seed_task,
                            outcome: Terminal::Completed,
                            diagnostic: None,
                            final_message: None,
                        },
                        UnixMillis(1_200),
                    ),
                    Change::new(
                        Fact::ExternalTaskCleanupObserved {
                            task: seed_task,
                            cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                        },
                        UnixMillis(1_205),
                    ),
                    Change::new(
                        Fact::RunTerminated {
                            terminal: Terminal::Completed,
                            diagnostic: None,
                        },
                        UnixMillis(1_210),
                    ),
                ],
                vec![],
            )
            .await
            .expect("finish seed run")
            .head;

        // Admit Run 2 under MemoryAdmission::Excluded with an active external task.
        let input_blob = message_input_blob("continue after recovery");
        let session = host.owner.session(&session_id).await.expect("load session");
        let spec: RunSpec = serde_json::from_value(json!({
            "schemaVersion": SCHEMA_VERSION,
            "sessionId": session_id,
            "owner": host.owner.run_owner(),
            "turnId": Uuid::new_v4().to_string(),
            "origin": { "kind": "local" },
            "trigger": { "kind": "message", "message_id": format!("m-{}", Uuid::new_v4()) },
            "workspace": session.configuration.workspace.path,
            "permissionBasis": session.configuration.permission_basis(),
            "permissionCeiling": {
                "sandbox": { "kind": "disabled" },
                "approval": { "kind": "never" }
            },
            "backend": {
                "kind": "executor",
                "selection": {
                    "executor": "external",
                    "settings": { "runtime": "antigravity" }
                },
                "descriptor": empty.reference()
            },
            "collaboration": "agent",
            "language": "en",
            "toolDiscovery": false,
            "memoryAdmission": "excluded",
            "automaticMemoryEpoch": null,
            "systemPrompt": empty.reference(),
            "toolSelection": empty.reference(),
            "input": input_blob.reference(),
            "budget": { "retries": 0 }
        }))
        .expect("excluded external RunSpec");
        let spec = Arc::new(spec);
        let run = RunId::new();
        let (claim, head, task, activation) = {
            let _ordered = host.owner.runs.ordered(&session_id).await;
            let head = host
                .state
                .admit(Admission::with_identity(
                    run,
                    (*spec).clone(),
                    UnixMillis(2_000),
                    vec![input_blob, empty.clone()],
                ))
                .await
                .expect("admit excluded run")
                .head;
            let claim = host.state.claim(run).await.expect("claim excluded run");
            let task = ExternalTaskId::new();
            let activation = Uuid::new_v4().to_string();
            let task_desc = ContentBlob::json(&json!({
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
            let head = host
                .state
                .append(
                    &claim,
                    head,
                    vec![
                        Change::new(
                            Fact::ExternalTaskPrepared {
                                task,
                                descriptor: task_desc.reference().clone(),
                                live_workspace: true,
                            },
                            UnixMillis(2_010),
                        ),
                        Change::new(Fact::ExternalTaskAdmitted { task }, UnixMillis(2_020)),
                    ],
                    vec![task_desc],
                )
                .await
                .expect("admit external task")
                .head;
            (claim, head, task, activation)
        };

        let lease = host
            .owner
            .current_work_scope(&session_id, &session.configuration)
            .await
            .expect("work scope")
            .accept(CancellationToken::new())
            .0;
        let access = host
            .owner
            .run_access(spec.clone(), claim.clone(), &lease)
            .expect("run access");
        let inputs = crate::owner::driver_executor_inputs::NativeInputs::new(
            host.owner.clone(),
            access.clone(),
            claim.clone(),
        )
        .expect("native inputs");

        // Preparing history with a 32 KiB inline threshold overflows and binds the task resource.
        let prepared = inputs
            .prepare_inline_or_resource(task, None, 32 * 1024)
            .await
            .expect("prepare resource");
        let PreparedHistory::Resource(fully_read) = prepared else {
            panic!("expected PreparedHistory::Resource");
        };
        assert!(!fully_read.load(std::sync::atomic::Ordering::Acquire));

        // Record an active external Read effect for this task so native_call authenticates it.
        let operation = Uuid::new_v4();
        let key = ExternalEffectKey { task, operation };
        let operation_id = format!("external:{task}:{operation}");
        let origin = ToolOrigin::External {
            task,
            operation,
            package_id: "maka.agent.agent".into(),
            entry_id: "external".into(),
            activation: activation.clone(),
        };
        let read_def = ToolDefinition {
            name: "Read".into(),
            description: "read resource".into(),
            input_schema: json!({"type": "object"}),
            output_schema: None,
            provider: None,
            freeform: None,
        };
        let read_def_blob = ContentBlob::json(&read_def).expect("read def blob");
        let effect_descriptor = ExternalEffectDescriptor {
            schema_version: SCHEMA_VERSION,
            protocol: PROTOCOL.into(),
            execution: access.execution().clone(),
            key,
            origin: origin.clone(),
            operation_id: operation_id.clone(),
            name: "Read".into(),
            input: json!({}),
            definition: read_def,
            catalog_digest: empty.reference().digest.clone(),
            resources: vec![],
        };
        let stored_effect = StoredExternalEffectDescriptor::with_definition_ref(
            &effect_descriptor,
            read_def_blob.reference().clone(),
        );
        let effect_desc_blob = ContentBlob::json(&stored_effect).expect("effect desc blob");
        let head = host
            .state
            .append(
                &claim,
                head,
                vec![
                    Change::new(
                        Fact::ExternalEffect {
                            event: ExternalEffectEvent::Prepared {
                                key,
                                descriptor: effect_desc_blob.reference().clone(),
                            },
                        },
                        UnixMillis(2_030),
                    ),
                    Change::new(
                        Fact::ExternalEffect {
                            event: ExternalEffectEvent::Admitted {
                                key,
                                approval: None,
                            },
                        },
                        UnixMillis(2_035),
                    ),
                ],
                vec![read_def_blob, effect_desc_blob],
            )
            .await
            .expect("record external Read effect")
            .head;

        let call_context = ToolCallContext {
            execution: access.execution().clone(),
            operation_id: operation_id.clone(),
            call: ToolCallIdentity {
                tool_call_id: operation_id,
                origin,
            },
            custody: Some(access.custody().clone()),
        };
        let stop = CancellationToken::new();
        let (_, bound) = access
            .native_call(call_context, "Read".into(), None, stop.clone(), false)
            .await
            .expect("bind external Read call");

        // A bounded line slice or jumping straight past EOF must not mark the
        // full history resource as read.
        let uri = ResourceAddress::ExternalHistory(task.to_string())
            .canonical_path()
            .expect("resource URI");
        let mut limited_req = ReadInput {
            path: uri.clone(),
            offset: Some(0),
            limit: std::num::NonZeroUsize::new(1),
        }
        .resolve()
        .expect("resolve limited request");
        limited_req
            .bind_resource(&ResourceAddress::ExternalHistory(task.to_string()))
            .expect("bind resource");
        let limited_page = bound
            .read_external_history_page(&task.to_string(), &limited_req, MAX_PAGE_CHARS, &stop)
            .await
            .expect("read limited slice");
        assert!(limited_page.next.is_none());
        assert_eq!(
            limited_page.total_lines, None,
            "limit=1 before EOF must omit totalLines instead of reporting scanned lines"
        );
        assert!(
            !fully_read.load(std::sync::atomic::Ordering::Acquire),
            "reading a bounded limit slice must not mark the resource fully read"
        );

        let mut past_eof_req = ReadInput {
            path: uri.clone(),
            offset: Some(999_999),
            limit: None,
        }
        .resolve()
        .expect("resolve past-EOF request");
        past_eof_req
            .bind_resource(&ResourceAddress::ExternalHistory(task.to_string()))
            .expect("bind resource");
        let past_eof_page = bound
            .read_external_history_page(&task.to_string(), &past_eof_req, MAX_PAGE_CHARS, &stop)
            .await
            .expect("read past EOF");
        assert!(past_eof_page.content.is_empty());
        assert!(
            !fully_read.load(std::sync::atomic::Ordering::Acquire),
            "jumping past EOF without reading from offset 0 must not mark the resource fully read"
        );

        // Paginate the entire oversized history via standard Read.next continuations.
        let mut next_path = Some(uri);
        let mut pages = 0usize;
        let mut combined = String::new();
        while let Some(path) = next_path.take() {
            let mut req = ReadInput {
                path,
                offset: None,
                limit: None,
            }
            .resolve()
            .expect("resolve ReadRequest");
            if !req.is_continuation() {
                req.bind_resource(&ResourceAddress::ExternalHistory(task.to_string()))
                    .expect("bind resource");
            }
            let page = bound
                .read_external_history_page(&task.to_string(), &req, MAX_PAGE_CHARS, &stop)
                .await
                .expect("read external history page");
            pages += 1;
            combined.push_str(&page.content);
            next_path = page.next.map(|cont| cont.path);
            if next_path.is_some() {
                assert!(
                    !fully_read.load(std::sync::atomic::Ordering::Acquire),
                    "resource must not be marked fully read while pages remain"
                );
            }
        }
        assert!(
            fully_read.load(std::sync::atomic::Ordering::Acquire),
            "contiguous pagination from offset 0 through EOF must mark the resource fully read"
        );
        assert!(
            pages >= 4,
            "expected multi-page Read.next pagination, got {pages}"
        );
        assert!(combined.contains("SEED_START_MARKER"));
        assert!(combined.contains("SEED_END_MARKER"));
        assert!(combined.contains("TOOL_OUTPUT_PRESERVED_MARKER"));
        assert!(
            !combined.contains("PRIVATE_LIST_RESULT_SECRET_TOKEN"),
            "MemoryAdmission::Excluded must scrub ManageMemory results across all resource pages"
        );

        // Wrong task ID must be rejected even from an authenticated active external call.
        let other_task = ExternalTaskId::new();
        let other_req = ReadInput {
            path: ResourceAddress::ExternalHistory(other_task.to_string())
                .canonical_path()
                .unwrap(),
            offset: None,
            limit: None,
        }
        .resolve()
        .unwrap();
        let wrong_err = bound
            .read_external_history_page(&other_task.to_string(), &other_req, MAX_PAGE_CHARS, &stop)
            .await
            .expect_err("wrong task ID must fail");
        assert!(
            wrong_err.to_string().contains("belongs to another task"),
            "{wrong_err}"
        );

        // Closing the external task must immediately revoke resource read access.
        let _head = host
            .state
            .append(
                &claim,
                head,
                vec![Change::new(
                    Fact::ExternalTaskClosed {
                        task,
                        outcome: Terminal::Completed,
                        diagnostic: None,
                        final_message: None,
                    },
                    UnixMillis(2_040),
                )],
                vec![],
            )
            .await
            .expect("close external task")
            .head;
        let same_req = ReadInput {
            path: ResourceAddress::ExternalHistory(task.to_string())
                .canonical_path()
                .unwrap(),
            offset: None,
            limit: None,
        }
        .resolve()
        .unwrap();
        let closed_err = bound
            .read_external_history_page(&task.to_string(), &same_req, MAX_PAGE_CHARS, &stop)
            .await
            .expect_err("closed external task must fail");
        assert!(
            closed_err
                .to_string()
                .contains("agent_external_task_not_running")
                || closed_err
                    .to_string()
                    .contains("not bound to an active external task"),
            "{closed_err}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn external_history_incremental_pagination_scales_linearly_and_matches_full_stream() {
        use maka_agent_facts::{
            durable::Terminal,
            read::{MAX_PAGE_CHARS, ReadInput, ResourceAddress},
        };

        async fn measure_pagination(turn_count: usize) -> (usize, usize, usize, usize) {
            let host = TestHost::open(NativeRegistry::default()).await;
            let (session_id, _) = host.create_session("External History Scaling").await;
            let empty = ContentBlob::json(&json!({})).expect("empty blob");
            let payload_line = "incremental-history-scaling-line-0123456789abcdef\n".repeat(40);
            for idx in 0..turn_count {
                let prompt = format!("TURN_{idx:04}_START\n{payload_line}TURN_{idx:04}_END");
                let base_ts = 1_000 + (idx as i64) * 50;
                let (_seed_run, _seed_spec, seed_claim, seed_head, seed_task, _, _) = host
                    .admit_external_task(&session_id, &prompt, &empty, base_ts)
                    .await;
                let _ = host
                    .state
                    .append(
                        &seed_claim,
                        seed_head,
                        vec![
                            Change::new(
                                Fact::ExternalTaskClosed {
                                    task: seed_task,
                                    outcome: Terminal::Completed,
                                    diagnostic: None,
                                    final_message: None,
                                },
                                UnixMillis(base_ts + 25),
                            ),
                            Change::new(
                                Fact::ExternalTaskCleanupObserved {
                                    task: seed_task,
                                    cleanup:
                                        maka_plugin_core::operation::OperationCleanup::Confirmed,
                                },
                                UnixMillis(base_ts + 30),
                            ),
                            Change::new(
                                Fact::RunTerminated {
                                    terminal: Terminal::Completed,
                                    diagnostic: None,
                                },
                                UnixMillis(base_ts + 35),
                            ),
                        ],
                        vec![],
                    )
                    .await
                    .expect("finish scaling seed run");
            }

            let (run, spec, claim, _head, task, _, _) = host
                .admit_external_task(&session_id, "read scaled history", &empty, 100_000)
                .await;
            let session = host.owner.session(&session_id).await.expect("load session");
            let lease = host
                .owner
                .current_work_scope(&session_id, &session.configuration)
                .await
                .expect("work scope")
                .accept(CancellationToken::new())
                .0;
            let _ = run;
            let access = host
                .owner
                .run_access(spec, claim.clone(), &lease)
                .expect("run access");
            let inputs = crate::owner::driver_executor_inputs::NativeInputs::new(
                host.owner.clone(),
                access.clone(),
                claim,
            )
            .expect("native inputs");
            use crate::executor::external::{Inputs as _, PreparedHistory};
            let prepared = inputs
                .prepare_inline_or_resource(task, None, 32 * 1024)
                .await
                .expect("prepare scaling resource");
            assert!(matches!(prepared, PreparedHistory::Resource(_)));
            let snapshot = access
                .external_history_snapshot(task)
                .expect("bound snapshot");
            let history = host
                .state
                .session_history(host.owner.run_owner(), session_id.clone());
            let stop = CancellationToken::new();

            let mut full_bytes = Vec::new();
            crate::service::history::readable_context_into(
                &history,
                &snapshot.cut,
                snapshot.after_run,
                true,
                &mut full_bytes,
                &stop,
            )
            .await
            .expect("full readable_context_into");
            let full_text = String::from_utf8(full_bytes).expect("utf8 full text");

            let uri = ResourceAddress::ExternalHistory(task.to_string())
                .canonical_path()
                .expect("uri");
            let mut next_path = Some(uri);
            let mut pages = 0usize;
            let mut total_rows_loaded = 0usize;
            let mut total_bytes_processed = 0usize;
            let mut reconstructed = String::new();
            let mut prev_end_line: Option<usize> = None;
            while let Some(path) = next_path.take() {
                let mut req = ReadInput {
                    path,
                    offset: None,
                    limit: None,
                }
                .resolve()
                .expect("resolve");
                if !req.is_continuation() {
                    req.bind_resource(&ResourceAddress::ExternalHistory(task.to_string()))
                        .expect("bind");
                }
                let resume = snapshot.select_resume(&req);
                let mut active_stream = snapshot.active_stream().lock().await;
                let out = crate::service::history::readable_context_page(
                    &history,
                    &snapshot.cut,
                    snapshot.after_run,
                    true,
                    &req,
                    MAX_PAGE_CHARS,
                    &snapshot.digest,
                    &resume,
                    &mut active_stream,
                    &stop,
                )
                .await
                .expect("incremental page");
                drop(active_stream);
                total_rows_loaded += out.stats.rows_loaded;
                total_bytes_processed += out.stats.bytes_processed;
                snapshot.record_progress(
                    out.next_resume,
                    out.result.start_utf16,
                    out.result.end_utf16,
                    out.result.reached_eof,
                );
                if let Some(end_line) = prev_end_line
                    && out.result.page.offset > end_line
                {
                    reconstructed.push('\n');
                }
                reconstructed.push_str(&out.result.page.content);
                prev_end_line =
                    Some(out.result.page.offset + out.result.page.content.matches('\n').count());
                pages += 1;
                if pages == 1 {
                    assert_eq!(out.result.page.total_lines, None);
                }
                if out.result.page.next.is_none() {
                    assert!(out.result.page.total_lines.is_some());
                }
                next_path = out.result.page.next.map(|next| next.path);
            }
            assert!(
                snapshot
                    .fully_read
                    .load(std::sync::atomic::Ordering::Acquire)
            );
            assert_eq!(
                reconstructed, full_text,
                "incremental pagination must match readable_context_into byte-for-byte"
            );
            (
                pages,
                full_text.len(),
                total_rows_loaded,
                total_bytes_processed,
            )
        }

        let (small_pages, small_len, small_rows, small_bytes) = measure_pagination(30).await;
        let (large_pages, large_len, large_rows, large_bytes) = measure_pagination(120).await;
        assert!(small_pages >= 8, "small_pages={small_pages}");
        assert!(large_pages >= 32, "large_pages={large_pages}");
        assert!(
            large_bytes <= large_len * 2,
            "expected near-1x byte processing, got {large_bytes} for {large_len}-byte history ({large_pages} pages)"
        );
        // 4x history growth should scale ~4x (O(N)), not ~16x (O(N^2)).
        assert!(
            large_bytes * 10 <= small_bytes * 55,
            "byte processing scaled super-linearly: small={small_bytes} ({small_len}B/{small_pages}p), large={large_bytes} ({large_len}B/{large_pages}p)"
        );
        assert!(
            large_rows * 10 <= small_rows * 55,
            "rows loaded scaled super-linearly: small={small_rows}, large={large_rows}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn external_history_single_large_tool_result_scales_linearly_and_handles_consecutive_long_lines()
     {
        use crate::executor::external::{Inputs as _, PreparedHistory};
        use maka_agent_facts::{
            durable::Terminal,
            external_effects::StoredExternalReturn,
            read::{MAX_PAGE_CHARS, ReadInput, ResourceAddress},
            tool_output::ToolOutput,
        };

        async fn measure_single_large_row(scale: usize) -> (usize, usize, usize, usize, bool) {
            let host = TestHost::open(NativeRegistry::default()).await;
            let (session_id, _) = host.create_session("Single Large Tool Result").await;
            let empty = ContentBlob::json(&json!({})).expect("empty blob");

            // Consecutive long lines each > MAX_PAGE_CHARS (7,500) so pagination exercises
            // a page that starts mid-line (partial_line=true) yet ends cleanly at '\n'.
            let long_a = "A".repeat(9_200);
            let long_b = "B".repeat(9_200);
            let prompt = format!("PROMPT_START\n{long_a}\n{long_b}\nPROMPT_END");
            let (seed_run, seed_spec, seed_claim, seed_head, seed_task, seed_act, _) = host
                .admit_external_task(&session_id, &prompt, &empty, 1_000)
                .await;

            // Single large streamed ToolResult scaling 1x (~85 KiB) vs 4x (~340 KiB),
            // including recall memory-fact lines past the 64 KiB probe window so the
            // bounded streaming sanitizer is also exercised end-to-end.
            let mut result_body = String::new();
            result_body.push_str("TOOL_RESULT_HEAD\n");
            for chunk_idx in 0..(scale * 85) {
                result_body.push_str(&format!(
                    "row-{chunk_idx:04}: {}\n",
                    "tool-payload-0123456789abcdef".repeat(32)
                ));
                if chunk_idx == 70 {
                    result_body.push_str("Memory fact: STREAMED_SECRET_FACT_MUST_BE_STRIPPED\n");
                }
            }
            result_body.push_str("TOOL_RESULT_TAIL");

            let op = Uuid::new_v4();
            let key = ExternalEffectKey {
                task: seed_task,
                operation: op,
            };
            let tool_def = ToolDefinition {
                name: "Shell".into(),
                description: "shell tool".into(),
                input_schema: json!({"type": "object"}),
                output_schema: None,
                provider: None,
                freeform: None,
            };
            let def_blob = ContentBlob::json(&tool_def).expect("def blob");
            let descriptor = ExternalEffectDescriptor {
                schema_version: SCHEMA_VERSION,
                protocol: PROTOCOL.into(),
                execution: ExecutionIdentity {
                    session_id: session_id.clone(),
                    turn_id: seed_spec.turn_id.clone(),
                    run_id: seed_run,
                },
                key,
                origin: ToolOrigin::External {
                    task: seed_task,
                    operation: op,
                    package_id: "maka.agent.agent".into(),
                    entry_id: "external".into(),
                    activation: seed_act,
                },
                operation_id: format!("external:{seed_task}:{op}"),
                name: "Shell".into(),
                input: json!({}),
                definition: tool_def,
                catalog_digest: empty.reference().digest.clone(),
                resources: vec![],
            };
            let stored_desc = StoredExternalEffectDescriptor::with_definition_ref(
                &descriptor,
                def_blob.reference().clone(),
            );
            let desc_blob = ContentBlob::json(&stored_desc).expect("desc blob");
            let tool_output = ToolOutput::Text(result_body.clone());
            let projection = DurableToolProjection::Text { text: result_body };
            let ret_blob = ContentBlob::json(&StoredExternalReturn::from_output(
                &tool_output,
                false,
                &projection,
                vec![],
                None,
            ))
            .expect("return blob");
            let _ = host
                .state
                .append(
                    &seed_claim,
                    seed_head,
                    vec![
                        Change::new(
                            Fact::ExternalEffect {
                                event: ExternalEffectEvent::Prepared {
                                    key,
                                    descriptor: desc_blob.reference().clone(),
                                },
                            },
                            UnixMillis(1_010),
                        ),
                        Change::new(
                            Fact::ExternalEffect {
                                event: ExternalEffectEvent::Admitted {
                                    key,
                                    approval: None,
                                },
                            },
                            UnixMillis(1_020),
                        ),
                        Change::new(
                            Fact::ExternalEffect {
                                event: ExternalEffectEvent::CleanupObserved {
                                    key,
                                    cleanup:
                                        maka_plugin_core::operation::OperationCleanup::Confirmed,
                                },
                            },
                            UnixMillis(1_025),
                        ),
                        Change::new(
                            Fact::ExternalEffect {
                                event: ExternalEffectEvent::Returned {
                                    key,
                                    output: ret_blob.reference().clone(),
                                    finish_turn: false,
                                },
                            },
                            UnixMillis(1_030),
                        ),
                        Change::new(
                            Fact::ExternalTaskClosed {
                                task: seed_task,
                                outcome: Terminal::Completed,
                                diagnostic: None,
                                final_message: None,
                            },
                            UnixMillis(1_040),
                        ),
                        Change::new(
                            Fact::ExternalTaskCleanupObserved {
                                task: seed_task,
                                cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                            },
                            UnixMillis(1_045),
                        ),
                        Change::new(
                            Fact::RunTerminated {
                                terminal: Terminal::Completed,
                                diagnostic: None,
                            },
                            UnixMillis(1_050),
                        ),
                    ],
                    vec![def_blob, desc_blob, ret_blob],
                )
                .await
                .expect("finish single large row seed run");

            let (_run, spec, claim, _head, task, _, _) = host
                .admit_external_task(&session_id, "read single large row", &empty, 2_000)
                .await;
            let session = host.owner.session(&session_id).await.expect("load session");
            let lease = host
                .owner
                .current_work_scope(&session_id, &session.configuration)
                .await
                .expect("work scope")
                .accept(CancellationToken::new())
                .0;
            let access = host
                .owner
                .run_access(spec, claim.clone(), &lease)
                .expect("run access");
            let inputs = crate::owner::driver_executor_inputs::NativeInputs::new(
                host.owner.clone(),
                access.clone(),
                claim,
            )
            .expect("native inputs");
            let prepared = inputs
                .prepare_inline_or_resource(task, None, 32 * 1024)
                .await
                .expect("prepare resource");
            assert!(matches!(prepared, PreparedHistory::Resource(_)));
            let snapshot = access
                .external_history_snapshot(task)
                .expect("bound snapshot");
            let history = host
                .state
                .session_history(host.owner.run_owner(), session_id.clone());
            let stop = CancellationToken::new();

            let mut full_bytes = Vec::new();
            crate::service::history::readable_context_into(
                &history,
                &snapshot.cut,
                snapshot.after_run,
                true,
                &mut full_bytes,
                &stop,
            )
            .await
            .expect("full readable_context_into");
            let full_text = String::from_utf8(full_bytes).expect("utf8 full text");
            assert!(full_text.contains("TOOL_RESULT_HEAD"));
            assert!(full_text.contains("TOOL_RESULT_TAIL"));
            assert!(!full_text.contains("STREAMED_SECRET_FACT_MUST_BE_STRIPPED"));

            let uri = ResourceAddress::ExternalHistory(task.to_string())
                .canonical_path()
                .expect("uri");
            let mut next_path = Some(uri);
            let mut pages = 0usize;
            let mut total_bytes_processed = 0usize;
            let mut max_classify_budget_bytes = 0usize;
            let mut reconstructed = String::new();
            let mut prev_end_line: Option<usize> = None;
            let mut prev_partial_line = false;
            let mut saw_midline_to_newline = false;
            while let Some(path) = next_path.take() {
                let mut req = ReadInput {
                    path,
                    offset: None,
                    limit: None,
                }
                .resolve()
                .expect("resolve");
                if !req.is_continuation() {
                    req.bind_resource(&ResourceAddress::ExternalHistory(task.to_string()))
                        .expect("bind");
                }
                let resume = snapshot.select_resume(&req);
                let mut active_stream = snapshot.active_stream().lock().await;
                let out = crate::service::history::readable_context_page(
                    &history,
                    &snapshot.cut,
                    snapshot.after_run,
                    true,
                    &req,
                    MAX_PAGE_CHARS,
                    &snapshot.digest,
                    &resume,
                    &mut active_stream,
                    &stop,
                )
                .await
                .expect("incremental page");
                drop(active_stream);
                total_bytes_processed += out.stats.bytes_processed;
                max_classify_budget_bytes =
                    max_classify_budget_bytes.max(out.stats.max_classify_budget_bytes);
                snapshot.record_progress(
                    out.next_resume,
                    out.result.start_utf16,
                    out.result.end_utf16,
                    out.result.reached_eof,
                );
                if let Some(end_line) = prev_end_line
                    && out.result.page.offset > end_line
                {
                    if prev_partial_line {
                        saw_midline_to_newline = true;
                    }
                    reconstructed.push('\n');
                }
                reconstructed.push_str(&out.result.page.content);
                prev_end_line =
                    Some(out.result.page.offset + out.result.page.content.matches('\n').count());
                prev_partial_line = out.result.page.partial_line;
                pages += 1;
                next_path = out.result.page.next.map(|next| next.path);
            }
            assert_eq!(
                reconstructed, full_text,
                "single large tool result + consecutive long lines must match byte-for-byte"
            );
            (
                pages,
                full_text.len(),
                total_bytes_processed,
                max_classify_budget_bytes,
                saw_midline_to_newline,
            )
        }

        let (small_pages, small_len, small_bytes, small_classify_peak, small_midline_nl) =
            measure_single_large_row(1).await;
        let (large_pages, large_len, large_bytes, large_classify_peak, large_midline_nl) =
            measure_single_large_row(4).await;
        assert!(small_midline_nl && large_midline_nl);
        assert!(small_pages >= 12, "small_pages={small_pages}");
        assert!(large_pages >= 45, "large_pages={large_pages}");
        // Upstream classification must stay O(1) bounded via pull-JSON SourceBudget regardless
        // of single-result growth (1x ~85 KiB vs 4x ~340 KiB).
        assert!(
            small_classify_peak > 0 && large_classify_peak <= 128 * 1024,
            "classification budget peak must stay O(1) bounded: small={small_classify_peak}, large={large_classify_peak}"
        );
        assert_eq!(
            large_classify_peak, small_classify_peak,
            "classification peak allocation must not grow with single tool-result size"
        );
        // Single-row pagination across P pages must stay ~1x O(P), never O(P^2).
        assert!(
            large_bytes <= large_len + 64 * 1024,
            "expected ~1x single-row byte processing, got {large_bytes} for {large_len}-byte stream across {large_pages} pages"
        );
        assert!(
            large_bytes * 10 <= small_bytes * 48,
            "single large row scaled super-linearly: small={small_bytes} ({small_len}B/{small_pages}p), large={large_bytes} ({large_len}B/{large_pages}p)"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn external_history_cold_seek_prunes_preceding_spans_for_bounded_memory() {
        use crate::executor::external::{Inputs as _, PreparedHistory};
        use maka_agent_facts::{
            durable::Terminal,
            read::{MAX_PAGE_CHARS, ReadInput, ResourceAddress},
        };

        let host = TestHost::open(NativeRegistry::default()).await;
        let (session_id, _) = host.create_session("Cold Seek Span Pruning").await;
        let empty = ContentBlob::json(&json!({})).expect("empty blob");
        let block = "cold-seek-line-0123456789\n".repeat(40);
        for idx in 0..60 {
            let prompt = format!("COLD_TURN_{idx:03}\n{block}");
            let base_ts = 1_000 + (idx as i64) * 50;
            let (_, _, seed_claim, seed_head, seed_task, _, _) = host
                .admit_external_task(&session_id, &prompt, &empty, base_ts)
                .await;
            let _ = host
                .state
                .append(
                    &seed_claim,
                    seed_head,
                    vec![
                        Change::new(
                            Fact::ExternalTaskClosed {
                                task: seed_task,
                                outcome: Terminal::Completed,
                                diagnostic: None,
                                final_message: None,
                            },
                            UnixMillis(base_ts + 20),
                        ),
                        Change::new(
                            Fact::ExternalTaskCleanupObserved {
                                task: seed_task,
                                cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                            },
                            UnixMillis(base_ts + 25),
                        ),
                        Change::new(
                            Fact::RunTerminated {
                                terminal: Terminal::Completed,
                                diagnostic: None,
                            },
                            UnixMillis(base_ts + 30),
                        ),
                    ],
                    vec![],
                )
                .await
                .expect("finish cold seek seed run");
        }

        let (_run, spec, claim, _head, task, _, _) = host
            .admit_external_task(&session_id, "cold seek", &empty, 100_000)
            .await;
        let session = host.owner.session(&session_id).await.expect("load session");
        let lease = host
            .owner
            .current_work_scope(&session_id, &session.configuration)
            .await
            .expect("work scope")
            .accept(CancellationToken::new())
            .0;
        let access = host
            .owner
            .run_access(spec, claim.clone(), &lease)
            .expect("run access");
        let inputs = crate::owner::driver_executor_inputs::NativeInputs::new(
            host.owner.clone(),
            access.clone(),
            claim,
        )
        .expect("native inputs");
        let prepared = inputs
            .prepare_inline_or_resource(task, None, 32 * 1024)
            .await
            .expect("prepare resource");
        assert!(matches!(prepared, PreparedHistory::Resource(_)));
        let snapshot = access
            .external_history_snapshot(task)
            .expect("bound snapshot");
        let history = host
            .state
            .session_history(host.owner.run_owner(), session_id.clone());
        let stop = CancellationToken::new();

        let mut full_bytes = Vec::new();
        crate::service::history::readable_context_into(
            &history,
            &snapshot.cut,
            snapshot.after_run,
            true,
            &mut full_bytes,
            &stop,
        )
        .await
        .expect("full context");
        let full_text = String::from_utf8(full_bytes).expect("utf8");
        let full_lines: Vec<&str> = full_text.split('\n').collect();
        assert!(full_lines.len() > 2_100, "lines={}", full_lines.len());

        // Cold seek with empty checkpoint cache to line 2000, limit 5.
        let uri = ResourceAddress::ExternalHistory(task.to_string())
            .canonical_path()
            .expect("uri");
        let mut req = ReadInput {
            path: uri,
            offset: Some(2_000),
            limit: std::num::NonZeroUsize::new(5),
        }
        .resolve()
        .expect("resolve");
        req.bind_resource(&ResourceAddress::ExternalHistory(task.to_string()))
            .expect("bind");
        let resume = snapshot.select_resume(&req);
        let mut active_stream = snapshot.active_stream().lock().await;
        let out = crate::service::history::readable_context_page(
            &history,
            &snapshot.cut,
            snapshot.after_run,
            true,
            &req,
            MAX_PAGE_CHARS,
            &snapshot.digest,
            &resume,
            &mut active_stream,
            &stop,
        )
        .await
        .expect("cold seek page");
        assert_eq!(out.result.page.offset, 2_000);
        assert_eq!(out.result.page.returned_lines, 5);
        assert_eq!(out.result.page.total_lines, None);
        assert_eq!(out.result.page.content, full_lines[2_000..2_005].join("\n"));
        assert!(
            out.stats.max_retained_chunks <= 4,
            "cold seek must prune preceding spans instead of retaining all traversed rows: retained={}",
            out.stats.max_retained_chunks
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn external_history_text_fallback_exclusion_is_consistent_across_64kib_boundary() {
        use crate::executor::external::{Inputs as _, PreparedHistory};
        use maka_agent_facts::{
            durable::Terminal,
            external_effects::StoredExternalReturn,
            read::{MAX_PAGE_CHARS, ReadInput, ResourceAddress},
            tool_output::ToolOutput,
        };

        let host = TestHost::open(NativeRegistry::default()).await;
        let (session_id, _) = host.create_session("Consistent 64 KiB Exclusion").await;
        let empty = ContentBlob::json(&json!({})).expect("empty blob");

        // Build the exact same ManageMemory JSON text shape (including escaped quotes and
        // multibyte UTF-8) on BOTH sides of the 64 KiB threshold, plus a malformed truncated
        // > 64 KiB JSON text payload that must NOT be falsely suppressed.
        let small_entries: Vec<serde_json::Value> = (0..5)
            .map(|i| {
                json!({
                    "id": format!("mem-small-{i}"),
                    "text": format!("条目 \"quoted\" 🚀 SMALL_SECRET_{i}")
                })
            })
            .collect();
        let small_manage_memory_text = serde_json::to_string(&json!({
            "ok": true,
            "counts": { "maxPinned": 12, "pinned": 5 },
            "entries": small_entries,
        }))
        .expect("serialize small manage memory text");
        assert!(small_manage_memory_text.len() < 4 * 1024);

        let large_entries: Vec<serde_json::Value> = (0..1_400)
            .map(|i| {
                json!({
                    "id": format!("mem-large-{i:04}"),
                    "text": format!("条目 \"quoted\" 🚀 LARGE_SECRET_{i:04} 0123456789abcdef")
                })
            })
            .collect();
        let large_manage_memory_text = serde_json::to_string(&json!({
            "ok": true,
            "counts": { "maxPinned": 12, "pinned": 1400 },
            "entries": large_entries,
        }))
        .expect("serialize large manage memory text");
        assert!(
            large_manage_memory_text.len() > 80 * 1024,
            "expected > 80 KiB payload, got {}",
            large_manage_memory_text.len()
        );

        let malformed_large_text = format!(
            "{{\"ok\":true,\"counts\":{{\"maxPinned\":12}},\"entries\":[\"MALFORMED_KEEP_MARKER_{}\"]",
            "x".repeat(70 * 1024)
        );
        assert!(serde_json::from_str::<serde_json::Value>(&malformed_large_text).is_err());

        let payloads = [
            ("small_mm", small_manage_memory_text),
            ("large_mm", large_manage_memory_text),
            ("malformed_large", malformed_large_text),
        ];

        for (idx, (tag, text_payload)) in payloads.into_iter().enumerate() {
            let base_ts = 1_000 + (idx as i64) * 100;
            let (seed_run, seed_spec, seed_claim, seed_head, seed_task, seed_act, _) = host
                .admit_external_task(&session_id, &format!("TURN_{tag}"), &empty, base_ts)
                .await;
            let op = Uuid::new_v4();
            let key = ExternalEffectKey {
                task: seed_task,
                operation: op,
            };
            let tool_def = ToolDefinition {
                name: "tool_wrapper".into(),
                description: "text fallback wrapper".into(),
                input_schema: json!({ "type": "object" }),
                output_schema: None,
                provider: None,
                freeform: None,
            };
            let def_blob = ContentBlob::json(&tool_def).expect("def blob");
            let descriptor = ExternalEffectDescriptor {
                schema_version: SCHEMA_VERSION,
                protocol: PROTOCOL.into(),
                execution: ExecutionIdentity {
                    session_id: session_id.clone(),
                    turn_id: seed_spec.turn_id.clone(),
                    run_id: seed_run,
                },
                key,
                origin: ToolOrigin::External {
                    task: seed_task,
                    operation: op,
                    package_id: "maka.agent.agent".into(),
                    entry_id: "external".into(),
                    activation: seed_act,
                },
                operation_id: format!("external:{seed_task}:{op}"),
                name: "tool_wrapper".into(),
                input: json!({ "tag": tag }),
                definition: tool_def,
                catalog_digest: empty.reference().digest.clone(),
                resources: vec![],
            };
            let stored_desc = StoredExternalEffectDescriptor::with_definition_ref(
                &descriptor,
                def_blob.reference().clone(),
            );
            let desc_blob = ContentBlob::json(&stored_desc).expect("desc blob");
            let output = ToolOutput::Text(text_payload.clone());
            let projection = DurableToolProjection::Text { text: text_payload };
            let ret_blob = ContentBlob::json(&StoredExternalReturn::from_output(
                &output,
                false,
                &projection,
                vec![],
                None,
            ))
            .expect("return blob");
            let _ = host
                .state
                .append(
                    &seed_claim,
                    seed_head,
                    vec![
                        Change::new(
                            Fact::ExternalEffect {
                                event: ExternalEffectEvent::Prepared {
                                    key,
                                    descriptor: desc_blob.reference().clone(),
                                },
                            },
                            UnixMillis(base_ts + 10),
                        ),
                        Change::new(
                            Fact::ExternalEffect {
                                event: ExternalEffectEvent::Admitted {
                                    key,
                                    approval: None,
                                },
                            },
                            UnixMillis(base_ts + 20),
                        ),
                        Change::new(
                            Fact::ExternalEffect {
                                event: ExternalEffectEvent::CleanupObserved {
                                    key,
                                    cleanup:
                                        maka_plugin_core::operation::OperationCleanup::Confirmed,
                                },
                            },
                            UnixMillis(base_ts + 25),
                        ),
                        Change::new(
                            Fact::ExternalEffect {
                                event: ExternalEffectEvent::Returned {
                                    key,
                                    output: ret_blob.reference().clone(),
                                    finish_turn: false,
                                },
                            },
                            UnixMillis(base_ts + 30),
                        ),
                        Change::new(
                            Fact::ExternalTaskClosed {
                                task: seed_task,
                                outcome: Terminal::Completed,
                                diagnostic: None,
                                final_message: None,
                            },
                            UnixMillis(base_ts + 40),
                        ),
                        Change::new(
                            Fact::ExternalTaskCleanupObserved {
                                task: seed_task,
                                cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                            },
                            UnixMillis(base_ts + 45),
                        ),
                        Change::new(
                            Fact::RunTerminated {
                                terminal: Terminal::Completed,
                                diagnostic: None,
                            },
                            UnixMillis(base_ts + 50),
                        ),
                    ],
                    vec![def_blob, desc_blob, ret_blob],
                )
                .await
                .expect("append text fallback run");
        }

        let (_run, spec, claim, _head, task, _, _) = host
            .admit_external_task(&session_id, "inspect 64k consistency", &empty, 10_000)
            .await;
        let session = host.owner.session(&session_id).await.expect("load session");
        let lease = host
            .owner
            .current_work_scope(&session_id, &session.configuration)
            .await
            .expect("work scope")
            .accept(CancellationToken::new())
            .0;
        let access = host
            .owner
            .run_access(spec, claim.clone(), &lease)
            .expect("run access");
        let inputs = crate::owner::driver_executor_inputs::NativeInputs::new(
            host.owner.clone(),
            access.clone(),
            claim,
        )
        .expect("native inputs");
        let prepared = inputs
            .prepare_inline_or_resource(task, None, 32 * 1024)
            .await
            .expect("prepare resource");
        assert!(matches!(prepared, PreparedHistory::Resource(_)));
        let snapshot = access
            .external_history_snapshot(task)
            .expect("bound snapshot");
        let history = host
            .state
            .session_history(host.owner.run_owner(), session_id.clone());
        let stop = CancellationToken::new();

        // Check both readable_context_into AND paginated readable_context_page.
        let mut full_bytes = Vec::new();
        crate::service::history::readable_context_into(
            &history,
            &snapshot.cut,
            snapshot.after_run,
            true,
            &mut full_bytes,
            &stop,
        )
        .await
        .expect("full readable_context_into");
        let full_text = String::from_utf8(full_bytes).expect("utf8");
        assert!(
            !full_text.contains("SMALL_SECRET_"),
            "small ManageMemory JSON text fallback must be excluded"
        );
        assert!(
            !full_text.contains("LARGE_SECRET_"),
            "large (> 64 KiB) ManageMemory JSON text fallback must be excluded identically"
        );
        assert!(
            full_text.contains("MALFORMED_KEEP_MARKER_"),
            "malformed non-JSON text must not be falsely excluded"
        );

        let uri = ResourceAddress::ExternalHistory(task.to_string())
            .canonical_path()
            .expect("uri");
        let mut next_path = Some(uri);
        let mut reconstructed = String::new();
        let mut prev_end_line: Option<usize> = None;
        while let Some(path) = next_path.take() {
            let mut req = ReadInput {
                path,
                offset: None,
                limit: None,
            }
            .resolve()
            .expect("resolve");
            if !req.is_continuation() {
                req.bind_resource(&ResourceAddress::ExternalHistory(task.to_string()))
                    .expect("bind");
            }
            let resume = snapshot.select_resume(&req);
            let mut active_stream = snapshot.active_stream().lock().await;
            let out = crate::service::history::readable_context_page(
                &history,
                &snapshot.cut,
                snapshot.after_run,
                true,
                &req,
                MAX_PAGE_CHARS,
                &snapshot.digest,
                &resume,
                &mut active_stream,
                &stop,
            )
            .await
            .expect("page");
            drop(active_stream);
            snapshot.record_progress(
                out.next_resume,
                out.result.start_utf16,
                out.result.end_utf16,
                out.result.reached_eof,
            );
            if let Some(end_line) = prev_end_line
                && out.result.page.offset > end_line
            {
                reconstructed.push('\n');
            }
            reconstructed.push_str(&out.result.page.content);
            prev_end_line =
                Some(out.result.page.offset + out.result.page.content.matches('\n').count());
            next_path = out.result.page.next.map(|next| next.path);
        }
        assert_eq!(reconstructed, full_text);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn external_history_cancelled_read_on_buffered_final_page_does_not_confirm_delivery() {
        use crate::executor::external::{Inputs as _, PreparedHistory};
        use maka_agent_facts::{
            durable::Terminal,
            read::{MAX_PAGE_CHARS, ReadInput, ResourceAddress},
        };

        let host = TestHost::open(NativeRegistry::default()).await;
        let (session_id, _) = host.create_session("Cancelled Buffered Final Page").await;
        let empty = ContentBlob::json(&json!({})).expect("empty blob");

        // Use ~5,000 double quotes so the raw context (~5.1 KiB) stays below the
        // 7,500-char raw scan budget (allowing the producer to reach EOF and cache
        // stream.eof = true with an exact total_lines), while JSON escaping doubles
        // each '"' into '\"' (~10 KiB > MAX_PAGE_CHARS) and pushes the remaining
        // suffix back into stream.pending.
        let body = "\"".repeat(5_000);
        let (_, _, seed_claim, seed_head, seed_task, _, _) = host
            .admit_external_task(
                &session_id,
                &format!("START\n{body}\nFINAL_EOF_MARKER"),
                &empty,
                1_000,
            )
            .await;
        let _ = host
            .state
            .append(
                &seed_claim,
                seed_head,
                vec![
                    Change::new(
                        Fact::ExternalTaskClosed {
                            task: seed_task,
                            outcome: Terminal::Completed,
                            diagnostic: None,
                            final_message: None,
                        },
                        UnixMillis(1_020),
                    ),
                    Change::new(
                        Fact::ExternalTaskCleanupObserved {
                            task: seed_task,
                            cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                        },
                        UnixMillis(1_025),
                    ),
                    Change::new(
                        Fact::RunTerminated {
                            terminal: Terminal::Completed,
                            diagnostic: None,
                        },
                        UnixMillis(1_030),
                    ),
                ],
                vec![],
            )
            .await
            .expect("close seed run");

        let (run, spec, claim, head, task, act, _) = host
            .admit_external_task(&session_id, "follow-up", &empty, 2_000)
            .await;
        let session = host.owner.session(&session_id).await.expect("load session");
        let lease = host
            .owner
            .current_work_scope(&session_id, &session.configuration)
            .await
            .expect("work scope")
            .accept(CancellationToken::new())
            .0;
        let access = host
            .owner
            .run_access(spec.clone(), claim.clone(), &lease)
            .expect("run access");
        let inputs = crate::owner::driver_executor_inputs::NativeInputs::new(
            host.owner.clone(),
            access.clone(),
            claim.clone(),
        )
        .expect("native inputs");
        // Use a small inline budget (2 KiB) so the ~9.2 KiB history binds as a Resource.
        let prepared = inputs
            .prepare_inline_or_resource(task, None, 2 * 1024)
            .await
            .expect("prepare resource");
        assert!(matches!(prepared, PreparedHistory::Resource(_)));
        let snapshot = access
            .external_history_snapshot(task)
            .expect("bound snapshot");

        let read_op = Uuid::new_v4();
        let key = ExternalEffectKey {
            task,
            operation: read_op,
        };
        let origin = ToolOrigin::External {
            task,
            operation: read_op,
            package_id: "maka.agent.agent".into(),
            entry_id: "external".into(),
            activation: act,
        };
        let operation_id = format!("external:{task}:{read_op}");
        let read_def = ToolDefinition {
            name: "Read".into(),
            description: "Read tool".into(),
            input_schema: json!({"type": "object"}),
            output_schema: None,
            provider: None,
            freeform: None,
        };
        let read_def_blob = ContentBlob::json(&read_def).expect("read def blob");
        let effect_descriptor = ExternalEffectDescriptor {
            schema_version: SCHEMA_VERSION,
            protocol: PROTOCOL.into(),
            execution: ExecutionIdentity {
                session_id: session_id.clone(),
                turn_id: spec.turn_id.clone(),
                run_id: run,
            },
            key,
            origin: origin.clone(),
            operation_id: operation_id.clone(),
            name: "Read".into(),
            input: json!({}),
            definition: read_def,
            catalog_digest: empty.reference().digest.clone(),
            resources: vec![],
        };
        let stored_effect = StoredExternalEffectDescriptor::with_definition_ref(
            &effect_descriptor,
            read_def_blob.reference().clone(),
        );
        let effect_desc_blob = ContentBlob::json(&stored_effect).expect("effect desc blob");
        let _head = host
            .state
            .append(
                &claim,
                head,
                vec![
                    Change::new(
                        Fact::ExternalEffect {
                            event: ExternalEffectEvent::Prepared {
                                key,
                                descriptor: effect_desc_blob.reference().clone(),
                            },
                        },
                        UnixMillis(2_030),
                    ),
                    Change::new(
                        Fact::ExternalEffect {
                            event: ExternalEffectEvent::Admitted {
                                key,
                                approval: None,
                            },
                        },
                        UnixMillis(2_035),
                    ),
                ],
                vec![read_def_blob, effect_desc_blob],
            )
            .await
            .expect("record external Read effect")
            .head;

        let call_context = ToolCallContext {
            execution: access.execution().clone(),
            operation_id: operation_id.clone(),
            call: ToolCallIdentity {
                tool_call_id: operation_id,
                origin,
            },
            custody: Some(access.custody().clone()),
        };
        let live_stop = CancellationToken::new();
        let (_, bound) = access
            .native_call(call_context, "Read".into(), None, live_stop.clone(), false)
            .await
            .expect("bind external Read call");
        let uri = ResourceAddress::ExternalHistory(task.to_string())
            .canonical_path()
            .expect("uri");

        // 1. Read page 1 through the real RunComputer::read_external_history_page path.
        //    This leaves the remaining ~1.7 KiB suffix in stream.pending (and cached EOF).
        let mut req1 = ReadInput {
            path: uri,
            offset: None,
            limit: None,
        }
        .resolve()
        .expect("resolve page 1");
        req1.bind_resource(&ResourceAddress::ExternalHistory(task.to_string()))
            .expect("bind page 1");
        let page1 = bound
            .read_external_history_page(&task.to_string(), &req1, MAX_PAGE_CHARS, &live_stop)
            .await
            .expect("page 1 succeeds");
        assert!(
            page1.total_lines.is_some(),
            "page 1 must observe channel EOF (cached stream.eof = true) and report exact total_lines"
        );
        let next_path = page1
            .next
            .as_ref()
            .expect("page 1 must return continuation for buffered final suffix")
            .path
            .clone();
        assert!(
            !snapshot
                .fully_read
                .load(std::sync::atomic::Ordering::Acquire),
            "delivery must not be confirmed before final page is read"
        );

        // 2. Attempt to read the buffered final page with an already-cancelled token.
        let req2 = ReadInput {
            path: next_path.clone(),
            offset: None,
            limit: None,
        }
        .resolve()
        .expect("resolve page 2");
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        let err = bound
            .read_external_history_page(&task.to_string(), &req2, MAX_PAGE_CHARS, &cancelled)
            .await
            .expect_err("cancelled read of buffered final page must fail");
        assert!(
            err.to_string().contains("agent_history_cancelled"),
            "unexpected error: {err}"
        );
        assert!(
            !snapshot
                .fully_read
                .load(std::sync::atomic::Ordering::Acquire),
            "cancelled read of buffered final page must leave delivery unconfirmed"
        );

        // 3. Also test cancellation while blocked waiting for the active_stream lock.
        let held_guard = snapshot.active_stream().lock().await;
        let wait_cancel = CancellationToken::new();
        let wait_cancel_trigger = wait_cancel.clone();
        let bound_clone = bound.clone();
        let req2_clone = req2.clone();
        let task_str = task.to_string();
        let waiter = tokio::spawn(async move {
            bound_clone
                .read_external_history_page(&task_str, &req2_clone, MAX_PAGE_CHARS, &wait_cancel)
                .await
        });
        tokio::task::yield_now().await;
        wait_cancel_trigger.cancel();
        let wait_err = tokio::time::timeout(std::time::Duration::from_secs(2), waiter)
            .await
            .expect("lock wait must abort promptly on cancellation")
            .expect("task join")
            .expect_err("cancelled lock wait must return error");
        assert!(
            wait_err.to_string().contains("agent_history_cancelled"),
            "unexpected lock-wait error: {wait_err}"
        );
        drop(held_guard);
        assert!(
            !snapshot
                .fully_read
                .load(std::sync::atomic::Ordering::Acquire),
            "lock-wait cancellation must leave delivery unconfirmed"
        );

        // 4. A subsequent live read of page 2 must still succeed and confirm delivery.
        let page2 = bound
            .read_external_history_page(&task.to_string(), &req2, MAX_PAGE_CHARS, &live_stop)
            .await
            .expect("live follow-up read of final page must succeed");
        assert!(page2.content.contains("FINAL_EOF_MARKER"));
        assert!(page2.next.is_none());
        assert!(page2.total_lines.is_some());
        assert!(
            snapshot
                .fully_read
                .load(std::sync::atomic::Ordering::Acquire),
            "live read to EOF must confirm delivery"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn external_history_native_acp_tool_result_streams_field_text_classification() {
        use crate::executor::external::{Inputs as _, PreparedHistory};
        use maka_agent_facts::{
            durable::Terminal,
            executor::Output,
            read::{MAX_PAGE_CHARS, ReadInput, ResourceAddress},
        };

        let host = TestHost::open(NativeRegistry::default()).await;
        let (session_id, _) = host
            .create_session("Native ACP Field::Text Classification")
            .await;
        let empty = ContentBlob::json(&json!({})).expect("empty blob");

        // 1. Large (> 80 KiB) native ACP Output::ToolResult carrying ManageMemory JSON
        //    with escaped quotes and multibyte UTF-8 (projected to Field::Text).
        let mm_entries: Vec<serde_json::Value> = (0..1_400)
            .map(|i| {
                json!({
                    "id": format!("mem-native-{i:04}"),
                    "text": format!("原生条目 \"quoted\" 🚀 NATIVE_ACP_MM_SECRET_{i:04} 0123456789abcdef")
                })
            })
            .collect();
        let large_native_mm = serde_json::to_string(&json!({
            "ok": true,
            "counts": { "maxPinned": 12, "pinned": 1400 },
            "entries": mm_entries,
        }))
        .expect("serialize native ManageMemory JSON");
        assert!(large_native_mm.len() > 80 * 1024);

        // 2. Large (> 80 KiB) ordinary native ACP Output::ToolResult with a Recall memory
        //    fact line past 64 KiB (projected to Field::Text -> preserved minus Recall line).
        let mut large_native_ordinary = String::from("NATIVE_ACP_KEEP_HEAD\n");
        for i in 0..1_600 {
            large_native_ordinary.push_str(&format!(
                "native-output-line-{i:04}: abcdef0123456789abcdef0123456789\n"
            ));
        }
        large_native_ordinary.push_str(
            "Memory fact: {\"id\":\"m_native\",\"content\":\"NATIVE_ACP_RECALL_SECRET\"}\n",
        );
        large_native_ordinary.push_str("NATIVE_ACP_KEEP_TAIL\n");
        assert!(large_native_ordinary.len() > 80 * 1024);

        let (_, _, seed_claim, seed_head, seed_task, _, _) = host
            .admit_external_task(&session_id, "native acp tool turn", &empty, 1_000)
            .await;
        let _ = host
            .state
            .append(
                &seed_claim,
                seed_head,
                vec![
                    Change::new(
                        Fact::ExternalTaskObserved {
                            task: seed_task,
                            index: 0,
                            output: Output::ToolStart {
                                tool_call_id: "native-mm".into(),
                                name: "native_tool".into(),
                                input: json!({}),
                            },
                            model_time_ms: None,
                        },
                        UnixMillis(1_010),
                    ),
                    Change::new(
                        Fact::ExternalTaskObserved {
                            task: seed_task,
                            index: 1,
                            output: Output::ToolResult {
                                tool_call_id: "native-mm".into(),
                                text: large_native_mm,
                                is_error: false,
                                details: None,
                            },
                            model_time_ms: None,
                        },
                        UnixMillis(1_015),
                    ),
                    Change::new(
                        Fact::ExternalTaskObserved {
                            task: seed_task,
                            index: 2,
                            output: Output::ToolStart {
                                tool_call_id: "native-ord".into(),
                                name: "native_tool".into(),
                                input: json!({}),
                            },
                            model_time_ms: None,
                        },
                        UnixMillis(1_020),
                    ),
                    Change::new(
                        Fact::ExternalTaskObserved {
                            task: seed_task,
                            index: 3,
                            output: Output::ToolResult {
                                tool_call_id: "native-ord".into(),
                                text: large_native_ordinary,
                                is_error: false,
                                details: None,
                            },
                            model_time_ms: None,
                        },
                        UnixMillis(1_025),
                    ),
                    Change::new(
                        Fact::ExternalTaskClosed {
                            task: seed_task,
                            outcome: Terminal::Completed,
                            diagnostic: None,
                            final_message: None,
                        },
                        UnixMillis(1_030),
                    ),
                    Change::new(
                        Fact::ExternalTaskCleanupObserved {
                            task: seed_task,
                            cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                        },
                        UnixMillis(1_035),
                    ),
                    Change::new(
                        Fact::RunTerminated {
                            terminal: Terminal::Completed,
                            diagnostic: None,
                        },
                        UnixMillis(1_040),
                    ),
                ],
                vec![],
            )
            .await
            .expect("append native ACP tool outputs");

        let (_run, spec, claim, _head, task, _, _) = host
            .admit_external_task(&session_id, "inspect native acp history", &empty, 2_000)
            .await;
        let session = host.owner.session(&session_id).await.expect("load session");
        let lease = host
            .owner
            .current_work_scope(&session_id, &session.configuration)
            .await
            .expect("work scope")
            .accept(CancellationToken::new())
            .0;
        let access = host
            .owner
            .run_access(spec, claim.clone(), &lease)
            .expect("run access");
        let inputs = crate::owner::driver_executor_inputs::NativeInputs::new(
            host.owner.clone(),
            access.clone(),
            claim,
        )
        .expect("native inputs");
        let prepared = inputs
            .prepare_inline_or_resource(task, None, 32 * 1024)
            .await
            .expect("prepare resource");
        assert!(matches!(prepared, PreparedHistory::Resource(_)));
        let snapshot = access
            .external_history_snapshot(task)
            .expect("bound snapshot");
        let history = host
            .state
            .session_history(host.owner.run_owner(), session_id.clone());
        let stop = CancellationToken::new();

        let mut full_bytes = Vec::new();
        crate::service::history::readable_context_into(
            &history,
            &snapshot.cut,
            snapshot.after_run,
            true,
            &mut full_bytes,
            &stop,
        )
        .await
        .expect("full readable_context_into");
        let full_text = String::from_utf8(full_bytes).expect("utf8");
        assert!(
            !full_text.contains("NATIVE_ACP_MM_SECRET_"),
            "large native ACP ManageMemory Output::ToolResult must be excluded"
        );
        assert!(
            !full_text.contains("NATIVE_ACP_RECALL_SECRET"),
            "Recall memory fact inside large native ACP Output::ToolResult must be stripped"
        );
        assert!(full_text.contains("NATIVE_ACP_KEEP_HEAD"));
        assert!(full_text.contains("NATIVE_ACP_KEEP_TAIL"));

        // Verify incremental pagination matches readable_context_into byte-for-byte.
        let uri = ResourceAddress::ExternalHistory(task.to_string())
            .canonical_path()
            .expect("uri");
        let mut next_path = Some(uri);
        let mut reconstructed = String::new();
        let mut prev_end_line: Option<usize> = None;
        while let Some(path) = next_path.take() {
            let mut req = ReadInput {
                path,
                offset: None,
                limit: None,
            }
            .resolve()
            .expect("resolve");
            if !req.is_continuation() {
                req.bind_resource(&ResourceAddress::ExternalHistory(task.to_string()))
                    .expect("bind");
            }
            let resume = snapshot.select_resume(&req);
            let mut active_stream = snapshot.active_stream().lock().await;
            let out = crate::service::history::readable_context_page(
                &history,
                &snapshot.cut,
                snapshot.after_run,
                true,
                &req,
                MAX_PAGE_CHARS,
                &snapshot.digest,
                &resume,
                &mut active_stream,
                &stop,
            )
            .await
            .expect("page");
            drop(active_stream);
            snapshot.record_progress(
                out.next_resume,
                out.result.start_utf16,
                out.result.end_utf16,
                out.result.reached_eof,
            );
            if let Some(end_line) = prev_end_line
                && out.result.page.offset > end_line
            {
                reconstructed.push('\n');
            }
            reconstructed.push_str(&out.result.page.content);
            prev_end_line =
                Some(out.result.page.offset + out.result.page.content.matches('\n').count());
            next_path = out.result.page.next.map(|next| next.path);
        }
        assert_eq!(reconstructed, full_text);
    }

    async fn assert_external_archive_reads(
        effects: &NativeExternalEffects,
        host: &TestHost,
        session_id: &str,
        make_def: &impl Fn(&str) -> ToolDefinition,
        make_context: &impl Fn(Uuid) -> ToolCallContext,
    ) {
        use maka_agent_facts::{
            archive::CompactArchiveBody,
            tools::{ToolExecutor, ToolFuture},
        };
        use std::sync::atomic::{AtomicUsize, Ordering};

        const LINE: &str = "错误🦀\n\"";
        struct ArchiveProbe(AtomicUsize);
        impl ToolExecutor for ArchiveProbe {
            fn names(&self) -> Vec<String> {
                vec!["archive_probe".into()]
            }
            fn invoke(
                &self,
                _name: String,
                input: Value,
                _cancellation: CancellationToken,
            ) -> ToolFuture {
                self.0.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    if input["wide"] == true {
                        Ok(Value::Object(
                            (0..20_009)
                                .map(|key| (format!("f{key:04x}"), json!(0)))
                                .chain([(
                                    "indices".into(),
                                    json!({
                                        "9": [9, "🦀\n"], "4": 4, "01": false,
                                        "4294967295": null, "4294967294": true, "0": 0,
                                    }),
                                )])
                                .collect(),
                        ))
                    } else {
                        Err(ToolError::Failed(LINE.repeat(2500)))
                    }
                })
            }
        }

        let executor = Arc::new(ArchiveProbe(AtomicUsize::new(0)));
        let def = make_def("archive_probe");
        let catalog = ToolCatalog::new([maka_tools::ToolRegistration {
            definition: def.clone(),
            nesting: ToolNesting::Nestable,
            semantics: ToolSemantics::Parallel,
            handler: ToolHandler::Immediate(executor.clone()),
        }])
        .unwrap();
        let op = Uuid::new_v4();
        let stop = CancellationToken::new();
        let invoke = |op, input| {
            effects.invoke(
                catalog.clone(),
                make_context(op),
                def.clone(),
                input,
                stop.clone(),
            )
        };
        let HostToolReturn::PersistedFailure { id, error } = invoke(op, json!({})).await.unwrap()
        else {
            panic!("expected persisted failure");
        };
        assert!(
            matches!(invoke(op, json!({})).await.unwrap(), HostToolReturn::PersistedFailure { id: replay, .. } if replay == id)
        );
        assert_eq!(executor.0.load(Ordering::SeqCst), 1);

        let diagnostic = HostToolReturn::failure_diagnostic(&error);
        assert_eq!(
            read_compact_archive(
                host,
                session_id,
                id,
                &def.name,
                CompactArchiveBody::Text(&diagnostic)
            )
            .await,
            LINE.repeat(2500)
        );

        let HostToolReturn::Output { id, returned } =
            invoke(Uuid::new_v4(), json!({"wide":true})).await.unwrap()
        else {
            panic!("expected persisted JSON");
        };
        let DurableToolProjection::Json { value } = &returned.projection else {
            panic!("expected durable JSON projection");
        };
        assert_eq!(value.as_object().unwrap().len(), 20_010);
        let body = CompactArchiveBody::encode(&returned.projection).unwrap();
        assert_eq!(
            read_compact_archive(host, session_id, id, &def.name, body)
                .await
                .as_bytes(),
            maka_agent_facts::archive::encode_projection(&returned.projection).unwrap()
        );
    }

    async fn read_compact_archive(
        host: &TestHost,
        session_id: &str,
        id: FactId,
        name: &str,
        body: maka_agent_facts::archive::CompactArchiveBody<'_>,
    ) -> String {
        use maka_agent_facts::{
            archive::prepare_compact_archive,
            read::{DEFAULT_COMPACT_BODY_BYTES, MAX_PAGE_CHARS, ReadPage},
        };
        use maka_files_native::{Output, resource};
        let id = id.to_string();
        let archive = prepare_compact_archive(&id, name, body, MAX_PAGE_CHARS, true, None).unwrap();
        let mut value: Value =
            serde_json::from_str(&archive(DEFAULT_COMPACT_BODY_BYTES).unwrap()).unwrap();
        let first: ReadPage = serde_json::from_value(value["page"].take()).unwrap();
        let (mut reconstructed, mut read) = (first.content, first.next.unwrap());
        assert!(read.path.ends_with("&compact=1"));
        let streams = resource::ArchiveStreams::default();
        let mut forged = read.clone();
        forged.path = forged.path.replace(
            &maka_agent_facts::read::compact_event_digest(&id),
            &"0".repeat(32),
        );
        let forged = resource::read_tool_result(
            &streams,
            host.root.data_writer().unwrap(),
            host.owner.run_owner(),
            session_id.into(),
            id.clone(),
            forged.resolve().unwrap(),
            &CancellationToken::new(),
        )
        .await;
        assert!(
            matches!(forged, Err(maka_agent_facts::tools::ToolError::Failed(message)) if message == maka_agent_facts::read::ReadError::ContentChanged.to_string())
        );
        loop {
            let stop = CancellationToken::new();
            let Output::Json(value) = resource::read_tool_result(
                &streams,
                host.root.data_writer().unwrap(),
                host.owner.run_owner(),
                session_id.into(),
                id.clone(),
                read.resolve().unwrap(),
                &stop,
            )
            .await
            .unwrap() else {
                panic!("expected JSON ReadPage");
            };
            stop.cancel();
            let page: ReadPage = serde_json::from_value(value).unwrap();
            reconstructed.push_str(&page.content);
            let Some(next) = page.next else { break };
            read = next;
        }
        reconstructed
    }
}
