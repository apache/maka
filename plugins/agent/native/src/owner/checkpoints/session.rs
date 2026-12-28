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

//! Session history plus a caller-attested or explicitly unverified workspace copy.
use super::*;
use maka_agent_facts::history_snapshot::{Continuation, ContinuationRejection};
use maka_agent_state::session_history::snapshot::ContinuationCapture;

fn consistency(value: CheckpointWorkspaceConsistency) -> storage::WorkspaceConsistency {
    match value {
        CheckpointWorkspaceConsistency::CallerConfirmedQuiescent => {
            storage::WorkspaceConsistency::CallerConfirmedQuiescent
        }
        CheckpointWorkspaceConsistency::Unverified => storage::WorkspaceConsistency::Unverified,
    }
}
fn response(
    value: storage::Publication,
    mode: Option<CheckpointWorkspaceConsistency>,
    continuation: Continuation,
) -> CheckpointPublication {
    let mut result = publication(value);
    result.continuation = continuation;
    result.workspace = mode.map(|consistency| CheckpointWorkspaceNotice {
        consistency,
        warning: CheckpointWorkspaceWarning::ExternalWritersNotFenced,
    });
    result
}
fn requested(
    input: CheckpointPublish,
) -> Result<(Capture, Option<CheckpointWorkspaceConsistency>), String> {
    let include_git = input.include_git;
    if include_git && input.workspace_consistency.is_none() {
        return Err("agent_checkpoint_git_requires_workspace".into());
    }
    let mode = input.workspace_consistency;
    let mut capture = capture(input);
    capture.workspace = mode.map(|mode| storage::WorkspaceCapture {
        root: Default::default(),
        include_git,
        consistency: consistency(mode),
    });
    Ok((capture, mode))
}

impl Owner {
    async fn checkpoint_continuation(
        &self,
        session: &str,
        workspace: Option<CheckpointWorkspaceConsistency>,
        quiescence: &maka_agent_state::SessionQuiescenceGuard,
    ) -> Result<ContinuationCapture, String> {
        self.baka.load().await.map_err(|error| error.to_string())?;
        let reason = if self.store.checkpoint_execution().is_none() {
            Some(ContinuationRejection::Unmanaged)
        } else if workspace.is_none() {
            Some(ContinuationRejection::WorkspaceOmitted)
        } else if self.baka.is(session) {
            Some(ContinuationRejection::Baka)
        } else if self.todo.has_items(session).await? {
            Some(ContinuationRejection::Checklist)
        } else if self
            .scheduler
            .load()
            .await?
            .plans
            .values()
            .any(|saved| saved.plan.task.effect.target().session_id == session)
        {
            Some(ContinuationRejection::Schedule)
        } else if self
            .goals
            .repository
            .read(session)
            .await
            .map_err(|e| e.to_string())?
            .is_some()
        {
            Some(ContinuationRejection::Goal)
        } else {
            None
        };
        Ok(match reason {
            Some(reason) => ContinuationCapture::Ineligible(reason),
            None => ContinuationCapture::Eligible(quiescence.clone()),
        })
    }

    pub async fn publish_checkpoint(
        self: &Arc<Self>,
        input: CheckpointPublish,
        operation: &RecoveryRef,
        scope: &Scope,
    ) -> Result<CheckpointPublication, String> {
        management(scope)?;
        let operation = operation.clone();
        self.resource_work(scope, move |owner, scope| {
            Box::pin(async move {
                let publisher = owner.history_checkpoints();
                let (mut capture, mode) = requested(input)?;
                publisher
                    .validate_request(&capture, &operation)
                    .map_err(failure)?;
                let state = owner.checkpoint_state()?;
                let history = state.session_history(owner.run_owner(), capture.session_id.clone());
                let id = snapshot_id(&operation)?;
                let original = history
                    .captured_snapshot(id, scope.cancellation.child_token())
                    .await
                    .map_err(failure)?;
                let recovering = original.is_some();
                let mut admission = None;
                let snapshot = match original {
                    Some((_, snapshot)) => snapshot,
                    None => {
                        let inventory = owner.checkpoint_inventory(&capture.session_id).await?;
                        if inventory.subtree_digest != capture.confirmed_subtree_digest {
                            return Err("agent_history_checkpoint_changed".into());
                        }
                        let (guard, session) = owner
                            .checkpoint_admission(&capture.session_id, mode.is_some())
                            .await?;
                        if let Some(workspace) = &mut capture.workspace {
                            workspace.root = session.configuration.workspace.path.into();
                        }
                        let writer = owner.store.data_writer().map_err(failure)?;
                        let metadata = owner
                            .store
                            .session(&capture.session_id)
                            .await
                            .map_err(failure)?
                            .revision_guard(&writer, session.revision)
                            .map_err(failure)?;
                        let request = maka_agent_state::session_history::snapshot::CaptureRequest {
                            id,
                            cut: history.capture().await.map_err(failure)?,
                        };
                        let continuation = owner
                            .checkpoint_continuation(&capture.session_id, mode, &guard.quiescence)
                            .await?;
                        admission = Some(guard);
                        history
                            .capture_checkpoint_snapshot(
                                request,
                                metadata,
                                Some(continuation),
                                scope.cancellation.child_token(),
                            )
                            .await
                            .map_err(failure)?
                    }
                };
                let continuation = snapshot
                    .manifest()
                    .await
                    .map_err(failure)?
                    .continuation
                    .unwrap_or(Continuation::Unavailable {
                        reason: ContinuationRejection::NotCertified,
                    });
                let file = owner.checkpoint_file(&capture.session_id).await?;
                let material = snapshot.export(file).await.map_err(failure)?;
                if recovering {
                    return publisher
                        .receipt(capture, &operation, &material.history)
                        .await
                        .map_err(failure)?
                        .map(|value| response(value, mode, continuation))
                        .ok_or_else(|| "agent_history_checkpoint_publication_not_recorded".into());
                }
                let result = publisher
                    .publish(
                        capture,
                        &operation,
                        material,
                        admission
                            .as_ref()
                            .and_then(|guard| guard.physical.as_deref()),
                        scope.cancellation.child_token(),
                    )
                    .await
                    .map(|value| response(value, mode, continuation))
                    .map_err(failure);
                drop(admission);
                result
            })
        })
        .await
    }

    pub async fn checkpoint_receipt(
        self: &Arc<Self>,
        input: CheckpointReceiptRead,
        context: Context,
    ) -> Result<CheckpointReceipt, String> {
        management(context.scope())?;
        let scope = context.scope().clone();
        self.resource_work(&scope, move |owner, scope| {
            Box::pin(async move {
                let publisher = owner.history_checkpoints();
                let (capture, mode) = requested(input.input)?;
                publisher
                    .validate_request(&capture, &input.reference)
                    .map_err(failure)?;
                let operation = context.recover(input.reference.clone())?.await?;
                let publication = if operation.is_some() {
                    let state = owner.checkpoint_state()?;
                    let history =
                        state.session_history(owner.run_owner(), capture.session_id.clone());
                    match history
                        .captured_snapshot(
                            snapshot_id(&input.reference)?,
                            scope.cancellation.child_token(),
                        )
                        .await
                        .map_err(failure)?
                    {
                        Some((_, snapshot)) => {
                            let continuation = snapshot
                                .manifest()
                                .await
                                .map_err(failure)?
                                .continuation
                                .unwrap_or(Continuation::Unavailable {
                                    reason: ContinuationRejection::NotCertified,
                                });
                            let file = owner.checkpoint_file(&capture.session_id).await?;
                            let material = snapshot.export(file).await.map_err(failure)?;
                            publisher
                                .receipt(capture, &input.reference, &material.history)
                                .await
                                .map_err(failure)?
                                .map(|value| response(value, mode, continuation))
                        }
                        None => None,
                    }
                } else {
                    None
                };
                Ok(CheckpointReceipt {
                    operation,
                    publication,
                })
            })
        })
        .await
    }
}
