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
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct PublicationCustody {
    pending: Mutex<Vec<Arc<PendingPublication>>>,
    reconciling: tokio::sync::Mutex<()>,
}
type Custody = Arc<PublicationCustody>;

fn lock_custody(custody: &Custody) -> std::sync::MutexGuard<'_, Vec<Arc<PendingPublication>>> {
    custody
        .pending
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn retain_uncertain(custody: &Custody, publication: Arc<PendingPublication>, error: &RunError) {
    if matches!(error, RunError::PublicationUncertain { .. }) {
        lock_custody(custody).push(publication);
    }
}

async fn reconcile_custody(store: &Store, custody: &Custody) -> Result<(), RunError> {
    let _reconciling = custody.reconciling.lock().await;
    let pending = lock_custody(custody).clone();
    let mut failure = None;
    for publication in pending {
        match settle_uncertain(store, &publication).await {
            Ok(_) => {
                lock_custody(custody).retain(|retained| !Arc::ptr_eq(retained, &publication));
            }
            Err(error) => {
                failure.get_or_insert(error);
            }
        }
    }
    match failure {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

fn has_custody(custody: &Custody) -> bool {
    !lock_custody(custody).is_empty()
}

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
                resubmission: Arc::default(),
            }),
        })
    }
    pub fn fact_id(&self) -> FactId {
        self.publication.changes[0].id
    }

    pub(super) async fn reconcile_claimed(&self) -> Result<FactId, RunError> {
        match settle_reconcile(&self.store, &self.publication).await? {
            PublicationResolution::Committed(_) => Ok(self.fact_id()),
            PublicationResolution::NotCommitted => Err(RunError::Internal(
                "original model cleanup publication fenced".into(),
            )),
        }
    }

    pub async fn record(&self) -> Result<FactId, RunError> {
        match settle_reconcile(&self.store, &self.publication).await? {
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
    custody: Custody,
}

impl ModelWitness {
    pub(super) fn new(store: Store, claim: DriverClaim, attempt: ModelAttemptId) -> Self {
        Self {
            store,
            claim,
            attempt,
            custody: Custody::default(),
        }
    }

    /// Bind the source's already-admitted writer, preserving actual Root affinity.
    pub fn with_data_writer(&self, actual: DataWriter) -> Result<Self, StoreError> {
        Ok(Self {
            store: self.store.with_data_writer(actual)?,
            claim: self.claim.clone(),
            attempt: self.attempt,
            custody: self.custody.clone(),
        })
    }

    pub fn has_unsettled(&self) -> bool {
        has_custody(&self.custody)
    }

    pub async fn reconcile_unsettled(&self) -> Result<(), RunError> {
        reconcile_custody(&self.store, &self.custody).await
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
                resubmission: Arc::default(),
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
                resubmission: Arc::default(),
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
        let publication = Arc::new(PendingPublication {
            run: self.claim.run(),
            claim: Some(self.claim.clone()),
            head,
            changes: vec![change],
            contents: evidence.contents,
            steering: None,
            resubmission: Arc::default(),
        });
        match settle(&self.store, &publication).await {
            Ok(PublicationResolution::Committed(_)) => Ok(Some(id)),
            Ok(PublicationResolution::NotCommitted) => Ok(None),
            Err(error) => {
                retain_uncertain(&self.custody, publication, &error);
                Err(error)
            }
        }
    }

    async fn observe(
        &self,
        changes: Vec<Change>,
        contents: Vec<ContentBlob>,
    ) -> Result<FactId, RunError> {
        let id = changes[0].id;
        let publication = Arc::new(PendingPublication {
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
            resubmission: Arc::default(),
        });
        match settle(&self.store, &publication).await {
            Ok(PublicationResolution::Committed(_)) => Ok(id),
            Ok(PublicationResolution::NotCommitted) => Err(RunError::Internal(
                "model source observation unexpectedly fenced".into(),
            )),
            Err(error) => {
                retain_uncertain(&self.custody, publication, &error);
                Err(error)
            }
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
    custody: Custody,
}

impl ExternalWitness {
    pub(super) fn new(store: Store, run: RunId, task: ExternalTaskId) -> Self {
        Self {
            store,
            run,
            task,
            custody: Custody::default(),
        }
    }

    pub fn with_data_writer(&self, actual: DataWriter) -> Result<Self, StoreError> {
        Ok(Self {
            store: self.store.with_data_writer(actual)?,
            run: self.run,
            task: self.task,
            custody: self.custody.clone(),
        })
    }

    pub fn has_unsettled(&self) -> bool {
        has_custody(&self.custody)
    }

    pub async fn reconcile_unsettled(&self) -> Result<(), RunError> {
        reconcile_custody(&self.store, &self.custody).await
    }

    pub async fn record(
        &self,
        index: u64,
        observation: ExternalObservation,
        at: UnixMillis,
    ) -> Result<FactId, RunError> {
        let publication = Arc::new(self.prepare(index, observation, at));
        match settle(&self.store, &publication).await {
            Ok(PublicationResolution::Committed(_)) => Ok(publication.changes[0].id),
            Ok(PublicationResolution::NotCommitted) => Err(RunError::Internal(
                "external source observation unexpectedly fenced".into(),
            )),
            Err(error) => {
                retain_uncertain(&self.custody, publication, &error);
                Err(error)
            }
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
            resubmission: Arc::default(),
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
        match settle_reconcile(&self.store, &self.publication).await? {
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
    custody: Custody,
}
impl PublicationWitness {
    pub(super) fn new(store: Store, run: RunId, key: ExternalPublicationKey) -> Self {
        Self {
            store,
            run,
            key,
            custody: Custody::default(),
        }
    }
    pub fn with_data_writer(&self, actual: DataWriter) -> Result<Self, StoreError> {
        Ok(Self {
            store: self.store.with_data_writer(actual)?,
            run: self.run,
            key: self.key,
            custody: self.custody.clone(),
        })
    }
    pub fn has_unsettled(&self) -> bool {
        has_custody(&self.custody)
    }
    pub async fn reconcile_unsettled(&self) -> Result<(), RunError> {
        reconcile_custody(&self.store, &self.custody).await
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
        let publication = Arc::new(PendingPublication {
            run: self.run,
            claim: None,
            head: Head {
                revision: 0,
                control_version: 0,
            },
            changes,
            contents: vec![],
            steering: None,
            resubmission: Arc::default(),
        });
        match settle(&self.store, &publication).await {
            Ok(PublicationResolution::Committed(_)) => Ok(id),
            Ok(PublicationResolution::NotCommitted) => unreachable!(
                "original publication evidence is late, never a discarded policy decision"
            ),
            Err(error) => {
                retain_uncertain(&self.custody, publication, &error);
                Err(error)
            }
        }
    }
}

fn unknown_commit(source: &StoreError) -> bool {
    matches!(
        source.underlying(),
        StoreError::CommitUnknown(_) | StoreError::OperationUnknown
    )
}

async fn final_receipt(
    store: &Store,
    publication: &PendingPublication,
    source: StoreError,
) -> Result<PublicationResolution, RunError> {
    match publication.receipt(store).await {
        Ok(Some(resolution)) => Ok(resolution),
        Ok(None) => Err(RunError::PublicationUncertain {
            publication: Box::new(publication.clone()),
            source,
        }),
        Err(error) => Err(RunError::PublicationUncertain {
            publication: Box::new(publication.clone()),
            source: error,
        }),
    }
}

async fn settle(
    store: &Store,
    publication: &PendingPublication,
) -> Result<PublicationResolution, RunError> {
    match publication.submit(store).await {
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
            // from an InvalidTransition diagnostic. Reconciliation is this
            // settlement's single bounded resubmission.
            match publication.reconcile(store).await {
                Ok(resolution) => Ok(resolution),
                Err(source) if unknown_commit(&source) => {
                    final_receipt(store, publication, source).await
                }
                Err(error) => Err(error.into()),
            }
        }
        Err(source) if unknown_commit(&source) => {
            settle_result(store, publication, Err(source)).await
        }
        Err(error) => Err(error.into()),
    }
}

pub(super) async fn settle_reconcile(
    store: &Store,
    publication: &PendingPublication,
) -> Result<PublicationResolution, RunError> {
    match publication.reconcile(store).await {
        Ok(resolution) => Ok(resolution),
        Err(error) if unknown_commit(&error) => final_receipt(store, publication, error).await,
        Err(error) => Err(error.into()),
    }
}

pub(super) async fn settle_result(
    store: &Store,
    publication: &PendingPublication,
    result: Result<PublicationResolution, StoreError>,
) -> Result<PublicationResolution, RunError> {
    match result {
        Ok(resolution) => Ok(resolution),
        Err(error) if unknown_commit(&error) => settle_uncertain(store, publication).await,
        Err(error) => Err(error.into()),
    }
}

pub(super) async fn settle_uncertain(
    store: &Store,
    publication: &PendingPublication,
) -> Result<PublicationResolution, RunError> {
    match publication.receipt(store).await {
        Ok(Some(resolution)) => return Ok(resolution),
        Ok(None) => {}
        Err(error) => {
            return Err(RunError::PublicationUncertain {
                publication: Box::new(publication.clone()),
                source: error,
            });
        }
    }
    match publication.reconcile(store).await {
        Ok(resolution) => Ok(resolution),
        Err(error) if unknown_commit(&error) => final_receipt(store, publication, error).await,
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PendingPublication, PublicationResolution};
    use maka_agent_facts::{
        durable::{
            AuthorityStage, BlockerId, BlockerKind, Fact, RunId, RunOrigin, RunOwner, RunSpec,
            SCHEMA_VERSION, Trigger,
        },
        input::RunInput,
    };
    use maka_agent_state::{Admission, Change, ContentBlob, DriverDomain, Head, Store};
    use maka_event_log::{
        ROOT_MIGRATIONS, RootStore, StoreError,
        root::{ROOT_DATABASE, RootNamespaces, RootOwner},
    };
    use serde_json::json;
    use std::time::Duration;
    use uuid::Uuid;

    type TestResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

    fn at() -> UnixMillis {
        UnixMillis(2_000)
    }

    async fn fixture() -> TestResult<(tempfile::TempDir, RootStore, Store, RunId)> {
        let temp = tempfile::tempdir()?;
        let owner = Arc::new(RootOwner::create(
            &temp.path().join("root"),
            &RootNamespaces {
                ownership: temp.path().join("owners"),
                control: temp.path().join("control"),
            },
        )?);
        let mut migrations = ROOT_MIGRATIONS.to_vec();
        migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
        let root = RootStore::open(owner, &migrations).await?;
        let data = root.data_writer()?;
        let store = Store::new(data.clone(), DriverDomain::new(data)?)?;
        root.create_session(
            "s_settle",
            "fp-settle",
            &json!({"title": "settle", "labels": [], "pinned": false}),
            1_000,
        )
        .await?;
        let owner: RunOwner = serde_json::from_value(
            json!({"deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]}),
        )?;
        let empty = ContentBlob::json(&json!({}))?;
        let input = ContentBlob::json(&RunInput::Message {
            content: "settlement fixture".to_owned().into(),
            request_fingerprint: None,
            source_messages: vec![],
        })?;
        let spec: RunSpec = serde_json::from_value(json!({
            "schemaVersion": SCHEMA_VERSION,
            "sessionId": "s_settle",
            "owner": owner,
            "turnId": Uuid::new_v4().to_string(),
            "origin": RunOrigin::Local,
            "trigger": Trigger::Message { message_id: format!("m-{}", Uuid::new_v4()) },
            "workspace": "/tmp",
            "permissionBasis": {
                "boundaryRevision": 1,
                "binding": { "id": Uuid::new_v4(), "permissionEpoch": 1 }
            },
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
            "memoryAdmission": "disabled",
            "automaticMemoryEpoch": null,
            "systemPrompt": empty.reference(),
            "toolSelection": empty.reference(),
            "input": input.reference(),
            "budget": { "retries": 0 }
        }))?;
        let run = RunId::new();
        store
            .admit(Admission::with_identity(
                run,
                spec,
                UnixMillis(1_000),
                vec![input, empty],
            ))
            .await?;
        Ok((temp, root, store, run))
    }

    fn budget_publication(run: RunId, tokens: u64) -> PendingPublication {
        PendingPublication {
            run,
            claim: None,
            head: Head {
                revision: 0,
                control_version: 0,
            },
            changes: vec![Change::new(Fact::BudgetCharged { tokens }, at())],
            contents: vec![],
            steering: None,
            resubmission: Arc::default(),
        }
    }

    // The INSERT succeeds, but its deferred FK violation makes every SQLite
    // COMMIT fail while reads stay healthy: a sustained CommitUnknown store.
    fn inject_commit_failure(root: &std::path::Path) -> TestResult<rusqlite::Connection> {
        let db = rusqlite::Connection::open(root.join("root").join(ROOT_DATABASE))?;
        db.execute_batch(
            "CREATE TABLE settle_fault_parent(id INTEGER PRIMARY KEY);
             CREATE TABLE settle_fault_child(
                 id INTEGER REFERENCES settle_fault_parent(id) DEFERRABLE INITIALLY DEFERRED
             );
             CREATE TRIGGER settle_fail_commit AFTER INSERT ON agent_facts BEGIN
                 INSERT INTO settle_fault_child VALUES(1);
             END;",
        )?;
        Ok(db)
    }

    #[tokio::test]
    async fn absent_uncertain_receipt_resubmits_exactly_once() -> TestResult<()> {
        let (_temp, root, store, run) = fixture().await?;
        let publication = budget_publication(run, 9);
        let ids: Vec<_> = publication.fact_ids().collect();
        let committed = settle_result(
            &store,
            &publication,
            Err(StoreError::CommitUnknown(
                rusqlite::Error::QueryReturnedNoRows,
            )),
        )
        .await?;
        let PublicationResolution::Committed(commit) = committed else {
            return Err("absence proof must resubmit the exact batch".into());
        };
        assert_eq!(commit.facts.len(), 1);
        assert_eq!(commit.facts[0].id, ids[0]);
        assert_eq!(commit.facts[0].fact, Fact::BudgetCharged { tokens: 9 });

        let again = settle_result(
            &store,
            &publication,
            Err(StoreError::CommitUnknown(
                rusqlite::Error::QueryReturnedNoRows,
            )),
        )
        .await?;
        assert!(matches!(again, PublicationResolution::Committed(_)));
        let history = store.history(run, 0, 32).await?;
        assert_eq!(
            history
                .iter()
                .filter(|recorded| recorded.fact == Fact::BudgetCharged { tokens: 9 })
                .count(),
            1
        );
        root.shutdown().await?;
        Ok(())
    }

    #[tokio::test]
    async fn deterministic_settlement_error_is_not_uncertain() -> TestResult<()> {
        let (_temp, root, store, run) = fixture().await?;
        let publication = budget_publication(run, 11);
        let error = settle_result(&store, &publication, Err(StoreError::EventConflict))
            .await
            .expect_err("an unresolved publication cannot report a resolution");
        assert!(
            matches!(error, RunError::Store(StoreError::EventConflict)),
            "deterministic errors must remain distinguishable from uncertain commits"
        );
        root.shutdown().await?;
        Ok(())
    }

    #[tokio::test]
    async fn sustained_commit_unknown_returns_exact_receipt_instead_of_retrying() -> TestResult<()>
    {
        let (temp, root, store, run) = fixture().await?;
        let db = inject_commit_failure(temp.path())?;
        let publication = budget_publication(run, 7);
        let ids: Vec<_> = publication.fact_ids().collect();
        let error = tokio::time::timeout(
            Duration::from_secs(5),
            settle_result(
                &store,
                &publication,
                Err(StoreError::CommitUnknown(
                    rusqlite::Error::QueryReturnedNoRows,
                )),
            ),
        )
        .await
        .map_err(|_| "uncertain settlement must be bounded")?
        .expect_err("sustained CommitUnknown cannot report a resolution");
        let RunError::PublicationUncertain { publication, .. } = error else {
            return Err(format!("expected PublicationUncertain, got {error:?}").into());
        };
        assert_eq!(publication.fact_ids().collect::<Vec<_>>(), ids);
        assert!(
            store
                .publication(run, ids.clone(), None)
                .await?
                .facts
                .is_empty(),
            "failing COMMIT must leave the receipt absent"
        );

        db.execute_batch("DROP TRIGGER settle_fail_commit")?;
        let settled = publication.reconcile(&store).await?;
        let PublicationResolution::Committed(commit) = settled else {
            return Err("retained receipt must commit once the store recovers".into());
        };
        assert_eq!(commit.facts.len(), 1);
        assert_eq!(commit.facts[0].id, ids[0]);
        assert_eq!(commit.facts[0].fact, Fact::BudgetCharged { tokens: 7 });
        root.shutdown().await?;
        Ok(())
    }

    #[tokio::test]
    async fn exhausted_resubmission_only_reads_the_receipt() -> TestResult<()> {
        let (temp, root, store, run) = fixture().await?;
        let db = inject_commit_failure(temp.path())?;
        let publication = budget_publication(run, 8);
        let ids: Vec<_> = publication.fact_ids().collect();
        let error = tokio::time::timeout(Duration::from_secs(5), settle(&store, &publication))
            .await
            .map_err(|_| "uncertain settlement must be bounded")?
            .expect_err("sustained CommitUnknown cannot report a resolution");
        assert!(matches!(error, RunError::PublicationUncertain { .. }));

        db.execute_batch("DROP TRIGGER settle_fail_commit")?;
        let error = tokio::time::timeout(
            Duration::from_secs(5),
            settle_uncertain(&store, &publication),
        )
        .await
        .map_err(|_| "exhausted settlement must be bounded")?
        .expect_err("an exhausted publication must not resubmit");
        assert!(matches!(error, RunError::PublicationUncertain { .. }));
        assert!(
            store.publication(run, ids, None).await?.facts.is_empty(),
            "exhausted settlement must not write the batch again"
        );
        root.shutdown().await?;
        Ok(())
    }

    fn claimed_publication(
        run: RunId,
        claim: DriverClaim,
        head: Head,
        fact: Fact,
    ) -> PendingPublication {
        PendingPublication {
            run,
            claim: Some(claim),
            head,
            changes: vec![Change::new(fact, at())],
            contents: vec![],
            steering: None,
            resubmission: Arc::default(),
        }
    }

    async fn exhaust(store: &Store, publication: &PendingPublication) -> TestResult<()> {
        let caused = settle_result(
            store,
            publication,
            Err(StoreError::CommitUnknown(
                rusqlite::Error::QueryReturnedNoRows,
            )),
        )
        .await;
        assert!(matches!(caused, Err(RunError::PublicationUncertain { .. })));
        let resubmitted = settle_uncertain(store, publication).await;
        assert!(matches!(
            resubmitted,
            Err(RunError::PublicationUncertain { .. })
        ));
        Ok(())
    }

    #[tokio::test]
    async fn exhausted_fenced_publication_resolves_not_committed() -> TestResult<()> {
        let (temp, root, store, run) = fixture().await?;
        let head = Head::from(&store.frontier(run).await?);
        let claim = store.claim(run).await?;
        let publication = claimed_publication(
            run,
            claim,
            head,
            Fact::Blocked {
                blocker: BlockerId::new(),
                reason: BlockerKind::CurrentAuthorityUnavailable {
                    stage: AuthorityStage::BackendScope,
                    diagnostic: "fenced publication".into(),
                },
            },
        );
        let ids: Vec<_> = publication.fact_ids().collect();
        let db = inject_commit_failure(temp.path())?;
        exhaust(&store, &publication).await?;
        db.execute_batch("DROP TRIGGER settle_fail_commit")?;
        let _replacement = store.claim(run).await?;
        let resolution = tokio::time::timeout(
            Duration::from_secs(5),
            settle_reconcile(&store, &publication),
        )
        .await
        .map_err(|_| "fenced settlement must be bounded")??;
        assert!(matches!(resolution, PublicationResolution::NotCommitted));
        assert!(
            store.publication(run, ids, None).await?.facts.is_empty(),
            "a fenced exhausted publication must not resubmit or observe"
        );
        root.shutdown().await?;
        Ok(())
    }

    #[tokio::test]
    async fn exhausted_fenced_late_publication_keeps_its_cause() -> TestResult<()> {
        let (temp, root, store, run) = fixture().await?;
        let head = Head::from(&store.frontier(run).await?);
        let claim = store.claim(run).await?;
        let publication = claimed_publication(run, claim, head, Fact::BudgetCharged { tokens: 13 });
        let ids: Vec<_> = publication.fact_ids().collect();
        let db = inject_commit_failure(temp.path())?;
        exhaust(&store, &publication).await?;
        db.execute_batch("DROP TRIGGER settle_fail_commit")?;
        let _replacement = store.claim(run).await?;
        let error = tokio::time::timeout(
            Duration::from_secs(5),
            settle_reconcile(&store, &publication),
        )
        .await
        .map_err(|_| "fenced late settlement must be bounded")?
        .expect_err("uncommitted late evidence cannot report a resolution");
        let RunError::PublicationUncertain { source, .. } = error else {
            return Err(format!("expected PublicationUncertain, got {error:?}").into());
        };
        assert!(matches!(source.underlying(), StoreError::CommitUnknown(_)));
        assert!(
            store.publication(run, ids, None).await?.facts.is_empty(),
            "an exhausted late publication must not observe again"
        );
        root.shutdown().await?;
        Ok(())
    }

    #[tokio::test]
    async fn fenced_late_observe_uses_bounded_resubmission() -> TestResult<()> {
        let (temp, root, store, run) = fixture().await?;
        let head = Head::from(&store.frontier(run).await?);
        let claim = store.claim(run).await?;
        let publication = claimed_publication(run, claim, head, Fact::BudgetCharged { tokens: 17 });
        let ids: Vec<_> = publication.fact_ids().collect();
        let _replacement = store.claim(run).await?;
        let db = inject_commit_failure(temp.path())?;
        for _ in 0..2 {
            let error = tokio::time::timeout(
                Duration::from_secs(5),
                settle_reconcile(&store, &publication),
            )
            .await
            .map_err(|_| "fenced late observe must be bounded")?
            .expect_err("unknown late observe cannot report a resolution");
            let RunError::PublicationUncertain { source, .. } = error else {
                return Err(format!("expected PublicationUncertain, got {error:?}").into());
            };
            assert!(matches!(source.underlying(), StoreError::CommitUnknown(_)));
        }
        db.execute_batch("DROP TRIGGER settle_fail_commit")?;
        let error = tokio::time::timeout(
            Duration::from_secs(5),
            settle_reconcile(&store, &publication),
        )
        .await
        .map_err(|_| "exhausted fenced late observe must be bounded")?
        .expect_err("an exhausted late publication must stay read-only");
        let RunError::PublicationUncertain { source, .. } = error else {
            return Err(format!("expected PublicationUncertain, got {error:?}").into());
        };
        assert!(matches!(source.underlying(), StoreError::CommitUnknown(_)));
        assert!(
            store.publication(run, ids, None).await?.facts.is_empty(),
            "an exhausted fenced late publication must not observe again"
        );
        root.shutdown().await?;
        Ok(())
    }
}
