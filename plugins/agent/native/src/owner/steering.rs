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

pub(super) struct SteeringDelivery {
    update: durable_queue::PreparedEnqueue,
    delivered: super::baka::WorkWrite,
}

impl durable_queue::SteeringUpdate for SteeringDelivery {
    fn apply(
        &self,
        db: &rusqlite::Connection,
    ) -> Result<maka_event_log::writeback::Notification, maka_event_log::StoreError> {
        use maka_event_log::writeback::Statement;
        let queued = self.update.execute(db)?;
        if !queued.changed {
            return Ok(queued.notification);
        }
        Ok(queued
            .notification
            .combine(self.delivered.execute(db)?.notification))
    }
}

pub(super) async fn steering_content(
    queue: &durable_queue::QueueStore,
    request: &durable_queue::PreparedRequest,
    reference: &maka_agent_facts::durable::ContentRef,
    delivery: Option<&SteeringDelivery>,
) -> Result<Vec<u8>, maka_event_log::StoreError> {
    if let Some(blob) = delivery.and_then(|d| {
        d.update
            .contents
            .iter()
            .find(|b| b.reference() == reference)
    }) {
        return Ok(blob.memory_bytes().expect("new steering input").to_vec());
    }
    queue
        .content(
            request.spec.session_id.clone(),
            request.id.clone(),
            reference.clone(),
        )
        .await
}

impl Owner {
    pub(super) async fn prepare_steering_delivery(
        &self,
        session: &str,
        pending: &mut durable_queue::Queue,
    ) -> Result<Option<Arc<SteeringDelivery>>, String> {
        use maka_agent_facts::input::RunInput;
        use maka_agent_state::ContentBlob;
        if !self.baka.is(session) {
            return Ok(None);
        }
        let queue = self.durable.queue();
        for entry in &mut pending.entries {
            let request = &mut entry.request;
            if !matches!(
                request.spec.trigger,
                maka_agent_facts::durable::Trigger::Message { .. }
            ) {
                continue;
            }
            let bytes = queue
                .content(session.into(), request.id.clone(), request.source.clone())
                .await
                .map_err(|e| e.to_string())?;
            let mut source: RootSourceMessage =
                serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            if source.from_channel || source.message.origin.is_some() {
                continue;
            }
            let Some((facts, delivered)) = self.with_delivered_answers(session, None, None).await?
            else {
                return Ok(None);
            };
            let input = queue
                .content(
                    session.into(),
                    request.id.clone(),
                    request.spec.input.clone(),
                )
                .await
                .map_err(|e| e.to_string())?;
            let mut input: RunInput = serde_json::from_slice(&input).map_err(|e| e.to_string())?;
            let RunInput::Message {
                content,
                source_messages,
                ..
            } = &mut input
            else {
                return Err("agent_queue_input_invalid".into());
            };
            let message = &mut source.message.content;
            if content != message {
                return Err("agent_queue_input_invalid".into());
            }
            message
                .display_text
                .get_or_insert_with(|| message.text.clone());
            message.text.push('\n');
            message
                .text
                .push_str(&MessageOrigin::WorkFactsDelta {}.prompt_header(request.spec.language));
            message.text.push_str(&facts);
            *content = message.clone();
            *source_messages = vec![source.clone()];
            let source = ContentBlob::json(&source).map_err(|e| e.to_string())?;
            let input = ContentBlob::json(&input).map_err(|e| e.to_string())?;
            request.source = source.reference().clone();
            request.spec.input = input.reference().clone();
            let update = durable_queue::PreparedEnqueue {
                session: session.into(),
                command: durable_queue::QueueCommand {
                    id: maka_agent_facts::durable::FactId::new(),
                    at: UnixMillis(now() as i64),
                    expected_revision: pending.revision,
                    edit: durable_queue::QueueEdit::Update {
                        request: Box::new(request.clone()),
                    },
                },
                contents: vec![source, input],
                followup: None,
            };
            pending.revision = pending
                .revision
                .checked_add(1)
                .ok_or("agent_queue_revision_overflow")?;
            return Ok(Some(Arc::new(SteeringDelivery { update, delivered })));
        }
        Ok(None)
    }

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
            || (!is_external_backend_spec(&target.spec.backend)
                && (!parent
                    .sandbox_floor()
                    .contains(&target.spec.permission_ceiling.sandbox)
                    .map_err(|error| error.to_string())?
                    || !parent
                        .sandbox_floor()
                        .contains(&target.spec.approval_ceiling())
                        .map_err(|error| error.to_string())?))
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
        let (message, required_tools) = match preprepared {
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
