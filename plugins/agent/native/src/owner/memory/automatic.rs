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
use maka_agent_facts::durable::UnixMillis;
use maka_event_log::{CommitTopic, StoreError, root_store::DataWriter};
use stored::automatic::{
    Check, Claim, Finish, FinishOutcome, InterruptedClaims, Ready, Work, WorkCommit,
};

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
        let mut completed = self.store.subscribe_topic(CommitTopic::RunFinished);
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
        let mut recover = true;
        while !self.stop.is_cancelled() {
            if recover {
                match self.recover_automatic_memory(&writer).await {
                    Ok(_) => recover = false,
                    Err(error) => {
                        tracing::warn!(%error, "Automatic memory recovery failed");
                        tokio::select! {
                            _ = self.stop.cancelled() => return,
                            _ = tokio::time::sleep(RECHECK) => continue,
                        }
                    }
                }
            }
            completed.borrow_and_update();
            let ready = writer
                .query(Ready {
                    owner: owner.clone(),
                    limit: 1,
                })
                .await;
            let result = match ready {
                Ok(sessions) => {
                    let Some(session) = sessions.into_iter().next() else {
                        tokio::select! {
                            _ = self.stop.cancelled() => return,
                            change = completed.changed() => if change.is_err() { return; },
                        }
                        tokio::select! {
                            _ = self.stop.cancelled() => return,
                            _ = tokio::time::sleep(COALESCE) => continue,
                        }
                    };
                    let Some(producer) = self.producer().await else {
                        return;
                    };
                    let authority = self.clone();
                    let data = writer.clone();
                    let task = self.workers.spawn(async move {
                        authority.process_automatic_memory(data, session).await
                    });
                    drop(producer);
                    task.await
                        .map_err(|error| error.to_string())
                        .and_then(|result| result)
                }
                Err(error) => Err(error.to_string()),
            };
            if let Err(error) = result {
                tracing::warn!(%error, "Automatic memory worker could not settle work");
                // The dispatcher owns a single claim and can recover it before admitting another.
                recover = true;
                tokio::select! {
                    _ = self.stop.cancelled() => return,
                    _ = tokio::time::sleep(RECHECK) => {},
                }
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

    async fn process_automatic_memory(
        self: &Arc<Self>,
        writer: DataWriter,
        session: String,
    ) -> Result<(), String> {
        if self.stop.is_cancelled() {
            return Ok(());
        }
        let Some(work) = writer
            .write(Claim {
                owner: self.run_owner(),
                session,
            })
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(());
        };
        let work = Arc::new(work);
        if let Err(outcome) = self.extract_automatic_memory(&writer, &work).await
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

    async fn extract_automatic_memory(
        self: &Arc<Self>,
        writer: &DataWriter,
        work: &Arc<Work>,
    ) -> Result<(), FinishOutcome> {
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
                request.scope(),
            );
            tokio::pin!(extraction);
            let extraction = tokio::select! {
                result = &mut extraction => result,
                outcome = self.wait_automatic_revocation(writer, work, &project) => {
                    request.scope().cancellation.cancel();
                    let _ = extraction.await;
                    Err(outcome)
                }
            }?;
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

    async fn prepare_automatic_memory(
        self: &Arc<Self>,
        writer: &DataWriter,
        work: Arc<Work>,
        observed: (stored::Scope, Arc<MemoryProject>),
        call: &Scope,
    ) -> Result<stored::resolution::ExtractionCommit, FinishOutcome> {
        let history = self
            .durable
            .with_data_writer(writer.clone())
            .map_err(infrastructure_failure)?
            .session_history(work.cut.owner.clone(), work.cut.session.clone());
        let source = history
            .run_source(work.run)
            .await
            .map_err(|_| failed("automatic memory source Run is unavailable"))?;
        let BackendSpec::Model {
            descriptor,
            binding,
        } = &source.spec.backend
        else {
            return Err(FinishOutcome::Skipped(
                "agent_memory_executor_unavailable".into(),
            ));
        };
        if binding != &work.binding {
            return Err(FinishOutcome::Skipped(
                "agent_memory_extraction_model_route_changed".into(),
            ));
        }
        let bytes = history
            .content(work.run, descriptor)
            .await
            .map_err(|_| failed("automatic memory model descriptor is unavailable"))?;
        let model = crate::model::AcceptedModel::from_backend(&source.spec.backend, &bytes)
            .map_err(|_| failed("automatic memory model descriptor is invalid"))?;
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
                execution: source.execution(),
                observed,
            },
            call,
        )
        .await
        .map_err(|error| classify_extraction_failure(&error))
    }

    async fn wait_automatic_revocation(
        &self,
        writer: &DataWriter,
        work: &Work,
        project: &Arc<MemoryProject>,
    ) -> FinishOutcome {
        loop {
            tokio::time::sleep(RECHECK).await;
            if let Err(outcome) = self.check_automatic_memory(writer, work, project).await {
                return outcome;
            }
        }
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
        let authority = self
            .configuration
            .memory_authority()
            .await
            .map_err(infrastructure_failure)?;
        if !authority.enabled || authority.epoch != work.master_epoch {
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
        "agent_memory_ordinary_session_required" => {
            FinishOutcome::Skipped("automatic memory requires an ordinary Session".into())
        }
        "agent_memory_executor_unavailable" => {
            FinishOutcome::Skipped("automatic memory requires a model backend".into())
        }
        "agent_memory_workspace_changed" => workspace_changed(),
        "agent_memory_extraction_policy_changed" => policy_changed(),
        "memory extraction range exceeds the selected model input window; select a smaller range"
        | "tool failed: memory request exceeds the selected model input window; select a smaller range" => {
            failed("automatic memory input window exceeded")
        }
        "memory extraction range exceeds the page budget; select a smaller range" => {
            failed("automatic memory source page limit exceeded")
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

fn failed(reason: &'static str) -> FinishOutcome {
    FinishOutcome::Failed(reason.into())
}

fn infrastructure_failure<T>(_: T) -> FinishOutcome {
    failed("automatic memory infrastructure unavailable")
}
