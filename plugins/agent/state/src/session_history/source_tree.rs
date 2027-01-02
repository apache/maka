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
pub use super::executor_cache::ExecutorScanCache;
use super::*;
mod address;
mod data_source;
pub(in crate::session_history) use data_source::CompactionDuration;
pub(in crate::session_history) use queries::ProjectedToolAt;
pub use queries::extract_attachment_ids;
mod queries;
use crate::store::invalid;
use address::coordinate;
pub(in crate::session_history) use address::{location, qualify};
use maka_agent_facts::{
    history::{HistoryOrder, HistoryRowAddress},
    history_snapshot::{ImportedMessage, SnapshotId, SnapshotPosition},
    tool_call::ToolStageResolution,
};
#[cfg(test)]
pub(crate) use queries::{
    BAKA_RUN_SLEPT_INDEXED_SQL, BAKA_RUN_SLEPT_LEGACY_SQL, BAKA_TURN_ASSISTANT_PHASE_SQL,
    COMPLETED_WORK_AGGREGATE_SQL, FINAL_ATTEMPT_AT_SQL, TERMINATED_AT_SQL, live_positions_sql,
    unsealed_room_runs_sql,
};
use queries::{HasRunToolUpdate, Latest, LivePositions, LiveToolPositions, RequestAt};
pub(crate) use queries::{
    ROOM_ONLY_RUN_SQL, ROOM_ONLY_TURN_SQL, ROOM_USER_SQL, TRANSCRIPT_CELL_SQL,
};
use rusqlite::{OptionalExtension, params};
use snapshot::{Snapshot, SnapshotSources, Source};
use std::sync::Arc;

/// Real scoped read capabilities. Addresses and original IDs never construct one.
#[derive(Clone)]
pub enum HistoryDataSource {
    Live {
        history: SessionHistory,
        cut: HistoryCut,
    },
    Snapshot(Snapshot),
}
/// An optional constraint on a canonical Run's contribution to a history window.
#[derive(Clone, Copy)]
pub enum RunRows {
    /// Fetch only rows of the named Run within the anchor's source.
    Only { run: RunId, start: Option<u64> },
    /// Retain public input, output from the final attempt (or a single folded group anchor step), and checkpoint markers.
    Folded {
        run: RunId,
        attempt: Option<ModelAttemptId>,
        anchor_step: Option<(u64, u64)>,
    },
}
/// Sorted, deduplicated turn IDs allowed through a Baka Chat transcript filter.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SortedTurnIds(Arc<[String]>);

impl SortedTurnIds {
    pub fn from_vec(mut turns: Vec<String>) -> Self {
        turns.sort();
        turns.dedup();
        Self(turns.into())
    }

    pub fn as_slice(&self) -> &[String] {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn contains(&self, turn: &str) -> bool {
        self.0.binary_search_by(|t| t.as_str().cmp(turn)).is_ok()
    }
}

/// Transcript-level filter applied to live positions in `view="chat"`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum TranscriptFilter {
    #[default]
    All,
    /// Ordinary Chat skips turns driven solely by Room messages or Room Space wakes.
    Chat,
    /// Baka Chat view: skips Room-only turns unless their turn ID is in `send_user_turns`.
    BakaChat { send_user_turns: SortedTurnIds },
}

impl TranscriptFilter {
    pub fn baka_chat(send_user_turns: Vec<String>) -> Self {
        Self::BakaChat {
            send_user_turns: SortedTurnIds::from_vec(send_user_turns),
        }
    }

    pub fn contains_send_user_turn(&self, turn: &str) -> bool {
        match self {
            Self::BakaChat { send_user_turns } => send_user_turns.contains(turn),
            Self::All | Self::Chat => false,
        }
    }
}
#[derive(Clone)]
pub(crate) enum PositionFilter {
    All,
    Transcript {
        run: Option<RunRows>,
        transcript: TranscriptFilter,
    },
}
impl PositionFilter {
    fn run(&self) -> Option<RunRows> {
        match self {
            Self::All => None,
            Self::Transcript { run, .. } => *run,
        }
    }
    fn transcript(&self) -> &TranscriptFilter {
        match self {
            Self::All => &TranscriptFilter::All,
            Self::Transcript { transcript, .. } => transcript,
        }
    }
}
#[derive(Clone)]
pub struct CompletedWorkGroup {
    pub first_sequence: u64,
    pub first_ordinal: u64,
    pub first_fact: FactId,
    pub first_role: String,
    pub first_internal: bool,
    pub first_at: u64,
    pub first_tool_use_id: Option<String>,
    pub last_sequence: u64,
    pub last_ordinal: u64,
    pub last_fact: FactId,
    pub last_role: String,
    pub last_internal: bool,
    pub last_tool_use_id: Option<String>,
    pub first_thought_order: Option<(u64, u64)>,
    pub first_tool_order: Option<(u64, u64)>,
    pub first_message_order: Option<(u64, u64)>,
}
#[derive(Clone)]
pub struct CompletedWork {
    pub attempt: ModelAttemptId,
    pub thoughts: u64,
    pub messages: u64,
    pub tools: u64,
    pub image_sources: Vec<HistoryRowAddress>,
    pub image_count: u64,
    pub slept: bool,
    pub reported_worker: Option<String>,
    pub reported_attachments: Vec<(String, String)>,
    /// Present when a completed Baka turn has no final assistant body and folds directly into a WorkGroup.
    pub group: Option<CompletedWorkGroup>,
}

#[derive(Clone, Debug)]
pub struct QualifiedRow {
    pub run: Option<RunId>,
    pub address: HistoryRowAddress,
    pub order: HistoryOrder,
}
#[derive(Clone, Debug)]
pub enum SourceItem {
    Canonical(HistoryItem),
    Imported {
        message: ImportedMessage,
        message_ordinal: u64,
        part_ordinal: u64,
    },
}
#[derive(Clone)]
pub(crate) struct Segment {
    pub(crate) source: HistoryDataSource,
    pub(crate) path: Vec<RunId>,
    pub(crate) order: Vec<u64>,
    pub(crate) after_admission: u64,
}
#[derive(Clone)]
pub struct SourceTree {
    segments: Vec<Segment>,
    live_only: bool,
}
impl SourceTree {
    pub(crate) fn sections(&self) -> &[Segment] {
        &self.segments
    }
    pub fn is_live_only(&self) -> bool {
        self.live_only
    }
    pub fn sources(&self) -> impl DoubleEndedIterator<Item = (&[RunId], &HistoryDataSource)> {
        self.segments
            .iter()
            .map(|segment| (segment.path.as_slice(), &segment.source))
    }
    pub async fn has_run_tool_update(
        &self,
        run: RunId,
        after: u64,
        through: u64,
    ) -> Result<bool, StoreError> {
        let Some(HistoryDataSource::Live { history, cut }) = self
            .segments
            .iter()
            .find(|segment| segment.path.is_empty())
            .map(|segment| &segment.source)
        else {
            return Ok(false);
        };
        let bound = through.min(cut.through_sequence);
        if after >= bound {
            return Ok(false);
        }
        history
            .query_explicit_thaw_required(HasRunToolUpdate(
                history.namespace.clone(),
                run,
                after,
                bound,
            ))
            .await
    }
    pub async fn imported_tool_result(
        &self,
        address: &HistoryRowAddress,
        budget: std::sync::Arc<dyn maka_agent_facts::model::prompt_source::source::SourceBudget>,
        stop: &tokio_util::sync::CancellationToken,
    ) -> Result<super::tool_result_source::ImportedToolResult, StoreError> {
        address.validate().map_err(invalid)?;
        let HistoryRowAddress::Imported {
            path,
            snapshot,
            message_ordinal,
            part_ordinal,
        } = address
        else {
            return Err(invalid(
                "imported tool-result locator requires an imported source address",
            ));
        };
        let section = &self.segments[self.section(path, Some(*snapshot))?];
        let HistoryDataSource::Snapshot(source) = &section.source else {
            return Err(invalid(
                "imported tool-result source is not the actual snapshot leaf",
            ));
        };
        super::tool_result_source::ToolResultReader::imported_result(
            source,
            *message_ordinal,
            *part_ordinal,
            budget,
            stop,
        )
        .await
        .map_err(StoreError::Io)
    }
    pub async fn after_run(&self, run: RunId) -> Result<Self, StoreError> {
        let root = self
            .segments
            .last()
            .ok_or_else(|| invalid("source tree has no root"))?;
        let boundary = root.source.run_source(run).await?.admission_sequence;
        let mut segments: Vec<Segment> = self
            .segments
            .iter()
            .filter(|section| {
                section
                    .order
                    .first()
                    .is_none_or(|marker| *marker > boundary)
            })
            .cloned()
            .collect();
        let root = segments
            .last_mut()
            .ok_or_else(|| invalid("source tree lost its actual root"))?;
        root.after_admission = root.after_admission.max(boundary);
        Ok(Self {
            segments,
            live_only: false,
        })
    }
    pub async fn live(
        history: &SessionHistory,
        cut: &HistoryCut,
        stop: Option<&tokio_util::sync::CancellationToken>,
    ) -> Result<Self, StoreError> {
        crate::recall::ensure_session_caught_up_through(
            &history.data,
            &history.namespace.owner,
            &history.namespace.session,
            Some(cut.through_sequence),
            stop,
        )
        .await?;
        history
            .query_explicit_thaw_required(BuildTree(HistoryDataSource::Live {
                history: history.clone(),
                cut: cut.clone(),
            }))
            .await
    }
    pub async fn snapshot(source: &Snapshot) -> Result<Self, StoreError> {
        source.source_tree().await
    }
    pub(crate) fn snapshot_in_snapshot(
        c: &Connection,
        source: &Snapshot,
    ) -> Result<Self, StoreError> {
        Self::build_in_snapshot(c, HistoryDataSource::Snapshot(source.clone()))
    }
    pub(in crate::session_history) fn build_in_snapshot(
        c: &Connection,
        mut source: HistoryDataSource,
    ) -> Result<Self, StoreError> {
        let mut segments = Vec::new();
        let mut path = Vec::new();
        let mut order = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        loop {
            if let Some(id) = source.snapshot_id()
                && !seen.insert(id)
            {
                return Err(invalid("historical source snapshot cycle"));
            }
            let marker = source.latest_source_in_snapshot(c)?;
            segments.push(Segment {
                source: source.clone(),
                path: path.clone(),
                order: order.clone(),
                after_admission: marker
                    .as_ref()
                    .map_or(0, |marker| marker.admission_sequence),
            });
            let Some(marker) = marker else { break };
            source = source.nested_in_snapshot(c, &marker)?;
            path.push(marker.run);
            order.push(marker.admission_sequence);
        }
        let live_only = segments.len() == 1
            && matches!(segments[0].source, HistoryDataSource::Live { .. })
            && segments[0].after_admission == 0;
        segments.reverse();
        Ok(Self {
            segments,
            live_only,
        })
    }
    fn section(&self, path: &[RunId], snapshot: Option<SnapshotId>) -> Result<usize, StoreError> {
        self.segments
            .iter()
            .position(|section| section.path == path && section.source.snapshot_id() == snapshot)
            .ok_or_else(|| invalid("history address is outside this actual visible source tree"))
    }
    pub async fn source_for_path(
        &self,
        path: &[RunId],
        snapshot: Option<SnapshotId>,
    ) -> Result<HistoryDataSource, StoreError> {
        Ok(self.segments[self.section(path, snapshot)?].source.clone())
    }
    pub(in crate::session_history) async fn validate_address(
        &self,
        address: &HistoryRowAddress,
    ) -> Result<(usize, QualifiedRow), StoreError> {
        address.validate().map_err(invalid)?;
        let (path, snapshot, coordinate) = location(address);
        let index = self.section(path, snapshot)?;
        let section = &self.segments[index];
        let row = section
            .source
            .positions(
                Some(coordinate),
                false,
                true,
                section.after_admission,
                1,
                PositionFilter::All,
            )
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| invalid("history row address is not an original source position"))?;
        let qualified = qualify(section, &row)?;
        if qualified.address != *address {
            return Err(invalid(
                "history address does not match the original source fact or part",
            ));
        }
        Ok((index, qualified))
    }
    pub async fn item_with_order(
        &self,
        address: &HistoryRowAddress,
    ) -> Result<(SourceItem, HistoryOrder), StoreError> {
        let (index, qualified) = self.validate_address(address).await?;
        let section = &self.segments[index];
        let item = match address {
            HistoryRowAddress::Live { sequence, fact, .. } => {
                let HistoryDataSource::Live { history, cut } = &section.source else {
                    return Err(invalid("history source kind mismatch"));
                };
                let item = history
                    .item(cut, *sequence)
                    .await?
                    .ok_or_else(|| invalid("original canonical source fact missing"))?;
                if item.recorded.id != *fact {
                    return Err(invalid(
                        "position metadata disagrees with the original canonical fact",
                    ));
                }
                SourceItem::Canonical(item)
            }
            HistoryRowAddress::Snapshot { sequence, fact, .. } => {
                let HistoryDataSource::Snapshot(source) = &section.source else {
                    return Err(invalid("history source kind mismatch"));
                };
                let item = source
                    .item(*sequence)
                    .await?
                    .ok_or_else(|| invalid("original snapshot fact missing"))?;
                if item.recorded.id != *fact {
                    return Err(invalid(
                        "position metadata disagrees with the original snapshot fact",
                    ));
                }
                SourceItem::Canonical(item)
            }
            HistoryRowAddress::Imported {
                message_ordinal,
                part_ordinal,
                ..
            } => {
                let HistoryDataSource::Snapshot(source) = &section.source else {
                    return Err(invalid("imported source kind mismatch"));
                };
                let message = source.imported_message(*message_ordinal).await?;
                if *part_ordinal >= message.parts.len() as u64 {
                    return Err(invalid(
                        "imported position is outside its actual original message parts",
                    ));
                }
                SourceItem::Imported {
                    message,
                    message_ordinal: *message_ordinal,
                    part_ordinal: *part_ordinal,
                }
            }
        };
        Ok((item, qualified.order))
    }
    pub async fn item(&self, address: &HistoryRowAddress) -> Result<SourceItem, StoreError> {
        Ok(self.item_with_order(address).await?.0)
    }
    pub async fn tool_positions(
        &self,
        tool_use_id: &str,
        after: Option<HistoryRowAddress>,
        limit: u32,
    ) -> Result<Vec<QualifiedRow>, StoreError> {
        if limit == 0 {
            return Ok(vec![]);
        }
        let (start, mut bound) = if let Some(address) = &after {
            let (_, _, position) = location(address);
            let (index, _) = self.validate_address(address).await?;
            (index, Some(position))
        } else {
            (0, None)
        };
        let mut rows = Vec::new();
        for section in &self.segments[start..] {
            let local = section
                .source
                .tool_positions(
                    tool_use_id,
                    bound,
                    false,
                    section.after_admission,
                    limit - rows.len() as u32,
                )
                .await?;
            for row in local {
                rows.push(qualify(section, &row)?);
            }
            if rows.len() == limit as usize {
                break;
            }
            bound = None;
        }
        Ok(rows)
    }
    pub async fn resolve_tools_in_segment(
        &self,
        path: &[RunId],
        snapshot: Option<SnapshotId>,
        ids: Vec<String>,
        cache: &mut ExecutorScanCache,
        stop: &tokio_util::sync::CancellationToken,
    ) -> Result<
        std::collections::BTreeMap<String, ToolStageResolution<(HistoryRowAddress, HistoryOrder)>>,
        StoreError,
    > {
        let section = &self.segments[self.section(path, snapshot)?];
        tool_stages::check_cancelled(stop)?;
        let scope = section.source.scan_scope();
        let output = section
            .source
            .resolve_tools(tool_stages::Request {
                ids,
                admission: section.after_admission,
                stop: stop.clone(),
                runs: cache.scope_runs(&scope),
            })
            .await?;
        for (run, pair) in output.loaded {
            cache.insert(scope.clone(), run, pair);
        }
        output
            .resolutions
            .into_iter()
            .map(|(id, resolution)| {
                let ordered = |row: SnapshotPosition| -> Result<_, StoreError> {
                    let row = qualify(section, &row)?;
                    Ok((row.address, row.order))
                };
                let resolution = match resolution {
                    ToolStageResolution::Collision => ToolStageResolution::Collision,
                    ToolStageResolution::Resolved { call, winner } => {
                        ToolStageResolution::Resolved {
                            call: call.map(ordered).transpose()?,
                            winner: winner.map(ordered).transpose()?,
                        }
                    }
                };
                Ok((id, resolution))
            })
            .collect()
    }

    pub async fn tool_positions_before_in_segment(
        &self,
        path: &[RunId],
        snapshot: Option<SnapshotId>,
        id: &str,
        before: Option<(u64, u64)>,
        limit: u32,
    ) -> Result<Vec<QualifiedRow>, StoreError> {
        let section = &self.segments[self.section(path, snapshot)?];
        section
            .source
            .tool_positions(id, before, true, section.after_admission, limit)
            .await?
            .iter()
            .map(|row| qualify(section, row))
            .collect()
    }
    pub async fn canonical_items_in_segment(
        &self,
        path: &[RunId],
        snapshot: Option<SnapshotId>,
        sequences: Vec<u64>,
    ) -> Result<std::collections::BTreeMap<u64, HistoryItem>, StoreError> {
        if sequences.is_empty() {
            return Ok(std::collections::BTreeMap::new());
        }
        let section = &self.segments[self.section(path, snapshot)?];
        section.source.canonical_items(sequences).await
    }
    pub async fn event_position(
        &self,
        sequence: u64,
        include_internal: bool,
    ) -> Result<Option<QualifiedRow>, StoreError> {
        let section = self
            .segments
            .last()
            .ok_or_else(|| invalid("source tree has no actual root"))?;
        let rows = match &section.source {
            HistoryDataSource::Live { history, cut } => {
                if !history
                    .query_explicit_thaw_required(queries::EventExists(
                        history.namespace.clone(),
                        cut.clone(),
                        sequence,
                    ))
                    .await?
                {
                    return Ok(None);
                }
                section
                    .source
                    .positions(
                        Some((sequence, 0)),
                        false,
                        include_internal,
                        section.after_admission,
                        1,
                        PositionFilter::All,
                    )
                    .await?
            }
            HistoryDataSource::Snapshot(source) => {
                if matches!(
                    source.manifest().await?.origin,
                    maka_agent_facts::history_snapshot::Origin::Imported { .. }
                ) {
                    return Err(invalid(
                        "imported history has no canonical event sequence coordinate",
                    ));
                }
                if !source.event_exists(sequence).await? {
                    return Ok(None);
                }
                source
                    .seek_positions(
                        Some((sequence, 0)),
                        false,
                        include_internal,
                        section.after_admission,
                        1,
                    )
                    .await?
            }
        };
        rows.first().map(|row| qualify(section, row)).transpose()
    }
    pub async fn position_after_event(
        &self,
        sequence: u64,
        include_internal: bool,
    ) -> Result<Option<QualifiedRow>, StoreError> {
        let section = self
            .segments
            .last()
            .filter(|section| matches!(section.source, HistoryDataSource::Live { .. }))
            .ok_or_else(|| invalid("event range requires a live history source"))?;
        let rows = section
            .source
            .positions(
                Some((sequence + 1, 0)),
                false,
                include_internal,
                section.after_admission,
                1,
                PositionFilter::Transcript {
                    run: None,
                    transcript: TranscriptFilter::All,
                },
            )
            .await?;
        rows.first().map(|row| qualify(section, row)).transpose()
    }
    /// Inclusive anchor; rows follow traversal direction, including DESC for a
    /// reverse window. The caller can exclude its anchor without inventing IDs.
    pub async fn positions(
        &self,
        anchor: Option<HistoryRowAddress>,
        reverse: bool,
        include_internal: bool,
        limit: u32,
    ) -> Result<Vec<QualifiedRow>, StoreError> {
        self.positions_filtered(
            anchor,
            reverse,
            include_internal,
            limit,
            PositionFilter::All,
        )
        .await
    }

    pub async fn transcript_positions(
        &self,
        anchor: Option<HistoryRowAddress>,
        reverse: bool,
        include_internal: bool,
        limit: u32,
        filter: Option<RunRows>,
        transcript: TranscriptFilter,
    ) -> Result<Vec<QualifiedRow>, StoreError> {
        Box::pin(self.positions_filtered(
            anchor,
            reverse,
            include_internal,
            limit,
            PositionFilter::Transcript {
                run: filter,
                transcript,
            },
        ))
        .await
    }
    async fn positions_filtered(
        &self,
        anchor: Option<HistoryRowAddress>,
        reverse: bool,
        include_internal: bool,
        limit: u32,
        filter: PositionFilter,
    ) -> Result<Vec<QualifiedRow>, StoreError> {
        if limit == 0 {
            return Ok(vec![]);
        }
        let (mut section, mut bound) = if let Some(address) = &anchor {
            let (_, _, coordinate) = location(address);
            let (index, _) = self.validate_address(address).await?;
            (
                index,
                match filter.run() {
                    Some(RunRows::Only {
                        start: Some(sequence),
                        ..
                    }) => Some((sequence, 0)),
                    _ => Some(coordinate),
                },
            )
        } else if reverse {
            (self.segments.len() - 1, None)
        } else {
            (0, None)
        };
        let anchored_section = section;
        let mut output = Vec::new();
        loop {
            let current = &self.segments[section];
            let mut exclude_anchor = false;
            loop {
                // Existing Recall/Snapshot query batch size, not a total input
                // cap. Continue from actual keys, never synthetic row addresses.
                let batch = (limit - output.len() as u32 + u32::from(exclude_anchor)).min(256);
                let mut rows = current
                    .source
                    .positions(
                        bound,
                        reverse,
                        include_internal,
                        current.after_admission,
                        batch,
                        match &filter {
                            PositionFilter::Transcript { transcript, .. }
                                if section != anchored_section =>
                            {
                                PositionFilter::Transcript {
                                    run: None,
                                    transcript: transcript.clone(),
                                }
                            }
                            _ => filter.clone(),
                        },
                    )
                    .await?;
                let full = rows.len() == batch as usize;
                if exclude_anchor
                    && rows
                        .first()
                        .is_some_and(|row| Some(coordinate(row)) == bound)
                {
                    rows.remove(0);
                }
                let last = rows.last().map(coordinate);
                for row in rows {
                    output.push(qualify(current, &row)?);
                }
                if output.len() == limit as usize {
                    return Ok(output);
                }
                if !full {
                    break;
                }
                let Some(last) = last else { break };
                bound = Some(last);
                exclude_anchor = true;
            }
            if matches!(filter.run(), Some(RunRows::Only { .. })) {
                break;
            }
            bound = None;
            if reverse {
                if section == 0 {
                    break;
                }
                section -= 1
            } else {
                section += 1;
                if section == self.segments.len() {
                    break;
                }
            }
        }
        Ok(output)
    }
}

pub(in crate::session_history) struct BuildTree(pub(in crate::session_history) HistoryDataSource);
impl Query for BuildTree {
    type Output = SourceTree;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        SourceTree::build_in_snapshot(c, self.0)
    }
}
