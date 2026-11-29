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

use super::send::{PreparedAgentSend, PreparedSend};
use super::*;
use crate::executor::ActiveDelivery;
use maka_agent_facts::durable::{BackendSpec, UnixMillis};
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
        configuration: &ResolvedConfiguration,
        fallback: Result<CapturedRun, String>,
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
        if configuration.workspace.path != target.spec.workspace
            || configuration.permission_basis() != target.spec.permission_basis
        {
            return Ok(PreparedSend::rejected(
                session,
                SendRejection::WorkspaceUnavailable,
            ));
        }
        // Only the original tool snapshot describes what the target can consume;
        // restoring a backend or opening MCP servers here is unnecessary.
        let tools: Vec<_> = match &target.spec.backend {
            BackendSpec::Executor { selection, .. } if selection.executor != "external" => {
                Vec::new()
            }
            _ => self
                .selection_snapshot(&self.durable, target.run, &target.spec.tool_selection)
                .await
                .map_err(public_error)?
                .definitions
                .iter()
                .map(|tool| tool.name.clone())
                .collect(),
        };
        let digest = unprepared
            .content_digest()
            .map_err(|_| "agent_message_invalid")?;
        let source = |message| RootSourceMessage {
            message: DeliveredMessage {
                origin: origin.clone(),
                message_id: format!("m_{key}"),
                submitted_content_digest: digest.clone(),
                content: message,
            },
            unprepared_content: unprepared.clone(),
            submitted_placement: Placement::CurrentTurn,
            disposition: MessageDisposition::Steering,
            submitted_intent: None,
        };
        let (active_message, active_tools) = match self
            .prepare_skills(
                unprepared.clone(),
                target.spec.language,
                Some(configuration.workspace.clone()),
                parent,
                tools,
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
        let (request, mut contents) = super::capture::freeze_steering_cut(
            &target.spec,
            source(active_message),
            active_tools,
            key,
            operation.fingerprint.clone(),
        )?;
        let on_miss = match fallback {
            Ok(basis) => {
                let input = self
                    .prepare_skills(
                        unprepared.clone(),
                        basis.language,
                        Some(basis.workspace.clone()),
                        parent,
                        self.skill_tool_names(session, &basis)?,
                    )
                    .await?;
                match input {
                    skills::Input::Ready {
                        message,
                        required_tools,
                    } => {
                        let (followup, blobs) = match self
                            .freeze_request(
                                session,
                                source(message),
                                &basis,
                                required_tools,
                                key,
                                parent,
                            )
                            .await
                        {
                            Ok(request) => request,
                            Err(error)
                                if error == "agent_workspace_unavailable"
                                    || error == "agent_workspace_binding_changed" =>
                            {
                                return Ok(PreparedSend::rejected(
                                    session,
                                    SendRejection::WorkspaceUnavailable,
                                ));
                            }
                            Err(error) => return Err(error),
                        };
                        contents.extend(blobs);
                        durable_queue::SteeringMiss::Followup {
                            request: Box::new(followup),
                        }
                    }
                    skills::Input::Rejected { .. } => durable_queue::SteeringMiss::Failed {
                        reason: "agent_skills_unavailable".into(),
                    },
                }
            }
            Err(reason) => durable_queue::SteeringMiss::Failed { reason },
        };
        let command_id = self.control_id(operation, &format!("{key}:steer_message"));
        let at = UnixMillis(now().try_into().expect("Unix milliseconds"));
        let Some(view) = self.session_run(session, target.run).await? else {
            return Err("agent_execution_unavailable".into());
        };
        // A user Stop fences new input. Natural completion is a miss: commit
        // the frozen follow-up or the failure against this same message ID.
        if view.stopped {
            return Ok(PreparedSend::rejected(session, SendRejection::TurnStopped));
        }
        let queue = self
            .durable
            .queue()
            .read(session.into())
            .await
            .map_err(|error| error.to_string())?;
        let message_id = request.message_id.clone();
        let command = durable_queue::QueueCommand {
            id: command_id,
            at,
            expected_revision: queue.revision,
            edit: durable_queue::QueueEdit::EnqueueSteering {
                on_miss,
                request: Box::new(request),
                target: durable_queue::SteeringTarget {
                    run: target.run,
                    expected_head: Head::from(&view),
                },
            },
        };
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
                .map(|request| self.completion_statement(session, &message_id, request))
                .transpose()?,
        };
        Ok(PreparedSend::Ready {
            value: SendResult::Queued {
                completion,
                session_id: session.into(),
                message_id,
                revision: queue
                    .revision
                    .checked_add(1)
                    .ok_or("agent_queue_revision_exhausted")?,
            },
            statement: Box::new(statement),
        })
    }
}
