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

use super::{
    DriverModel, FrozenCellKnowledge, FrozenNotification, HistorySource, ReplayFrozenFields,
    RunError,
};
use maka_agent_facts::{
    context::ModelPurpose,
    durable::{ContentRef, FactId, RecordedFact, RunId, StepId},
    execution::ThinkingLevel,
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
    pub input_modalities: maka_agent_facts::configuration::InputModalities,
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
            .saturating_add(recorded.seen_tool_calls.iter().fold(0usize, |acc, key| {
                acc.saturating_add(
                    tree_entry_bytes::<maka_agent_facts::durable::ToolKey, ()>()
                        + key.call.capacity(),
                )
            }))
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
            .saturating_add(recorded.cells.values().fold(0usize, |acc, cell| {
                acc.saturating_add(
                    tree_entry_bytes::<maka_agent_facts::cells::CellId, FrozenCellKnowledge>()
                        .saturating_add(
                            cell.children.len()
                                * (tree_entry_bytes::<
                                    uuid::Uuid,
                                    maka_agent_facts::cells::CellChild,
                                >() + 128),
                        ),
                )
            }))
            .saturating_add(recorded.active_cells.values().fold(0usize, |acc, cell| {
                acc.saturating_add(
                    tree_entry_bytes::<
                        maka_agent_facts::cells::CellId,
                        maka_agent_facts::cells::CellView,
                    >()
                    .saturating_add(
                        cell.children.len()
                            * (tree_entry_bytes::<uuid::Uuid, maka_agent_facts::cells::CellChild>(
                            ) + 128),
                    ),
                )
            }))
            .saturating_add(last_mcp_tools.as_ref().map_or(0, |tools| {
                tools
                    .iter()
                    .map(|name| name.capacity() + tree_entry_bytes::<String, ()>())
                    .sum()
            }))
            .saturating_add(pinned.map_or(0, str::len))
    }
}

#[derive(PartialEq, Eq, Hash)]
struct HandoffKey {
    deployment: uuid::Uuid,
    namespace: Vec<uuid::Uuid>,
    session: String,
}

impl HandoffKey {
    fn new(owner: &maka_agent_facts::durable::RunOwner, session: &str) -> Self {
        let maka_agent_facts::durable::RunOwner {
            deployment,
            namespace,
        } = owner;
        Self {
            deployment: *deployment,
            namespace: namespace.0.clone(),
            session: session.to_owned(),
        }
    }
}

pub(super) struct RunHandoff {
    pub prompt: Option<maka_capabilities::model_preparation::ResidentCache<StepPromptPrefix>>,
    pub wire: Option<
        maka_capabilities::model_preparation::ResidentCache<super::wire_prefix::WirePrefixHandoff>,
    >,
}

const HANDOFF_SWEEP_MIN_PUTS: usize = 64;

struct PromptHandoffMap {
    entries: std::collections::HashMap<HandoffKey, RunHandoff>,
    puts_until_sweep: usize,
}

impl Default for PromptHandoffMap {
    fn default() -> Self {
        Self {
            entries: std::collections::HashMap::new(),
            puts_until_sweep: HANDOFF_SWEEP_MIN_PUTS,
        }
    }
}

/// The last prompt and wire prefixes of each finished Run, kept so the next Run
/// of the same session can extend them instead of replaying or re-encoding from
/// the start. Entries are charged to the shared resident pool and evicted by it.
#[derive(Default)]
pub(in crate::owner) struct PromptHandoffs(Mutex<PromptHandoffMap>);

impl PromptHandoffs {
    #[cfg(test)]
    pub(in crate::owner) fn entry_count(&self) -> usize {
        self.0.lock().unwrap().entries.len()
    }

    pub(super) fn put(
        &self,
        mut prompt: Option<maka_capabilities::model_preparation::ResidentCache<StepPromptPrefix>>,
        mut wire: Option<
            maka_capabilities::model_preparation::ResidentCache<
                super::wire_prefix::WirePrefixHandoff,
            >,
        >,
    ) {
        let prompt_key = prompt.as_ref().and_then(|prefix| {
            prefix.read(|prefix| {
                HandoffKey::new(&prefix.source.cut.owner, &prefix.source.cut.session)
            })
        });
        if prompt_key.is_none() {
            prompt = None;
        }
        let wire_key = wire
            .as_ref()
            .and_then(|wire| wire.read(|wire| HandoffKey::new(wire.owner(), wire.session())));
        if wire_key.is_none() {
            wire = None;
        }
        debug_assert!(prompt_key.is_none() || wire_key.is_none() || prompt_key == wire_key);
        let Some(key) = prompt_key.or(wire_key) else {
            return;
        };
        let replaced;
        let mut stale_prompts = Vec::new();
        let mut stale_wires = Vec::new();
        {
            let mut state = self.0.lock().unwrap();
            replaced = state.entries.insert(key, RunHandoff { prompt, wire });
            state.puts_until_sweep = state.puts_until_sweep.saturating_sub(1);
            if state.puts_until_sweep == 0 {
                state.entries.retain(|_, entry| {
                    if entry.prompt.as_ref().is_some_and(|p| !p.is_retained()) {
                        stale_prompts.extend(entry.prompt.take());
                    }
                    if entry.wire.as_ref().is_some_and(|w| !w.is_retained()) {
                        stale_wires.extend(entry.wire.take());
                    }
                    entry.prompt.is_some() || entry.wire.is_some()
                });
                if state.entries.capacity() > 256
                    && state.entries.len() * 4 < state.entries.capacity()
                {
                    let target = state.entries.len() * 2;
                    state.entries.shrink_to(target);
                }
                state.puts_until_sweep = state.entries.len().max(HANDOFF_SWEEP_MIN_PUTS);
            }
        }
        drop(replaced);
        drop(stale_prompts);
        drop(stale_wires);
    }

    pub(super) fn take(
        &self,
        owner: &maka_agent_facts::durable::RunOwner,
        session: &str,
    ) -> Option<RunHandoff> {
        let key = HandoffKey::new(owner, session);
        self.0.lock().unwrap().entries.remove(&key)
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.0.lock().unwrap().entries.len()
    }

    #[cfg(test)]
    pub(super) fn capacity(&self) -> usize {
        self.0.lock().unwrap().entries.capacity()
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
    pub(super) inherited_wire: Mutex<
        Option<
            maka_capabilities::model_preparation::ResidentCache<
                super::wire_prefix::WirePrefixHandoff,
            >,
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
    pub inherited_wire_hits: usize,
    pub inherited_wire_reused_messages: usize,
}

#[cfg(test)]
fn session_prefix_stats_store() -> &'static Mutex<BTreeMap<String, PrefixReuseStats>> {
    static STORE: std::sync::OnceLock<Mutex<BTreeMap<String, PrefixReuseStats>>> =
        std::sync::OnceLock::new();
    STORE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

#[cfg(test)]
pub(super) fn record_session_prefix_stat(session_id: &str, f: impl FnOnce(&mut PrefixReuseStats)) {
    let mut store = session_prefix_stats_store().lock().unwrap();
    f(store.entry(session_id.to_owned()).or_default());
}

#[cfg(test)]
pub(super) fn peek_session_prefix_stats(session_id: &str) -> PrefixReuseStats {
    session_prefix_stats_store()
        .lock()
        .unwrap()
        .get(session_id)
        .cloned()
        .unwrap_or_default()
}

#[cfg(test)]
pub(in crate::owner) fn take_session_prefix_stats(session_id: &str) -> PrefixReuseStats {
    session_prefix_stats_store()
        .lock()
        .unwrap()
        .remove(session_id)
        .unwrap_or_default()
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
    entries:
        BTreeMap<(FactId, maka_agent_facts::configuration::InputModalities), Arc<ReplayedTool>>,
    entries_bytes: usize,
}

#[derive(Clone)]
pub(super) struct ReplayStep {
    pub purpose: ModelPurpose,
    pub steering: Vec<ContentRef>,
    pub notifications: Vec<FrozenNotification>,
    pub recovered_cells: Vec<FrozenCellKnowledge>,
    pub kept_effort: Option<ThinkingLevel>,
    pub producer: Option<(
        String,
        Option<maka_agent_facts::context::CodexRequestProvenance>,
    )>,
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
            + tree_entry_bytes::<
                (FactId, maka_agent_facts::configuration::InputModalities),
                Arc<Self>,
            >()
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
    pub(super) fn has_history(&self) -> bool {
        self.history
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|cache| cache.read(|prefix| !prefix.facts.is_empty()))
            .unwrap_or(false)
    }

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
        key: Option<(FactId, maka_agent_facts::configuration::InputModalities)>,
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
            && after >= p_after
        {
            if after == p_after {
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
            let start = p_facts.partition_point(|fact| fact.revision <= after);
            if start < p_facts.len() {
                return Ok(p_facts[start..].to_vec());
            }
            if after >= view.revision {
                return Ok(Vec::new());
            }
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
                kept_effort: None,
                producer: None,
            });
        }
        let request = reader.request(run, step).await?;
        let frozen = if request.accounting.purpose == ModelPurpose::Main {
            self.replay_frozen_fields(reader, run, &request).await?
        } else {
            ReplayFrozenFields::default()
        };
        let replay = ReplayStep {
            purpose: request.accounting.purpose,
            steering: request.steering,
            notifications: frozen.notifications,
            recovered_cells: frozen.recovered_cells,
            kept_effort: frozen.kept_effort,
            producer: None,
        };
        if live
            && replay.steering.is_empty()
            && replay.notifications.is_empty()
            && replay.recovered_cells.is_empty()
            && replay.kept_effort.is_none()
        {
            self.replay_cache
                .cache_step_purpose(&self.resources, step, replay.purpose);
        }
        Ok(replay)
    }

    pub(super) async fn decode_batched_steps(
        steps: BTreeMap<StepId, maka_agent_state::session_history::RunReplayStep>,
    ) -> Result<BTreeMap<StepId, ReplayStep>, RunError> {
        if steps.is_empty() {
            return Ok(BTreeMap::new());
        }
        tokio::task::spawn_blocking(move || {
            let mut decoded = BTreeMap::new();
            for (step_id, step_data) in steps {
                decoded.insert(step_id, Self::decode_batched_step(&step_data)?);
            }
            Ok(decoded)
        })
        .await
        .map_err(|error| RunError::Internal(format!("replay step decode task failed: {error}")))?
    }

    pub(super) fn decode_batched_step(
        step: &maka_agent_state::session_history::RunReplayStep,
    ) -> Result<ReplayStep, RunError> {
        let frozen = if let Some(bytes) = &step.frozen_bytes {
            Self::decode_replay_frozen_bytes(&step.protocol, step.protocol_version, bytes)?
        } else {
            ReplayFrozenFields::default()
        };
        let producer = if let Some(bytes) = &step.provenance_bytes {
            let evidence: maka_agent_facts::context::RequestContextEvidence =
                serde_json::from_slice(bytes).map_err(RunError::Json)?;
            Some((
                step.model_id.clone(),
                evidence.model_context.and_then(|context| context.codex),
            ))
        } else {
            None
        };
        Ok(ReplayStep {
            purpose: step.purpose,
            steering: step.steering.clone(),
            notifications: frozen.notifications,
            recovered_cells: frozen.recovered_cells,
            kept_effort: frozen.kept_effort,
            producer,
        })
    }
}
