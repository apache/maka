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

use super::{PendingPublication, PublicationResolution};
use crate::{
    RunError,
    ports::{ExternalObservation, RecoveryEvidence},
};
use maka_agent_facts::{
    accounting::Outcome,
    durable::{ExternalTaskId, Fact, FactId, ModelAttemptId, RunId, UnixMillis},
    external_publication::{
        ExternalPublicationEvent, ExternalPublicationKey, ExternalPublicationOutcome,
    },
    model::{ModelPart, ModelUsage},
};
use maka_agent_state::{Change, ContentBlob, DriverClaim, Head, Store};
use maka_event_log::{StoreError, root_store::DataWriter};
use maka_plugin_core::operation::{OperationCleanup, OperationReply, RecoveryRef};
use serde_json::Value;
use std::{sync::Arc, time::Duration};

/// One original source observation, frozen before its first publication attempt.
#[derive(Clone)]
pub struct ModelCleanupPublication {
    store: Store,
    publication: Arc<PendingPublication>,
}

impl ModelCleanupPublication {
    pub(super) fn claimed(
        store: Store,
        claim: DriverClaim,
        head: Head,
        attempt: ModelAttemptId,
        at: UnixMillis,
    ) -> Result<Self, RunError> {
        if claim.purpose() != maka_agent_state::DriverPurpose::LateModelCleanup {
            return Err(RunError::InvalidInput("not a model cleanup claim".into()));
        }
        Ok(Self {
            store,
            publication: Arc::new(PendingPublication {
                run: claim.run(),
                claim: Some(claim),
                head,
                changes: vec![Change::new(
                    Fact::ModelCleanupObserved {
                        attempt,
                        cleanup: OperationCleanup::Confirmed,
                    },
                    at,
                )],
                contents: vec![],
                steering: None,
            }),
        })
    }
    pub fn fact_id(&self) -> FactId {
        self.publication.changes[0].id
    }

    pub(super) async fn reconcile_claimed(&self) -> Result<FactId, RunError> {
        let result = self.publication.reconcile(&self.store).await;
        match settle_result(&self.store, &self.publication, result).await? {
            PublicationResolution::Committed(_) => Ok(self.fact_id()),
            PublicationResolution::NotCommitted => Err(RunError::Internal(
                "original model cleanup publication fenced".into(),
            )),
        }
    }

    pub async fn record(&self) -> Result<FactId, RunError> {
        let result = match self.publication.submit(&self.store).await {
            Ok(commit) => PublicationResolution::Committed(commit),
            Err(source)
                if matches!(
                    source.underlying(),
                    StoreError::CommitUnknown(_) | StoreError::OperationUnknown
                ) =>
            {
                self.publication.reconcile(&self.store).await?
            }
            Err(error) => return Err(error.into()),
        };
        match result {
            PublicationResolution::Committed(commit)
                if self.publication.original_recorded(&commit.facts)? =>
            {
                Ok(self.fact_id())
            }
            PublicationResolution::Committed(_) => Err(StoreError::EventConflict.into()),
            PublicationResolution::NotCommitted => Err(RunError::Internal(
                "model source cleanup observation unexpectedly fenced".into(),
            )),
        }
    }
}

impl std::fmt::Debug for ModelCleanupPublication {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelCleanupPublication")
            .field("publication", &self.publication)
            .finish()
    }
}

/// Publication capability for one admitted original model source. The source
/// owner retains this independently of the driver's notification stream and
/// keeps publication futures alive through receipt settlement, even after the
/// observer disconnects or requests cancellation.
#[derive(Clone)]
pub struct ModelWitness {
    store: Store,
    claim: DriverClaim,
    attempt: ModelAttemptId,
}

impl ModelWitness {
    pub(super) fn new(store: Store, claim: DriverClaim, attempt: ModelAttemptId) -> Self {
        Self {
            store,
            claim,
            attempt,
        }
    }

    /// Bind the source's already-admitted writer, preserving actual Root affinity.
    pub fn with_data_writer(&self, actual: DataWriter) -> Result<Self, StoreError> {
        Ok(Self {
            store: self.store.with_data_writer(actual)?,
            claim: self.claim.clone(),
            attempt: self.attempt,
        })
    }

    pub async fn first_token(&self, at: UnixMillis) -> Result<FactId, RunError> {
        self.observe(
            vec![Change::new(
                Fact::ModelFirstTokenObserved {
                    attempt: self.attempt,
                },
                at,
            )],
            vec![],
        )
        .await
    }

    pub async fn part(
        &self,
        index: u64,
        part: ModelPart,
        continuation: Option<ContentBlob>,
        at: UnixMillis,
    ) -> Result<FactId, RunError> {
        let proof = continuation.as_ref().map(|blob| blob.reference().clone());
        self.observe(
            vec![Change::new(
                Fact::ModelObserved {
                    attempt: self.attempt,
                    index,
                    part,
                    continuation: proof,
                },
                at,
            )],
            continuation.into_iter().collect(),
        )
        .await
    }

    /// Publish only a real upstream terminal receipt, not a local transport end,
    /// timeout, cancellation request or truncated stream.
    pub async fn closed(
        &self,
        outcome: Outcome,
        diagnostic: Option<String>,
        usage: ModelUsage,
        protocol: Value,
        at: UnixMillis,
    ) -> Result<FactId, RunError> {
        self.closed_with_parts(vec![], outcome, diagnostic, usage, protocol, at)
            .await
    }

    /// Whole-response adapters publish their buffered calls and actual finish
    /// together. Independently accepted streaming items still use `part`.
    pub async fn closed_with_parts(
        &self,
        parts: Vec<(u64, ModelPart, Option<ContentBlob>)>,
        outcome: Outcome,
        diagnostic: Option<String>,
        usage: ModelUsage,
        protocol: Value,
        at: UnixMillis,
    ) -> Result<FactId, RunError> {
        self.closed_material(
            None, parts, outcome, diagnostic, usage, protocol, None, None, at,
        )
        .await
    }

    /// Atomically commit optional first-token evidence, model parts, terminal closure,
    /// budget charge, and (when transport + prompt cleanup are already confirmed)
    /// ModelCleanupObserved in one durable batch with stable original FactIds.
    #[expect(
        clippy::too_many_arguments,
        reason = "Coalesced clean model closure publishes first-token, parts, closure, usage and cleanup in one atomic commit"
    )]
    pub async fn closed_with_all(
        &self,
        first_token_at: Option<UnixMillis>,
        parts: Vec<(u64, ModelPart, Option<ContentBlob>)>,
        outcome: Outcome,
        diagnostic: Option<String>,
        usage: ModelUsage,
        protocol: Value,
        cleanup: Option<OperationCleanup>,
        at: UnixMillis,
    ) -> Result<FactId, RunError> {
        self.closed_material(
            first_token_at,
            parts,
            outcome,
            diagnostic,
            usage,
            protocol,
            None,
            cleanup,
            at,
        )
        .await
    }

    pub async fn closed_with_private(
        &self,
        outcome: Outcome,
        diagnostic: Option<String>,
        usage: ModelUsage,
        protocol: Value,
        partial: Option<ContentBlob>,
        at: UnixMillis,
    ) -> Result<FactId, RunError> {
        self.closed_material(
            None,
            vec![],
            outcome,
            diagnostic,
            usage,
            protocol,
            partial,
            None,
            at,
        )
        .await
    }

    /// Freeze the original partial fact and content once; its owner may retain
    /// this publication through SQL failure without replacing the observation.
    pub fn prepare_private_partial(
        &self,
        partial: ContentBlob,
        at: UnixMillis,
    ) -> ModelCleanupPublication {
        ModelCleanupPublication {
            store: self.store.clone(),
            publication: Arc::new(PendingPublication {
                run: self.claim.run(),
                claim: None,
                head: Head {
                    revision: 0,
                    control_version: 0,
                },
                changes: vec![Change::new(
                    Fact::ModelPrivatePartialCaptured {
                        attempt: self.attempt,
                        partial: partial.reference().clone(),
                    },
                    at,
                )],
                contents: vec![partial],
                steering: None,
            }),
        }
    }

    pub async fn private_partial(
        &self,
        partial: ContentBlob,
        at: UnixMillis,
    ) -> Result<FactId, RunError> {
        let change = Change::new(
            Fact::ModelPrivatePartialCaptured {
                attempt: self.attempt,
                partial: partial.reference().clone(),
            },
            at,
        );
        self.observe(vec![change], vec![partial]).await
    }

    pub async fn source_failure(
        &self,
        failure: ContentBlob,
        at: UnixMillis,
    ) -> Result<FactId, RunError> {
        let change = Change::new(
            Fact::ModelSourceFailureCaptured {
                attempt: self.attempt,
                failure: failure.reference().clone(),
            },
            at,
        );
        self.observe(vec![change], vec![failure]).await
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Canonical closure publishes protocol, usage, partial material and original observations in one fact"
    )]
    async fn closed_material(
        &self,
        first_token_at: Option<UnixMillis>,
        parts: Vec<(u64, ModelPart, Option<ContentBlob>)>,
        outcome: Outcome,
        diagnostic: Option<String>,
        usage: ModelUsage,
        protocol: Value,
        partial: Option<ContentBlob>,
        cleanup: Option<OperationCleanup>,
        at: UnixMillis,
    ) -> Result<FactId, RunError> {
        let tokens = usage
            .input_tokens
            .unwrap_or(0)
            .checked_add(usage.output_tokens.unwrap_or(0))
            .ok_or_else(|| RunError::Internal("model usage overflow".into()))?;
        let mut changes = Vec::with_capacity(parts.len() + 5);
        let mut contents = Vec::new();
        if let Some(first_at) = first_token_at {
            changes.push(Change::new(
                Fact::ModelFirstTokenObserved {
                    attempt: self.attempt,
                },
                first_at,
            ));
        }
        for (index, part, continuation) in parts {
            changes.push(Change::new(
                Fact::ModelObserved {
                    attempt: self.attempt,
                    index,
                    part,
                    continuation: continuation.as_ref().map(|blob| blob.reference().clone()),
                },
                at,
            ));
            contents.extend(continuation);
        }
        let closed = Change::new(
            Fact::ModelClosed {
                attempt: self.attempt,
                outcome,
                diagnostic,
                usage,
                protocol,
            },
            at,
        );
        let id = closed.id;
        changes.push(closed);
        if let Some(partial) = partial {
            changes.push(Change::new(
                Fact::ModelPrivatePartialCaptured {
                    attempt: self.attempt,
                    partial: partial.reference().clone(),
                },
                at,
            ));
            contents.push(partial);
        }
        changes.push(Change::new(Fact::BudgetCharged { tokens }, at));
        if let Some(cleanup) = cleanup {
            changes.push(Change::new(
                Fact::ModelCleanupObserved {
                    attempt: self.attempt,
                    cleanup,
                },
                at,
            ));
        }
        self.observe(changes, contents).await?;
        Ok(id)
    }

    pub fn prepare_cleanup(
        &self,
        cleanup: OperationCleanup,
        at: UnixMillis,
    ) -> ModelCleanupPublication {
        ModelCleanupPublication {
            store: self.store.clone(),
            publication: Arc::new(PendingPublication {
                run: self.claim.run(),
                claim: None,
                head: Head {
                    revision: 0,
                    control_version: 0,
                },
                changes: vec![Change::new(
                    Fact::ModelCleanupObserved {
                        attempt: self.attempt,
                        cleanup,
                    },
                    at,
                )],
                contents: vec![],
                steering: None,
            }),
        }
    }

    /// Record actual source cleanup independently of its upstream terminal receipt.
    pub async fn cleanup(
        &self,
        cleanup: OperationCleanup,
        at: UnixMillis,
    ) -> Result<FactId, RunError> {
        self.observe(
            vec![Change::new(
                Fact::ModelCleanupObserved {
                    attempt: self.attempt,
                    cleanup,
                },
                at,
            )],
            vec![],
        )
        .await
    }

    /// Local assessment is claim/head fenced, never late source evidence.
    /// `None` means it was not recorded; keep observing the original source.
    pub async fn recovery(
        &self,
        evidence: RecoveryEvidence,
        at: UnixMillis,
    ) -> Result<Option<FactId>, RunError> {
        let head = Head::from(&self.store.frontier(self.claim.run()).await?);
        let change = Change::new(
            Fact::AttemptRecoveryRecorded {
                attempt: self.attempt,
                recovery: evidence.recovery,
            },
            at,
        );
        let id = change.id;
        let publication = PendingPublication {
            run: self.claim.run(),
            claim: Some(self.claim.clone()),
            head,
            changes: vec![change],
            contents: evidence.contents,
            steering: None,
        };
        match settle(&self.store, &publication).await? {
            PublicationResolution::Committed(_) => Ok(Some(id)),
            PublicationResolution::NotCommitted => Ok(None),
        }
    }

    async fn observe(
        &self,
        changes: Vec<Change>,
        contents: Vec<ContentBlob>,
    ) -> Result<FactId, RunError> {
        let id = changes[0].id;
        let publication = PendingPublication {
            run: self.claim.run(),
            claim: None,
            // Observation submission ignores Head: genuine source evidence is
            // accepted after driver replacement and does not require a read/CAS.
            head: Head {
                revision: 0,
                control_version: 0,
            },
            changes,
            contents,
            steering: None,
        };
        match settle(&self.store, &publication).await? {
            PublicationResolution::Committed(_) => Ok(id),
            PublicationResolution::NotCommitted => Err(RunError::Internal(
                "model source observation unexpectedly fenced".into(),
            )),
        }
    }
}

/// Publication capability for one admitted original external task. Its source
/// owner keeps publication futures alive independently of notification delivery.
#[derive(Clone)]
pub struct ExternalWitness {
    store: Store,
    run: RunId,
    task: ExternalTaskId,
}

impl ExternalWitness {
    pub(super) fn new(store: Store, run: RunId, task: ExternalTaskId) -> Self {
        Self { store, run, task }
    }

    pub fn with_data_writer(&self, actual: DataWriter) -> Result<Self, StoreError> {
        Ok(Self {
            store: self.store.with_data_writer(actual)?,
            run: self.run,
            task: self.task,
        })
    }

    pub async fn record(
        &self,
        index: u64,
        observation: ExternalObservation,
        at: UnixMillis,
    ) -> Result<FactId, RunError> {
        let publication = self.prepare(index, observation, at);
        match settle(&self.store, &publication).await? {
            PublicationResolution::Committed(_) => Ok(publication.changes[0].id),
            PublicationResolution::NotCommitted => Err(RunError::Internal(
                "external source observation unexpectedly fenced".into(),
            )),
        }
    }

    pub fn prepare_cleanup(
        &self,
        cleanup: OperationCleanup,
        at: UnixMillis,
    ) -> ExternalCleanupPublication {
        ExternalCleanupPublication {
            store: self.store.clone(),
            publication: self.prepare(0, ExternalObservation::Cleanup { cleanup }, at),
        }
    }

    fn prepare(
        &self,
        index: u64,
        observation: ExternalObservation,
        at: UnixMillis,
    ) -> PendingPublication {
        let task = self.task;
        let (facts, contents) = match observation {
            ExternalObservation::Bound { descriptor } => (
                vec![Fact::ExternalTaskBound {
                    task,
                    descriptor: descriptor.reference().clone(),
                }],
                vec![descriptor],
            ),
            ExternalObservation::Output {
                output,
                model_time_ms,
            } => (
                vec![Fact::ExternalTaskObserved {
                    task,
                    index,
                    output,
                    model_time_ms,
                }],
                vec![],
            ),
            ExternalObservation::Closed {
                outcome,
                diagnostic,
                final_message,
                publication,
            } => {
                let mut facts = vec![Fact::ExternalTaskClosed {
                    task,
                    outcome,
                    diagnostic,
                    final_message,
                }];
                let mut contents = vec![];
                if let Some(pending) = publication {
                    facts.push(Fact::ExternalPublication {
                        event: ExternalPublicationEvent::Pending {
                            id: pending.publication,
                            task,
                            source: pending.source.reference().clone(),
                        },
                    });
                    contents.push(pending.source);
                }
                (facts, contents)
            }
            ExternalObservation::Cleanup { cleanup } => (
                vec![Fact::ExternalTaskCleanupObserved { task, cleanup }],
                vec![],
            ),
        };
        let changes: Vec<_> = facts
            .into_iter()
            .map(|fact| Change::new(fact, at))
            .collect();
        PendingPublication {
            run: self.run,
            claim: None,
            // Late source observations do not use a driver Head/CAS.
            head: Head {
                revision: 0,
                control_version: 0,
            },
            changes,
            contents,
            steering: None,
        }
    }
}

/// One frozen source-cleanup observation and its original accepted writer.
pub struct ExternalCleanupPublication {
    store: Store,
    publication: PendingPublication,
}
impl ExternalCleanupPublication {
    pub fn fact_id(&self) -> FactId {
        self.publication.changes[0].id
    }

    pub async fn record(&self) -> Result<FactId, RunError> {
        match settle(&self.store, &self.publication).await? {
            PublicationResolution::Committed(_) => Ok(self.fact_id()),
            PublicationResolution::NotCommitted => Err(RunError::Internal(
                "external source cleanup observation unexpectedly fenced".into(),
            )),
        }
    }

    pub async fn reconcile(&self) -> Result<FactId, RunError> {
        let result = self.publication.reconcile(&self.store).await;
        match settle_result(&self.store, &self.publication, result).await? {
            PublicationResolution::Committed(_) => Ok(self.fact_id()),
            PublicationResolution::NotCommitted => Err(RunError::Internal(
                "external source cleanup observation unexpectedly fenced".into(),
            )),
        }
    }
}

#[derive(Clone)]
pub struct PublicationWitness {
    store: Store,
    run: RunId,
    key: ExternalPublicationKey,
}
impl PublicationWitness {
    pub(super) fn new(store: Store, run: RunId, key: ExternalPublicationKey) -> Self {
        Self { store, run, key }
    }
    pub fn with_data_writer(&self, actual: DataWriter) -> Result<Self, StoreError> {
        Ok(Self {
            store: self.store.with_data_writer(actual)?,
            run: self.run,
            key: self.key,
        })
    }
    pub async fn bound(&self, original: RecoveryRef, at: UnixMillis) -> Result<FactId, RunError> {
        self.record(
            ExternalPublicationEvent::Bound {
                key: self.key,
                original,
            },
            at,
        )
        .await
    }
    pub async fn observed(
        &self,
        observation: OperationReply,
        outcome: ExternalPublicationOutcome,
        at: UnixMillis,
    ) -> Result<FactId, RunError> {
        self.record(
            ExternalPublicationEvent::Observed {
                key: self.key,
                observation,
                outcome,
            },
            at,
        )
        .await
    }
    pub async fn prevented_before_host_admission(
        &self,
        diagnostic: String,
        at: UnixMillis,
    ) -> Result<FactId, RunError> {
        self.record(
            ExternalPublicationEvent::PreventedBeforeHostAdmission {
                key: self.key,
                diagnostic,
            },
            at,
        )
        .await
    }
    pub async fn cleanup(
        &self,
        cleanup: OperationCleanup,
        at: UnixMillis,
    ) -> Result<FactId, RunError> {
        self.record(
            ExternalPublicationEvent::CleanupObserved {
                key: self.key,
                cleanup,
            },
            at,
        )
        .await
    }
    // Only the owner of a newly acknowledged T1 may use this before calling
    // Native dispatch. Validation allocates no per-item physical resources.
    pub(super) async fn prevented_before_dispatch(
        &self,
        diagnostic: String,
        at: UnixMillis,
    ) -> Result<FactId, RunError> {
        self.record_all(
            vec![
                ExternalPublicationEvent::PreventedBeforeHostAdmission {
                    key: self.key,
                    diagnostic,
                },
                ExternalPublicationEvent::CleanupObserved {
                    key: self.key,
                    cleanup: OperationCleanup::Confirmed,
                },
            ],
            at,
        )
        .await
    }
    async fn record(
        &self,
        event: ExternalPublicationEvent,
        at: UnixMillis,
    ) -> Result<FactId, RunError> {
        self.record_all(vec![event], at).await
    }
    async fn record_all(
        &self,
        events: Vec<ExternalPublicationEvent>,
        at: UnixMillis,
    ) -> Result<FactId, RunError> {
        let changes: Vec<_> = events
            .into_iter()
            .map(|event| Change::new(Fact::ExternalPublication { event }, at))
            .collect();
        let id = changes[0].id;
        let publication = PendingPublication {
            run: self.run,
            claim: None,
            head: Head {
                revision: 0,
                control_version: 0,
            },
            changes,
            contents: vec![],
            steering: None,
        };
        match settle(&self.store, &publication).await? {
            PublicationResolution::Committed(_) => Ok(id),
            PublicationResolution::NotCommitted => unreachable!(
                "original publication evidence is late, never a discarded policy decision"
            ),
        }
    }
}

async fn settle(
    store: &Store,
    publication: &PendingPublication,
) -> Result<PublicationResolution, RunError> {
    let result = match publication.submit(store).await {
        Ok(commit) => Ok(PublicationResolution::Committed(commit)),
        Err(source)
            if publication.claim.is_some()
                && matches!(
                    source.underlying(),
                    StoreError::RevisionConflict { .. } | StoreError::InvalidTransition(_)
                ) =>
        {
            // Only common reconciliation can prove that the original IDs
            // are absent and this claim/head is fenced. Do not infer that
            // from an InvalidTransition diagnostic.
            publication.reconcile(store).await
        }
        Err(source) => Err(source),
    };
    settle_result(store, publication, result).await
}

pub(super) async fn settle_result(
    store: &Store,
    publication: &PendingPublication,
    mut result: Result<PublicationResolution, StoreError>,
) -> Result<PublicationResolution, RunError> {
    let mut delay = Duration::from_millis(25);
    loop {
        match result {
            Ok(resolution) => return Ok(resolution),
            Err(source)
                if matches!(
                    source.underlying(),
                    StoreError::CommitUnknown(_) | StoreError::OperationUnknown
                ) =>
            {
                // Settle this exact receipt while retaining its IDs and
                // content. Never repeat source normalization or generation.
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(Duration::from_secs(1));
                result = publication.reconcile(store).await;
            }
            Err(error) => return Err(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        DriverExit, Engine,
        reconcile::tests::{apply_policy_fact, model_closure, policy_view},
    };
    use futures_util::FutureExt;
    use maka_agent_facts::{
        context::ModelPurpose,
        durable::*,
        input::RunInput,
        model::{ModelFinishReason, ModelToolCall, ToolInput},
    };
    use maka_agent_state::{Admission, DriverDomain, fold::tool_key};
    use maka_event_log::{
        root::{RootNamespaces, RootOwner},
        root_store::RootStore,
    };
    use std::panic::AssertUnwindSafe;
    type TestResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
    fn at() -> UnixMillis {
        UnixMillis(1)
    }

    // Real Root/Store and original witness; typed model facts only, no provider/VM execution.
    async fn fixture(
        admit_main: bool,
    ) -> TestResult<(
        tempfile::TempDir,
        RootStore,
        Store,
        DriverClaim,
        ModelAttemptId,
        ModelWitness,
    )> {
        fixture_with_retries(admit_main, None).await
    }

    async fn fixture_with_retries(
        admit_main: bool,
        retries: Option<u32>,
    ) -> TestResult<(
        tempfile::TempDir,
        RootStore,
        Store,
        DriverClaim,
        ModelAttemptId,
        ModelWitness,
    )> {
        let temp = tempfile::tempdir()?;
        let (root, store) = fixture_root(temp.path(), RootOwner::create).await?;
        let mut policy = policy_view(None);
        if let Some(retries) = retries {
            policy.spec.budget.retries = retries;
        }
        let empty = ContentBlob::new(vec![]);
        let tool_selection = ContentBlob::json(&serde_json::json!({
            "definitions": [], "directOnly": [], "services": [], "internalBindings": {}
        }))?;
        let input = ContentBlob::json(&RunInput::Message {
            content: "original provider recovery fixture".to_string().into(),
            request_fingerprint: None,
            source_messages: vec![],
        })?;
        policy.spec.tool_selection = tool_selection.reference().clone();
        policy.spec.input = input.reference().clone();
        let spec = ContentBlob::json(&policy.spec)?;
        apply_policy_fact(
            &mut policy,
            Fact::RunAdmitted {
                spec: spec.reference().clone(),
            },
        );
        // Reuse only its typed request; the Store below never receives that helper's closure.
        let (_, mut request, attempt) = model_closure(
            policy.clone(),
            ModelPurpose::Main,
            ModelFinishReason::Stop,
            Outcome::Success,
            false,
        );
        let admission = Admission::new(policy.spec, at(), vec![empty, tool_selection, input]);
        let run = admission.run();
        store.admit(admission).await?;
        let claim = store.claim(run).await?;
        let provenance = ContentBlob::json(&serde_json::json!({
            "estimatedInputTokens": 0,
            "breakdown": maka_agent_facts::context::PreparedContextBreakdown::default(),
            "modelContext": null,
            "previousCheckpointId": null,
        }))?;
        let surface = ContentBlob::json(&maka_agent_facts::composition::CompositionSurface {
            system_prompt: None,
            tools: vec![],
            sources: vec![],
        })?;
        request.composition.surface = surface.reference().clone();
        request.provenance = provenance.reference().clone();
        let encoded = ContentBlob::json(&request)?;
        let mut changes = vec![Fact::StepPrepared {
            step: request.step,
            request: encoded.reference().clone(),
            adjudications: vec![],
        }];
        if admit_main {
            changes.extend([
                Fact::ModelAttemptPrepared {
                    attempt,
                    step: request.step,
                },
                Fact::ModelAttemptAdmitted {
                    attempt,
                    upstream: serde_json::json!({"typed":"original-model-source"}),
                },
            ]);
        }
        append(&store, &claim, changes, vec![encoded, provenance, surface]).await?;
        let witness = ModelWitness::new(store.clone(), claim.clone(), attempt);
        Ok((temp, root, store, claim, attempt, witness))
    }

    async fn fixture_root(
        path: &std::path::Path,
        open: fn(&std::path::Path, &RootNamespaces) -> std::io::Result<RootOwner>,
    ) -> TestResult<(RootStore, Store)> {
        let base = path.to_path_buf();
        let owner = tokio::task::spawn_blocking(move || {
            open(
                &base.join("root"),
                &RootNamespaces {
                    ownership: base.join("owners"),
                    control: base.join("control"),
                },
            )
        })
        .await??;
        let mut migrations = maka_event_log::ROOT_MIGRATIONS.to_vec();
        migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
        let root = RootStore::open(Arc::new(owner), &migrations).await?;
        let data = root.data_writer()?;
        let store = Store::new(data.clone(), DriverDomain::new(data)?)?;
        Ok((root, store))
    }

    async fn append(
        store: &Store,
        claim: &DriverClaim,
        facts: Vec<Fact>,
        contents: Vec<ContentBlob>,
    ) -> TestResult<()> {
        let view = store.frontier(claim.run()).await?;
        store
            .append(
                claim,
                (&view).into(),
                facts
                    .into_iter()
                    .map(|fact| Change::new(fact, at()))
                    .collect(),
                contents,
            )
            .await?;
        Ok(())
    }
    fn call(attempt: ModelAttemptId) -> (ToolKey, ModelPart) {
        let key = ToolKey {
            attempt,
            call: "server-side-effect".into(),
        };
        let part = ModelPart::ToolCall {
            call: ModelToolCall {
                id: key.call.clone(),
                name: "server_tool".into(),
                input: ToolInput::Json(serde_json::json!({})),
                provider_options: None,
                provider_executed: true,
            },
        };
        (key, part)
    }

    async fn completed_main(witness: &ModelWitness, cleanup: bool) -> TestResult<()> {
        use maka_agent_facts::context::ModelClosureProtocol;
        let protocol = ModelClosureProtocol {
            model_time_ms: None,
            finish_reason: ModelFinishReason::ToolCalls,
            provider_options: None,
            cache_read_reported: None,
            response_id: None,
            model: None,
            timestamp: None,
            compaction: None,
            summary: None,
        };
        witness
            .closed(
                Outcome::Success,
                None,
                Default::default(),
                serde_json::to_value(protocol)?,
                at(),
            )
            .await?;
        if cleanup {
            witness.cleanup(OperationCleanup::Confirmed, at()).await?;
        }
        Ok(())
    }

    async fn next_main(
        store: &Store,
        view: &maka_agent_state::fold::RunView,
        estimated_input_tokens: u64,
    ) -> TestResult<crate::ports::PreparedStep> {
        use maka_agent_facts::history_snapshot::RequestSource;
        let mut request = store.request(view.run, view.current_step.unwrap()).await?;
        let history = store.session_history(view.spec.owner.clone(), view.spec.session_id.clone());
        let source = RequestSource {
            cut: history.capture_before(view.run).await?,
            current: history.capture().await?,
            current_revision: view.revision,
        };
        let capture = ContentBlob::json(&source)?;
        let provenance = ContentBlob::json(&serde_json::json!({
            "estimatedInputTokens": estimated_input_tokens,
            "breakdown": maka_agent_facts::context::PreparedContextBreakdown::default(),
            "modelContext": {"provider_id": "fixture", "declared_window": 100},
            "previousCheckpointId": null,
        }))?;
        request.step = StepId::new();
        request.source_capture = capture.reference().clone();
        request.source_digest = source.cut.digest;
        request.provenance = provenance.reference().clone();
        Ok(crate::ports::PreparedStep {
            request,
            contents: vec![capture, provenance],
            notifications: vec![],
            steering: None,
            prompt: None,
        })
    }

    async fn stop(store: &Store, run: RunId) -> TestResult<()> {
        let current = store.frontier(run).await?;
        store
            .control(
                run,
                Head::from(&current),
                vec![Change::new(
                    Fact::StopRequested {
                        diagnostic: "user stopped the Run".into(),
                        requester: StopRequester::Internal,
                    },
                    at(),
                )],
                vec![],
            )
            .await?;
        Ok(())
    }

    #[tokio::test]
    async fn ordinary_step_and_attempt_commit_together_and_keep_original_cuts() -> TestResult<()> {
        use crate::reconcile::{Action, Live, next};
        use maka_agent_facts::history_snapshot::RequestSource;

        let (temp, root, store, claim, _, witness) = fixture(true).await?;
        let run = claim.run();
        let result = AssertUnwindSafe(async {
            completed_main(&witness, true).await?;
            let before = store.frontier(run).await?;
            let history =
                store.session_history(before.spec.owner.clone(), before.spec.session_id.clone());
            let original = history.capture().await?;
            let prepared = next_main(&store, &before, 20).await?;
            let step = prepared.request.step;
            let (batch, _, _) = PendingPublication::prepared_step(
                &claim,
                before,
                &Live::default(),
                None,
                prepared,
                true,
                None,
                at(),
            )?;
            let commit = batch.submit(&store).await?;
            let [step_fact, attempt_fact] = &commit.facts[..] else {
                panic!("the Step and attempt must share one acknowledged write");
            };
            let Fact::ModelAttemptPrepared {
                attempt,
                step: attempted,
            } = attempt_fact.fact
            else {
                panic!("the second fact must prepare the original attempt");
            };
            assert_eq!(attempted, step);
            assert_eq!(attempt_fact.revision, step_fact.revision + 1);
            let latest = history.capture().await?;
            let step_sequence = history
                .fact_sequence(&latest, run, step_fact.id)
                .await?
                .unwrap();
            let step_cut = history.capture_at(step_sequence).await?;
            assert_eq!(
                history
                    .fact_sequence(&step_cut, run, attempt_fact.id)
                    .await?,
                None
            );
            let request = history.request(&step_cut, run, step).await?;
            let source: RequestSource =
                serde_json::from_slice(&store.content(run, request.source_capture).await?)?;
            assert_eq!(source.current, original);
            assert_eq!(source.current_revision + 1, step_fact.revision);
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(attempt)
        })
        .catch_unwind()
        .await;
        root.shutdown().await?;
        let attempt = match result {
            Ok(result) => result?,
            Err(panic) => std::panic::resume_unwind(panic),
        };
        drop((root, store, claim, witness));

        let (root, store) = fixture_root(temp.path(), RootOwner::open).await?;
        let result = AssertUnwindSafe(async {
            let claim = store.claim(run).await?;
            let post_prepare = store.frontier(run).await?;
            let engine = Engine::new(store.clone());
            let level = engine.model_level(&post_prepare, &[], false).await?;
            assert!(matches!(
                next(&post_prepare, &Live::default(), at(), Some(&level), false),
                Action::Start(original) if original == attempt
            ));
            assert_eq!(post_prepare.attempts[&attempt].admission, None);
            stop(&store, run).await?;
            assert!(
                !engine
                    .publish(
                        Some(&claim),
                        &post_prepare,
                        vec![Fact::ModelAttemptAdmitted {
                            attempt,
                            upstream: serde_json::Value::Null
                        }],
                        vec![],
                        at(),
                    )
                    .await?
            );
            assert_eq!(
                store.frontier(run).await?.attempts[&attempt].admission,
                None
            );
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        })
        .catch_unwind()
        .await;
        root.shutdown().await?;
        match result {
            Ok(result) => result,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }

    #[tokio::test]
    async fn pending_cleanup_waits_and_compaction_keep_the_step_separate() -> TestResult<()> {
        use crate::ports::Preparation;
        use crate::reconcile::{Action, CompactionLevel, Live, next};

        for (cleanup, ready_wait, estimated) in
            [(false, false, 20), (true, true, 20), (true, false, 100)]
        {
            let (_temp, root, store, claim, attempt, witness) = fixture(true).await?;
            let result = AssertUnwindSafe(async {
                let run = claim.run();
                completed_main(&witness, cleanup && !ready_wait).await?;
                let wait = WaitId::new();
                if ready_wait {
                    append(&store, &claim, vec![Fact::WaitRegistered {
                        wait, reason: WaitReason::Model { attempt }, due_at: None,
                    }], vec![]).await?;
                    witness.cleanup(OperationCleanup::Confirmed, at()).await?;
                }
                let before = store.frontier(run).await?;
                let prepared = next_main(&store, &before, estimated).await?;
                let (batch, _, _) = PendingPublication::prepared_step(
                    &claim, before, &Live::default(), None, prepared, true, None, at()
                )?;
                let commit = batch.submit(&store).await?;
                assert!(matches!(commit.facts.as_slice(), [RecordedFact { fact: Fact::StepPrepared { .. }, .. }]));
                let view = store.frontier(run).await?;
                assert_eq!(view.current_attempt, Some(attempt));
                let level = Engine::new(store.clone()).model_level(&view, &[], false).await?;
                let action = next(&view, &Live::default(), at(), Some(&level), false);
                if ready_wait {
                    assert!(matches!(action, Action::Satisfy(id) if id == wait));
                } else if cleanup {
                    assert!(matches!(level.compaction, CompactionLevel::Fresh { adopt: true, .. }));
                    assert!(matches!(action, Action::Prepare(Preparation::Summary)));
                } else {
                    assert!(matches!(action, Action::Wait(WaitReason::Model { attempt: waiting }, _) if waiting == attempt));
                }
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
            }).catch_unwind().await;
            root.shutdown().await?;
            match result {
                Ok(result) => result?,
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn stop_before_the_batch_fences_both_preparations() -> TestResult<()> {
        use crate::reconcile::Live;

        let (_temp, root, store, claim, _, witness) = fixture(true).await?;
        let result = AssertUnwindSafe(async {
            let run = claim.run();
            completed_main(&witness, true).await?;
            let before = store.frontier(run).await?;
            let revision = before.revision;
            let prepared = next_main(&store, &before, 20).await?;
            let (batch, _, _) = PendingPublication::prepared_step(
                &claim,
                before,
                &Live::default(),
                None,
                prepared,
                true,
                None,
                at(),
            )?;
            stop(&store, run).await?;
            assert!(matches!(
                batch.submit(&store).await,
                Err(StoreError::RevisionConflict { .. })
            ));
            assert!(matches!(
                store.history(run, revision, 3).await?.as_slice(),
                [RecordedFact {
                    fact: Fact::StopRequested { .. },
                    ..
                }]
            ));
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        })
        .catch_unwind()
        .await;
        root.shutdown().await?;
        match result {
            Ok(result) => result,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }

    #[tokio::test]
    async fn tool_admission_can_cross_only_confirmed_model_cleanup() -> TestResult<()> {
        use maka_agent_facts::tools::ToolSemantics;

        for (cleanup, stop, may_admit) in [
            (OperationCleanup::Confirmed, false, true),
            (
                OperationCleanup::Failed {
                    diagnostic: "source still owned".into(),
                },
                false,
                false,
            ),
            (OperationCleanup::Confirmed, true, false),
        ] {
            let (_temp, root, store, claim, attempt, witness) = fixture(true).await?;
            let result = AssertUnwindSafe(async {
                let run = claim.run();
                let tool = ToolKey {
                    attempt,
                    call: "local-read".into(),
                };
                let input = serde_json::json!({});
                witness
                    .part(
                        0,
                        ModelPart::ToolCall {
                            call: ModelToolCall {
                                id: tool.call.clone(),
                                name: "read".into(),
                                input: ToolInput::Json(input.clone()),
                                provider_options: None,
                                provider_executed: false,
                            },
                        },
                        None,
                        at(),
                    )
                    .await?;
                let input = ContentBlob::json(&input)?;
                append(
                    &store,
                    &claim,
                    vec![Fact::ToolDecided {
                        tool: tool.clone(),
                        decision: ToolDecision::Approved {
                            input: input.reference().clone(),
                            resources: vec![],
                            approval: None,
                            display: Default::default(),
                            semantics: ToolSemantics::Parallel,
                        },
                    }],
                    vec![input],
                )
                .await?;
                let before = store.frontier(run).await?;
                let proof = witness.prepare_cleanup(cleanup.clone(), UnixMillis(2));
                assert_eq!(proof.record().await?, proof.fact_id());
                assert_eq!(proof.record().await?, proof.fact_id());
                if stop {
                    let current = store.frontier(run).await?;
                    store
                        .control(
                            run,
                            Head::from(&current),
                            vec![Change::new(
                                Fact::StopRequested {
                                    diagnostic: "user stopped the Run".into(),
                                    requester: StopRequester::Internal,
                                },
                                UnixMillis(3),
                            )],
                            vec![],
                        )
                        .await?;
                }
                let admitted = Engine::new(store.clone())
                    .publish(
                        Some(&claim),
                        &before,
                        vec![Fact::ToolAdmitted { tool: tool.clone() }],
                        vec![],
                        UnixMillis(4),
                    )
                    .await?;
                assert_eq!(admitted, may_admit);
                let history = store.history(run, before.revision, 3).await?;
                assert_eq!(history.len(), if stop || may_admit { 2 } else { 1 });
                assert_eq!(history[0].id, proof.fact_id());
                assert_eq!(history[0].at, UnixMillis(2));
                assert_eq!(history[0].revision, before.revision + 1);
                assert_eq!(
                    history[0].fact,
                    Fact::ModelCleanupObserved { attempt, cleanup }
                );
                if may_admit {
                    assert_eq!(history[1].fact, Fact::ToolAdmitted { tool: tool.clone() });
                }
                let current = store.frontier(run).await?;
                assert_eq!(current.tools[&tool_key(&tool)].admitted, may_admit);
                assert_eq!(current.stopped, stop);
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
            })
            .catch_unwind()
            .await;
            root.shutdown().await?;
            match result {
                Ok(result) => result?,
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn unobservable_provider_effect_fails_without_inventing_a_result() -> TestResult<()> {
        let (_temp, root, store, claim, attempt, witness) = fixture(true).await?;
        let result = AssertUnwindSafe(async {
            let (tool, part) = call(attempt);
            witness.part(0, part, None, at()).await?;
            let blocker = BlockerId::new();
            let reason = BlockerKind::ProviderEffectUnknown {
                attempt,
                call: tool.call.clone(),
            };
            append(
                &store,
                &claim,
                vec![Fact::Blocked {
                    blocker,
                    reason: reason.clone(),
                }],
                vec![],
            )
            .await?;

            let exit = Engine::new(store.clone())
                .current_authority_unavailable(
                    claim.clone(),
                    AuthorityStage::BackendScope,
                    "provider no longer accessible".into(),
                    at(),
                )
                .await?;
            assert!(matches!(
                exit,
                DriverExit::Terminal {
                    terminal: Terminal::Failed,
                    ..
                }
            ));

            let view = store.frontier(claim.run()).await?;
            assert_eq!(view.recovery_failure(), Some(&reason));
            assert!(view.has_unsettled_recovery());
            let mut successor = view.spec.clone();
            successor.turn_id = uuid::Uuid::new_v4().to_string();
            successor.trigger = Trigger::Message {
                message_id: uuid::Uuid::new_v4().to_string(),
            };
            let error = store
                .admit(Admission::new(successor.clone(), at(), vec![]))
                .await
                .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("previous Run has unsettled original operations")
            );
            let observed = &view.tools[&tool_key(&tool)];
            assert!(observed.provider_result.is_none() && observed.accepted.is_none());
            let history = store.history(claim.run(), 0, 32).await?;
            assert_eq!(
                history
                    .iter()
                    .filter(|f| matches!(f.fact, Fact::ModelAttemptAdmitted { .. }))
                    .count(),
                1
            );
            assert!(matches!(
                history.last().map(|f| &f.fact),
                Some(Fact::RunTerminated {
                    terminal: Terminal::Failed,
                    ..
                })
            ));
            witness.cleanup(OperationCleanup::Confirmed, at()).await?;
            let sealed = store.frontier(claim.run()).await?;
            assert!(!sealed.blocks_continuation());
            store.admit(Admission::new(successor, at(), vec![])).await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        })
        .catch_unwind()
        .await;
        root.shutdown().await?;
        match result {
            Ok(result) => result,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }

    #[tokio::test]
    async fn deferred_compaction_reads_summary_without_reopening_protocol_blockers()
    -> TestResult<()> {
        use maka_agent_facts::context::{ModelClosureProtocol, SummaryResult, TextSummary};
        let (_temp, root, store, claim, _, _) = fixture(false).await?;
        let result = AssertUnwindSafe(async {
            let run = claim.run();
            let view = store.frontier(run).await?;
            let mut main = store
                .request(run, view.current_step.ok_or("missing Main")?)
                .await?;
            let mut summary = main.clone();
            summary.step = StepId::new();
            summary.accounting.purpose = ModelPurpose::Summary;
            let encoded = ContentBlob::json(&summary)?;
            let attempt = ModelAttemptId::new();
            let summary_result = SummaryResult::Text {
                summary: TextSummary {
                    text: "prior work".into(),
                },
            };
            append(
                &store,
                &claim,
                vec![
                    Fact::StepPrepared {
                        step: summary.step,
                        request: encoded.reference().clone(),
                        adjudications: vec![],
                    },
                    Fact::ModelAttemptPrepared {
                        attempt,
                        step: summary.step,
                    },
                    Fact::ModelAttemptAdmitted {
                        attempt,
                        upstream: serde_json::Value::Null,
                    },
                    Fact::ModelClosed {
                        attempt,
                        outcome: Outcome::Success,
                        diagnostic: None,
                        usage: Default::default(),
                        protocol: serde_json::to_value(ModelClosureProtocol {
                            model_time_ms: None,
                            finish_reason: ModelFinishReason::Stop,
                            provider_options: None,
                            cache_read_reported: None,
                            response_id: None,
                            model: None,
                            timestamp: None,
                            compaction: None,
                            summary: Some(summary_result),
                        })?,
                    },
                    Fact::ModelCleanupObserved {
                        attempt,
                        cleanup: OperationCleanup::Confirmed,
                    },
                ],
                vec![encoded],
            )
            .await?;

            main.step = StepId::new();
            main.compaction_recovery = Some(attempt);
            let encoded = ContentBlob::json(&main)?;
            append(
                &store,
                &claim,
                vec![Fact::StepPrepared {
                    step: main.step,
                    request: encoded.reference().clone(),
                    adjudications: vec![],
                }],
                vec![encoded],
            )
            .await?;
            let main_attempt = ModelAttemptId::new();
            append(
                &store,
                &claim,
                vec![
                    Fact::ModelAttemptPrepared {
                        attempt: main_attempt,
                        step: main.step,
                    },
                    Fact::ModelAttemptAdmitted {
                        attempt: main_attempt,
                        upstream: serde_json::Value::Null,
                    },
                    Fact::ModelClosed {
                        attempt: main_attempt,
                        outcome: Outcome::Success,
                        diagnostic: None,
                        usage: Default::default(),
                        protocol: serde_json::to_value(ModelClosureProtocol {
                            model_time_ms: None,
                            finish_reason: ModelFinishReason::Stop,
                            provider_options: None,
                            cache_read_reported: None,
                            response_id: None,
                            model: None,
                            timestamp: None,
                            compaction: None,
                            summary: None,
                        })?,
                    },
                    Fact::ModelCleanupObserved {
                        attempt: main_attempt,
                        cleanup: OperationCleanup::Confirmed,
                    },
                ],
                vec![],
            )
            .await?;

            main.step = StepId::new();
            let encoded = ContentBlob::json(&main)?;
            append(
                &store,
                &claim,
                vec![Fact::StepPrepared {
                    step: main.step,
                    request: encoded.reference().clone(),
                    adjudications: vec![],
                }],
                vec![encoded],
            )
            .await?;
            let view = store.frontier(run).await?;
            assert!(!view.attempts.contains_key(&attempt));
            let engine = Engine::new(store.clone());
            let level = engine.model_level(&view, &[], false).await?;
            assert_eq!(
                level.compaction,
                crate::reconcile::CompactionLevel::Candidate {
                    origin: maka_agent_facts::context::SummaryOrigin { run, attempt },
                    adopt: false
                }
            );

            let blocker = BlockerId::new();
            append(
                &store,
                &claim,
                vec![Fact::Blocked {
                    blocker,
                    reason: BlockerKind::UnsupportedProtocol {
                        protocol: "compaction-budget-attempt-missing".into(),
                        version: 1,
                    },
                }],
                vec![],
            )
            .await?;
            let parked = store.frontier(run).await?;
            let evidence = ContentBlob::json(&attempt)?;
            let resolution = Fact::BlockerResolved {
                blocker,
                evidence: evidence.reference().clone(),
            };
            let error = store
                .append(
                    &claim,
                    (&parked).into(),
                    vec![Change::new(resolution.clone(), at())],
                    vec![evidence],
                )
                .await
                .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("requires an observation from its original source")
            );
            assert_eq!(store.frontier(run).await?.revision, parked.revision);

            let mut replay = parked.clone();
            replay.apply(&RecordedFact {
                schema_version: SCHEMA_VERSION,
                id: FactId::new(),
                run,
                revision: parked.revision + 1,
                at: at(),
                fact: resolution,
            })?;
            assert!(replay.recovery_failure().is_none());
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        })
        .catch_unwind()
        .await;
        root.shutdown().await?;
        match result {
            Ok(result) => result,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }

    #[tokio::test]
    async fn fail_after_driver_error_interrupts_open_attempt_without_adding_blockers()
    -> TestResult<()> {
        let (_temp, root, store, claim, attempt, _witness) = fixture(true).await?;
        let result = AssertUnwindSafe(async {
            append(
                &store,
                &claim,
                vec![Fact::ModelCleanupObserved {
                    attempt,
                    cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                }],
                vec![],
            )
            .await?;

            let exit = Engine::new(store.clone())
                .fail_after_driver_error(&claim, "driver crashed".into(), at())
                .await?;
            assert!(matches!(
                exit,
                DriverExit::Terminal {
                    terminal: Terminal::Failed,
                    ..
                }
            ));

            let view = store.frontier(claim.run()).await?;
            assert!(view.blockers.is_empty(), "{:?}", view.blockers);
            assert!(view.attempts[&attempt].interrupted.is_some());
            assert!(!view.blocks_followup());

            let mut successor = view.spec.clone();
            successor.turn_id = uuid::Uuid::new_v4().to_string();
            successor.trigger = Trigger::Message {
                message_id: uuid::Uuid::new_v4().to_string(),
            };
            store.admit(Admission::new(successor, at(), vec![])).await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        })
        .catch_unwind()
        .await;
        root.shutdown().await?;
        match result {
            Ok(result) => result,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }

    #[tokio::test]
    async fn fail_after_driver_error_preserves_risk_cancellation_and_existing_blockers()
    -> TestResult<()> {
        // Case 1: existing recovery blocker is preserved without adding another blocker.
        let (_temp, root, store, claim, attempt, witness) = fixture(true).await?;
        let result = AssertUnwindSafe(async {
            let (tool, part) = call(attempt);
            witness.part(0, part, None, at()).await?;
            let reason = BlockerKind::ProviderEffectUnknown {
                attempt,
                call: tool.call.clone(),
            };
            append(
                &store,
                &claim,
                vec![Fact::Blocked {
                    blocker: BlockerId::new(),
                    reason: reason.clone(),
                }],
                vec![],
            )
            .await?;

            let exit = Engine::new(store.clone())
                .fail_after_driver_error(&claim, "driver crashed".into(), at())
                .await?;
            assert!(matches!(
                exit,
                DriverExit::Terminal {
                    terminal: Terminal::Failed,
                    ..
                }
            ));
            let view = store.frontier(claim.run()).await?;
            assert_eq!(view.blockers.len(), 1);
            assert_eq!(view.recovery_failure(), Some(&reason));
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        })
        .catch_unwind()
        .await;
        root.shutdown().await?;
        match result {
            Ok(result) => result?,
            Err(panic) => std::panic::resume_unwind(panic),
        }

        // Case 2: cancelled_by_risk terminates as Cancelled with zero extra blockers.
        let (_temp, root, store, claim, attempt, witness) = fixture(true).await?;
        let result = AssertUnwindSafe(async {
            let (tool, part) = call(attempt);
            witness.part(0, part, None, at()).await?;
            let blocker = BlockerId::new();
            append(
                &store,
                &claim,
                vec![
                    Fact::Blocked {
                        blocker,
                        reason: BlockerKind::ProviderEffectUnknown {
                            attempt,
                            call: tool.call.clone(),
                        },
                    },
                    Fact::RiskAdjudicated {
                        blocker,
                        decision: RiskDecision::CancelBlockedRun {
                            diagnostic: "user cancelled".into(),
                        },
                        scope: RiskActionScope::RunCancellation,
                    },
                ],
                vec![],
            )
            .await?;

            let exit = Engine::new(store.clone())
                .fail_after_driver_error(&claim, "driver crashed".into(), at())
                .await?;
            assert!(matches!(
                exit,
                DriverExit::Terminal {
                    terminal: Terminal::Cancelled,
                    ..
                }
            ));
            let view = store.frontier(claim.run()).await?;
            assert_eq!(view.blockers.len(), 1);
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        })
        .catch_unwind()
        .await;
        root.shutdown().await?;
        match result {
            Ok(result) => result,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }

    #[tokio::test]
    async fn fail_after_driver_error_handles_unadmitted_and_admitted_tools_accurately()
    -> TestResult<()> {
        // Unadmitted tool -> ResourcesUnavailable, follow-up still allowed.
        let (_temp, root, store, claim, attempt, witness) = fixture(true).await?;
        let result = AssertUnwindSafe(async {
            let part = ModelPart::ToolCall {
                call: ModelToolCall {
                    id: "local-call".into(),
                    name: "read".into(),
                    input: ToolInput::Json(serde_json::json!({})),
                    provider_options: None,
                    provider_executed: false,
                },
            };
            witness.part(0, part, None, at()).await?;
            append(
                &store,
                &claim,
                vec![Fact::ModelCleanupObserved {
                    attempt,
                    cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
                }],
                vec![],
            )
            .await?;

            let exit = Engine::new(store.clone())
                .fail_after_driver_error(&claim, "driver crashed".into(), at())
                .await?;
            assert!(matches!(
                exit,
                DriverExit::Terminal {
                    terminal: Terminal::Failed,
                    ..
                }
            ));
            let view = store.frontier(claim.run()).await?;
            assert!(matches!(
                view.recovery_failure(),
                Some(BlockerKind::ResourcesUnavailable { .. })
            ));
            assert!(!view.blocks_followup());
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        })
        .catch_unwind()
        .await;
        root.shutdown().await?;
        match result {
            Ok(result) => result,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }

    #[tokio::test]
    async fn coalesced_prepared_step_fences_stop_reconciles_unknown_ack_and_recovers_after_cold_reopen()
    -> TestResult<()> {
        let admit = |_run: RunId, attempt: ModelAttemptId, request: &RequestSpec| {
            Ok(serde_json::json!({"request": request.request, "attempt": attempt}))
        };

        // (a) Pre-execution revocation: StopRequested fences 3-fact coalesced admission.
        let (_temp_stop, root_stop, store_stop, claim_stop, _, witness_stop) =
            fixture(true).await?;
        let stop_res = AssertUnwindSafe(async {
            let run = claim_stop.run();
            completed_main(&witness_stop, true).await?;
            let before = store_stop.frontier(run).await?;
            let rev = before.revision;
            let mut prepared = next_main(&store_stop, &before, 20).await?;
            let body_blob = ContentBlob::json(&serde_json::json!({"body": "frozen-stop"}))?;
            prepared.request.request = body_blob.reference().clone();
            prepared.contents.push(body_blob);
            let (batch, _, launch) = PendingPublication::prepared_step(
                &claim_stop,
                before,
                &super::super::Live::default(),
                Some(&admit),
                prepared,
                true,
                None,
                at(),
            )?;
            assert_eq!(batch.changes.len(), 3);
            assert!(launch.is_some());
            stop(&store_stop, run).await?;
            assert!(matches!(
                batch.submit(&store_stop).await,
                Err(StoreError::RevisionConflict { .. })
            ));
            assert!(matches!(
                batch.reconcile(&store_stop).await?,
                PublicationResolution::NotCommitted
            ));
            let after = store_stop.history(run, rev, 10).await?;
            assert_eq!(after.len(), 1);
            assert!(matches!(after[0].fact, Fact::StopRequested { .. }));
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        })
        .catch_unwind()
        .await;
        root_stop.shutdown().await?;
        match stop_res {
            Ok(r) => r?,
            Err(p) => std::panic::resume_unwind(p),
        }

        // (b) Lost/unknown ACK reconciliation by exact original FactIds + (c) cold reopen recovery.
        let (temp, root, store, claim, _, witness) = fixture(true).await?;
        let run = claim.run();
        let (expected_step, expected_attempt, original_ids) = {
            let res = AssertUnwindSafe(async {
                completed_main(&witness, true).await?;
                let before = store.frontier(run).await?;
                let before_rev = before.revision;
                let mut prepared = next_main(&store, &before, 20).await?;
                let body_blob = ContentBlob::json(&serde_json::json!({"body": "frozen-ok"}))?;
                prepared.request.request = body_blob.reference().clone();
                prepared.contents.push(body_blob);
                let step = prepared.request.step;
                let (batch, _, launch) = PendingPublication::prepared_step(
                    &claim,
                    before,
                    &super::super::Live::default(),
                    Some(&admit),
                    prepared,
                    true,
                    None,
                    at(),
                )?;
                let launch = launch.expect("coalesced launch");
                assert_eq!(batch.changes.len(), 3);
                let ids: Vec<FactId> = batch.changes.iter().map(|c| c.id).collect();
                // Unknown ACK when NOT yet on disk -> reconcile commits exact original 3 FactIds.
                let PublicationResolution::Committed(first) = batch.reconcile(&store).await? else {
                    panic!(
                        "reconcile on unfenced uncommitted 3-fact batch must commit original IDs"
                    );
                };
                assert_eq!(first.facts.iter().map(|f| f.id).collect::<Vec<_>>(), ids);
                assert_eq!(store.frontier(run).await?.revision, before_rev + 3);
                // Unknown ACK when ALREADY on disk -> reconcile returns exact original 3 FactIds without duplicating.
                let PublicationResolution::Committed(second) = batch.reconcile(&store).await?
                else {
                    panic!("lost ACK reconciliation must recover exact original 3-fact batch");
                };
                assert!(batch.original_recorded(&second.facts)?);
                assert_eq!(second.facts.iter().map(|f| f.id).collect::<Vec<_>>(), ids);
                assert_eq!(store.frontier(run).await?.revision, before_rev + 3);
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>((step, launch.attempt, ids))
            })
            .catch_unwind()
            .await;
            drop((store, claim, witness));
            root.close().await?;
            match res {
                Ok(r) => r?,
                Err(p) => std::panic::resume_unwind(p),
            }
        };

        // Cold reopen from disk must recover exact original admitted step & attempt.
        let (reopened_root, reopened_store) =
            fixture_root(temp.path(), RootOwner::open_existing).await?;
        let cold_res = AssertUnwindSafe(async {
            let view = reopened_store.frontier(run).await?;
            assert_eq!(view.current_step, Some(expected_step));
            assert_eq!(view.current_attempt, Some(expected_attempt));
            assert!(view.attempts[&expected_attempt].admission.is_some());
            let hist = reopened_store.history(run, 0, 64).await?;
            for id in &original_ids {
                assert!(
                    hist.iter().any(|f| &f.id == id),
                    "cold reopen missing original coalesced fact {id}"
                );
            }
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        })
        .catch_unwind()
        .await;
        reopened_root.shutdown().await?;
        match cold_res {
            Ok(r) => r,
            Err(p) => std::panic::resume_unwind(p),
        }
    }

    #[tokio::test]
    async fn coalesced_closed_with_all_and_tool_admit_fence_stop_reconcile_and_survive_cold_reopen()
    -> TestResult<()> {
        use maka_agent_facts::context::ModelClosureProtocol;
        use maka_agent_facts::tools::ToolSemantics;

        let (temp, root, store, claim, attempt, witness) = fixture(true).await?;
        let run = claim.run();
        let tool_key = ToolKey {
            attempt,
            call: "call-coalesced".into(),
        };
        let (closed_ids, tool_ids) = {
            let res = AssertUnwindSafe(async {
                let before_rev = store.frontier(run).await?.revision;
                let part = ModelPart::ToolCall {
                    call: ModelToolCall {
                        id: tool_key.call.clone(),
                        name: "read_file".into(),
                        input: ToolInput::Json(serde_json::json!({"path": "a.txt"})),
                        provider_options: None,
                        provider_executed: false,
                    },
                };
                let protocol = serde_json::to_value(ModelClosureProtocol {
                    model_time_ms: Some(12),
                    finish_reason: ModelFinishReason::ToolCalls,
                    provider_options: None,
                    cache_read_reported: None,
                    response_id: Some("resp-1".into()),
                    model: Some("test".into()),
                    timestamp: None,
                    compaction: None,
                    summary: None,
                })?;
                witness
                    .closed_with_all(
                        Some(at()),
                        vec![(0, part, None)],
                        Outcome::Success,
                        None,
                        ModelUsage {
                            input_tokens: Some(10),
                            output_tokens: Some(5),
                            ..Default::default()
                        },
                        protocol,
                        Some(OperationCleanup::Confirmed),
                        at(),
                    )
                    .await?;
                let after_close = store.frontier(run).await?;
                // 5 facts atomically committed: FirstToken + Observed + Closed + BudgetCharged + CleanupObserved
                assert_eq!(after_close.revision, before_rev + 5);
                assert_eq!(
                    after_close.attempts[&attempt].cleanup,
                    OperationCleanup::Confirmed
                );
                let closed_facts = store.history(run, before_rev, 10).await?;
                let closed_ids: Vec<FactId> = closed_facts.iter().map(|f| f.id).collect();
                assert_eq!(closed_ids.len(), 5);

                // Boundary 3: coalesced [ToolDecided(Approved), ToolAdmitted]
                let input_blob = ContentBlob::json(&serde_json::json!({"path": "a.txt"}))?;
                let tool_batch = PendingPublication {
                    run,
                    claim: Some(claim.clone()),
                    head: (&after_close).into(),
                    changes: vec![
                        Change::new(
                            Fact::ToolDecided {
                                tool: tool_key.clone(),
                                decision: ToolDecision::Approved {
                                    semantics: ToolSemantics::Parallel,
                                    input: input_blob.reference().clone(),
                                    resources: vec![],
                                    approval: None,
                                    display: Default::default(),
                                },
                            },
                            at(),
                        ),
                        Change::new(Fact::ToolAdmitted { tool: tool_key.clone() }, at()),
                    ],
                    contents: vec![input_blob],
                    steering: None,
                };
                let tool_ids: Vec<FactId> = tool_batch.changes.iter().map(|c| c.id).collect();
                let pre_tool_rev = after_close.revision;
                // Unknown ACK before commit -> reconcile commits exact original 2 FactIds once.
                let PublicationResolution::Committed(committed) =
                    tool_batch.reconcile(&store).await?
                else {
                    panic!("reconcile on unfenced [ToolDecided, ToolAdmitted] must commit original IDs");
                };
                assert_eq!(committed.facts.len(), 2);
                assert_eq!(
                    committed.facts.iter().map(|f| f.id).collect::<Vec<_>>(),
                    tool_ids
                );
                assert_eq!(store.frontier(run).await?.revision, pre_tool_rev + 2);
                // Second reconcile (lost ACK when already committed) -> exact original IDs, zero duplicates.
                let PublicationResolution::Committed(reconciled) =
                    tool_batch.reconcile(&store).await?
                else {
                    panic!("lost ACK reconciliation must recover exact original [ToolDecided, ToolAdmitted]");
                };
                assert!(tool_batch.original_recorded(&reconciled.facts)?);
                assert_eq!(
                    reconciled.facts.iter().map(|f| f.id).collect::<Vec<_>>(),
                    tool_ids
                );
                assert_eq!(store.frontier(run).await?.revision, pre_tool_rev + 2);
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>((closed_ids, tool_ids))
            })
            .catch_unwind()
            .await;
            drop((store, claim, witness));
            root.close().await?;
            match res {
                Ok(r) => r?,
                Err(p) => std::panic::resume_unwind(p),
            }
        };

        // Cold reopen must recover closed attempt + confirmed cleanup + admitted tool.
        let (reopened_root, reopened_store) =
            fixture_root(temp.path(), RootOwner::open_existing).await?;
        let cold_res = AssertUnwindSafe(async {
            let view = reopened_store.frontier(run).await?;
            assert_eq!(view.attempts[&attempt].cleanup, OperationCleanup::Confirmed);
            let k = maka_agent_state::fold::tool_key(&tool_key);
            assert!(view.tools[&k].admitted);
            assert!(matches!(
                view.tools[&k].decision,
                Some(ToolDecision::Approved { .. })
            ));
            let hist = reopened_store.history(run, 0, 64).await?;
            for id in closed_ids.iter().chain(tool_ids.iter()) {
                assert!(hist.iter().any(|f| &f.id == id));
            }
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        })
        .catch_unwind()
        .await;
        reopened_root.shutdown().await?;
        match cold_res {
            Ok(r) => r,
            Err(p) => std::panic::resume_unwind(p),
        }
    }

    #[tokio::test]
    async fn proactive_summary_deterministic_failure_defers_across_restart_and_reevaluates_on_change()
    -> TestResult<()> {
        use crate::ports::Preparation;
        use crate::reconcile::{Action, CompactionLevel, Live, ProactiveDeferral, next};
        use maka_agent_facts::context::ModelFailureProtocol;
        use maka_plugin_core::operation::OperationCleanup;

        let make_provenance = |estimated: u64,
                               route: &str,
                               prev_cp: Option<&str>,
                               compaction_req: Option<&ToolKey>|
         -> serde_json::Value {
            serde_json::json!({
                "resumeModel": null,
                "compactionRequest": compaction_req,
                "codexPreflight": null,
                "routeIdentity": route,
                "estimatedInputTokens": estimated,
                "breakdown": maka_agent_facts::context::PreparedContextBreakdown::default(),
                "modelContext": {
                    "provider_id": "test-provider",
                    "context_window": 2000,
                    "model_context_window": 2000,
                    "declared_window": 1000
                },
                "previousCheckpointId": prev_cp
            })
        };

        let (temp, root, store, claim, _, _) = fixture(false).await?;
        let run = claim.run();
        let (summary_attempt, base_main) = {
            let res = AssertUnwindSafe(async {
                let view = store.frontier(run).await?;
                let mut main = store
                    .request(run, view.current_step.ok_or("missing Main")?)
                    .await?;
                let prov_blob = ContentBlob::json(&make_provenance(900, "route-a", None, None))?;
                main.step = StepId::new();
                main.provenance = prov_blob.reference().clone();
                let main_blob = ContentBlob::json(&main)?;

                let mut summary = main.clone();
                summary.step = StepId::new();
                summary.accounting.purpose = ModelPurpose::Summary;
                let summary_prov = ContentBlob::json(&make_provenance(900, "route-a", None, None))?;
                summary.provenance = summary_prov.reference().clone();
                let summary_blob = ContentBlob::json(&summary)?;
                let attempt = ModelAttemptId::new();
                let failure_protocol = serde_json::to_value(ModelFailureProtocol {
                    failure: maka_model::ModelError::Http {
                        status: 422,
                        message: Some("unprocessable summary".into()),
                    },
                    transport: None,
                })?;

                append(
                    &store,
                    &claim,
                    vec![
                        Fact::StepPrepared {
                            step: main.step,
                            request: main_blob.reference().clone(),
                            adjudications: vec![],
                        },
                        Fact::ProactiveSummaryPrepared {
                            step: summary.step,
                            request: summary_blob.reference().clone(),
                            attempt,
                        },
                        Fact::ModelAttemptAdmitted {
                            attempt,
                            upstream: serde_json::Value::Null,
                        },
                        Fact::ModelClosed {
                            attempt,
                            outcome: Outcome::Error,
                            diagnostic: Some("HTTP 422".into()),
                            usage: Default::default(),
                            protocol: failure_protocol,
                        },
                        Fact::ModelCleanupObserved {
                            attempt,
                            cleanup: OperationCleanup::Confirmed,
                        },
                    ],
                    vec![prov_blob, main_blob, summary_prov, summary_blob],
                )
                .await?;

                let view = store.frontier(run).await?;
                let engine = Engine::new(store.clone());
                let level = engine.model_level(&view, &[], false).await?;
                assert_eq!(
                    level.compaction,
                    CompactionLevel::Deferred {
                        reason: ProactiveDeferral::DeterministicFailure,
                        origin: maka_agent_facts::context::SummaryOrigin { run, attempt },
                        adopt: false,
                    }
                );
                let action = next(&view, &Live::default(), at(), Some(&level), false);
                assert!(matches!(action, Action::Attempt(step) if step == main.step));
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>((attempt, main))
            })
            .catch_unwind()
            .await;
            drop((store, claim));
            root.close().await?;
            match res {
                Ok(r) => r?,
                Err(p) => std::panic::resume_unwind(p),
            }
        };

        // Cold reopen: same Run still derives Deferred from persisted attempt evidence.
        let (reopened_root, reopened_store) =
            fixture_root(temp.path(), RootOwner::open_existing).await?;
        let reopened_res = AssertUnwindSafe(async {
            let claim = reopened_store.claim(run).await?;
            let view = reopened_store.frontier(run).await?;
            let engine = Engine::new(reopened_store.clone());
            let level = engine.model_level(&view, &[], false).await?;
            assert_eq!(
                level.compaction,
                CompactionLevel::Deferred {
                    reason: ProactiveDeferral::DeterministicFailure,
                    origin: maka_agent_facts::context::SummaryOrigin {
                        run,
                        attempt: summary_attempt,
                    },
                    adopt: false,
                }
            );
            assert!(matches!(
                next(&view, &Live::default(), at(), Some(&level), false),
                Action::Attempt(step) if step == base_main.step
            ));

            // 1. Switch route -> re-evaluates to Fresh { prepare: true, adopt: false }.
            let mut switched = base_main.clone();
            switched.step = StepId::new();
            let switched_prov = ContentBlob::json(&make_provenance(900, "route-b", None, None))?;
            switched.provenance = switched_prov.reference().clone();
            let switched_blob = ContentBlob::json(&switched)?;
            append(
                &reopened_store,
                &claim,
                vec![Fact::StepPrepared {
                    step: switched.step,
                    request: switched_blob.reference().clone(),
                    adjudications: vec![],
                }],
                vec![switched_prov, switched_blob],
            )
            .await?;
            let view = reopened_store.frontier(run).await?;
            let level = engine.model_level(&view, &[], false).await?;
            assert_eq!(
                level.compaction,
                CompactionLevel::Fresh {
                    prepare: true,
                    adopt: false,
                }
            );
            assert!(matches!(
                next(&view, &Live::default(), at(), Some(&level), false),
                Action::PrepareProactiveSummary
            ));

            // 2. Adopt new checkpoint on original route -> re-evaluates to Fresh { prepare: true }.
            let mut new_cp = base_main.clone();
            new_cp.step = StepId::new();
            let cp_prov =
                ContentBlob::json(&make_provenance(900, "route-a", Some("cp_after_1"), None))?;
            new_cp.provenance = cp_prov.reference().clone();
            let cp_blob = ContentBlob::json(&new_cp)?;
            append(
                &reopened_store,
                &claim,
                vec![Fact::StepPrepared {
                    step: new_cp.step,
                    request: cp_blob.reference().clone(),
                    adjudications: vec![],
                }],
                vec![cp_prov, cp_blob],
            )
            .await?;
            let view = reopened_store.frontier(run).await?;
            let level = engine.model_level(&view, &[], false).await?;
            assert_eq!(
                level.compaction,
                CompactionLevel::Fresh {
                    prepare: true,
                    adopt: false,
                }
            );

            // 3. Hard window on original route -> Deferred { adopt: true } triggers foreground Summary.
            let mut hard = base_main.clone();
            hard.step = StepId::new();
            let hard_prov = ContentBlob::json(&make_provenance(1050, "route-a", None, None))?;
            hard.provenance = hard_prov.reference().clone();
            let hard_blob = ContentBlob::json(&hard)?;
            append(
                &reopened_store,
                &claim,
                vec![Fact::StepPrepared {
                    step: hard.step,
                    request: hard_blob.reference().clone(),
                    adjudications: vec![],
                }],
                vec![hard_prov, hard_blob],
            )
            .await?;
            let view = reopened_store.frontier(run).await?;
            let level = engine.model_level(&view, &[], false).await?;
            assert_eq!(
                level.compaction,
                CompactionLevel::Deferred {
                    reason: ProactiveDeferral::DeterministicFailure,
                    origin: maka_agent_facts::context::SummaryOrigin {
                        run,
                        attempt: summary_attempt,
                    },
                    adopt: true,
                }
            );
            assert!(matches!(
                next(&view, &Live::default(), at(), Some(&level), false),
                Action::Prepare(Preparation::Summary)
            ));

            // 4. Real ContextOverflow on Deferred soft-window Main still recovers via ContextOverflow.
            let mut soft = base_main.clone();
            soft.step = StepId::new();
            let soft_prov = ContentBlob::json(&make_provenance(900, "route-a", None, None))?;
            soft.provenance = soft_prov.reference().clone();
            let soft_blob = ContentBlob::json(&soft)?;
            let overflow_attempt = ModelAttemptId::new();
            append(
                &reopened_store,
                &claim,
                vec![
                    Fact::StepPrepared {
                        step: soft.step,
                        request: soft_blob.reference().clone(),
                        adjudications: vec![],
                    },
                    Fact::ModelAttemptPrepared {
                        attempt: overflow_attempt,
                        step: soft.step,
                    },
                    Fact::ModelAttemptAdmitted {
                        attempt: overflow_attempt,
                        upstream: serde_json::Value::Null,
                    },
                    Fact::ModelInterrupted {
                        attempt: overflow_attempt,
                        diagnostic: "context length exceeded".into(),
                    },
                    Fact::AttemptRecoveryRecorded {
                        attempt: overflow_attempt,
                        recovery: AttemptRecovery::ContextOverflow {
                            observed_output: false,
                        },
                    },
                    Fact::ModelCleanupObserved {
                        attempt: overflow_attempt,
                        cleanup: OperationCleanup::Confirmed,
                    },
                ],
                vec![soft_prov, soft_blob],
            )
            .await?;
            let view = reopened_store.frontier(run).await?;
            let level = engine.model_level(&view, &[], true).await?;
            assert!(matches!(
                level.compaction,
                CompactionLevel::Deferred { adopt: false, .. }
            ));
            assert!(matches!(
                next(&view, &Live::default(), at(), Some(&level), false),
                Action::Prepare(Preparation::ContextOverflow { attempt }) if attempt == overflow_attempt
            ));

            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        })
        .catch_unwind()
        .await;
        reopened_root.shutdown().await?;
        match reopened_res {
            Ok(r) => r,
            Err(p) => std::panic::resume_unwind(p),
        }
    }

    #[tokio::test]
    async fn proactive_summary_zero_budget_exhausts_after_first_retryable_failure() -> TestResult<()>
    {
        use crate::ports::Preparation;
        use crate::reconcile::{Action, CompactionLevel, Live, ProactiveDeferral, next};
        use maka_agent_facts::context::ModelFailureProtocol;
        use maka_agent_facts::model::error::{ProviderFailure, ProviderFailureReason};
        use maka_plugin_core::operation::OperationCleanup;

        let (_temp, root, store, claim, _, _) = fixture_with_retries(false, Some(0)).await?;
        let res = AssertUnwindSafe(async {
            let run = claim.run();
            let view = store.frontier(run).await?;
            let mut main = store
                .request(run, view.current_step.ok_or("missing Main")?)
                .await?;
            let soft_prov = ContentBlob::json(&serde_json::json!({
                "resumeModel": null,
                "compactionRequest": null,
                "codexPreflight": null,
                "routeIdentity": "route-zero-budget",
                "estimatedInputTokens": 900,
                "breakdown": maka_agent_facts::context::PreparedContextBreakdown::default(),
                "modelContext": {
                    "provider_id": "test-provider",
                    "context_window": 2000,
                    "model_context_window": 2000,
                    "declared_window": 1000
                },
                "previousCheckpointId": null
            }))?;
            main.step = StepId::new();
            main.provenance = soft_prov.reference().clone();
            let main_blob = ContentBlob::json(&main)?;

            let mut summary = main.clone();
            summary.step = StepId::new();
            summary.accounting.purpose = ModelPurpose::Summary;
            let summary_blob = ContentBlob::json(&summary)?;
            let attempt = ModelAttemptId::new();
            let transient_503 = serde_json::to_value(ModelFailureProtocol {
                failure: maka_model::ModelError::Provider(ProviderFailure::new(
                    ProviderFailureReason::RateLimit,
                    "rate limited",
                    true,
                    None,
                )),
                transport: None,
            })?;

            append(
                &store,
                &claim,
                vec![
                    Fact::StepPrepared {
                        step: main.step,
                        request: main_blob.reference().clone(),
                        adjudications: vec![],
                    },
                    Fact::ProactiveSummaryPrepared {
                        step: summary.step,
                        request: summary_blob.reference().clone(),
                        attempt,
                    },
                    Fact::ModelAttemptAdmitted {
                        attempt,
                        upstream: serde_json::Value::Null,
                    },
                    Fact::ModelClosed {
                        attempt,
                        outcome: Outcome::Error,
                        diagnostic: Some("503".into()),
                        usage: Default::default(),
                        protocol: transient_503,
                    },
                    Fact::ModelCleanupObserved {
                        attempt,
                        cleanup: OperationCleanup::Confirmed,
                    },
                ],
                vec![soft_prov, main_blob, summary_blob],
            )
            .await?;

            let engine = Engine::new(store.clone());
            // Soft window with retries == 0: first retryable failure exhausts optional retries;
            // driver continues Main instead of preparing a second background summary.
            let view = store.frontier(run).await?;
            let level = engine.model_level(&view, &[], false).await?;
            assert_eq!(
                level.compaction,
                CompactionLevel::Deferred {
                    reason: ProactiveDeferral::RetryExhausted,
                    origin: maka_agent_facts::context::SummaryOrigin { run, attempt },
                    adopt: false,
                }
            );
            assert!(matches!(
                next(&view, &Live::default(), at(), Some(&level), false),
                Action::Attempt(step) if step == main.step
            ));

            // Hard window (100%+): foreground Summary is still required and prepared.
            let hard_prov = ContentBlob::json(&serde_json::json!({
                "resumeModel": null,
                "compactionRequest": null,
                "codexPreflight": null,
                "routeIdentity": "route-zero-budget",
                "estimatedInputTokens": 1100,
                "breakdown": maka_agent_facts::context::PreparedContextBreakdown::default(),
                "modelContext": {
                    "provider_id": "test-provider",
                    "context_window": 2000,
                    "model_context_window": 2000,
                    "declared_window": 1000
                },
                "previousCheckpointId": null
            }))?;
            let mut hard_main = main.clone();
            hard_main.step = StepId::new();
            hard_main.provenance = hard_prov.reference().clone();
            let hard_blob = ContentBlob::json(&hard_main)?;
            append(
                &store,
                &claim,
                vec![Fact::StepPrepared {
                    step: hard_main.step,
                    request: hard_blob.reference().clone(),
                    adjudications: vec![],
                }],
                vec![hard_prov, hard_blob],
            )
            .await?;
            let view = store.frontier(run).await?;
            let level = engine.model_level(&view, &[], false).await?;
            assert!(matches!(
                next(&view, &Live::default(), at(), Some(&level), false),
                Action::Prepare(Preparation::Summary)
            ));
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        })
        .catch_unwind()
        .await;
        root.shutdown().await?;
        match res {
            Ok(r) => r,
            Err(p) => std::panic::resume_unwind(p),
        }
    }

    #[tokio::test]
    async fn proactive_summary_retryable_failure_respects_deadline_and_exhaustion() -> TestResult<()>
    {
        use crate::ports::Preparation;
        use crate::reconcile::{Action, CompactionLevel, Live, ProactiveDeferral, next};
        use maka_agent_facts::context::ModelFailureProtocol;
        use maka_agent_facts::model::error::{ProviderFailure, ProviderFailureReason};
        use maka_plugin_core::operation::OperationCleanup;

        let (_temp, root, store, claim, _, _) = fixture_with_retries(false, Some(1)).await?;
        let res = AssertUnwindSafe(async {
            let run = claim.run();
            let view = store.frontier(run).await?;
            let initial_main = store
                .request(run, view.current_step.ok_or("missing Main")?)
                .await?;
            let prov_json = serde_json::json!({
                "resumeModel": null,
                "compactionRequest": null,
                "codexPreflight": null,
                "routeIdentity": "route-retry",
                "estimatedInputTokens": 900,
                "breakdown": maka_agent_facts::context::PreparedContextBreakdown::default(),
                "modelContext": {
                    "provider_id": "test-provider",
                    "context_window": 2000,
                    "model_context_window": 2000,
                    "declared_window": 1000
                },
                "previousCheckpointId": null
            });
            let main_prov = ContentBlob::json(&prov_json)?;

            let due_ms: u64 = 1_700_000_060_000;
            let rate_limit = serde_json::to_value(ModelFailureProtocol {
                failure: maka_model::ModelError::Provider(ProviderFailure::new(
                    ProviderFailureReason::RateLimit,
                    "slow down",
                    true,
                    Some(due_ms),
                )),
                transport: None,
            })?;

            let mut main = initial_main.clone();
            main.step = StepId::new();
            main.provenance = main_prov.reference().clone();
            let main_blob = ContentBlob::json(&main)?;

            let mut summary1 = main.clone();
            summary1.step = StepId::new();
            summary1.accounting.purpose = ModelPurpose::Summary;
            let summary1_blob = ContentBlob::json(&summary1)?;
            let attempt1 = ModelAttemptId::new();

            append(
                &store,
                &claim,
                vec![
                    Fact::StepPrepared {
                        step: main.step,
                        request: main_blob.reference().clone(),
                        adjudications: vec![],
                    },
                    Fact::ProactiveSummaryPrepared {
                        step: summary1.step,
                        request: summary1_blob.reference().clone(),
                        attempt: attempt1,
                    },
                    Fact::ModelAttemptAdmitted {
                        attempt: attempt1,
                        upstream: serde_json::Value::Null,
                    },
                    Fact::ModelClosed {
                        attempt: attempt1,
                        outcome: Outcome::Error,
                        diagnostic: Some("429".into()),
                        usage: Default::default(),
                        protocol: rate_limit.clone(),
                    },
                    Fact::ModelCleanupObserved {
                        attempt: attempt1,
                        cleanup: OperationCleanup::Confirmed,
                    },
                ],
                vec![main_prov, main_blob, summary1_blob],
            )
            .await?;

            let engine = Engine::new(store.clone());
            let view = store.frontier(run).await?;
            let level = engine.model_level(&view, &[], false).await?;
            assert_eq!(
                level.compaction,
                CompactionLevel::Deferred {
                    reason: ProactiveDeferral::RetryBackoff {
                        not_before: UnixMillis(due_ms as i64),
                    },
                    origin: maka_agent_facts::context::SummaryOrigin {
                        run,
                        attempt: attempt1,
                    },
                    adopt: false,
                }
            );
            // Before deadline: proceed with Main instead of re-preparing summary.
            assert!(matches!(
                next(
                    &view,
                    &Live::default(),
                    UnixMillis(due_ms as i64 - 1),
                    Some(&level),
                    false
                ),
                Action::Attempt(step) if step == main.step
            ));
            // At/after deadline: 1 retry is still allowed, so prepare proactive summary.
            assert!(matches!(
                next(
                    &view,
                    &Live::default(),
                    UnixMillis(due_ms as i64),
                    Some(&level),
                    false
                ),
                Action::PrepareProactiveSummary
            ));

            // After the one retry also fails with 429, soft window stops retrying.
            let mut summary2 = main.clone();
            summary2.step = StepId::new();
            summary2.compaction_recovery = None;
            summary2.accounting.purpose = ModelPurpose::Summary;
            let summary2_blob = ContentBlob::json(&summary2)?;
            let attempt2 = ModelAttemptId::new();
            append(
                &store,
                &claim,
                vec![
                    Fact::ProactiveSummaryPrepared {
                        step: summary2.step,
                        request: summary2_blob.reference().clone(),
                        attempt: attempt2,
                    },
                    Fact::ModelAttemptAdmitted {
                        attempt: attempt2,
                        upstream: serde_json::Value::Null,
                    },
                    Fact::ModelClosed {
                        attempt: attempt2,
                        outcome: Outcome::Error,
                        diagnostic: Some("429".into()),
                        usage: Default::default(),
                        protocol: rate_limit.clone(),
                    },
                    Fact::ModelCleanupObserved {
                        attempt: attempt2,
                        cleanup: OperationCleanup::Confirmed,
                    },
                ],
                vec![summary2_blob],
            )
            .await?;
            let view = store.frontier(run).await?;
            let level = engine.model_level(&view, &[], false).await?;
            assert_eq!(
                level.compaction,
                CompactionLevel::Deferred {
                    reason: ProactiveDeferral::RetryExhausted,
                    origin: maka_agent_facts::context::SummaryOrigin {
                        run,
                        attempt: attempt2,
                    },
                    adopt: false,
                }
            );
            assert!(matches!(
                next(
                    &view,
                    &Live::default(),
                    UnixMillis(due_ms as i64 + 60_000),
                    Some(&level),
                    false
                ),
                Action::Attempt(step) if step == main.step
            ));
            // Hard window still triggers foreground Summary.
            let hard_level = crate::reconcile::ModelLevel {
                compaction: CompactionLevel::Deferred {
                    reason: ProactiveDeferral::RetryExhausted,
                    origin: maka_agent_facts::context::SummaryOrigin {
                        run,
                        attempt: attempt2,
                    },
                    adopt: true,
                },
                ..level
            };
            assert!(matches!(
                next(
                    &view,
                    &Live::default(),
                    UnixMillis(due_ms as i64 + 60_000),
                    Some(&hard_level),
                    false
                ),
                Action::Prepare(Preparation::Summary)
            ));

            // A failed foreground Summary (not proactive) must not be counted in proactive failure stats.
            let mut fg_summary = main.clone();
            fg_summary.step = StepId::new();
            fg_summary.accounting.purpose = ModelPurpose::Summary;
            let fg_blob = ContentBlob::json(&fg_summary)?;
            let fg_attempt = ModelAttemptId::new();
            append(
                &store,
                &claim,
                vec![
                    Fact::StepPrepared {
                        step: fg_summary.step,
                        request: fg_blob.reference().clone(),
                        adjudications: vec![],
                    },
                    Fact::ModelAttemptPrepared {
                        attempt: fg_attempt,
                        step: fg_summary.step,
                    },
                    Fact::ModelAttemptAdmitted {
                        attempt: fg_attempt,
                        upstream: serde_json::Value::Null,
                    },
                    Fact::ModelClosed {
                        attempt: fg_attempt,
                        outcome: Outcome::Error,
                        diagnostic: Some("foreground 429".into()),
                        usage: Default::default(),
                        protocol: rate_limit,
                    },
                    Fact::ModelCleanupObserved {
                        attempt: fg_attempt,
                        cleanup: OperationCleanup::Confirmed,
                    },
                ],
                vec![fg_blob],
            )
            .await?;
            let proactive_count = store
                .count_matching_failed_proactive_summaries(run, main.step, Default::default(), 10)
                .await?;
            assert_eq!(
                proactive_count, 2,
                "foreground summary failure must not be counted as proactive"
            );

            // Explicit rebuild deletes and reinserts agent_attempts in UUID order;
            // ordering via agent_session_history.sequence DESC must yield identical counts.
            store.rebuild(run).await?;
            let after_rebuild_count = store
                .count_matching_failed_proactive_summaries(run, main.step, Default::default(), 10)
                .await?;
            assert_eq!(
                after_rebuild_count, 2,
                "rebuild must preserve exact proactive failure count"
            );
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>((run, main.step))
        })
        .catch_unwind()
        .await;
        drop((store, claim));
        root.close().await?;
        let (run, main_step) = match res {
            Ok(r) => r?,
            Err(p) => std::panic::resume_unwind(p),
        };
        // Reopening the database cold must preserve the exact count without Attempt.proactive.
        let (reopened_root, reopened_store) =
            fixture_root(_temp.path(), RootOwner::open_existing).await?;
        let cold_count = reopened_store
            .count_matching_failed_proactive_summaries(run, main_step, Default::default(), 10)
            .await?;
        reopened_root.shutdown().await?;
        assert_eq!(cold_count, 2);
        Ok(())
    }

    #[tokio::test]
    async fn proactive_summary_415_encoding_rejected_reevaluates_when_compression_disabled()
    -> TestResult<()> {
        use crate::reconcile::{Action, CompactionLevel, Live, ProactiveDeferral, next};
        use maka_agent_facts::context::ModelFailureProtocol;
        use maka_agent_facts::model::error::{ProviderFailure, ProviderFailureReason};
        use maka_plugin_core::operation::OperationCleanup;

        let (_temp, root, store, claim, _, _) = fixture_with_retries(false, Some(1)).await?;
        let res = AssertUnwindSafe(async {
            let run = claim.run();
            let view = store.frontier(run).await?;
            let base_main = store
                .request(run, view.current_step.ok_or("missing Main")?)
                .await?;

            // Main + proactive summary both use zstd compression on the same route_identity.
            let zstd_prov = ContentBlob::json(&serde_json::json!({
                "resumeModel": null,
                "compactionRequest": null,
                "codexPreflight": null,
                "routeIdentity": "route-same-across-compression",
                "requestCompression": "zstd",
                "estimatedInputTokens": 900,
                "breakdown": maka_agent_facts::context::PreparedContextBreakdown::default(),
                "modelContext": {
                    "provider_id": "test-provider",
                    "context_window": 2000,
                    "model_context_window": 2000,
                    "declared_window": 1000
                },
                "previousCheckpointId": null
            }))?;
            let mut main_zstd = base_main.clone();
            main_zstd.step = StepId::new();
            main_zstd.provenance = zstd_prov.reference().clone();
            let main_zstd_blob = ContentBlob::json(&main_zstd)?;

            let mut summary_zstd = main_zstd.clone();
            summary_zstd.step = StepId::new();
            summary_zstd.accounting.purpose = ModelPurpose::Summary;
            let summary_zstd_blob = ContentBlob::json(&summary_zstd)?;
            let summary_attempt = ModelAttemptId::new();
            let rejected_415 = serde_json::to_value(ModelFailureProtocol {
                failure: maka_model::ModelError::RequestEncodingRejected {
                    encoding: "zstd".into(),
                    status: 415,
                    message: Some("disable request compression for this connection".into()),
                },
                transport: None,
            })?;

            append(
                &store,
                &claim,
                vec![
                    Fact::StepPrepared {
                        step: main_zstd.step,
                        request: main_zstd_blob.reference().clone(),
                        adjudications: vec![],
                    },
                    Fact::ProactiveSummaryPrepared {
                        step: summary_zstd.step,
                        request: summary_zstd_blob.reference().clone(),
                        attempt: summary_attempt,
                    },
                    Fact::ModelAttemptAdmitted {
                        attempt: summary_attempt,
                        upstream: serde_json::Value::Null,
                    },
                    Fact::ModelClosed {
                        attempt: summary_attempt,
                        outcome: Outcome::Error,
                        diagnostic: Some("415 unsupported zstd".into()),
                        usage: Default::default(),
                        protocol: rejected_415,
                    },
                    Fact::ModelCleanupObserved {
                        attempt: summary_attempt,
                        cleanup: OperationCleanup::Confirmed,
                    },
                ],
                vec![zstd_prov, main_zstd_blob, summary_zstd_blob],
            )
            .await?;

            // While zstd is still active, soft window defers repeated 415 proactive summaries.
            let engine = Engine::new(store.clone());
            let view = store.frontier(run).await?;
            let level = engine.model_level(&view, &[], false).await?;
            assert_eq!(
                level.compaction,
                CompactionLevel::Deferred {
                    reason: ProactiveDeferral::DeterministicFailure,
                    origin: maka_agent_facts::context::SummaryOrigin {
                        run,
                        attempt: summary_attempt,
                    },
                    adopt: false,
                }
            );
            assert!(matches!(
                next(&view, &Live::default(), at(), Some(&level), false),
                Action::Attempt(step) if step == main_zstd.step
            ));

            // Same Run, same routeIdentity, same checkpoint, but zstd compression is now disabled:
            // the old 415 must NOT suppress a fresh proactive summary without zstd.
            let plain_prov = ContentBlob::json(&serde_json::json!({
                "resumeModel": null,
                "compactionRequest": null,
                "codexPreflight": null,
                "routeIdentity": "route-same-across-compression",
                "requestCompression": "none",
                "estimatedInputTokens": 920,
                "breakdown": maka_agent_facts::context::PreparedContextBreakdown::default(),
                "modelContext": {
                    "provider_id": "test-provider",
                    "context_window": 2000,
                    "model_context_window": 2000,
                    "declared_window": 1000
                },
                "previousCheckpointId": null
            }))?;
            let mut main_plain = base_main.clone();
            main_plain.step = StepId::new();
            main_plain.provenance = plain_prov.reference().clone();
            let main_plain_blob = ContentBlob::json(&main_plain)?;
            append(
                &store,
                &claim,
                vec![Fact::StepPrepared {
                    step: main_plain.step,
                    request: main_plain_blob.reference().clone(),
                    adjudications: vec![],
                }],
                vec![plain_prov, main_plain_blob],
            )
            .await?;

            let view = store.frontier(run).await?;
            let level = engine.model_level(&view, &[], false).await?;
            assert_eq!(
                level.compaction,
                CompactionLevel::Fresh {
                    prepare: true,
                    adopt: false,
                }
            );
            assert!(matches!(
                next(&view, &Live::default(), at(), Some(&level), false),
                Action::PrepareProactiveSummary
            ));

            // 415 -> disable compression -> 429 with retries == 1:
            // the invalidated 415 must NOT consume the retry budget for the first 429.
            let due_ms: u64 = 1_700_000_090_000;
            let rate_limit = serde_json::to_value(ModelFailureProtocol {
                failure: maka_model::ModelError::Provider(ProviderFailure::new(
                    ProviderFailureReason::RateLimit,
                    "slow down",
                    true,
                    Some(due_ms),
                )),
                transport: None,
            })?;
            let mut summary_429_1 = main_plain.clone();
            summary_429_1.step = StepId::new();
            summary_429_1.accounting.purpose = ModelPurpose::Summary;
            let summary_429_1_blob = ContentBlob::json(&summary_429_1)?;
            let attempt_429_1 = ModelAttemptId::new();
            append(
                &store,
                &claim,
                vec![
                    Fact::ProactiveSummaryPrepared {
                        step: summary_429_1.step,
                        request: summary_429_1_blob.reference().clone(),
                        attempt: attempt_429_1,
                    },
                    Fact::ModelAttemptAdmitted {
                        attempt: attempt_429_1,
                        upstream: serde_json::Value::Null,
                    },
                    Fact::ModelClosed {
                        attempt: attempt_429_1,
                        outcome: Outcome::Error,
                        diagnostic: Some("429 #1".into()),
                        usage: Default::default(),
                        protocol: rate_limit.clone(),
                    },
                    Fact::ModelCleanupObserved {
                        attempt: attempt_429_1,
                        cleanup: OperationCleanup::Confirmed,
                    },
                ],
                vec![summary_429_1_blob],
            )
            .await?;

            // After explicit rebuild as well, only the 1 applicable 429 counts (<= retries=1).
            store.rebuild(run).await?;
            let view = store.frontier(run).await?;
            let level = engine.model_level(&view, &[], false).await?;
            assert_eq!(
                level.compaction,
                CompactionLevel::Deferred {
                    reason: ProactiveDeferral::RetryBackoff {
                        not_before: UnixMillis(due_ms as i64),
                    },
                    origin: maka_agent_facts::context::SummaryOrigin {
                        run,
                        attempt: attempt_429_1,
                    },
                    adopt: false,
                },
                "invalidated 415 must not consume 429 retry budget"
            );
            assert!(matches!(
                next(
                    &view,
                    &Live::default(),
                    UnixMillis(due_ms as i64),
                    Some(&level),
                    false
                ),
                Action::PrepareProactiveSummary
            ));

            // Second 429 exhausts retries == 1, before and after rebuild.
            let mut summary_429_2 = main_plain.clone();
            summary_429_2.step = StepId::new();
            summary_429_2.accounting.purpose = ModelPurpose::Summary;
            let summary_429_2_blob = ContentBlob::json(&summary_429_2)?;
            let attempt_429_2 = ModelAttemptId::new();
            append(
                &store,
                &claim,
                vec![
                    Fact::ProactiveSummaryPrepared {
                        step: summary_429_2.step,
                        request: summary_429_2_blob.reference().clone(),
                        attempt: attempt_429_2,
                    },
                    Fact::ModelAttemptAdmitted {
                        attempt: attempt_429_2,
                        upstream: serde_json::Value::Null,
                    },
                    Fact::ModelClosed {
                        attempt: attempt_429_2,
                        outcome: Outcome::Error,
                        diagnostic: Some("429 #2".into()),
                        usage: Default::default(),
                        protocol: rate_limit,
                    },
                    Fact::ModelCleanupObserved {
                        attempt: attempt_429_2,
                        cleanup: OperationCleanup::Confirmed,
                    },
                ],
                vec![summary_429_2_blob],
            )
            .await?;
            store.rebuild(run).await?;
            let view = store.frontier(run).await?;
            let level = engine.model_level(&view, &[], false).await?;
            assert_eq!(
                level.compaction,
                CompactionLevel::Deferred {
                    reason: ProactiveDeferral::RetryExhausted,
                    origin: maka_agent_facts::context::SummaryOrigin {
                        run,
                        attempt: attempt_429_2,
                    },
                    adopt: false,
                }
            );

            // Legacy/old provenance without requestCompression must be treated as unknown
            // (never falsely suppressed by an old 415).
            let unknown_prov = ContentBlob::json(&serde_json::json!({
                "resumeModel": null,
                "compactionRequest": null,
                "codexPreflight": null,
                "routeIdentity": "route-same-across-compression",
                "estimatedInputTokens": 930,
                "breakdown": maka_agent_facts::context::PreparedContextBreakdown::default(),
                "modelContext": {
                    "provider_id": "test-provider",
                    "context_window": 2000,
                    "model_context_window": 2000,
                    "declared_window": 1000
                },
                "previousCheckpointId": null
            }))?;
            let mut main_unknown = base_main.clone();
            main_unknown.step = StepId::new();
            main_unknown.provenance = unknown_prov.reference().clone();
            let main_unknown_blob = ContentBlob::json(&main_unknown)?;
            let mut summary_415_again = main_unknown.clone();
            summary_415_again.step = StepId::new();
            summary_415_again.accounting.purpose = ModelPurpose::Summary;
            let summary_415_again_blob = ContentBlob::json(&summary_415_again)?;
            let attempt_415_again = ModelAttemptId::new();
            let rejected_415_again = serde_json::to_value(ModelFailureProtocol {
                failure: maka_model::ModelError::RequestEncodingRejected {
                    encoding: "zstd".into(),
                    status: 415,
                    message: Some("disable request compression".into()),
                },
                transport: None,
            })?;
            append(
                &store,
                &claim,
                vec![
                    Fact::StepPrepared {
                        step: main_unknown.step,
                        request: main_unknown_blob.reference().clone(),
                        adjudications: vec![],
                    },
                    Fact::ProactiveSummaryPrepared {
                        step: summary_415_again.step,
                        request: summary_415_again_blob.reference().clone(),
                        attempt: attempt_415_again,
                    },
                    Fact::ModelAttemptAdmitted {
                        attempt: attempt_415_again,
                        upstream: serde_json::Value::Null,
                    },
                    Fact::ModelClosed {
                        attempt: attempt_415_again,
                        outcome: Outcome::Error,
                        diagnostic: Some("415".into()),
                        usage: Default::default(),
                        protocol: rejected_415_again,
                    },
                    Fact::ModelCleanupObserved {
                        attempt: attempt_415_again,
                        cleanup: OperationCleanup::Confirmed,
                    },
                ],
                vec![unknown_prov, main_unknown_blob, summary_415_again_blob],
            )
            .await?;
            let view = store.frontier(run).await?;
            let level = engine.model_level(&view, &[], false).await?;
            assert_eq!(
                level.compaction,
                CompactionLevel::Fresh {
                    prepare: true,
                    adopt: false,
                },
                "missing requestCompression in provenance must be treated as unknown, not matched"
            );
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        })
        .catch_unwind()
        .await;
        root.shutdown().await?;
        match res {
            Ok(r) => r,
            Err(p) => std::panic::resume_unwind(p),
        }
    }
}
