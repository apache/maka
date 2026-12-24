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

use super::*;
use maka_agent_engine::Engine;
use maka_agent_facts::durable::{ExternalTaskId, RunId};
use maka_agent_state::{DriverClaim, DriverPurpose};

pub(super) struct DriverActivity(pub DriverClaim);

// Version 1 covers only this Host's model reader and in-process material. It
// says nothing about tools, Cells, descendants, remote jobs, or model results.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ModelReader {
    version: u32,
    owner: maka_agent_facts::durable::RunOwner,
    execution: maka_agent_facts::durable::ExecutionIdentity,
    step: maka_agent_facts::durable::StepId,
    attempt: maka_agent_facts::durable::ModelAttemptId,
    source: maka_agent_facts::composition::SourceRevision,
    process: maka_process::lifetime::ProcessIdentity,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ModelAdmission {
    request: maka_agent_facts::durable::ContentRef,
    native_reader: ModelReader,
}

pub(super) fn model_admission(
    owner: &Owner,
    execution: &maka_agent_facts::durable::ExecutionIdentity,
    attempt: maka_agent_facts::durable::ModelAttemptId,
    request: &maka_agent_facts::durable::RequestSpec,
) -> Result<serde_json::Value, maka_agent_engine::RunError> {
    serde_json::to_value(ModelAdmission {
        request: request.request.clone(),
        native_reader: ModelReader {
            version: 1,
            owner: owner.run_owner(),
            execution: execution.clone(),
            step: request.step,
            attempt,
            source: owner.revision.clone(),
            process: owner.model_reader_process.clone(),
        },
    })
    .map_err(maka_agent_engine::RunError::Json)
}

fn original_reader(
    owner: &Owner,
    original: &maka_agent_state::ModelCleanupItem,
) -> Result<ModelAdmission, maka_agent_engine::RunError> {
    let admission: ModelAdmission =
        serde_json::from_value(original.upstream.clone()).map_err(|_| unavailable_reader())?;
    let reader = &admission.native_reader;
    if reader.version != 1
        || reader.owner != original.owner
        || reader.owner != owner.run_owner()
        || reader.execution != original.execution
        || reader.step != original.step
        || reader.attempt != original.attempt
        || admission.request != original.request
        || !owner.owns(&reader.execution.session_id)
        || reader.source.kind != owner.revision.kind
        || reader.source.name != owner.revision.name
        || reader.source.package_id != owner.revision.package_id
        || reader.source.entry_id != owner.revision.entry_id
    {
        return Err(unavailable_reader());
    }
    Ok(admission)
}

fn unavailable_reader() -> maka_agent_engine::RunError {
    maka_agent_engine::RunError::ModelUnavailable
}

pub(super) fn validate_model_reader_start(
    owner: &Owner,
    view: &maka_agent_state::fold::RunView,
    attempt: maka_agent_facts::durable::ModelAttemptId,
    request: &maka_agent_facts::durable::RequestSpec,
) -> Result<(), maka_agent_engine::RunError> {
    let admitted = view
        .attempts
        .get(&attempt)
        .and_then(|attempt| attempt.admission.as_ref())
        .ok_or_else(unavailable_reader)?;
    let original = maka_agent_state::ModelCleanupItem {
        owner: view.spec.owner.clone(),
        execution: maka_agent_facts::durable::ExecutionIdentity {
            run_id: view.run,
            session_id: view.spec.session_id.clone(),
            turn_id: view.spec.turn_id.clone(),
        },
        attempt,
        step: request.step,
        request: request.request.clone(),
        upstream: admitted.upstream.clone(),
    };
    let admission = original_reader(owner, &original)?;
    if admission.native_reader.process != owner.model_reader_process
        || admission.native_reader.source != owner.revision
    {
        return Err(unavailable_reader());
    }
    Ok(())
}

struct ModelReaderCleanup {
    owner: Arc<Owner>,
}
impl maka_agent_engine::ports::ModelCleanupPorts for ModelReaderCleanup {
    fn now(&self) -> maka_agent_facts::durable::UnixMillis {
        maka_agent_facts::durable::UnixMillis(now() as i64)
    }
    fn observe<'a>(
        &'a self,
        original: &'a maka_agent_state::ModelCleanupItem,
    ) -> BoxFuture<
        'a,
        Result<maka_plugin_core::operation::OperationCleanup, maka_agent_engine::RunError>,
    > {
        Box::pin(async move {
            let reader = original_reader(&self.owner, original)?.native_reader;
            let process = reader.process;
            tokio::task::spawn_blocking(move || {
                match maka_process::lifetime::observe(&process).map_err(|_| unavailable_reader())? {
                    maka_process::lifetime::ProcessObservation::Gone(proof)
                        if proof.identity() == &process =>
                    {
                        Ok(maka_plugin_core::operation::OperationCleanup::Confirmed)
                    }
                    _ => Err(unavailable_reader()),
                }
            })
            .await
            .map_err(|_| unavailable_reader())?
        })
    }
}
impl Drop for DriverActivity {
    fn drop(&mut self) {
        self.0.deactivate();
    }
}

pub(super) struct CleanupStore {
    store: Option<maka_agent_state::Store>,
    lease: Option<maka_event_log::root_store::SessionWorkLease>,
}
impl CleanupStore {
    fn fallback(owner: &Owner) -> Self {
        Self {
            store: Some(owner.durable.clone()),
            lease: None,
        }
    }
    pub(super) async fn acquire(owner: &Owner, session: &str) -> Self {
        let Some(record) = owner.session(session).await.ok() else {
            return Self::fallback(owner);
        };
        let Ok(scope) = owner
            .current_work_scope(session, &record.configuration)
            .await
        else {
            return Self::fallback(owner);
        };
        let (lease, _effects) = scope.accept(CancellationToken::new());
        let Ok(custody) = lease.store().work_custody() else {
            lease.finish();
            return Self::fallback(owner);
        };
        let Ok(writer) = owner.store.data_writer_for_work(custody.as_ref(), session) else {
            lease.finish();
            return Self::fallback(owner);
        };
        match owner.durable.with_data_writer(writer) {
            Ok(store) => Self {
                store: Some(store),
                lease: Some(lease),
            },
            Err(_) => {
                lease.finish();
                Self::fallback(owner)
            }
        }
    }
    pub(super) fn store(&self) -> maka_agent_state::Store {
        self.store
            .as_ref()
            .expect("cleanup store remains live until settlement")
            .clone()
    }
    fn has_lease(&self) -> bool {
        self.lease.is_some()
    }
    pub(super) fn finish(mut self) {
        self.store.take();
        if let Some(lease) = self.lease.take() {
            lease.finish();
        }
    }
}
impl Drop for CleanupStore {
    fn drop(&mut self) {
        self.store.take();
    }
}

pub(super) struct PendingCleanup {
    store: CleanupStore,
    publications: Vec<Arc<maka_agent_engine::PendingPublication>>,
}

impl Owner {
    pub(super) async fn retain_pending_cleanup(
        &self,
        session: &str,
        cleanup: CleanupStore,
        publication: maka_agent_engine::PendingPublication,
    ) {
        let publication = Arc::new(publication);
        let mut incoming = Some(cleanup);
        {
            let mut runs = self.runs.state().await;
            if let Some(entry) = runs.pending_cleanup.get_mut(session) {
                if !entry
                    .publications
                    .iter()
                    .any(|existing| existing.fact_ids().eq(publication.fact_ids()))
                {
                    entry.publications.push(publication);
                }
                if !entry.store.has_lease()
                    && incoming.as_ref().is_some_and(CleanupStore::has_lease)
                    && let Some(replacement) = incoming.as_mut()
                {
                    std::mem::swap(&mut entry.store, replacement);
                }
            } else {
                runs.pending_cleanup.insert(
                    session.to_owned(),
                    PendingCleanup {
                        store: incoming.take().expect("incoming cleanup custody"),
                        publications: vec![publication],
                    },
                );
            }
        }
        if let Some(cleanup) = incoming.take() {
            cleanup.finish();
        }
        self.physical_availability_changed();
    }

    pub(super) async fn reconcile_pending_cleanup(&self) -> bool {
        let entries: Vec<_> = {
            let runs = self.runs.state().await;
            runs.pending_cleanup
                .iter()
                .map(|(session, entry)| {
                    (
                        session.clone(),
                        entry.store.store(),
                        entry.publications.clone(),
                    )
                })
                .collect()
        };
        let mut changed = false;
        let mut unresolved = false;
        let mut finished = Vec::new();
        for (session, store, publications) in entries {
            for publication in publications {
                match Engine::new(store.clone())
                    .settle_pending(&publication)
                    .await
                {
                    Ok(_) => {
                        changed = true;
                        let mut runs = self.runs.state().await;
                        if let Some(entry) = runs.pending_cleanup.get_mut(&session) {
                            entry
                                .publications
                                .retain(|candidate| !Arc::ptr_eq(candidate, &publication));
                            if entry.publications.is_empty()
                                && let Some(entry) = runs.pending_cleanup.remove(&session)
                            {
                                finished.push(entry.store);
                            }
                        }
                    }
                    Err(error) => {
                        unresolved = true;
                        tracing::warn!(%error, "Original cleanup publication remains unresolved");
                    }
                }
            }
        }
        for cleanup in finished {
            cleanup.finish();
        }
        if changed {
            self.physical_availability_changed();
        }
        unresolved
    }

    pub(super) async fn reconcile_model_readers(
        self: &Arc<Self>,
        cold_probe: bool,
    ) -> Result<(), String> {
        let mut after = None;
        loop {
            if self.stop.is_cancelled() {
                return Ok(());
            }
            let page = self
                .durable
                .model_reconciliation_runs(self.run_owner(), after, 64, cold_probe)
                .await
                .map_err(|_| "model_cleanup_candidates_failed".to_owned())?;
            if page.is_empty() {
                return Ok(());
            }
            for candidate in page {
                after = Some(candidate.admission_sequence);
                if !self.execution_contains_session(&candidate.session_id) {
                    continue;
                }
                {
                    let runs = self.runs.state().await;
                    if runs.closing || runs.busy(&candidate.session_id) {
                        continue;
                    }
                }
                let Some(claim) = self
                    .durable
                    .reserve_driver(
                        candidate.run,
                        DriverPurpose::LateModelCleanup,
                        self.stop.clone(),
                    )
                    .await
                    .map_err(|_| "model_cleanup_claim_failed".to_owned())?
                else {
                    continue;
                };
                let activity = DriverActivity(claim.clone());
                let cleanup = CleanupStore::acquire(self, &candidate.session_id).await;
                let result = Engine::new(cleanup.store())
                    .drive_model_cleanup(
                        claim,
                        Arc::new(ModelReaderCleanup {
                            owner: self.clone(),
                        }),
                        self.stop.clone(),
                        cold_probe,
                    )
                    .await;
                if let Err(RunError::PublicationUncertain { publication, .. }) = &result {
                    self.retain_pending_cleanup(
                        &candidate.session_id,
                        cleanup,
                        (**publication).clone(),
                    )
                    .await;
                    drop(activity);
                    return Err("model_cleanup_reconciliation_failed".into());
                }
                let unavailable = matches!(
                    &result,
                    Err(RunError::Blocked(reason)) if matches!(reason.as_ref(), maka_agent_facts::durable::BlockerKind::ModelCleanupUnconfirmed { .. })
                );
                if result.is_err() && !unavailable {
                    cleanup.finish();
                    return Err("model_cleanup_reconciliation_failed".into());
                }
                if result.is_err() {
                    tracing::debug!(stage = "model_cleanup_source_unavailable", run_id = %candidate.run, "Original model cleanup source is unavailable");
                }
                drop(activity);
                if self.stop.is_cancelled() {
                    cleanup.finish();
                    return Ok(());
                }
                if let Err(error) = self.require_execution(&candidate.session_id).await {
                    cleanup.finish();
                    return Err(error);
                }
                let claim = match self
                    .durable
                    .reserve_driver(candidate.run, DriverPurpose::Business, self.stop.clone())
                    .await
                {
                    Ok(Some(claim)) => claim,
                    Ok(None) => {
                        cleanup.finish();
                        continue;
                    }
                    Err(_) => {
                        cleanup.finish();
                        return Err("model_settlement_claim_failed".into());
                    }
                };
                let activity = DriverActivity(claim.clone());
                let engine = Engine::new(cleanup.store());
                if unavailable {
                    let result = engine
                        .block_unavailable_model_cleanups(
                            &claim,
                            maka_agent_facts::durable::UnixMillis(now() as i64),
                        )
                        .await;
                    if let Err(RunError::PublicationUncertain { publication, .. }) = &result {
                        self.retain_pending_cleanup(
                            &candidate.session_id,
                            cleanup,
                            (**publication).clone(),
                        )
                        .await;
                        drop(activity);
                        return Err("model_cleanup_blocker_publication_failed".into());
                    }
                    if result.is_err() {
                        drop(engine);
                        cleanup.finish();
                        return Err("model_cleanup_blocker_publication_failed".into());
                    }
                }
                let result = engine
                    .settle_closed_model(claim, maka_agent_facts::durable::UnixMillis(now() as i64))
                    .await;
                if let Err(RunError::PublicationUncertain { publication, .. }) = &result {
                    self.retain_pending_cleanup(
                        &candidate.session_id,
                        cleanup,
                        (**publication).clone(),
                    )
                    .await;
                    drop(activity);
                    return Err("model_canonical_settlement_failed".into());
                }
                drop(activity);
                if result.is_err() {
                    drop(engine);
                    cleanup.finish();
                    return Err("model_canonical_settlement_failed".into());
                }
                drop(engine);
                cleanup.finish();
            }
        }
    }

    pub(super) async fn wake_cleanup(
        self: &Arc<Self>,
        run: RunId,
        session: String,
        task: ExternalTaskId,
    ) -> Result<(), String> {
        {
            let runs = self.runs.state().await;
            if runs.closing || runs.pending_cleanup.contains_key(&session) {
                return Ok(());
            }
        }
        let cancellation = self.stop.child_token();
        let Some(claim) = self
            .durable
            .reserve_driver(
                run,
                DriverPurpose::LateExternalCleanup { task },
                cancellation.clone(),
            )
            .await
            .map_err(|error| error.to_string())?
        else {
            return Ok(());
        };
        let current = self
            .durable
            .cleanup_frontier(&claim)
            .await
            .map_err(|error| error.to_string())?;
        if current.owner != self.run_owner() || current.session_id != session {
            claim.deactivate();
            return Err("foreign cleanup owner".into());
        }
        let runs = self.runs.state().await;
        if runs.closing {
            claim.deactivate();
            return Ok(());
        }
        let owner = self.clone();
        self.cleanup_workers.spawn(async move {
            let activity = DriverActivity(claim.clone());
            let ports = owner.cleanup_ports(claim.clone());
            let cleanup = CleanupStore::acquire(&owner, &session).await;
            let result = Engine::new(cleanup.store())
                .drive_cleanup(claim, ports, cancellation)
                .await;
            let changed = matches!(
                &result,
                Ok(maka_agent_engine::DriverExit::Retired { .. })
                    | Ok(maka_agent_engine::DriverExit::Waiting { due_at: None, .. })
            );
            if let Err(error) = result {
                if let RunError::PublicationUncertain { publication, .. } = &error {
                    owner
                        .retain_pending_cleanup(&session, cleanup, (**publication).clone())
                        .await;
                } else {
                    cleanup.finish();
                }
                tracing::error!(%run, %error, "Original task cleanup observer stopped");
            } else {
                cleanup.finish();
            }
            drop(activity);
            if changed {
                owner.physical_availability_changed();
            }
        });
        drop(runs);
        Ok(())
    }
}
