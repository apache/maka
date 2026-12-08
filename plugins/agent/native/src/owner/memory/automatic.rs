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
use futures_util::{StreamExt, stream::FuturesUnordered};
use maka_agent_facts::durable::UnixMillis;
use maka_event_log::{CommitTopic, StoreError, root_store::DataWriter};
use stored::automatic::{
    Check, Claim, Finish, FinishOutcome, FitClaim, InterruptedClaims, MAX_ACTIVE_CLAIMS,
    PendingUpdate, Ready, UpdatePending, Work, WorkCommit,
};

type AutomaticRoute = (crate::model::AcceptedModel, ExecutionIdentity);

const COALESCE: Duration = Duration::from_millis(250);
const RECHECK: Duration = Duration::from_secs(1);

impl Owner {
    pub(in crate::owner) fn start_automatic_memory(self: &Arc<Self>) {
        let owner = self.clone();
        self.producers
            .spawn(async move { owner.dispatch_automatic_memory().await });
    }

    async fn dispatch_automatic_memory(self: Arc<Self>) {
        let writer = match self.store.data_writer() {
            Ok(writer) => writer,
            Err(error) => {
                tracing::warn!(%error, "Automatic memory data ingress unavailable");
                return;
            }
        };
        let owner = self.run_owner();
        let mut ready = self
            .store
            .subscribe_topic(CommitTopic::AutomaticMemoryReady);
        let usage = maka_agent_state::usage::UsageStore::new(writer.clone());
        while let Err(error) = usage
            .recover_automatic_memory_usage(
                &owner,
                UnixMillis(now().try_into().expect("Unix milliseconds")),
            )
            .await
        {
            tracing::warn!(%error, "Interrupted automatic memory usage recovery failed");
            tokio::select! {
                _ = self.stop.cancelled() => return,
                _ = tokio::time::sleep(RECHECK) => {},
            }
        }
        let mut tasks = FuturesUnordered::<tokio::task::JoinHandle<Result<(), String>>>::new();
        let mut recover = true;
        while !self.stop.is_cancelled() {
            if recover && tasks.is_empty() {
                match self.recover_automatic_memory(&writer).await {
                    Ok(()) => recover = false,
                    Err(error) => {
                        tracing::warn!(%error, "Automatic memory recovery failed");
                        tokio::select! {
                            _ = self.stop.cancelled() => return,
                            _ = tokio::time::sleep(RECHECK) => continue,
                        }
                    }
                }
            }
            let available = !recover && tasks.len() < MAX_ACTIVE_CLAIMS;
            let mut delay = None;
            if available {
                ready.borrow_and_update();
                let at = now();
                match writer
                    .query(Ready {
                        stop: self.stop.clone(),
                        now: at,
                        owner: owner.clone(),
                    })
                    .await
                {
                    Ok(Some(plan)) => {
                        let remaining = plan.retry_at.saturating_sub(at);
                        if remaining == 0 {
                            match self.claim_automatic_memory(&writer, plan).await {
                                Ok(Some((work, route))) => {
                                    let Some(producer) = self.producer().await else {
                                        return;
                                    };
                                    let owner = self.clone();
                                    let writer = writer.clone();
                                    tasks.push(self.workers.spawn(async move {
                                        owner.process_automatic_memory(writer, work, route).await
                                    }));
                                    drop(producer);
                                }
                                Ok(None) => {}
                                Err(error) => {
                                    tracing::warn!(%error, "Automatic memory claim failed");
                                    recover = true;
                                    tokio::select! {
                                        _ = self.stop.cancelled() => return,
                                        _ = tokio::time::sleep(RECHECK) => {},
                                    }
                                }
                            }
                            continue;
                        }
                        delay = Some(Duration::from_millis(remaining));
                    }
                    Ok(None) => {}
                    Err(error) => {
                        tracing::warn!(%error, "Automatic memory queue unavailable");
                        delay = Some(RECHECK);
                    }
                }
            }
            tokio::select! {
                _ = self.stop.cancelled() => return,
                Some(result) = tasks.next(), if !tasks.is_empty() => {
                    if let Err(error) = result.map_err(|e| e.to_string()).and_then(|r| r) {
                        tracing::warn!(%error, "Automatic memory worker could not settle work");
                        // Recover only after every live worker has settled its own claim.
                        recover = true;
                    }
                }
                change = ready.changed(), if available => {
                    if change.is_err() { return; }
                    if tasks.is_empty() {
                        tokio::select! {
                            _ = self.stop.cancelled() => return,
                            _ = tokio::time::sleep(COALESCE) => {},
                        }
                    }
                }
                _ = async { if let Some(duration) = delay { tokio::time::sleep(duration).await } }, if delay.is_some() => {}
            }
        }
    }

    async fn recover_automatic_memory(&self, writer: &DataWriter) -> Result<(), StoreError> {
        let interrupted = writer
            .query(InterruptedClaims {
                owner: self.run_owner(),
            })
            .await?;
        for work in interrupted {
            let outcome = match self.automatic_project(writer, &work).await {
                Ok(_) => failed("automatic memory extraction interrupted before settlement"),
                Err(outcome) => outcome,
            };
            writer.write(Finish { work, outcome }).await?;
        }
        Ok(())
    }

    async fn claim_automatic_memory(
        self: &Arc<Self>,
        writer: &DataWriter,
        mut plan: Claim,
    ) -> Result<Option<(Work, Result<AutomaticRoute, FinishOutcome>)>, String> {
        let route = match self.prepare_automatic_claim(writer, &plan).await {
            Ok((route, Some(fit))) => match fit.resolve(writer).await {
                Ok(Some(through)) => {
                    plan.through = Some(through);
                    Ok(route)
                }
                Ok(None) => Err(workspace_changed()),
                Err(error) if stored::extraction::automatic_source_cause(&error).is_some() => Err(
                    failed(extraction::source_read_error(&plan.session, true, error)),
                ),
                Err(_) if self.stop.is_cancelled() => return Ok(None),
                Err(error) => {
                    tracing::warn!(session = %plan.session, %error, "Automatic memory claim preparation failed");
                    writer
                        .write(UpdatePending {
                            plan,
                            update: PendingUpdate::RetryAt(retry_at()),
                        })
                        .await
                        .map_err(|e| e.to_string())?;
                    return Ok(None);
                }
            },
            Ok((route, None)) => Ok(route),
            Err(outcome) => Err(outcome),
        };
        if let Err(FinishOutcome::Skipped(reason)) = route {
            writer
                .write(UpdatePending {
                    plan,
                    update: PendingUpdate::Skip(reason),
                })
                .await
                .map_err(|e| e.to_string())?;
            return Ok(None);
        }
        Ok(writer
            .write(plan)
            .await
            .map_err(|e| e.to_string())?
            .map(|work| (work, route)))
    }

    async fn process_automatic_memory(
        self: &Arc<Self>,
        writer: DataWriter,
        work: Work,
        route: Result<AutomaticRoute, FinishOutcome>,
    ) -> Result<(), String> {
        let work = Arc::new(work);
        let result = match route {
            Ok(route) => self.extract_automatic_memory(&writer, &work, route).await,
            Err(outcome) => Err(outcome),
        };
        if let Err(outcome) = result
            && !self.stop.is_cancelled()
        {
            writer
                .write(Finish {
                    work: (*work).clone(),
                    outcome,
                })
                .await
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    async fn prepare_automatic_claim(
        self: &Arc<Self>,
        writer: &DataWriter,
        plan: &Claim,
    ) -> Result<(AutomaticRoute, Option<FitClaim>), FinishOutcome> {
        let session = &plan.session;
        let (enabled, epoch) = self
            .configuration
            .memory_state()
            .await
            .map_err(infrastructure_failure)?;
        if !enabled || epoch != plan.master_epoch {
            return Err(policy_changed());
        }
        let route = self.automatic_model(writer, session, plan.run).await?;
        let Some(through) = plan.through else {
            return Ok((route, None));
        };
        let model = &route.0;
        let source = crate::model::Source::restore(
            self.configuration.clone(),
            self.credentials.clone(),
            model.clone(),
            session.clone(),
            self.revision.clone(),
        )
        .map_err(infrastructure_failure)?;
        let prepared = source
            .capture_auxiliary()
            .await
            .map_err(infrastructure_failure)?;
        let window = extraction::proposal_window(&prepared, model.input_limit);
        let (source_bytes, _) = extraction::proposal_budget(
            &MemoryExtractionIntent::Organize,
            window,
            Some(workflow::AUTOMATIC_INPUT_TOKENS),
        );
        let current = self
            .session(session)
            .await
            .map_err(infrastructure_failure)?;
        let (scope, _) = self
            .observed_project_scope(session, &current.configuration)
            .await
            .map_err(|e| classify_extraction_failure(&e))?;
        if scope.location != plan.plan_project
            || current.configuration.permission_basis() != plan.permission_basis
        {
            return Err(workspace_changed());
        }
        let ordinary_steering = !self
            .has_bot_history(session)
            .await
            .map_err(infrastructure_failure)?;
        Ok((
            route,
            Some(plan.fit(through, source_bytes, ordinary_steering)),
        ))
    }

    async fn extract_automatic_memory(
        self: &Arc<Self>,
        writer: &DataWriter,
        work: &Arc<Work>,
        route: (crate::model::AcceptedModel, ExecutionIdentity),
    ) -> Result<(), FinishOutcome> {
        // Subscribe before reading the grant so a revocation during setup is observable.
        let mut changes = self
            .store
            .subscribe_session(&work.cut.session)
            .map_err(infrastructure_failure)?;
        let (source, project) = self.automatic_project(writer, work).await?;
        let request = self
            .services
            .request(Identity::Native, self.stop.child_token())
            .map_err(infrastructure_failure)?;
        let result = async {
            let extraction = self.prepare_automatic_memory(
                writer,
                work.clone(),
                (source, project.clone()),
                route,
                request.scope(),
            );
            let revoked = async {
                loop {
                    if let Err(error) = changes.changed().await {
                        return infrastructure_failure(error);
                    }
                    changes.borrow_and_update();
                    if let Err(outcome) = self.check_automatic_claim(writer, work).await {
                        return outcome;
                    }
                }
            };
            tokio::pin!(extraction);
            let extraction = tokio::select! {
                result = &mut extraction => result,
                outcome = revoked => {
                    request.scope().cancellation.cancel();
                    let _ = extraction.await;
                    Err(outcome)
                }
            }?;
            let extraction = tokio::task::spawn_blocking(move || {
                maka_event_log::writeback::Statement::prepare(extraction)
            })
            .await
            .map_err(infrastructure_failure)?
            .map_err(|error| match error {
                StoreError::InvalidTransition(_) => workspace_changed(),
                error => infrastructure_failure(error),
            })?;
            let authority = self
                .configuration
                .memory_authority()
                .await
                .map_err(infrastructure_failure)?;
            if !authority.enabled || authority.epoch != work.master_epoch {
                return Err(policy_changed());
            }
            let result = writer
                .write(WorkCommit {
                    work: (**work).clone(),
                    extraction,
                    authority: Arc::new(authority),
                })
                .await
                .map_err(|error| match error {
                    error if stored::extraction::automatic_source_cause(&error).is_some() => {
                        failed(extraction::source_read_error(
                            &work.cut.session,
                            true,
                            error,
                        ))
                    }
                    StoreError::InvalidTransition(_) => {
                        failed("automatic memory evidence changed during commit")
                    }
                    error => infrastructure_failure(error),
                })?;
            match result {
                MemoryBatchResult::Committed { .. } => Ok(()),
                MemoryBatchResult::Retryable { .. } => {
                    Err(failed("automatic memory scope changed during extraction"))
                }
            }
        }
        .await;
        request
            .finish()
            .await
            .map_err(|_| failed("automatic memory provider cleanup failed"))?;
        if result.is_err() && !self.stop.is_cancelled() {
            self.check_automatic_memory(writer, work, &project).await?;
        }
        result
    }

    async fn automatic_model(
        &self,
        writer: &DataWriter,
        session: &str,
        run: maka_agent_facts::durable::RunId,
    ) -> Result<(crate::model::AcceptedModel, ExecutionIdentity), FinishOutcome> {
        let history = self
            .durable
            .with_data_writer(writer.clone())
            .map_err(infrastructure_failure)?
            .session_history(self.run_owner(), session.to_owned());
        let source = history
            .run_source(run)
            .await
            .map_err(|_| failed("automatic memory source Run is unavailable"))?;
        let BackendSpec::Model { descriptor, .. } = &source.spec.backend else {
            return Err(FinishOutcome::Skipped(
                "agent_memory_executor_unavailable".into(),
            ));
        };
        let bytes = history
            .content(run, descriptor)
            .await
            .map_err(|_| failed("automatic memory model descriptor is unavailable"))?;
        let model = crate::model::AcceptedModel::from_backend(&source.spec.backend, &bytes)
            .map_err(|_| failed("automatic memory model descriptor is invalid"))?;
        Ok((model, source.execution()))
    }

    async fn prepare_automatic_memory(
        self: &Arc<Self>,
        writer: &DataWriter,
        work: Arc<Work>,
        observed: (stored::Scope, Arc<MemoryProject>),
        route: (crate::model::AcceptedModel, ExecutionIdentity),
        call: &Scope,
    ) -> Result<stored::resolution::ExtractionCommit, FinishOutcome> {
        let (model, execution) = route;
        if model.binding != work.binding {
            return Err(FinishOutcome::Skipped(
                "agent_memory_extraction_model_route_changed".into(),
            ));
        }
        self.prepare_extraction(
            ExtractMemories {
                session_id: work.cut.session.clone(),
                scope: MemoryScope::Project {
                    session_id: work.cut.session.clone(),
                },
                range: MemoryExtractionRange {
                    after_sequence: work.after,
                    through_sequence: work.cut.through_sequence,
                },
                model: model.selection(),
                intent: MemoryExtractionIntent::Organize,
            },
            writer,
            workflow::ExtractionRequest::Automatic {
                work,
                model,
                execution,
                observed,
            },
            call,
        )
        .await
        .map_err(|error| classify_extraction_failure(&error))
    }

    async fn check_automatic_memory(
        &self,
        writer: &DataWriter,
        work: &Work,
        project: &Arc<MemoryProject>,
    ) -> Result<(), FinishOutcome> {
        self.check_automatic_claim(writer, work).await?;
        project
            .verify_location(&work.project)
            .await
            .map_err(|error| classify_extraction_failure(&error))
    }

    async fn automatic_project(
        &self,
        writer: &DataWriter,
        work: &Work,
    ) -> Result<(stored::Scope, Arc<MemoryProject>), FinishOutcome> {
        self.check_automatic_claim(writer, work).await?;
        let session = self
            .session(&work.cut.session)
            .await
            .map_err(infrastructure_failure)?;
        let (source, project) = self
            .observed_project_scope(&work.cut.session, &session.configuration)
            .await
            .map_err(|error| classify_extraction_failure(&error))?;
        if source.location != work.project {
            return Err(workspace_changed());
        }
        Ok((source, Arc::new(project)))
    }

    async fn check_automatic_claim(
        &self,
        writer: &DataWriter,
        work: &Work,
    ) -> Result<(), FinishOutcome> {
        let (enabled, epoch) = self
            .configuration
            .memory_state()
            .await
            .map_err(infrastructure_failure)?;
        if !enabled || epoch != work.master_epoch {
            return Err(policy_changed());
        }
        match writer.query(Check { work: work.clone() }).await {
            Ok(()) => Ok(()),
            Err(StoreError::InvalidTransition(_)) => Err(FinishOutcome::Skipped(
                "automatic memory claim or Session permission changed".into(),
            )),
            Err(error) => Err(infrastructure_failure(error)),
        }
    }
}

fn policy_changed() -> FinishOutcome {
    FinishOutcome::Skipped("agent_memory_extraction_policy_changed".into())
}

fn workspace_changed() -> FinishOutcome {
    FinishOutcome::Skipped("automatic memory workspace changed".into())
}

fn classify_extraction_failure(error: &str) -> FinishOutcome {
    match error {
        stored::extraction::AUTOMATIC_SOURCE_UNAVAILABLE
        | extraction::INFRASTRUCTURE_UNAVAILABLE => failed(error),
        "agent_memory_ordinary_session_required" => {
            FinishOutcome::Skipped("automatic memory requires an ordinary Session".into())
        }
        "agent_memory_executor_unavailable" => {
            FinishOutcome::Skipped("automatic memory requires a model backend".into())
        }
        "agent_memory_workspace_changed" => workspace_changed(),
        "agent_memory_extraction_policy_changed" => policy_changed(),
        extraction::RANGE_WINDOW_EXCEEDED
        | "tool failed: memory request exceeds the selected model input window; select a smaller range" => {
            FinishOutcome::OverBudget("automatic memory model input window exceeded".into())
        }
        workflow::AUTOMATIC_INPUT_EXCEEDED
        | "tool failed: automatic memory input budget exceeded" => {
            FinishOutcome::OverBudget(workflow::AUTOMATIC_INPUT_EXCEEDED.into())
        }
        "memory extraction range exceeds the page budget; select a smaller range" => {
            FinishOutcome::OverBudget("automatic memory source page limit exceeded".into())
        }
        "invalid memory extraction response schema after retry"
        | "invalid memory source lookup"
        | "memory extraction lookup budget exhausted" => {
            failed("automatic memory model response was invalid")
        }
        "memory semantic resolution timed out" => {
            failed("automatic memory model request timed out")
        }
        "memory semantic resolution incomplete" => {
            failed("automatic memory model response was incomplete")
        }
        _ if error.starts_with("tool failed: memory model request failed:") => {
            failed("automatic memory model request failed")
        }
        _ => failed("automatic memory extraction could not complete"),
    }
}

fn retry_at() -> u64 {
    now().saturating_add(RECHECK.as_millis() as u64)
}

fn failed(reason: impl Into<String>) -> FinishOutcome {
    FinishOutcome::Failed {
        reason: reason.into(),
        retry_at: retry_at(),
    }
}

fn infrastructure_failure<T>(_: T) -> FinishOutcome {
    failed(extraction::INFRASTRUCTURE_UNAVAILABLE)
}
