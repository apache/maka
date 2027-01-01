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

//! On-demand read-only model request context inspection.
//! Zero extra storage: serves `exact` pages directly from 32 KiB frozen prompt
//! chunks when still retained, or `reconstructed` pages offline from canonical
//! history facts at `RequestSource`'s `cut / current / current_revision`.

use super::*;
use crate::owner::driver_model::{
    FrozenInput,
    history_source::HistorySource,
    imported::calls::{ImportedCalls, ImportedResult, Placed, Position, unrecorded_result},
    replay::{
        FailureNote,
        readonly::{
            ReadOnlyReplayOptions, ReadOnlyReplayState, ReconstructedMessage,
            append_step_steering_and_notifications_readonly, replay_run_facts_readonly,
        },
    },
    work_facts_text,
};
use maka_agent_engine::preparation::{
    self, MediaProjection,
    prompt_inspect::{
        DEFAULT_CHUNK_BYTES, FrozenInspectOptions, InspectedMedia, InspectedMessage,
        InspectedOpaqueMetadata, InspectedPart, InspectedText, InspectedToolOutputPart,
        MAX_INSPECT_PART_BYTES, inspect_frozen_messages, sanitize_opaque_value,
    },
};
use maka_agent_facts::{
    composition::{CompositionSurface, SourceKind, SourceRevision},
    configuration::InputModalities,
    context::{CheckpointContent, CompactedContext, ModelOperation, RequestContextEvidence},
    execution::ToolMode,
    history_snapshot::{HistoricalRole, ImportedPart, Origin as SnapshotOrigin, RequestSource},
    model::{
        prompt::{AssistantPart, ContentPart, FileData, Message, ToolOutput, ToolResult},
        prompt_source::source::{MessageRole, ReplayOrigin},
        request::{RequestCompression, ToolChoiceMode},
    },
};
use maka_agent_state::{
    artifacts::SessionScope,
    session_history::{
        ProjectBase,
        source_tree::{SourceItem, SourceTree},
    },
};
use maka_model::{ModelPreparationResources, prompt::WireFormat};
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

const MESSAGES_PAGE_SIZE: usize = 24;
const TOOLS_PAGE_SIZE: usize = 32;

pub(in crate::service) async fn read(
    owner: &Owner,
    scope: &Scope,
    input: ui::HistoryRequestContextRead,
) -> Result<ui::HistoryRequestContext, String> {
    let history = open(owner, scope, &input.session_id).await?;
    let cut = cut(&history, Some(input.through)).await?;
    let tree = SourceTree::live(&history, &cut, Some(&scope.cancellation))
        .await
        .map_err(|error| error.to_string())?;
    let item = tree
        .item(&input.position)
        .await
        .map_err(|error| error.to_string())?;
    let SourceItem::Canonical(item) = item else {
        check_cancelled(scope)?;
        return Err("agent_history_source_missing".into());
    };
    let data = tree
        .source_for_path(input.position.path(), source::snapshot_id(&input.position))
        .await
        .map_err(|error| error.to_string())?;
    let state = scoped_state(owner, scope)?;
    let resources = owner.services.model_preparation_resources();
    let is_baka_memory_session = owner.is_baka_memory_session(&input.session_id);
    let snapshot_path = input.position.path().to_vec();
    read_from_source(
        &state,
        &data,
        &cut,
        item.recorded.run,
        &snapshot_path,
        is_baka_memory_session,
        input,
        &resources,
        &scope.cancellation,
    )
    .await
}

#[expect(
    clippy::too_many_arguments,
    reason = "Core query helper separates session authorization from scoped history reading so both RPC and unit tests share one code path"
)]
pub(super) async fn read_from_source(
    state: &maka_agent_state::Store,
    data: &data::DataSource,
    cut: &HistoryCut,
    run: RunId,
    snapshot_path: &[RunId],
    is_baka_memory_session: bool,
    input: ui::HistoryRequestContextRead,
    resources: &ModelPreparationResources,
    cancellation: &tokio_util::sync::CancellationToken,
) -> Result<ui::HistoryRequestContext, String> {
    if cancellation.is_cancelled() {
        return Err("agent_observation_cancelled".into());
    }
    let trace = data
        .model_request_trace_by_attempt(run, input.attempt_id, Some(cancellation))
        .await
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "agent_history_source_missing".to_owned())?;
    let spec = data
        .request(run, trace.step)
        .await
        .map_err(|error| error.to_string())?;
    let surface: CompositionSurface = data::content(data, run, &spec.composition.surface).await?;
    let provenance_json: Value = data::content(data, run, &spec.provenance).await?;
    let provenance: RequestContextEvidence =
        serde_json::from_value(provenance_json.clone()).map_err(|error| error.to_string())?;
    let frozen: Option<FrozenInput> = data::content(data, run, &spec.request).await.ok();

    let (fidelity, exact_chunks) = resolve_fidelity(data, run, frozen.as_ref()).await?;
    if cancellation.is_cancelled() {
        return Err("agent_observation_cancelled".into());
    }

    match input.section {
        ui::HistoryRequestContextSection::Overview => {
            if input.cursor.is_some() {
                return Err("agent_cursor_invalid".into());
            }
            let system_prompt = build_system_prompt(&surface, &spec.composition.dynamic_context);
            let parameters = build_parameters(&spec, &provenance, frozen.as_ref());
            let compaction = build_compaction_info(&spec, &provenance);
            let message_count = frozen
                .as_ref()
                .map(|value| value.layout.message_count as u64)
                .unwrap_or(provenance.breakdown.counts.messages);
            let tool_count = surface.tools.len() as u64;
            let system_estimated_tokens = provenance.breakdown.system.estimated_tokens;
            let context_window = provenance
                .model_context
                .as_ref()
                .and_then(|model| model.model_context_window);
            let input_limit = provenance
                .model_context
                .as_ref()
                .and_then(|model| model.context_window);
            let declared_window = provenance
                .model_context
                .as_ref()
                .and_then(|model| model.declared_window);
            Ok(ui::HistoryRequestContext::Overview {
                fidelity,
                step_id: trace.step,
                attempt_id: trace.attempt,
                purpose: spec.accounting.purpose,
                parameters: Box::new(parameters),
                breakdown: Box::new(provenance.breakdown),
                estimated_input_tokens: provenance.estimated_input_tokens,
                context_window,
                input_limit,
                declared_window,
                message_count,
                tool_count,
                system_estimated_tokens,
                system_prompt: system_prompt.map(Box::new),
                compaction: compaction.map(Box::new),
                usage: trace
                    .finished
                    .as_ref()
                    .map(|finished| Box::new(finished.usage.clone())),
                outcome: trace.finished.as_ref().map(|finished| finished.outcome),
            })
        }
        ui::HistoryRequestContextSection::Tools => {
            let start = parse_offset_cursor(input.cursor.as_deref())?;
            let tool_contracts: BTreeMap<String, String> = match &spec.tool_contracts {
                Some(reference) => data::content(data, run, reference)
                    .await
                    .unwrap_or_default(),
                None => BTreeMap::new(),
            };
            let total = surface.tools.len();
            let end = start.saturating_add(TOOLS_PAGE_SIZE).min(total);
            let tools = if start < total {
                surface.tools[start..end]
                    .iter()
                    .map(|tool| {
                        let estimated_tokens = serde_json::to_vec(tool)
                            .map(|bytes| (bytes.len() as u64).div_ceil(3))
                            .unwrap_or(0);
                        ui::HistoryRequestContextTool {
                            name: tool.name.clone(),
                            description: tool.description.clone(),
                            input_schema: tool.input_schema.clone(),
                            contract_digest: tool_contracts.get(&tool.name).cloned(),
                            estimated_tokens,
                        }
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let next_cursor = (end < total).then(|| end.to_string());
            Ok(ui::HistoryRequestContext::Tools {
                fidelity,
                total_count: total as u64,
                tool_catalog_digest: spec.composition.tool_catalog_digest,
                tools,
                next_cursor,
            })
        }
        ui::HistoryRequestContextSection::Messages => {
            let start = parse_offset_cursor(input.cursor.as_deref())?;
            let target_origin = Some(ReplayOrigin::observed(
                &spec.accounting.model_id,
                provenance
                    .model_context
                    .as_ref()
                    .and_then(|context| context.codex.as_ref()),
            ));
            if fidelity == ui::HistoryRequestContextFidelity::Exact
                && let (Some(frozen), Some(chunk_refs)) = (frozen.as_ref(), exact_chunks)
            {
                let chunk_size = if frozen.prompt_chunks.is_empty() {
                    frozen.layout.byte_len.max(1)
                } else {
                    DEFAULT_CHUNK_BYTES
                };
                let chunk_count = chunk_refs.len();
                let loader =
                    move |chunk_index: usize| -> preparation::prompt_inspect::ChunkFuture<'_> {
                        let reference = chunk_refs[chunk_index].clone();
                        let data = data.clone();
                        Box::pin(async move {
                            let expected_bytes = reference.bytes as usize;
                            data.with_content(run, &reference, move |reader| {
                                let mut buf = Vec::with_capacity(expected_bytes);
                                reader.read_to_end(&mut buf)?;
                                Ok(buf)
                            })
                            .await
                            .map_err(|error| std::io::Error::other(error.to_string()))
                        })
                    };
                let page = inspect_frozen_messages(
                    &frozen.layout,
                    FrozenInspectOptions {
                        chunk_count,
                        chunk_size,
                        start,
                        limit: MESSAGES_PAGE_SIZE,
                        target_origin,
                    },
                    cancellation,
                    &loader,
                )
                .await
                .map_err(|error| error.to_string())?;
                return Ok(ui::HistoryRequestContext::Messages {
                    fidelity: ui::HistoryRequestContextFidelity::Exact,
                    total_count: page.total_messages as u64,
                    messages: page
                        .messages
                        .into_iter()
                        .map(map_inspected_message)
                        .collect(),
                    next_cursor: page.next_index.map(|index| index.to_string()),
                });
            }

            let reconstructed = reconstruct_messages_offline(
                state,
                data,
                cut,
                run,
                snapshot_path,
                is_baka_memory_session,
                &spec,
                frozen.as_ref(),
                &surface,
                &provenance_json,
                target_origin,
                resources,
                cancellation,
            )
            .await?;
            let total = reconstructed.len();
            let end = start.saturating_add(MESSAGES_PAGE_SIZE).min(total);
            let messages = if start < total {
                reconstructed
                    .into_iter()
                    .skip(start)
                    .take(end - start)
                    .collect()
            } else {
                Vec::new()
            };
            let next_cursor = (end < total).then(|| end.to_string());
            Ok(ui::HistoryRequestContext::Messages {
                fidelity: ui::HistoryRequestContextFidelity::Reconstructed,
                total_count: total as u64,
                messages,
                next_cursor,
            })
        }
    }
}

async fn resolve_fidelity(
    data: &data::DataSource,
    run: RunId,
    frozen: Option<&FrozenInput>,
) -> Result<(ui::HistoryRequestContextFidelity, Option<Vec<ContentRef>>), String> {
    let Some(frozen) = frozen else {
        return Ok((ui::HistoryRequestContextFidelity::Reconstructed, None));
    };
    if !matches!(frozen.layout.version, 2 | 3)
        || frozen.prompt.bytes != frozen.layout.byte_len
        || (frozen.layout.version == 2 && !frozen.prompt_media.is_empty())
    {
        return Ok((ui::HistoryRequestContextFidelity::Reconstructed, None));
    }
    let chunk_refs = if frozen.prompt_chunks.is_empty() {
        vec![frozen.prompt.clone()]
    } else {
        frozen.prompt_chunks.clone()
    };
    let readable = data
        .all_contents_available(run, chunk_refs.clone())
        .await
        .map_err(|error| error.to_string())?;
    if readable {
        Ok((ui::HistoryRequestContextFidelity::Exact, Some(chunk_refs)))
    } else {
        Ok((ui::HistoryRequestContextFidelity::Reconstructed, None))
    }
}

fn parse_offset_cursor(cursor: Option<&str>) -> Result<usize, String> {
    let Some(raw) = cursor else {
        return Ok(0);
    };
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("agent_cursor_invalid".into());
    }
    raw.parse::<usize>()
        .map_err(|_| "agent_cursor_invalid".to_owned())
}

fn build_parameters(
    spec: &RequestSpec,
    provenance: &RequestContextEvidence,
    frozen: Option<&FrozenInput>,
) -> ui::HistoryRequestContextParameters {
    ui::HistoryRequestContextParameters {
        model_id: spec.accounting.model_id.clone(),
        provider_id: provenance
            .model_context
            .as_ref()
            .map(|context| context.provider_id.clone()),
        connection_slug: spec.accounting.binding.connection_slug.clone(),
        service_tier: frozen.and_then(|value| value.accepted.service_tier.clone()),
        thinking_level: frozen.and_then(|value| value.accepted.thinking_level),
        tool_mode: frozen.map(|value| match value.accepted.tool_mode {
            ToolMode::Direct => "direct".into(),
            ToolMode::CodeMode => "code_mode".into(),
        }),
        tool_choice: frozen.map(|value| match value.tool_choice {
            ToolChoiceMode::Auto => "auto".into(),
            ToolChoiceMode::None => "none".into(),
            ToolChoiceMode::Required => "required".into(),
        }),
        max_output_tokens: spec.composition.max_output_tokens,
        protocol: spec.protocol.clone(),
        wire_format: frozen.map(|value| match value.wire.format {
            WireFormat::ChatCompletions => "chat_completions".into(),
            WireFormat::Responses => "responses".into(),
            WireFormat::Anthropic => "anthropic".into(),
        }),
        operation: provenance
            .model_context
            .as_ref()
            .map(|context| match context.operation {
                ModelOperation::Inference => "inference".into(),
                ModelOperation::CodexCompaction => "codex_compaction".into(),
            }),
        request_compression: provenance.request_compression.and_then(
            |compression| match compression {
                RequestCompression::Zstd => Some("zstd".into()),
                RequestCompression::None => None,
            },
        ),
    }
}

fn build_compaction_info(
    spec: &RequestSpec,
    provenance: &RequestContextEvidence,
) -> Option<ui::HistoryRequestCompactionInfo> {
    let is_compaction_request =
        provenance.compaction_request.is_some() || spec.accounting.purpose == ModelPurpose::Summary;
    if provenance.previous_checkpoint_id.is_none()
        && spec.compaction_recovery.is_none()
        && spec.summary_repair_of.is_none()
        && !is_compaction_request
    {
        return None;
    }
    Some(ui::HistoryRequestCompactionInfo {
        previous_checkpoint_id: provenance.previous_checkpoint_id.clone(),
        compaction_recovery_of: spec.compaction_recovery,
        summary_repair_of: spec.summary_repair_of,
        is_compaction_request,
    })
}

fn render_system_text(system: Option<&str>, dynamic_context: &[String]) -> String {
    let mut parts = Vec::new();
    if let Some(text) = system
        && !text.is_empty()
    {
        parts.push(text);
    }
    for ctx in dynamic_context {
        if !ctx.is_empty() {
            parts.push(ctx.as_str());
        }
    }
    parts.join("\n\n")
}

fn build_system_prompt(
    surface: &CompositionSurface,
    dynamic_context: &[String],
) -> Option<ui::HistoryRequestSystemPrompt> {
    let rendered = render_system_text(surface.system_prompt.as_deref(), dynamic_context);
    if rendered.is_empty() && surface.sources.is_empty() {
        return None;
    }
    let mut blocks = Vec::new();
    if let Some(base_text) = surface.system_prompt.as_deref()
        && !base_text.is_empty()
    {
        split_system_blocks(base_text, &mut blocks);
    }
    for (idx, ctx) in dynamic_context.iter().enumerate() {
        if ctx.is_empty() {
            continue;
        }
        let label = if dynamic_context.len() == 1 {
            "Dynamic Context".to_owned()
        } else {
            format!("Dynamic Context #{}", idx + 1)
        };
        let bytes = ctx.len() as u64;
        blocks.push(ui::HistoryRequestSystemBlock {
            kind: ui::HistoryRequestSystemBlockKind::DynamicContext,
            label,
            text: ctx.clone(),
            bytes,
            estimated_tokens: bytes.div_ceil(3),
        });
    }
    let sources = surface.sources.iter().map(map_source_revision).collect();
    Some(ui::HistoryRequestSystemPrompt {
        rendered,
        blocks,
        sources,
    })
}

fn split_system_blocks(text: &str, out: &mut Vec<ui::HistoryRequestSystemBlock>) {
    const MARKERS: &[(&str, ui::HistoryRequestSystemBlockKind, &str)] = &[
        (
            "<global_instruction>",
            ui::HistoryRequestSystemBlockKind::GlobalInstructions,
            "Global Instructions",
        ),
        (
            "<workspace_instructions",
            ui::HistoryRequestSystemBlockKind::WorkspaceInstructions,
            "Workspace Instructions",
        ),
        (
            "<available_skills>",
            ui::HistoryRequestSystemBlockKind::Skills,
            "Available Skills",
        ),
        (
            "Available skills",
            ui::HistoryRequestSystemBlockKind::Skills,
            "Available Skills",
        ),
        (
            "可用的本地技能",
            ui::HistoryRequestSystemBlockKind::Skills,
            "Available Skills",
        ),
        (
            "# Session Role",
            ui::HistoryRequestSystemBlockKind::Role,
            "Session Role",
        ),
        (
            "# 会话角色",
            ui::HistoryRequestSystemBlockKind::Role,
            "Session Role",
        ),
        (
            "<session_instructions>",
            ui::HistoryRequestSystemBlockKind::SessionInstructions,
            "Session Instructions",
        ),
        (
            "# Available Roles",
            ui::HistoryRequestSystemBlockKind::AvailableRoles,
            "Available Roles",
        ),
        (
            "# 可用角色",
            ui::HistoryRequestSystemBlockKind::AvailableRoles,
            "Available Roles",
        ),
    ];

    let mut cuts: Vec<(usize, ui::HistoryRequestSystemBlockKind, &str)> = Vec::new();
    for &(needle, kind, label) in MARKERS {
        let mut search_from = 0;
        while let Some(rel) = text[search_from..].find(needle) {
            let pos = search_from + rel;
            let at_line_start = pos == 0 || text.as_bytes()[pos - 1] == b'\n';
            if at_line_start && !cuts.iter().any(|(existing, _, _)| *existing == pos) {
                cuts.push((pos, kind, label));
            }
            search_from = pos + needle.len();
        }
    }
    cuts.sort_by_key(|(pos, _, _)| *pos);

    if cuts.is_empty() {
        let bytes = text.len() as u64;
        out.push(ui::HistoryRequestSystemBlock {
            kind: ui::HistoryRequestSystemBlockKind::BaseInstructions,
            label: "Base Instructions".into(),
            text: text.to_owned(),
            bytes,
            estimated_tokens: bytes.div_ceil(3),
        });
        return;
    }

    if cuts[0].0 > 0 {
        let slice = text[..cuts[0].0].trim_end();
        if !slice.is_empty() {
            let bytes = slice.len() as u64;
            out.push(ui::HistoryRequestSystemBlock {
                kind: ui::HistoryRequestSystemBlockKind::BaseInstructions,
                label: "Base Instructions".into(),
                text: slice.to_owned(),
                bytes,
                estimated_tokens: bytes.div_ceil(3),
            });
        }
    }

    for i in 0..cuts.len() {
        let (start, kind, label) = cuts[i];
        let end = cuts.get(i + 1).map_or(text.len(), |(pos, _, _)| *pos);
        let slice = text[start..end].trim();
        if !slice.is_empty() {
            let bytes = slice.len() as u64;
            out.push(ui::HistoryRequestSystemBlock {
                kind,
                label: label.to_owned(),
                text: slice.to_owned(),
                bytes,
                estimated_tokens: bytes.div_ceil(3),
            });
        }
    }
}

fn map_source_revision(source: &SourceRevision) -> ui::HistoryRequestSourceRevision {
    let kind = match source.kind {
        SourceKind::ModelAdapter => "model_adapter",
        SourceKind::ModelProvider => "model_provider",
        SourceKind::Input => "input",
        SourceKind::Tool => "tool",
        SourceKind::PromptSection => "prompt_section",
        SourceKind::PromptVariable => "prompt_variable",
        SourceKind::PromptContext => "prompt_context",
    };
    ui::HistoryRequestSourceRevision {
        kind: kind.into(),
        name: source.name.clone(),
        package_id: source.package_id.clone(),
        entry_id: source.entry_id.clone(),
        revision: source.revision.clone(),
    }
}

fn map_inspected_message(message: InspectedMessage) -> ui::HistoryRequestContextMessage {
    ui::HistoryRequestContextMessage {
        index: message.index as u64,
        role: match message.role {
            MessageRole::System => ui::HistoryRequestContextRole::System,
            MessageRole::User => ui::HistoryRequestContextRole::User,
            MessageRole::Assistant => ui::HistoryRequestContextRole::Assistant,
            MessageRole::Tool => ui::HistoryRequestContextRole::Tool,
        },
        is_pinned_memory: message.is_pinned_memory,
        is_native_checkpoint: message.is_native_checkpoint,
        parts: message.parts.into_iter().map(map_inspected_part).collect(),
    }
}

fn map_inspected_opaque(meta: InspectedOpaqueMetadata) -> ui::HistoryRequestOpaqueMetadata {
    ui::HistoryRequestOpaqueMetadata {
        opaque_type: meta.opaque_type,
        origin: meta.origin,
        digest: meta.digest,
        bytes: meta.bytes,
        replayable: meta.replayable,
    }
}

fn map_inspected_media(media: InspectedMedia) -> ui::HistoryRequestMediaDescriptor {
    let media_ref = media
        .digest
        .map(|digest| ui::HistoryRequestMediaRef::Content {
            digest,
            bytes: media.bytes,
        });
    ui::HistoryRequestMediaDescriptor {
        media_type: media.media_type,
        bytes: Some(media.bytes),
        width: None,
        height: None,
        handling: media.handling,
        detail: media.detail,
        media_ref,
    }
}

fn map_inspected_part(part: InspectedPart) -> ui::HistoryRequestContextPart {
    match part {
        InspectedPart::Text(text) => ui::HistoryRequestContextPart::Text {
            text: text.text,
            truncated: text.truncated,
            total_bytes: text.total_bytes,
        },
        InspectedPart::Reasoning { text, opaque } => ui::HistoryRequestContextPart::Reasoning {
            text: text.as_ref().map(|value| value.text.clone()),
            truncated: text.as_ref().is_some_and(|value| value.truncated),
            total_bytes: text.as_ref().map_or(0, |value| value.total_bytes),
            opaque: opaque.map(map_inspected_opaque),
        },
        InspectedPart::OpaqueCompaction(meta) => ui::HistoryRequestContextPart::OpaqueCompaction {
            metadata: map_inspected_opaque(meta),
        },
        InspectedPart::Media(media) => ui::HistoryRequestContextPart::Media {
            media: map_inspected_media(media),
        },
        InspectedPart::ToolCall {
            tool_call_id,
            tool_name,
            input,
            input_is_json,
            provider_executed,
        } => ui::HistoryRequestContextPart::ToolCall {
            tool_call_id,
            tool_name,
            input: input.text,
            input_is_json,
            input_truncated: input.truncated,
            input_total_bytes: input.total_bytes,
            provider_executed,
        },
        InspectedPart::ToolResult {
            tool_call_id,
            tool_name,
            is_error,
            is_notification,
            parts,
        } => ui::HistoryRequestContextPart::ToolResult {
            tool_call_id,
            tool_name,
            is_error,
            is_notification,
            parts: parts
                .into_iter()
                .map(|part| match part {
                    InspectedToolOutputPart::Text { text, is_json } => {
                        ui::HistoryRequestContextToolOutputPart::Text {
                            text: text.text,
                            truncated: text.truncated,
                            total_bytes: text.total_bytes,
                            is_json,
                        }
                    }
                    InspectedToolOutputPart::Media(media) => {
                        ui::HistoryRequestContextToolOutputPart::Media {
                            media: map_inspected_media(media),
                        }
                    }
                })
                .collect(),
        },
    }
}

enum ReconstructedEntry {
    Message(ReconstructedMessage),
    Inspected(InspectedMessage),
}

/// Matches live prompt assembly (`catalog.contains("SendUser")`), including default Code Mode
/// where `SendUser` is nestable and omitted from top-level `surface.tools`.
async fn request_includes_send_user(
    data: &data::DataSource,
    target_run: RunId,
    spec: &RequestSpec,
    tool_selection: &ContentRef,
    surface: &CompositionSurface,
) -> bool {
    if let Some(reference) = &spec.tool_contracts
        && let Ok(contracts) =
            data::content::<BTreeMap<String, String>>(data, target_run, reference).await
    {
        return contracts.contains_key("SendUser");
    }
    #[derive(serde::Deserialize)]
    struct ToolSelectionEntry {
        name: String,
    }
    #[derive(serde::Deserialize)]
    struct ToolSelectionNames {
        definitions: Vec<ToolSelectionEntry>,
    }
    if let Ok(selection) =
        data::content::<ToolSelectionNames>(data, target_run, tool_selection).await
    {
        return selection
            .definitions
            .iter()
            .any(|tool| tool.name == "SendUser");
    }
    surface.tools.iter().any(|tool| tool.name == "SendUser")
}

#[derive(Clone, Copy)]
struct ReconstructConfig {
    exclude_memory_tools: bool,
    include_user_message_ids: bool,
    media_projection: MediaProjection,
    target_origin: Option<ReplayOrigin>,
    chat_completions: bool,
}

#[expect(
    clippy::too_many_arguments,
    reason = "Offline reconstruction carries scoped read-only state, source fence, memory policy, request spec, surface, provenance, resources and cancellation"
)]
async fn reconstruct_messages_offline(
    state: &maka_agent_state::Store,
    data: &data::DataSource,
    outer_cut: &HistoryCut,
    target_run: RunId,
    snapshot_path: &[RunId],
    is_baka_memory_session: bool,
    spec: &RequestSpec,
    frozen: Option<&FrozenInput>,
    surface: &CompositionSurface,
    provenance_json: &Value,
    target_origin: Option<ReplayOrigin>,
    resources: &ModelPreparationResources,
    cancellation: &tokio_util::sync::CancellationToken,
) -> Result<Vec<ui::HistoryRequestContextMessage>, String> {
    let source_capture: RequestSource =
        data::content(data, target_run, &spec.source_capture).await?;
    let modalities: InputModalities = provenance_json
        .get("modelInputPolicy")
        .and_then(|policy| policy.get("modalities"))
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_default();
    let video_view_available = surface.tools.iter().any(|tool| tool.name == "VideoView");
    let media_projection = MediaProjection::new(modalities, video_view_available);

    let reader = match data {
        data::DataSource::Live { .. } => {
            if source_capture.current.owner != outer_cut.owner
                || source_capture.current.session != outer_cut.session
                || source_capture.current.through_sequence > outer_cut.through_sequence
            {
                return Err("agent_history_source_missing".into());
            }
            HistorySource::live(state, &source_capture.current)
        }
        data::DataSource::Snapshot(snapshot) => {
            HistorySource::Snapshot(snapshot.clone(), snapshot_path.to_vec())
        }
    };
    // Pre-turn summaries capture source_capture.current before target_run is admitted, and target
    // step steering/notifications are committed after source_capture.current. Read target_run
    // metadata and target-step refs through outer_cut (still fenced by caller's authorized through).
    let target_step_reader = match data {
        data::DataSource::Live { .. } => HistorySource::live(state, outer_cut),
        data::DataSource::Snapshot(snapshot) => {
            HistorySource::Snapshot(snapshot.clone(), snapshot_path.to_vec())
        }
    };

    let target_view = target_step_reader
        .view(target_run)
        .await
        .map_err(|error| error.to_string())?;
    let include_user_message_ids = request_includes_send_user(
        data,
        target_run,
        spec,
        &target_view.spec.tool_selection,
        surface,
    )
    .await;
    let exclude_memory_tools = !is_baka_memory_session;
    let config = ReconstructConfig {
        exclude_memory_tools,
        include_user_message_ids,
        media_projection,
        target_origin,
        chat_completions: frozen
            .is_some_and(|frozen| frozen.wire.format == WireFormat::ChatCompletions),
    };

    let mut entries: Vec<ReconstructedEntry> = Vec::new();
    let system_text = render_system_text(
        surface.system_prompt.as_deref(),
        &spec.composition.dynamic_context,
    );
    if !system_text.is_empty() {
        entries.push(ReconstructedEntry::Message(ReconstructedMessage {
            message: Message::System {
                content: system_text,
                provider_options: None,
            },
            replay_origin: None,
            is_native_checkpoint: false,
        }));
    }

    let mut target_state = reconstruct_history_source(
        &reader,
        Some((target_run, source_capture.current_revision)),
        Some(source_capture.current.through_sequence),
        config,
        resources,
        cancellation,
        &mut entries,
    )
    .await
    .map_err(|error| error.to_string())?;

    if spec.accounting.purpose == ModelPurpose::Main {
        let mut step_messages = Vec::new();
        append_step_steering_and_notifications_readonly(
            &target_step_reader,
            &target_view,
            spec,
            frozen,
            &mut target_state.steering,
            &mut target_state.notifications,
            include_user_message_ids,
            media_projection,
            resources,
            cancellation,
            &mut step_messages,
        )
        .await
        .map_err(|error| error.to_string())?;
        entries.extend(step_messages.into_iter().map(ReconstructedEntry::Message));
    }

    let messages = entries
        .into_iter()
        .enumerate()
        .map(|(index, entry)| match entry {
            ReconstructedEntry::Message(item) => {
                map_reconstructed_message(index as u64, item, target_origin)
            }
            ReconstructedEntry::Inspected(mut item) => {
                item.index = index;
                map_inspected_message(item)
            }
        })
        .collect();
    Ok(messages)
}

async fn load_recall_output_jsons_for_calls(
    reader: &HistorySource<'_>,
    baseline_sequence: u64,
    needed_calls: &std::collections::BTreeSet<String>,
    cancellation: &tokio_util::sync::CancellationToken,
) -> Result<std::collections::BTreeMap<String, Value>, maka_agent_engine::RunError> {
    let mut found = std::collections::BTreeMap::new();
    if needed_calls.is_empty() {
        return Ok(found);
    }
    let mut before = None;
    loop {
        if cancellation.is_cancelled() {
            return Err(maka_agent_engine::RunError::Cancelled);
        }
        let (items, next) = reader.previous_page(before, 256).await?;
        for item in items.into_iter().rev() {
            if item.sequence > baseline_sequence {
                continue;
            }
            if let Fact::ToolResultAccepted { tool, .. } = &item.recorded.fact
                && needed_calls.contains(&tool.call)
                && !found.contains_key(&tool.call)
                && let Some(json) = crate::owner::driver_model::replay::load_recall_output_json(
                    reader,
                    item.recorded.run,
                    &item.recorded,
                )
                .await
            {
                found.insert(tool.call.clone(), json);
                if found.len() == needed_calls.len() {
                    return Ok(found);
                }
            }
        }
        match next {
            Some(cursor) => before = Some(cursor),
            None => break,
        }
    }
    Ok(found)
}

fn filter_inspected_memory_tools(
    mut message: InspectedMessage,
    exclude_memory_tools: bool,
    recall_jsons: &std::collections::BTreeMap<String, Value>,
) -> Option<InspectedMessage> {
    if !exclude_memory_tools {
        return Some(message);
    }
    message.parts.retain_mut(|part| match part {
        InspectedPart::ToolCall { tool_name, .. } => {
            !maka_agent_state::recall::is_manage_memory_tool_name(tool_name)
        }
        InspectedPart::ToolResult {
            tool_call_id,
            tool_name,
            parts,
            ..
        } => {
            if maka_agent_state::recall::is_manage_memory_tool_name(tool_name) {
                return false;
            }
            if tool_name == "Recall" {
                let Some(recall_json) = recall_jsons.get(tool_call_id) else {
                    // Fail closed when original Recall JSON is unavailable, because paginated
                    // continuations can start mid-fact without a "Memory fact: " prefix.
                    return false;
                };
                for output_part in parts.iter_mut() {
                    if let InspectedToolOutputPart::Text { text, .. } = output_part {
                        let mut output =
                            maka_model::prompt::ToolOutput::Text(std::mem::take(&mut text.text));
                        crate::owner::driver_model::replay::strip_memory_facts_from_tool_output(
                            &mut output,
                            Some(recall_json),
                        );
                        if let maka_model::prompt::ToolOutput::Text(sanitized) = output {
                            if !text.truncated {
                                text.total_bytes = sanitized.len() as u64;
                            }
                            text.text = sanitized;
                        }
                    }
                }
            }
            true
        }
        _ => true,
    });
    (!message.parts.is_empty()).then_some(message)
}

async fn append_request_base_readonly(
    reader: &HistorySource<'_>,
    baseline_sequence: u64,
    run: RunId,
    request: &RequestSpec,
    config: ReconstructConfig,
    cancellation: &tokio_util::sync::CancellationToken,
    out: &mut Vec<ReconstructedEntry>,
) -> Result<(), maka_agent_engine::RunError> {
    let frozen: FrozenInput = reader.decode(run, &request.request).await?;
    if !matches!(frozen.layout.version, 2 | 3)
        || frozen.prompt.bytes != frozen.layout.byte_len
        || (frozen.layout.version == 2 && !frozen.prompt_media.is_empty())
    {
        return Ok(());
    }
    let chunk_refs = if frozen.prompt_chunks.is_empty() {
        vec![frozen.prompt.clone()]
    } else {
        frozen.prompt_chunks.clone()
    };
    let chunk_count = chunk_refs.len();
    let chunk_size = if frozen.prompt_chunks.is_empty() {
        frozen.layout.byte_len.max(1)
    } else {
        DEFAULT_CHUNK_BYTES
    };
    let reader_clone = reader.clone();
    let loader = move |chunk_index: usize| -> preparation::prompt_inspect::ChunkFuture<'_> {
        let reference = chunk_refs[chunk_index].clone();
        let reader = reader_clone.clone();
        Box::pin(async move {
            let expected = reference.bytes as usize;
            let bytes = match &reader {
                HistorySource::Live { history, cut, .. } => {
                    history
                        .with_content(cut, run, &reference, move |r| {
                            let mut buf = Vec::with_capacity(expected);
                            r.read_to_end(&mut buf)?;
                            Ok(buf)
                        })
                        .await
                }
                HistorySource::Snapshot(snapshot, _) => {
                    snapshot
                        .with_content(run, &reference, move |r| {
                            let mut buf = Vec::with_capacity(expected);
                            r.read_to_end(&mut buf)?;
                            Ok(buf)
                        })
                        .await
                }
            }
            .map_err(|error| std::io::Error::other(error.to_string()))?;
            Ok(bytes)
        })
    };
    let mut start = 0usize;
    let mut recall_jsons = std::collections::BTreeMap::new();
    loop {
        let page = inspect_frozen_messages(
            &frozen.layout,
            FrozenInspectOptions {
                chunk_count,
                chunk_size,
                start,
                limit: 64,
                target_origin: config.target_origin,
            },
            cancellation,
            &loader,
        )
        .await?;
        if config.exclude_memory_tools {
            let needed_calls: std::collections::BTreeSet<String> = page
                .messages
                .iter()
                .flat_map(|msg| msg.parts.iter())
                .filter_map(|part| match part {
                    InspectedPart::ToolResult {
                        tool_call_id,
                        tool_name,
                        ..
                    } if tool_name == "Recall" && !recall_jsons.contains_key(tool_call_id) => {
                        Some(tool_call_id.clone())
                    }
                    _ => None,
                })
                .collect();
            if !needed_calls.is_empty() {
                recall_jsons.extend(
                    load_recall_output_jsons_for_calls(
                        reader,
                        baseline_sequence,
                        &needed_calls,
                        cancellation,
                    )
                    .await?,
                );
            }
        }
        for msg in page.messages {
            // Skip the baseline's own System and pinned-memory User messages (matches driver_model::append_frozen_base).
            if msg.role == MessageRole::System || msg.is_pinned_memory {
                continue;
            }
            if let Some(filtered) =
                filter_inspected_memory_tools(msg, config.exclude_memory_tools, &recall_jsons)
            {
                out.push(ReconstructedEntry::Inspected(filtered));
            }
        }
        match page.next_index {
            Some(next) => start = next,
            None => break,
        }
    }
    Ok(())
}

fn reconstruct_history_source<'a>(
    reader: &'a HistorySource<'a>,
    current_run_limit: Option<(RunId, u64)>,
    max_sequence: Option<u64>,
    config: ReconstructConfig,
    resources: &'a ModelPreparationResources,
    cancellation: &'a tokio_util::sync::CancellationToken,
    out: &'a mut Vec<ReconstructedEntry>,
) -> std::pin::Pin<
    Box<
        dyn std::future::Future<Output = Result<ReadOnlyReplayState, maka_agent_engine::RunError>>
            + Send
            + 'a,
    >,
> {
    Box::pin(async move {
        if cancellation.is_cancelled() {
            return Err(maka_agent_engine::RunError::Cancelled);
        }
        if let Some(snapshot) = reader.as_snapshot() {
            let manifest = snapshot.manifest().await?;
            if matches!(manifest.origin, SnapshotOrigin::Imported { .. }) {
                let mut imported = Vec::new();
                reconstruct_imported_snapshot(
                    snapshot,
                    reader.source_path(),
                    config.media_projection,
                    config.chat_completions,
                    resources,
                    cancellation,
                    &mut imported,
                )
                .await?;
                out.extend(imported.into_iter().map(ReconstructedEntry::Message));
                return Ok(ReadOnlyReplayState::default());
            }
        }

        enum ScanBase {
            Request {
                sequence: u64,
                run: RunId,
                request: Box<RequestSpec>,
            },
            Compacted {
                run: RunId,
                baseline: ContentRef,
            },
            Snapshot {
                run: RunId,
            },
        }

        let (base, mut order, min_seen) = if let Some((history, cut)) = reader.as_live() {
            let plan = history.project_base_plan(cut).await?;
            let (base, min_seen) = match plan.base {
                ProjectBase::Request {
                    sequence,
                    run,
                    request,
                } => (
                    Some(ScanBase::Request {
                        sequence,
                        run,
                        request,
                    }),
                    Some(sequence),
                ),
                ProjectBase::Compacted {
                    sequence,
                    run,
                    baseline,
                    ..
                } => (Some(ScanBase::Compacted { run, baseline }), Some(sequence)),
                ProjectBase::Snapshot { sequence, run } => {
                    (Some(ScanBase::Snapshot { run }), Some(sequence))
                }
                ProjectBase::None | ProjectBase::UnsupportedNonLocal { .. } => (None, None),
            };
            (base, plan.order, min_seen)
        } else {
            let mut base = None;
            let mut order = BTreeMap::<u64, (RunId, u64)>::new();
            let mut before = None;
            let mut min_seen = None;
            'scan: loop {
                if cancellation.is_cancelled() {
                    return Err(maka_agent_engine::RunError::Cancelled);
                }
                let (items, next) = reader.previous_page(before, 256).await?;
                for item in items.into_iter().rev() {
                    if max_sequence.is_some_and(|bound| item.sequence > bound) {
                        continue;
                    }
                    min_seen = Some(item.sequence);
                    order
                        .entry(item.admission_sequence)
                        .or_insert((item.recorded.run, item.recorded.revision));
                    match &item.recorded.fact {
                        Fact::RunAdmitted { .. } => {
                            let source = reader.run_source(item.recorded.run).await?;
                            if !matches!(source.spec.origin, RunOrigin::Local) {
                                base = Some(ScanBase::Snapshot {
                                    run: item.recorded.run,
                                });
                                break 'scan;
                            }
                        }
                        Fact::StepPrepared {
                            step,
                            adjudications,
                            ..
                        } if !adjudications.is_empty() => {
                            let request = reader.request(item.recorded.run, *step).await?;
                            if !request.adjudications.is_empty() {
                                base = Some(ScanBase::Request {
                                    sequence: item.sequence,
                                    run: item.recorded.run,
                                    request: Box::new(request),
                                });
                                break 'scan;
                            }
                        }
                        Fact::ContextCompacted { baseline, .. } => {
                            base = Some(ScanBase::Compacted {
                                run: item.recorded.run,
                                baseline: baseline.clone(),
                            });
                            break 'scan;
                        }
                        _ => {}
                    }
                }
                before = next;
                if before.is_none() {
                    break;
                }
            }
            (base, order, min_seen)
        };

        let mut covered_through: Option<u64> = None;
        match base {
            Some(ScanBase::Request {
                sequence,
                run,
                request,
            }) => {
                append_request_base_readonly(
                    reader,
                    sequence,
                    run,
                    &request,
                    config,
                    cancellation,
                    out,
                )
                .await?;
                covered_through = Some(sequence);
            }
            Some(ScanBase::Snapshot { run }) => {
                let nested = reader.nested(run).await?;
                reconstruct_history_source(
                    &nested,
                    None,
                    None,
                    config,
                    resources,
                    cancellation,
                    out,
                )
                .await?;
            }
            Some(ScanBase::Compacted { run, baseline }) => {
                let compacted: CompactedContext = reader.decode(run, &baseline).await?;
                let producer = compacted.summary_origin.map_or(run, |origin| origin.run);
                let capture: RequestSource =
                    reader.decode(producer, &compacted.source_capture).await?;
                let run_source = reader.run_source(run).await?;
                let language = run_source.spec.language;
                match &compacted.checkpoint.summary {
                    CheckpointContent::Text(text) => {
                        let guidance =
                            maka_agent_facts::i18n::driver::checkpoint_snapshot_guidance(language);
                        out.push(ReconstructedEntry::Message(ReconstructedMessage {
                            message: Message::user(format!("{guidance}{text}")),
                            replay_origin: None,
                            is_native_checkpoint: false,
                        }));
                    }
                    CheckpointContent::CodexNative {
                        item_digest,
                        estimated_tokens,
                    } => {
                        let summary_model_id = reader
                            .request(producer, compacted.checkpoint.summary_step_id)
                            .await
                            .ok()
                            .map(|req| req.accounting.model_id);
                        let origin = compacted
                            .native
                            .as_ref()
                            .zip(summary_model_id.as_deref())
                            .map(|(native, model_id)| {
                                ReplayOrigin::observed(model_id, Some(&native.producer))
                            });
                        out.push(ReconstructedEntry::Message(ReconstructedMessage {
                            message: Message::Assistant {
                                content: vec![AssistantPart::CodexCompaction {
                                    item: serde_json::json!({
                                        "type": "compaction",
                                        "digest": item_digest,
                                        "estimatedTokens": estimated_tokens,
                                    }),
                                }],
                                provider_options: None,
                            },
                            replay_origin: origin,
                            is_native_checkpoint: true,
                        }));
                    }
                }
                if let Some(text) = compacted.work_facts_text(language) {
                    out.push(ReconstructedEntry::Message(ReconstructedMessage {
                        message: Message::user(text),
                        replay_origin: None,
                        is_native_checkpoint: false,
                    }));
                }
                let through = capture.current.through_sequence;
                covered_through = Some(through);
                if let Some((history, cut)) = reader.as_live() {
                    if min_seen.is_some_and(|bound| bound > through.saturating_add(1)) {
                        order = history.run_order_after(cut, through).await?;
                    }
                } else {
                    let mut cursor = min_seen;
                    while let Some(bound) = cursor {
                        if bound <= through.saturating_add(1) {
                            break;
                        }
                        let (items, next) = reader.previous_page(Some(bound), 256).await?;
                        let mut done = false;
                        for item in items.into_iter().rev() {
                            if item.sequence <= through {
                                done = true;
                                break;
                            }
                            if max_sequence.is_some_and(|limit| item.sequence > limit) {
                                continue;
                            }
                            order
                                .entry(item.admission_sequence)
                                .or_insert((item.recorded.run, item.recorded.revision));
                        }
                        if done {
                            break;
                        }
                        cursor = next;
                    }
                }
            }
            None => {}
        }

        let mut target_state = ReadOnlyReplayState::default();
        for (admission, (run, _revision)) in order {
            if cancellation.is_cancelled() {
                return Err(maka_agent_engine::RunError::Cancelled);
            }
            let covered_rev = match covered_through {
                Some(cov) if admission <= cov => reader.run_revision_through(run, cov).await?,
                _ => 0,
            };
            let include_input = !covered_through.is_some_and(|cov| admission <= cov);
            let source = reader.run_source(run).await?;
            if !matches!(source.spec.origin, RunOrigin::Local) {
                continue;
            }
            let view = reader.view(run).await?;
            let is_target_run = current_run_limit.is_some_and(|(target, _)| target == run);
            let up_to_revision = match current_run_limit {
                Some((target, rev)) if target == run => rev,
                _ => view.revision,
            };
            if !include_input && covered_rev >= up_to_revision && !is_target_run {
                continue;
            }

            if include_input
                && let Ok(run_input) = reader.decode::<RunInput>(run, &source.spec.input).await
            {
                match run_input {
                    RunInput::Message {
                        content,
                        source_messages,
                        ..
                    } => {
                        let scope = SessionScope {
                            owner: source.spec.owner.clone(),
                            session: source.spec.session_id.clone(),
                        };
                        if source_messages.is_empty() {
                            let msg = preparation::project_input_from(
                                reader.media_source(scope.into()),
                                &content,
                                source.spec.language,
                                config.media_projection,
                                false,
                                None,
                                None,
                                resources,
                                cancellation,
                            )
                            .await?;
                            out.push(ReconstructedEntry::Message(ReconstructedMessage {
                                message: msg,
                                replay_origin: None,
                                is_native_checkpoint: false,
                            }));
                        } else {
                            for src in &source_messages {
                                let msg = preparation::project_input_from(
                                    reader.media_source(scope.clone().into()),
                                    &src.message.content,
                                    source.spec.language,
                                    config.media_projection,
                                    false,
                                    src.message.origin.as_ref(),
                                    (config.include_user_message_ids
                                        && src.message.origin.is_none())
                                    .then_some(src.message.message_id.as_str()),
                                    resources,
                                    cancellation,
                                )
                                .await?;
                                out.push(ReconstructedEntry::Message(ReconstructedMessage {
                                    message: msg,
                                    replay_origin: None,
                                    is_native_checkpoint: false,
                                }));
                            }
                        }
                        if let Some(reference) = &source.spec.work_facts_delta {
                            let delta = reader.decode(run, reference).await?;
                            out.push(ReconstructedEntry::Message(ReconstructedMessage {
                                message: Message::user(work_facts_text(&source.spec, delta)?),
                                replay_origin: None,
                                is_native_checkpoint: false,
                            }));
                        }
                    }
                    RunInput::Code { .. }
                    | RunInput::ContextCompact { .. }
                    | RunInput::Continuation { .. }
                    | RunInput::CheckpointHandoff { .. }
                    | RunInput::Realtime { .. }
                    | RunInput::HistorySource { .. } => {}
                }
            }

            let failure_note = if is_target_run {
                FailureNote::Omit
            } else {
                FailureNote::Include
            };
            let mut run_messages = Vec::new();
            let state = replay_run_facts_readonly(
                reader,
                &view,
                ReadOnlyReplayOptions {
                    start_after_revision: covered_rev,
                    up_to_revision,
                    exclude_memory_tools: config.exclude_memory_tools,
                    include_user_message_ids: config.include_user_message_ids,
                    media_projection: config.media_projection,
                    failure_note,
                },
                resources,
                cancellation,
                &mut run_messages,
            )
            .await?;
            out.extend(run_messages.into_iter().map(ReconstructedEntry::Message));
            if is_target_run {
                target_state = state;
            }
        }
        Ok(target_state)
    })
}

async fn reconstruct_imported_snapshot(
    snapshot: &maka_agent_state::session_history::snapshot::Snapshot,
    path: &[RunId],
    media_projection: MediaProjection,
    chat_completions: bool,
    resources: &ModelPreparationResources,
    cancellation: &tokio_util::sync::CancellationToken,
    out: &mut Vec<ReconstructedMessage>,
) -> Result<(), maka_agent_engine::RunError> {
    let view = ImportedView {
        snapshot,
        path,
        media_projection,
        resources,
        cancellation,
    };
    let mut calls = ImportedCalls::new(chat_completions);
    let mut assistant = Vec::new();
    let mut after = None;
    loop {
        if cancellation.is_cancelled() {
            return Err(maka_agent_engine::RunError::Cancelled);
        }
        let page = snapshot.model_messages(after, 128).await?;
        for (ordinal, msg) in page.items {
            let scope = SessionScope {
                owner: msg.artifact_scope.owner,
                session: msg.artifact_scope.session,
            };
            for (part_ordinal, reference) in msg.parts.iter().enumerate() {
                if cancellation.is_cancelled() {
                    return Err(maka_agent_engine::RunError::Cancelled);
                }
                let position = (ordinal, part_ordinal as u64);
                calls.pass(position);
                if msg.role == HistoricalRole::Tool {
                    if calls.was_sent(position) {
                        continue;
                    }
                    let result = ImportedResult {
                        position,
                        scope: scope.clone(),
                        content: reference.clone(),
                    };
                    let (call_id, name, output) = view.result(&result).await?;
                    let Some(placed) = calls.place(&call_id, output) else {
                        continue;
                    };
                    show_assistant(&mut assistant, out);
                    let result = match placed {
                        Placed::Answer(output) => Message::tool(call_id, name, output),
                        Placed::Context(context) => {
                            view.close_calls(&mut calls, Some(position), out).await?;
                            context
                        }
                    };
                    out.push(shown(result));
                    continue;
                }
                let Some(part) = view.part(ordinal, reference).await? else {
                    continue;
                };
                match part {
                    ImportedPart::Input { content }
                        if matches!(
                            msg.role,
                            HistoricalRole::User | HistoricalRole::System | HistoricalRole::Context
                        ) =>
                    {
                        show_assistant(&mut assistant, out);
                        view.close_calls(&mut calls, Some(position), out).await?;
                        let projected = preparation::project_input_from(
                            preparation::MediaSource::Snapshot {
                                snapshot,
                                scope: scope.clone().into(),
                            },
                            &content,
                            maka_agent_facts::language::Language::EN,
                            media_projection,
                            false,
                            None,
                            None,
                            resources,
                            cancellation,
                        )
                        .await?;
                        out.push(shown(projected));
                    }
                    ImportedPart::Model { part } if msg.role == HistoricalRole::Assistant => {
                        if calls.end_before(position, &part) {
                            show_assistant(&mut assistant, out);
                            view.close_calls(&mut calls, Some(position), out).await?;
                        }
                        if let Some(projected) = preparation::assistant_part(&part)? {
                            calls.open(&projected);
                            assistant.push(projected);
                        }
                    }
                    _ => {}
                }
            }
            if calls.is_empty() {
                show_assistant(&mut assistant, out);
            }
        }
        after = page.next;
        if after.is_none() {
            break;
        }
    }
    show_assistant(&mut assistant, out);
    view.close_calls(&mut calls, None, out).await
}

fn shown(message: Message) -> ReconstructedMessage {
    ReconstructedMessage {
        message,
        replay_origin: None,
        is_native_checkpoint: false,
    }
}

fn show_assistant(parts: &mut Vec<AssistantPart>, out: &mut Vec<ReconstructedMessage>) {
    if !parts.is_empty() {
        out.push(shown(Message::Assistant {
            content: std::mem::take(parts),
            provider_options: None,
        }));
    }
}

struct ImportedView<'a> {
    snapshot: &'a maka_agent_state::session_history::snapshot::Snapshot,
    path: &'a [RunId],
    media_projection: MediaProjection,
    resources: &'a ModelPreparationResources,
    cancellation: &'a tokio_util::sync::CancellationToken,
}

impl ImportedView<'_> {
    /// A part that can't be read isn't shown.
    async fn part(
        &self,
        ordinal: u64,
        reference: &ContentRef,
    ) -> Result<Option<ImportedPart>, maka_agent_engine::RunError> {
        Ok(self
            .snapshot
            .with_imported_content(ordinal, reference, |reader| {
                Ok(serde_json::from_reader(std::io::BufReader::new(reader)).ok())
            })
            .await?)
    }

    async fn result(
        &self,
        result: &ImportedResult,
    ) -> Result<(String, String, ToolOutput), maka_agent_engine::RunError> {
        result
            .output(
                self.snapshot,
                self.path,
                maka_agent_facts::language::Language::EN,
                self.media_projection,
                self.resources,
                self.cancellation,
            )
            .await
    }

    async fn close_calls(
        &self,
        calls: &mut ImportedCalls,
        next: Option<Position>,
        out: &mut Vec<ReconstructedMessage>,
    ) -> Result<(), maka_agent_engine::RunError> {
        let answers = calls
            .close_all(self.snapshot, next, self.resources, self.cancellation)
            .await?;
        for answer in answers {
            let (id, name, output) = match answer.result {
                Some(result) => self.result(&result).await?,
                None => (answer.id, answer.name, unrecorded_result()),
            };
            out.push(shown(Message::tool(id, name, output)));
        }
        Ok(())
    }
}

fn cap_text(text: &str, max_bytes: usize) -> InspectedText {
    let total_bytes = text.len() as u64;
    if text.len() > max_bytes {
        let cut = text.floor_char_boundary(max_bytes);
        InspectedText {
            text: text[..cut].to_owned(),
            truncated: true,
            total_bytes,
        }
    } else {
        InspectedText {
            text: text.to_owned(),
            truncated: false,
            total_bytes,
        }
    }
}

fn map_reconstructed_file(
    data: &FileData,
    media_type: &str,
    provider_options: Option<&Value>,
) -> ui::HistoryRequestMediaDescriptor {
    let detail = provider_options
        .and_then(|value| value.get("openai"))
        .and_then(|value| value.get("imageDetail"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    match data {
        FileData::Source(source) => ui::HistoryRequestMediaDescriptor {
            media_type: media_type.to_owned(),
            bytes: Some(source.bytes()),
            width: None,
            height: None,
            handling: "reconstructed_media".into(),
            detail,
            media_ref: Some(ui::HistoryRequestMediaRef::Content {
                digest: source.digest().to_owned(),
                bytes: source.bytes(),
            }),
        },
        FileData::Data(encoded) => {
            // Never echo raw base64 payload back; report decoded byte estimate only.
            let estimated_bytes = (encoded.len() as u64).saturating_mul(3) / 4;
            ui::HistoryRequestMediaDescriptor {
                media_type: media_type.to_owned(),
                bytes: Some(estimated_bytes),
                width: None,
                height: None,
                handling: "inline_media".into(),
                detail,
                media_ref: None,
            }
        }
    }
}

fn map_reconstructed_tool_output(
    output: &ToolOutput,
) -> (bool, Vec<ui::HistoryRequestContextToolOutputPart>) {
    match output {
        ToolOutput::Text(text) => {
            let capped = cap_text(text, MAX_INSPECT_PART_BYTES);
            (
                false,
                vec![ui::HistoryRequestContextToolOutputPart::Text {
                    text: capped.text,
                    truncated: capped.truncated,
                    total_bytes: capped.total_bytes,
                    is_json: false,
                }],
            )
        }
        ToolOutput::ErrorText(text) => {
            let capped = cap_text(text, MAX_INSPECT_PART_BYTES);
            (
                true,
                vec![ui::HistoryRequestContextToolOutputPart::Text {
                    text: capped.text,
                    truncated: capped.truncated,
                    total_bytes: capped.total_bytes,
                    is_json: false,
                }],
            )
        }
        ToolOutput::Json(value) => {
            let raw = serde_json::to_string(value).unwrap_or_default();
            let capped = cap_text(&raw, MAX_INSPECT_PART_BYTES);
            (
                false,
                vec![ui::HistoryRequestContextToolOutputPart::Text {
                    text: capped.text,
                    truncated: capped.truncated,
                    total_bytes: capped.total_bytes,
                    is_json: true,
                }],
            )
        }
        ToolOutput::ErrorJson(value) => {
            let raw = serde_json::to_string(value).unwrap_or_default();
            let capped = cap_text(&raw, MAX_INSPECT_PART_BYTES);
            (
                true,
                vec![ui::HistoryRequestContextToolOutputPart::Text {
                    text: capped.text,
                    truncated: capped.truncated,
                    total_bytes: capped.total_bytes,
                    is_json: true,
                }],
            )
        }
        ToolOutput::Content(parts) => {
            let mapped = parts
                .iter()
                .map(|part| match part {
                    ContentPart::Text { text, .. } => {
                        let capped = cap_text(text, MAX_INSPECT_PART_BYTES);
                        ui::HistoryRequestContextToolOutputPart::Text {
                            text: capped.text,
                            truncated: capped.truncated,
                            total_bytes: capped.total_bytes,
                            is_json: false,
                        }
                    }
                    ContentPart::File {
                        data,
                        media_type,
                        provider_options,
                    } => ui::HistoryRequestContextToolOutputPart::Media {
                        media: map_reconstructed_file(data, media_type, provider_options.as_ref()),
                    },
                })
                .collect();
            (false, mapped)
        }
    }
}

fn map_reconstructed_tool_result_fields(
    tool_call_id: &str,
    tool_name: &str,
    output: &ToolOutput,
    provider_options: Option<&Value>,
) -> ui::HistoryRequestContextPart {
    let is_notification = provider_options
        .and_then(|value| value.get("maka"))
        .and_then(|value| value.get("notification"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let (is_error, parts) = map_reconstructed_tool_output(output);
    ui::HistoryRequestContextPart::ToolResult {
        tool_call_id: tool_call_id.to_owned(),
        tool_name: tool_name.to_owned(),
        is_error,
        is_notification,
        parts,
    }
}

fn map_reconstructed_tool_result(part: &ToolResult) -> ui::HistoryRequestContextPart {
    map_reconstructed_tool_result_fields(
        &part.tool_call_id,
        &part.tool_name,
        &part.output,
        part.provider_options.as_ref(),
    )
}

fn map_reconstructed_message(
    index: u64,
    item: ReconstructedMessage,
    target_origin: Option<ReplayOrigin>,
) -> ui::HistoryRequestContextMessage {
    let origin = item.replay_origin.unwrap_or(ReplayOrigin::Unattested);
    match item.message {
        Message::System { content, .. } => {
            let capped = cap_text(&content, MAX_INSPECT_PART_BYTES);
            ui::HistoryRequestContextMessage {
                index,
                role: ui::HistoryRequestContextRole::System,
                is_pinned_memory: false,
                is_native_checkpoint: false,
                parts: vec![ui::HistoryRequestContextPart::Text {
                    text: capped.text,
                    truncated: capped.truncated,
                    total_bytes: capped.total_bytes,
                }],
            }
        }
        Message::User { content, .. } => ui::HistoryRequestContextMessage {
            index,
            role: ui::HistoryRequestContextRole::User,
            is_pinned_memory: false,
            is_native_checkpoint: false,
            parts: content
                .iter()
                .map(|part| match part {
                    ContentPart::Text { text, .. } => {
                        let capped = cap_text(text, MAX_INSPECT_PART_BYTES);
                        ui::HistoryRequestContextPart::Text {
                            text: capped.text,
                            truncated: capped.truncated,
                            total_bytes: capped.total_bytes,
                        }
                    }
                    ContentPart::File {
                        data,
                        media_type,
                        provider_options,
                    } => ui::HistoryRequestContextPart::Media {
                        media: map_reconstructed_file(data, media_type, provider_options.as_ref()),
                    },
                })
                .collect(),
        },
        Message::Assistant { content, .. } => ui::HistoryRequestContextMessage {
            index,
            role: ui::HistoryRequestContextRole::Assistant,
            is_pinned_memory: false,
            is_native_checkpoint: item.is_native_checkpoint,
            parts: content
                .iter()
                .map(|part| match part {
                    AssistantPart::Text { text, .. } => {
                        let capped = cap_text(text, MAX_INSPECT_PART_BYTES);
                        ui::HistoryRequestContextPart::Text {
                            text: capped.text,
                            truncated: capped.truncated,
                            total_bytes: capped.total_bytes,
                        }
                    }
                    AssistantPart::Reasoning {
                        text,
                        provider_options,
                    } => {
                        let capped = cap_text(text, MAX_INSPECT_PART_BYTES);
                        let opaque = provider_options
                            .as_ref()
                            .and_then(|value| {
                                sanitize_opaque_value(
                                    value,
                                    "reasoning_opaque",
                                    origin,
                                    target_origin,
                                )
                            })
                            .map(map_inspected_opaque);
                        ui::HistoryRequestContextPart::Reasoning {
                            text: (!capped.text.is_empty() || capped.total_bytes > 0)
                                .then_some(capped.text),
                            truncated: capped.truncated,
                            total_bytes: capped.total_bytes,
                            opaque,
                        }
                    }
                    AssistantPart::CodexCompaction { item } => {
                        let meta =
                            sanitize_opaque_value(item, "codex_compaction", origin, target_origin)
                                .map(map_inspected_opaque)
                                .unwrap_or(ui::HistoryRequestOpaqueMetadata {
                                    opaque_type: "codex_compaction".into(),
                                    origin: None,
                                    digest: String::new(),
                                    bytes: 0,
                                    replayable: false,
                                });
                        ui::HistoryRequestContextPart::OpaqueCompaction { metadata: meta }
                    }
                    AssistantPart::ToolCall {
                        tool_call_id,
                        tool_name,
                        input,
                        provider_executed,
                        ..
                    } => {
                        let (raw, is_json) = match input {
                            maka_agent_facts::model::ToolInput::Json(value) => {
                                (serde_json::to_string(value).unwrap_or_default(), true)
                            }
                            maka_agent_facts::model::ToolInput::InvalidJson { raw } => {
                                (raw.clone(), false)
                            }
                        };
                        let capped = cap_text(&raw, MAX_INSPECT_PART_BYTES);
                        ui::HistoryRequestContextPart::ToolCall {
                            tool_call_id: tool_call_id.clone(),
                            tool_name: tool_name.clone(),
                            input: capped.text,
                            input_is_json: is_json,
                            input_truncated: capped.truncated,
                            input_total_bytes: capped.total_bytes,
                            provider_executed: *provider_executed,
                        }
                    }
                    AssistantPart::ToolResult {
                        tool_call_id,
                        tool_name,
                        output,
                        provider_options,
                    } => map_reconstructed_tool_result_fields(
                        tool_call_id,
                        tool_name,
                        output,
                        provider_options.as_ref(),
                    ),
                })
                .collect(),
        },
        Message::Tool { content, .. } => ui::HistoryRequestContextMessage {
            index,
            role: ui::HistoryRequestContextRole::Tool,
            is_pinned_memory: false,
            is_native_checkpoint: false,
            parts: content.iter().map(map_reconstructed_tool_result).collect(),
        },
    }
}
