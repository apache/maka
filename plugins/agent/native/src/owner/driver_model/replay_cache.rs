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

use super::{DriverModel, FrozenCellKnowledge, FrozenNotification, HistorySource, RunError};
use maka_agent_facts::{
    context::ModelPurpose,
    durable::{ContentRef, FactId, RecordedFact, RunId, StepId},
    model::prompt::{ContentPart, Message, ToolOutput},
};
use maka_agent_state::fold::RunView;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    future::Future,
    sync::{Arc, Mutex},
};

const PAGE: u32 = 256;

pub(super) struct StepPromptPrefix {
    pub run: RunId,
    pub control_version: u64,
    pub source: maka_agent_engine::preparation::RequestSource,
    pub input_ref: ContentRef,
    pub baseline: Option<ContentRef>,
    pub covered_through: u64,
    pub target_digest: String,
    pub allows_image_input: bool,
    pub language: maka_agent_facts::language::Language,
    pub system: Option<maka_agent_facts::execution::SystemPrompt>,
    pub previous_checkpoint_id: Option<String>,
    pub recorded: super::recovered::RecordedInputs,
    pub allowed_attempts: std::collections::BTreeSet<maka_agent_facts::durable::ModelAttemptId>,
    pub last_emitted_attempt: Option<maka_agent_facts::durable::ModelAttemptId>,
    pub last_mcp_tools: super::LastMcpTools,
    pub pinned: Option<String>,
    /// Every tool was accepted and every attempt closed, so replaying the covered
    /// facts after the Run terminates yields the same messages.
    pub stable_when_sealed: bool,
    pub prompt: maka_agent_engine::preparation::PromptPrefixState,
}

impl StepPromptPrefix {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn estimated_heap_bytes(
        prompt_bytes: usize,
        source: &maka_agent_engine::preparation::RequestSource,
        input_ref: &ContentRef,
        baseline: Option<&ContentRef>,
        target_digest: &str,
        system: Option<&maka_agent_facts::execution::SystemPrompt>,
        previous_checkpoint_id: Option<&str>,
        recorded: &super::recovered::RecordedInputs,
        allowed_attempts: &std::collections::BTreeSet<maka_agent_facts::durable::ModelAttemptId>,
        last_mcp_tools: &super::LastMcpTools,
        pinned: Option<&str>,
    ) -> usize {
        let cut_bytes = |cut: &maka_agent_facts::history_snapshot::HistoryCut| {
            cut.session.capacity()
                + cut.digest.capacity()
                + cut.owner.namespace.0.capacity() * size_of::<uuid::Uuid>()
        };
        let system_bytes = system.map_or(0, |system| {
            system.text.capacity()
                + system.sources.capacity()
                    * size_of::<maka_agent_facts::composition::SourceRevision>()
        });
        size_of::<Self>()
            .saturating_add(prompt_bytes)
            .saturating_add(cut_bytes(&source.cut))
            .saturating_add(cut_bytes(&source.current))
            .saturating_add(input_ref.digest.capacity())
            .saturating_add(baseline.map_or(0, |b| b.digest.capacity()))
            .saturating_add(target_digest.len())
            .saturating_add(system_bytes)
            .saturating_add(previous_checkpoint_id.map_or(0, str::len))
            .saturating_add(
                recorded.step_purposes.len() * tree_entry_bytes::<StepId, ModelPurpose>(),
            )
            .saturating_add(
                recorded.attempt_steps.len()
                    * tree_entry_bytes::<maka_agent_facts::durable::ModelAttemptId, StepId>(),
            )
            .saturating_add(
                allowed_attempts.len()
                    * tree_entry_bytes::<maka_agent_facts::durable::ModelAttemptId, ()>(),
            )
            .saturating_add(
                recorded.steering.len() * (tree_entry_bytes::<(RunId, String), ()>() + 64),
            )
            .saturating_add(
                recorded.notifications.len() * tree_entry_bytes::<(RunId, FactId), ()>(),
            )
            .saturating_add(last_mcp_tools.as_ref().map_or(0, |tools| {
                tools
                    .iter()
                    .map(|name| name.capacity() + tree_entry_bytes::<String, ()>())
                    .sum()
            }))
            .saturating_add(pinned.map_or(0, str::len))
    }
}

/// The last prompt prefix of each finished Run, kept so the next Run of the same
/// session can extend it instead of replaying the session from its start. Entries
/// are charged to the shared resident pool and dropped when it evicts them.
#[derive(Default)]
pub(in crate::owner) struct PromptHandoffs(Mutex<Vec<PromptHandoff>>);

struct PromptHandoff {
    owner: maka_agent_facts::durable::RunOwner,
    session: String,
    prefix: maka_capabilities::model_preparation::ResidentCache<StepPromptPrefix>,
}

// A hand-off only has to live until its session's next message. With 64 sessions
// running at once, at most 63 other Runs finish in between.
const HANDOFF_LIMIT: usize = 64;

impl PromptHandoffs {
    pub(super) fn put(
        &self,
        prefix: maka_capabilities::model_preparation::ResidentCache<StepPromptPrefix>,
    ) {
        let Some((owner, session)) = prefix.read(|prefix| {
            (
                prefix.source.cut.owner.clone(),
                prefix.source.cut.session.clone(),
            )
        }) else {
            return;
        };
        let mut entries = self.0.lock().unwrap();
        entries.retain(|entry| {
            entry.prefix.is_retained() && (entry.owner != owner || entry.session != session)
        });
        if entries.len() >= HANDOFF_LIMIT {
            entries.remove(0);
        }
        entries.push(PromptHandoff {
            owner,
            session,
            prefix,
        });
    }

    pub(super) fn take(
        &self,
        owner: &maka_agent_facts::durable::RunOwner,
        session: &str,
    ) -> Option<(StepPromptPrefix, tokio::sync::OwnedSemaphorePermit)> {
        let mut entries = self.0.lock().unwrap();
        let index = entries
            .iter()
            .position(|entry| &entry.owner == owner && entry.session == session)?;
        entries.remove(index).prefix.take()
    }
}

pub(super) type ChunkKey = (String, u64);

// Each driver owns a single live Run. The durable history can reconstruct all of
// these entries after a restart. Historical cuts and snapshots use their own reads.
#[derive(Default)]
pub(in crate::owner) struct ReplayCache {
    history: Mutex<Option<maka_capabilities::model_preparation::ResidentCache<HistoryPrefix>>>,
    outputs: Mutex<Option<maka_capabilities::model_preparation::ResidentCache<ToolOutputs>>>,
    pub(super) wire: Mutex<
        Option<
            maka_capabilities::model_preparation::ResidentCache<super::wire_prefix::StepWirePrefix>,
        >,
    >,
    pub(super) prompt_prefix:
        Mutex<Option<maka_capabilities::model_preparation::ResidentCache<StepPromptPrefix>>>,
    pub(super) spec_input: Mutex<Option<(ContentRef, Arc<maka_agent_facts::input::RunInput>)>>,
    pub(super) spec_system: Mutex<
        Option<(
            ContentRef,
            Option<maka_agent_facts::execution::SystemPrompt>,
        )>,
    >,
    pub(super) ancestry_root: Mutex<Option<(RunId, RunId)>>,
    pub(super) last_step: Mutex<
        Option<(
            StepId,
            ModelPurpose,
            Option<maka_agent_facts::durable::ModelAttemptId>,
        )>,
    >,
    pub(super) pending_chunks: Mutex<Option<(StepId, Vec<ChunkKey>)>>,
    pub(super) committed_chunks: Mutex<std::collections::HashSet<ChunkKey>>,
    pub(super) launch: Mutex<Option<Box<super::PreparedStepLaunch>>>,
    pub(super) responses_confirm: Mutex<Option<(StepId, String, Vec<String>)>>,
    #[cfg(test)]
    pub(super) prefix_stats: Mutex<PrefixReuseStats>,
}

#[cfg(test)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::owner) struct PrefixReuseStats {
    pub prompt_hits: usize,
    pub prompt_misses: usize,
    pub wire_hits: usize,
    pub wire_misses: usize,
    pub last_prompt_start_after: Option<u64>,
    pub last_prompt_covered_through: Option<u64>,
    pub fast_launch_hits: usize,
    pub inherited_hits: usize,
}

#[derive(Default)]
struct HistoryPrefix {
    facts: Vec<Arc<RecordedFact>>,
    facts_bytes: usize,
    steps: BTreeMap<StepId, ModelPurpose>,
    steps_bytes: usize,
}

impl HistoryPrefix {
    fn can_extend(&self, after: u64) -> bool {
        after == self.facts.len() as u64
    }

    fn heap_bytes(&self) -> usize {
        self.facts_bytes
            .saturating_add(self.facts.capacity() * size_of::<Arc<RecordedFact>>())
            .saturating_add(self.steps_bytes)
    }

    fn push_measured(&mut self, facts: &[(Arc<RecordedFact>, usize)]) {
        for (fact, bytes) in facts {
            self.facts.push(fact.clone());
            self.facts_bytes = self.facts_bytes.saturating_add(*bytes);
        }
    }
}

fn measure_prefix_facts(facts: &[Arc<RecordedFact>]) -> Vec<(Arc<RecordedFact>, usize)> {
    let mut measured = Vec::new();
    for fact in facts {
        let Some(bytes) = fact_cache_bytes(fact) else {
            break;
        };
        measured.push((fact.clone(), bytes));
    }
    measured
}

fn fact_cache_bytes(fact: &RecordedFact) -> Option<usize> {
    use maka_agent_facts::{
        durable::{Fact, ResourceRecovery, ToolDecision},
        model::{ModelPart, ToolInput},
    };
    // Cover the Arc header and Vec spare slots, including its initial allocation.
    const INLINE: usize = size_of::<RecordedFact>() + 6 * size_of::<usize>();
    let heap = match &fact.fact {
        Fact::BudgetCharged { .. }
        | Fact::ModelAttemptPrepared { .. }
        | Fact::ModelFirstTokenObserved { .. }
        | Fact::ModelTransportSelected { .. } => 0,
        Fact::ModelCleanupObserved { cleanup, .. } => match cleanup {
            maka_plugin_core::operation::OperationCleanup::Failed { diagnostic } => {
                diagnostic.capacity()
            }
            maka_plugin_core::operation::OperationCleanup::Unconfirmed
            | maka_plugin_core::operation::OperationCleanup::Confirmed => 0,
        },
        Fact::RunAdmitted { spec } => spec.digest.capacity(),
        Fact::StepPrepared {
            request,
            adjudications,
            ..
        } => {
            request.digest.capacity()
                + adjudications.capacity() * size_of::<maka_agent_facts::durable::BlockerId>()
        }
        Fact::ProactiveSummaryPrepared { request, .. } => request.digest.capacity(),
        Fact::ContextCompacted { baseline } => baseline.digest.capacity(),
        Fact::ModelInterrupted { diagnostic, .. } => diagnostic.capacity(),
        Fact::ModelAttemptAdmitted { upstream, .. } => json_heap_bytes(upstream)?,
        Fact::ModelClosed {
            diagnostic,
            protocol,
            ..
        } => diagnostic.as_ref().map_or(0, String::capacity) + json_heap_bytes(protocol)?,
        Fact::ToolDecided {
            tool,
            decision:
                ToolDecision::Approved {
                    input,
                    resources,
                    display,
                    ..
                },
        } => {
            tool.call.capacity()
                + input.digest.capacity()
                + display.title.as_ref().map_or(0, String::capacity)
                + display.presentation.as_ref().map_or(0, String::capacity)
                + resources.capacity() * size_of::<ResourceRecovery>()
                + resources
                    .iter()
                    .map(|resource| match resource {
                        ResourceRecovery::Reference { descriptor } => descriptor.digest.capacity(),
                        ResourceRecovery::Unavailable { diagnostic } => diagnostic.capacity(),
                    })
                    .sum::<usize>()
        }
        Fact::ToolAdmitted { tool } => tool.call.capacity(),
        Fact::ToolOriginalBound { tool, reference } => {
            tool.call.capacity() + recovery_ref_bytes(reference)
        }
        Fact::OperationObserved { tool, reply } => {
            tool.call.capacity() + operation_reply_bytes(reply)?
        }
        Fact::HostToolResultRecorded {
            tool,
            reference,
            result,
            ..
        } => tool.call.capacity() + recovery_ref_bytes(reference) + result.digest.capacity(),
        Fact::ToolResultAccepted { tool, result, .. } => {
            tool.call.capacity() + result.digest.capacity()
        }
        Fact::LocalToolReturned {
            tool,
            result,
            cell_observation,
            ..
        } => {
            tool.call.capacity()
                + result.digest.capacity()
                + cell_observation
                    .as_ref()
                    .map_or(0, |reference| reference.digest.capacity())
        }
        Fact::ModelObserved {
            part:
                ModelPart::Text {
                    text,
                    provider_options,
                    ..
                },
            continuation,
            ..
        } => {
            text.chunks()
                .map(|chunk| chunk.len() + 4 * size_of::<usize>())
                .sum::<usize>()
                + provider_options
                    .as_deref()
                    .map_or(Some(0), json_heap_bytes)?
                + continuation
                    .as_ref()
                    .map_or(0, |reference| reference.digest.capacity())
        }
        Fact::ModelObserved {
            part: ModelPart::ToolCall { call },
            continuation,
            ..
        } => {
            let input = match &call.input {
                ToolInput::Json(value) => json_heap_bytes(value)?,
                ToolInput::InvalidJson { raw } => raw.capacity(),
            };
            call.id.capacity()
                + call.name.capacity()
                + input
                + call
                    .provider_options
                    .as_ref()
                    .map_or(Some(0), json_heap_bytes)?
                + continuation
                    .as_ref()
                    .map_or(0, |reference| reference.digest.capacity())
        }
        Fact::ModelObserved {
            part:
                ModelPart::ToolResult {
                    id,
                    name,
                    output,
                    provider_options,
                    ..
                },
            continuation,
            ..
        } => {
            id.capacity()
                + name.capacity()
                + json_heap_bytes(output)?
                + provider_options.as_ref().map_or(Some(0), json_heap_bytes)?
                + continuation
                    .as_ref()
                    .map_or(0, |reference| reference.digest.capacity())
        }
        Fact::RunTerminated { diagnostic, .. } => diagnostic.as_ref().map_or(0, String::capacity),
        // Uncommon or opaque variants fall back to reading from the durable cut.
        _ => return None,
    };
    Some(INLINE + heap)
}

const fn tree_entry_bytes<K, V>() -> usize {
    // Allow a full BTreeMap internal node per entry, including a sparse root.
    12 * (size_of::<K>() + size_of::<V>() + size_of::<usize>()) + 4 * size_of::<usize>()
}

#[derive(Default)]
struct ToolOutputs {
    entries: BTreeMap<(FactId, bool), Arc<ReplayedTool>>,
    entries_bytes: usize,
}

pub(super) struct ReplayStep {
    pub purpose: ModelPurpose,
    pub steering: Vec<ContentRef>,
    pub notifications: Vec<FrozenNotification>,
    pub recovered_cells: Vec<FrozenCellKnowledge>,
}

pub(super) struct ReplayedTool {
    pub message: Message,
    pub requests_compaction: bool,
}

impl ReplayedTool {
    fn cache_bytes(&self) -> Option<usize> {
        use maka_agent_facts::model::prompt::ToolResult;
        let Message::Tool {
            content,
            provider_options,
        } = &self.message
        else {
            unreachable!("accepted tool replay produces a tool message");
        };
        let mut size = size_of::<Self>()
            + 2 * size_of::<usize>()
            + tree_entry_bytes::<(FactId, bool), Arc<Self>>()
            + content.capacity() * size_of::<ToolResult>()
            + provider_options.as_ref().map_or(Some(0), json_heap_bytes)?;
        for result in content {
            size += result.tool_call_id.capacity()
                + result.tool_name.capacity()
                + result
                    .provider_options
                    .as_ref()
                    .map_or(Some(0), json_heap_bytes)?;
            size += match &result.output {
                ToolOutput::Text(text) | ToolOutput::ErrorText(text) => text.capacity(),
                ToolOutput::Json(value) | ToolOutput::ErrorJson(value) => json_heap_bytes(value)?,
                ToolOutput::Content(parts) => {
                    let mut bytes = parts.capacity() * size_of::<ContentPart>();
                    for part in parts {
                        match part {
                            ContentPart::Text {
                                text,
                                provider_options,
                            } => {
                                bytes += text.capacity()
                                    + provider_options.as_ref().map_or(Some(0), json_heap_bytes)?;
                            }
                            // Media remains bound to the live artifact read.
                            ContentPart::File { .. } => return None,
                        }
                    }
                    bytes
                }
            };
        }
        Some(size)
    }
}

// These maps come from decoding durable JSON or projecting its fields. They
// grow by insertion and do not retain storage from removed keys.
fn json_heap_bytes(value: &Value) -> Option<usize> {
    Some(match value {
        Value::String(text) => text.capacity(),
        Value::Array(items) => items
            .iter()
            .try_fold(items.capacity() * size_of::<Value>(), |bytes, item| {
                Some(bytes + json_heap_bytes(item)?)
            })?,
        Value::Object(fields) => {
            if fields.is_empty() {
                0
            } else {
                // With `preserve_order`, serde_json::Map uses IndexMap: each entry holds
                // (usize hash, String key, Value) plus hash-table index overhead.
                const MAP_ENTRY: usize = size_of::<(String, Value)>() + 2 * size_of::<usize>();
                fields
                    .iter()
                    .try_fold(fields.len() * MAP_ENTRY, |bytes, (key, value)| {
                        Some(bytes + key.capacity() + json_heap_bytes(value)?)
                    })?
            }
        }
        // Under serde_json `arbitrary_precision`, a Number holds its decimal text in a String.
        Value::Number(number) => number.to_string().len().max(8),
        Value::Null | Value::Bool(_) => 0,
    })
}

fn recovery_ref_bytes(reference: &maka_plugin_core::operation::RecoveryRef) -> usize {
    reference.source.state_domain.capacity()
        + reference.namespace.0.capacity() * size_of::<uuid::Uuid>()
        + reference.export.capacity()
        + reference.method.capacity()
        + reference.fingerprint.capacity()
        + reference.contract.name.capacity()
        + reference.contract.digest.capacity()
}

fn operation_reply_bytes(
    reply: &maka_plugin_core::operation::OperationReply<
        maka_agent_facts::operation::RecordedOperationResult,
    >,
) -> Option<usize> {
    use maka_agent_facts::operation::RecordedOperationResult;
    use maka_plugin_core::operation::{OperationCleanup, OperationOutcome, Receipt};
    let mut bytes = recovery_ref_bytes(&reply.reference);
    match &reply.receipt {
        Receipt::Recorded { outcome, cleanup } => {
            bytes += match outcome {
                OperationOutcome::Returned { result } => match result {
                    RecordedOperationResult::Success { value } => json_heap_bytes(value)?,
                    RecordedOperationResult::Failure { diagnostic } => diagnostic.capacity(),
                    RecordedOperationResult::Referenced { content, .. } => {
                        content.digest.capacity()
                    }
                },
                OperationOutcome::Unknown { diagnostic } => diagnostic.capacity(),
                OperationOutcome::Unresolved | OperationOutcome::NotExecuted { .. } => 0,
            };
            bytes += match cleanup {
                OperationCleanup::Failed { diagnostic } => diagnostic.capacity(),
                OperationCleanup::Confirmed | OperationCleanup::Unconfirmed => 0,
            };
        }
        Receipt::Unavailable { diagnostic } => {
            bytes += diagnostic.capacity();
        }
        Receipt::NotRecorded => {}
    }
    Some(bytes)
}

impl ReplayCache {
    fn extend_history(
        &self,
        resources: &maka_model::ModelPreparationResources,
        after: u64,
        facts: &[Arc<RecordedFact>],
    ) {
        let measured = measure_prefix_facts(facts);
        if measured.is_empty() {
            return;
        }
        let prev = self.history.lock().unwrap().take();
        let (mut prefix, permit) = match prev.and_then(|cached| cached.take()) {
            Some((prefix, permit)) => (prefix, Some(permit)),
            None => (HistoryPrefix::default(), None),
        };
        if prefix.can_extend(after) {
            prefix.push_measured(&measured);
        } else if prefix.facts.is_empty() && prefix.steps.is_empty() {
            drop(prefix);
            drop(permit);
            return;
        }
        let bytes = prefix.heap_bytes();
        let retained = resources.retain_idle_with_permit(prefix, bytes, permit);
        let mut slot = self.history.lock().unwrap();
        if slot.is_none() {
            *slot = retained;
        }
    }

    fn cache_step_purpose(
        &self,
        resources: &maka_model::ModelPreparationResources,
        step: StepId,
        purpose: ModelPurpose,
    ) {
        const STEP_BYTES: usize = tree_entry_bytes::<StepId, ModelPurpose>();
        let prev = self.history.lock().unwrap().take();
        let (mut prefix, permit) = match prev.and_then(|cached| cached.take()) {
            Some((prefix, permit)) => (prefix, Some(permit)),
            None => (HistoryPrefix::default(), None),
        };
        if let std::collections::btree_map::Entry::Vacant(entry) = prefix.steps.entry(step) {
            entry.insert(purpose);
            prefix.steps_bytes = prefix.steps_bytes.saturating_add(STEP_BYTES);
        }
        let bytes = prefix.heap_bytes();
        let retained = resources.retain_idle_with_permit(prefix, bytes, permit);
        let mut slot = self.history.lock().unwrap();
        if slot.is_none() {
            *slot = retained;
        }
    }

    pub(super) async fn tool_result(
        &self,
        resources: &maka_model::ModelPreparationResources,
        key: Option<(FactId, bool)>,
        project: impl Future<Output = Result<Option<ReplayedTool>, RunError>>,
    ) -> Result<Option<Arc<ReplayedTool>>, RunError> {
        let cached = key.and_then(|key| {
            self.outputs
                .lock()
                .unwrap()
                .as_ref()
                .and_then(|cache| cache.read(|outputs| outputs.entries.get(&key).cloned()))
                .flatten()
        });
        if cached.is_some() {
            return Ok(cached);
        }

        let Some(projected) = project.await? else {
            return Ok(None);
        };
        let output = Arc::new(projected);
        if let Some(key) = key
            && let Some(bytes) = output.cache_bytes()
        {
            let prev = self.outputs.lock().unwrap().take();
            let (mut outputs, permit) = match prev.and_then(|cached| cached.take()) {
                Some((outputs, permit)) => (outputs, Some(permit)),
                None => (ToolOutputs::default(), None),
            };
            if let std::collections::btree_map::Entry::Vacant(entry) = outputs.entries.entry(key) {
                entry.insert(output.clone());
                outputs.entries_bytes = outputs.entries_bytes.saturating_add(bytes);
            }
            let total = outputs.entries_bytes;
            let retained = resources.retain_idle_with_permit(outputs, total, permit);
            let mut slot = self.outputs.lock().unwrap();
            if slot.is_none() {
                *slot = retained;
            }
        }
        Ok(Some(output))
    }
}

enum ScanStep {
    Continue,
    FoundPrepared,
    Veto,
}

fn scan_attempt_fact_rev(
    fact: &RecordedFact,
    attempt: maka_agent_facts::durable::ModelAttemptId,
    expected_local: &mut std::collections::HashSet<String>,
    settled_rev: &mut Vec<String>,
) -> ScanStep {
    use maka_agent_facts::{
        durable::{AcceptedResult, Fact},
        model::ModelPart,
    };
    match &fact.fact {
        Fact::ModelObserved {
            attempt: observed,
            part: ModelPart::ToolCall { call },
            ..
        } if *observed == attempt && !call.provider_executed => {
            expected_local.insert(call.id.clone());
            ScanStep::Continue
        }
        Fact::ToolResultAccepted { tool, outcome, .. } if tool.attempt == attempt => {
            if matches!(
                outcome,
                AcceptedResult::OutcomeUnknown | AcceptedResult::ProviderOutcomeUnknown
            ) {
                return ScanStep::Veto;
            }
            settled_rev.push(tool.call.clone());
            ScanStep::Continue
        }
        Fact::ModelAttemptPrepared {
            attempt: prepared, ..
        } if *prepared == attempt => ScanStep::FoundPrepared,
        _ => ScanStep::Continue,
    }
}

fn finalize_settled_local(
    found_prepared: bool,
    expected_local: &std::collections::HashSet<String>,
    mut settled_rev: Vec<String>,
) -> Option<Vec<String>> {
    if !found_prepared || expected_local.is_empty() {
        return None;
    }
    settled_rev.reverse();
    let mut seen = std::collections::HashSet::with_capacity(expected_local.len());
    let settled: Vec<String> = settled_rev
        .into_iter()
        .filter(|id| expected_local.contains(id) && seen.insert(id.clone()))
        .collect();
    (settled.len() == expected_local.len()).then_some(settled)
}

impl DriverModel {
    pub(super) fn live_replay(&self, reader: &HistorySource<'_>, run: RunId) -> bool {
        run == self.execution.run_id && reader.as_snapshot().is_none()
    }

    pub(super) async fn replay_history_prefetched(
        &self,
        reader: &HistorySource<'_>,
        view: &RunView,
        after: u64,
        prefetched: Option<(u64, &[Arc<RecordedFact>])>,
    ) -> Result<Vec<Arc<RecordedFact>>, RunError> {
        if let Some((p_after, p_facts)) = prefetched
            && after == p_after
        {
            if self.live_replay(reader, view.run) && !p_facts.is_empty() {
                let can_extend = self
                    .replay_cache
                    .history
                    .lock()
                    .unwrap()
                    .as_ref()
                    .and_then(|cache| cache.read(|prefix| prefix.can_extend(after)))
                    .unwrap_or(after == 0);
                if can_extend {
                    self.replay_cache
                        .extend_history(&self.resources, after, p_facts);
                }
            }
            return Ok(p_facts.to_vec());
        }
        self.replay_history(reader, view, after).await
    }

    pub(super) async fn replay_history(
        &self,
        reader: &HistorySource<'_>,
        view: &RunView,
        after: u64,
    ) -> Result<Vec<Arc<RecordedFact>>, RunError> {
        let remaining = view.revision.saturating_sub(after);
        if remaining == 0 {
            return Ok(Vec::new());
        }
        let limit = remaining.min(u64::from(PAGE)) as u32;
        let live = self.live_replay(reader, view.run);
        let can_extend = if live {
            let lookup = self
                .replay_cache
                .history
                .lock()
                .unwrap()
                .as_ref()
                .and_then(|cache| {
                    cache.read(|prefix| {
                        if after < prefix.facts.len() as u64 {
                            let start = after as usize;
                            let end = (start + limit as usize).min(prefix.facts.len());
                            Ok(prefix.facts[start..end].to_vec())
                        } else {
                            Err(prefix.can_extend(after))
                        }
                    })
                });
            match lookup {
                Some(Ok(hit)) => return Ok(hit),
                Some(Err(extendable)) => extendable,
                None => after == 0,
            }
        } else {
            false
        };

        let facts: Vec<_> = reader
            .history(view.run, after, limit)
            .await?
            .into_iter()
            .take_while(|fact| fact.revision <= view.revision)
            .map(Arc::new)
            .collect();
        if can_extend && !facts.is_empty() {
            self.replay_cache
                .extend_history(&self.resources, after, &facts);
        }
        Ok(facts)
    }

    #[cfg(test)]
    pub(in crate::owner) async fn replay_live_history_page(
        &self,
        cut: &maka_agent_facts::history_snapshot::HistoryCut,
        view: &RunView,
        after: u64,
    ) -> Result<Vec<Arc<RecordedFact>>, RunError> {
        self.replay_history(&HistorySource::live(&self.state, cut), view, after)
            .await
    }

    /// Collect settled local tool call IDs for `attempt` in canonical acceptance order.
    /// Scans backward from `view.revision` to `ModelAttemptPrepared` (either from the
    /// live evictable history prefix or via reverse tail pages on cold/evicted paths),
    /// vetoing any unknown local or provider tool outcome.
    pub(super) async fn settled_local_tools_for_attempt(
        &self,
        reader: &HistorySource<'_>,
        view: &RunView,
        attempt: maka_agent_facts::durable::ModelAttemptId,
    ) -> Result<Option<Vec<String>>, RunError> {
        if self.live_replay(reader, view.run) {
            let warm = self
                .replay_cache
                .history
                .lock()
                .unwrap()
                .as_ref()
                .and_then(|cache| {
                    cache.read(|prefix| {
                        if (prefix.facts.len() as u64) < view.revision {
                            return None;
                        }
                        let mut expected_local = std::collections::HashSet::new();
                        let mut settled_rev = Vec::new();
                        let mut found_prepared = false;
                        for fact in prefix.facts[..view.revision as usize].iter().rev() {
                            match scan_attempt_fact_rev(
                                fact,
                                attempt,
                                &mut expected_local,
                                &mut settled_rev,
                            ) {
                                ScanStep::Continue => {}
                                ScanStep::FoundPrepared => {
                                    found_prepared = true;
                                    break;
                                }
                                ScanStep::Veto => return Some(None),
                            }
                        }
                        Some(finalize_settled_local(
                            found_prepared,
                            &expected_local,
                            settled_rev,
                        ))
                    })
                })
                .flatten();
            if let Some(result) = warm {
                return Ok(result);
            }
        }
        let mut expected_local = std::collections::HashSet::new();
        let mut settled_rev = Vec::new();
        let mut found_prepared = false;
        let mut cursor = view.revision;
        while cursor > 0 && !found_prepared {
            let start_after = cursor.saturating_sub(u64::from(PAGE));
            let limit = (cursor - start_after) as u32;
            let page = reader.history(view.run, start_after, limit).await?;
            for fact in page
                .iter()
                .rev()
                .filter(|fact| fact.revision <= cursor && fact.revision > start_after)
            {
                match scan_attempt_fact_rev(fact, attempt, &mut expected_local, &mut settled_rev) {
                    ScanStep::Continue => {}
                    ScanStep::FoundPrepared => {
                        found_prepared = true;
                        break;
                    }
                    ScanStep::Veto => return Ok(None),
                }
            }
            cursor = start_after;
        }
        Ok(finalize_settled_local(
            found_prepared,
            &expected_local,
            settled_rev,
        ))
    }

    pub(super) async fn replay_step(
        &self,
        reader: &HistorySource<'_>,
        run: RunId,
        step: StepId,
    ) -> Result<ReplayStep, RunError> {
        let live = self.live_replay(reader, run);
        if live
            && let Some(purpose) = self
                .replay_cache
                .history
                .lock()
                .unwrap()
                .as_ref()
                .and_then(|cache| cache.read(|prefix| prefix.steps.get(&step).copied()))
                .flatten()
        {
            return Ok(ReplayStep {
                purpose,
                steering: Vec::new(),
                notifications: Vec::new(),
                recovered_cells: Vec::new(),
            });
        }
        let request = reader.request(run, step).await?;
        let (notifications, recovered_cells) = if request.accounting.purpose == ModelPurpose::Main {
            let frozen = self.frozen_input(reader, run, &request).await?;
            (frozen.notifications, frozen.recovered_cells)
        } else {
            (Vec::new(), Vec::new())
        };
        let replay = ReplayStep {
            purpose: request.accounting.purpose,
            steering: request.steering,
            notifications,
            recovered_cells,
        };
        if live
            && replay.steering.is_empty()
            && replay.notifications.is_empty()
            && replay.recovered_cells.is_empty()
        {
            self.replay_cache
                .cache_step_purpose(&self.resources, step, replay.purpose);
        }
        Ok(replay)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::{
        accounting::Outcome,
        durable::{Fact, ModelAttemptId, SCHEMA_VERSION, ToolKey, UnixMillis},
        operation::RecordedOperationResult,
    };
    use maka_plugin_core::{
        composition::InstanceId,
        contract::Transport,
        deployment::DeploymentRef,
        operation::{
            OperationCleanup, OperationOutcome, OperationReply, Receipt, RecoveryContract,
            RecoveryProtocol, RecoveryRef,
        },
    };

    #[test]
    fn replay_cache_accounts_for_json_numbers_and_host_tool_facts() {
        let attempt = ModelAttemptId::new();
        let tool = ToolKey {
            attempt,
            call: "call-1".into(),
        };
        let reference = RecoveryRef {
            source: DeploymentRef {
                state_domain: "a".repeat(64),
                deployment: uuid::Uuid::new_v4(),
                revision: 1,
            },
            namespace: InstanceId(vec![uuid::Uuid::new_v4()]),
            export: "files".into(),
            method: "write".into(),
            operation: uuid::Uuid::new_v4(),
            fingerprint: format!("sha256-{}", "b".repeat(64)),
            contract: RecoveryContract {
                name: "files".into(),
                version: 1,
                transport: Transport::Local,
                digest: format!("sha256-{}", "c".repeat(64)),
            },
            recovery: RecoveryProtocol::JournalV1,
        };
        let facts = [
            Fact::ModelAttemptAdmitted {
                attempt,
                upstream: serde_json::json!({"bytes": 2693, "version": 1}),
            },
            Fact::ModelClosed {
                attempt,
                outcome: Outcome::Success,
                diagnostic: None,
                usage: Default::default(),
                protocol: serde_json::json!({"modelTimeMs": 9}),
            },
            Fact::ToolOriginalBound {
                tool: tool.clone(),
                reference: reference.clone(),
            },
            Fact::OperationObserved {
                tool: tool.clone(),
                reply: OperationReply {
                    reference: reference.clone(),
                    receipt: Receipt::Recorded {
                        outcome: OperationOutcome::Returned {
                            result: RecordedOperationResult::Success {
                                value: serde_json::json!({"round": 42}),
                            },
                        },
                        cleanup: OperationCleanup::Confirmed,
                    },
                },
            },
            Fact::HostToolResultRecorded {
                tool,
                reference,
                result: ContentRef {
                    digest: format!("sha256:{}", "d".repeat(64)),
                    bytes: 128,
                },
                is_error: false,
            },
        ];
        for (i, fact) in facts.into_iter().enumerate() {
            let record = RecordedFact {
                schema_version: SCHEMA_VERSION,
                id: FactId::new(),
                run: RunId::new(),
                revision: i as u64 + 1,
                at: UnixMillis(1),
                fact,
            };
            let bytes = fact_cache_bytes(&record).unwrap_or_else(|| {
                panic!(
                    "fact variant must be accounted in live replay cache: {:?}",
                    record.fact.kind()
                )
            });
            assert!(bytes > 0);
        }
    }

    #[test]
    fn tool_result_accounting_reflects_value_heap_not_json_wire_length() {
        let attempt = ModelAttemptId::new();
        let output = serde_json::Value::Array(vec![serde_json::Value::Bool(true); 256]);
        let record = RecordedFact {
            schema_version: SCHEMA_VERSION,
            id: FactId::new(),
            run: RunId::new(),
            revision: 1,
            at: UnixMillis(1),
            fact: Fact::ModelObserved {
                attempt,
                index: 0,
                part: maka_agent_facts::model::ModelPart::ToolResult {
                    id: "call-1".into(),
                    name: "web_search".into(),
                    output,
                    is_error: false,
                    provider_options: None,
                },
                continuation: None,
            },
        };
        let accounted = fact_cache_bytes(&record).expect("ToolResult should be accounted");
        let wire_len = serde_json::to_vec(&record).unwrap().len();
        assert!(
            accounted >= 256 * size_of::<serde_json::Value>(),
            "accounted {accounted} must reflect Value heap allocation, not wire length {wire_len}"
        );
    }

    #[tokio::test]
    async fn replay_cache_entries_evict_under_blocking_resident_admission() {
        let policy = maka_capabilities::model_preparation::PreparationPolicy {
            staging_bytes: 64 * 1024,
            resident_bytes: 32 * 1024,
            progress_bytes: 64 * 1024,
            work_bytes: 16 * 1024,
        };
        let resources = maka_model::ModelPreparationResources::new(policy).unwrap();
        let cache = ReplayCache::default();
        let attempt = ModelAttemptId::new();
        let facts: Vec<Arc<RecordedFact>> = (1..=8u64)
            .map(|rev| {
                Arc::new(RecordedFact {
                    schema_version: SCHEMA_VERSION,
                    id: FactId::new(),
                    run: RunId::new(),
                    revision: rev,
                    at: UnixMillis(rev as i64),
                    fact: Fact::ModelObserved {
                        attempt,
                        index: rev,
                        part: maka_agent_facts::model::ModelPart::Text {
                            text_kind: maka_agent_facts::model::TextKind::Text,
                            text: "x".repeat(2048).into(),
                            provider_options: None,
                        },
                        continuation: None,
                    },
                })
            })
            .collect();
        cache.extend_history(&resources, 0, &facts);
        assert!(
            cache
                .history
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|entry| entry.is_retained()),
            "history prefix should be retained in idle pool"
        );
        // Request nearly the entire resident pool via blocking admission; idle
        // replay cache must evict instead of deadlocking.
        let staged = resources.reserve_staging(24 * 1024).await.unwrap();
        let active =
            tokio::time::timeout(std::time::Duration::from_secs(2), staged.promote(28 * 1024))
                .await
                .expect("blocking resident promotion must evict replay cache rather than deadlock")
                .unwrap();
        assert!(
            cache
                .history
                .lock()
                .unwrap()
                .as_ref()
                .is_none_or(|entry| !entry.is_retained()),
            "history prefix should have been evicted"
        );
        drop(active);
    }

    #[test]
    fn settled_local_tools_handles_mixed_provider_and_local_calls() {
        let attempt = ModelAttemptId::new();
        let run = RunId::new();
        let make = |revision: u64, fact: Fact| RecordedFact {
            schema_version: SCHEMA_VERSION,
            id: FactId::new(),
            run,
            revision,
            at: UnixMillis(revision as i64),
            fact,
        };
        let facts = [
            make(
                1,
                Fact::ModelAttemptPrepared {
                    step: StepId::new(),
                    attempt,
                },
            ),
            make(
                2,
                Fact::ModelObserved {
                    attempt,
                    index: 0,
                    part: maka_agent_facts::model::ModelPart::ToolCall {
                        call: maka_agent_facts::model::ModelToolCall {
                            id: "prov-1".into(),
                            name: "web_search".into(),
                            input: maka_agent_facts::model::ToolInput::Json(serde_json::json!({})),
                            provider_executed: true,
                            provider_options: None,
                        },
                    },
                    continuation: None,
                },
            ),
            make(
                3,
                Fact::ModelObserved {
                    attempt,
                    index: 1,
                    part: maka_agent_facts::model::ModelPart::ToolCall {
                        call: maka_agent_facts::model::ModelToolCall {
                            id: "local-1".into(),
                            name: "exec".into(),
                            input: maka_agent_facts::model::ToolInput::Json(serde_json::json!({})),
                            provider_executed: false,
                            provider_options: None,
                        },
                    },
                    continuation: None,
                },
            ),
            make(
                4,
                Fact::ToolResultAccepted {
                    tool: ToolKey {
                        attempt,
                        call: "prov-1".into(),
                    },
                    outcome: maka_agent_facts::durable::AcceptedResult::Succeeded,
                    result: ContentRef {
                        digest: format!("sha256:{}", "a".repeat(64)),
                        bytes: 16,
                    },
                },
            ),
            make(
                5,
                Fact::ToolResultAccepted {
                    tool: ToolKey {
                        attempt,
                        call: "local-1".into(),
                    },
                    outcome: maka_agent_facts::durable::AcceptedResult::Succeeded,
                    result: ContentRef {
                        digest: format!("sha256:{}", "b".repeat(64)),
                        bytes: 16,
                    },
                },
            ),
        ];

        let mut expected_local = std::collections::HashSet::new();
        let mut settled_rev = Vec::new();
        let mut found_prepared = false;
        for fact in facts.iter().rev() {
            match scan_attempt_fact_rev(fact, attempt, &mut expected_local, &mut settled_rev) {
                ScanStep::Continue => {}
                ScanStep::FoundPrepared => {
                    found_prepared = true;
                    break;
                }
                ScanStep::Veto => panic!("unexpected veto"),
            }
        }
        assert_eq!(
            finalize_settled_local(found_prepared, &expected_local, settled_rev),
            Some(vec!["local-1".to_string()])
        );
    }
}
