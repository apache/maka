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

//! Modular local-speech Cascade execution branch.
//!
//! Runs as a sibling to `connection::run()` on the shared `(Setup, Receiver<Input>, Sender<Event>)`
//! boundary inside the existing `Call` + `driver::drive` shell. Local audio capture, VAD, ASR,
//! and TTS live on Desktop/Workbench; only finalized text, speakable clauses, tool actions, and
//! playout receipts cross this boundary.

use super::Owner;
use maka_agent_api::contract::RealtimeStart;
use maka_agent_engine::ModelSource;
use maka_agent_facts::{
    configuration::ModelSelection,
    context::ModelOperation,
    language::Language,
    model::{
        ModelEvent, ModelToolCall, TextKind, ToolInput,
        prompt::{AssistantPart, Message, Prompt, ToolOutput, ToolResult},
    },
};
use maka_model::{
    ModelRequest, ToolChoiceMode, ToolDefinition,
    duplex::{
        ActionRequest, ActivityHint, CallSpeaker, Context, Event, Input, Output, Playback, Playout,
        Setup, TranscriptEvent, bootstrap_text,
    },
};
use serde_json::Value;
use std::{
    collections::{HashMap, VecDeque},
    future::Future,
    pin::Pin,
    sync::Arc,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const MIN_STRONG_CLAUSE_CHARS: usize = 4;
const SOFT_CLAUSE_CHARS: usize = 16;
const MAX_CLAUSE_CHARS: usize = 160;
const MAX_BACKGROUND_UPDATES: usize = 8;
/// Maximum wait for a superseded turn's `Playback::Interrupted` receipt before launching the
/// next turn's LLM call. Once this deadline expires, waiting turns are marked timed out so they
/// never block future turns, while remaining boundedly eligible for late-receipt reconciliation.
const SETTLE_PLAYOUT_WAIT: std::time::Duration = std::time::Duration::from_millis(500);
/// Upper bound on retained `SettlingTurn` entries awaiting late playout receipts so repeated
/// interruptions with missing receipts can never grow unboundedly.
const MAX_SETTLING_TURNS: usize = 16;

/// Resolved explicit text model selection from `Connections` for Cascade mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CascadeSelection {
    pub connection_id: String,
    pub model_id: String,
}

/// Validates that Cascade has an explicit connection and text model from `Connections`.
/// Never silently falls back to the global chat default or spawns an external CLI.
pub(crate) fn resolve_selection(config: &RealtimeStart) -> Result<CascadeSelection, String> {
    let connection_id = config
        .connection_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Choose a text model connection".to_owned())?
        .to_owned();
    let model_id = config
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Choose a text model".to_owned())?
        .to_owned();
    Ok(CascadeSelection {
        connection_id,
        model_id,
    })
}

pub(crate) async fn resolve_configured_limit(owner: &Owner, config: &RealtimeStart) -> Option<u32> {
    let selection = resolve_selection(config).ok()?;
    let material = owner
        .configuration
        .observe_enabled_connection(selection.connection_id)
        .await
        .ok()??;
    let snapshot = owner.catalog.snapshot.read().await.clone().ok()?;
    super::connection::configured_context_limit_from_row(
        &material.connection,
        &snapshot,
        &selection.model_id,
    )
}

pub(crate) type BrainStream = mpsc::Receiver<Result<ModelEvent, String>>;

pub(crate) trait CascadeBrain: Send + Sync {
    fn stream(
        &self,
        messages: Vec<Message>,
        tools: Vec<Arc<ToolDefinition>>,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<BrainStream, String>> + Send + '_>>;
}

struct OwnerModelBrain {
    owner: Arc<Owner>,
    selection: CascadeSelection,
    session_id: String,
    language: Language,
}

impl OwnerModelBrain {
    async fn select_source(&self) -> Result<crate::model::Source, String> {
        crate::model::Source::select(
            self.owner.configuration.clone(),
            self.owner.catalog.clone(),
            self.owner.credentials_clone(),
            ModelSelection {
                host_root_id: None,
                service_tier: None,
                connection_id: self.selection.connection_id.clone(),
                model_id: self.selection.model_id.clone(),
            },
            None,
            self.session_id.clone(),
            self.owner.source_revision_clone(),
        )
        .await
        .map_err(|error| error.to_string())
    }

    async fn probe(&self) -> Result<(), String> {
        let source = self.select_source().await?;
        let _prepared = source.capture().await.map_err(|error| error.to_string())?;
        Ok(())
    }
}

impl CascadeBrain for OwnerModelBrain {
    fn stream(
        &self,
        messages: Vec<Message>,
        tools: Vec<Arc<ToolDefinition>>,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<BrainStream, String>> + Send + '_>> {
        Box::pin(async move {
            let source = self.select_source().await?;
            let prepared = source.capture().await.map_err(|error| error.to_string())?;
            let request = ModelRequest {
                operation: ModelOperation::Inference,
                language: self.language,
                provider: prepared.provider,
                prompt: Prompt::from_messages(messages),
                tools,
                tool_choice: ToolChoiceMode::Auto,
                provider_options: Value::Object(Default::default()),
                max_output_tokens: None,
            };
            let mut model_stream = self
                .owner
                .model_executor()
                .stream_in_conversation(request, cancel.clone(), None)
                .await
                .map_err(|error| error.to_string())?;
            let (tx, rx) = mpsc::channel(32);
            tokio::spawn(async move {
                while let Some(item) = model_stream.next().await {
                    if cancel.is_cancelled() {
                        break;
                    }
                    match item {
                        Ok(emission) => {
                            if tx.send(Ok(emission.event)).await.is_err() {
                                break;
                            }
                        }
                        Err(maka_model::ModelError::Cancelled) => break,
                        Err(error) => {
                            let _ = tx.send(Err(error.to_string())).await;
                            break;
                        }
                    }
                }
                let _ = model_stream.cancel_and_wait().await;
            });
            Ok(rx)
        })
    }
}

/// Incremental punctuation/clause splitter for streaming text-to-speech synthesis.
/// Never inserts hardcoded filler phrases and avoids splitting inside decimals or identifiers.
#[derive(Default)]
pub(crate) struct ClauseChunker {
    buffer: String,
}

impl ClauseChunker {
    pub(crate) fn push(&mut self, delta: &str) -> Vec<String> {
        self.buffer.push_str(delta);
        let mut emitted = Vec::new();
        while let Some(split_at) = self.find_split_boundary() {
            let rest = self.buffer.split_off(split_at);
            let clause = std::mem::replace(&mut self.buffer, rest);
            let trimmed = clause.trim();
            if !trimmed.is_empty() {
                emitted.push(trimmed.to_owned());
            }
        }
        emitted
    }

    pub(crate) fn flush(&mut self) -> Option<String> {
        let trimmed = self.buffer.trim().to_owned();
        self.buffer.clear();
        (!trimmed.is_empty()).then_some(trimmed)
    }

    fn find_split_boundary(&self) -> Option<usize> {
        let chars: Vec<(usize, char)> = self.buffer.char_indices().collect();
        let mut non_ws = 0usize;
        for idx in 0..chars.len() {
            let (byte_pos, ch) = chars[idx];
            if !ch.is_whitespace() {
                non_ws += 1;
            }
            let next = chars.get(idx + 1).map(|&(_, c)| c);
            let end_byte = byte_pos + ch.len_utf8();

            let is_strong = match ch {
                '。' | '！' | '？' | '\n' => true,
                '.' | '!' | '?' => match next {
                    Some(n) => {
                        n.is_whitespace() || matches!(n, '"' | '\'' | ')' | ']' | '”' | '’' | '）')
                    }
                    None => false,
                },
                _ => false,
            };
            if is_strong && non_ws >= MIN_STRONG_CLAUSE_CHARS {
                return Some(end_byte);
            }

            let is_soft = match ch {
                '，' | '；' | '：' | '、' => true,
                ',' | ';' | ':' => next.is_some_and(char::is_whitespace),
                _ => false,
            };
            if is_soft && non_ws >= SOFT_CLAUSE_CHARS {
                return Some(end_byte);
            }
        }

        if chars.len() >= MAX_CLAUSE_CHARS {
            // Prefer splitting at the last whitespace within the window.
            if let Some(&(pos, ch)) = chars[..MAX_CLAUSE_CHARS]
                .iter()
                .rev()
                .find(|(_, c)| c.is_whitespace())
            {
                return Some(pos + ch.len_utf8());
            }
            let (pos, ch) = chars[MAX_CLAUSE_CHARS - 1];
            return Some(pos + ch.len_utf8());
        }
        None
    }
}

fn join_clauses(existing: &mut String, piece: &str) {
    let piece = piece.trim();
    if piece.is_empty() {
        return;
    }
    if existing.is_empty() {
        existing.push_str(piece);
        return;
    }
    let needs_space = existing.chars().last().is_some_and(|c| {
        c.is_ascii_alphanumeric() || matches!(c, '.' | '!' | '?' | ',' | ';' | ':')
    }) && piece
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric());
    if needs_space {
        existing.push(' ');
    }
    existing.push_str(piece);
}

/// Fallback spoken-prefix estimator when an interrupted playout receipt provides `through_ms`
/// without a client-side word-boundary `aligned_prefix`.
fn fallback_aligned_prefix(clause: &str, through_ms: u64) -> String {
    if through_ms == 0 || clause.trim().is_empty() {
        return String::new();
    }
    // Conservative average speech rate fallback (~180 ms/CJK char, ~65 ms/ASCII char).
    let estimated_total_ms: u64 = clause
        .chars()
        .map(|c| {
            if c.is_whitespace() {
                30
            } else if c.is_ascii() {
                65
            } else {
                180
            }
        })
        .sum::<u64>()
        .max(200);
    if through_ms >= estimated_total_ms {
        return clause.trim().to_owned();
    }
    let ratio = (through_ms as f64 / estimated_total_ms as f64).clamp(0.0, 1.0);
    let total_chars = clause.chars().count();
    let target_chars = ((total_chars as f64) * ratio).floor() as usize;
    if target_chars == 0 {
        return String::new();
    }
    let byte_end = clause
        .char_indices()
        .nth(target_chars)
        .map(|(idx, _)| idx)
        .unwrap_or(clause.len());
    let slice = &clause[..byte_end];
    // Snap back to whitespace if cutting mid-ASCII-word.
    let ends_mid_ascii_word = clause[byte_end..]
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric())
        && slice
            .chars()
            .last()
            .is_some_and(|c| c.is_ascii_alphanumeric());
    let snapped = if ends_mid_ascii_word {
        slice
            .rfind(char::is_whitespace)
            .map(|idx| &slice[..idx])
            .unwrap_or(slice)
    } else {
        slice
    };
    snapped.trim().to_owned()
}

struct PendingClause {
    output: Output,
    text: String,
}

struct ActiveGeneration {
    cancel: CancellationToken,
    stream: BrainStream,
    part_kinds: HashMap<String, TextKind>,
    chunker: ClauseChunker,
    streamed_text: String,
    step_tool_calls: Vec<ModelToolCall>,
}

struct PendingToolBatch {
    calls: Vec<ModelToolCall>,
    results: HashMap<String, (String, bool)>,
    turn_id: u64,
}

impl PendingToolBatch {
    fn is_complete(&self) -> bool {
        self.calls
            .iter()
            .all(|call| self.results.contains_key(&call.id))
    }

    fn format_background_summary(&self) -> String {
        let mut lines = Vec::with_capacity(self.calls.len());
        for call in &self.calls {
            let (text, is_error) = self
                .results
                .get(&call.id)
                .map(|(t, err)| (t.as_str(), *err))
                .unwrap_or(("Tool did not return a result", true));
            let status = if is_error { "error" } else { "ok" };
            lines.push(format!(
                "[Completed tool] {}({}) -> {}: {}",
                call.name, call.id, status, text
            ));
        }
        lines.join("\n")
    }

    fn into_messages(mut self) -> (Message, Message) {
        let assistant_parts: Vec<AssistantPart> = self
            .calls
            .iter()
            .map(|call| AssistantPart::ToolCall {
                tool_call_id: call.id.clone(),
                tool_name: call.name.clone(),
                input: call.input.clone(),
                provider_executed: call.provider_executed.then_some(true),
                provider_options: call.provider_options.clone(),
            })
            .collect();
        let tool_results: Vec<ToolResult> = self
            .calls
            .iter()
            .map(|call| {
                let (text, is_error) = self
                    .results
                    .remove(&call.id)
                    .unwrap_or_else(|| ("Tool did not return a result".into(), true));
                let output = if is_error {
                    ToolOutput::ErrorText(text)
                } else {
                    ToolOutput::Text(text)
                };
                match Message::tool(call.id.clone(), call.name.clone(), output) {
                    Message::Tool { mut content, .. } => content.remove(0),
                    _ => unreachable!(),
                }
            })
            .collect();
        (
            Message::Assistant {
                content: assistant_parts,
                provider_options: None,
            },
            Message::Tool {
                content: tool_results,
                provider_options: None,
            },
        )
    }
}

struct ActiveTurn {
    turn_id: u64,
    next_clause: u64,
    generation: Option<ActiveGeneration>,
    pending_clauses: VecDeque<PendingClause>,
    confirmed_text: String,
    interrupted: bool,
    generation_done: bool,
    speech_cancelled: bool,
    finalized: bool,
}

impl ActiveTurn {
    fn new(turn_id: u64) -> Self {
        Self {
            turn_id,
            next_clause: 0,
            generation: None,
            pending_clauses: VecDeque::new(),
            confirmed_text: String::new(),
            interrupted: false,
            generation_done: false,
            speech_cancelled: false,
            finalized: false,
        }
    }

    fn cancel_generation(&mut self) {
        if let Some(active_gen) = self.generation.take() {
            active_gen.cancel.cancel();
        }
    }

    fn next_output(&mut self) -> (String, Output) {
        let clause = self.next_clause;
        self.next_clause += 1;
        let tag = format!("{}:{clause}", self.turn_id);
        (format!("b:{tag}"), Output::Stream(tag))
    }
}

fn tool_arguments(input: &ToolInput) -> Value {
    match input {
        ToolInput::Json(value) => value.clone(),
        ToolInput::InvalidJson { raw } => Value::String(raw.clone()),
    }
}

pub(crate) async fn run(
    owner: &Arc<Owner>,
    config: &RealtimeStart,
    setup: Setup,
    language: Language,
    input: mpsc::Receiver<Input>,
    events: mpsc::Sender<Event>,
    stop: CancellationToken,
) -> Result<(), String> {
    let selection = resolve_selection(config)?;
    let session_id = if config.test {
        "cascade-probe".to_owned()
    } else {
        owner.require_work_baka().await?
    };
    let brain = OwnerModelBrain {
        owner: Arc::clone(owner),
        selection,
        session_id,
        language,
    };
    if config.test {
        brain.probe().await?;
        let _ = events.send(Event::ActivityHint(ActivityHint::Ready)).await;
        let mut input = input;
        tokio::select! {
            _ = stop.cancelled() => {}
            _ = input.recv() => {}
        }
        let _ = events.send(Event::Closed("probe_done".into())).await;
        return Ok(());
    }
    run_with_brain(&brain, setup, input, events, stop).await
}

pub(crate) async fn run_with_brain(
    brain: &dyn CascadeBrain,
    setup: Setup,
    mut input: mpsc::Receiver<Input>,
    events: mpsc::Sender<Event>,
    stop: CancellationToken,
) -> Result<(), String> {
    let mut system = setup.system.clone();
    let boot = bootstrap_text(&setup.bootstrap);
    if !boot.is_empty() {
        if !system.is_empty() {
            system.push_str("\n\n");
        }
        system.push_str(&boot);
    }
    let system_message = Message::System {
        content: system,
        provider_options: None,
    };
    let tools: Vec<Arc<ToolDefinition>> = setup.tools.into_iter().map(Arc::new).collect();
    let interrupt = setup.interrupt;

    let mut history: Vec<Message> = Vec::new();
    let mut pending_background: VecDeque<String> = VecDeque::new();
    let mut next_turn: u64 = 1;
    let mut active_turn: Option<ActiveTurn> = None;
    let mut settling_turns: VecDeque<SettlingTurn> = VecDeque::new();
    let mut deferred_generation: Option<(ActiveTurn, tokio::time::Instant)> = None;
    let mut pending_tool_batches: Vec<PendingToolBatch> = Vec::new();

    if events
        .send(Event::ActivityHint(ActivityHint::Ready))
        .await
        .is_err()
    {
        return Ok(());
    }

    let result: Result<(), String> = async {
        loop {
            let has_generation = active_turn
                .as_ref()
                .is_some_and(|turn| turn.generation.is_some());
            let settle_deadline = deferred_generation.as_ref().map(|(_, deadline)| *deadline);

            tokio::select! {
                biased;
                _ = stop.cancelled() => {
                    flush_settling_turns(&mut settling_turns, &mut history, &events).await?;
                    if let Some(mut turn) = active_turn.take() {
                        turn.cancel_generation();
                        finalize_turn_if_needed(&mut turn, &mut history, &events).await?;
                    }
                    break;
                }
                _ = async {
                    match settle_deadline {
                        Some(deadline) => tokio::time::sleep_until(deadline).await,
                        None => std::future::pending().await,
                    }
                }, if settle_deadline.is_some() => {
                    // Mark timed-out turns so they never stall subsequent turns with another
                    // 500 ms wait, while keeping them boundedly eligible if a delayed real
                    // `Interrupted + aligned_prefix` receipt arrives later.
                    for settling in settling_turns.iter_mut() {
                        settling.settle_timed_out = true;
                    }
                    if let Some((mut turn, _)) = deferred_generation.take() {
                        start_generation(
                            brain,
                            &system_message,
                            &history,
                            &tools,
                            &stop,
                            &mut turn,
                        )
                        .await?;
                        active_turn = Some(turn);
                    }
                }
                cmd = input.recv() => {
                    match cmd {
                        None | Some(Input::Close) => {
                            flush_settling_turns(&mut settling_turns, &mut history, &events).await?;
                            if let Some(mut turn) = active_turn.take() {
                                turn.cancel_generation();
                                finalize_turn_if_needed(&mut turn, &mut history, &events).await?;
                            }
                            break;
                        }
                        Some(Input::Media(_)) => {
                            // Cascade handles audio locally on Desktop/Workbench; raw media frames are ignored.
                        }
                        Some(Input::CancelSpeech) => {
                            // Speech barge-in cancels active LLM generation and TTS only.
                            // Never mutates `interrupt` (reserved for physical Esc tool cancellation).
                            // Always emit `Event::StopAudio` unconditionally so the client's FIFO
                            // `pending_stop_acks` barrier always clears cleanly.
                            deferred_generation = None;
                            let mut cleared_caption_turn_id = None;
                            if let Some(turn) = active_turn.as_mut() {
                                turn.speech_cancelled = true;
                                turn.cancel_generation();
                                if turn.pending_clauses.is_empty() {
                                    turn.generation_done = true;
                                    cleared_caption_turn_id = Some(turn.turn_id);
                                }
                            }
                            let _ = events.send(Event::StopAudio).await;
                            if let Some(turn_id) = cleared_caption_turn_id {
                                let _ = events
                                    .send(Event::Transcript(TranscriptEvent::Updated {
                                        id: format!("b:{turn_id}"),
                                        speaker: CallSpeaker::Baka,
                                        text: String::new(),
                                    }))
                                    .await;
                                if let Some(mut turn) = active_turn.take() {
                                    finalize_turn_if_needed(&mut turn, &mut history, &events)
                                        .await?;
                                }
                            }
                        }
                        Some(Input::UserUtterance { text, start_ms }) => {
                            let trimmed = text.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            begin_user_turn(
                                trimmed,
                                Some(start_ms),
                                &mut next_turn,
                                &mut active_turn,
                                &mut settling_turns,
                                &mut deferred_generation,
                                &mut pending_background,
                                &mut history,
                                brain,
                                &system_message,
                                &tools,
                                &stop,
                                &events,
                            )
                            .await?;
                        }
                        Some(Input::Playout(report)) => {
                            handle_playout(
                                report,
                                &mut settling_turns,
                                &mut active_turn,
                                &mut history,
                                &events,
                            )
                            .await?;
                            if !has_active_settling_turns(&settling_turns)
                                && let Some((mut turn, _)) = deferred_generation.take()
                            {
                                start_generation(
                                    brain,
                                    &system_message,
                                    &history,
                                    &tools,
                                    &stop,
                                    &mut turn,
                                )
                                .await?;
                                active_turn = Some(turn);
                            }
                        }
                        Some(Input::Context(Context::Background(text))) => {
                            push_background_update(&mut pending_background, text);
                        }
                        Some(Input::Context(Context::UserText(text))) => {
                            // Typed live-call text input is already persisted as a User
                            // CallUtterance by driver::drive before reaching this branch.
                            let trimmed = text.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            begin_user_turn(
                                trimmed,
                                None,
                                &mut next_turn,
                                &mut active_turn,
                                &mut settling_turns,
                                &mut deferred_generation,
                                &mut pending_background,
                                &mut history,
                                brain,
                                &system_message,
                                &tools,
                                &stop,
                                &events,
                            )
                            .await?;
                        }
                        Some(Input::Context(Context::ToolResult {
                            id,
                            text,
                            is_error,
                            background,
                        })) => {
                            if let Some(bg) = background {
                                push_background_update(&mut pending_background, bg);
                            }
                            if let Some(pos) = pending_tool_batches
                                .iter()
                                .position(|batch| batch.calls.iter().any(|c| c.id == id))
                            {
                                pending_tool_batches[pos]
                                    .results
                                    .insert(id, (text, is_error));
                                if pending_tool_batches[pos].is_complete() {
                                    let batch = pending_tool_batches.remove(pos);
                                    let batch_turn_id = batch.turn_id;
                                    let belongs_to_active = active_turn
                                        .as_ref()
                                        .is_some_and(|t| t.turn_id == batch_turn_id);
                                    if belongs_to_active {
                                        let (assistant_msg, tool_msg) = batch.into_messages();
                                        history.push(assistant_msg);
                                        history.push(tool_msg);
                                        let turn = active_turn.as_mut().unwrap();
                                        if !turn.speech_cancelled && !turn.interrupted {
                                            start_generation(
                                                brain,
                                                &system_message,
                                                &history,
                                                &tools,
                                                &stop,
                                                turn,
                                            )
                                            .await?;
                                        } else {
                                            turn.generation_done = true;
                                            if turn.pending_clauses.is_empty() {
                                                finalize_turn_if_needed(turn, &mut history, &events)
                                                    .await?;
                                                active_turn = None;
                                            }
                                        }
                                    } else {
                                        // Late cross-turn tool result: route via background context
                                        // so history never accumulates consecutive Assistant turns.
                                        push_background_update(
                                            &mut pending_background,
                                            batch.format_background_summary(),
                                        );
                                    }
                                }
                            }
                        }
                        Some(Input::Context(
                            Context::UserEndpoint { .. }
                            | Context::Thinking { .. }
                            | Context::Commentary { .. },
                        )) => {}
                    }
                }
                model_item = async {
                    match active_turn
                        .as_mut()
                        .and_then(|turn| turn.generation.as_mut())
                    {
                        Some(active_gen) => active_gen.stream.recv().await,
                        None => std::future::pending().await,
                    }
                }, if has_generation => {
                    match model_item {
                        Some(Ok(event)) => {
                            handle_model_event(
                                event,
                                &mut active_turn,
                                &mut pending_tool_batches,
                                &mut history,
                                &interrupt,
                                &events,
                            )
                            .await?;
                        }
                        Some(Err(error)) => {
                            if let Some(turn) = active_turn.as_mut() {
                                turn.cancel_generation();
                                turn.generation_done = true;
                            }
                            return Err(error);
                        }
                        None => {
                            finish_generation_step(
                                &mut active_turn,
                                &mut pending_tool_batches,
                                &mut history,
                                &interrupt,
                                &events,
                            )
                            .await?;
                        }
                    }
                }
            }
        }
        Ok(())
    }
    .await;

    let close_reason = match &result {
        Ok(()) => "closed".to_owned(),
        Err(err) => err.clone(),
    };
    let _ = events.send(Event::Closed(close_reason)).await;
    result
}

async fn start_generation(
    brain: &dyn CascadeBrain,
    system_message: &Message,
    history: &[Message],
    tools: &[Arc<ToolDefinition>],
    stop: &CancellationToken,
    turn: &mut ActiveTurn,
) -> Result<(), String> {
    let mut messages = Vec::with_capacity(history.len() + 1);
    messages.push(system_message.clone());
    messages.extend(history.iter().cloned());
    let cancel = stop.child_token();
    let stream = brain
        .stream(messages, tools.to_vec(), cancel.clone())
        .await?;
    turn.generation = Some(ActiveGeneration {
        cancel,
        stream,
        part_kinds: HashMap::new(),
        chunker: ClauseChunker::default(),
        streamed_text: String::new(),
        step_tool_calls: Vec::new(),
    });
    Ok(())
}

async fn emit_clause(
    turn: &mut ActiveTurn,
    clause_text: String,
    events: &mpsc::Sender<Event>,
) -> Result<(), String> {
    let trimmed = clause_text.trim();
    if trimmed.is_empty() || turn.speech_cancelled || turn.interrupted {
        return Ok(());
    }
    let (id, output) = turn.next_output();
    turn.pending_clauses.push_back(PendingClause {
        output: output.clone(),
        text: trimmed.to_owned(),
    });
    events
        .send(Event::SpeakClause {
            id: id.clone(),
            output: output.clone(),
            text: trimmed.to_owned(),
        })
        .await
        .map_err(|_| "cascade_event_channel_closed".to_owned())?;
    events
        .send(Event::ActivityHint(ActivityHint::AwaitPlayout {
            id,
            output,
        }))
        .await
        .map_err(|_| "cascade_event_channel_closed".to_owned())?;
    Ok(())
}

async fn handle_model_event(
    event: ModelEvent,
    active_turn: &mut Option<ActiveTurn>,
    pending_tool_batches: &mut Vec<PendingToolBatch>,
    history: &mut Vec<Message>,
    interrupt: &tokio::sync::watch::Sender<u64>,
    events: &mpsc::Sender<Event>,
) -> Result<(), String> {
    let Some(turn) = active_turn.as_mut() else {
        return Ok(());
    };
    match event {
        ModelEvent::PartStarted { id, text_kind, .. } => {
            if let Some(active_gen) = turn.generation.as_mut() {
                active_gen.part_kinds.insert(id, text_kind);
            }
        }
        ModelEvent::PartDelta { id, text, .. } => {
            let (clauses, caption) = {
                let Some(active_gen) = turn.generation.as_mut() else {
                    return Ok(());
                };
                if active_gen.part_kinds.get(&id).copied() == Some(TextKind::Thinking) {
                    return Ok(());
                }
                active_gen.streamed_text.push_str(&text);
                let clauses = active_gen.chunker.push(&text);
                (clauses, active_gen.streamed_text.clone())
            };
            events
                .send(Event::Transcript(TranscriptEvent::Updated {
                    id: format!("b:{}", turn.turn_id),
                    speaker: CallSpeaker::Baka,
                    text: caption,
                }))
                .await
                .map_err(|_| "cascade_event_channel_closed".to_owned())?;
            for clause in clauses {
                emit_clause(turn, clause, events).await?;
            }
        }
        ModelEvent::ToolCall(call) => {
            let flushed = turn
                .generation
                .as_mut()
                .and_then(|active_gen| active_gen.chunker.flush());
            if let Some(clause) = flushed {
                emit_clause(turn, clause, events).await?;
            }
            if let Some(active_gen) = turn.generation.as_mut() {
                active_gen.step_tool_calls.push(call);
            }
        }
        ModelEvent::Finished { .. } => {
            finish_generation_step(
                active_turn,
                pending_tool_batches,
                history,
                interrupt,
                events,
            )
            .await?;
        }
        _ => {}
    }
    Ok(())
}

async fn finish_generation_step(
    active_turn: &mut Option<ActiveTurn>,
    pending_tool_batches: &mut Vec<PendingToolBatch>,
    history: &mut Vec<Message>,
    interrupt: &tokio::sync::watch::Sender<u64>,
    events: &mpsc::Sender<Event>,
) -> Result<(), String> {
    let Some(turn) = active_turn.as_mut() else {
        return Ok(());
    };
    let Some(mut active_gen) = turn.generation.take() else {
        return Ok(());
    };
    if let Some(clause) = active_gen.chunker.flush() {
        emit_clause(turn, clause, events).await?;
    }
    if !active_gen.step_tool_calls.is_empty() && !turn.speech_cancelled && !turn.interrupted {
        let received_interrupt = *interrupt.borrow();
        let calls = active_gen.step_tool_calls;
        for call in &calls {
            events
                .send(Event::Action(ActionRequest::ToolCall {
                    interrupt: received_interrupt,
                    id: call.id.clone(),
                    name: call.name.clone(),
                    arguments: tool_arguments(&call.input),
                }))
                .await
                .map_err(|_| "cascade_event_channel_closed".to_owned())?;
        }
        pending_tool_batches.push(PendingToolBatch {
            calls,
            results: HashMap::new(),
            turn_id: turn.turn_id,
        });
        return Ok(());
    }
    turn.generation_done = true;
    if turn.pending_clauses.is_empty() {
        finalize_turn_if_needed(turn, history, events).await?;
        *active_turn = None;
    }
    Ok(())
}

struct SettlingTurn {
    turn: ActiveTurn,
    history_insert_idx: usize,
    settle_timed_out: bool,
}

fn has_active_settling_turns(settling_turns: &VecDeque<SettlingTurn>) -> bool {
    settling_turns.iter().any(|s| !s.settle_timed_out)
}

async fn prune_excess_settling_turns(
    settling_turns: &mut VecDeque<SettlingTurn>,
    history: &mut Vec<Message>,
    events: &mpsc::Sender<Event>,
) -> Result<(), String> {
    while settling_turns.len() > MAX_SETTLING_TURNS {
        let evict_idx = settling_turns
            .iter()
            .position(|s| s.settle_timed_out)
            .unwrap_or(0);
        let mut evicted = settling_turns.remove(evict_idx).unwrap();
        evicted.turn.pending_clauses.clear();
        let inserted = finalize_turn_at_index(
            &mut evicted.turn,
            history,
            evicted.history_insert_idx,
            events,
        )
        .await?;
        if inserted {
            for later in settling_turns.iter_mut() {
                if later.history_insert_idx >= evicted.history_insert_idx {
                    later.history_insert_idx += 1;
                }
            }
        }
    }
    Ok(())
}

fn push_background_update(pending_background: &mut VecDeque<String>, text: String) {
    let trimmed = text.trim();
    if !trimmed.is_empty() {
        if pending_background.len() >= MAX_BACKGROUND_UPDATES {
            pending_background.pop_front();
        }
        pending_background.push_back(trimmed.to_owned());
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Shared user-turn start path for spoken utterances and typed text"
)]
async fn begin_user_turn(
    trimmed: &str,
    spoken_start_ms: Option<u64>,
    next_turn: &mut u64,
    active_turn: &mut Option<ActiveTurn>,
    settling_turns: &mut VecDeque<SettlingTurn>,
    deferred_generation: &mut Option<(ActiveTurn, tokio::time::Instant)>,
    pending_background: &mut VecDeque<String>,
    history: &mut Vec<Message>,
    brain: &dyn CascadeBrain,
    system_message: &Message,
    tools: &[Arc<ToolDefinition>],
    stop: &CancellationToken,
    events: &mpsc::Sender<Event>,
) -> Result<(), String> {
    if let Some(mut previous) = active_turn.take() {
        previous.cancel_generation();
        previous.generation_done = true;
        if previous.pending_clauses.is_empty() {
            if !previous.confirmed_text.is_empty() {
                previous.interrupted = true;
            }
            finalize_turn_if_needed(&mut previous, history, events).await?;
        } else {
            // Keep pending_clauses intact until PlaybackQueue reports Interrupted + aligned_prefix.
            if !previous.speech_cancelled {
                previous.speech_cancelled = true;
                let _ = events.send(Event::StopAudio).await;
            }
            previous.interrupted = true;
            settling_turns.push_back(SettlingTurn {
                turn: previous,
                history_insert_idx: history.len(),
                settle_timed_out: false,
            });
            prune_excess_settling_turns(settling_turns, history, events).await?;
        }
    }

    let turn_id = *next_turn;
    *next_turn += 1;

    if let Some(start_ms) = spoken_start_ms {
        events
            .send(Event::Transcript(TranscriptEvent::Finalized {
                id: format!("u:{turn_id}"),
                speaker: CallSpeaker::User,
                start_ms: Some(start_ms),
                text: trimmed.to_owned(),
                interrupted: false,
            }))
            .await
            .map_err(|_| "cascade_event_channel_closed".to_owned())?;
    }

    let mut user_content = String::new();
    if !pending_background.is_empty() {
        user_content.push_str("[Background Updates]\n");
        for update in pending_background.drain(..) {
            user_content.push_str(&update);
            user_content.push('\n');
        }
        user_content.push('\n');
    }
    user_content.push_str(trimmed);
    history.push(Message::user(user_content));

    let mut turn = ActiveTurn::new(turn_id);
    if !has_active_settling_turns(settling_turns) {
        *deferred_generation = None;
        start_generation(brain, system_message, history, tools, stop, &mut turn).await?;
        *active_turn = Some(turn);
    } else {
        // Defer LLM dispatch briefly so PlaybackQueue's Interrupted + aligned_prefix lands first.
        // Preserve any already-armed deadline so rapid back-to-back utterances do not extend it.
        let deadline = deferred_generation
            .as_ref()
            .map(|(_, existing)| *existing)
            .unwrap_or_else(|| tokio::time::Instant::now() + SETTLE_PLAYOUT_WAIT);
        *deferred_generation = Some((turn, deadline));
    }
    Ok(())
}

async fn flush_settling_turns(
    settling_turns: &mut VecDeque<SettlingTurn>,
    history: &mut Vec<Message>,
    events: &mpsc::Sender<Event>,
) -> Result<(), String> {
    while let Some(mut settling) = settling_turns.pop_front() {
        settling.turn.pending_clauses.clear();
        let inserted = finalize_turn_at_index(
            &mut settling.turn,
            history,
            settling.history_insert_idx,
            events,
        )
        .await?;
        if inserted {
            for later in settling_turns.iter_mut() {
                if later.history_insert_idx >= settling.history_insert_idx {
                    later.history_insert_idx += 1;
                }
            }
        }
    }
    Ok(())
}

async fn handle_playout(
    report: Playout,
    settling_turns: &mut VecDeque<SettlingTurn>,
    active_turn: &mut Option<ActiveTurn>,
    history: &mut Vec<Message>,
    events: &mpsc::Sender<Event>,
) -> Result<(), String> {
    if report.state == Playback::Progress {
        return Ok(());
    }

    // Check superseded settling turns first so interrupted prefixes still settle cleanly.
    if let Some(settling_idx) = settling_turns.iter().position(|s| {
        s.turn
            .pending_clauses
            .iter()
            .any(|clause| clause.output == report.output)
    }) {
        let settling = &mut settling_turns[settling_idx];
        let pos = settling
            .turn
            .pending_clauses
            .iter()
            .position(|clause| clause.output == report.output)
            .unwrap();
        let settled_now = apply_playout_to_turn(&mut settling.turn, pos, report);
        if settled_now {
            let mut done = settling_turns.remove(settling_idx).unwrap();
            let inserted =
                finalize_turn_at_index(&mut done.turn, history, done.history_insert_idx, events)
                    .await?;
            if inserted {
                for later in settling_turns.iter_mut() {
                    if later.history_insert_idx >= done.history_insert_idx {
                        later.history_insert_idx += 1;
                    }
                }
            }
        }
        return Ok(());
    }

    let Some(turn) = active_turn.as_mut() else {
        return Ok(());
    };
    let Some(pos) = turn
        .pending_clauses
        .iter()
        .position(|clause| clause.output == report.output)
    else {
        // Stale or already-dropped clause receipt.
        return Ok(());
    };

    if apply_playout_to_turn(turn, pos, report) {
        finalize_turn_if_needed(turn, history, events).await?;
        *active_turn = None;
    }
    Ok(())
}

/// Applies a single `Playout` receipt to `turn`. Returns `true` if the turn is now settled.
fn apply_playout_to_turn(turn: &mut ActiveTurn, pos: usize, report: Playout) -> bool {
    match report.state {
        Playback::Progress => false,
        Playback::Complete => {
            let clause = turn.pending_clauses.remove(pos).unwrap();
            join_clauses(&mut turn.confirmed_text, &clause.text);
            turn.generation_done && turn.pending_clauses.is_empty()
        }
        Playback::Interrupted => {
            turn.cancel_generation();
            turn.interrupted = true;
            turn.generation_done = true;
            if pos > 0 {
                // A later unsubmitted/queued clause was cancelled before earlier clauses in
                // PlaybackQueue reported their cut point. Drop `pos..` while keeping `0..pos`
                // intact so the earlier playing clause still commits its spoken prefix.
                turn.pending_clauses.truncate(pos);
                return false;
            }
            let clause = turn.pending_clauses.remove(0).unwrap();
            let prefix = match report.aligned_prefix {
                Some(prefix) => prefix.trim().to_owned(),
                None => fallback_aligned_prefix(&clause.text, report.through_ms),
            };
            if !prefix.is_empty() {
                join_clauses(&mut turn.confirmed_text, &prefix);
            }
            // Drop all subsequent unplayed clauses from both CallUtterance and LLM history.
            turn.pending_clauses.clear();
            true
        }
    }
}

async fn finalize_turn_if_needed(
    turn: &mut ActiveTurn,
    history: &mut Vec<Message>,
    events: &mpsc::Sender<Event>,
) -> Result<(), String> {
    let idx = history.len();
    let _ = finalize_turn_at_index(turn, history, idx, events).await?;
    Ok(())
}

async fn finalize_turn_at_index(
    turn: &mut ActiveTurn,
    history: &mut Vec<Message>,
    insert_idx: usize,
    events: &mpsc::Sender<Event>,
) -> Result<bool, String> {
    if turn.finalized {
        return Ok(false);
    }
    turn.finalized = true;
    let text = turn.confirmed_text.trim().to_owned();
    if text.is_empty() {
        return Ok(false);
    }
    events
        .send(Event::Transcript(TranscriptEvent::Finalized {
            id: format!("b:{}", turn.turn_id),
            speaker: CallSpeaker::Baka,
            start_ms: None,
            text: text.clone(),
            interrupted: turn.interrupted,
        }))
        .await
        .map_err(|_| "cascade_event_channel_closed".to_owned())?;
    let clamped_idx = insert_idx.min(history.len());
    history.insert(
        clamped_idx,
        Message::Assistant {
            content: vec![AssistantPart::Text {
                text,
                provider_options: None,
            }],
            provider_options: None,
        },
    );
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owner::baka::realtime_desktop::fixture;
    use crate::owner::realtime::driver;
    use maka_agent_api::contract::RealtimeCallMode;
    use maka_agent_facts::{
        durable::{CallUtterance, UnixMillis},
        model::{ModelFinishReason, ModelUsage},
    };
    use maka_model::duplex::ContextSupport;
    use serde_json::json;
    use std::sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::sync::{Notify, watch};

    struct ScriptedBrain {
        recorded_prompts: Arc<Mutex<Vec<Vec<Message>>>>,
        turns: Mutex<VecDeque<Vec<ModelEvent>>>,
        slow_first_turn: Option<Arc<Notify>>,
        cancelled_count: Arc<AtomicUsize>,
    }

    impl ScriptedBrain {
        fn new(turns: Vec<Vec<ModelEvent>>) -> Self {
            Self {
                recorded_prompts: Arc::new(Mutex::new(Vec::new())),
                turns: Mutex::new(turns.into()),
                slow_first_turn: None,
                cancelled_count: Arc::new(AtomicUsize::new(0)),
            }
        }

        fn with_blocking_turn(gate: Arc<Notify>, turns: Vec<Vec<ModelEvent>>) -> Self {
            Self {
                recorded_prompts: Arc::new(Mutex::new(Vec::new())),
                turns: Mutex::new(turns.into()),
                slow_first_turn: Some(gate),
                cancelled_count: Arc::new(AtomicUsize::new(0)),
            }
        }
    }

    impl CascadeBrain for ScriptedBrain {
        fn stream(
            &self,
            messages: Vec<Message>,
            _tools: Vec<Arc<ToolDefinition>>,
            cancel: CancellationToken,
        ) -> Pin<Box<dyn Future<Output = Result<BrainStream, String>> + Send + '_>> {
            self.recorded_prompts.lock().unwrap().push(messages);
            let scripted = self.turns.lock().unwrap().pop_front().unwrap_or_default();
            let gate = self.slow_first_turn.clone();
            let cancelled = Arc::clone(&self.cancelled_count);
            Box::pin(async move {
                let (tx, rx) = mpsc::channel(32);
                tokio::spawn(async move {
                    if let Some(gate) = gate {
                        tokio::select! {
                            _ = cancel.cancelled() => {
                                cancelled.fetch_add(1, Ordering::SeqCst);
                                return;
                            }
                            _ = gate.notified() => {}
                        }
                    }
                    for ev in scripted {
                        if cancel.is_cancelled() {
                            cancelled.fetch_add(1, Ordering::SeqCst);
                            return;
                        }
                        if tx.send(Ok(ev)).await.is_err() {
                            return;
                        }
                        tokio::task::yield_now().await;
                    }
                });
                Ok(rx)
            })
        }
    }

    fn text_events(chunks: &[&str]) -> Vec<ModelEvent> {
        let mut out = vec![ModelEvent::PartStarted {
            id: "p0".into(),
            text_kind: TextKind::Text,
            provider_options: None,
        }];
        for chunk in chunks {
            out.push(ModelEvent::PartDelta {
                id: "p0".into(),
                text: (*chunk).to_owned(),
                provider_options: None,
            });
        }
        out.push(ModelEvent::PartFinished {
            id: "p0".into(),
            provider_options: None,
        });
        out.push(ModelEvent::Finished {
            compaction: None,
            reason: ModelFinishReason::Stop,
            usage: ModelUsage::default(),
            provider_options: None,
        });
        out
    }

    fn make_setup(interrupt: watch::Sender<u64>) -> Setup {
        Setup {
            interrupt,
            model: "test-text-model".into(),
            system: "Be brief.".into(),
            tools: vec![],
            bootstrap: Default::default(),
        }
    }

    #[test]
    fn clause_chunker_splits_cn_en_and_preserves_decimals_and_identifiers() {
        let mut chunker = ClauseChunker::default();
        let mut clauses = Vec::new();
        clauses.extend(chunker.push("我检查了 cascade.rs 的第 3.14 节。"));
        clauses.extend(chunker.push("Everything looks solid! "));
        clauses.extend(chunker.push("接下来我们可以直接跑测试"));
        if let Some(tail) = chunker.flush() {
            clauses.push(tail);
        }
        assert_eq!(
            clauses,
            vec![
                "我检查了 cascade.rs 的第 3.14 节。",
                "Everything looks solid!",
                "接下来我们可以直接跑测试",
            ]
        );
    }

    #[test]
    fn cascade_selection_requires_explicit_connection_and_model() {
        let missing_conn = RealtimeStart {
            mode: RealtimeCallMode::Cascade,
            backend: None,
            connection_id: None,
            model: Some("gpt-5".into()),
            endpoint: None,
            voice: None,
            locale: None,
            screen: false,
            test: false,
        };
        assert!(resolve_selection(&missing_conn).is_err());

        let missing_model = RealtimeStart {
            mode: RealtimeCallMode::Cascade,
            backend: None,
            connection_id: Some("conn-1".into()),
            model: Some("   ".into()),
            endpoint: None,
            voice: None,
            locale: None,
            screen: false,
            test: false,
        };
        assert!(resolve_selection(&missing_model).is_err());

        let valid = RealtimeStart {
            mode: RealtimeCallMode::Cascade,
            backend: None,
            connection_id: Some("conn-1".into()),
            model: Some("claude-sonnet".into()),
            endpoint: None,
            voice: Some("com.apple.voice.compact.zh-CN.Tingting".into()),
            locale: Some("zh-CN".into()),
            screen: true,
            test: false,
        };
        assert_eq!(
            resolve_selection(&valid).unwrap(),
            CascadeSelection {
                connection_id: "conn-1".into(),
                model_id: "claude-sonnet".into(),
            }
        );
    }

    #[tokio::test]
    async fn cancel_speech_during_thinking_aborts_llm_without_cancelling_foreground_tools() {
        let gate = Arc::new(Notify::new());
        let brain = ScriptedBrain::with_blocking_turn(
            Arc::clone(&gate),
            vec![text_events(&["这段话不该被说出。"])],
        );
        let (interrupt_tx, interrupt_rx) = watch::channel(0u64);
        let (input_tx, input_rx) = mpsc::channel(16);
        let (events_tx, mut events_rx) = mpsc::channel(32);
        let stop = CancellationToken::new();

        let runner = tokio::spawn({
            let stop = stop.clone();
            let setup = make_setup(interrupt_tx.clone());
            async move { run_with_brain(&brain, setup, input_rx, events_tx, stop).await }
        });

        assert_eq!(
            events_rx.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );

        input_tx
            .send(Input::UserUtterance {
                text: "帮我分析一下代码".into(),
                start_ms: 500,
            })
            .await
            .unwrap();

        // User transcript seals immediately with original capture start_ms.
        assert_eq!(
            events_rx.recv().await,
            Some(Event::Transcript(TranscriptEvent::Finalized {
                id: "u:1".into(),
                speaker: CallSpeaker::User,
                start_ms: Some(500),
                text: "帮我分析一下代码".into(),
                interrupted: false,
            }))
        );

        // User speaks again while LLM is still in thinking / TTFT (no clauses emitted yet).
        input_tx.send(Input::CancelSpeech).await.unwrap();

        // Must emit StopAudio, must NOT increment physical Esc interrupt watch, must NOT seal assistant text.
        assert_eq!(events_rx.recv().await, Some(Event::StopAudio));
        assert_eq!(*interrupt_rx.borrow(), 0);
        // Next event is clearing thinking caption.
        assert_eq!(
            events_rx.recv().await,
            Some(Event::Transcript(TranscriptEvent::Updated {
                id: "b:1".into(),
                speaker: CallSpeaker::Baka,
                text: String::new(),
            }))
        );

        input_tx.send(Input::Close).await.unwrap();
        let mut remaining = Vec::new();
        while let Some(ev) = events_rx.recv().await {
            remaining.push(ev);
        }
        assert!(
            !remaining.iter().any(|e| matches!(
                e,
                Event::SpeakClause { .. }
                    | Event::Transcript(TranscriptEvent::Finalized {
                        speaker: CallSpeaker::Baka,
                        ..
                    })
            )),
            "thinking-phase CancelSpeech must not emit clauses or seal assistant transcript: {remaining:?}"
        );
        runner.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn playout_interrupted_truncates_call_utterance_and_llm_history_and_drops_unplayed_clauses()
     {
        let brain = ScriptedBrain::new(vec![
            text_events(&[
                "第一句已经播完。",
                "第二句被中途打断了。",
                "第三句完全没播到。",
            ]),
            text_events(&["明白，换个方向。"]),
        ]);
        let recorded = Arc::clone(&brain.recorded_prompts);
        let (interrupt_tx, _) = watch::channel(0u64);
        let (input_tx, input_rx) = mpsc::channel(16);
        let (events_tx, mut events_rx) = mpsc::channel(64);
        let stop = CancellationToken::new();

        let runner = tokio::spawn({
            let stop = stop.clone();
            let setup = make_setup(interrupt_tx);
            async move { run_with_brain(&brain, setup, input_rx, events_tx, stop).await }
        });

        assert_eq!(
            events_rx.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );

        // Turn 1
        input_tx
            .send(Input::UserUtterance {
                text: "说说你的方案".into(),
                start_ms: 100,
            })
            .await
            .unwrap();

        let mut clauses = Vec::new();
        while clauses.len() < 3 {
            if let Some(Event::SpeakClause { output, text, .. }) = events_rx.recv().await {
                clauses.push((output, text));
            }
        }
        assert_eq!(
            clauses,
            vec![
                (Output::Stream("1:0".into()), "第一句已经播完。".into()),
                (Output::Stream("1:1".into()), "第二句被中途打断了。".into()),
                (Output::Stream("1:2".into()), "第三句完全没播到。".into()),
            ]
        );

        // Clause 0 finishes, clause 1 is interrupted mid-way, clause 2 is unplayed.
        input_tx
            .send(Input::Playout(Playout {
                output: Output::Stream("1:0".into()),
                transcript_id: Some("b:1:0".into()),
                from_ms: 0,
                through_ms: 900,
                state: Playback::Complete,
                aligned_prefix: None,
            }))
            .await
            .unwrap();
        input_tx
            .send(Input::Playout(Playout {
                output: Output::Stream("1:1".into()),
                transcript_id: Some("b:1:1".into()),
                from_ms: 0,
                through_ms: 420,
                state: Playback::Interrupted,
                aligned_prefix: Some("第二句被".into()),
            }))
            .await
            .unwrap();
        input_tx
            .send(Input::Playout(Playout {
                output: Output::Stream("1:2".into()),
                transcript_id: Some("b:1:2".into()),
                from_ms: 0,
                through_ms: 0,
                state: Playback::Interrupted,
                aligned_prefix: Some(String::new()),
            }))
            .await
            .unwrap();

        // Wait for the finalized Baka transcript event.
        let mut finalized_baka = None;
        while finalized_baka.is_none() {
            match events_rx.recv().await {
                Some(Event::Transcript(TranscriptEvent::Finalized {
                    speaker: CallSpeaker::Baka,
                    text,
                    interrupted,
                    ..
                })) => {
                    finalized_baka = Some((text, interrupted));
                }
                Some(_) => {}
                None => panic!("channel closed before Baka finalized"),
            }
        }
        assert_eq!(
            finalized_baka,
            Some(("第一句已经播完。第二句被".into(), true))
        );

        // Turn 2: verify Cascade's in-call LLM history matches the exact played prefix.
        input_tx
            .send(Input::UserUtterance {
                text: "先停一下".into(),
                start_ms: 2_500,
            })
            .await
            .unwrap();

        loop {
            if let Some(Event::SpeakClause { output, .. }) = events_rx.recv().await
                && output == Output::Stream("2:0".into())
            {
                break;
            }
        }

        let prompts = recorded.lock().unwrap().clone();
        assert_eq!(prompts.len(), 2);
        let turn2_history = &prompts[1];
        let assistant_texts: Vec<String> = turn2_history
            .iter()
            .filter_map(|m| match m {
                Message::Assistant { content, .. } => Some(
                    content
                        .iter()
                        .filter_map(|p| match p {
                            AssistantPart::Text { text, .. } => Some(text.as_str()),
                            _ => None,
                        })
                        .collect::<String>(),
                ),
                _ => None,
            })
            .collect();
        assert_eq!(assistant_texts, vec!["第一句已经播完。第二句被"]);
        assert!(
            !assistant_texts[0].contains("第三句"),
            "unplayed clause must never leak into LLM history"
        );

        input_tx.send(Input::Close).await.unwrap();
        runner.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn thinking_tokens_never_spoken_and_no_hardcoded_filler_during_tool_call() {
        let step1 = vec![
            ModelEvent::PartStarted {
                id: "think".into(),
                text_kind: TextKind::Thinking,
                provider_options: None,
            },
            ModelEvent::PartDelta {
                id: "think".into(),
                text: "Internal chain of thought that must stay silent.".into(),
                provider_options: None,
            },
            ModelEvent::PartFinished {
                id: "think".into(),
                provider_options: None,
            },
            ModelEvent::ToolCall(ModelToolCall {
                id: "tc-1".into(),
                name: "DelegateToMainModel".into(),
                input: ToolInput::Json(json!({"message": "Run full benchmark"})),
                provider_options: None,
                provider_executed: false,
            }),
            ModelEvent::Finished {
                compaction: None,
                reason: ModelFinishReason::ToolCalls,
                usage: ModelUsage::default(),
                provider_options: None,
            },
        ];
        let step2 = text_events(&["好的，已经交给了主模型。"]);
        let brain = ScriptedBrain::new(vec![step1, step2]);
        let (interrupt_tx, _) = watch::channel(0u64);
        let (input_tx, input_rx) = mpsc::channel(16);
        let (events_tx, mut events_rx) = mpsc::channel(32);
        let stop = CancellationToken::new();

        let runner = tokio::spawn({
            let stop = stop.clone();
            let setup = make_setup(interrupt_tx);
            async move { run_with_brain(&brain, setup, input_rx, events_tx, stop).await }
        });

        assert_eq!(
            events_rx.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );
        input_tx
            .send(Input::UserUtterance {
                text: "跑一下基准测试".into(),
                start_ms: 200,
            })
            .await
            .unwrap();

        // Expect User finalized, then directly ToolCall with ZERO SpeakClause before tool result.
        let mut saw_tool_call = false;
        let mut clauses_before_tool = Vec::new();
        while !saw_tool_call {
            match events_rx.recv().await.unwrap() {
                Event::SpeakClause { text, .. } => clauses_before_tool.push(text),
                Event::Action(ActionRequest::ToolCall { id, name, .. }) => {
                    assert_eq!(id, "tc-1");
                    assert_eq!(name, "DelegateToMainModel");
                    saw_tool_call = true;
                }
                _ => {}
            }
        }
        assert!(
            clauses_before_tool.is_empty(),
            "must not emit thinking text or hardcoded filler before tool call: {clauses_before_tool:?}"
        );

        // Return tool result and verify natural spoken follow-up.
        input_tx
            .send(Input::Context(Context::ToolResult {
                id: "tc-1".into(),
                text: "queued".into(),
                is_error: false,
                background: None,
            }))
            .await
            .unwrap();

        let mut spoken = Vec::new();
        while spoken.is_empty() {
            if let Some(Event::SpeakClause { text, .. }) = events_rx.recv().await {
                spoken.push(text);
            }
        }
        assert_eq!(spoken, vec!["好的，已经交给了主模型。"]);

        input_tx.send(Input::Close).await.unwrap();
        runner.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn cascade_driver_integration_disables_screen_desktop_preserves_start_ms_and_prompt_handoffs()
     {
        let (fx, _, _desktop_calls) = fixture().await;
        let request = fx.request();
        let handoffs_before = fx.owner.prompt_handoffs.entry_count();

        let (interrupt_tx, interrupt_rx) = watch::channel(0u64);
        let (call, setup) = driver::open_cascade(
            &fx.owner,
            &request,
            "cascade-text-model".into(),
            None,
            interrupt_tx.clone(),
        )
        .await
        .unwrap();

        // v1 guardrails: screen sharing and Desktop tool are strictly disabled; RespondBakaChoice & DelegateToMainModel remain enabled.
        assert!(
            !setup.tools.iter().any(|t| t.name == "Desktop"),
            "Cascade v1 must not expose Desktop tool"
        );
        assert!(setup.tools.iter().any(|t| t.name == "DelegateToMainModel"));
        assert!(setup.tools.iter().any(|t| t.name == "RespondBakaChoice"));
        assert!(!setup.system.contains("Screen sharing is on."));
        assert!(!setup.system.contains("Use Desktop only"));

        let session_id = call.execution.session_id.clone();
        let run_id = call.execution.run_id;
        let run_owner = call.spec.owner.clone();
        let epoch_started = UnixMillis(1_700_000_000_000);
        let brain = ScriptedBrain::new(vec![text_events(&["收到，我记住了。"])]);

        let (input_tx, input_rx) = mpsc::channel(16);
        let (events_tx, mut events_rx) = mpsc::channel(32);
        let (driver_tx, driver_rx) = mpsc::channel(32);
        let stop = CancellationToken::new();

        let drive_fut = driver::drive(
            call,
            &request,
            driver_rx,
            mpsc::channel(1).1,
            None,
            input_tx.clone(),
            interrupt_rx,
            epoch_started,
            ContextSupport::StandaloneEvent,
            None,
        );
        let cascade_fut = run_with_brain(&brain, setup, input_rx, events_tx, stop.clone());
        let client_fut = async {
            assert_eq!(
                events_rx.recv().await,
                Some(Event::ActivityHint(ActivityHint::Ready))
            );
            // Send user utterance with capture offset start_ms = 1_234 ms.
            input_tx
                .send(Input::UserUtterance {
                    text: "确认执行".into(),
                    start_ms: 1_234,
                })
                .await
                .unwrap();

            let mut saw_clause = false;
            while let Some(ev) = events_rx.recv().await {
                match ev {
                    Event::Transcript(TranscriptEvent::Finalized { .. }) => {
                        let is_baka = matches!(
                            ev,
                            Event::Transcript(TranscriptEvent::Finalized {
                                speaker: CallSpeaker::Baka,
                                ..
                            })
                        );
                        driver_tx.send(ev).await.unwrap();
                        if is_baka {
                            break;
                        }
                    }
                    Event::SpeakClause { id, output, .. } => {
                        saw_clause = true;
                        input_tx
                            .send(Input::Playout(Playout {
                                output,
                                transcript_id: Some(id),
                                from_ms: 0,
                                through_ms: 600,
                                state: Playback::Complete,
                                aligned_prefix: None,
                            }))
                            .await
                            .unwrap();
                    }
                    _ => {}
                }
            }
            assert!(saw_clause);
            input_tx.send(Input::Close).await.unwrap();
            drop(driver_tx);
            Ok::<_, String>(())
        };
        tokio::try_join!(cascade_fut, drive_fut, client_fut).unwrap();

        // Verify PromptHandoffs had zero writes.
        assert_eq!(fx.owner.prompt_handoffs.entry_count(), handoffs_before);

        // Verify sealed CallUtterance captured exact epoch_started + start_ms timestamp.
        let utterances: Vec<CallUtterance> = fx
            .owner
            .durable
            .call_page(run_owner, session_id, run_id, 0, 50)
            .await
            .unwrap();
        let user_utt = utterances
            .iter()
            .find(|u| u.speaker == CallSpeaker::User && u.text == "确认执行")
            .expect("sealed user utterance");
        assert_eq!(user_utt.occurred_at, UnixMillis(epoch_started.0 + 1_234));
        assert!(!user_utt.interrupted);
        let baka_utt = utterances
            .iter()
            .find(|u| u.speaker == CallSpeaker::Baka && u.text == "收到，我记住了。")
            .expect("sealed baka utterance");
        assert!(!baka_utt.interrupted);

        request.finish().await.unwrap();
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn cancel_speech_always_emits_stop_audio_even_when_idle() {
        let brain = ScriptedBrain::new(vec![]);
        let (interrupt_tx, _) = watch::channel(0u64);
        let (input_tx, input_rx) = mpsc::channel(8);
        let (events_tx, mut events_rx) = mpsc::channel(16);
        let stop = CancellationToken::new();

        let runner = tokio::spawn({
            let stop = stop.clone();
            let setup = make_setup(interrupt_tx);
            async move { run_with_brain(&brain, setup, input_rx, events_tx, stop).await }
        });

        assert_eq!(
            events_rx.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );
        // Send CancelSpeech while no active_turn exists (idle) -> must still emit StopAudio ack!
        input_tx.send(Input::CancelSpeech).await.unwrap();
        assert_eq!(events_rx.recv().await, Some(Event::StopAudio));

        input_tx.send(Input::Close).await.unwrap();
        runner.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn user_text_mid_playback_settles_previous_aligned_prefix_into_history_and_utterance() {
        let brain = ScriptedBrain::new(vec![
            text_events(&["这是一段会被打字打断的话。", "第二句永远不会播到。"]),
            text_events(&["好的，按你打字的要求来。"]),
        ]);
        let recorded = Arc::clone(&brain.recorded_prompts);
        let (interrupt_tx, _) = watch::channel(0u64);
        let (input_tx, input_rx) = mpsc::channel(16);
        let (events_tx, mut events_rx) = mpsc::channel(64);
        let stop = CancellationToken::new();

        let runner = tokio::spawn({
            let stop = stop.clone();
            let setup = make_setup(interrupt_tx);
            async move { run_with_brain(&brain, setup, input_rx, events_tx, stop).await }
        });

        assert_eq!(
            events_rx.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );

        // Turn 1 starts playing.
        input_tx
            .send(Input::UserUtterance {
                text: "先介绍一下".into(),
                start_ms: 100,
            })
            .await
            .unwrap();

        let mut seen = 0usize;
        while seen < 2 {
            if let Some(Event::SpeakClause { .. }) = events_rx.recv().await {
                seen += 1;
            }
        }

        // User types mid-playback BEFORE PlaybackQueue sends Playout(Interrupted).
        input_tx
            .send(Input::Context(Context::UserText("直接给结论".into())))
            .await
            .unwrap();

        // Host emits StopAudio; client responds with Interrupted + aligned_prefix for clause 1:0.
        loop {
            if matches!(events_rx.recv().await, Some(Event::StopAudio)) {
                break;
            }
        }
        input_tx
            .send(Input::Playout(Playout {
                output: Output::Stream("1:0".into()),
                transcript_id: Some("b:1:0".into()),
                from_ms: 0,
                through_ms: 350,
                state: Playback::Interrupted,
                aligned_prefix: Some("这是一段会被".into()),
            }))
            .await
            .unwrap();

        // Verify previous turn finalized with aligned_prefix AND Turn 2's clause arrives.
        let mut finalized_turn1 = None;
        let mut saw_turn2_clause = false;
        while finalized_turn1.is_none() || !saw_turn2_clause {
            match events_rx.recv().await.unwrap() {
                Event::Transcript(TranscriptEvent::Finalized {
                    id,
                    speaker: CallSpeaker::Baka,
                    text,
                    interrupted,
                    ..
                }) if id == "b:1" => {
                    finalized_turn1 = Some((text, interrupted));
                }
                Event::SpeakClause { output, .. } if output == Output::Stream("2:0".into()) => {
                    saw_turn2_clause = true;
                }
                _ => {}
            }
        }
        assert_eq!(finalized_turn1, Some(("这是一段会被".into(), true)));

        // Verify Turn 2's LLM prompt sees strict alternating [System, User1, Assistant1(aligned_prefix), User2].
        let prompts = recorded.lock().unwrap().clone();
        assert_eq!(prompts.len(), 2);
        let turn2_prompt = &prompts[1];
        assert!(matches!(turn2_prompt[0], Message::System { .. }));
        assert!(matches!(turn2_prompt[1], Message::User { .. }));
        assert!(matches!(
            &turn2_prompt[2],
            Message::Assistant { content, .. }
                if matches!(content.as_slice(), [AssistantPart::Text { text, .. }] if text == "这是一段会被")
        ));
        assert!(matches!(turn2_prompt[3], Message::User { .. }));

        input_tx.send(Input::Close).await.unwrap();
        runner.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn late_cross_turn_tool_result_preserves_strict_role_alternation_via_background_context()
    {
        let turn1_step = vec![
            ModelEvent::ToolCall(ModelToolCall {
                id: "tc-slow".into(),
                name: "DelegateToMainModel".into(),
                input: ToolInput::Json(json!({"message": "slow work"})),
                provider_options: None,
                provider_executed: false,
            }),
            ModelEvent::Finished {
                compaction: None,
                reason: ModelFinishReason::ToolCalls,
                usage: ModelUsage::default(),
                provider_options: None,
            },
        ];
        let turn2_step = text_events(&["好的，先看第二个问题。"]);
        let turn3_step = text_events(&["收到了后台工具结果。"]);
        let brain = ScriptedBrain::new(vec![turn1_step, turn2_step, turn3_step]);
        let recorded = Arc::clone(&brain.recorded_prompts);
        let (interrupt_tx, _) = watch::channel(0u64);
        let (input_tx, input_rx) = mpsc::channel(16);
        let (events_tx, mut events_rx) = mpsc::channel(64);
        let stop = CancellationToken::new();

        let runner = tokio::spawn({
            let stop = stop.clone();
            let setup = make_setup(interrupt_tx);
            async move { run_with_brain(&brain, setup, input_rx, events_tx, stop).await }
        });

        assert_eq!(
            events_rx.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );

        // Turn 1 dispatches slow tool tc-slow.
        input_tx
            .send(Input::UserUtterance {
                text: "帮我跑慢任务".into(),
                start_ms: 100,
            })
            .await
            .unwrap();
        loop {
            if matches!(
                events_rx.recv().await,
                Some(Event::Action(ActionRequest::ToolCall { ref id, .. })) if id == "tc-slow"
            ) {
                break;
            }
        }

        // Before tc-slow returns, user moves on to Turn 2 and Turn 2 finishes speaking.
        input_tx
            .send(Input::UserUtterance {
                text: "顺便聊下别的事".into(),
                start_ms: 1_000,
            })
            .await
            .unwrap();
        loop {
            if let Some(Event::SpeakClause { id, output, .. }) = events_rx.recv().await
                && output == Output::Stream("2:0".into())
            {
                input_tx
                    .send(Input::Playout(Playout {
                        output,
                        transcript_id: Some(id),
                        from_ms: 0,
                        through_ms: 500,
                        state: Playback::Complete,
                        aligned_prefix: None,
                    }))
                    .await
                    .unwrap();
                break;
            }
        }
        loop {
            if matches!(
                events_rx.recv().await,
                Some(Event::Transcript(TranscriptEvent::Finalized {
                    speaker: CallSpeaker::Baka,
                    ..
                }))
            ) {
                break;
            }
        }

        // Now tc-slow finishes AFTER Turn 2 already committed an Assistant message!
        input_tx
            .send(Input::Context(Context::ToolResult {
                id: "tc-slow".into(),
                text: "benchmark_done".into(),
                is_error: false,
                background: None,
            }))
            .await
            .unwrap();

        // Turn 3 starts; verify history has NO consecutive Assistant messages and includes the late tool result.
        input_tx
            .send(Input::UserUtterance {
                text: "有进展了吗".into(),
                start_ms: 3_000,
            })
            .await
            .unwrap();
        loop {
            if let Some(Event::SpeakClause { output, .. }) = events_rx.recv().await
                && output == Output::Stream("3:0".into())
            {
                break;
            }
        }

        let prompts = recorded.lock().unwrap().clone();
        assert_eq!(prompts.len(), 3);
        let turn3_prompt = &prompts[2];
        for pair in turn3_prompt.windows(2) {
            assert!(
                !(matches!(pair[0], Message::Assistant { .. })
                    && matches!(pair[1], Message::Assistant { .. })),
                "history must never contain consecutive Assistant messages: {turn3_prompt:?}"
            );
        }
        let last_user_text = match turn3_prompt.last().unwrap() {
            Message::User { content, .. } => format!("{content:?}"),
            other => panic!("expected final User message, got {other:?}"),
        };
        assert!(
            last_user_text.contains("benchmark_done"),
            "late cross-turn tool result should be surfaced in background updates: {last_user_text}"
        );

        input_tx.send(Input::Close).await.unwrap();
        runner.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn delayed_interrupted_playout_after_settle_wait_still_commits_aligned_prefix() {
        let brain = ScriptedBrain::new(vec![
            text_events(&["第一段较长的播报内容。"]),
            text_events(&["收到第二轮。"]),
            text_events(&["第三轮确认。"]),
        ]);
        let recorded = Arc::clone(&brain.recorded_prompts);
        let (interrupt_tx, _) = watch::channel(0u64);
        let (input_tx, input_rx) = mpsc::channel(16);
        let (events_tx, mut events_rx) = mpsc::channel(64);
        let stop = CancellationToken::new();

        let runner = tokio::spawn({
            let stop = stop.clone();
            let setup = make_setup(interrupt_tx);
            async move { run_with_brain(&brain, setup, input_rx, events_tx, stop).await }
        });

        assert_eq!(
            events_rx.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );

        // Turn 1 emits clause 1:0.
        input_tx
            .send(Input::UserUtterance {
                text: "开始".into(),
                start_ms: 50,
            })
            .await
            .unwrap();
        loop {
            if matches!(
                events_rx.recv().await,
                Some(Event::SpeakClause { ref output, .. }) if *output == Output::Stream("1:0".into())
            ) {
                break;
            }
        }

        // Turn 2 preempts via Context::UserText while client delays sending Playout past SETTLE_PLAYOUT_WAIT.
        input_tx
            .send(Input::Context(Context::UserText("换个话题".into())))
            .await
            .unwrap();

        // Wait for Turn 2's clause to start after SETTLE_PLAYOUT_WAIT elapses.
        loop {
            if let Some(Event::SpeakClause { id, output, .. }) = events_rx.recv().await
                && output == Output::Stream("2:0".into())
            {
                // NOW the delayed Interrupted + aligned_prefix for Turn 1 arrives!
                input_tx
                    .send(Input::Playout(Playout {
                        output: Output::Stream("1:0".into()),
                        transcript_id: Some("b:1:0".into()),
                        from_ms: 0,
                        through_ms: 300,
                        state: Playback::Interrupted,
                        aligned_prefix: Some("第一段较长".into()),
                    }))
                    .await
                    .unwrap();
                input_tx
                    .send(Input::Playout(Playout {
                        output,
                        transcript_id: Some(id),
                        from_ms: 0,
                        through_ms: 400,
                        state: Playback::Complete,
                        aligned_prefix: None,
                    }))
                    .await
                    .unwrap();
                break;
            }
        }

        let mut finalized_turn1 = None;
        let mut finalized_turn2 = false;
        while finalized_turn1.is_none() || !finalized_turn2 {
            match events_rx.recv().await.unwrap() {
                Event::Transcript(TranscriptEvent::Finalized {
                    id,
                    speaker: CallSpeaker::Baka,
                    text,
                    interrupted,
                    ..
                }) if id == "b:1" => {
                    finalized_turn1 = Some((text, interrupted));
                }
                Event::Transcript(TranscriptEvent::Finalized {
                    id,
                    speaker: CallSpeaker::Baka,
                    ..
                }) if id == "b:2" => {
                    finalized_turn2 = true;
                }
                _ => {}
            }
        }
        assert_eq!(finalized_turn1, Some(("第一段较长".into(), true)));

        // Turn 3 sees the settled Turn 1 prefix in chronological order inside history!
        input_tx
            .send(Input::UserUtterance {
                text: "确认一下".into(),
                start_ms: 2_000,
            })
            .await
            .unwrap();
        loop {
            if matches!(
                events_rx.recv().await,
                Some(Event::SpeakClause { ref output, .. }) if *output == Output::Stream("3:0".into())
            ) {
                break;
            }
        }
        let prompts = recorded.lock().unwrap().clone();
        assert_eq!(prompts.len(), 3);
        let turn3_prompt = &prompts[2];
        assert!(
            matches!(
                &turn3_prompt[2],
                Message::Assistant { content, .. }
                    if matches!(content.as_slice(), [AssistantPart::Text { text, .. }] if text == "第一段较长")
            ),
            "delayed Interrupted receipt must still settle into history before Turn 2: {turn3_prompt:?}"
        );

        input_tx.send(Input::Close).await.unwrap();
        runner.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn unreceived_interrupted_clause_does_not_pin_subsequent_turns_with_500ms_wait() {
        let brain = ScriptedBrain::new(vec![
            text_events(&["第一轮还没来得及播出来就被打断了。"]),
            text_events(&["第二轮正常回复。"]),
            text_events(&["第三轮立刻开始。"]),
        ]);
        let (interrupt_tx, _interrupt_rx) = tokio::sync::watch::channel(0u64);
        let (input_tx, input_rx) = mpsc::channel(16);
        let (events_tx, mut events_rx) = mpsc::channel(64);
        let stop = CancellationToken::new();

        let runner = tokio::spawn({
            let stop = stop.clone();
            let setup = make_setup(interrupt_tx);
            async move { run_with_brain(&brain, setup, input_rx, events_tx, stop).await }
        });

        assert_eq!(
            events_rx.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );

        // Turn 1 emits clause 1:0, and client never sends any Playout receipt for it.
        input_tx
            .send(Input::UserUtterance {
                text: "第一问".into(),
                start_ms: 50,
            })
            .await
            .unwrap();
        loop {
            if matches!(
                events_rx.recv().await,
                Some(Event::SpeakClause { ref output, .. }) if *output == Output::Stream("1:0".into())
            ) {
                break;
            }
        }

        // Turn 2 preempts Turn 1; Turn 1 times out once after SETTLE_PLAYOUT_WAIT, then Turn 2 completes normally.
        input_tx
            .send(Input::UserUtterance {
                text: "第二问".into(),
                start_ms: 300,
            })
            .await
            .unwrap();
        loop {
            if let Some(Event::SpeakClause { id, output, .. }) = events_rx.recv().await
                && output == Output::Stream("2:0".into())
            {
                input_tx
                    .send(Input::Playout(Playout {
                        output,
                        transcript_id: Some(id),
                        from_ms: 0,
                        through_ms: 300,
                        state: Playback::Complete,
                        aligned_prefix: None,
                    }))
                    .await
                    .unwrap();
                break;
            }
        }
        loop {
            if matches!(
                events_rx.recv().await,
                Some(Event::Transcript(TranscriptEvent::Finalized { ref id, .. })) if id == "b:2"
            ) {
                break;
            }
        }

        // Turn 3 must NOT wait another 500 ms for the already timed-out Turn 1 entry.
        let started = std::time::Instant::now();
        input_tx
            .send(Input::UserUtterance {
                text: "第三问".into(),
                start_ms: 1_500,
            })
            .await
            .unwrap();
        loop {
            if matches!(
                events_rx.recv().await,
                Some(Event::SpeakClause { ref output, .. }) if *output == Output::Stream("3:0".into())
            ) {
                break;
            }
        }
        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_millis(200),
            "timed-out settling turn must not add 500 ms latency to subsequent turns; elapsed={elapsed:?}"
        );

        input_tx.send(Input::Close).await.unwrap();
        runner.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn repeated_unreceived_interruptions_bound_settling_turns() {
        let (events_tx, mut events_rx) = mpsc::channel(64);
        let mut settling_turns: VecDeque<SettlingTurn> = VecDeque::new();
        let mut history: Vec<Message> = Vec::new();

        for i in 1..=(MAX_SETTLING_TURNS as u64 + 6) {
            history.push(Message::user(format!("u{i}")));
            let mut turn = ActiveTurn::new(i);
            turn.generation_done = true;
            turn.interrupted = true;
            if i == 1 {
                turn.confirmed_text = "已播出的第一轮".into();
            }
            turn.pending_clauses.push_back(PendingClause {
                output: Output::Stream(format!("{i}:0")),
                text: format!("clause-{i}"),
            });
            settling_turns.push_back(SettlingTurn {
                turn,
                history_insert_idx: history.len(),
                settle_timed_out: i <= MAX_SETTLING_TURNS as u64,
            });
            prune_excess_settling_turns(&mut settling_turns, &mut history, &events_tx)
                .await
                .unwrap();
            assert!(
                settling_turns.len() <= MAX_SETTLING_TURNS,
                "settling_turns must stay bounded at MAX_SETTLING_TURNS"
            );
        }

        assert_eq!(settling_turns.len(), MAX_SETTLING_TURNS);
        // Evicted Turn 1 with confirmed_text finalized cleanly into transcript and history.
        let mut finalized_b1 = false;
        while let Ok(ev) = events_rx.try_recv() {
            if matches!(
                ev,
                Event::Transcript(TranscriptEvent::Finalized { ref id, ref text, interrupted: true, .. })
                    if id == "b:1" && text == "已播出的第一轮"
            ) {
                finalized_b1 = true;
            }
        }
        assert!(
            finalized_b1,
            "evicted turn with confirmed text must finalize"
        );
        // Remaining turns' insert indices shifted to stay valid within history.
        assert!(
            settling_turns
                .iter()
                .all(|s| s.history_insert_idx <= history.len())
        );
    }

    #[tokio::test]
    async fn out_of_order_unplayed_later_clause_preserves_earlier_playing_clause_prefix() {
        let brain = ScriptedBrain::new(vec![text_events(&[
            "第一句内容在这里。",
            "第二句内容还没播。",
        ])]);
        let (interrupt_tx, _interrupt_rx) = tokio::sync::watch::channel(0u64);
        let (input_tx, input_rx) = mpsc::channel(16);
        let (events_tx, mut events_rx) = mpsc::channel(64);
        let stop = CancellationToken::new();

        let runner = tokio::spawn({
            let stop = stop.clone();
            let setup = make_setup(interrupt_tx);
            async move { run_with_brain(&brain, setup, input_rx, events_tx, stop).await }
        });

        assert_eq!(
            events_rx.recv().await,
            Some(Event::ActivityHint(ActivityHint::Ready))
        );

        input_tx
            .send(Input::UserUtterance {
                text: "说两句".into(),
                start_ms: 50,
            })
            .await
            .unwrap();

        let mut seen = 0usize;
        while seen < 2 {
            if matches!(events_rx.recv().await, Some(Event::SpeakClause { .. })) {
                seen += 1;
            }
        }

        // Unplayed receipt for queued 1:1 arrives BEFORE PlaybackQueue's Interrupted for playing 1:0.
        input_tx
            .send(Input::Playout(Playout {
                output: Output::Stream("1:1".into()),
                transcript_id: Some("b:1:1".into()),
                from_ms: 0,
                through_ms: 0,
                state: Playback::Interrupted,
                aligned_prefix: Some(String::new()),
            }))
            .await
            .unwrap();
        input_tx
            .send(Input::Playout(Playout {
                output: Output::Stream("1:0".into()),
                transcript_id: Some("b:1:0".into()),
                from_ms: 0,
                through_ms: 250,
                state: Playback::Interrupted,
                aligned_prefix: Some("第一句".into()),
            }))
            .await
            .unwrap();

        loop {
            if let Some(Event::Transcript(TranscriptEvent::Finalized {
                id,
                speaker: CallSpeaker::Baka,
                text,
                interrupted,
                ..
            })) = events_rx.recv().await
                && id == "b:1"
            {
                assert_eq!(text, "第一句");
                assert!(interrupted);
                break;
            }
        }

        input_tx.send(Input::Close).await.unwrap();
        runner.await.unwrap().unwrap();
    }
}
