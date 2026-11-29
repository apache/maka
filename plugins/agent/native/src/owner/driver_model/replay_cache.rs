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
const MAX_BYTES: usize = 2 * 1024 * 1024;

pub(super) struct StepPromptPrefix {
    pub run: RunId,
    pub control_version: u64,
    pub source: maka_agent_engine::preparation::RequestSource,
    pub input_ref: ContentRef,
    pub target_digest: String,
    pub supports_vision: bool,
    pub language: maka_agent_facts::language::Language,
    pub system: Option<maka_agent_facts::execution::SystemPrompt>,
    pub previous_checkpoint_id: Option<String>,
    pub recorded: super::recovered::RecordedInputs,
    pub allowed_attempts: std::collections::BTreeSet<maka_agent_facts::durable::ModelAttemptId>,
    pub last_emitted_attempt: Option<maka_agent_facts::durable::ModelAttemptId>,
    pub prompt: maka_agent_engine::preparation::PromptPrefixState,
}

impl StepPromptPrefix {
    pub(super) fn heap_bytes(&self) -> usize {
        let cut_bytes = |cut: &maka_agent_facts::history_snapshot::HistoryCut| {
            cut.session.capacity()
                + cut.digest.capacity()
                + cut.owner.namespace.0.capacity() * size_of::<uuid::Uuid>()
        };
        let system_bytes = self.system.as_ref().map_or(0, |system| {
            system.text.capacity()
                + system.sources.capacity()
                    * size_of::<maka_agent_facts::composition::SourceRevision>()
        });
        size_of::<Self>()
            + self.prompt.heap_bytes()
            + cut_bytes(&self.source.cut)
            + cut_bytes(&self.source.current)
            + self.input_ref.digest.capacity()
            + self.target_digest.capacity()
            + system_bytes
            + self
                .previous_checkpoint_id
                .as_ref()
                .map_or(0, String::capacity)
            + self.recorded.step_purposes.len() * tree_entry_bytes::<StepId, ModelPurpose>()
            + self.recorded.attempt_steps.len()
                * tree_entry_bytes::<maka_agent_facts::durable::ModelAttemptId, StepId>()
            + self.allowed_attempts.len()
                * tree_entry_bytes::<maka_agent_facts::durable::ModelAttemptId, ()>()
            + self.recorded.steering.len() * (tree_entry_bytes::<(RunId, String), ()>() + 64)
            + self.recorded.notifications.len() * tree_entry_bytes::<(RunId, FactId), ()>()
    }
}

pub(super) type ChunkKey = (String, u64);

// Each driver owns a single live Run. The durable history can reconstruct all of
// these entries after a restart. Historical cuts and snapshots use their own reads.
#[derive(Default)]
pub(in crate::owner) struct ReplayCache {
    history: Mutex<HistoryPrefix>,
    outputs: Mutex<ToolOutputs>,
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
}

#[derive(Default)]
struct HistoryPrefix {
    facts: Vec<Arc<RecordedFact>>,
    steps: BTreeMap<StepId, ModelPurpose>,
    bytes: usize,
    full: bool,
}

impl HistoryPrefix {
    fn can_extend(&self, after: u64) -> bool {
        !self.full && after == self.facts.len() as u64
    }

    fn extend(&mut self, facts: &[Arc<RecordedFact>], charges: Vec<usize>) {
        let mut cached = 0;
        for (fact, bytes) in facts.iter().zip(charges) {
            if bytes > MAX_BYTES - self.bytes {
                break;
            }
            self.facts.push(fact.clone());
            self.bytes += bytes;
            cached += 1;
        }
        // The revision indexes directly into this contiguous prefix.
        self.full = cached < facts.len();
    }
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
    bytes: usize,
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
    pub(super) async fn tool_result(
        &self,
        key: Option<(FactId, bool)>,
        project: impl Future<Output = Result<Option<ReplayedTool>, RunError>>,
    ) -> Result<Option<Arc<ReplayedTool>>, RunError> {
        let cached = key.and_then(|key| self.outputs.lock().unwrap().entries.get(&key).cloned());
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
            let mut cache = self.outputs.lock().unwrap();
            if bytes <= MAX_BYTES - cache.bytes
                && let std::collections::btree_map::Entry::Vacant(entry) = cache.entries.entry(key)
            {
                entry.insert(output.clone());
                cache.bytes += bytes;
            }
        }
        Ok(Some(output))
    }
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
        let headroom = if live {
            let prefix = self.replay_cache.history.lock().unwrap();
            if after < prefix.facts.len() as u64 {
                let start = after as usize;
                let end = (start + limit as usize).min(prefix.facts.len());
                return Ok(prefix.facts[start..end].to_vec());
            }
            prefix.can_extend(after).then_some(MAX_BYTES - prefix.bytes)
        } else {
            None
        };

        let facts: Vec<_> = reader
            .history(view.run, after, limit)
            .await?
            .into_iter()
            .take_while(|fact| fact.revision <= view.revision)
            .map(Arc::new)
            .collect();
        if let Some(mut headroom) = headroom {
            let charges = facts
                .iter()
                .map_while(|fact| {
                    let bytes = fact_cache_bytes(fact)?;
                    headroom = headroom.checked_sub(bytes)?;
                    Some(bytes)
                })
                .collect();
            let mut prefix = self.replay_cache.history.lock().unwrap();
            if prefix.can_extend(after) {
                prefix.extend(&facts, charges);
            }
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

    pub(super) async fn replay_step(
        &self,
        reader: &HistorySource<'_>,
        run: RunId,
        step: StepId,
    ) -> Result<ReplayStep, RunError> {
        let live = self.live_replay(reader, run);
        if live && let Some(&purpose) = self.replay_cache.history.lock().unwrap().steps.get(&step) {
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
            let mut cache = self.replay_cache.history.lock().unwrap();
            const STEP_BYTES: usize = tree_entry_bytes::<StepId, ModelPurpose>();
            if STEP_BYTES <= MAX_BYTES - cache.bytes
                && let std::collections::btree_map::Entry::Vacant(entry) = cache.steps.entry(step)
            {
                entry.insert(replay.purpose);
                cache.bytes += STEP_BYTES;
            }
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
        let mut round_bytes = 0usize;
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
            round_bytes += bytes;
        }
        assert!(
            round_bytes * 200 < MAX_BYTES,
            "200 Host-tool rounds ({} B) must fit inside the {MAX_BYTES} B live replay budget",
            round_bytes * 200
        );
    }
}
