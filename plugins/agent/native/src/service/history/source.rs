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
use maka_agent_facts::{
    executor::{Selection, TurnUsage},
    history_snapshot::SnapshotId,
    model::PromptCacheUsage,
};
use projection::Field;
use std::io::Write;
use wire::{SourceField, SourceFormat, SourcePosition, SourceSegment};

use maka_agent_state::session_history::{
    snapshot::Snapshot,
    source_tree::{CompletedWork, QualifiedRow, RunRows, SourceItem, SourceTree},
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
}
type ToolScope = (Vec<RunId>, Option<SnapshotId>, String);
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
    views: std::collections::BTreeMap<RunId, std::sync::Arc<maka_agent_state::fold::RunView>>,
    tools: std::collections::BTreeMap<ToolScope, Option<(wire::Tool, Option<wire::HistoryOrder>)>>,
    step_groups: Vec<(Option<TurnKey>, StepGroupExtent)>,
    completed: std::collections::BTreeMap<RunId, Option<CompletedWork>>,
    folded_work: std::collections::BTreeMap<RunId, wire::FoldedWork>,
    pub chat: bool,
}
impl Cache {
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
                    .completed_work(run, &original.spec.turn_id)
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
    project_item(tree, address, order, item, cache, stop).await
}
async fn project_item(
    tree: &SourceTree,
    address: &wire::HistoryRowAddress,
    order: wire::HistoryOrder,
    item: SourceItem,
    cache: &mut Cache,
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
                if let BackendSpec::Executor { selection, .. } = &source.spec.backend {
                    let (view, transcript) = data
                        .executor_view(source.run)
                        .await
                        .map_err(|error| error.to_string())?;
                    timing.executor_usage = view
                        .external
                        .as_ref()
                        .and_then(|task| task.turn_usage.clone())
                        .map(Box::new);
                    if let Some(usage) = timing.executor_usage.as_deref_mut()
                        && let Some(cache) = executor_prompt_cache(selection, usage)
                    {
                        usage.tokens.input_tokens = Some(cache.input_tokens);
                        timing.prompt_cache = Some(cache);
                    }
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
            if row.chunk.role == wire::Role::ToolResult {
                media::describe_source(&data, item, &mut row, stop).await?;
            }
            row.chunk.timing = cache.timing.clone();
            if let Some(work) = completed {
                let run = item.recorded.run;
                if let std::collections::btree_map::Entry::Vacant(entry) =
                    cache.folded_work.entry(run)
                {
                    let mut images = Vec::new();
                    for position in work.image_sources {
                        let SourceItem::Canonical(image) = tree
                            .item(&position)
                            .await
                            .map_err(|error| error.to_string())?
                        else {
                            continue;
                        };
                        if let Some((content, count, _)) =
                            stream::media_metadata_from(&data, &image, stop).await?
                        {
                            if content {
                                images.push(wire::WorkImage {
                                    position: position.clone(),
                                    image: None,
                                });
                            }
                            images.extend((count.saturating_sub(4)..count).map(|index| {
                                wire::WorkImage {
                                    position: position.clone(),
                                    image: Some(index),
                                }
                            }));
                        }
                    }
                    let retained = images.len().saturating_sub(4);
                    images.drain(..retained);
                    entry.insert(wire::FoldedWork {
                        thoughts: work.thoughts,
                        messages: work.messages,
                        tools: work.tools,
                        image_count: work.image_count,
                        images,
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
    Ok(Selected { data, item, row })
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
fn executor_prompt_cache(selection: &Selection, usage: &TurnUsage) -> Option<PromptCacheUsage> {
    let read = usage.tokens.cache_read_tokens?;
    let input = usage.tokens.input_tokens?;
    let total = match (
        selection.executor.as_str(),
        selection.settings.runtime.as_deref(),
    ) {
        ("external", Some("antigravity" | "claude")) => input
            .checked_add(read)?
            .checked_add(usage.tokens.cache_write_tokens?)?,
        _ => input,
    };
    PromptCacheUsage::new(total, read)
}
pub(super) async fn search_anchor(
    tree: &SourceTree,
    address: &wire::HistoryRowAddress,
    order: wire::HistoryOrder,
    cache: &mut Cache,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<Option<(wire::HistoryRowAddress, wire::HistoryOrder)>, String> {
    if stop.is_cancelled() {
        return Err("agent_history_cancelled".into());
    }
    match tree
        .item(address)
        .await
        .map_err(|error| error.to_string())?
    {
        SourceItem::Canonical(item) => {
            use maka_agent_facts::executor::Output;
            if !matches!(
                item.recorded.fact,
                Fact::ExternalTaskObserved {
                    output: Output::OutputDelta { .. } | Output::ThinkingDelta { .. },
                    ..
                }
            ) {
                return Ok(
                    projection::visible(&item.recorded.fact).then(|| (address.clone(), order))
                );
            }
        }
        SourceItem::Imported { .. } => return Ok(Some((address.clone(), order))),
    }
    let row = unpaired(tree, address, Some(order), cache, stop).await?.row;
    if row.visible {
        return Ok(Some((row.chunk.position, row.chunk.order)));
    }
    if let Some(position) = row.continuation {
        let first = unpaired(tree, &position, None, cache, stop).await?.row;
        return Ok(Some((first.chunk.position, first.chunk.order)));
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
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Shape {
    Rows,
    /// With `cursor`, a step at the anchor belongs to a group already returned.
    Groups {
        cursor: bool,
    },
    /// Raw consecutive steps of one turn, used to collect a group before summarizing.
    GroupMembers,
    /// Visible steps belonging to the work group at the anchor.
    Steps,
}
struct StepGroupExtent {
    start: wire::HistoryRowAddress,
    start_order: wire::HistoryOrder,
    end_order: wire::HistoryOrder,
    bounded: bool,
}
fn order_cmp(left: &wire::HistoryOrder, right: &wire::HistoryOrder) -> std::cmp::Ordering {
    left.path
        .cmp(&right.path)
        .then(left.item_index.cmp(&right.item_index))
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
    shape: Shape,
    stop: &'a tokio_util::sync::CancellationToken,
) -> BoxFuture<'a, Result<Vec<Selected>, String>> {
    // Group backfill polls a second scan while the first is suspended. Keep
    // each scan's state out of its caller's future.
    Box::pin(scan_window(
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
    shape: Shape,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<Vec<Selected>, String> {
    let origin = anchor.clone();
    let mut bound = anchor;
    let mut exclude_anchor = false;
    let mut rows = Vec::new();
    let mut folded = None;
    let mut first = true;
    let mut may_backfill = origin.is_some();
    let mut steps_turn = None;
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
            None => folded.map(|(run, attempt)| RunRows::Folded { run, attempt }),
        };
        let page_size = match shape {
            Shape::Groups { .. } => 32,
            _ => limit.saturating_add(1).min(32) as u32,
        };
        let mut positions = tree
            .transcript_positions(bound.clone(), reverse, include_thinking, page_size, filter)
            .await
            .map_err(|error| error.to_string())?;
        first = false;
        let full = positions.len() == page_size as usize;
        let last = positions.last().map(|row| row.address.clone());
        if exclude_anchor
            && positions
                .first()
                .is_some_and(|row| Some(&row.address) == bound.as_ref())
        {
            positions.remove(0);
        }
        let mut seek = None;
        if cache.chat {
            for (index, row) in positions.iter().enumerate() {
                let Some(run) = row.run else { continue };
                if let Some(work) = completed_work(tree, &row.address, run, cache).await?
                    && Some((run, work.attempt)) != folded
                {
                    seek = Some((index, row.address.clone(), (run, work.attempt)));
                    break;
                }
            }
            if let Some((index, ..)) = &seek {
                positions.truncate(*index);
            }
        }
        let live_sequence = |row: &QualifiedRow| match row.address {
            wire::HistoryRowAddress::Live { sequence, .. } => Some(sequence),
            _ => None,
        };
        let mut sequences: Vec<_> = positions.iter().filter_map(live_sequence).collect();
        sequences.dedup();
        let mut live = if sequences.is_empty() {
            Default::default()
        } else {
            let data::DataSource::Live { history, cut } = tree
                .source_for_path(&[], None)
                .await
                .map_err(|e| e.to_string())?
            else {
                return Err("agent_history_live_source_missing".into());
            };
            history
                .items(&cut, sequences)
                .await
                .map_err(|e| e.to_string())?
        };
        let mut positions = positions.into_iter().peekable();
        let mut batch_steps = Vec::new();
        let mut hit_boundary = false;
        while let Some(qualified) = positions.next() {
            if stop.is_cancelled() {
                return Err("agent_history_cancelled".into());
            }
            let item = match &qualified.address {
                wire::HistoryRowAddress::Live { sequence, fact, .. } => {
                    let item = if positions.peek().and_then(live_sequence) == Some(*sequence) {
                        live.get(sequence).cloned()
                    } else {
                        live.remove(sequence)
                    };
                    SourceItem::Canonical(
                        item.filter(|item| item.recorded.id == *fact)
                            .ok_or("agent_history_source_missing")?,
                    )
                }
                address => tree.item(address).await.map_err(|e| e.to_string())?,
            };
            if let SourceItem::Canonical(item) = &item
                && !projection::visible(&item.recorded.fact)
            {
                continue;
            }
            let mut row =
                project_item(tree, &qualified.address, qualified.order, item, cache, stop).await?;
            if !row.row.visible
                || (!include_thinking && row.row.chunk.field == wire::HistoryField::Thinking)
                || (matches!(qualified.address, wire::HistoryRowAddress::Live { .. })
                    && folded.is_some_and(|(run, _)| qualified.run == Some(run))
                    && row.row.chunk.role == wire::Role::Assistant
                    && !row.row.chunk.final_output)
            {
                continue;
            }
            let step = step(&row.row.chunk);
            match shape {
                Shape::Rows => rows.push(row),
                Shape::GroupMembers => {
                    let key = turn_key(&row.row.chunk);
                    if !step || *steps_turn.get_or_insert_with(|| key.clone()) != key {
                        return Ok(rows);
                    }
                    rows.push(row);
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
                    rows.push(row);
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
                            rows.extend(
                                group(
                                    tree,
                                    members,
                                    reverse,
                                    extend,
                                    include_thinking,
                                    cache,
                                    stop,
                                )
                                .await?,
                            );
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
                        rows.extend(
                            group(
                                tree,
                                members,
                                reverse,
                                extend,
                                include_thinking,
                                cache,
                                stop,
                            )
                            .await?,
                        );
                        if rows.len() >= limit {
                            return Ok(rows);
                        }
                    }
                    rows.push(row);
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
                rows.push(row);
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
                rows.extend(
                    group(
                        tree,
                        members,
                        reverse,
                        extend,
                        include_thinking,
                        cache,
                        stop,
                    )
                    .await?,
                );
            }
            return Ok(rows);
        }
        bound = last;
        exclude_anchor = true;
    }
}
type TurnKey = (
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
        wire::Role::User => chunk
            .origin
            .as_ref()
            .is_some_and(|origin| !matches!(origin, MessageOrigin::Goal { .. })),
        _ => true,
    }
}
/// A scan that began inside a group also reads the group's rows behind its origin.
async fn group(
    tree: &SourceTree,
    mut members: Vec<Selected>,
    reverse: bool,
    extend: bool,
    include_thinking: bool,
    cache: &mut Cache,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<Option<Selected>, String> {
    if extend {
        let from = members[0].row.chunk.position.clone();
        let mut more = window(
            tree,
            Some(from.clone()),
            !reverse,
            include_thinking,
            usize::MAX,
            cache,
            None,
            Shape::GroupMembers,
            stop,
        )
        .await?;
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
    let returned: std::collections::BTreeSet<String> = members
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
    Ok(summarize(members))
}
/// Monotonic display/admission bitmask for an unfinished tool call at `WorkGroup.end`.
pub(super) fn tool_end_state(tool: &wire::Tool) -> u64 {
    let Some(call) = &tool.call else {
        return 0;
    };
    let has_display = call.title.is_some() || call.presentation.is_some();
    u64::from(has_display) | (u64::from(call.dispatched) << 1)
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
fn summarize(members: Vec<Selected>) -> Option<Selected> {
    enum Seat {
        Tool(usize),
        Thought,
        Message,
        Other,
    }
    let mut seats = Vec::new();
    let mut tools: Vec<(wire::Tool, Pairing)> = Vec::new();
    let mut tool_indices = std::collections::HashMap::<&str, usize>::new();
    for (member, selected) in members.iter().enumerate() {
        let chunk = &selected.row.chunk;
        if let Some(tool) = &chunk.tool {
            match tool_indices.get(tool.tool_use_id.as_str()).copied() {
                Some(index) => {
                    let (paired, pairing) = &mut tools[index];
                    pairing.absorb(paired, selected);
                }
                None => {
                    let mut paired = wire::Tool {
                        tool_use_id: tool.tool_use_id.clone(),
                        call: None,
                        result: None,
                    };
                    let mut pairing = Pairing::default();
                    pairing.absorb(&mut paired, selected);
                    tool_indices.insert(tool.tool_use_id.as_str(), tools.len());
                    seats.push((member, Seat::Tool(tools.len())));
                    tools.push((paired, pairing));
                }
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
        .filter_map(|(tool, _)| tool.call.as_ref())
        .filter(|call| call.origin == wire::ToolCallOrigin::CodeMode)
        .flat_map(|call| call.ancestor_tool_use_ids.iter().map(String::as_str))
        .collect();
    let shown: Vec<&(usize, Seat)> = seats
        .iter()
        .filter(|(_, seat)| match seat {
            // A return whose call is outside the group belongs to the call's group.
            Seat::Tool(index) => {
                let tool = &tools[*index].0;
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
                .0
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
        .find(|(_, seat)| !matches!(seat, Seat::Tool(index) if tools[*index].0.call.is_none()))?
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
            .0
            .call
            .as_ref()
            .and_then(|call| call.presentation.clone());
        let Some(result) = &tools[*index].0.result else {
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
    let end_offset = if unfinished {
        if let Some(tool) = &end.tool {
            tool_end_state(tool)
        } else if end.field == wire::HistoryField::Thinking {
            match &end_member.row.body {
                projection::Body::Text(body) => body.len_bytes() as u64,
                _ => 0,
            }
        } else {
            0
        }
    } else {
        0
    };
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
            Seat::Tool(index) => Some(tools[*index].0.tool_use_id.clone()),
            _ => None,
        },
        last_tool_presentation,
        last_call: match last {
            Seat::Tool(index) => tools[*index].0.call.clone().map(Box::new),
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
    };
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
    if matches!(row.item, SourceItem::Canonical(_))
        && row
            .row
            .chunk
            .tool
            .as_ref()
            .is_some_and(|tool| tool.call.is_none())
    {
        let Some(call_order) = pair_with_call_order(tree, row, cache, stop).await? else {
            return Ok(false);
        };
        if !call_in_group(tree, extent, &call_order, turn, cache, stop).await? {
            return Ok(false);
        }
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
            key == turn
                && order_cmp(order, &extent.start_order).is_ge()
                && order_cmp(order, &extent.end_order).is_le()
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
    if order_cmp(order, &extent.start_order).is_lt() {
        extent.start = position.clone();
        extent.start_order = order.clone();
    }
    if order_cmp(order, &extent.end_order).is_gt() {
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
    {
        let extent = &cache.step_groups[extent_idx].1;
        if order_cmp(call_order, &extent.end_order).is_gt() {
            return Ok(false);
        }
        if order_cmp(call_order, &extent.start_order).is_ge() {
            return Ok(true);
        }
        if extent.bounded {
            return Ok(false);
        }
    }
    let mut bound = cache.step_groups[extent_idx].1.start.clone();
    loop {
        // Non-step group boundaries and tool calls are never internal thinking rows.
        let mut positions = tree
            .transcript_positions(Some(bound.clone()), true, false, 32, None)
            .await
            .map_err(|error| error.to_string())?;
        let full = positions.len() == 32;
        let last = positions.last().map(|row| row.address.clone());
        if positions.first().is_some_and(|row| row.address == bound) {
            positions.remove(0);
        }
        let live_sequence = |row: &QualifiedRow| match row.address {
            wire::HistoryRowAddress::Live { sequence, .. } => Some(sequence),
            _ => None,
        };
        let mut sequences: Vec<_> = positions.iter().filter_map(live_sequence).collect();
        sequences.dedup();
        let mut live = if sequences.is_empty() {
            Default::default()
        } else {
            let data::DataSource::Live { history, cut } = tree
                .source_for_path(&[], None)
                .await
                .map_err(|e| e.to_string())?
            else {
                return Err("agent_history_live_source_missing".into());
            };
            history
                .items(&cut, sequences)
                .await
                .map_err(|e| e.to_string())?
        };
        let mut positions = positions.into_iter().peekable();
        while let Some(qualified) = positions.next() {
            if stop.is_cancelled() {
                return Err("agent_history_cancelled".into());
            }
            let item = match &qualified.address {
                wire::HistoryRowAddress::Live { sequence, fact, .. } => {
                    let item = if positions.peek().and_then(live_sequence) == Some(*sequence) {
                        live.get(sequence).cloned()
                    } else {
                        live.remove(sequence)
                    };
                    SourceItem::Canonical(
                        item.filter(|item| item.recorded.id == *fact)
                            .ok_or("agent_history_source_missing")?,
                    )
                }
                address => tree.item(address).await.map_err(|e| e.to_string())?,
            };
            if let SourceItem::Canonical(item) = &item
                && !projection::visible(&item.recorded.fact)
            {
                continue;
            }
            let prev =
                project_item(tree, &qualified.address, qualified.order, item, cache, stop).await?;
            if !prev.row.visible {
                continue;
            }
            if !step(&prev.row.chunk) || turn_key(&prev.row.chunk) != *turn {
                cache.step_groups[extent_idx].1.bounded = true;
                return Ok(false);
            }
            let extent = &mut cache.step_groups[extent_idx].1;
            if order_cmp(&prev.row.chunk.order, &extent.start_order).is_lt() {
                extent.start = prev.row.chunk.position.clone();
                extent.start_order = prev.row.chunk.order.clone();
            }
            if order_cmp(&extent.start_order, call_order).is_le() {
                return Ok(true);
            }
        }
        if !full {
            cache.step_groups[extent_idx].1.bounded = true;
            return Ok(order_cmp(&cache.step_groups[extent_idx].1.start_order, call_order).is_le());
        }
        bound = last.expect("full page has last row");
    }
}
#[derive(Default)]
struct Pairing {
    call: Option<wire::RowPosition>,
    call_order: Option<wire::HistoryOrder>,
    rank: (bool, u8),
}
impl Pairing {
    fn absorb(&mut self, paired: &mut wire::Tool, selected: &Selected) -> bool {
        let Some(tool) = &selected.row.chunk.tool else {
            return true;
        };
        if let Some(call) = &tool.call {
            if self
                .call
                .as_ref()
                .is_some_and(|position| *position != call.position)
            {
                return false;
            }
            self.call = Some(call.position.clone());
            self.call_order = Some(selected.row.chunk.order.clone());
            paired.call = Some(call.clone());
        }
        let rank = match &selected.item {
            SourceItem::Canonical(item)
                if matches!(
                    item.recorded.fact,
                    Fact::ToolResultAccepted {
                        outcome: AcceptedResult::CellRecovered { .. },
                        ..
                    }
                ) =>
            {
                2
            }
            SourceItem::Canonical(item)
                if matches!(item.recorded.fact, Fact::ToolResultAccepted { .. }) =>
            {
                3
            }
            _ if selected
                .row
                .fields
                .iter()
                .any(|(field, _)| *field == SourceField::Result) =>
            {
                2
            }
            _ => 1,
        };
        if let Some(result) = &tool.result {
            let rank = (
                result.settlement != Some(maka_agent_facts::tool_call::ToolSettlement::Unknown),
                rank,
            );
            // Later uncertainty or cleanup receipts cannot replace a known return.
            if rank >= self.rank {
                paired.result = Some(result.clone());
                self.rank = rank;
            }
        }
        true
    }
}
pub(super) async fn pair(
    tree: &SourceTree,
    row: &mut Selected,
    cache: &mut Cache,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<(), String> {
    let _ = pair_with_call_order(tree, row, cache, stop).await?;
    Ok(())
}
async fn pair_with_call_order(
    tree: &SourceTree,
    row: &mut Selected,
    cache: &mut Cache,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<Option<wire::HistoryOrder>, String> {
    let Some(tool) = &row.row.chunk.tool else {
        return Ok(None);
    };
    // Imported claims have their own recorded association, not native tool locators.
    if !matches!(row.item, SourceItem::Canonical(_)) {
        return Ok(None);
    }
    let address = &row.row.chunk.position;
    let key = (
        address.path().to_vec(),
        snapshot_id(address),
        tool.tool_use_id.clone(),
    );
    if let Some(cached) = cache.tools.get(&key) {
        if let Some((paired, call_order)) = cached {
            row.row.chunk.tool = Some(paired.clone());
            return Ok(call_order.clone());
        }
        return Ok(None);
    }
    let id = tool.tool_use_id.clone();
    let mut paired = tool.clone();
    let mut pairing = Pairing {
        call: tool.call.as_ref().map(|call| call.position.clone()),
        call_order: tool.call.as_ref().map(|_| row.row.chunk.order.clone()),
        rank: (false, 0),
    };
    const TOOL_PAGE_LIMIT: u32 = 32;
    let mut after = None;
    loop {
        let positions = tree
            .tool_positions(&id, after.clone(), TOOL_PAGE_LIMIT)
            .await
            .map_err(|error| error.to_string())?;
        let page_len = positions.len();
        if page_len == 0 {
            break;
        }
        after = positions.last().map(|row| row.address.clone());
        for position in positions {
            if position.address.path() != address.path()
                || snapshot_id(&position.address) != snapshot_id(address)
            {
                continue;
            }
            let selected =
                unpaired(tree, &position.address, Some(position.order), cache, stop).await?;
            if !selected.row.visible {
                continue;
            }
            if !pairing.absorb(&mut paired, &selected) {
                cache.tools.insert(key, None);
                return Ok(None);
            }
        }
        if page_len < TOOL_PAGE_LIMIT as usize {
            break;
        }
    }
    let call_order = pairing.call_order;
    row.row.chunk.tool = Some(paired.clone());
    cache.tools.insert(key, Some((paired, call_order.clone())));
    Ok(call_order)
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

pub(crate) async fn source(
    owner: &Owner,
    scope: &Scope,
    input: ui::HistorySourceRead,
) -> Result<ui::HistorySourcePage, String> {
    let history = open(owner, scope, &input.session_id).await?;
    let cut = cut(&history, Some(input.through)).await?;
    let tree = SourceTree::live(&history, &cut)
        .await
        .map_err(|error| error.to_string())?;
    let address = match input.source {
        ui::HistorySourceReference::Row { position } => position,
        ui::HistorySourceReference::ToolUse { tool_use_id } => {
            let mut after = None;
            let mut found = None;
            let mut cache = Cache::default();
            loop {
                let page = tree
                    .tool_positions(&tool_use_id, after.clone(), 32)
                    .await
                    .map_err(|error| error.to_string())?;
                if page.is_empty() {
                    break;
                }
                for qualified in &page {
                    let row = selected(&tree, &qualified.address, &mut cache, &scope.cancellation)
                        .await?;
                    if row
                        .row
                        .fields
                        .iter()
                        .any(|(field, _)| *field == input.field)
                    {
                        found = Some(qualified.address.clone());
                    }
                }
                after = page.last().map(|row| row.address.clone());
            }
            found.ok_or("agent_history_source_missing")?
        }
    };
    let mut cache = Cache::default();
    let selected = selected(&tree, &address, &mut cache, &scope.cancellation).await?;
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
    let selected = selected(&tree, &address, &mut Cache::default(), stop).await?;
    source_value(&selected, field, path, position, stop).await
}
async fn source_value(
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
    let tree = SourceTree::live(&history, &cut)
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
            let mut window = Window::new(start, end);
            for chunk in body.chunks() {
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
}
