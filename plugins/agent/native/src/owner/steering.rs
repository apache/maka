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

use super::send::{CaptureError, PinCapture, PreparedAgentSend, PreparedSend};
use super::*;
use crate::executor::ActiveDelivery;
use maka_agent_facts::{
    durable::{BackendSpec, UnixMillis},
    memory::MemoryAdmission,
};
use maka_agent_state::{Head, fold::RunView, queue as durable_queue};

impl Owner {
    pub(super) async fn active_delivery(
        &self,
        view: &maka_agent_state::fold::RunView,
    ) -> Result<ActiveDelivery, String> {
        let BackendSpec::Executor {
            selection,
            descriptor,
        } = &view.spec.backend
        else {
            return Ok(ActiveDelivery::Steer);
        };
        if let Some(control) = self.runs.state().await.controls.get(&view.spec.session_id)
            && control.execution.run_id == view.run
            && let Some(executor) = &control.basis.executor
        {
            return Ok(self.executors.active_delivery(executor));
        }
        let executor: crate::executor::Accepted = self
            .run_content(view.run, descriptor)
            .await
            .map_err(public_error)?;
        if &executor.selection != selection {
            return Err("agent_executor_descriptor_changed".into());
        }
        Ok(self.executors.active_delivery(&executor))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "steering keeps message input, target execution, captured policy and original call authority explicit"
    )]
    pub(super) async fn steer_message(
        self: &Arc<Self>,
        unprepared: MessageInput,
        origin: Option<MessageOrigin>,
        key: &str,
        target: &RunView,
        backend: Option<BackendPreference>,
        memory_admission: MemoryAdmission,
        operation: &maka_plugin_core::operation::RecoveryRef,
        parent: &maka_capabilities::call::Scope,
        completion_request: Option<completions::CompletionRequest>,
    ) -> Result<PreparedSend, String> {
        let session = target.spec.session_id.as_str();
        self.require_execution_spec(&target.spec).await?;
        if target.spec.owner != self.run_owner()
            || !parent
                .sandbox_floor()
                .contains(&target.spec.permission_ceiling.sandbox)
                .map_err(|error| error.to_string())?
            || !parent
                .sandbox_floor()
                .contains(&target.spec.approval_ceiling())
                .map_err(|error| error.to_string())?
        {
            return Err("agent_steering_isolation_unavailable".into());
        }
        let current = self.mutable_session(session).await?;
        if current.archived {
            return Err("agent_session_configuration_changed".into());
        }
        if current.configuration.workspace.path != target.spec.workspace
            || workspace::validate(
                &self.workspace_roots,
                &current.configuration.workspace,
                &self.managed_worktrees,
            )
            .await
            .is_err()
        {
            return Ok(PreparedSend::Returned(SendResult::Rejected {
                session_id: session.into(),
                reason: SendRejection::WorkspaceUnavailable,
                skills: None,
            }));
        }
        let live_basis = self
            .runs
            .state()
            .await
            .controls
            .get(session)
            .filter(|control| control.execution.run_id == target.run)
            .map(|control| Arc::clone(&control.basis));
        let active_basis = match live_basis {
            Some(basis) => basis,
            None => Arc::new(
                self.restored_data(target)
                    .await
                    .map_err(|error| public_error(error.cause))?
                    .0,
            ),
        };
        let (message, required_tools) = match self
            .prepare_skills(
                unprepared.clone(),
                active_basis.language,
                Some(active_basis.workspace.clone()),
                parent,
                self.skill_tool_names(
                    session,
                    &active_basis,
                    active_basis
                        .model
                        .as_ref()
                        .and_then(|model| model.editing_tools),
                )?,
            )
            .await?
        {
            skills::Input::Ready {
                message,
                required_tools,
            } => (message, required_tools),
            skills::Input::Rejected { reason, skills } => {
                return Ok(PreparedSend::Returned(SendResult::Rejected {
                    session_id: session.into(),
                    reason,
                    skills,
                }));
            }
        };
        let source = RootSourceMessage {
            message: DeliveredMessage {
                origin,
                message_id: format!("m_{key}"),
                submitted_content_digest: unprepared
                    .content_digest()
                    .map_err(|_| "agent_message_invalid")?,
                content: message,
            },
            unprepared_content: unprepared,
            submitted_placement: Placement::CurrentTurn,
            disposition: MessageDisposition::Steering,
            submitted_intent: None,
        };
        // A steering cut takes only the message; the frozen spec is for a
        // later run if the target terminates before consuming it.
        let mut basis = match self
            .capture_current_run(
                session,
                backend,
                operation.fingerprint.clone(),
                PinCapture::Queued,
                parent,
            )
            .await
        {
            Ok(basis) => {
                if basis.workspace != active_basis.workspace
                    || basis.binding != active_basis.binding
                {
                    return Err("agent_workspace_binding_changed".into());
                }
                basis
            }
            // Steering an already accepted run does not require a usable next-turn model.
            Err(CaptureError::ModelUnavailable | CaptureError::AuthenticationRequired) => {
                let mut basis = (*active_basis).clone();
                basis.fingerprint = operation.fingerprint.clone();
                basis.background = None;
                basis.background_kind = BackgroundKind::Interactive;
                basis.background_sandbox_ceiling = None;
                basis.memory = None;
                basis
            }
            Err(error) => return Err(error.into()),
        };
        basis.memory_admission = memory_admission;
        let (request, contents) = self
            .freeze_request(
                session,
                source,
                &basis,
                required_tools,
                key,
                operation,
                parent,
            )
            .await?;
        let command_id = self.control_id(operation, &format!("{key}:steer_message"));
        let at = UnixMillis(now().try_into().expect("Unix milliseconds"));
        let Some(view) = self.session_run(session, target.run).await? else {
            return Err("agent_execution_unavailable".into());
        };
        if view.stopped || view.terminal.is_some() {
            return Ok(PreparedSend::Returned(SendResult::Rejected {
                session_id: session.into(),
                reason: SendRejection::TurnStopped,
                skills: None,
            }));
        }
        let queue = self
            .durable
            .queue()
            .read(session.into())
            .await
            .map_err(|error| error.to_string())?;
        let command = durable_queue::QueueCommand {
            id: command_id,
            at,
            expected_revision: queue.revision,
            edit: durable_queue::QueueEdit::Enqueue {
                request: Box::new(request.clone()),
                placement: durable_queue::Placement::Steering {
                    run: target.run,
                    expected_head: Head::from(&view),
                },
            },
        };
        let source_message_id = request.message_id.clone();
        let completion = completion_request
            .as_ref()
            .map(|_| CompletionRegistration::Registered);
        let statement = PreparedAgentSend {
            order: None,
            queue: durable_queue::PreparedEnqueue {
                session: session.into(),
                command,
                contents,
                followup: None,
                work_fence: None,
            },
            completion: completion_request
                .map(|request| self.completion_statement(session, &source_message_id, request))
                .transpose()?,
        };
        Ok(PreparedSend::Ready {
            value: SendResult::Queued {
                completion,
                session_id: session.into(),
                message_id: request.message_id,
                revision: queue
                    .revision
                    .checked_add(1)
                    .ok_or("agent_queue_revision_exhausted")?,
            },
            statement: Box::new(statement),
        })
    }
}
