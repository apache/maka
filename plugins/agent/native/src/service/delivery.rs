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
use maka_agent_facts::{
    durable::*, model::ModelPart, operation::recorded_settlement, tool_call::ToolSettlement,
};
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

pub(super) type DispatchedTool = (String, Option<maka_agent_facts::display::Text>);

pub(super) async fn dispatched_tool(
    history: &maka_agent_state::session_history::SessionHistory,
    cut: &maka_agent_state::session_history::HistoryCut,
    run: RunId,
    tool: &ToolKey,
) -> Result<Option<DispatchedTool>, String> {
    if let Some(state) = history
        .projected_tool_at(cut, run, tool.clone())
        .await
        .map_err(|e| e.to_string())?
    {
        let title = state
            .decision
            .as_ref()
            .and_then(|decision| decision.display().title.as_deref())
            .map(|title| maka_agent_facts::display::Text::plain(title.to_owned()));
        return Ok(Some((state.call.name, title)));
    }
    // Run advanced past `cut` concurrently; read only this tool's indexed facts within `cut`.
    let use_id = tool_id(run, tool);
    let mut after = 0;
    let mut name = None;
    let mut title = None;
    loop {
        let page = history
            .tool_page(cut, &use_id, after, 32)
            .await
            .map_err(|e| e.to_string())?;
        for item in page.items {
            match item.recorded.fact {
                Fact::ModelObserved {
                    attempt,
                    part: ModelPart::ToolCall { call },
                    ..
                } if attempt == tool.attempt && call.id == tool.call => {
                    name = Some(call.name);
                }
                Fact::ToolDecided {
                    tool: decided,
                    decision,
                } if decided == *tool => {
                    title = decision
                        .display()
                        .title
                        .as_deref()
                        .map(|text| maka_agent_facts::display::Text::plain(text.to_owned()));
                }
                _ => {}
            }
        }
        match page.next {
            Some(next) => after = next,
            None => break,
        }
    }
    Ok(name.map(|name| (name, title)))
}
pub(super) fn project(
    item: &HistoryItem,
    turn_id: String,
    external_settlement: Option<ToolSettlement>,
    dispatched: Option<DispatchedTool>,
    foreground_model: bool,
    run_stopped: bool,
) -> Result<Delivery, String> {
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
        } => {
            if !foreground_model {
                DeliveryFact::TranscriptChanged
            } else {
                DeliveryFact::StepEnded {
                    step_id: item.scope.step.ok_or("agent_history_step_missing")?,
                    attempt_id: *attempt,
                    completed: diagnostic.is_none(),
                    interrupted: false,
                }
            }
        }
        Fact::ModelInterrupted { attempt, .. } => {
            if !foreground_model {
                DeliveryFact::TranscriptChanged
            } else {
                DeliveryFact::StepEnded {
                    step_id: item.scope.step.ok_or("agent_history_step_missing")?,
                    attempt_id: *attempt,
                    completed: false,
                    interrupted: !run_stopped,
                }
            }
        }
        Fact::ModelTransportSelected {
            attempt,
            phase: maka_agent_facts::model::retry_transport::RetryTransportPhase::Fallback,
        } => DeliveryFact::TransportFallback {
            step_id: item.scope.step.ok_or("agent_history_step_missing")?,
            attempt_id: *attempt,
        },
        Fact::StopRequested { .. }
        | Fact::RiskAdjudicated {
            scope: maka_agent_facts::durable::RiskActionScope::RunCancellation,
            ..
        } => DeliveryFact::StopRequested,
        Fact::ToolDecided {
            tool,
            decision: ToolDecision::Rejected { .. },
        }
        | Fact::ToolPreventedBeforeHostAdmission { tool, .. } => DeliveryFact::ToolRejected {
            tool_use_id: tool_id(run, tool),
        },
        Fact::ToolAdmitted { tool } => match dispatched {
            Some((name, title)) => DeliveryFact::ToolDispatched {
                tool_use_id: tool_id(run, tool),
                name,
                title,
            },
            None => DeliveryFact::TranscriptChanged,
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
                    settlement: external_settlement
                        .ok_or("agent_history_external_return_metadata_missing")?,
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
            stale = false;
            if after < cut.through_sequence {
                let page = history
                    .page(&cut, after, 32)
                    .await
                    .map_err(|e| e.to_string())?;
                preview.committed(&page.items);
                let mut events: Vec<Delivery> = Vec::with_capacity(page.items.len());
                for item in page.items {
                    let run = item.recorded.run;
                    let turn_id = match events.last() {
                        Some(event) if event.run_id == run => event.turn_id.clone(),
                        _ => {
                            let source =
                                history.run_source(run).await.map_err(|e| e.to_string())?;
                            source.spec.turn_id
                        }
                    };
                    let external_settlement = if matches!(
                        item.recorded.fact,
                        Fact::ExternalEffect {
                            event:
                                maka_agent_facts::external_effects::ExternalEffectEvent::Returned { .. }
                        }
                    ) {
                        Some(
                            history
                                .tool_result_metadata(&cut, item.sequence)
                                .await
                                .map_err(|e| e.to_string())?
                                .and_then(|metadata| metadata.external_settlement)
                                .ok_or("agent_history_external_return_metadata_missing")?,
                        )
                    } else {
                        None
                    };
                    let dispatched = if let Fact::ToolAdmitted { tool } = &item.recorded.fact {
                        dispatched_tool(&history, &cut, run, tool).await?
                    } else {
                        None
                    };
                    let foreground_model = if matches!(
                        item.recorded.fact,
                        Fact::ModelClosed { .. } | Fact::ModelInterrupted { .. }
                    ) {
                        let step = item.scope.step.ok_or("agent_history_step_missing")?;
                        let (request, _) = history
                            .request_preparation(&cut, run, step)
                            .await
                            .map_err(|e| e.to_string())?;
                        request.accounting.purpose == maka_agent_facts::context::ModelPurpose::Main
                    } else {
                        true
                    };
                    let run_stopped = if foreground_model
                        && matches!(item.recorded.fact, Fact::ModelInterrupted { .. })
                    {
                        history
                            .run_stopped_at(&cut, run)
                            .await
                            .map_err(|e| e.to_string())?
                    } else {
                        false
                    };
                    events.push(project(
                        &item,
                        turn_id,
                        external_settlement,
                        dispatched,
                        foreground_model,
                        run_stopped,
                    )?);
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
        display::Text,
        durable::{
            ContentRef, FactId, ModelAttemptId, RecordedFact, SCHEMA_VERSION, ToolDecision,
            ToolDisplay, UnixMillis,
        },
        tools::ToolSemantics,
    };
    use maka_agent_state::session_history::HistoryScope;

    fn history_item(run: RunId, sequence: u64, fact: Fact) -> HistoryItem {
        HistoryItem {
            sequence,
            admission_sequence: 1,
            scope: HistoryScope {
                step: None,
                attempt: None,
            },
            recorded: RecordedFact {
                schema_version: SCHEMA_VERSION,
                id: FactId::new(),
                run,
                revision: sequence,
                at: UnixMillis(sequence as i64),
                fact,
            },
        }
    }

    #[test]
    fn project_tool_admitted_emits_tool_dispatched_and_preserves_approved_decision_transcript_changed()
     {
        let run = RunId::new();
        let tool = ToolKey {
            attempt: ModelAttemptId::new(),
            call: "call-1".into(),
        };
        let admitted = history_item(run, 12, Fact::ToolAdmitted { tool: tool.clone() });

        let dispatched = project(
            &admitted,
            "turn-1".into(),
            None,
            Some(("Shell".into(), Some(Text::plain("Run cargo test")))),
            true,
            false,
        )
        .expect("project ToolAdmitted with display");
        match dispatched.fact {
            DeliveryFact::ToolDispatched {
                tool_use_id,
                name,
                title,
            } => {
                assert_eq!(tool_use_id, tool_id(run, &tool));
                assert_eq!(name, "Shell");
                assert_eq!(title, Some(Text::plain("Run cargo test")));
            }
            _ => panic!("expected DeliveryFact::ToolDispatched"),
        }

        let fallback = project(&admitted, "turn-1".into(), None, None, true, false)
            .expect("project ToolAdmitted without folded call metadata");
        assert!(matches!(fallback.fact, DeliveryFact::TranscriptChanged));

        let decided = history_item(
            run,
            11,
            Fact::ToolDecided {
                tool,
                decision: ToolDecision::Approved {
                    input: ContentRef {
                        digest: "sha256:00".into(),
                        bytes: 2,
                    },
                    resources: Vec::new(),
                    approval: None,
                    display: ToolDisplay {
                        title: Some("Run cargo test".into()),
                        presentation: Some("maka.workspace.Shell@1/Shell".into()),
                    },
                    semantics: ToolSemantics::Parallel,
                },
            },
        );
        let decision_delivery = project(&decided, "turn-1".into(), None, None, true, false)
            .expect("project ToolDecided Approved");
        assert!(matches!(
            decision_delivery.fact,
            DeliveryFact::TranscriptChanged
        ));
    }

    #[test]
    fn project_recovery_and_stop_facts_respect_foreground_and_stop_state() {
        use maka_agent_facts::{
            durable::{BlockerId, RiskActionScope, RiskDecision, StopRequester},
            model::retry_transport::RetryTransportPhase::Fallback,
        };
        let (run, step, attempt) = (RunId::new(), StepId::new(), ModelAttemptId::new());
        let proj = |seq, fact, fg, stopped| {
            let mut item = history_item(run, seq, fact);
            item.scope.step = Some(step);
            project(&item, "t".into(), None, None, fg, stopped)
                .unwrap()
                .fact
        };
        let intr = || Fact::ModelInterrupted {
            attempt,
            diagnostic: "ws".into(),
        };
        assert!(matches!(
            proj(20, intr(), true, false),
            DeliveryFact::StepEnded {
                completed: false,
                interrupted: true,
                ..
            }
        ));
        assert!(matches!(
            proj(20, intr(), true, true),
            DeliveryFact::StepEnded {
                completed: false,
                interrupted: false,
                ..
            }
        ));
        assert!(matches!(
            proj(20, intr(), false, false),
            DeliveryFact::TranscriptChanged
        ));
        assert!(matches!(
            proj(
                21,
                Fact::ModelTransportSelected {
                    attempt,
                    phase: Fallback,
                },
                true,
                false,
            ),
            DeliveryFact::TransportFallback { step_id, attempt_id }
                if step_id == step && attempt_id == attempt
        ));
        let stop = Fact::StopRequested {
            diagnostic: "u".into(),
            requester: StopRequester::User,
        };
        let cancel = Fact::RiskAdjudicated {
            blocker: BlockerId::new(),
            decision: RiskDecision::CancelBlockedRun {
                diagnostic: "c".into(),
            },
            scope: RiskActionScope::RunCancellation,
        };
        assert!(matches!(
            proj(22, stop, true, false),
            DeliveryFact::StopRequested
        ));
        assert!(matches!(
            proj(23, cancel, true, false),
            DeliveryFact::StopRequested
        ));
    }
}
