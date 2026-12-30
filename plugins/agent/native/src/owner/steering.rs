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
            return Ok(self.executors.active_delivery(executor, view.run));
        }
        let executor: crate::executor::Accepted = self
            .run_content(view.run, descriptor)
            .await
            .map_err(public_error)?;
        if &executor.selection != selection {
            return Err("agent_executor_descriptor_changed".into());
        }
        Ok(self.executors.active_delivery(&executor, view.run))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "steering keeps message input, target execution, captured policy and original call authority explicit"
    )]
    pub(super) async fn steer_message(
        self: &Arc<Self>,
        unprepared: MessageInput,
        preprepared: Option<(MessageInput, std::collections::BTreeSet<String>)>,
        origin: Option<MessageOrigin>,
        from_channel: bool,
        key: &str,
        target: &RunView,
        basis: &CapturedRun,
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
        if basis.workspace.path != target.spec.workspace {
            return Ok(PreparedSend::Returned(SendResult::Rejected {
                session_id: session.into(),
                reason: SendRejection::WorkspaceUnavailable,
                skills: None,
            }));
        }
        let (mut message, required_tools) = match preprepared {
            Some(prepared) => prepared,
            None => match self
                .prepare_skills(
                    unprepared.clone(),
                    basis.language,
                    Some(basis.workspace.clone()),
                    parent,
                    self.skill_tool_names(
                        session,
                        basis,
                        basis.model.as_ref().and_then(|model| model.editing_tools),
                    )?,
                    false,
                )
                .await?
            {
                skills::Input::Ready {
                    message,
                    required_tools,
                    ..
                } => (*message, required_tools),
                skills::Input::Rejected { reason, skills } => {
                    return Ok(PreparedSend::Returned(SendResult::Rejected {
                        session_id: session.into(),
                        reason,
                        skills,
                    }));
                }
            },
        };
        // Steering replays the frozen input, not the opening Run's work delta.
        // Keep the submitted text and digest intact for history and retries.
        let delivered = if self.baka.is(session)
            && origin.is_none()
            && !from_channel
            && let Some((facts, write)) = self.with_delivered_answers(session, None, None).await?
        {
            message
                .display_text
                .get_or_insert_with(|| message.text.clone());
            message.text.push('\n');
            message
                .text
                .push_str(&MessageOrigin::WorkFactsDelta {}.prompt_header(basis.language));
            message.text.push_str(&facts);
            Some(Box::new(write))
        } else {
            None
        };
        let source = RootSourceMessage {
            message: DeliveredMessage {
                origin,
                message_id: maka_operation_id::message_id(key),
                submitted_content_digest: unprepared
                    .content_digest()
                    .map_err(|_| "agent_message_invalid")?,
                content: message,
            },
            unprepared_content: unprepared,
            submitted_placement: Placement::CurrentTurn,
            disposition: MessageDisposition::Steering,
            submitted_intent: None,
            from_channel,
        };
        let (request, contents) = self
            .freeze_request(session, source, basis, required_tools, key, parent)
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
            independent_append: false,
            delivered,
            copies: None,
            order: None,
            queue: durable_queue::PreparedEnqueue {
                session: session.into(),
                command,
                contents,
                followup: None,
            },
            completion: completion_request
                .map(|request| self.completion_statement(session, &source_message_id, request))
                .transpose()?,
            host_authority: None,
        };
        Ok(PreparedSend::Ready {
            value: super::send::QueuedSend {
                completion,
                session_id: session.into(),
                message_id: request.message_id,
            },
            statement: Box::new(statement),
        })
    }
}
