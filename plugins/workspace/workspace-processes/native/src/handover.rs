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
use maka_agent_authority::interaction_wait;
use maka_agent_facts::interaction::{
    ClosureReason, HumanHandoverPromptKind, InteractionOutcome, InteractionRecord,
    InteractionRequest,
};
use maka_host_runtime::shell::{ShellHandle, request::require_ref};
use maka_plugin_core::shell_run::{AwaitingInput, ShellObservation};
use serde_json::json;
use std::time::Duration;

const DEFAULT_HANDOVER_TIMEOUT_MS: u64 = 180_000;
const MAX_HANDOVER_TIMEOUT_MS: u64 = 600_000;
const MAX_REASON_BYTES: usize = 512;

struct ClearHandoverOnDrop {
    handle: ShellHandle,
    token: Option<u64>,
}

impl Drop for ClearHandoverOnDrop {
    fn drop(&mut self) {
        if let Some(token) = self.token.take() {
            self.handle.clear_explicit_handover(token);
        }
    }
}

fn sanitize_reason(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    if trimmed.len() <= MAX_REASON_BYTES {
        return Some(trimmed.to_owned());
    }
    let end = trimmed.floor_char_boundary(MAX_REASON_BYTES);
    Some(trimmed[..end].trim_end().to_owned())
}

fn resolve_prompt(
    explicit: Option<String>,
    observation: &ShellObservation,
) -> Result<(String, HumanHandoverPromptKind, bool), ToolError> {
    if let Some(raw) = explicit {
        let reason = sanitize_reason(&raw)
            .ok_or_else(|| failed("Handover reason must be nonempty without control characters"))?;
        let kind = if observation.secret_input {
            HumanHandoverPromptKind::SecretPrompt
        } else {
            HumanHandoverPromptKind::ExplicitHandover
        };
        return Ok((reason, kind, true));
    }
    if observation.secret_input
        || matches!(
            observation.awaiting_input,
            Some(AwaitingInput::SecretPrompt {})
        )
    {
        return Ok((
            "Enter password or secret input in the terminal".into(),
            HumanHandoverPromptKind::SecretPrompt,
            false,
        ));
    }
    match &observation.awaiting_input {
        Some(AwaitingInput::SuspectedPrompt { prompt }) => {
            let reason = prompt
                .as_deref()
                .and_then(sanitize_reason)
                .unwrap_or_else(|| "Respond to the interactive terminal prompt".into());
            // Hold an explicit handover token so the first keystroke clearing suspected_prompt
            // does not drop awaiting_input and lock the UI terminal read-only before Enter.
            Ok((reason, HumanHandoverPromptKind::SuspectedPrompt, true))
        }
        Some(AwaitingInput::ExplicitHandover { reason }) => Ok((
            sanitize_reason(reason)
                .unwrap_or_else(|| "Complete interactive input in the terminal".into()),
            HumanHandoverPromptKind::ExplicitHandover,
            false,
        )),
        Some(AwaitingInput::SecretPrompt {}) => Ok((
            "Enter password or secret input in the terminal".into(),
            HumanHandoverPromptKind::SecretPrompt,
            false,
        )),
        None => Err(failed(
            "Provide a reason when no interactive terminal prompt is detected",
        )),
    }
}

impl Processes {
    pub(super) async fn handover(
        &self,
        value: Value,
        access: &dyn NativeCallAccess,
        cancellation: &CancellationToken,
    ) -> Result<Value, ToolError> {
        let input: Handover = serde_json::from_value(value).map_err(failed)?;
        let id = require_ref(&input.reference)?;
        let timeout_ms = input.timeout_ms.unwrap_or(DEFAULT_HANDOVER_TIMEOUT_MS);
        if timeout_ms == 0 || timeout_ms > MAX_HANDOVER_TIMEOUT_MS {
            return Err(failed(format!(
                "Handover timeout_ms must be between 1 and {MAX_HANDOVER_TIMEOUT_MS}"
            )));
        }
        let tool = access.call();
        let session = &tool.execution.session_id;
        let record = self.read_model(tool, id).await?;
        if !record.output.is_pty() {
            return Err(failed("ProcessHandover requires a PTY process ref"));
        }
        if !record.state.active() {
            return Err(failed("ProcessHandover requires an active PTY process"));
        }
        let mut handle = self
            .resources
            .get(session, id)
            .ok_or_else(|| failed("Active PTY is not available"))?;
        let initial = handle
            .latest()
            .ok_or_else(|| failed("Terminal is not ready"))?
            .map_err(worker_error)?;
        if !initial.state.active() {
            return Err(failed("ProcessHandover requires an active PTY process"));
        }
        let (reason, prompt_kind, set_explicit) = resolve_prompt(input.reason, &initial)?;
        let token = if set_explicit {
            handle.set_explicit_handover(reason.clone())
        } else {
            None
        };
        let mut clear_guard = ClearHandoverOnDrop {
            handle: handle.clone(),
            token,
        };
        let execution = access.execution();
        let request_id =
            interaction_wait::human_handover_request_id(execution, &tool.operation_id, id);
        let interaction = InteractionRecord {
            execution: execution.clone(),
            request_id: request_id.clone(),
            created_at: maka_agent_authority::now(),
            outcome: None,
            request: InteractionRequest::HumanHandover {
                tool_use_id: tool.tool_use_id(),
                process_ref: input.reference.clone(),
                reason,
                prompt_kind,
            },
        };
        let mut saw_secret = initial.secret_input;
        let observed = async {
            access
                .establish(&interaction)
                .await
                .map_err(|error| format!("Human handover publication unavailable: {error}"))?;
            let observe_pty = async {
                if let Some(Ok(latest)) = handle.latest() {
                    if !latest.state.active() || (saw_secret && !latest.secret_input) {
                        access
                            .human_handover_completed(&interaction.request_id)
                            .await
                            .map_err(|error| error.to_string())?;
                        return Ok::<_, String>(());
                    }
                    if latest.secret_input {
                        saw_secret = true;
                    }
                }
                loop {
                    match handle.changed().await {
                        Ok(next) => {
                            if !next.state.active() {
                                access
                                    .human_handover_completed(&interaction.request_id)
                                    .await
                                    .map_err(|error| error.to_string())?;
                                return Ok(());
                            }
                            if next.secret_input {
                                saw_secret = true;
                            } else if saw_secret {
                                access
                                    .human_handover_completed(&interaction.request_id)
                                    .await
                                    .map_err(|error| error.to_string())?;
                                return Ok(());
                            }
                        }
                        Err(_) => {
                            access
                                .human_handover_completed(&interaction.request_id)
                                .await
                                .map_err(|error| error.to_string())?;
                            return Ok(());
                        }
                    }
                }
            };
            let soft_timeout = async {
                tokio::time::sleep(Duration::from_millis(timeout_ms)).await;
                access
                    .human_handover_timed_out(&interaction.request_id)
                    .await
                    .map_err(|error| error.to_string())?;
                Ok::<_, String>(())
            };
            tokio::select! {
                outcome = interaction_wait::wait(access, &interaction, cancellation) => {
                    outcome.map_err(str::to_owned)
                }
                result = observe_pty => {
                    result?;
                    interaction_wait::wait(access, &interaction, cancellation)
                        .await
                        .map_err(str::to_owned)
                }
                result = soft_timeout => {
                    result?;
                    interaction_wait::wait(access, &interaction, cancellation)
                        .await
                        .map_err(str::to_owned)
                }
            }
        }
        .await;
        if let Some(token) = clear_guard.token.take() {
            handle.clear_explicit_handover_and_sync(token).await;
        }
        let outcome = match observed {
            Ok(outcome) => outcome,
            Err(error) => match interaction_wait::withdraw(access, &interaction).await {
                Ok(Some(outcome)) => outcome,
                Ok(None) => return Err(failed(error)),
                Err(cleanup) => return Err(ToolError::CleanupUnconfirmed(cleanup.into())),
            },
        };
        if cancellation.is_cancelled() {
            return Err(failed("Human handover cancelled"));
        }
        let latest = self.read_model(tool, id).await?;
        let control_held_by_user = self.has_active_controller(session, &input.reference);
        let mut snapshot = self.project(tool, latest, false).await?;
        match outcome {
            InteractionOutcome::HumanHandoverCompleted { .. } => {
                let message = if control_held_by_user {
                    "Human terminal input completed, but the user's terminal controller is still attached; read output with ProcessRead and wait until the user releases control before sending ProcessInput."
                } else {
                    "Human terminal input completed; continue working with the PTY."
                };
                snapshot["handover"] = json!({
                    "status": "completed",
                    "requestId": request_id,
                    "controlHeldByUser": control_held_by_user,
                    "message": message
                });
                Ok(snapshot)
            }
            InteractionOutcome::Closure {
                reason: ClosureReason::TimedOut,
                ..
            } => {
                snapshot["handover"] = json!({
                    "status": "handover_timed_out",
                    "requestId": request_id,
                    "controlHeldByUser": control_held_by_user,
                    "message": "Human handover timed out; the PTY process is still running and preserved. Continue with other independent steps or suspend cleanly until the user can respond."
                });
                Ok(snapshot)
            }
            InteractionOutcome::Closure {
                reason: ClosureReason::ProducerCancelled,
                ..
            } => {
                snapshot["handover"] = json!({
                    "status": "cancelled",
                    "requestId": request_id,
                    "controlHeldByUser": control_held_by_user,
                    "message": "Human cancelled the terminal handover request; the PTY process is still running."
                });
                Ok(snapshot)
            }
            InteractionOutcome::Closure { .. } => {
                Err(failed("Human handover closed before completion"))
            }
            _ => Err(failed("Unexpected human handover outcome")),
        }
    }
}
