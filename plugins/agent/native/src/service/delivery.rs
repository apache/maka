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

//! Disposable UI notifications from canonical facts. No execution state lives here.
use super::{encode, history, preview};
use crate::{contract::*, owner::Owner};
use maka_agent_facts::{durable::*, model::ModelPart, tool_call::ToolSettlement};
use maka_agent_state::session_history::HistoryItem;
use maka_host_runtime::application::Context;
use std::sync::Arc;

pub(super) fn tool_id(run: RunId, tool: &ToolKey) -> String {
    maka_agent_facts::tool_call::tool_use_id(run, &format!("{}:{}", tool.attempt, tool.call))
}

pub(super) fn executor_tool_id(run: RunId, task: ExternalTaskId, id: &str) -> String {
    maka_agent_facts::tool_call::tool_use_id(run, &format!("{task}:{id}"))
}

pub(crate) fn executor_tool_display(
    name: &str,
    input: &serde_json::Value,
) -> (
    Option<maka_agent_facts::display::Text>,
    Option<maka_agent_ports::session::history::ExternalToolTarget>,
) {
    use crate::tools::title::Kind;
    use maka_agent_facts::display::Text;
    use maka_agent_ports::session::history::ExternalToolTarget;
    let string = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| input[*key].as_str().filter(|text| !text.is_empty()))
    };
    let preview = |text: &str| {
        let mut chars = text.chars();
        let mut value: String = chars
            .by_ref()
            .take(4096)
            .filter(|&ch| !ch.is_control() || ch == '\n' || ch == '\t')
            .collect();
        if chars.next().is_some() {
            value.push('…');
        }
        value
    };
    let summary =
        string(&["toolSummary", "description", "Description"]).and_then(Text::single_line);
    let file_kind = match name {
        "read_file" | "view_file" | "Read" => Some(Kind::Read),
        "write_file" | "write_to_file" | "Write" => Some(Kind::Write),
        "Edit"
        | "MultiEdit"
        | "replace_file_content"
        | "multi_replace_file_content"
        | "fileChange" => Some(Kind::Edit),
        "apply_patch" => Some(Kind::Patch),
        "list_dir" => Some(Kind::List),
        "Glob" | "find_by_name" => Some(Kind::Glob),
        _ => None,
    };
    match (name, file_kind) {
        ("run_command" | "Bash" | "commandExecution" | "shell" | "execute", _) => {
            let command = string(&["command", "CommandLine"]);
            (
                summary.or_else(|| command.and_then(Text::single_line)),
                command.map(|command| ExternalToolTarget::Command {
                    command: preview(command),
                    cwd: string(&["cwd", "Cwd"]).map(preview),
                }),
            )
        }
        (_, Some(kind)) => {
            let path = string(&[
                "path",
                "Path",
                "AbsolutePath",
                "TargetFile",
                "file_path",
                "DirectoryPath",
                "SearchDirectory",
                "pattern",
            ])
            .or_else(|| {
                input["changes"]
                    .as_array()
                    .filter(|changes| changes.len() == 1)
                    .and_then(|changes| changes[0]["path"].as_str())
            });
            (
                summary.or_else(|| path.and_then(|path| kind.render_target(path, false))),
                path.map(|path| ExternalToolTarget::File {
                    path: preview(path),
                }),
            )
        }
        ("Grep" | "grep_search" | "WebSearch" | "webSearch" | "search_web", _) => {
            let query = string(&["query", "pattern", "Query", "RegexPattern"]);
            (
                summary.or_else(|| query.and_then(Text::single_line)),
                query.map(|query| ExternalToolTarget::Search {
                    query: preview(query),
                }),
            )
        }
        _ => (summary, None),
    }
}

pub(super) fn recorded_settlement(
    reply: &maka_agent_facts::operation::RecordedOperationReply,
) -> Option<ToolSettlement> {
    use maka_plugin_core::operation::{OperationOutcome, Receipt};
    if !maka_agent_facts::operation::has_recorded_settlement(reply) {
        return None;
    }
    Some(match &reply.receipt {
        Receipt::Recorded {
            outcome: OperationOutcome::Returned { result },
            ..
        } => {
            if result.is_error() {
                ToolSettlement::Failed
            } else {
                ToolSettlement::Returned
            }
        }
        Receipt::Recorded {
            outcome: OperationOutcome::NotExecuted { .. },
            ..
        } => ToolSettlement::Rejected,
        _ => ToolSettlement::Unknown,
    })
}

pub(super) fn project(item: &HistoryItem, turn_id: String) -> Result<Delivery, String> {
    let run = item.recorded.run;
    let fact = match &item.recorded.fact {
        Fact::RunAdmitted { .. } => DeliveryFact::Opened,
        Fact::ModelObserved {
            attempt,
            index,
            part,
            ..
        } => {
            let step = item.scope.step.ok_or("agent_history_step_missing")?;
            match part {
                ModelPart::ToolCall { call } => DeliveryFact::ToolInputReady {
                    tool_use_id: tool_id(
                        run,
                        &ToolKey {
                            attempt: *attempt,
                            call: call.id.clone(),
                        },
                    ),
                    step_id: step,
                    attempt_id: *attempt,
                    name: call.name.clone(),
                    provider_executed: call.provider_executed,
                },
                ModelPart::ToolResult { id, is_error, .. } => DeliveryFact::ProviderToolResult {
                    tool_use_id: tool_id(
                        run,
                        &ToolKey {
                            attempt: *attempt,
                            call: id.clone(),
                        },
                    ),
                    is_error: *is_error,
                },
                _ => DeliveryFact::PartCommitted {
                    step_id: step,
                    attempt_id: *attempt,
                    message_id: item.recorded.id.to_string(),
                    ordinal: *index,
                },
            }
        }
        Fact::ModelClosed {
            attempt,
            diagnostic,
            ..
        } => DeliveryFact::StepEnded {
            step_id: item.scope.step.ok_or("agent_history_step_missing")?,
            attempt_id: *attempt,
            completed: diagnostic.is_none(),
        },
        Fact::ModelInterrupted { attempt, .. } => DeliveryFact::StepEnded {
            step_id: item.scope.step.ok_or("agent_history_step_missing")?,
            attempt_id: *attempt,
            completed: false,
        },
        Fact::ToolDecided {
            tool,
            decision: ToolDecision::Rejected { .. },
        }
        | Fact::ToolPreventedBeforeHostAdmission { tool, .. } => DeliveryFact::ToolRejected {
            tool_use_id: tool_id(run, tool),
        },
        Fact::OperationObserved { tool, reply } => match recorded_settlement(reply) {
            Some(settlement) => DeliveryFact::ToolSettled {
                tool_use_id: tool_id(run, tool),
                settlement,
            },
            None => DeliveryFact::TranscriptChanged,
        },
        Fact::LocalToolReturned {
            tool, settlement, ..
        } => DeliveryFact::ToolSettled {
            tool_use_id: tool_id(run, tool),
            settlement: *settlement,
        },
        Fact::ToolResultAccepted {
            tool,
            outcome: AcceptedResult::Failed,
            ..
        } => DeliveryFact::ToolSettled {
            tool_use_id: tool_id(run, tool),
            settlement: ToolSettlement::Failed,
        },
        Fact::ExternalTaskObserved { task, output, .. } => {
            use maka_agent_facts::executor::Output;
            match output {
                Output::OutputDelta { message_id, .. }
                | Output::ThinkingDelta { message_id, .. } => DeliveryFact::ExecutorTextChanged {
                    message_id: maka_agent_facts::executor::message_id(run, *task, message_id),
                    thinking: matches!(output, Output::ThinkingDelta { .. }),
                },
                Output::ToolStart {
                    tool_call_id,
                    name,
                    input,
                } => DeliveryFact::ExecutorToolStart {
                    tool_use_id: executor_tool_id(run, *task, tool_call_id),
                    name: name.clone(),
                    title: executor_tool_display(name, input).0,
                },
                Output::ToolResult {
                    tool_call_id,
                    is_error,
                    ..
                } => DeliveryFact::ExecutorToolResult {
                    tool_use_id: executor_tool_id(run, *task, tool_call_id),
                    is_error: *is_error,
                },
                _ => DeliveryFact::TranscriptChanged,
            }
        }
        Fact::ExternalEffect { event } => {
            use maka_agent_facts::external_effects::ExternalEffectEvent;
            let key = event.key();
            let tool_use_id = maka_agent_facts::tool_call::tool_use_id(
                run,
                &format!("external:{}:{}", key.task, key.operation),
            );
            match event {
                ExternalEffectEvent::Rejected { .. } => DeliveryFact::ToolRejected { tool_use_id },
                ExternalEffectEvent::Returned { .. } => DeliveryFact::ToolSettled {
                    tool_use_id,
                    settlement: ToolSettlement::Returned,
                },
                ExternalEffectEvent::Observed { observation, .. }
                    if maka_agent_facts::tool_output::ended_unknown_diagnostic(observation)
                        .is_some() =>
                {
                    DeliveryFact::ToolSettled {
                        tool_use_id,
                        settlement: ToolSettlement::Unknown,
                    }
                }
                _ => DeliveryFact::TranscriptChanged,
            }
        }
        Fact::RunTerminated { terminal, .. } => DeliveryFact::Ended {
            failed: *terminal != Terminal::Completed,
        },
        // History supplies complete output; this is only invalidation metadata.
        _ => DeliveryFact::TranscriptChanged,
    };
    Ok(Delivery {
        sequence: item.sequence,
        run_id: run,
        turn_id,
        fact,
    })
}

pub(super) async fn watch(
    owner: &Arc<Owner>,
    input: Watch,
    context: &Context,
) -> Result<serde_json::Value, String> {
    let mut changes = owner
        .store
        .subscribe_session(&input.session_id)
        .map_err(|error| error.to_string())?;
    history::authorize(owner, context.scope(), &input.session_id).await?;
    let rooms = history::scoped_state(owner, context.scope())?.rooms(owner.run_owner());
    if rooms
        .exists(&input.session_id)
        .await
        .map_err(|error| error.to_string())?
    {
        return watch_room(owner, &rooms, changes, input, context).await;
    }
    let history = history::open(owner, context.scope(), &input.session_id).await?;
    let mut preview = preview::Delivery::new(owner.preview_epoch());
    let mut after = input.after;
    let mut queue_delivered = None;
    let mut interactions_delivered = None;
    let mut apps_delivered = None;
    let mut stale = true;
    loop {
        let mut reader = owner.preview_reader(&input.session_id).await;
        if reader
            .as_ref()
            .is_some_and(|reader| reader.has_changed().is_err())
        {
            reader = None;
        }
        let current = reader
            .as_mut()
            .and_then(|reader| reader.borrow_and_update().clone());
        let new_attempt = current.as_ref().is_some_and(|cut| !preview.matches(cut));
        preview.current(current.clone());
        stale |= new_attempt;
        if stale {
            changes.borrow_and_update();
            history::authorize(owner, context.scope(), &input.session_id).await?;
            let cut = history.capture().await.map_err(|e| e.to_string())?;
            if after > cut.through_sequence {
                return Err("agent_cursor_invalid".into());
            }
            if let Some(current) = current.as_ref().filter(|_| new_attempt) {
                let committed = history
                    .preview_evidence(&cut, &current.binding)
                    .await
                    .map_err(|e| e.to_string())?;
                preview.committed(&committed);
            }
            let queue = encode(owner.queue(&input.session_id).await?)?;
            if queue_delivered.as_ref() != Some(&queue) {
                queue_delivered = Some(queue.clone());
                context
                    .emit(serde_json::json!({"kind":"queue","queue":queue}))
                    .await?;
            }
            let pending = owner.pending_interactions(&input.session_id).await?;
            if interactions_delivered.as_ref() != Some(&pending) {
                context
                    .emit(encode(DeliveryPage::Interactions {
                        pending: pending.clone(),
                    })?)
                    .await?;
                interactions_delivered = Some(pending);
            }
            let apps = owner.computer_apps(&input.session_id).await?;
            if apps_delivered.as_ref() != Some(&apps) {
                context
                    .emit(encode(DeliveryPage::ComputerApps { apps: apps.clone() })?)
                    .await?;
                apps_delivered = Some(apps);
            }
            stale = false;
            if after < cut.through_sequence {
                let page = history
                    .page(&cut, after, 32)
                    .await
                    .map_err(|e| e.to_string())?;
                preview.committed(&page.items);
                let mut events = Vec::with_capacity(page.items.len());
                for item in page.items {
                    let source = history
                        .run_source(item.recorded.run)
                        .await
                        .map_err(|e| e.to_string())?;
                    events.push(project(&item, source.spec.turn_id)?);
                }
                after = page.next.unwrap_or(cut.through_sequence);
                stale = page.next.is_some();
                history::authorize(owner, context.scope(), &input.session_id).await?;
                context
                    .emit(encode(DeliveryPage::Events {
                        through: cut.through_sequence,
                        next_after: after,
                        events,
                    })?)
                    .await?;
            }
        }
        let mut ready = stale;
        if let Some(page) = preview.next(after)? {
            history::authorize(owner, context.scope(), &input.session_id).await?;
            context
                .emit(encode(DeliveryPage::Preview { page })?)
                .await?;
            ready = true;
        }
        tokio::select! {
            biased;
            _ = context.scope().cancellation.cancelled() => return Err("agent_observation_cancelled".into()),
            changed = changes.changed() => { changed.map_err(|_| "agent_observation_closed")?; stale = true; },
            () = std::future::ready(()), if ready => {},
            _ = async {
                match reader.as_mut() {
                    Some(reader) => { let _ = reader.changed().await; },
                    None => std::future::pending::<()>().await,
                }
            } => {},
        }
    }
}

async fn watch_room(
    owner: &Owner,
    rooms: &maka_agent_state::room::RoomStore,
    mut changes: maka_event_log::SessionSubscription,
    input: Watch,
    context: &Context,
) -> Result<serde_json::Value, String> {
    use futures_util::{StreamExt, stream::FuturesUnordered};

    let mut delivered: Option<(u64, u64)> = None;
    let mut roster_changed = true;
    let mut members = Vec::new();
    loop {
        if roster_changed {
            changes.borrow_and_update();
        }
        history::authorize(owner, context.scope(), &input.session_id).await?;
        if roster_changed {
            members = rooms
                .watch_members(&input.session_id)
                .await
                .map_err(|error| error.to_string())?
                .into_iter()
                .map(|id| owner.store.subscribe_session(&id))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| error.to_string())?;
            roster_changed = false;
        }
        // A new member can commit while the roster is being installed. Read the
        // watermark only after every member's receiver is in place.
        for member in &mut members {
            member.borrow_and_update();
        }
        let watermark = rooms
            .watch_watermark(&input.session_id)
            .await
            .map_err(|error| error.to_string())?;
        let (through, revision) = watermark;
        if input.after > through {
            return Err("agent_cursor_invalid".into());
        }
        if delivered != Some(watermark) {
            history::authorize(owner, context.scope(), &input.session_id).await?;
            context
                .emit(encode(DeliveryPage::Room { through, revision })?)
                .await?;
            delivered = Some(watermark);
        }
        let mut member_changes: FuturesUnordered<_> = members
            .iter_mut()
            .map(maka_event_log::SessionSubscription::changed)
            .collect();
        tokio::select! {
            biased;
            _ = context.scope().cancellation.cancelled() => return Err("agent_observation_cancelled".into()),
            changed = changes.changed() => {
                changed.map_err(|_| "agent_observation_closed")?;
                roster_changed = true;
            },
            changed = member_changes.next(), if !member_changes.is_empty() => {
                changed.expect("room has watched members").map_err(|_| "agent_observation_closed")?;
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::{
        durable::{
            ContentRef, ExternalTaskId, FactId, RecordedFact, RunId, SCHEMA_VERSION, UnixMillis,
        },
        external_effects::{ExternalEffectEvent, ExternalEffectKey},
    };
    use maka_agent_state::session_history::HistoryScope;
    use uuid::Uuid;

    fn item_for(run: RunId, fact: Fact) -> HistoryItem {
        HistoryItem {
            sequence: 42,
            admission_sequence: 1,
            scope: HistoryScope {
                step: None,
                attempt: None,
            },
            recorded: RecordedFact {
                schema_version: SCHEMA_VERSION,
                id: FactId::new(),
                run,
                revision: 2,
                at: UnixMillis(1),
                fact,
            },
        }
    }

    #[test]
    fn external_effect_settlement_emits_matching_tool_use_id() {
        let run = RunId::new();
        let key = ExternalEffectKey {
            task: ExternalTaskId::new(),
            operation: Uuid::new_v4(),
        };
        let expected = maka_agent_facts::tool_call::tool_use_id(
            run,
            &format!("external:{}:{}", key.task, key.operation),
        );
        let returned = project(
            &item_for(
                run,
                Fact::ExternalEffect {
                    event: ExternalEffectEvent::Returned {
                        key,
                        output: ContentRef {
                            digest: "a".repeat(64),
                            bytes: 2,
                        },
                        finish_turn: false,
                    },
                },
            ),
            "turn-1".into(),
        )
        .unwrap();
        assert!(matches!(
            returned.fact,
            DeliveryFact::ToolSettled {
                tool_use_id,
                settlement: ToolSettlement::Returned,
            } if tool_use_id == expected
        ));

        let rejected = project(
            &item_for(
                run,
                Fact::ExternalEffect {
                    event: ExternalEffectEvent::Rejected {
                        key,
                        rejection_kind: maka_agent_facts::tool_call::RejectionKind::PolicyDenied,
                        diagnostic: "denied".into(),
                    },
                },
            ),
            "turn-1".into(),
        )
        .unwrap();
        assert!(matches!(
            rejected.fact,
            DeliveryFact::ToolRejected { tool_use_id } if tool_use_id == expected
        ));
    }
}
