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

//! Session history is a scoped read of canonical Agent facts, not a second
//! event sink. A captured prefix is immutable even when old work settles late.
use maka_agent_facts::{
    durable::*,
    tool_call::{ToolStageReducer, ToolStageResolution},
};
use maka_event_log::{
    StoreError,
    connection::Query,
    root_store::DataWriter,
    writeback::{Notification, Prepared, Statement},
};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

mod continuation;
mod executor_cache;
mod fork;
pub mod inspection;
mod metrics;
pub mod navigation;
pub mod snapshot;
pub mod source_tree;
mod sql;
pub mod tool_result_source;
mod tool_stages;
pub use continuation::ContinuationSource;
pub(crate) use continuation::admit_continuation;
#[cfg(test)]
pub(crate) use fork::{FORK_ADMITTED_RUNS_SQL, FORK_RUN_END_SQL, FORK_VALIDATE_BASELINE_SQL};
pub use sql::{AgentSyncPlanResult, decode_prefix_digest};
#[cfg(test)]
pub(crate) use sql::{
    HISTORY_HEAD_SQL, HISTORY_ITEMS_SQL, HISTORY_LATEST_RUN_SQL, RUN_STOPPED_AT_SQL,
    RUNS_REPLAY_COVERED_REV_SQL,
};
pub(crate) use sql::{
    HistoryBatchCursor, chain as chain_prefix_digest, encode_prefix_digest, index_new_fact,
    index_queue, index_retained_known, read_prefix_digest, seed as seed_prefix_digest,
};
pub(crate) use sql::{
    capture_at, captured_tool_call, check_bytes, source_content_at, sources_at, validate_cut,
    validate_cut_resolved,
};
pub(crate) use sql::{history_missing_tail, repair_history, session_has_facts};

pub use maka_agent_facts::history_snapshot::HistoryCut;
pub use metrics::{
    CurrentModelContext, ModelCalibrationSample, ModelRequestRetry, SessionModelMetrics,
};

pub const CONTENT_READ_BATCH_SIZE: usize = 64;

pub fn admission_input_count(input: &maka_agent_facts::input::RunInput) -> u64 {
    use maka_agent_facts::input::RunInput;
    match input {
        RunInput::Message {
            source_messages, ..
        } => source_messages.len().max(1) as u64,
        RunInput::Code { .. } => 1,
        RunInput::Continuation { .. }
        | RunInput::CheckpointHandoff { .. }
        | RunInput::ContextCompact { .. }
        | RunInput::Realtime { .. }
        | RunInput::HistorySource { .. } => 0,
    }
}

fn reported_model(fact: Fact, attempt: ModelAttemptId) -> Result<Option<String>, StoreError> {
    let Fact::ModelClosed {
        attempt: actual,
        outcome,
        protocol,
        ..
    } = fact
    else {
        return Err(crate::store::invalid(
            "Model closure index names another fact",
        ));
    };
    if actual != attempt {
        return Err(crate::store::invalid(
            "Model closure index names another attempt",
        ));
    }
    if outcome != maka_agent_facts::accounting::Outcome::Success {
        return Ok(None);
    }
    let protocol: maka_agent_facts::context::ModelClosureProtocol =
        serde::Deserialize::deserialize(&protocol)?;
    Ok(protocol.model)
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HistoryScope {
    pub step: Option<StepId>,
    pub attempt: Option<ModelAttemptId>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HistoryItem {
    pub sequence: u64,
    pub admission_sequence: u64,
    pub scope: HistoryScope,
    /// Complete model items, result/projection refs, control and late evidence
    /// retain their original typed Run/attempt identity without reinterpretation.
    pub recorded: RecordedFact,
}

#[derive(Debug, PartialEq)]
pub struct ToolResultMetadata {
    pub is_error: bool,
    pub image: bool,
    pub images: u32,
    pub external_settlement: Option<maka_agent_facts::tool_call::ToolSettlement>,
}
/// Read-time projection of executor output at a captured history cut.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExecutorTranscript {
    messages: std::collections::BTreeMap<(String, bool), ExecutorText>,
    tools: std::collections::BTreeMap<String, ToolStageReducer<(u64, FactId)>>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecutorText {
    pub sequence: u64,
    pub fact: FactId,
    pub body: maka_agent_facts::model::body::TextBody,
}

impl ExecutorTranscript {
    pub fn text(&self, id: &str, thinking: bool) -> Option<&ExecutorText> {
        self.messages.get(&(id.to_owned(), thinking))
    }

    pub fn thinking_at(
        &self,
        sequence: u64,
        fact: FactId,
    ) -> Option<&maka_agent_facts::model::body::TextBody> {
        self.messages.iter().find_map(|((_, thinking), entry)| {
            (*thinking && entry.sequence == sequence && entry.fact == fact).then_some(&entry.body)
        })
    }

    fn tool_stages(&self, id: &str) -> Option<ToolStageResolution<(u64, FactId)>> {
        self.tools.get(id).cloned().map(ToolStageReducer::finish)
    }

    fn observe(&mut self, sequence: u64, record: &RecordedFact) {
        use maka_agent_facts::executor::Output;
        let Fact::ExternalTaskObserved { output, .. } = &record.fact else {
            return;
        };
        use maka_agent_facts::tool_call::{fact_tool_use_id, tool_history_stage};
        if let Some(stage) = tool_history_stage(&record.fact, None)
            && let Some((id, _)) = fact_tool_use_id(record.run, &record.fact)
        {
            self.tools
                .entry(id)
                .or_default()
                .observe((sequence, record.id), Some(stage));
        }
        let (id, text, thinking) = match output {
            Output::OutputDelta { message_id, text } => (message_id, text, false),
            Output::ThinkingDelta { message_id, text } => (message_id, text, true),
            _ => return,
        };
        let message = self
            .messages
            .entry((id.clone(), thinking))
            .or_insert_with(|| ExecutorText {
                sequence,
                fact: record.id,
                body: Default::default(),
            });
        let piece_start = message.body.len_bytes();
        message.body = message
            .body
            .inserted(piece_start, text)
            .expect("append at text end");
    }

    pub(super) fn estimated_bytes(&self) -> usize {
        self.messages
            .iter()
            .map(|((id, _), entry)| {
                id.len()
                    .saturating_add(entry.body.len_bytes())
                    .saturating_add(96)
            })
            .chain(
                self.tools
                    .keys()
                    .map(|id| id.capacity().saturating_add(128)),
            )
            .fold(0, usize::saturating_add)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolResultSource {
    pub item: HistoryItem,
    pub tool_name: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HistoryPage {
    pub items: Vec<HistoryItem>,
    pub next: Option<u64>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunSource {
    pub run: RunId,
    pub admission_sequence: u64,
    pub spec: RunSpec,
    pub spec_ref: ContentRef,
    pub admission: RecordedFact,
}
impl RunSource {
    pub fn execution(&self) -> ExecutionIdentity {
        ExecutionIdentity {
            session_id: self.spec.session_id.clone(),
            turn_id: self.spec.turn_id.clone(),
            run_id: self.run,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QueueSource {
    pub position: u64,
    pub queue_revision: u64,
    pub request: crate::queue::PreparedRequest,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QueueSourcePage {
    pub sources: Vec<QueueSource>,
    pub next: Option<u64>,
}

/// The live native owner supplies this same-Root ingress and namespace. A
/// deserialized HistoryCut alone cannot create this handle or access a Root.
#[derive(Clone)]
pub struct SessionHistory {
    data: DataWriter,
    namespace: HistoryNamespace,
}
#[derive(Clone)]
struct HistoryNamespace {
    owner: RunOwner,
    session: String,
}

pub(crate) fn rebuild_history_owner(
    c: &Connection,
    owner_json: &str,
    session: &str,
) -> Result<(), StoreError> {
    let owner: RunOwner = serde_json::from_str(owner_json)?;
    let history = HistoryNamespace {
        owner,
        session: session.to_owned(),
    };
    sql::rebuild(c, &history)?;
    Ok(())
}

pub struct LiveObservation {
    pub cut: HistoryCut,
    pub latest: Option<LiveRunObservation>,
    pub remembered_backend: Option<RememberedBackendSource>,
}
pub struct RememberedBackendSource {
    pub run: RunId,
    pub backend: BackendSpec,
    pub descriptor: Option<Vec<u8>>,
}
pub struct LiveRunObservation {
    pub source: RunSource,
    pub view: std::sync::Arc<crate::fold::RunView>,
    pub pending_interactions: u64,
    pub compacting: Option<(String, UnixMillis)>,
    pub tool_seeds: Vec<(String, u64)>,
}

#[derive(Clone, Debug)]
pub enum ProjectBase {
    None,
    Compacted {
        sequence: u64,
        id: FactId,
        run: RunId,
        baseline: ContentRef,
    },
    Request {
        sequence: u64,
        run: RunId,
        request: Box<RequestSpec>,
    },
    Snapshot {
        sequence: u64,
        run: RunId,
    },
    UnsupportedNonLocal {
        sequence: u64,
        run: RunId,
    },
}

#[derive(Clone, Debug)]
pub struct ProjectBasePlan {
    pub base: ProjectBase,
    pub order: std::collections::BTreeMap<u64, (RunId, u64)>,
}

#[derive(Clone, Debug)]
pub struct RunReplayStep {
    pub protocol: String,
    pub protocol_version: u32,
    pub purpose: maka_agent_facts::context::ModelPurpose,
    pub model_id: String,
    pub steering: Vec<ContentRef>,
    pub frozen_bytes: Option<Vec<u8>>,
    pub provenance_bytes: Option<Vec<u8>>,
}

#[derive(Clone, Debug)]
pub struct RunReplayBatch {
    pub entries: Vec<RunReplayEntry>,
    pub consumed: usize,
}

#[derive(Clone, Debug)]
pub struct RunReplayEntry {
    pub run: RunId,
    pub after_revision: u64,
    pub view: crate::fold::RunView,
    pub facts: Vec<RecordedFact>,
    pub input_bytes: Option<Vec<u8>>,
    pub tool_calls: std::collections::BTreeMap<ToolKey, maka_agent_facts::model::ModelToolCall>,
    pub steps: std::collections::BTreeMap<StepId, RunReplayStep>,
    pub inline_contents: std::collections::BTreeMap<ContentRef, std::sync::Arc<[u8]>>,
}

pub struct StepPrepareSnapshot {
    pub steering: crate::queue::Queue,
    pub notifications: Vec<crate::cells::PendingNotification>,
    pub current: HistoryCut,
    pub cut: HistoryCut,
    pub has_risk_adjudication: bool,
    /// `None` indicates snapshot indexes need rebuild; caller falls back to `calibration_sample`.
    pub calibration: Option<Option<ModelCalibrationSample>>,
    pub prev_cut_matches: bool,
    pub delta_after: u64,
    pub delta_facts: Vec<RecordedFact>,
}

struct PrepareStepSnapshot {
    history: SessionHistory,
    run: RunId,
    view_revision: u64,
    prev_prefix: Option<(HistoryCut, u64)>,
}

impl Query for PrepareStepSnapshot {
    type Output = StepPrepareSnapshot;

    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let steering =
            crate::queue::read_queue(c, &self.history.namespace.session, Some(self.run))?;
        let notifications = crate::cells::read_notifications(c, self.run, None, 128)?;
        let current = sql::capture(c, &self.history.namespace, None)?;
        let cut = sql::capture(c, &self.history.namespace, Some(self.run))?;
        let has_risk_adjudication =
            sql::has_risk_adjudication(c, &self.history.namespace, &current, self.run)?;
        let calibration = match snapshot::navigation::IndexedRead::from_result(
            metrics::read_calibration(c, &self.history, &current),
        )? {
            snapshot::navigation::IndexedRead::Ready(sample) => Some(sample),
            snapshot::navigation::IndexedRead::NeedsRebuild(_) => None,
        };
        let (prev_cut_matches, delta_after) = if let Some((prev_cut, prev_rev)) = self.prev_prefix {
            if prev_cut.through_sequence <= current.through_sequence
                && prev_rev <= self.view_revision
                && sql::capture_at(
                    c,
                    &self.history.namespace.owner,
                    &self.history.namespace.session,
                    Some(prev_cut.through_sequence),
                )? == prev_cut
            {
                (true, prev_rev)
            } else {
                (false, 0)
            }
        } else {
            (false, 0)
        };
        let delta_facts = if self.view_revision > delta_after {
            crate::sql::history(c, self.run, delta_after, 256)?
                .into_iter()
                .take_while(|fact| fact.revision <= self.view_revision)
                .collect()
        } else {
            Vec::new()
        };
        Ok(StepPrepareSnapshot {
            steering,
            notifications,
            current,
            cut,
            has_risk_adjudication,
            calibration,
            prev_cut_matches,
            delta_after,
            delta_facts,
        })
    }
}

impl SessionHistory {
    pub async fn prepare_step_snapshot(
        &self,
        run: RunId,
        view_revision: u64,
        prev_prefix: Option<(HistoryCut, u64)>,
    ) -> Result<StepPrepareSnapshot, StoreError> {
        self.query_explicit_thaw_required(PrepareStepSnapshot {
            history: self.clone(),
            run,
            view_revision,
            prev_prefix,
        })
        .await
    }
    pub fn new(data: DataWriter, owner: RunOwner, session: String) -> Self {
        Self {
            data,
            namespace: HistoryNamespace { owner, session },
        }
    }

    pub(in crate::session_history) async fn query_explicit_thaw_required<Q>(
        &self,
        query: Q,
    ) -> Result<Q::Output, StoreError>
    where
        Q: Query + Send + 'static,
        Q::Output: Send + 'static,
    {
        crate::cold_archive::query_session_or_thaw(
            &self.data,
            &self.namespace.owner,
            &self.namespace.session,
            false,
            query,
        )
        .await
    }

    pub async fn resolve_tool_result(
        &self,
        cut: &HistoryCut,
        locator: &str,
    ) -> Result<Option<ToolResultSource>, StoreError> {
        self.data
            .query(ResolveToolResult(
                self.clone(),
                cut.clone(),
                locator.to_owned(),
            ))
            .await
    }
    /// Read a sparse window of original facts within the captured session.
    pub async fn items(
        &self,
        cut: &HistoryCut,
        sequences: Vec<u64>,
    ) -> Result<std::collections::BTreeMap<u64, HistoryItem>, StoreError> {
        self.data
            .query(WindowItems(self.namespace.clone(), cut.clone(), sequences))
            .await
    }
    pub async fn tool_result_metadata(
        &self,
        cut: &HistoryCut,
        sequence: u64,
    ) -> Result<Option<ToolResultMetadata>, StoreError> {
        self.data
            .query(ReadToolResultMetadata(
                self.namespace.clone(),
                cut.clone(),
                sequence,
            ))
            .await
    }
    pub async fn capture(&self) -> Result<HistoryCut, StoreError> {
        self.data.query(Capture(self.clone(), None)).await
    }
    /// Current pending requests and the latest original Run share one read snapshot.
    pub async fn live_observation(&self) -> Result<LiveObservation, StoreError> {
        self.data.query(ReadLiveObservation(self.clone())).await
    }
    /// Ordinary next-message context ends before this Run's original admission,
    /// never at today's latest sequence and never at a UUID/clock approximation.
    pub async fn chunk(
        &self,
        cut: &HistoryCut,
        run: RunId,
        reference: &ContentRef,
        offset: u64,
        limit: u32,
    ) -> Result<Vec<u8>, StoreError> {
        self.data
            .query(Chunk(
                self.clone(),
                cut.clone(),
                run,
                reference.clone(),
                offset,
                limit,
            ))
            .await
    }
    pub async fn capture_at(&self, through: u64) -> Result<HistoryCut, StoreError> {
        self.data.query(CaptureAt(self.clone(), through)).await
    }
    pub async fn fact_sequence(
        &self,
        cut: &HistoryCut,
        run: RunId,
        fact: FactId,
    ) -> Result<Option<u64>, StoreError> {
        self.data
            .query(FactSequence(self.clone(), cut.clone(), run, fact))
            .await
    }
    pub async fn item(
        &self,
        cut: &HistoryCut,
        sequence: u64,
    ) -> Result<Option<HistoryItem>, StoreError> {
        self.data
            .query(Item(self.clone(), cut.clone(), sequence))
            .await
    }
    pub async fn first_message(&self, cut: &HistoryCut) -> Result<Option<RunSource>, StoreError> {
        self.data
            .query(FirstMessage(self.clone(), cut.clone()))
            .await
    }
    pub async fn latest(&self, cut: &HistoryCut) -> Result<Option<RunSource>, StoreError> {
        self.data.query(Latest(self.clone(), cut.clone())).await
    }
    pub async fn view_at(
        &self,
        cut: &HistoryCut,
        run: RunId,
    ) -> Result<crate::fold::RunView, StoreError> {
        self.query_explicit_thaw_required(ViewAt(self.clone(), cut.clone(), run))
            .await
    }
    /// Recover committed preview state for one attempt at the watch's cut.
    pub async fn preview_evidence(
        &self,
        cut: &HistoryCut,
        binding: &maka_agent_facts::model::assembly::AttemptBinding,
    ) -> Result<Vec<HistoryItem>, StoreError> {
        self.query_explicit_thaw_required(PreviewEvidence {
            namespace: self.namespace.clone(),
            cut: cut.clone(),
            run: binding.execution.run_id,
            step: binding.step_id,
            attempt: binding.attempt_id,
        })
        .await
    }
    pub async fn projected_tool_at(
        &self,
        cut: &HistoryCut,
        run: RunId,
        tool: ToolKey,
    ) -> Result<Option<crate::fold::Tool>, StoreError> {
        self.query_explicit_thaw_required(source_tree::ProjectedToolAt(
            self.namespace.clone(),
            cut.clone(),
            run,
            tool,
        ))
        .await
    }
    pub async fn tool_call(
        &self,
        cut: &HistoryCut,
        run: RunId,
        key: &ToolKey,
    ) -> Result<maka_agent_facts::model::ModelToolCall, StoreError> {
        self.query_explicit_thaw_required(ToolCall(self.clone(), cut.clone(), run, key.clone()))
            .await
    }
    pub async fn tool_position(
        &self,
        cut: &HistoryCut,
        id: &str,
    ) -> Result<Option<maka_agent_facts::history::RowPosition>, StoreError> {
        self.query_explicit_thaw_required(ToolPosition(self.clone(), cut.clone(), id.into()))
            .await
    }
    pub async fn tool_page(
        &self,
        cut: &HistoryCut,
        id: &str,
        after: u64,
        limit: u32,
    ) -> Result<HistoryPage, StoreError> {
        self.query_explicit_thaw_required(ToolPage(
            self.clone(),
            cut.clone(),
            id.into(),
            after,
            limit,
        ))
        .await
    }
    pub async fn capture_before(&self, run: RunId) -> Result<HistoryCut, StoreError> {
        self.data.query(Capture(self.clone(), Some(run))).await
    }
    pub async fn page(
        &self,
        cut: &HistoryCut,
        after_sequence: u64,
        limit: u32,
    ) -> Result<HistoryPage, StoreError> {
        self.data
            .query(Page(self.clone(), cut.clone(), after_sequence, limit))
            .await
    }
    pub async fn run_source(&self, run: RunId) -> Result<RunSource, StoreError> {
        self.data.query(Source(self.clone(), run)).await
    }
    pub async fn request(
        &self,
        cut: &HistoryCut,
        run: RunId,
        step: StepId,
    ) -> Result<RequestSpec, StoreError> {
        self.request_preparation(cut, run, step)
            .await
            .map(|(request, _)| request)
    }
    pub async fn request_preparation(
        &self,
        cut: &HistoryCut,
        run: RunId,
        step: StepId,
    ) -> Result<(RequestSpec, UnixMillis), StoreError> {
        self.query_explicit_thaw_required(Request(self.clone(), cut.clone(), run, step))
            .await
    }
    pub async fn run_stopped_at(&self, cut: &HistoryCut, run: RunId) -> Result<bool, StoreError> {
        self.query_explicit_thaw_required(RunStopped(self.clone(), cut.clone(), run))
            .await
    }
    pub async fn content(&self, run: RunId, reference: &ContentRef) -> Result<Vec<u8>, StoreError> {
        self.data
            .query(Content(self.clone(), run, reference.clone()))
            .await
    }
    /// Runs on the original Root's blocking read lane. The reader cannot escape
    /// the snapshot. Only immutable-source materialization into already owned
    /// temporary prepared backing is allowed: no network, arbitrary user-file
    /// writes, runtime effects, async work or re-entry into the writer.
    pub async fn with_content<T: Send + 'static>(
        &self,
        cut: &HistoryCut,
        run: RunId,
        reference: &ContentRef,
        consume: impl FnOnce(&mut dyn std::io::Read) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        self.query_explicit_thaw_required(StreamContent(
            self.clone(),
            cut.clone(),
            run,
            reference.clone(),
            consume,
        ))
        .await
    }
    /// Verify cut validity and Run-scoped content ownership/length metadata for a
    /// frozen prompt (whole reference or chunk list) in one read snapshot without
    /// streaming/decompressing the immutable blobs when the caller already holds
    /// the verified in-memory snapshot.
    pub async fn verify_prompt_refs(
        &self,
        cut: &HistoryCut,
        run: RunId,
        reference: &ContentRef,
        chunks: &[ContentRef],
    ) -> Result<(), StoreError> {
        reference.validate().map_err(crate::store::invalid)?;
        if !chunks.is_empty() {
            let mut total = 0u64;
            for chunk in chunks {
                chunk.validate().map_err(crate::store::invalid)?;
                total = total
                    .checked_add(chunk.bytes)
                    .ok_or_else(|| crate::store::invalid("frozen prompt chunk length overflow"))?;
            }
            if total != reference.bytes {
                return Err(crate::store::invalid(
                    "frozen prompt chunk lengths do not match canonical prompt length",
                ));
            }
        }
        self.query_explicit_thaw_required(VerifyPromptRefs {
            history: self.namespace.clone(),
            cut: cut.clone(),
            run,
            reference: reference.clone(),
            chunks: chunks.to_vec(),
        })
        .await
    }
    /// Stream a bounded batch in reference order under one read snapshot and cut check.
    /// The `with_content` callback restrictions apply. Read each blob to EOF for
    /// hash verification. A consumer error stops the batch and is returned
    /// separately from store errors.
    pub async fn with_content_batch<T: Send + 'static>(
        &self,
        cut: &HistoryCut,
        run: RunId,
        references: &[ContentRef],
        state: T,
        consume: impl FnMut(&mut T, &ContentRef, &mut dyn std::io::Read) -> std::io::Result<()>
        + Send
        + 'static,
    ) -> Result<std::io::Result<T>, StoreError> {
        if !(1..=CONTENT_READ_BATCH_SIZE).contains(&references.len()) {
            return Err(crate::store::invalid("invalid history content batch size"));
        }
        self.query_explicit_thaw_required(StreamContentBatch {
            history: self.namespace.clone(),
            cut: cut.clone(),
            run,
            references: references.to_vec(),
            state,
            consume,
        })
        .await
    }
    /// Newest-first keyset selection, returned in ascending canonical order.
    /// `next` is an exclusive before-sequence for the next older page.
    pub async fn previous_page(
        &self,
        cut: &HistoryCut,
        before_sequence: Option<u64>,
        limit: u32,
    ) -> Result<HistoryPage, StoreError> {
        self.data
            .query(Previous(self.clone(), cut.clone(), before_sequence, limit))
            .await
    }
    pub async fn verify_single_run_tail(
        &self,
        cut: &HistoryCut,
        after_cut_sequence: u64,
        run: RunId,
        boundary: &HistoryCut,
    ) -> Result<bool, StoreError> {
        self.query_explicit_thaw_required(VerifySingleRunTail(
            self.namespace.clone(),
            cut.clone(),
            after_cut_sequence,
            run,
            boundary.clone(),
        ))
        .await
    }
    pub async fn latest_compaction_id(&self) -> Result<Option<FactId>, StoreError> {
        self.data
            .query(ReadLatestCompaction(self.namespace.clone()))
            .await
    }
    pub async fn project_base_plan(&self, cut: &HistoryCut) -> Result<ProjectBasePlan, StoreError> {
        self.query_explicit_thaw_required(ReadProjectBasePlan(self.namespace.clone(), cut.clone()))
            .await
    }
    pub async fn run_order_after(
        &self,
        cut: &HistoryCut,
        after_sequence: u64,
    ) -> Result<std::collections::BTreeMap<u64, (RunId, u64)>, StoreError> {
        self.query_explicit_thaw_required(ReadRunOrderAfter(
            self.namespace.clone(),
            cut.clone(),
            after_sequence,
        ))
        .await
    }
    pub async fn recent_runs_before(
        &self,
        cut: &HistoryCut,
        before_sequence: Option<u64>,
        limit: u32,
    ) -> Result<Vec<(u64, RunId, Option<maka_agent_facts::durable::Terminal>)>, StoreError> {
        self.query_explicit_thaw_required(RecentRunsBefore(
            self.namespace.clone(),
            cut.clone(),
            before_sequence,
            limit,
        ))
        .await
    }
    pub async fn run_prepared_sequences(
        &self,
        cut: &HistoryCut,
        run: RunId,
    ) -> Result<Vec<u64>, StoreError> {
        self.query_explicit_thaw_required(RunPreparedSequences(
            self.namespace.clone(),
            cut.clone(),
            run,
        ))
        .await
    }
    pub async fn run_last_main_model_reply(
        &self,
        cut: &HistoryCut,
        run: RunId,
    ) -> Result<Option<String>, StoreError> {
        self.query_explicit_thaw_required(RunLastMainModelReply(
            self.namespace.clone(),
            cut.clone(),
            run,
        ))
        .await
    }
    pub async fn run_last_external_reply(
        &self,
        cut: &HistoryCut,
        run: RunId,
        max_tail_bytes: usize,
    ) -> Result<Option<String>, StoreError> {
        self.query_explicit_thaw_required(RunLastExternalReply(
            self.namespace.clone(),
            cut.clone(),
            run,
            max_tail_bytes,
        ))
        .await
    }
    pub async fn runs_replay_batch(
        &self,
        cut: &HistoryCut,
        covered: Option<u64>,
        runs: Vec<(u64, RunId, u64)>,
        byte_budget: usize,
    ) -> Result<RunReplayBatch, StoreError> {
        self.query_explicit_thaw_required(LoadRunsReplayBatch(
            self.namespace.clone(),
            cut.clone(),
            covered,
            runs,
            byte_budget,
        ))
        .await
    }
    pub async fn run_revision_through(
        &self,
        cut: &HistoryCut,
        run: RunId,
        through_sequence: u64,
    ) -> Result<u64, StoreError> {
        self.query_explicit_thaw_required(RunRevisionThrough(
            self.clone(),
            cut.clone(),
            run,
            through_sequence,
        ))
        .await
    }
    pub async fn has_risk_adjudication(
        &self,
        cut: &HistoryCut,
        run: RunId,
    ) -> Result<bool, StoreError> {
        self.query_explicit_thaw_required(HasRiskAdjudication(self.clone(), cut.clone(), run))
            .await
    }
    /// Exact queue snapshots consumed by the fact at sequence, in original
    /// source order. Pending/unconsumed follow-ups are never historical input.
    pub async fn sources(
        &self,
        cut: &HistoryCut,
        sequence: u64,
        after_position: Option<u64>,
        limit: u32,
    ) -> Result<QueueSourcePage, StoreError> {
        self.query_explicit_thaw_required(Sources(
            self.clone(),
            cut.clone(),
            sequence,
            after_position,
            limit,
        ))
        .await
    }
    pub async fn source_content(
        &self,
        cut: &HistoryCut,
        sequence: u64,
        position: u64,
        reference: &ContentRef,
    ) -> Result<Vec<u8>, StoreError> {
        self.query_explicit_thaw_required(SourceContent(
            self.clone(),
            cut.clone(),
            sequence,
            position,
            reference.clone(),
        ))
        .await
    }
    /// Uses the same blocking read lane and callback restrictions as `with_content`.
    pub async fn with_source<T: Send + 'static>(
        &self,
        cut: &HistoryCut,
        sequence: u64,
        position: u64,
        reference: &ContentRef,
        consume: impl FnOnce(&mut dyn std::io::Read) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        self.query_explicit_thaw_required(StreamSourceContent(
            self.clone(),
            cut.clone(),
            sequence,
            position,
            reference.clone(),
            consume,
        ))
        .await
    }
    /// Explicit repair on the original writer; canonical facts and pins remain.
    pub async fn rebuild(&self) -> Result<HistoryCut, StoreError> {
        self.data.write(Rebuild(self.clone())).await
    }
}

struct ReadToolResultMetadata(HistoryNamespace, HistoryCut, u64);

impl Query for ReadToolResultMetadata {
    type Output = Option<ToolResultMetadata>;

    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::tool_result_metadata(c, &self.0, &self.1, self.2)
    }
}
struct Capture(SessionHistory, Option<RunId>);
impl Query for Capture {
    type Output = HistoryCut;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::capture(c, &self.0.namespace, self.1)
    }
}
pub(crate) fn pending_interaction_count(
    c: &Connection,
    run: RunId,
    session: &str,
) -> Result<u64, StoreError> {
    Ok(c.query_row(
        "SELECT count(*) FROM agent_interaction_pending p JOIN agent_interaction_requests r ON r.request=p.request JOIN agent_runs ar ON ar.run=r.run WHERE p.session=?1 AND r.run=?2 AND ar.local=1 AND ar.stopped=0 AND ar.terminal IS NULL",
        rusqlite::params![session, run.to_string()],
        |row| sql::read_u64(row, 0),
    )?)
}
#[cfg(test)]
static LIVE_OBSERVATION_REPLAYS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
pub fn live_observation_replay_count() -> usize {
    LIVE_OBSERVATION_REPLAYS.load(std::sync::atomic::Ordering::SeqCst)
}

#[cfg(test)]
pub fn reset_live_observation_replay_count() {
    LIVE_OBSERVATION_REPLAYS.store(0, std::sync::atomic::Ordering::SeqCst);
}

struct ReadLiveObservation(SessionHistory);
impl Query for ReadLiveObservation {
    type Output = LiveObservation;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let cut = sql::capture(c, &self.0.namespace, None)?;
        let latest = sql::latest(c, &self.0.namespace, &cut)?
            .map(|source| -> Result<_, StoreError> {
                let run_str = source.run.to_string();
                let target_revision =
                    sql::run_fact_through(c, &run_str, cut.through_sequence)?.map(|(_, rev)| rev);
                let view = if let Some(target_revision) = target_revision
                    && let Some(projected) = crate::sql::load_live_observation_view(
                        c,
                        source.run,
                        source.spec.clone(),
                        source.spec_ref.clone(),
                        target_revision,
                    )? {
                    std::sync::Arc::new(projected)
                } else {
                    #[cfg(test)]
                    LIVE_OBSERVATION_REPLAYS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if let Some(reader) =
                        crate::cold_archive::ArchiveReader::for_run(c, source.run)?
                        && cut.through_sequence >= reader.tail_sequence()
                    {
                        std::sync::Arc::new(reader.run_view(source.run)?)
                    } else if matches!(source.spec.backend, BackendSpec::Executor { .. }) {
                        sql::executor_view_at(
                            c,
                            self.0.data.store_instance_id(),
                            &self.0.namespace,
                            &cut,
                            source.run,
                            None,
                        )?
                        .0
                    } else {
                        std::sync::Arc::new(sql::view_at(
                            c,
                            &self.0.namespace,
                            &cut,
                            source.run,
                            |_, _| {},
                        )?)
                    }
                };
                let (pending_interactions, compacting, tool_seeds) = if view.terminal.is_some() {
                    (0, None, Vec::new())
                } else {
                    let pending_interactions =
                        pending_interaction_count(c, source.run, &self.0.namespace.session)?;
                    let compacting = if matches!(view.spec.trigger, Trigger::ContextCompact) {
                        Some((source.admission.id.to_string(), source.admission.at))
                    } else if !view.stopped
                        && let Some((attempt, summary)) = view.proactive_summary_attempt()
                        && summary.closed.is_none()
                        && summary.interrupted.is_none()
                        && view.waits.values().any(|wait| {
                            wait.satisfied.is_none()
                                && wait.cancelled.is_none()
                                && matches!(
                                    wait.reason,
                                    maka_agent_facts::durable::WaitReason::Model { attempt: id }
                                        if id == attempt
                                )
                        })
                    {
                        let (_, prepared_at) = sql::request_preparation(
                            c,
                            &self.0.namespace,
                            &cut,
                            view.run,
                            summary.step,
                        )?;
                        Some((summary.step.to_string(), prepared_at))
                    } else if !view.stopped
                        && let Some(step) = view.current_step
                        && !view
                            .current_attempt
                            .and_then(|id| view.attempts.get(&id))
                            .is_some_and(|attempt| {
                                attempt.step == step
                                    && (attempt.closed.is_some() || attempt.interrupted.is_some())
                            })
                    {
                        let (request, prepared_at) =
                            sql::request_preparation(c, &self.0.namespace, &cut, view.run, step)?;
                        (request.accounting.purpose
                            == maka_agent_facts::context::ModelPurpose::Summary)
                            .then(|| (step.to_string(), prepared_at))
                    } else {
                        None
                    };
                    let tool_seeds = if matches!(view.spec.backend, BackendSpec::Historical {}) {
                        Vec::new()
                    } else {
                        let mut active_tools: Vec<String> = view
                            .tools
                            .values()
                            .filter(|tool| tool.accepted.is_none())
                            .map(|tool| {
                                maka_agent_facts::tool_call::tool_use_id(
                                    view.run,
                                    &format!("{}:{}", tool.key.attempt, tool.key.call),
                                )
                            })
                            .collect();
                        if let Some(task) =
                            view.external.as_ref().filter(|task| task.closed.is_none())
                        {
                            active_tools.extend(task.active_tools.iter().map(|id| {
                                maka_agent_facts::tool_call::tool_use_id(
                                    view.run,
                                    &format!("{}:{id}", task.task),
                                )
                            }));
                        }
                        sql::tool_positions_batch(c, &self.0.namespace, &cut, &active_tools)?
                    };
                    (pending_interactions, compacting, tool_seeds)
                };
                Ok(LiveRunObservation {
                    source,
                    view,
                    pending_interactions,
                    compacting,
                    tool_seeds,
                })
            })
            .transpose()?;
        let remembered_backend = crate::store::latest_message_backend(
            c,
            &self.0.namespace.owner,
            &self.0.namespace.session,
        )?
        .map(|(run, backend)| -> Result<_, StoreError> {
            let descriptor = match &backend {
                BackendSpec::Model { descriptor, .. }
                | BackendSpec::Executor { descriptor, .. } => {
                    Some(sql::content(c, &self.0.namespace, run, descriptor)?)
                }
                BackendSpec::Realtime { .. } | BackendSpec::Historical {} => None,
            };
            Ok(RememberedBackendSource {
                run,
                backend,
                descriptor,
            })
        })
        .transpose()?;
        Ok(LiveObservation {
            cut,
            latest,
            remembered_backend,
        })
    }
}
struct Page(SessionHistory, HistoryCut, u64, u32);
impl Query for Page {
    type Output = HistoryPage;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::page(c, &self.0.namespace, &self.1, self.2, self.3)
    }
}
struct Source(SessionHistory, RunId);
impl Query for Source {
    type Output = RunSource;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::run_source(c, &self.0.namespace, self.1)
    }
}
struct Request(SessionHistory, HistoryCut, RunId, StepId);
impl Query for Request {
    type Output = (RequestSpec, UnixMillis);
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::request_preparation(c, &self.0.namespace, &self.1, self.2, self.3)
    }
}
struct RunStopped(SessionHistory, HistoryCut, RunId);
impl Query for RunStopped {
    type Output = bool;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::run_stopped_at(c, &self.0.namespace, &self.1, self.2)
    }
}
struct Content(SessionHistory, RunId, ContentRef);
impl Query for Content {
    type Output = Vec<u8>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::content(c, &self.0.namespace, self.1, &self.2)
    }
}
struct StreamContent<F>(SessionHistory, HistoryCut, RunId, ContentRef, F);
impl<T: Send + 'static, F> Query for StreamContent<F>
where
    F: FnOnce(&mut dyn std::io::Read) -> Result<T, StoreError> + Send + 'static,
{
    type Output = T;
    fn execute(self, c: &Connection) -> Result<T, StoreError> {
        sql::with_content(c, &self.0.namespace, &self.1, self.2, &self.3, |blob| {
            (self.4)(blob)
        })
    }
}
struct StreamContentBatch<T, F> {
    history: HistoryNamespace,
    cut: HistoryCut,
    run: RunId,
    references: Vec<ContentRef>,
    state: T,
    consume: F,
}
impl<T: Send + 'static, F> Query for StreamContentBatch<T, F>
where
    F: FnMut(&mut T, &ContentRef, &mut dyn std::io::Read) -> std::io::Result<()> + Send + 'static,
{
    type Output = std::io::Result<T>;

    fn execute(mut self, c: &Connection) -> Result<Self::Output, StoreError> {
        let mut content = sql::RunContentAtCut::new(c, &self.history, &self.cut, self.run)?;
        for reference in &self.references {
            if let Err(error) = content.with_content(reference, |blob| {
                Ok((self.consume)(&mut self.state, reference, blob))
            })? {
                return Ok(Err(error));
            }
        }
        Ok(Ok(self.state))
    }
}
struct Previous(SessionHistory, HistoryCut, Option<u64>, u32);
impl Query for Previous {
    type Output = HistoryPage;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::previous(c, &self.0.namespace, &self.1, self.2, self.3)
    }
}
struct VerifySingleRunTail(HistoryNamespace, HistoryCut, u64, RunId, HistoryCut);
impl Query for VerifySingleRunTail {
    type Output = bool;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::verify_single_run_tail(c, &self.0, &self.1, self.2, self.3, &self.4)
    }
}
struct ReadLatestCompaction(HistoryNamespace);
impl Query for ReadLatestCompaction {
    type Output = Option<FactId>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::latest_compaction_id(c, &self.0)
    }
}
struct ReadProjectBasePlan(HistoryNamespace, HistoryCut);
impl Query for ReadProjectBasePlan {
    type Output = ProjectBasePlan;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::project_base_plan(c, &self.0, &self.1)
    }
}
struct ReadRunOrderAfter(HistoryNamespace, HistoryCut, u64);
impl Query for ReadRunOrderAfter {
    type Output = std::collections::BTreeMap<u64, (RunId, u64)>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::run_order_after(c, &self.0, &self.1, self.2)
    }
}
struct LoadRunsReplayBatch(
    HistoryNamespace,
    HistoryCut,
    Option<u64>,
    Vec<(u64, RunId, u64)>,
    usize,
);
impl Query for LoadRunsReplayBatch {
    type Output = RunReplayBatch;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::runs_replay_batch(c, &self.0, &self.1, self.2, &self.3, self.4)
    }
}
struct Sources(SessionHistory, HistoryCut, u64, Option<u64>, u32);
impl Query for Sources {
    type Output = QueueSourcePage;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::sources(c, &self.0.namespace, &self.1, self.2, self.3, self.4)
    }
}
struct SourceContent(SessionHistory, HistoryCut, u64, u64, ContentRef);
impl Query for SourceContent {
    type Output = Vec<u8>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::source_content(c, &self.0.namespace, &self.1, self.2, self.3, &self.4)
    }
}
struct StreamSourceContent<F>(SessionHistory, HistoryCut, u64, u64, ContentRef, F);
impl<T: Send + 'static, F> Query for StreamSourceContent<F>
where
    F: FnOnce(&mut dyn std::io::Read) -> Result<T, StoreError> + Send + 'static,
{
    type Output = T;
    fn execute(self, c: &Connection) -> Result<T, StoreError> {
        sql::with_source(
            c,
            &self.0.namespace,
            &self.1,
            self.2,
            self.3,
            &self.4,
            |blob| (self.5)(blob),
        )
    }
}
struct Rebuild(SessionHistory);
impl Statement for Rebuild {
    type Value = HistoryCut;
    type Output = HistoryCut;
    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let owner = serde_json::to_string(&self.0.namespace.owner)?;
        let _ = crate::cold_archive::ensure_thawed_in_tx(c, &owner, &self.0.namespace.session)?;
        let value = sql::rebuild(c, &self.0.namespace)?;
        Ok(Prepared {
            value,
            changed: true,
            notification: Notification::METADATA.with_sessions([self.0.namespace.session.clone()]),
        })
    }
    fn committed(value: Self::Value) -> Self::Output {
        value
    }
    fn isolated_rejection(error: &StoreError) -> bool {
        matches!(
            error,
            StoreError::InvalidTransition(_) | StoreError::EventConflict
        )
    }
}

struct CaptureAt(SessionHistory, u64);
impl Query for CaptureAt {
    type Output = HistoryCut;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::capture_at(
            c,
            &self.0.namespace.owner,
            &self.0.namespace.session,
            Some(self.1),
        )
    }
}
struct WindowItems(HistoryNamespace, HistoryCut, Vec<u64>);
impl Query for WindowItems {
    type Output = std::collections::BTreeMap<u64, HistoryItem>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::window_items(c, &self.0, &self.1, &self.2)
    }
}
struct Item(SessionHistory, HistoryCut, u64);
impl Query for Item {
    type Output = Option<HistoryItem>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::item(c, &self.0.namespace, &self.1, self.2)
    }
}
struct Latest(SessionHistory, HistoryCut);
impl Query for Latest {
    type Output = Option<RunSource>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::latest(c, &self.0.namespace, &self.1)
    }
}
struct ViewAt(SessionHistory, HistoryCut, RunId);
impl Query for ViewAt {
    type Output = crate::fold::RunView;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::view_at(c, &self.0.namespace, &self.1, self.2, |_, _| {})
    }
}
struct PreviewEvidence {
    namespace: HistoryNamespace,
    cut: HistoryCut,
    run: RunId,
    step: StepId,
    attempt: ModelAttemptId,
}
impl Query for PreviewEvidence {
    type Output = Vec<HistoryItem>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::preview_evidence(c, &self)
    }
}
struct ExecutorViewAt(SessionHistory, HistoryCut, RunId);
impl Query for ExecutorViewAt {
    type Output = (
        std::sync::Arc<crate::fold::RunView>,
        std::sync::Arc<ExecutorTranscript>,
    );
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::executor_view_at(
            c,
            self.0.data.store_instance_id(),
            &self.0.namespace,
            &self.1,
            self.2,
            None,
        )
    }
}
struct ToolCall(SessionHistory, HistoryCut, RunId, ToolKey);
impl Query for ToolCall {
    type Output = maka_agent_facts::model::ModelToolCall;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::tool_call(c, &self.0.namespace, &self.1, self.2, &self.3)
    }
}
struct ToolPosition(SessionHistory, HistoryCut, String);
impl Query for ToolPosition {
    type Output = Option<maka_agent_facts::history::RowPosition>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::tool_position(c, &self.0.namespace, &self.1, &self.2)
    }
}
struct ToolPage(SessionHistory, HistoryCut, String, u64, u32);
impl Query for ToolPage {
    type Output = HistoryPage;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::tool_page(c, &self.0.namespace, &self.1, &self.2, self.3, self.4)
    }
}

struct Chunk(SessionHistory, HistoryCut, RunId, ContentRef, u64, u32);
impl Query for Chunk {
    type Output = Vec<u8>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::chunk(
            c,
            &self.0.namespace,
            &self.1,
            self.2,
            &self.3,
            self.4,
            self.5,
        )
    }
}

struct FirstMessage(SessionHistory, HistoryCut);
impl Query for FirstMessage {
    type Output = Option<RunSource>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::first_message(c, &self.0.namespace, &self.1)
    }
}

struct FactSequence(SessionHistory, HistoryCut, RunId, FactId);
impl Query for FactSequence {
    type Output = Option<u64>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::fact_sequence(c, &self.0.namespace, &self.1, self.2, self.3)
    }
}
struct RunRevisionThrough(SessionHistory, HistoryCut, RunId, u64);
impl Query for RunRevisionThrough {
    type Output = u64;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::run_revision_through(c, &self.0.namespace, &self.1, self.2, self.3)
    }
}

struct HasRiskAdjudication(SessionHistory, HistoryCut, RunId);
impl Query for HasRiskAdjudication {
    type Output = bool;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::has_risk_adjudication(c, &self.0.namespace, &self.1, self.2)
    }
}

struct RecentRunsBefore(HistoryNamespace, HistoryCut, Option<u64>, u32);
impl Query for RecentRunsBefore {
    type Output = Vec<(u64, RunId, Option<maka_agent_facts::durable::Terminal>)>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::recent_runs_before(c, &self.0, &self.1, self.2, self.3)
    }
}

struct RunPreparedSequences(HistoryNamespace, HistoryCut, RunId);
impl Query for RunPreparedSequences {
    type Output = Vec<u64>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::run_prepared_sequences(c, &self.0, &self.1, self.2)
    }
}

struct RunLastMainModelReply(HistoryNamespace, HistoryCut, RunId);
impl Query for RunLastMainModelReply {
    type Output = Option<String>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::run_last_main_model_reply(c, &self.0, &self.1, self.2)
    }
}

struct RunLastExternalReply(HistoryNamespace, HistoryCut, RunId, usize);
impl Query for RunLastExternalReply {
    type Output = Option<String>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::run_last_external_reply(c, &self.0, &self.1, self.2, self.3)
    }
}

struct VerifyPromptRefs {
    history: HistoryNamespace,
    cut: HistoryCut,
    run: RunId,
    reference: ContentRef,
    chunks: Vec<ContentRef>,
}
impl Query for VerifyPromptRefs {
    type Output = ();
    fn execute(self, c: &Connection) -> Result<(), StoreError> {
        let mut reader = sql::RunContentAtCut::new(c, &self.history, &self.cut, self.run)?;
        if self.chunks.is_empty() {
            reader.verify_ref(&self.reference)?;
        } else {
            for chunk in &self.chunks {
                reader.verify_ref(chunk)?;
            }
        }
        Ok(())
    }
}

struct ResolveToolResult(SessionHistory, HistoryCut, String);
impl Query for ResolveToolResult {
    type Output = Option<ToolResultSource>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::resolve_tool_result(c, &self.0, &self.1, &self.2)
    }
}
