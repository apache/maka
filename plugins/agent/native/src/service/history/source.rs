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
use futures_util::future::BoxFuture;
use maka_agent_facts::{history_snapshot::SnapshotId, model::PromptCacheUsage};
use projection::Field;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    io::Write,
};
use wire::{SourceField, SourceFormat, SourcePosition, SourceSegment};

use maka_agent_state::session_history::{
    snapshot::Snapshot,
    source_tree::{
        CompletedWork, ExecutorScanCache, QualifiedRow, RunRows, SourceItem, SourceTree,
    },
};

pub(super) struct RenderedExcerpt {
    pub format: SourceFormat,
    pub offset: u64,
    pub total: u64,
    pub text: String,
}

pub(super) struct Selected {
    pub data: data::DataSource,
    pub item: SourceItem,
    pub row: projection::Row,
    tool_collision: bool,
    tool_superseded: bool,
}
type Segment = (Vec<RunId>, Option<SnapshotId>);
type ToolScope = (Segment, String);
type CanonicalItems = BTreeMap<u64, HistoryItem>;
type PageItems = BTreeMap<Segment, CanonicalItems>;
type OrderedRow = (wire::HistoryRowAddress, wire::HistoryOrder);
type ToolResolution =
    maka_agent_facts::tool_call::ToolStageResolution<(wire::HistoryRowAddress, wire::HistoryOrder)>;
struct CachedTool {
    resolution: ToolResolution,
    paired: Option<wire::Tool>,
}
#[derive(Default)]
pub(super) struct Cache {
    key: Option<(
        Option<maka_agent_facts::history_snapshot::SnapshotId>,
        RunId,
    )>,
    source: Option<maka_agent_state::session_history::RunSource>,
    timing: Option<wire::TurnTiming>,
    final_attempt: Option<maka_agent_facts::durable::ModelAttemptId>,
    executor: Option<std::sync::Arc<maka_agent_state::session_history::ExecutorTranscript>>,
    executors: ExecutorScanCache,
    views: std::collections::BTreeMap<RunId, std::sync::Arc<maka_agent_state::fold::RunView>>,
    tools: BTreeMap<ToolScope, CachedTool>,
    tool_fifo: VecDeque<ToolScope>,
    page_tools: BTreeSet<ToolScope>,
    suspended_page_tools: Vec<BTreeSet<ToolScope>>,
    step_groups: Vec<(Option<TurnKey>, StepGroupExtent)>,
    completed: std::collections::BTreeMap<RunId, Option<CompletedWork>>,
    folded_work: std::collections::BTreeMap<RunId, wire::FoldedWork>,
    chat_visible_turns: BTreeMap<TurnKey, bool>,
    pub chat: bool,
    pub baka_history: bool,
    pub include_thinking: bool,
    pub transcript_filter: maka_agent_state::session_history::source_tree::TranscriptFilter,
    #[cfg(test)]
    pub loaded_canonical_items: usize,
}
impl Cache {
    pub(super) fn new(
        chat: bool,
        baka_history: bool,
        include_thinking: bool,
        transcript_filter: maka_agent_state::session_history::source_tree::TranscriptFilter,
    ) -> Self {
        Self {
            chat,
            baka_history,
            include_thinking,
            transcript_filter,
            ..Self::default()
        }
    }

    fn evict_tools(&mut self, keep: Option<&ToolScope>) {
        let mut excess = self.tools.len().saturating_sub(MAX_CACHED_TOOLS);
        if excess != 0 {
            self.tool_fifo.retain(|key| {
                if excess == 0
                    || keep == Some(key)
                    || self.page_tools.contains(key)
                    || self
                        .suspended_page_tools
                        .iter()
                        .any(|page| page.contains(key))
                {
                    return true;
                }
                self.tools.remove(key);
                excess -= 1;
                false
            });
        }
    }

    pub(super) fn is_executor_run(&self, run: RunId) -> bool {
        self.key == Some((None, run))
            && self
                .source
                .as_ref()
                .is_some_and(|source| matches!(source.spec.backend, BackendSpec::Executor { .. }))
    }
    pub(super) fn executor_thinking(&self, address: &wire::HistoryRowAddress) -> Option<&TextBody> {
        let wire::HistoryRowAddress::Live {
            sequence,
            fact,
            item_index: 0,
        } = address
        else {
            return None;
        };
        self.executor.as_ref()?.thinking_at(*sequence, *fact)
    }
}
pub(super) fn snapshot_id(
    address: &wire::HistoryRowAddress,
) -> Option<maka_agent_facts::history_snapshot::SnapshotId> {
    match address {
        wire::HistoryRowAddress::Live { .. } => None,
        wire::HistoryRowAddress::Snapshot { snapshot, .. }
        | wire::HistoryRowAddress::Imported { snapshot, .. } => Some(*snapshot),
    }
}
async fn work_images(
    tree: &SourceTree,
    data: &data::DataSource,
    sources: &[wire::HistoryRowAddress],
    stop: &tokio_util::sync::CancellationToken,
) -> Result<Vec<wire::WorkImage>, String> {
    let mut images = Vec::new();
    for position in sources {
        let SourceItem::Canonical(image) = tree
            .item(position)
            .await
            .map_err(|error| error.to_string())?
        else {
            continue;
        };
        if let Some((content, count, _)) = stream::media_metadata_from(data, &image, stop).await? {
            if content {
                images.push(wire::WorkImage {
                    position: position.clone(),
                    image: None,
                });
            }
            images.extend(
                (count.saturating_sub(4)..count).map(|index| wire::WorkImage {
                    position: position.clone(),
                    image: Some(index),
                }),
            );
        }
    }
    let retained = images.len().saturating_sub(4);
    images.drain(..retained);
    Ok(images)
}

fn is_completed_work_group_anchor(row: &QualifiedRow, cache: &Cache, allow_folded: bool) -> bool {
    if !cache.chat || !allow_folded {
        return false;
    }
    let Some(run) = row.run else {
        return false;
    };
    let Some(Some(work)) = cache.completed.get(&run) else {
        return false;
    };
    let Some(group) = &work.group else {
        return false;
    };
    matches!(
        row.address,
        wire::HistoryRowAddress::Live {
            sequence,
            item_index,
            ..
        } if sequence == group.first_sequence && item_index == group.first_ordinal
    )
}

fn parse_stored_role(role: &str) -> wire::Role {
    serde_json::from_str::<wire::Role>(role).unwrap_or(wire::Role::ToolCall)
}

async fn synthesize_completed_work_group(
    tree: &SourceTree,
    qualified: &QualifiedRow,
    run: RunId,
    work: CompletedWork,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<wire::Chunk, String> {
    let group = work
        .group
        .expect("completed work group anchor must have group metadata");
    let data = tree
        .source_for_path(qualified.address.path(), snapshot_id(&qualified.address))
        .await
        .map_err(|error| error.to_string())?;
    let source = data
        .run_source(run)
        .await
        .map_err(|error| error.to_string())?;
    let timing = timing(&data, &source, stop).await?;
    let images = work_images(tree, &data, &work.image_sources, stop).await?;
    let mut ordered_kinds: Vec<((u64, u64), wire::WorkKind)> = Vec::new();
    if let Some(ord) = group.first_thought_order {
        ordered_kinds.push((ord, wire::WorkKind::Thought));
    }
    if let Some(ord) = group.first_tool_order {
        ordered_kinds.push((ord, wire::WorkKind::Tool { presentation: None }));
    }
    if let Some(ord) = group.first_message_order {
        ordered_kinds.push((ord, wire::WorkKind::Message));
    }
    ordered_kinds.sort_by_key(|(ord, _)| *ord);
    let kinds: Vec<wire::WorkKind> = ordered_kinds.into_iter().map(|(_, kind)| kind).collect();
    let last = if group.last_tool_use_id.is_some() {
        wire::WorkKind::Tool { presentation: None }
    } else if group.last_internal {
        wire::WorkKind::Thought
    } else if group.last_role == "\"user\"" {
        wire::WorkKind::Message
    } else {
        kinds.last().cloned().unwrap_or(wire::WorkKind::Message)
    };
    let end = wire::Cursor {
        field: if group.last_internal {
            wire::HistoryField::Thinking
        } else {
            wire::HistoryField::Body
        },
        position: wire::HistoryRowAddress::Live {
            sequence: group.last_sequence,
            fact: group.last_fact,
            item_index: group.last_ordinal,
        },
        offset: 0,
    };
    let work_group = wire::WorkGroup {
        end,
        kinds,
        last,
        last_call: None,
        last_thought: None,
        first_tool_use_id: group.first_tool_use_id,
        last_tool_use_id: group.last_tool_use_id,
        last_tool_presentation: None,
        thoughts: work.thoughts,
        tools: work.tools,
        messages: work.messages,
        image_count: work.image_count,
        images,
        slept: work.slept,
        reported_worker: work.reported_worker,
        reported_attachments: work
            .reported_attachments
            .into_iter()
            .map(|(attachment_id, session_id)| wire::ReportedAttachment {
                attachment_id,
                session_id,
            })
            .collect(),
    };
    Ok(wire::Chunk {
        position: qualified.address.clone(),
        order: qualified.order.clone(),
        model_part: None,
        source_citation: false,
        citation: None,
        citation_anchor: None,
        has_references: false,
        quotes: Vec::new(),
        recommendations: None,
        final_output: false,
        reply_info: None,
        final_answer: false,
        model: None,
        origin: None,
        compaction: None,
        timing: Some(timing),
        folded_work: None,
        work: Some(Box::new(work_group)),
        field: if group.first_internal {
            wire::HistoryField::Thinking
        } else {
            wire::HistoryField::Body
        },
        imported_turn: None,
        message_id: None,
        run_id: Some(run),
        turn_id: Some(source.spec.turn_id),
        timestamp: Some(group.first_at),
        role: parse_stored_role(&group.first_role),
        offset: 0,
        total_bytes: 0,
        text: String::new(),
        tool: None,
        attachments: Vec::new(),
    })
}

async fn completed_work(
    tree: &SourceTree,
    address: &wire::HistoryRowAddress,
    run: RunId,
    cache: &mut Cache,
) -> Result<Option<CompletedWork>, String> {
    if !cache.chat || !matches!(address, wire::HistoryRowAddress::Live { .. }) {
        return Ok(None);
    }
    if let std::collections::btree_map::Entry::Vacant(entry) = cache.completed.entry(run) {
        let source = tree
            .source_for_path(address.path(), None)
            .await
            .map_err(|error| error.to_string())?;
        let original = source
            .run_source(run)
            .await
            .map_err(|error| error.to_string())?;
        entry.insert(
            if matches!(original.spec.backend, BackendSpec::Model { .. }) {
                source
                    .completed_work(
                        run,
                        &original.spec.turn_id,
                        cache.baka_history,
                        cache.include_thinking,
                    )
                    .await
                    .map_err(|error| error.to_string())?
            } else {
                None
            },
        );
    }
    Ok(cache.completed[&run].clone())
}

pub(super) async fn unpaired(
    tree: &SourceTree,
    address: &wire::HistoryRowAddress,
    order: Option<wire::HistoryOrder>,
    cache: &mut Cache,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<Selected, String> {
    unpaired_with_media(tree, address, order, cache, true, stop).await
}
pub(super) async fn unpaired_without_media(
    tree: &SourceTree,
    address: &wire::HistoryRowAddress,
    order: Option<wire::HistoryOrder>,
    cache: &mut Cache,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<Selected, String> {
    unpaired_with_media(tree, address, order, cache, false, stop).await
}
async fn unpaired_with_media(
    tree: &SourceTree,
    address: &wire::HistoryRowAddress,
    order: Option<wire::HistoryOrder>,
    cache: &mut Cache,
    describe_media: bool,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<Selected, String> {
    if stop.is_cancelled() {
        return Err("agent_history_cancelled".into());
    }
    address.validate().map_err(str::to_owned)?;
    let (item, order) = match order {
        Some(order) => (
            tree.item(address)
                .await
                .map_err(|error| error.to_string())?,
            order,
        ),
        None => tree
            .item_with_order(address)
            .await
            .map_err(|error| error.to_string())?,
    };
    project_item(tree, address, order, item, cache, describe_media, stop).await
}
async fn project_item(
    tree: &SourceTree,
    address: &wire::HistoryRowAddress,
    order: wire::HistoryOrder,
    item: SourceItem,
    cache: &mut Cache,
    describe_media: bool,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<Selected, String> {
    let data = tree
        .source_for_path(address.path(), snapshot_id(address))
        .await
        .map_err(|error| error.to_string())?;
    let mut row = match &item {
        SourceItem::Canonical(item) => {
            let completed = completed_work(tree, address, item.recorded.run, cache).await?;
            let key = (snapshot_id(address), item.recorded.run);
            if cache.key.as_ref() != Some(&key) {
                let source = data
                    .run_source(item.recorded.run)
                    .await
                    .map_err(|error| error.to_string())?;
                let mut timing = timing(&data, &source, stop).await?;
                cache.views.clear();
                cache.executor = None;
                if let BackendSpec::Executor { .. } = &source.spec.backend {
                    let (view, transcript) = data
                        .executor_view(source.run, &mut cache.executors)
                        .await
                        .map_err(|error| error.to_string())?;
                    timing.executor_usage = view
                        .external
                        .as_ref()
                        .and_then(|task| task.turn_usage.clone())
                        .map(Box::new);
                    timing.prompt_cache = timing.executor_usage.as_ref().and_then(|usage| {
                        PromptCacheUsage::new(
                            usage.tokens.input_tokens?,
                            usage.tokens.cache_read_tokens?,
                        )
                    });
                    cache.views.insert(source.run, view);
                    cache.executor = Some(transcript);
                }
                cache.final_attempt = if let Some(work) = completed.as_ref() {
                    Some(work.attempt)
                } else if timing
                    .finished
                    .as_ref()
                    .is_some_and(|finished| finished.outcome == wire::TurnOutcome::Completed)
                    && matches!(&source.spec.backend, BackendSpec::Model { .. })
                {
                    data.final_attempt(source.run)
                        .await
                        .map_err(|error| error.to_string())?
                } else {
                    None
                };
                cache.timing = Some(timing);
                cache.source = Some(source);
                cache.key = Some(key);
            }
            let mut row = projection::project(
                &data,
                item,
                address,
                &mut cache.views,
                projection::RunProjection {
                    source: cache.source.as_ref().expect("current original Run"),
                    executor: cache.executor.as_deref(),
                    final_attempt: cache.final_attempt,
                    terminated: cache
                        .timing
                        .as_ref()
                        .is_some_and(|timing| timing.finished.is_some()),
                },
                stop,
            )
            .await?
            .into_iter()
            .find(|row| row.chunk.position == *address)
            .ok_or("agent_history_source_missing")?;
            // Decode snapshot tool results after the large projection frame has returned.
            if describe_media && row.chunk.role == wire::Role::ToolResult {
                media::describe_source(&data, item, &mut row, stop).await?;
            }
            row.chunk.timing = cache.timing.clone();
            if let Some(work) = completed
                && work.group.is_none()
                && row.chunk.role != wire::Role::Compaction
            {
                let run = item.recorded.run;
                if let std::collections::btree_map::Entry::Vacant(entry) =
                    cache.folded_work.entry(run)
                {
                    let images = work_images(tree, &data, &work.image_sources, stop).await?;
                    entry.insert(wire::FoldedWork {
                        thoughts: work.thoughts,
                        messages: work.messages,
                        tools: work.tools,
                        image_count: work.image_count,
                        images,
                        slept: work.slept,
                        reported_worker: work.reported_worker,
                        reported_attachments: work
                            .reported_attachments
                            .into_iter()
                            .map(|(attachment_id, session_id)| wire::ReportedAttachment {
                                attachment_id,
                                session_id,
                            })
                            .collect(),
                    });
                }
                row.chunk.folded_work = Some(cache.folded_work[&run].clone());
            }
            row
        }
        SourceItem::Imported {
            message,
            message_ordinal,
            part_ordinal,
        } => {
            let data::DataSource::Snapshot(snapshot) = &data else {
                return Err("agent_history_import_scope_invalid".into());
            };
            imported::row(
                snapshot,
                message,
                *message_ordinal,
                *part_ordinal,
                address.clone(),
                order.clone(),
                stop,
            )
            .await?
        }
    };
    if let (
        data::DataSource::Snapshot(snapshot),
        SourceItem::Imported {
            message_ordinal, ..
        },
    ) = (&data, &item)
    {
        media::describe_imported(snapshot, *message_ordinal, &mut row, stop).await?;
    }
    row.chunk.order = order;
    let tool_collision = row.chunk.tool.as_ref().is_some_and(|tool| {
        cache
            .tools
            .get(&(segment(address), tool.tool_use_id.clone()))
            .is_some_and(|entry| matches!(entry.resolution, ToolResolution::Collision))
    });
    Ok(Selected {
        data,
        item,
        row,
        tool_collision,
        tool_superseded: false,
    })
}
/// A Turn is one Run: it starts at admission and ends at termination.
async fn timing(
    data: &data::DataSource,
    source: &maka_agent_state::session_history::RunSource,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<wire::TurnTiming, String> {
    let millis =
        |at: UnixMillis| u64::try_from(at.0).map_err(|_| "agent_history_timestamp_invalid");
    let finished = data
        .terminated(source.run, Some(stop))
        .await
        .map_err(|error| error.to_string())?
        .map(|(at, terminal)| {
            Ok::<_, String>(wire::TurnFinished {
                at: millis(at)?,
                outcome: match terminal {
                    Terminal::Completed => wire::TurnOutcome::Completed,
                    Terminal::Failed => wire::TurnOutcome::Failed,
                    Terminal::Cancelled => wire::TurnOutcome::Aborted,
                },
            })
        })
        .transpose()?;
    let (model_tokens, prompt_cache) =
        if finished.is_some() && matches!(&source.spec.backend, BackendSpec::Model { .. }) {
            data.main_model_usage(source.run, Some(stop))
                .await
                .map_err(|error| error.to_string())?
        } else {
            (None, None)
        };
    Ok(wire::TurnTiming {
        model_tokens,
        prompt_cache,
        started_at: millis(source.admission.at)?,
        finished,
        executor_usage: None,
    })
}

pub(super) struct SupersededAnchor {
    pub(super) winner: OrderedRow,
    pub(super) call: Option<OrderedRow>,
}

async fn resolve_superseded_item(
    tree: &SourceTree,
    address: &wire::HistoryRowAddress,
    item: &HistoryItem,
    cache: &mut Cache,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<Option<SupersededAnchor>, String> {
    use maka_agent_facts::tool_call::{ToolHistoryStage, tool_history_stage};
    if !matches!(
        tool_history_stage(&item.recorded.fact, None),
        Some(ToolHistoryStage::Result(_))
    ) {
        return Ok(None);
    }
    let Some(scope) = tool_scope(address, item) else {
        return Ok(None);
    };
    resolve_single(tree, &scope, cache, stop).await?;
    Ok(superseded(address, item, cache))
}

pub(super) async fn resolve_superseded_anchor(
    tree: &SourceTree,
    selected: &Selected,
    cache: &mut Cache,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<Option<SupersededAnchor>, String> {
    let SourceItem::Canonical(item) = &selected.item else {
        return Ok(None);
    };
    resolve_superseded_item(tree, &selected.row.chunk.position, item, cache, stop).await
}

pub(super) async fn same_work_group(
    tree: &SourceTree,
    anchor: &Selected,
    target: &OrderedRow,
    include_thinking: bool,
    cache: &mut Cache,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<bool, String> {
    let chunk = &anchor.row.chunk;
    if !step(chunk) {
        return Ok(false);
    }
    Ok(scan_step_group(
        tree,
        (chunk.position.clone(), chunk.order.clone()),
        &target.1,
        include_thinking,
        &turn_key(chunk),
        cache,
        stop,
    )
    .await?
    .0)
}

async fn scan_step_group(
    tree: &SourceTree,
    mut edge: OrderedRow,
    target: &wire::HistoryOrder,
    thinking: bool,
    turn: &Option<TurnKey>,
    cache: &mut Cache,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<(bool, OrderedRow), String> {
    if edge.1 != *target
        && let Some(row) = window(
            tree,
            Some(edge.0.clone()),
            target < &edge.1,
            thinking,
            usize::MAX,
            cache,
            None,
            Shape::GroupMembers {
                boundary: Some((turn, target)),
            },
            stop,
        )
        .await?
        .pop()
        .and_then(WindowRow::into_selected)
    {
        edge = (row.row.chunk.position, row.row.chunk.order);
    }
    Ok((edge.1 == *target, edge))
}
#[derive(Clone, Copy)]
pub(super) struct SearchQueryFilter<'a> {
    pub(super) query: &'a str,
    pub(super) case_sensitive: bool,
    pub(super) whole_word: bool,
}

fn is_session_id_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn is_lower_hex_byte(b: u8) -> bool {
    b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
}

fn parse_session_reference_token(rest: &str) -> Option<(String, usize)> {
    let bytes = rest.as_bytes();
    if bytes.len() < 4 || bytes[0] != b'[' || (bytes[1] != b'@' && bytes[1] != b'#') {
        return None;
    }
    let mut label = String::new();
    label.push(bytes[1] as char);
    let mut i = 2;
    let mut label_chars = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\r' || b == b'\n' {
            return None;
        }
        if b == b'\\' {
            if i + 1 >= bytes.len() {
                return None;
            }
            let next_char = rest[i + 1..].chars().next()?;
            if next_char == '\r' || next_char == '\n' {
                return None;
            }
            label.push(next_char);
            label_chars += 1;
            i += 1 + next_char.len_utf8();
            continue;
        }
        if b == b']' {
            break;
        }
        let ch = rest[i..].chars().next()?;
        label.push(ch);
        label_chars += 1;
        i += ch.len_utf8();
    }
    if label_chars == 0 || !rest[i..].starts_with("](") {
        return None;
    }
    let target_start = i + 2;
    let after_open = &rest[target_start..];
    let id_start = if after_open.starts_with("maka://session/") {
        target_start + "maka://session/".len()
    } else if let Some(after_root) = after_open.strip_prefix("maka://root/") {
        if after_root.len() < 64
            || !after_root.as_bytes()[..64]
                .iter()
                .all(|&b| is_lower_hex_byte(b))
        {
            return None;
        }
        if !after_root[64..].starts_with("/session/") {
            return None;
        }
        target_start + "maka://root/".len() + 64 + "/session/".len()
    } else {
        return None;
    };
    let mut end = id_start;
    while end < bytes.len() && is_session_id_byte(bytes[end]) {
        end += 1;
    }
    if end == id_start || end >= bytes.len() || bytes[end] != b')' {
        return None;
    }
    Some((label, end + 1))
}

/// Replaces inline session-reference tokens `[@Label](maka://session/...)` with their visible
/// labels, mirroring `skillTokenVisibleText` in the workbench UI.
fn skill_token_visible_text(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains("](maka://") {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out: Option<String> = None;
    let mut cursor = 0usize;
    let mut i = 0usize;
    let bytes = text.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'['
            && let Some((label, consumed)) = parse_session_reference_token(&text[i..])
        {
            let buf = out.get_or_insert_with(|| String::with_capacity(text.len()));
            buf.push_str(&text[cursor..i]);
            buf.push_str(&label);
            i += consumed;
            cursor = i;
            continue;
        }
        i += 1;
    }
    match out {
        Some(mut buf) => {
            buf.push_str(&text[cursor..]);
            std::borrow::Cow::Owned(buf)
        }
        None => std::borrow::Cow::Borrowed(text),
    }
}

fn fold_simple_unicode_case(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        for lower in ch.to_lowercase() {
            match lower {
                'ς' => out.push('σ'),
                'ſ' => out.push('s'),
                'K' => out.push('k'),
                other => out.push(other),
            }
        }
    }
    out
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn has_word_boundaries(haystack: &str, start: usize, end: usize) -> bool {
    let left_ok = haystack[..start]
        .chars()
        .next_back()
        .is_none_or(|ch| !is_word_char(ch));
    let right_ok = haystack[end..]
        .chars()
        .next()
        .is_none_or(|ch| !is_word_char(ch));
    left_ok && right_ok
}

fn text_matches_query(haystack: &str, filter: SearchQueryFilter<'_>) -> bool {
    if filter.query.is_empty() {
        return true;
    }
    if filter.case_sensitive {
        return haystack
            .match_indices(filter.query)
            .any(|(start, matched)| {
                !filter.whole_word || has_word_boundaries(haystack, start, start + matched.len())
            });
    }
    let folded_haystack = fold_simple_unicode_case(haystack);
    let folded_query = fold_simple_unicode_case(filter.query);
    if folded_query.is_empty() {
        return true;
    }
    folded_haystack
        .match_indices(&folded_query)
        .any(|(start, matched)| {
            !filter.whole_word
                || has_word_boundaries(&folded_haystack, start, start + matched.len())
        })
}

fn row_body_matches_visible_chat_query(
    chunk: &wire::Chunk,
    body_text: &str,
    complete: bool,
    filter: Option<SearchQueryFilter<'_>>,
) -> bool {
    let Some(filter) = filter else {
        return true;
    };
    if chunk.role != wire::Role::User
        || chunk.origin.is_some()
        || chunk.field != wire::HistoryField::Body
        || !complete
        || body_text.is_empty()
    {
        return true;
    }
    let visible = skill_token_visible_text(body_text);
    match visible {
        std::borrow::Cow::Borrowed(_) => true,
        std::borrow::Cow::Owned(ref visible_text) => text_matches_query(visible_text, filter),
    }
}

fn chat_mode_allows_chunk_role(chunk: &wire::Chunk, mode: ui::HistorySearchChatMode) -> bool {
    use maka_agent_facts::message::MessageOrigin;
    if chunk.tool.is_some() || chunk.source_citation {
        return false;
    }
    match mode {
        ui::HistorySearchChatMode::Ordinary => match chunk.role {
            wire::Role::Compaction | wire::Role::ToolCall | wire::Role::ToolResult => false,
            wire::Role::User => !matches!(
                chunk.origin,
                Some(
                    MessageOrigin::Goal { .. }
                        | MessageOrigin::Room { .. }
                        | MessageOrigin::RoomSpace { .. }
                )
            ),
            _ => true,
        },
        ui::HistorySearchChatMode::Baka => match chunk.role {
            wire::Role::Failure => true,
            wire::Role::User => chunk
                .origin
                .as_ref()
                .is_none_or(|origin| matches!(origin, MessageOrigin::Session { .. })),
            _ => false,
        },
    }
}

async fn selected_matches_visible_chat_query(
    selected: &Selected,
    filter: Option<SearchQueryFilter<'_>>,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<bool, String> {
    let Some(filter) = filter else {
        return Ok(true);
    };
    let chunk = &selected.row.chunk;
    if chunk.role != wire::Role::User
        || chunk.origin.is_some()
        || chunk.field != wire::HistoryField::Body
    {
        return Ok(true);
    }
    const MAX_VISIBLE_CHECK_BYTES: usize = 128 * 1024;
    let (body_text, complete) = match &selected.row.body {
        projection::Body::Text(body) => (body.to_string(), true),
        projection::Body::Field(_) => {
            let excerpt = display(
                selected,
                wire::HistoryView::Chat,
                SourcePosition::Start,
                MAX_VISIBLE_CHECK_BYTES,
                stop,
            )
            .await?;
            let complete = excerpt.offset == 0 && excerpt.total as usize == excerpt.text.len();
            (excerpt.text, complete)
        }
        projection::Body::Empty => (
            chunk.text.clone(),
            chunk.offset == 0 && chunk.total_bytes as usize == chunk.text.len(),
        ),
    };
    Ok(row_body_matches_visible_chat_query(
        chunk,
        &body_text,
        complete,
        Some(filter),
    ))
}

async fn turn_visible_in_chat(
    tree: &SourceTree,
    chunk: &wire::Chunk,
    transcript_filter: Option<&maka_agent_state::session_history::source_tree::TranscriptFilter>,
    cache: &mut Cache,
) -> Result<bool, String> {
    let Some(filter) = transcript_filter else {
        return Ok(true);
    };
    let key = turn_key(chunk);
    if let Some(ref key) = key
        && let Some(&cached) = cache.chat_visible_turns.get(key)
    {
        return Ok(cached);
    }
    let probe = match &chunk.position {
        wire::HistoryRowAddress::Live { sequence, fact, .. } => wire::HistoryRowAddress::Live {
            sequence: *sequence,
            fact: *fact,
            item_index: 0,
        },
        wire::HistoryRowAddress::Snapshot {
            path,
            snapshot,
            sequence,
            fact,
            ..
        } => wire::HistoryRowAddress::Snapshot {
            path: path.clone(),
            snapshot: *snapshot,
            sequence: *sequence,
            fact: *fact,
            item_index: 0,
        },
        wire::HistoryRowAddress::Imported { .. } => chunk.position.clone(),
    };
    let visible = tree
        .transcript_positions(Some(probe.clone()), false, true, 1, None, filter.clone())
        .await
        .map_err(|error| error.to_string())?
        .first()
        .is_some_and(|first| first.address == probe);
    if let Some(key) = key {
        cache.chat_visible_turns.insert(key, visible);
    }
    Ok(visible)
}

async fn chat_mode_allows_selected(
    tree: &SourceTree,
    selected: &Selected,
    mode: ui::HistorySearchChatMode,
    transcript_filter: Option<&maka_agent_state::session_history::source_tree::TranscriptFilter>,
    query_filter: Option<SearchQueryFilter<'_>>,
    cache: &mut Cache,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<bool, String> {
    if !chat_mode_allows_chunk_role(&selected.row.chunk, mode) {
        return Ok(false);
    }
    if !selected_matches_visible_chat_query(selected, query_filter, stop).await? {
        return Ok(false);
    }
    turn_visible_in_chat(tree, &selected.row.chunk, transcript_filter, cache).await
}

#[expect(
    clippy::too_many_arguments,
    reason = "Search anchor resolution checks chat mode, transcript turn visibility, visible query text, and shared cache"
)]
pub(super) async fn search_anchor(
    tree: &SourceTree,
    address: &wire::HistoryRowAddress,
    order: wire::HistoryOrder,
    chat_mode: Option<ui::HistorySearchChatMode>,
    transcript_filter: Option<&maka_agent_state::session_history::source_tree::TranscriptFilter>,
    query_filter: Option<SearchQueryFilter<'_>>,
    cache: &mut Cache,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<Option<(wire::HistoryRowAddress, wire::HistoryOrder)>, String> {
    if stop.is_cancelled() {
        return Err("agent_history_cancelled".into());
    }
    let item = tree
        .item(address)
        .await
        .map_err(|error| error.to_string())?;
    let mut needs_projection = chat_mode.is_some();
    if let SourceItem::Canonical(item) = &item {
        use maka_agent_facts::executor::Output;
        if !projection::visible(&item.recorded.fact) {
            return Ok(None);
        }
        if resolve_superseded_item(tree, address, item, cache, stop)
            .await?
            .is_some()
        {
            return Ok(None);
        }
        if matches!(
            item.recorded.fact,
            Fact::ExternalTaskObserved {
                output: Output::OutputDelta { .. } | Output::ThinkingDelta { .. },
                ..
            }
        ) {
            needs_projection = true;
        }
    }
    if !needs_projection {
        return Ok(Some((address.clone(), order)));
    }
    let selected = project_item(tree, address, order, item, cache, false, stop).await?;
    if selected.row.visible {
        if let Some(mode) = chat_mode
            && !chat_mode_allows_selected(
                tree,
                &selected,
                mode,
                transcript_filter,
                query_filter,
                cache,
                stop,
            )
            .await?
        {
            return Ok(None);
        }
        return Ok(Some((
            selected.row.chunk.position,
            selected.row.chunk.order,
        )));
    }
    if let Some(position) = selected.row.continuation {
        let first = unpaired_without_media(tree, &position, None, cache, stop).await?;
        if let Some(mode) = chat_mode
            && !chat_mode_allows_selected(
                tree,
                &first,
                mode,
                transcript_filter,
                query_filter,
                cache,
                stop,
            )
            .await?
        {
            return Ok(None);
        }
        return Ok(Some((first.row.chunk.position, first.row.chunk.order)));
    }
    Ok(None)
}
pub(super) async fn selected(
    tree: &SourceTree,
    address: &wire::HistoryRowAddress,
    cache: &mut Cache,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<Selected, String> {
    let mut row = unpaired(tree, address, None, cache, stop).await?;
    pair(tree, &mut row, cache, stop).await?;
    Ok(row)
}
// Recall positions include inspectable receipts that are not transcript entries.
// Scan past them rather than returning an empty page before the actual history ends.
pub(super) enum WindowRow {
    Selected(Box<Selected>),
    Work(Box<wire::Chunk>),
}
impl WindowRow {
    pub(super) fn position(&self) -> &wire::HistoryRowAddress {
        match self {
            Self::Selected(row) => &row.row.chunk.position,
            Self::Work(chunk) => &chunk.position,
        }
    }
    pub(super) fn into_selected(self) -> Option<Selected> {
        match self {
            Self::Selected(row) => Some(*row),
            Self::Work(_) => None,
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Shape<'a> {
    Rows,
    /// With `cursor`, a step at the anchor belongs to a group already returned.
    Groups {
        cursor: bool,
    },
    /// Raw consecutive steps of one turn, used to collect a group before summarizing.
    GroupMembers {
        boundary: Option<(&'a Option<TurnKey>, &'a wire::HistoryOrder)>,
    },
    /// Visible steps belonging to the work group at the anchor.
    Steps,
}
struct StepGroupExtent {
    start: wire::HistoryRowAddress,
    start_order: wire::HistoryOrder,
    end_order: wire::HistoryOrder,
    bounded: bool,
}
#[expect(
    clippy::too_many_arguments,
    reason = "Window scanning binds source tree, cursor direction, view shape, turn scope, cache and cancellation"
)]
pub(super) fn window<'a>(
    tree: &'a SourceTree,
    anchor: Option<wire::HistoryRowAddress>,
    reverse: bool,
    include_thinking: bool,
    limit: usize,
    cache: &'a mut Cache,
    turn: Option<RunRows>,
    shape: Shape<'a>,
    stop: &'a tokio_util::sync::CancellationToken,
) -> BoxFuture<'a, Result<Vec<WindowRow>, String>> {
    // Group backfill polls a second scan while the first is suspended. Keep
    // each scan's state out of its caller's future.
    Box::pin(async move {
        cache
            .suspended_page_tools
            .push(std::mem::take(&mut cache.page_tools));
        let result = Box::pin(scan_window(
            tree,
            anchor,
            reverse,
            include_thinking,
            limit,
            cache,
            turn,
            shape,
            stop,
        ))
        .await;
        cache.page_tools = cache
            .suspended_page_tools
            .pop()
            .expect("suspended history scan");
        cache.evict_tools(None);
        result
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "Window scanning binds source tree, cursor direction, view shape, turn scope, cache and cancellation"
)]
async fn scan_window(
    tree: &SourceTree,
    anchor: Option<wire::HistoryRowAddress>,
    reverse: bool,
    include_thinking: bool,
    limit: usize,
    cache: &mut Cache,
    turn: Option<RunRows>,
    shape: Shape<'_>,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<Vec<WindowRow>, String> {
    if cache.include_thinking != include_thinking {
        cache.completed.clear();
        cache.include_thinking = include_thinking;
    }
    let origin = anchor.clone();
    let mut bound = anchor;
    let boundary = match shape {
        Shape::GroupMembers { boundary } => boundary,
        _ => None,
    };
    let mut exclude_anchor = boundary.is_some();
    let mut rows: Vec<WindowRow> = Vec::new();
    type FoldedRunCursor = (RunId, Option<ModelAttemptId>, Option<(u64, u64)>);
    let mut folded: Option<FoldedRunCursor> = None;
    let mut first = true;
    let mut may_backfill = origin.is_some();
    let mut steps_turn = boundary.map(|(turn, _)| turn.clone());
    let mut step_group: Option<usize> = None;
    let mut skip_turn: Option<Option<TurnKey>> = None;
    let mut pending: Option<(Option<TurnKey>, Vec<Selected>, bool)> = None;
    loop {
        let filter = match turn {
            Some(RunRows::Only { run, start }) => Some(RunRows::Only {
                run,
                start: if first { start } else { None },
            }),
            Some(selection) => Some(selection),
            None => folded.map(|(run, attempt, anchor_step)| RunRows::Folded {
                run,
                attempt,
                anchor_step,
            }),
        };
        let page_size = match shape {
            Shape::Groups { .. } if !first => 32,
            _ => limit.saturating_add(1).min(32) as u32,
        };
        let mut positions = tree
            .transcript_positions(
                bound.clone(),
                reverse,
                include_thinking,
                page_size,
                filter,
                cache.transcript_filter.clone(),
            )
            .await
            .map_err(|error| error.to_string())?;
        first = false;
        let mut full = positions.len() == page_size as usize;
        let last = positions.last().map(|row| row.address.clone());
        if exclude_anchor
            && positions
                .first()
                .is_some_and(|row| Some(&row.address) == bound.as_ref())
        {
            positions.remove(0);
        }
        if let Some((_, target)) = boundary {
            let within = |row: &QualifiedRow| {
                let cmp = row.order.cmp(target);
                if reverse { cmp.is_ge() } else { cmp.is_le() }
            };
            full &= positions.last().is_none_or(within);
            positions.retain(within);
        }
        let mut seek = None;
        if cache.chat && boundary.is_none() {
            for (index, row) in positions.iter().enumerate() {
                let Some(run) = row.run else { continue };
                if let Some(work) = completed_work(tree, &row.address, run, cache).await? {
                    let target = (
                        run,
                        work.group.is_none().then_some(work.attempt),
                        work.group
                            .as_ref()
                            .map(|group| (group.first_sequence, group.first_ordinal)),
                    );
                    if Some(target) != folded {
                        let seek_addr = if !reverse
                            && matches!(shape, Shape::Groups { cursor: false })
                            && let Some(group) = &work.group
                            && let wire::HistoryRowAddress::Live {
                                sequence,
                                item_index,
                                ..
                            } = &row.address
                            && (*sequence, *item_index)
                                > (group.first_sequence, group.first_ordinal)
                        {
                            wire::HistoryRowAddress::Live {
                                sequence: group.first_sequence,
                                fact: group.first_fact,
                                item_index: group.first_ordinal,
                            }
                        } else {
                            row.address.clone()
                        };
                        seek = Some((index, seek_addr, target));
                        break;
                    }
                }
            }
            if let Some((index, ..)) = &seek {
                positions.truncate(*index);
            }
        }
        let load_positions: Vec<QualifiedRow> = positions
            .iter()
            .filter(|row| !is_completed_work_group_anchor(row, cache, boundary.is_none()))
            .cloned()
            .collect();
        let mut loaded = load_page(tree, &load_positions, cache, stop).await?;
        let mut batch_steps = Vec::new();
        let mut hit_boundary = false;
        let mut positions = positions.into_iter().peekable();
        while let Some(qualified) = positions.next() {
            if is_completed_work_group_anchor(&qualified, cache, boundary.is_none()) {
                let run = qualified.run.expect("completed work run");
                let work = cache
                    .completed
                    .get(&run)
                    .and_then(|entry| entry.as_ref())
                    .cloned()
                    .expect("completed work entry");
                let chunk = Box::pin(synthesize_completed_work_group(
                    tree, &qualified, run, work, stop,
                ))
                .await?;
                if let Shape::Groups { cursor } = shape {
                    let key = turn_key(&chunk);
                    if cursor {
                        if origin.as_ref() == Some(&chunk.position) {
                            if reverse {
                                skip_turn = Some(key);
                            }
                            continue;
                        }
                        if skip_turn.as_ref().is_some_and(|turn| *turn == key) {
                            continue;
                        }
                    }
                    skip_turn = None;
                    if let Some((_, members, extend)) = pending.take() {
                        append_group(tree, members, reverse, extend, cache, stop, &mut rows)
                            .await?;
                        if rows.len() >= limit {
                            return Ok(rows);
                        }
                    }
                }
                rows.push(WindowRow::Work(Box::new(chunk)));
                may_backfill = false;
                if rows.len() >= limit {
                    return Ok(rows);
                }
                continue;
            }
            let item = take_item(tree, &qualified, positions.peek(), &mut loaded, stop).await?;
            let tool_superseded = if let SourceItem::Canonical(canonical) = &item {
                if !projection::visible(&canonical.recorded.fact) {
                    continue;
                }
                superseded(&qualified.address, canonical, cache).is_some()
            } else {
                false
            };
            if tool_superseded
                && !(matches!(shape, Shape::Groups { cursor } if cursor || reverse)
                    && origin.as_ref() == Some(&qualified.address))
            {
                continue;
            }
            let mut row = project_item(
                tree,
                &qualified.address,
                qualified.order,
                item,
                cache,
                boundary.is_none(),
                stop,
            )
            .await?;
            row.tool_superseded = tool_superseded;
            if !row.row.visible
                || (!include_thinking && row.row.chunk.field == wire::HistoryField::Thinking)
                || (matches!(qualified.address, wire::HistoryRowAddress::Live { .. })
                    && folded.is_some_and(|(run, ..)| qualified.run == Some(run))
                    && row.row.chunk.role == wire::Role::Assistant
                    && !row.row.chunk.final_output)
            {
                continue;
            }
            let step = step(&row.row.chunk);
            match shape {
                Shape::Rows => rows.push(WindowRow::Selected(Box::new(row))),
                Shape::GroupMembers { boundary } => {
                    let key = turn_key(&row.row.chunk);
                    if !step || *steps_turn.get_or_insert_with(|| key.clone()) != key {
                        return Ok(rows);
                    }
                    if let Some((_, target)) = boundary {
                        let reached = row.row.chunk.order == *target;
                        rows.clear();
                        rows.push(WindowRow::Selected(Box::new(row)));
                        if reached {
                            return Ok(rows);
                        }
                    } else {
                        rows.push(WindowRow::Selected(Box::new(row)));
                    }
                }
                Shape::Steps => {
                    let key = turn_key(&row.row.chunk);
                    if !step || *steps_turn.get_or_insert_with(|| key.clone()) != key {
                        hit_boundary = true;
                        break;
                    }
                    let extent = record_step_group(
                        cache,
                        &mut step_group,
                        &key,
                        &row.row.chunk.position,
                        &row.row.chunk.order,
                    );
                    if reverse {
                        // Resolve calls only once the entire reverse batch has extended the group.
                        batch_steps.push((row, extent, key));
                        continue;
                    }
                    if !keep_step_in_group(tree, &mut row, extent, &key, cache, stop).await? {
                        continue;
                    }
                    rows.push(WindowRow::Selected(Box::new(row)));
                }
                Shape::Groups { cursor } => {
                    if step {
                        let key = turn_key(&row.row.chunk);
                        if cursor {
                            if origin.as_ref() == Some(&row.row.chunk.position) {
                                if reverse {
                                    skip_turn = Some(key);
                                }
                                continue;
                            }
                            if skip_turn.as_ref().is_some_and(|turn| *turn == key) {
                                continue;
                            }
                        }
                        skip_turn = None;
                        if pending.as_ref().is_some_and(|(turn, ..)| *turn != key) {
                            let (_, members, extend) = pending.take().expect("pending group");
                            append_group(tree, members, reverse, extend, cache, stop, &mut rows)
                                .await?;
                            if rows.len() >= limit {
                                return Ok(rows);
                            }
                        }
                        pending
                            .get_or_insert_with(|| (key, Vec::new(), may_backfill))
                            .1
                            .push(row);
                        may_backfill = false;
                        continue;
                    }
                    skip_turn = None;
                    if let Some((_, members, extend)) = pending.take() {
                        append_group(tree, members, reverse, extend, cache, stop, &mut rows)
                            .await?;
                        if rows.len() >= limit {
                            return Ok(rows);
                        }
                    }
                    rows.push(WindowRow::Selected(Box::new(row)));
                }
            }
            may_backfill = false;
            if rows.len() >= limit {
                return Ok(rows);
            }
        }
        if reverse
            && (hit_boundary || !full)
            && let Some(extent) = step_group
        {
            cache.step_groups[extent].1.bounded = true;
        }
        for (mut row, extent, key) in batch_steps {
            if keep_step_in_group(tree, &mut row, extent, &key, cache, stop).await? {
                rows.push(WindowRow::Selected(Box::new(row)));
                if rows.len() >= limit {
                    return Ok(rows);
                }
            }
        }
        if hit_boundary {
            return Ok(rows);
        }
        if let Some((_, address, work)) = seek {
            bound = Some(address);
            exclude_anchor = false;
            folded = Some(work);
            continue;
        }
        if !full {
            if let Some((_, members, extend)) = pending.take() {
                append_group(tree, members, reverse, extend, cache, stop, &mut rows).await?;
            }
            return Ok(rows);
        }
        bound = last;
        exclude_anchor = true;
    }
}
pub(super) type TurnKey = (
    Vec<RunId>,
    Option<SnapshotId>,
    Option<String>,
    Option<maka_agent_facts::history_snapshot::ImportedTurnOrdinal>,
);
fn turn_key(chunk: &wire::Chunk) -> Option<TurnKey> {
    let position = &chunk.position;
    let path = position.path().to_vec();
    match position {
        wire::HistoryRowAddress::Imported { .. } => chunk
            .imported_turn
            .map(|turn| (path, snapshot_id(position), None, Some(turn))),
        _ => chunk
            .turn_id
            .clone()
            .map(|turn| (path, snapshot_id(position), Some(turn), None)),
    }
}
fn step(chunk: &wire::Chunk) -> bool {
    use maka_agent_facts::message::MessageOrigin;
    if turn_key(chunk).is_none() {
        return false;
    }
    if chunk.tool.is_some() {
        return true;
    }
    match chunk.role {
        wire::Role::Failure | wire::Role::Compaction => false,
        wire::Role::Assistant => chunk.field == wire::HistoryField::Thinking,
        wire::Role::User => chunk.origin.as_ref().is_some_and(|origin| {
            !matches!(
                origin,
                MessageOrigin::Goal { .. } | MessageOrigin::WorkFactsDelta {}
            )
        }),
        _ => true,
    }
}
/// A scan that began inside a group also reads the group's rows behind its origin.
async fn append_group(
    tree: &SourceTree,
    mut members: Vec<Selected>,
    reverse: bool,
    extend: bool,
    cache: &mut Cache,
    stop: &tokio_util::sync::CancellationToken,
    rows: &mut Vec<WindowRow>,
) -> Result<(), String> {
    if extend {
        let from = members[0].row.chunk.position.clone();
        if reverse && members[0].tool_superseded {
            members.remove(0);
        }
        let mut more: Vec<Selected> = window(
            tree,
            Some(from.clone()),
            !reverse,
            cache.include_thinking,
            usize::MAX,
            cache,
            None,
            Shape::GroupMembers { boundary: None },
            stop,
        )
        .await?
        .into_iter()
        .filter_map(WindowRow::into_selected)
        .collect();
        if more
            .first()
            .is_some_and(|row| row.row.chunk.position == from)
        {
            more.remove(0);
        }
        more.reverse();
        more.extend(members);
        members = more;
        if reverse {
            members.reverse();
        }
    } else if reverse {
        members.reverse();
    }
    let returned: BTreeSet<_> = members
        .iter()
        .filter_map(|member| member.row.chunk.tool.as_ref())
        .filter(|tool| tool.result.is_some())
        .map(|tool| tool.tool_use_id.clone())
        .collect();
    for member in &mut members {
        if member
            .row
            .chunk
            .tool
            .as_ref()
            .is_some_and(|tool| tool.call.is_some() && !returned.contains(&tool.tool_use_id))
        {
            pair(tree, member, cache, stop).await?;
        }
        let _ = is_empty_thinking(member, stop).await?;
    }
    if let Some(row) = summarize(members) {
        rows.push(WindowRow::Selected(Box::new(row)));
    }
    Ok(())
}
pub(super) fn thought_tail(body: &TextBody) -> Option<String> {
    const LAST_THOUGHT_TAIL_BYTES: usize = 3072;
    let total = body.len_bytes();
    let mut start = total.saturating_sub(LAST_THOUGHT_TAIL_BYTES);
    let slice = loop {
        if let Some(slice) = body.slice(start..total) {
            break slice;
        }
        start += 1;
    };
    let mut text = slice.to_string();
    text.truncate(text.trim_end().len());
    (!text.is_empty()).then_some(text)
}
fn summarize(mut members: Vec<Selected>) -> Option<Selected> {
    enum Seat {
        Tool(usize),
        Thought,
        Message,
        Other,
    }
    let mut seats = Vec::new();
    let mut tools: Vec<wire::Tool> = Vec::new();
    let mut tool_indices = std::collections::HashMap::new();
    for (member, selected) in members.iter().enumerate() {
        let chunk = &selected.row.chunk;
        if let Some(tool) = &chunk.tool {
            let position = &chunk.position;
            let collision = selected.tool_collision;
            if collision && tool.call.is_none() {
                continue;
            }
            let key = (tool.tool_use_id.as_str(), collision.then_some(position));
            let index = match tool_indices.get(&key).copied() {
                Some(index) => index,
                None => {
                    let index = tools.len();
                    tool_indices.insert(key, index);
                    seats.push((member, Seat::Tool(index)));
                    tools.push(wire::Tool {
                        tool_use_id: tool.tool_use_id.clone(),
                        call: None,
                        result: None,
                    });
                    index
                }
            };
            let paired = &mut tools[index];
            if let Some(call) = &tool.call
                && paired.call.is_none()
            {
                paired.call = Some(call.clone());
            }
            if let Some(result) = &tool.result {
                paired.result = Some(result.clone());
            }
        } else if chunk.field == wire::HistoryField::Thinking {
            if !matches!(&selected.row.body, projection::Body::Text(body)
                if body.chunks().all(|text| text.trim().is_empty()))
                && !matches!(selected.row.body, projection::Body::Empty)
            {
                seats.push((member, Seat::Thought));
            }
        } else if chunk.role == wire::Role::User {
            seats.push((member, Seat::Message));
        } else {
            seats.push((member, Seat::Other));
        }
    }
    let callers: std::collections::BTreeSet<&str> = tools
        .iter()
        .filter_map(|tool| tool.call.as_ref())
        .filter(|call| call.origin == wire::ToolCallOrigin::CodeMode)
        .flat_map(|call| call.ancestor_tool_use_ids.iter().map(String::as_str))
        .collect();
    let shown: Vec<&(usize, Seat)> = seats
        .iter()
        .filter(|(_, seat)| match seat {
            // A return whose call is outside the group belongs to the call's group.
            Seat::Tool(index) => {
                let tool = &tools[*index];
                tool.call.is_some()
                    && (!callers.contains(tool.tool_use_id.as_str())
                        || tool.result.as_ref().is_some_and(|result| result.is_error))
            }
            _ => true,
        })
        .collect();
    let kind = |seat: &Seat| match seat {
        Seat::Tool(index) => Some(wire::WorkKind::Tool {
            presentation: tools[*index]
                .call
                .as_ref()
                .and_then(|call| call.presentation.clone()),
        }),
        Seat::Thought => Some(wire::WorkKind::Thought),
        Seat::Message => Some(wire::WorkKind::Message),
        Seat::Other => None,
    };
    let first = seats
        .iter()
        .find(|(_, seat)| !matches!(seat, Seat::Tool(index) if tools[*index].call.is_none()))?
        .0;
    let (_, last) = shown.last()?;
    let mut kinds = Vec::new();
    for kind in shown.iter().filter_map(|(_, seat)| kind(seat)) {
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    let mut images = Vec::new();
    let mut tool_count = 0;
    let mut last_tool_presentation: Option<Box<str>> = None;
    for (_, seat) in &shown {
        let Seat::Tool(index) = seat else { continue };
        tool_count += 1;
        last_tool_presentation = tools[*index]
            .call
            .as_ref()
            .and_then(|call| call.presentation.clone());
        let Some(result) = &tools[*index].result else {
            continue;
        };
        if result.image {
            images.push(wire::WorkImage {
                position: result.position.clone(),
                image: None,
            });
        }
        images.extend((0..result.images).map(|image| wire::WorkImage {
            position: result.position.clone(),
            image: Some(image),
        }));
    }
    let image_count = images.len() as u64;
    images.drain(..images.len().saturating_sub(4));
    let end_member = members.last()?;
    let end = &end_member.row.chunk;
    let unfinished = matches!(end.position, wire::HistoryRowAddress::Live { .. })
        && end
            .timing
            .as_ref()
            .is_some_and(|timing| timing.finished.is_none());
    let last_thought = unfinished
        .then(|| {
            seats.iter().rev().find_map(|(index, seat)| {
                matches!(seat, Seat::Thought)
                    .then(|| &members[*index].row)
                    .and_then(|row| {
                        let projection::Body::Text(body) = &row.body else {
                            return None;
                        };
                        Some(Box::new(wire::WorkThought {
                            position: row.chunk.position.clone(),
                            offset: body.len_bytes() as u64,
                            text: thought_tail(body)?,
                        }))
                    })
            })
        })
        .flatten();
    let end_offset =
        if unfinished && end.tool.is_none() && end.field == wire::HistoryField::Thinking {
            match &end_member.row.body {
                projection::Body::Text(body) => body.len_bytes() as u64,
                _ => 0,
            }
        } else {
            0
        };
    let slept = tools
        .iter()
        .any(|tool| tool.call.as_ref().is_some_and(|call| call.name == "sleep"));
    let mut reported_worker: Option<String> = None;
    let mut reported_attachments: Vec<wire::ReportedAttachment> = Vec::new();
    let mut seen_attachments = std::collections::BTreeSet::<(String, String)>::new();
    use maka_agent_facts::message::MessageOrigin;
    let mut non_room_input = None;
    for (index, member) in members.iter().enumerate() {
        let chunk = &member.row.chunk;
        if chunk.role != wire::Role::User || chunk.field != wire::HistoryField::Body {
            continue;
        }
        let Some(origin) = chunk.origin.as_ref() else {
            continue;
        };
        if !matches!(
            origin,
            MessageOrigin::Room { .. } | MessageOrigin::RoomSpace { .. }
        ) {
            non_room_input.get_or_insert(index);
        }
        let sender = match origin {
            MessageOrigin::BakaWorker { session_id, .. }
            | MessageOrigin::DiscoveryReport { session_id }
            | MessageOrigin::SessionCompletion { session_id, .. } => {
                if reported_worker.is_none() {
                    reported_worker = Some(session_id.clone());
                }
                session_id.as_str()
            }
            MessageOrigin::Session { execution, .. } => execution.session_id.as_str(),
            _ => continue,
        };
        if let projection::Body::Text(body) = &member.row.body {
            let text = body.to_string();
            for attachment_id in
                maka_agent_state::session_history::source_tree::extract_attachment_ids(&text)
            {
                let pair = (attachment_id, sender.to_owned());
                if seen_attachments.insert(pair.clone()) {
                    reported_attachments.push(wire::ReportedAttachment {
                        attachment_id: pair.0,
                        session_id: pair.1,
                    });
                }
            }
        }
    }
    let work = wire::WorkGroup {
        end: wire::Cursor {
            field: end.field,
            position: end.position.clone(),
            offset: end_offset,
        },
        last: kind(last).unwrap_or(wire::WorkKind::Message),
        first_tool_use_id: members[first]
            .row
            .chunk
            .tool
            .as_ref()
            .map(|tool| tool.tool_use_id.clone()),
        last_tool_use_id: match last {
            Seat::Tool(index) => Some(tools[*index].tool_use_id.clone()),
            _ => None,
        },
        last_tool_presentation,
        last_call: match last {
            Seat::Tool(index) => tools[*index].call.clone().map(Box::new),
            _ => None,
        },
        last_thought,
        kinds,
        thoughts: shown
            .iter()
            .filter(|(_, seat)| matches!(seat, Seat::Thought))
            .count() as u64,
        tools: tool_count,
        messages: shown
            .iter()
            .filter(|(_, seat)| matches!(seat, Seat::Message))
            .count() as u64,
        image_count,
        images,
        slept,
        reported_worker,
        reported_attachments,
    };
    let anchor = &members[first].row.chunk;
    if let Some(input) = non_room_input
        && matches!(anchor.position, wire::HistoryRowAddress::Snapshot { .. })
        && matches!(
            anchor.origin,
            None | Some(MessageOrigin::Room { .. } | MessageOrigin::RoomSpace { .. })
        )
    {
        members[first].row.chunk.origin = members[input].row.chunk.origin.take();
    }
    let first = members.into_iter().nth(first)?;
    let mut chunk = first.row.chunk;
    chunk.text.clear();
    chunk.offset = 0;
    chunk.total_bytes = 0;
    chunk.tool = None;
    chunk.attachments.clear();
    chunk.has_references = false;
    chunk.recommendations = None;
    chunk.message_id = None;
    chunk.work = Some(Box::new(work));
    Some(Selected {
        data: first.data,
        item: first.item,
        tool_collision: false,
        tool_superseded: false,
        row: projection::Row {
            chunk,
            visible: true,
            continuation: None,
            body: projection::Body::Empty,
            fields: Vec::new(),
        },
    })
}
async fn keep_step_in_group(
    tree: &SourceTree,
    row: &mut Selected,
    extent: usize,
    turn: &Option<TurnKey>,
    cache: &mut Cache,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<bool, String> {
    if is_empty_thinking(row, stop).await? {
        return Ok(false);
    }
    // A tool return whose call lies outside this group belongs to the call's group.
    if let (SourceItem::Canonical(_), Some(tool)) = (&row.item, &row.row.chunk.tool)
        && tool.call.is_none()
    {
        let key = (segment(&row.row.chunk.position), tool.tool_use_id.clone());
        resolve_single(tree, &key, cache, stop).await?;
        return match cache.tools.get(&key).map(|entry| &entry.resolution) {
            Some(ToolResolution::Resolved {
                call: Some((_, order)),
                ..
            }) => {
                let order = order.clone();
                call_in_group(tree, extent, &order, turn, cache, stop).await
            }
            Some(ToolResolution::Collision) => Ok(true),
            _ => Ok(false),
        };
    }
    Ok(true)
}
async fn is_empty_thinking(
    selected: &mut Selected,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<bool, String> {
    if selected.row.chunk.tool.is_some() || selected.row.chunk.field != wire::HistoryField::Thinking
    {
        return Ok(false);
    }
    if matches!(selected.row.body, projection::Body::Field(_)) {
        let RenderedExcerpt {
            offset,
            total,
            text,
            ..
        } = display(
            selected,
            wire::HistoryView::Chat,
            SourcePosition::Start,
            4096,
            stop,
        )
        .await?;
        if offset + text.len() as u64 >= total && text.trim().is_empty() {
            selected.row.body = projection::Body::Empty;
        }
    }
    Ok(match &selected.row.body {
        projection::Body::Empty => true,
        projection::Body::Text(body) => body.chunks().all(|text| text.trim().is_empty()),
        projection::Body::Field(_) => false,
    })
}
fn record_step_group(
    cache: &mut Cache,
    slot: &mut Option<usize>,
    turn: &Option<TurnKey>,
    position: &wire::HistoryRowAddress,
    order: &wire::HistoryOrder,
) -> usize {
    let index = *slot.get_or_insert_with(|| {
        if let Some(existing) = cache.step_groups.iter().position(|(key, extent)| {
            key == turn && order >= &extent.start_order && order <= &extent.end_order
        }) {
            return existing;
        }
        let next = cache.step_groups.len();
        cache.step_groups.push((
            turn.clone(),
            StepGroupExtent {
                start: position.clone(),
                start_order: order.clone(),
                end_order: order.clone(),
                bounded: false,
            },
        ));
        next
    });
    let extent = &mut cache.step_groups[index].1;
    if order < &extent.start_order {
        extent.start = position.clone();
        extent.start_order = order.clone();
    }
    if order > &extent.end_order {
        extent.end_order = order.clone();
    }
    index
}
async fn call_in_group(
    tree: &SourceTree,
    extent_idx: usize,
    call_order: &wire::HistoryOrder,
    turn: &Option<TurnKey>,
    cache: &mut Cache,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<bool, String> {
    let extent = &cache.step_groups[extent_idx].1;
    if call_order >= &extent.start_order {
        return Ok(call_order <= &extent.end_order);
    }
    if extent.bounded {
        return Ok(false);
    }
    let (matched, edge) = scan_step_group(
        tree,
        (extent.start.clone(), extent.start_order.clone()),
        call_order,
        false,
        turn,
        cache,
        stop,
    )
    .await?;
    let extent = &mut cache.step_groups[extent_idx].1;
    (extent.start, extent.start_order) = edge;
    extent.bounded = !matched;
    Ok(matched)
}

fn segment(address: &wire::HistoryRowAddress) -> Segment {
    (address.path().to_vec(), snapshot_id(address))
}

fn tool_scope(address: &wire::HistoryRowAddress, item: &HistoryItem) -> Option<ToolScope> {
    let (id, _) =
        maka_agent_facts::tool_call::fact_tool_use_id(item.recorded.run, &item.recorded.fact)?;
    Some((segment(address), id))
}

async fn load_page(
    tree: &SourceTree,
    positions: &[QualifiedRow],
    cache: &mut Cache,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<PageItems, String> {
    let mut sequences = BTreeMap::<_, BTreeSet<_>>::new();
    for row in positions {
        if let Some((sequence, _)) = canonical_position(&row.address) {
            sequences
                .entry(segment(&row.address))
                .or_default()
                .insert(sequence);
        }
    }
    let mut page = PageItems::new();
    let mut missing = BTreeMap::<Segment, Vec<String>>::new();
    cache.page_tools.clear();
    for ((path, snapshot), sequences) in sequences {
        let items = tree
            .canonical_items_in_segment(&path, snapshot, sequences.into_iter().collect())
            .await
            .map_err(|error| error.to_string())?;
        #[cfg(test)]
        {
            cache.loaded_canonical_items += items.len();
        }
        let segment = (path, snapshot);
        for item in items
            .values()
            .filter(|item| projection::visible(&item.recorded.fact))
        {
            let Some((id, _)) = maka_agent_facts::tool_call::fact_tool_use_id(
                item.recorded.run,
                &item.recorded.fact,
            ) else {
                continue;
            };
            let scope = (segment.clone(), id);
            if !cache.page_tools.contains(&scope) && !cache.tools.contains_key(&scope) {
                missing
                    .entry(segment.clone())
                    .or_default()
                    .push(scope.1.clone());
            }
            cache.page_tools.insert(scope);
        }
        page.insert(segment, items);
    }
    for (segment, ids) in missing {
        Box::pin(resolve_segment(tree, &segment, ids, cache, stop)).await?;
    }
    cache.evict_tools(None);
    Ok(page)
}

const TOOL_SOURCE_PAGE_SIZE: u32 = 64;
const MAX_CACHED_TOOLS: usize = 512;

async fn resolve_segment(
    tree: &SourceTree,
    segment: &Segment,
    ids: Vec<String>,
    cache: &mut Cache,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<(), String> {
    let (path, snapshot) = segment;
    let resolutions = tree
        .resolve_tools_in_segment(path, *snapshot, ids, &mut cache.executors, stop)
        .await
        .map_err(|error| error.to_string())?;
    for (id, resolution) in resolutions {
        let key = (segment.clone(), id);
        cache.tool_fifo.push_back(key.clone());
        cache.tools.insert(
            key,
            CachedTool {
                resolution,
                paired: None,
            },
        );
    }
    Ok(())
}

fn superseded(
    address: &wire::HistoryRowAddress,
    item: &HistoryItem,
    cache: &Cache,
) -> Option<SupersededAnchor> {
    use maka_agent_facts::tool_call::{ToolHistoryStage, tool_history_stage};
    if !matches!(
        tool_history_stage(&item.recorded.fact, None),
        Some(ToolHistoryStage::Result(_))
    ) {
        return None;
    }
    match cache
        .tools
        .get(&tool_scope(address, item)?)
        .map(|entry| &entry.resolution)
    {
        Some(ToolResolution::Resolved {
            call,
            winner: Some(winner),
        }) if &winner.0 != address => Some(SupersededAnchor {
            winner: winner.clone(),
            call: call.clone(),
        }),
        _ => None,
    }
}

async fn resolve_single(
    tree: &SourceTree,
    scope: &ToolScope,
    cache: &mut Cache,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<(), String> {
    if !cache.tools.contains_key(scope) {
        Box::pin(resolve_segment(
            tree,
            &scope.0,
            vec![scope.1.clone()],
            cache,
            stop,
        ))
        .await?;
        cache.evict_tools(Some(scope));
    }
    Ok(())
}

pub(super) async fn load_context_page(
    tree: &SourceTree,
    positions: Vec<QualifiedRow>,
    cache: &mut Cache,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<Vec<Selected>, String> {
    let mut loaded = load_page(tree, &positions, cache, stop).await?;
    let mut rows = Vec::new();
    let mut positions = positions.into_iter().peekable();
    while let Some(qualified) = positions.next() {
        let item = take_item(tree, &qualified, positions.peek(), &mut loaded, stop).await?;
        if let SourceItem::Canonical(canonical) = &item {
            if matches!(canonical.recorded.fact, Fact::Cell { .. }) {
                continue;
            }
            if !projection::visible(&canonical.recorded.fact)
                && maka_agent_facts::tool_call::fact_tool_use_id(
                    canonical.recorded.run,
                    &canonical.recorded.fact,
                )
                .is_some()
            {
                continue;
            }
            if superseded(&qualified.address, canonical, cache).is_some() {
                continue;
            }
        }
        let selected = project_item(
            tree,
            &qualified.address,
            qualified.order,
            item,
            cache,
            false,
            stop,
        )
        .await?;
        if selected.row.chunk.field == wire::HistoryField::Thinking {
            continue;
        }
        rows.push(selected);
    }
    Ok(rows)
}

pub(super) async fn pair(
    tree: &SourceTree,
    row: &mut Selected,
    cache: &mut Cache,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<(), String> {
    if row.tool_collision {
        return Ok(());
    }
    let (Some(tool), SourceItem::Canonical(_)) = (&row.row.chunk.tool, &row.item) else {
        return Ok(());
    };
    let address = row.row.chunk.position.clone();
    let id = tool.tool_use_id.clone();
    let key = (segment(&address), id.clone());
    resolve_single(tree, &key, cache, stop).await?;
    let Some(entry) = cache.tools.get(&key) else {
        return Ok(());
    };
    if let Some(paired) = &entry.paired {
        row.row.chunk.tool = Some(paired.clone());
        return Ok(());
    }
    let ToolResolution::Resolved { call, winner } = &entry.resolution else {
        return Ok(());
    };
    let (call, winner) = (call.clone(), winner.clone());
    let mut paired = wire::Tool {
        tool_use_id: id,
        call: None,
        result: None,
    };
    if let Some((call_addr, call_order)) = call {
        paired.call = if call_addr == address {
            row.row.chunk.tool.as_ref().and_then(|t| t.call.clone())
        } else {
            Box::pin(unpaired_without_media(
                tree,
                &call_addr,
                Some(call_order),
                cache,
                stop,
            ))
            .await?
            .row
            .chunk
            .tool
            .and_then(|t| t.call)
        };
    }
    if let Some((win_addr, win_order)) = winner {
        paired.result = if win_addr == address {
            row.row.chunk.tool.as_ref().and_then(|t| t.result.clone())
        } else {
            Box::pin(unpaired(tree, &win_addr, Some(win_order), cache, stop))
                .await?
                .row
                .chunk
                .tool
                .and_then(|t| t.result)
        };
    }
    row.row.chunk.tool = Some(paired.clone());
    if let Some(entry) = cache.tools.get_mut(&key) {
        entry.paired = Some(paired);
    }
    Ok(())
}
pub(super) fn display_field(row: &projection::Row, view: wire::HistoryView) -> Option<SourceField> {
    if view == wire::HistoryView::Text
        && (row.chunk.role == wire::Role::ToolResult
            || row
                .chunk
                .tool
                .as_ref()
                .is_some_and(|tool| tool.result.is_some()))
    {
        [
            SourceField::Result,
            SourceField::Arguments,
            SourceField::Body,
            SourceField::Receipt,
        ]
        .into_iter()
        .find(|field| row.fields.iter().any(|(kind, _)| kind == field))
    } else if view == wire::HistoryView::Text
        && (row.chunk.role == wire::Role::ToolCall
            || row
                .chunk
                .tool
                .as_ref()
                .is_some_and(|tool| tool.call.is_some()))
    {
        [SourceField::Arguments, SourceField::ToolName]
            .into_iter()
            .find(|field| row.fields.iter().any(|(kind, _)| kind == field))
    } else {
        match &row.body {
            projection::Body::Field(field) => Some(*field),
            _ => None,
        }
    }
}
pub(super) async fn display(
    selected: &Selected,
    view: wire::HistoryView,
    position: SourcePosition,
    limit: usize,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<RenderedExcerpt, String> {
    let row = &selected.row;
    if view != wire::HistoryView::Text
        && matches!(
            row.chunk.role,
            wire::Role::Compaction | wire::Role::ToolCall | wire::Role::ToolResult
        )
    {
        return excerpt_ref(&Field::Text(TextBody::default()), None, position, limit);
    }
    if let Some(field) = display_field(row, view) {
        let value = &row
            .fields
            .iter()
            .find(|(kind, _)| *kind == field)
            .ok_or("agent_history_display_field_missing")?
            .1;
        return stream::field_excerpt(
            &selected.data,
            &selected.item,
            value,
            None,
            position,
            limit,
            true,
            false,
            stop,
        )
        .await;
    }
    match &row.body {
        projection::Body::Text(body) => {
            excerpt_ref(&Field::Text(body.clone()), None, position, limit)
        }
        projection::Body::Empty => {
            excerpt_ref(&Field::Text(TextBody::default()), None, position, limit)
        }
        projection::Body::Field(_) => Err("agent_history_display_field_missing".into()),
    }
}

async fn resolve_tool_use_source(
    tree: &SourceTree,
    id: String,
    field: SourceField,
    cache: &mut Cache,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<Selected, String> {
    let prefers_stage = matches!(
        field,
        SourceField::Result | SourceField::Arguments | SourceField::ToolName
    );
    for (path, data) in tree.sources().rev() {
        let segment = (path.to_vec(), data.snapshot_id());
        if prefers_stage {
            let scope = (segment.clone(), id.clone());
            if !cache.tools.contains_key(&scope) {
                resolve_single(tree, &scope, cache, stop).await?;
            }
            let preferred = match (
                cache.tools.get(&scope).map(|entry| &entry.resolution),
                field,
            ) {
                (Some(ToolResolution::Resolved { winner, .. }), SourceField::Result) => {
                    winner.clone()
                }
                (
                    Some(ToolResolution::Resolved { call, .. }),
                    SourceField::Arguments | SourceField::ToolName,
                ) => call.clone(),
                _ => None,
            };
            if let Some((address, order)) = preferred {
                let row = unpaired(tree, &address, Some(order), cache, stop).await?;
                if row.row.fields.iter().any(|(kind, _)| *kind == field) {
                    return Ok(row);
                }
                continue;
            }
        }
        let mut before = None;
        loop {
            if stop.is_cancelled() {
                return Err("agent_history_cancelled".into());
            }
            let candidates = tree
                .tool_positions_before_in_segment(
                    path,
                    data.snapshot_id(),
                    &id,
                    before,
                    TOOL_SOURCE_PAGE_SIZE,
                )
                .await
                .map_err(|error| error.to_string())?;
            let full = candidates.len() == TOOL_SOURCE_PAGE_SIZE as usize;
            let sequences = candidates
                .iter()
                .map(|row| {
                    canonical_position(&row.address)
                        .map(|(sequence, _)| sequence)
                        .ok_or("agent_history_source_missing")
                })
                .collect::<Result<Vec<_>, _>>()?;
            before = sequences
                .last()
                .zip(candidates.last())
                .map(|(&sequence, row)| (sequence, row.order.item_index));
            let items = tree
                .canonical_items_in_segment(path, data.snapshot_id(), sequences)
                .await
                .map_err(|error| error.to_string())?;
            let mut page = PageItems::from([(segment.clone(), items)]);
            let mut candidates = candidates.into_iter().peekable();
            while let Some(row) = candidates.next() {
                let item = take_item(tree, &row, candidates.peek(), &mut page, stop).await?;
                let projected =
                    project_item(tree, &row.address, row.order, item, cache, false, stop).await?;
                if projected.row.fields.iter().any(|(kind, _)| *kind == field) {
                    return unpaired(
                        tree,
                        &row.address,
                        Some(projected.row.chunk.order),
                        cache,
                        stop,
                    )
                    .await;
                }
            }
            if !full {
                break;
            }
        }
    }
    Err("agent_history_source_missing".into())
}

async fn source_row(
    tree: &SourceTree,
    address: &wire::HistoryRowAddress,
    field: SourceField,
    cache: &mut Cache,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<Selected, String> {
    if stop.is_cancelled() {
        return Err("agent_history_cancelled".into());
    }
    let (item, order) = tree
        .item_with_order(address)
        .await
        .map_err(|e| e.to_string())?;
    if field == SourceField::Body
        && let SourceItem::Canonical(fact) = &item
    {
        let data = tree
            .source_for_path(address.path(), snapshot_id(address))
            .await
            .map_err(|e| e.to_string())?;
        if let Some(mut row) = projection::message_row(&data, fact, address, stop).await? {
            row.chunk.order = order;
            return Ok(Selected {
                data,
                item,
                row,
                tool_collision: false,
                tool_superseded: false,
            });
        }
    }
    project_item(tree, address, order, item, cache, true, stop).await
}

pub(crate) async fn source(
    owner: &Owner,
    scope: &Scope,
    input: ui::HistorySourceRead,
) -> Result<ui::HistorySourcePage, String> {
    let history = open(owner, scope, &input.session_id).await?;
    let cut = cut(&history, Some(input.through)).await?;
    let tree = SourceTree::live(&history, &cut, Some(&scope.cancellation))
        .await
        .map_err(|error| error.to_string())?;
    let mut cache = Cache::default();
    let mut selected = match input.source {
        ui::HistorySourceReference::Row { position } => {
            source_row(
                &tree,
                &position,
                input.field,
                &mut cache,
                &scope.cancellation,
            )
            .await?
        }
        ui::HistorySourceReference::ToolUse { tool_use_id } => {
            resolve_tool_use_source(
                &tree,
                tool_use_id,
                input.field,
                &mut cache,
                &scope.cancellation,
            )
            .await?
        }
    };
    pair(&tree, &mut selected, &mut cache, &scope.cancellation).await?;
    let source = source_value(
        &selected,
        input.field,
        input.path,
        input.position,
        &scope.cancellation,
    )
    .await?;
    let file_path = match &selected.item {
        SourceItem::Canonical(item) => {
            let original = selected
                .data
                .run_source(item.recorded.run)
                .await
                .map_err(|error| error.to_string())?;
            crate::source_path::file_path(&source, &original.spec.workspace)
        }
        SourceItem::Imported { .. } => None,
    };
    check_cancelled(scope)?;
    Ok(ui::HistorySourcePage::Ready {
        through: cut.through_sequence,
        source: Box::new(source),
        file_path,
    })
}
pub(crate) async fn snapshot_source(
    snapshot: &Snapshot,
    address: wire::HistoryRowAddress,
    field: SourceField,
    path: Option<Vec<SourceSegment>>,
    position: SourcePosition,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<wire::HistorySource, String> {
    let tree = SourceTree::snapshot(snapshot)
        .await
        .map_err(|error| error.to_string())?;
    let mut cache = Cache::default();
    let mut selected = source_row(&tree, &address, field, &mut cache, stop).await?;
    pair(&tree, &mut selected, &mut cache, stop).await?;
    source_value(&selected, field, path, position, stop).await
}
fn canonical_position(address: &wire::HistoryRowAddress) -> Option<(u64, FactId)> {
    match address {
        wire::HistoryRowAddress::Live { sequence, fact, .. }
        | wire::HistoryRowAddress::Snapshot { sequence, fact, .. } => Some((*sequence, *fact)),
        wire::HistoryRowAddress::Imported { .. } => None,
    }
}

async fn take_item(
    tree: &SourceTree,
    row: &QualifiedRow,
    next: Option<&QualifiedRow>,
    page: &mut PageItems,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<SourceItem, String> {
    if stop.is_cancelled() {
        return Err("agent_history_cancelled".into());
    }
    let Some((sequence, fact)) = canonical_position(&row.address) else {
        return tree
            .item(&row.address)
            .await
            .map_err(|error| error.to_string());
    };
    let items = page
        .get_mut(&segment(&row.address))
        .ok_or("agent_history_source_missing")?;
    let item = if next.is_some_and(|next| {
        canonical_position(&next.address) == Some((sequence, fact))
            && next.address.path() == row.address.path()
            && snapshot_id(&next.address) == snapshot_id(&row.address)
    }) {
        items.get(&sequence).cloned()
    } else {
        items.remove(&sequence)
    };
    Ok(SourceItem::Canonical(
        item.filter(|item| item.recorded.id == fact)
            .ok_or("agent_history_source_missing")?,
    ))
}
pub(super) async fn source_value(
    selected: &Selected,
    field: SourceField,
    path: Option<Vec<SourceSegment>>,
    position: SourcePosition,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<wire::HistorySource, String> {
    let row = &selected.row;
    let value = &row
        .fields
        .iter()
        .find(|(kind, _)| *kind == field)
        .ok_or("agent_history_field_invalid")?
        .1;
    let RenderedExcerpt {
        format,
        offset,
        total: total_bytes,
        text,
    } = stream::field_excerpt(
        &selected.data,
        &selected.item,
        value,
        path.as_deref(),
        position,
        8192,
        field == SourceField::Result,
        field == SourceField::Original,
        stop,
    )
    .await?;
    let source = wire::HistorySource {
        model: row.chunk.model.clone(),
        origin: row.chunk.origin.clone(),
        position: row.chunk.position.clone(),
        timestamp: row.chunk.timestamp,
        role: match row.chunk.role {
            wire::Role::System => wire::SourceRole::System,
            wire::Role::Context => wire::SourceRole::Context,
            wire::Role::Tool => wire::SourceRole::Tool,
            wire::Role::User => wire::SourceRole::User,
            wire::Role::Assistant | wire::Role::Compaction => wire::SourceRole::Assistant,
            wire::Role::ToolCall => wire::SourceRole::ToolCall,
            wire::Role::ToolResult => wire::SourceRole::ToolResult,
            wire::Role::Failure => wire::SourceRole::Failure,
        },
        fields: row.fields.iter().map(|(field, _)| *field).collect(),
        field,
        path,
        format,
        offset,
        total_bytes,
        text,
        tool: row.chunk.tool.clone(),
    };
    Ok(source)
}
pub(crate) async fn prompt(
    owner: &Owner,
    scope: &Scope,
    input: ui::HistoryPromptRead,
) -> Result<Option<ui::HistoryPrompt>, String> {
    let history = open(owner, scope, &input.session_id).await?;
    let cut = cut(&history, Some(input.through)).await?;
    let tree = SourceTree::live(&history, &cut, Some(&scope.cancellation))
        .await
        .map_err(|error| error.to_string())?;
    let selected = selected(
        &tree,
        &input.position,
        &mut Cache::default(),
        &scope.cancellation,
    )
    .await?;
    let result = if selected.row.chunk.role == wire::Role::User {
        let RenderedExcerpt { offset, text, .. } = display(
            &selected,
            wire::HistoryView::Text,
            SourcePosition::Start,
            4096,
            &scope.cancellation,
        )
        .await?;
        let _ = offset;
        Some(ui::HistoryPrompt {
            position: input.position,
            text,
        })
    } else {
        None
    };
    check_cancelled(scope)?;
    Ok(result)
}

pub(super) fn excerpt_ref(
    field: &Field,
    path: Option<&[SourceSegment]>,
    position: SourcePosition,
    limit: usize,
) -> Result<RenderedExcerpt, String> {
    enum ValueRef<'a> {
        Text(&'a TextBody),
        String(&'a str),
        Json(&'a Value),
    }
    let value = match field {
        Field::Text(body) if path.is_none_or(|path| path.is_empty()) => ValueRef::Text(body),
        Field::Json(value) => {
            let mut value = value;
            for segment in path.unwrap_or_default() {
                value = match segment {
                    SourceSegment::Key(key) => value.get(key),
                    SourceSegment::Index(index) => value
                        .get(usize::try_from(*index).map_err(|_| "agent_history_path_invalid")?),
                }
                .ok_or("agent_history_path_invalid")?;
            }
            match value {
                Value::String(text) => ValueRef::String(text),
                value => ValueRef::Json(value),
            }
        }
        _ => return Err("agent_history_unresolved_content".into()),
    };
    match value {
        ValueRef::Json(value) => match position {
            SourcePosition::Tail => {
                let mut tail = TailWindow::new(limit);
                serde_json::to_writer(&mut tail, value).map_err(|error| error.to_string())?;
                let total = tail.total;
                let start = total.saturating_sub(limit as u64);
                finish(
                    SourceFormat::Json,
                    start,
                    total,
                    tail.into_bytes(),
                    position,
                )
            }
            SourcePosition::Start
            | SourcePosition::After { .. }
            | SourcePosition::Before { .. } => {
                let (start, end, check_offset) = match position {
                    SourcePosition::Start => (0, limit as u64, None),
                    SourcePosition::After { offset } => {
                        (offset, offset.saturating_add(limit as u64), Some(offset))
                    }
                    SourcePosition::Before { offset } => {
                        (offset.saturating_sub(limit as u64), offset, Some(offset))
                    }
                    SourcePosition::Tail => unreachable!(),
                };
                let mut window = Window::new(start, end);
                serde_json::to_writer(&mut window, value).map_err(|error| error.to_string())?;
                let total = window.total;
                if check_offset.is_some_and(|offset| offset > total) {
                    return Err("agent_cursor_invalid".into());
                }
                finish(SourceFormat::Json, start, total, window.bytes, position)
            }
        },
        ValueRef::Text(body) => {
            let total = body.len_bytes() as u64;
            let (start, end) = resolve_range(position, total, limit)?;
            let (base, slice) = (start.saturating_sub(3)..=start)
                .rev()
                .find_map(|base| {
                    body.slice(base as usize..body.len_bytes())
                        .map(|slice| (base, slice))
                })
                .ok_or("agent_cursor_invalid")?;
            let mut window = Window::new(start - base, end - base);
            for chunk in slice.chunks() {
                if window.total >= window.end {
                    break;
                }
                window
                    .write_all(chunk.as_bytes())
                    .map_err(|error| error.to_string())?;
            }
            finish(SourceFormat::Text, start, total, window.bytes, position)
        }
        ValueRef::String(text) => {
            let total = text.len() as u64;
            let (start, end) = resolve_range(position, total, limit)?;
            let bytes = text.as_bytes()[start as usize..end as usize].to_vec();
            finish(SourceFormat::Text, start, total, bytes, position)
        }
    }
}

pub(super) fn finish(
    format: SourceFormat,
    start: u64,
    total: u64,
    mut bytes: Vec<u8>,
    position: SourcePosition,
) -> Result<RenderedExcerpt, String> {
    let mut offset = start;
    if matches!(
        position,
        SourcePosition::Tail | SourcePosition::Before { .. }
    ) {
        while bytes.first().is_some_and(|b| b & 0xc0 == 0x80) {
            bytes.remove(0);
            offset += 1;
        }
    }
    loop {
        match std::str::from_utf8(&bytes) {
            Ok(_) => break,
            Err(error)
                if error.error_len().is_none()
                    && !matches!(position, SourcePosition::Before { .. }) =>
            {
                bytes.truncate(error.valid_up_to());
            }
            Err(_) => return Err("agent_cursor_invalid".into()),
        }
    }
    Ok(RenderedExcerpt {
        format,
        offset,
        total,
        text: String::from_utf8(bytes).map_err(|_| "agent_cursor_invalid")?,
    })
}
pub(super) fn resolve_range(
    position: SourcePosition,
    total: u64,
    limit: usize,
) -> Result<(u64, u64), String> {
    let (start, end) = match position {
        SourcePosition::Start => (0, total.min(limit as u64)),
        SourcePosition::Tail => (total.saturating_sub(limit as u64), total),
        SourcePosition::After { offset } => {
            (offset, total.min(offset.saturating_add(limit as u64)))
        }
        SourcePosition::Before { offset } => (offset.saturating_sub(limit as u64), offset),
    };
    if start > end || end > total {
        return Err("agent_cursor_invalid".into());
    }
    Ok((start, end))
}

pub(super) async fn stream_text_display(
    selected: &Selected,
    chunk_limit: usize,
    stop: &tokio_util::sync::CancellationToken,
    mut on_piece: impl AsyncFnMut(u64, u64, String) -> Result<(), String>,
) -> Result<(), String> {
    let row = &selected.row;
    if let Some(field) = display_field(row, wire::HistoryView::Text) {
        let value = &row
            .fields
            .iter()
            .find(|(kind, _)| *kind == field)
            .ok_or("agent_history_display_field_missing")?
            .1;
        return match value {
            Field::Text(_) | Field::Json(_) => {
                stream_inline_field(value, chunk_limit, stop, &mut on_piece).await
            }
            _ => {
                stream::stream_field(
                    &selected.data,
                    &selected.item,
                    value,
                    chunk_limit,
                    stop,
                    on_piece,
                )
                .await
            }
        };
    }
    match &row.body {
        projection::Body::Text(body) => {
            emit_text_body(body, chunk_limit, stop, &mut on_piece).await
        }
        projection::Body::Empty => on_piece(0, 0, String::new()).await,
        projection::Body::Field(_) => Err("agent_history_display_field_missing".into()),
    }
}

async fn stream_inline_field(
    field: &Field,
    chunk_limit: usize,
    stop: &tokio_util::sync::CancellationToken,
    on_piece: &mut impl AsyncFnMut(u64, u64, String) -> Result<(), String>,
) -> Result<(), String> {
    match field {
        Field::Text(body) => emit_text_body(body, chunk_limit, stop, on_piece).await,
        Field::Json(Value::String(text)) => emit_str(text, chunk_limit, stop, on_piece).await,
        Field::Json(json) => {
            let encoded = serde_json::to_string(json).map_err(|error| error.to_string())?;
            emit_str(&encoded, chunk_limit, stop, on_piece).await
        }
        _ => Err("agent_history_unresolved_content".into()),
    }
}

async fn emit_str(
    text: &str,
    chunk_limit: usize,
    stop: &tokio_util::sync::CancellationToken,
    on_piece: &mut impl AsyncFnMut(u64, u64, String) -> Result<(), String>,
) -> Result<(), String> {
    let total = text.len() as u64;
    if total == 0 {
        return on_piece(0, 0, String::new()).await;
    }
    let mut pos = 0;
    while pos < text.len() {
        if stop.is_cancelled() {
            return Err("agent_observation_cancelled".into());
        }
        let end = text.floor_char_boundary((pos + chunk_limit).min(text.len()));
        on_piece(pos as u64, total, text[pos..end].to_owned()).await?;
        pos = end;
    }
    Ok(())
}

async fn emit_text_body(
    body: &TextBody,
    chunk_limit: usize,
    stop: &tokio_util::sync::CancellationToken,
    on_piece: &mut impl AsyncFnMut(u64, u64, String) -> Result<(), String>,
) -> Result<(), String> {
    let total = body.len_bytes() as u64;
    if total == 0 {
        return on_piece(0, 0, String::new()).await;
    }
    let mut offset = 0u64;
    let mut pending = String::new();
    for piece in body.chunks() {
        let mut rest = piece;
        while !rest.is_empty() {
            if stop.is_cancelled() {
                return Err("agent_observation_cancelled".into());
            }
            let space = chunk_limit.saturating_sub(pending.len());
            if space == 0 {
                let len = pending.len() as u64;
                on_piece(offset, total, std::mem::take(&mut pending)).await?;
                offset += len;
                continue;
            }
            let take = rest.floor_char_boundary(space.min(rest.len()));
            if take == 0 {
                let len = pending.len() as u64;
                on_piece(offset, total, std::mem::take(&mut pending)).await?;
                offset += len;
                continue;
            }
            pending.push_str(&rest[..take]);
            rest = &rest[take..];
        }
    }
    if !pending.is_empty() {
        if stop.is_cancelled() {
            return Err("agent_observation_cancelled".into());
        }
        on_piece(offset, total, pending).await?;
    }
    Ok(())
}

pub(super) struct Window {
    start: u64,
    end: u64,
    pub(super) total: u64,
    pub(super) bytes: Vec<u8>,
}
impl Window {
    pub(super) fn new(start: u64, end: u64) -> Self {
        Self {
            start,
            end,
            total: 0,
            bytes: Vec::new(),
        }
    }
}
impl Write for Window {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let start = self
            .start
            .saturating_sub(self.total)
            .min(bytes.len() as u64) as usize;
        let end = self.end.saturating_sub(self.total).min(bytes.len() as u64) as usize;
        if start < end {
            self.bytes.extend_from_slice(&bytes[start..end]);
        }
        self.total += bytes.len() as u64;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(super) struct TailWindow {
    limit: usize,
    pub(super) total: u64,
    bytes: std::collections::VecDeque<u8>,
}
impl TailWindow {
    pub(super) fn new(limit: usize) -> Self {
        Self {
            limit,
            total: 0,
            bytes: std::collections::VecDeque::with_capacity(limit.min(32 * 1024)),
        }
    }
    pub(super) fn into_bytes(self) -> Vec<u8> {
        self.bytes.into()
    }
}
impl Write for TailWindow {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.total += bytes.len() as u64;
        if self.limit == 0 || bytes.is_empty() {
            return Ok(bytes.len());
        }
        if bytes.len() >= self.limit {
            self.bytes.clear();
            self.bytes.extend(&bytes[bytes.len() - self.limit..]);
        } else {
            let overflow = (self.bytes.len() + bytes.len()).saturating_sub(self.limit);
            if overflow > 0 {
                self.bytes.drain(..overflow);
            }
            self.bytes.extend(bytes);
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rope_and_contiguous_text_agree_on_utf8_page_boundaries() {
        let text = "a\u{00e9}你🌱".repeat(200);
        let rope = Field::Text(text.as_str().into());
        let flat = Field::Json(Value::String(text));
        let read = |field: &Field, position, limit| {
            excerpt_ref(field, None, position, limit)
                .map(|part| (part.offset, part.total, part.text))
        };
        for offset in (993..1008).chain(1996..=2001) {
            for limit in [1, 2, 3, 4, 17, 1024] {
                for position in [
                    SourcePosition::After { offset },
                    SourcePosition::Before { offset },
                ] {
                    assert_eq!(
                        read(&rope, position, limit),
                        read(&flat, position, limit),
                        "{position:?}, {limit} bytes"
                    );
                }
            }
        }
    }

    #[test]
    fn excerpt_ref_json_single_pass_matches_all_positions_and_errors() {
        let value = serde_json::json!({
            "prefix": "a".repeat(120),
            "utf8": "你好世界🚀尾端",
            "nested": [1, 2, 3],
        });
        let encoded = serde_json::to_string(&value).unwrap();
        let total = encoded.len() as u64;
        let field = Field::Json(value);

        let start = excerpt_ref(&field, None, SourcePosition::Start, 40).unwrap();
        assert_eq!(start.format, SourceFormat::Json);
        assert_eq!(start.offset, 0);
        assert_eq!(start.total, total);
        assert_eq!(start.text, &encoded[..40]);

        let after = excerpt_ref(&field, None, SourcePosition::After { offset: 40 }, 100).unwrap();
        assert_eq!(after.offset, 40);
        assert_eq!(after.total, total);
        assert!(encoded[40..].starts_with(&after.text));

        let tail = excerpt_ref(&field, None, SourcePosition::Tail, 20).unwrap();
        assert_eq!(tail.total, total);
        assert_eq!(tail.offset + tail.text.len() as u64, total);
        assert!(encoded.ends_with(&tail.text));

        let before =
            excerpt_ref(&field, None, SourcePosition::Before { offset: total }, 20).unwrap();
        assert_eq!(before.offset, tail.offset);
        assert_eq!(before.text, tail.text);

        let at_end =
            excerpt_ref(&field, None, SourcePosition::After { offset: total }, 10).unwrap();
        assert_eq!(at_end.offset, total);
        assert!(at_end.text.is_empty());

        assert!(
            excerpt_ref(
                &field,
                None,
                SourcePosition::After { offset: total + 1 },
                10
            )
            .is_err()
        );
        assert!(
            excerpt_ref(
                &field,
                None,
                SourcePosition::Before { offset: total + 1 },
                10
            )
            .is_err()
        );

        // Nested string path slices directly as SourceFormat::Text.
        let path = [SourceSegment::Key("utf8".into())];
        let nested = excerpt_ref(&field, Some(&path), SourcePosition::Tail, 10).unwrap();
        assert_eq!(nested.format, SourceFormat::Text);
        assert!("你好世界🚀尾端".ends_with(&nested.text));
    }

    #[tokio::test]
    async fn stream_inline_field_matches_excerpt_ref_for_json_string_and_json_object() {
        let stop = tokio_util::sync::CancellationToken::new();
        let raw = "line1\n\"quoted\" 你好🚀";
        let field = Field::Json(Value::String(raw.to_owned()));
        let expected = excerpt_ref(&field, None, SourcePosition::Start, raw.len()).unwrap();
        assert_eq!(expected.text, raw);
        assert_eq!(expected.total, raw.len() as u64);

        let mut chunks = Vec::new();
        stream_inline_field(&field, 8, &stop, &mut async |offset, total, text| {
            chunks.push((offset, total, text));
            Ok(())
        })
        .await
        .unwrap();
        assert!(chunks.len() >= 2);
        let mut expected_offset = 0u64;
        let mut joined = String::new();
        for (offset, total, text) in chunks {
            assert_eq!(offset, expected_offset);
            assert_eq!(total, raw.len() as u64);
            expected_offset += text.len() as u64;
            joined.push_str(&text);
        }
        assert_eq!(joined, raw);
        assert_eq!(expected_offset, raw.len() as u64);
    }

    #[test]
    fn chat_mode_filter_excludes_room_origin_and_hidden_session_token_uris() {
        use maka_agent_facts::{
            durable::FactId,
            history::{HistoryOrder, HistoryRowAddress},
            message::MessageOrigin,
            room::RoomAuthor,
        };

        // Canonical projection leaves chunk.text empty and stores text in row.body.
        let make_projected_user_chunk = |origin: Option<MessageOrigin>| wire::Chunk {
            imported_turn: None,
            order: HistoryOrder {
                path: Vec::new(),
                item_index: 0,
            },
            model_part: None,
            source_citation: false,
            citation: None,
            citation_anchor: None,
            has_references: false,
            quotes: Vec::new(),
            recommendations: None,
            final_output: false,
            reply_info: None,
            final_answer: false,
            model: None,
            origin,
            compaction: None,
            timing: None,
            folded_work: None,
            work: None,
            field: wire::HistoryField::Body,
            message_id: Some("msg_1".into()),
            run_id: None,
            turn_id: Some("turn_1".into()),
            timestamp: Some(1),
            role: wire::Role::User,
            position: HistoryRowAddress::Live {
                sequence: 1,
                fact: FactId::new(),
                item_index: 0,
            },
            offset: 0,
            total_bytes: 0,
            text: String::new(),
            tool: None,
            attachments: Vec::new(),
        };

        // Room-originated user rows are hidden in Ordinary chat and must be excluded.
        let room_chunk = make_projected_user_chunk(Some(MessageOrigin::Room {
            root_id: None,
            session_id: "room_1".into(),
            message_id: "rm_1".into(),
            author: RoomAuthor::Human,
            reply_to: None,
            mentions: Vec::new(),
            hop_count: None,
        }));
        assert!(!chat_mode_allows_chunk_role(
            &room_chunk,
            ui::HistorySearchChatMode::Ordinary,
        ));

        let room_space_chunk = make_projected_user_chunk(Some(MessageOrigin::RoomSpace {
            room_id: "room_1".into(),
            space_id: "space_1".into(),
            seat_id: "seat_1".into(),
        }));
        assert!(!chat_mode_allows_chunk_role(
            &room_space_chunk,
            ui::HistorySearchChatMode::Ordinary,
        ));

        // Session reference chips (both single-line and multi-line) must match visible labels,
        // not hidden URIs, even when chunk.text is empty as emitted by canonical projection.
        let root_hex = "a".repeat(64);
        let token_text = format!(
            r"/skill:review check [@Design Doc](maka://session/sess_42) and [#Ops \[v2\]](maka://root/{root_hex}/session/ops_9)"
        );
        assert_eq!(
            skill_token_visible_text(&token_text),
            "/skill:review check @Design Doc and #Ops [v2]"
        );
        let empty_wire_chunk = make_projected_user_chunk(None);
        assert!(chat_mode_allows_chunk_role(
            &empty_wire_chunk,
            ui::HistorySearchChatMode::Ordinary,
        ));
        assert!(!row_body_matches_visible_chat_query(
            &empty_wire_chunk,
            &token_text,
            true,
            Some(SearchQueryFilter {
                query: "sess_42",
                case_sensitive: false,
                whole_word: false,
            }),
        ));
        assert!(!row_body_matches_visible_chat_query(
            &empty_wire_chunk,
            &token_text,
            true,
            Some(SearchQueryFilter {
                query: "maka://",
                case_sensitive: false,
                whole_word: false,
            }),
        ));
        assert!(row_body_matches_visible_chat_query(
            &empty_wire_chunk,
            &token_text,
            true,
            Some(SearchQueryFilter {
                query: "design doc",
                case_sensitive: false,
                whole_word: false,
            }),
        ));
        assert!(row_body_matches_visible_chat_query(
            &empty_wire_chunk,
            &token_text,
            true,
            Some(SearchQueryFilter {
                query: "#ops [v2]",
                case_sensitive: false,
                whole_word: false,
            }),
        ));
        let multiline_text = format!("Line 1\nCheck [@Design Doc](maka://session/sess_99)");
        assert!(!row_body_matches_visible_chat_query(
            &empty_wire_chunk,
            &multiline_text,
            true,
            Some(SearchQueryFilter {
                query: "sess_99",
                case_sensitive: false,
                whole_word: false,
            }),
        ));
        assert!(row_body_matches_visible_chat_query(
            &empty_wire_chunk,
            &multiline_text,
            true,
            Some(SearchQueryFilter {
                query: "Design Doc",
                case_sensitive: false,
                whole_word: false,
            }),
        ));
    }
}
