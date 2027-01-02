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

//! Live model capabilities. Frozen request data does not restore credentials or permissions.
use crate::model::{AcceptedModel, Source};
use crate::owner::box_future;
use futures_util::{FutureExt, future::BoxFuture, stream};
use maka_agent_engine::{
    ModelSource, RunError,
    cleanup::Evidence,
    ports::{
        AdmittedModelInput, ModelConnection, ModelObservation, Preparation, PreparedStep,
        RecoveryEvidence,
    },
    preparation::{self, PromptSettings, RequestSource},
};
use maka_agent_facts::{
    composition::{CompositionSurface, RequestComposition, SourceRevision},
    context::{CompactionOptions, ModelOperation, ModelPurpose},
    durable::*,
    execution::SystemPrompt,
    input::{DeliveredMessage, RunInput},
    model::prompt::Message,
};
use maka_agent_state::{ContentBlob, Store, fold::RunView, session_history::SessionHistory};
use maka_event_log::SessionStore;
use maka_model::{ModelExecutor, ModelPreparationResources, ModelRequest, ToolChoiceMode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, panic::AssertUnwindSafe, sync::Arc};
use tokio::sync::mpsc;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

pub(super) mod auxiliary;
mod codex_switch;
mod compacted;
pub(crate) mod history_source;
pub(crate) mod imported;
mod materialize;
mod original;
pub(crate) mod recovered;
pub(crate) mod replay;
mod replay_admission;
mod replay_cache;
pub(super) use replay_admission::{ReplayTarget, append_observed, current_context};
pub(super) use replay_cache::PromptHandoffs;
#[cfg(test)]
pub(super) use replay_cache::take_session_prefix_stats;
mod summary_repair;
#[cfg(test)]
pub(in crate::owner) mod tests;
mod tool_projection;
pub(crate) use tool_projection::imported_tool;
mod wire_prefix;
pub(super) use compacted::CoveredPrefix;
use history_source::HistorySource;
use materialize::FrozenMaterializer;

const PROTOCOL: &str = "maka.native-model-input";
const VERSION: u32 = 2;
const REPLAY_BATCH_BUDGET: usize = 4 * 1024 * 1024;

pub(crate) fn work_facts_text(spec: &RunSpec, delta: DeliveredMessage) -> Result<String, RunError> {
    let Some(origin @ maka_agent_facts::message::MessageOrigin::WorkFactsDelta {}) = delta.origin
    else {
        return Err(RunError::InvalidInput("Invalid work facts origin".into()));
    };
    let mut text = origin.prompt_header(spec.language);
    text.push_str(&delta.content.text);
    Ok(text)
}

#[derive(Debug)]
enum ProjectScanBase {
    Request {
        sequence: u64,
        run: RunId,
        request: Box<RequestSpec>,
    },
    Compacted {
        id: FactId,
        run: RunId,
        baseline: ContentRef,
    },
    Snapshot {
        sequence: u64,
        run: RunId,
    },
}

async fn scan_snapshot_base_plan(
    reader: &HistorySource<'_>,
) -> Result<
    (
        Option<ProjectScanBase>,
        std::collections::BTreeMap<u64, (RunId, u64)>,
        Option<u64>,
    ),
    RunError,
> {
    let mut base = None;
    let mut order = std::collections::BTreeMap::<u64, (RunId, u64)>::new();
    let mut before = None;
    let mut min_seen = None;
    'scan: loop {
        let (items, next) = reader.previous_page(before, 256).await?;
        for item in items.into_iter().rev() {
            min_seen = Some(item.sequence);
            order
                .entry(item.admission_sequence)
                .or_insert((item.recorded.run, item.recorded.revision));
            match &item.recorded.fact {
                Fact::RunAdmitted { .. } => {
                    let source = reader.run_source(item.recorded.run).await?;
                    if !matches!(source.spec.origin, RunOrigin::Local) {
                        if !matches!(source.spec.backend, BackendSpec::Historical {}) {
                            return Err(unsupported("historical-installation-backend"));
                        }
                        base = Some(ProjectScanBase::Snapshot {
                            sequence: item.sequence,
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
                        base = Some(ProjectScanBase::Request {
                            sequence: item.sequence,
                            run: item.recorded.run,
                            request: Box::new(request),
                        });
                        break 'scan;
                    }
                }
                Fact::ContextCompacted { baseline } => {
                    base = Some(ProjectScanBase::Compacted {
                        id: item.recorded.id,
                        run: item.recorded.run,
                        baseline: baseline.clone(),
                    });
                    break 'scan;
                }
                _ => {}
            }
        }
        let Some(next) = next else {
            break;
        };
        before = Some(next);
    }
    Ok((base, order, min_seen))
}

pub(in crate::owner) fn validate_native_compaction_producer(
    enabled: bool,
    context: Option<&maka_agent_facts::context::ModelRequestContext>,
) -> Result<(), RunError> {
    if enabled && context.and_then(|context| context.codex.as_ref()).is_none() {
        return Err(RunError::InvalidInput(
            "native compaction requires ChatGPT producer provenance".into(),
        ));
    }
    Ok(())
}

pub(super) struct DriverModel {
    pub memory: Option<Arc<maka_agent_facts::memory::MemoryProjection>>,
    pub compacted_memory: std::sync::Mutex<
        Option<(
            String,
            Option<Arc<maka_agent_facts::memory::MemoryProjection>>,
        )>,
    >,
    pub allow_memory_replay: bool,
    pub exclude_memory_tools: bool,
    pub state: Store,
    pub history: SessionHistory,
    pub log: Arc<SessionStore>,
    pub source: Arc<Source>,
    pub executor: ModelExecutor,
    pub resources: ModelPreparationResources,
    pub execution: ExecutionIdentity,
    pub cancellation: CancellationToken,
    pub activation_stop: CancellationToken,
    pub cleanup: Evidence,
    pub workers: TaskTracker,
    pub original_cleanup: original::OriginalModelCleanup,
    pub conversation: Arc<std::sync::Mutex<Option<maka_model::Conversation>>>,
    pub replay_cache: replay_cache::ReplayCache,
    pub handoffs: Arc<PromptHandoffs>,
    pub video_view_enabled: bool,
    pub include_user_message_ids: bool,
    pub preview:
        tokio::sync::watch::Sender<Option<Arc<maka_agent_facts::model::assembly::AttemptCut>>>,
}

#[derive(Clone, Copy)]
pub(super) enum PrepareStepFor {
    Publication,
    Dispatch,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReplayFrozenFields {
    #[serde(default)]
    notifications: Vec<FrozenNotification>,
    #[serde(default)]
    recovered_cells: Vec<FrozenCellKnowledge>,
}

#[derive(Default)]
struct ReplayedTail {
    cells: Vec<FrozenCellKnowledge>,
    compaction_request: Option<ToolKey>,
    last_emitted_attempt: Option<ModelAttemptId>,
    has_steering: bool,
}
struct RestoredPromptPrefix {
    builder: preparation::PromptBuilder,
    system: Option<SystemPrompt>,
    previous_checkpoint_id: Option<String>,
    covered_through: u64,
    prev_revision: u64,
    recorded: recovered::RecordedInputs,
    last_emitted_attempt: Option<ModelAttemptId>,
    allowed_attempts: std::collections::BTreeSet<ModelAttemptId>,
    last_mcp_tools: LastMcpTools,
}

struct InheritedHistory {
    builder: preparation::PromptBuilder,
    previous_checkpoint_id: Option<String>,
    last_mcp_tools: LastMcpTools,
}

type PreloadedContents = Arc<BTreeMap<ContentRef, Arc<[u8]>>>;

struct CompactedTailState {
    baseline: ContentRef,
    covered_through: u64,
    revision: u64,
    recorded: recovered::RecordedInputs,
    allowed_attempts: std::collections::BTreeSet<ModelAttemptId>,
}
type LastMcpTools = Option<std::collections::BTreeSet<String>>;
type ProjectedHistory = (
    Option<String>,
    ReplayedTail,
    LastMcpTools,
    Option<CompactedTailState>,
);
type TailReplayOutcome = (
    ReplayedTail,
    recovered::RecordedInputs,
    std::collections::BTreeSet<ModelAttemptId>,
);

fn dynamic_context_section(view: &RunView) -> String {
    format!(
        "{}\n{}",
        maka_agent_facts::i18n::session::context_data_heading(view.spec.language),
        json!({"cwd": view.spec.workspace, "sessionId": view.spec.session_id})
    )
}

fn render_system_text(system: Option<&str>, view: &RunView) -> String {
    let mut rendered = system.unwrap_or_default().to_owned();
    if !rendered.is_empty() {
        rendered.push_str("\n\n");
    }
    rendered.push_str(&dynamic_context_section(view));
    rendered
}

fn select_step_effort(
    requested: Option<maka_agent_facts::execution::ThinkingLevel>,
    ephemeral_effort: bool,
    (provider_kind, model_options): (
        &maka_agent_facts::model::request::ProviderKind,
        &serde_json::Value,
    ),
    accepted_thinking_level: Option<maka_agent_facts::execution::ThinkingLevel>,
    supported_levels: &[maka_agent_facts::execution::ThinkingLevel],
    eligible_for_turn: impl FnOnce() -> bool,
    build_signals: impl FnOnce() -> super::decisions::effort::StepEscalationSignals,
) -> Option<(
    maka_agent_facts::execution::ThinkingLevel,
    maka_model::prompt::Message,
)> {
    if !ephemeral_effort {
        return None;
    }
    let requested = requested?;
    let anchor = maka_model::reasoning::anchor_thinking_level(provider_kind, model_options)
        .or(accepted_thinking_level);
    if anchor == Some(maka_agent_facts::execution::ThinkingLevel::Off) {
        return None;
    }
    if !super::decisions::effort::has_multiple_active_levels(supported_levels) {
        return None;
    }
    if !eligible_for_turn() {
        return None;
    }
    let level = super::decisions::effort::resolve_step_effort(
        requested,
        anchor,
        supported_levels,
        build_signals(),
    )?;
    let directive =
        maka_model::reasoning::ephemeral_effort_directive(provider_kind, model_options, level)?;
    Some((level, directive))
}

fn native_compaction(
    options: &CompactionOptions,
    model: &maka_agent_engine::PreparedModel,
) -> bool {
    // A checkpoint handed to another backend must be readable without its producer.
    model.provider.capabilities.native_compaction == Some(true) && options.resume_model.is_none()
}

struct PrefetchedMainStep {
    current: maka_agent_state::session_history::HistoryCut,
    cut: maka_agent_state::session_history::HistoryCut,
    has_risk_adjudication: bool,
    prev_prefix: Option<(
        replay_cache::StepPromptPrefix,
        tokio::sync::OwnedSemaphorePermit,
    )>,
    prev_cut_matches: bool,
    delta_after: u64,
    delta_facts: Vec<Arc<RecordedFact>>,
}

struct ProjectedStepInput<'a> {
    system: Option<SystemPrompt>,
    messages: preparation::PromptBuilder,
    source_evidence: RequestSource,
    reader: HistorySource<'a>,
    previous_checkpoint_id: Option<String>,
    tail: ReplayedTail,
    summary_options: CompactionOptions,
}

pub(super) struct PreparedContinuation {
    pub source: maka_agent_facts::continuation::RunBoundary,
    pub base: maka_agent_facts::continuation::SessionBase,
    pub replay: maka_agent_facts::continuation::ReplayEvidence,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct FrozenInput {
    pub(crate) continuing: Option<AcceptedModel>,
    pub(crate) accepted: AcceptedModel,
    pub(crate) adapter: SourceRevision,
    pub(crate) item_acceptance: bool,
    pub(crate) route_identity: String,
    pub(crate) operation: ModelOperation,
    pub(crate) language: maka_agent_facts::language::Language,
    pub(crate) prompt: ContentRef,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) prompt_chunks: Vec<ContentRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) prompt_media: Vec<ContentRef>,
    pub(crate) layout: preparation::FrozenPromptLayout,
    covered_prefix: Option<CoveredPrefix>,
    pub(crate) normalization: Option<maka_model::ProviderKind>,
    pub(crate) wire: FrozenWire,
    pub(crate) notifications: Vec<FrozenNotification>,
    pub(crate) recovered_cells: Vec<FrozenCellKnowledge>,
    #[serde(skip)]
    pub(crate) instructions: Option<String>,
    #[serde(skip)]
    pub(crate) system: Option<SystemPrompt>,
    pub(crate) tool_choice: ToolChoiceMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) instructions_text: Option<ContentRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) system_text: Option<FrozenSystem>,
}

/// Each Step repeats the same system text; storing it as content keeps one copy.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct FrozenSystem {
    pub(crate) text: ContentRef,
    pub(crate) policy_revision: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) sources: Vec<SourceRevision>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct FrozenNotification {
    pub(crate) cell: maka_agent_facts::cells::CellId,
    pub(crate) id: FactId,
    pub(crate) through: u64,
    pub(crate) content: ContentRef,
    pub(crate) dependencies: Vec<ContentRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) knowledge: Option<FrozenCellKnowledge>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct FrozenCellKnowledge {
    pub(crate) cell: maka_agent_facts::cells::CellId,
    pub(crate) through: u64,
    pub(crate) children: std::collections::BTreeMap<uuid::Uuid, maka_agent_facts::cells::CellChild>,
}
impl FrozenCellKnowledge {
    fn capture(view: &RunView, cell: maka_agent_facts::cells::CellId) -> Result<Self, RunError> {
        let source = view.cells.get(&cell).ok_or_else(|| {
            RunError::ReconciliationRequired(
                "Cell knowledge is absent from the selected canonical head".into(),
            )
        })?;
        Ok(Self {
            cell,
            through: view.revision,
            children: source.children.clone(),
        })
    }
    fn content_refs(&self) -> Vec<ContentRef> {
        let mut refs = Vec::new();
        for child in self.children.values() {
            refs.push(child.input.clone());
            for result in [&child.local_result, &child.provider_result]
                .into_iter()
                .flatten()
            {
                refs.push(result.result.clone());
            }
        }
        refs
    }
}
impl FrozenInput {
    async fn restore_prompt(
        &self,
        io: preparation::PreparationIo,
        resources: ModelPreparationResources,
        source: preparation::ContentSource<'_>,
        run: RunId,
        cancellation: &CancellationToken,
    ) -> Result<maka_agent_engine::prepared_prompt::PreparedPrompt, RunError> {
        preparation::restore_prompt_from(
            io,
            resources,
            source,
            run,
            &self.prompt,
            &self.prompt_chunks,
            &self.prompt_media,
            &self.layout,
            cancellation,
        )
        .await
    }
    fn content_refs(&self) -> Vec<ContentRef> {
        let mut refs = if self.prompt_chunks.is_empty() {
            vec![self.prompt.clone()]
        } else {
            self.prompt_chunks.clone()
        };
        for reference in &self.prompt_media {
            if !refs.contains(reference) {
                refs.push(reference.clone());
            }
        }
        for notice in &self.notifications {
            for reference in &notice.dependencies {
                if !refs.contains(reference) {
                    refs.push(reference.clone());
                }
            }
        }
        for cell in &self.recovered_cells {
            for reference in cell.content_refs() {
                if !refs.contains(&reference) {
                    refs.push(reference);
                }
            }
        }
        for reference in self.text_refs() {
            if !refs.contains(&reference) {
                refs.push(reference);
            }
        }
        refs
    }

    fn text_refs(&self) -> Vec<ContentRef> {
        let mut refs: Vec<ContentRef> = self.instructions_text.iter().cloned().collect();
        if let Some(system) = &self.system_text
            && !refs.contains(&system.text)
        {
            refs.push(system.text.clone());
        }
        refs
    }

    /// Serialize with the system text moved into shared content blobs.
    fn seal(&mut self) -> Result<(ContentBlob, Vec<ContentBlob>), RunError> {
        let (bytes, texts) = self.seal_bytes()?;
        Ok((ContentBlob::new(bytes), texts))
    }

    fn seal_bytes(&mut self) -> Result<(Vec<u8>, Vec<ContentBlob>), RunError> {
        let mut texts = Vec::new();
        self.instructions_text = self
            .instructions
            .as_deref()
            .map(|text| shared_text(text, &mut texts))
            .transpose()?;
        self.system_text = self
            .system
            .as_ref()
            .map(|system| {
                Ok::<_, RunError>(FrozenSystem {
                    text: shared_text(&system.text, &mut texts)?,
                    policy_revision: system.policy_revision,
                    sources: system.sources.clone(),
                })
            })
            .transpose()?;
        Ok((serde_json::to_vec(self).map_err(RunError::Json)?, texts))
    }

    /// Restore the system text of a sealed record from its resolved content.
    fn hydrate(&mut self, texts: &[(ContentRef, String)]) -> Result<(), RunError> {
        let text = |reference: &ContentRef| {
            texts
                .iter()
                .find(|(resolved, _)| resolved == reference)
                .map(|(_, text)| text.clone())
                .ok_or_else(|| unsupported("frozen-input-system-text"))
        };
        self.instructions = self.instructions_text.as_ref().map(text).transpose()?;
        self.system = self
            .system_text
            .as_ref()
            .map(|system| {
                Ok::<_, RunError>(SystemPrompt {
                    text: text(&system.text)?,
                    policy_revision: system.policy_revision,
                    sources: system.sources.clone(),
                })
            })
            .transpose()?;
        Ok(())
    }
}

async fn hydrate_frozen_input<F, Fut>(
    mut frozen: FrozenInput,
    mut load: F,
) -> Result<FrozenInput, RunError>
where
    F: FnMut(ContentRef) -> Fut,
    Fut: std::future::Future<Output = Result<String, RunError>>,
{
    let mut texts = Vec::new();
    for reference in frozen.text_refs() {
        let text = load(reference.clone()).await?;
        texts.push((reference, text));
    }
    frozen.hydrate(&texts)?;
    Ok(frozen)
}

fn shared_text(text: &str, blobs: &mut Vec<ContentBlob>) -> Result<ContentRef, RunError> {
    let blob = ContentBlob::json(&text)?;
    let reference = blob.reference().clone();
    if !blobs
        .iter()
        .any(|existing| existing.reference() == &reference)
    {
        blobs.push(blob);
    }
    Ok(reference)
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct FrozenWire {
    pub(crate) format: maka_model::prompt::WireFormat,
    pub(crate) codec: String,
    pub(crate) identity: String,
}
impl FrozenWire {
    fn capture(prompt: &maka_model::prompt::Prompt) -> Result<Self, RunError> {
        [
            maka_model::prompt::WireFormat::ChatCompletions,
            maka_model::prompt::WireFormat::Responses,
            maka_model::prompt::WireFormat::Anthropic,
        ]
        .into_iter()
        .find_map(|format| prompt.wire(format))
        .map(|wire| Self {
            format: wire.format,
            codec: wire.codec.to_string(),
            identity: wire.identity.to_string(),
        })
        .ok_or_else(|| RunError::Internal("frozen input lacks prepared wire".into()))
    }
    fn validate(&self, prompt: &maka_model::prompt::Prompt) -> Result<(), RunError> {
        let wire = prompt
            .wire(self.format)
            .ok_or_else(|| unsupported("frozen-wire-format"))?;
        if wire.codec.as_ref() != self.codec || wire.identity.as_ref() != self.identity {
            return Err(unsupported("frozen-wire-signature"));
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PrefixProof {
    run: RunId,
    attempt: ModelAttemptId,
    request: ContentRef,
    adapter: SourceRevision,
    items: u64,
    digest: String,
    basis: PrefixBasis,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum PrefixBasis {
    ProviderFailure {
        failure: maka_model::ProviderFailure,
    },
    ClosedItems {
        contract: ContentRef,
    },
}

pub(super) struct PreparedStepLaunch {
    step: StepId,
    request_ref: ContentRef,
    surface_ref: ContentRef,
    provenance_ref: ContentRef,
    recovery_ref: ContentRef,
    frozen: FrozenInput,
    recovery: FrozenRecovery,
    surface: CompositionSurface,
    provenance: Value,
    tool_contracts: std::collections::BTreeMap<String, String>,
    tool_context: maka_agent_facts::tools::ModelToolContext,
    config: maka_agent_api::session::ResolvedConfiguration,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FrozenRecovery {
    protocol: String,
    version: u32,
    request: ContentRef,
    adapter: SourceRevision,
    contract: Option<maka_agent_ports::model::RecoveryContract>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ItemContinuation {
    protocol: String,
    version: u32,
    run: RunId,
    attempt: ModelAttemptId,
    contract: ContentRef,
    index: u64,
    part_digest: String,
    cursor: Value,
}

impl DriverModel {
    pub(super) fn media_projection(
        &self,
        modalities: maka_agent_facts::configuration::InputModalities,
    ) -> preparation::MediaProjection {
        preparation::MediaProjection::new(
            modalities,
            self.video_view_enabled && !modalities.video && modalities.image,
        )
    }

    async fn summary_instruction(
        &self,
        view: &RunView,
        native: bool,
        focus: Option<&str>,
    ) -> Result<Option<Arc<String>>, RunError> {
        let mut instruction = if native {
            String::new()
        } else {
            match &view.spec.compaction_prompt {
                Some(reference) => self.decode::<String>(view.run, reference).await?,
                None => {
                    maka_agent_facts::context::default_compaction_prompt(view.spec.language).into()
                }
            }
        };
        if let Some(focus) = focus.map(str::trim).filter(|s| !s.is_empty()) {
            if !instruction.is_empty() {
                instruction.push_str("\n\n");
            }
            instruction.push_str("For this checkpoint, prioritize retaining the following:\n");
            instruction.push_str(focus);
        }
        Ok((!instruction.is_empty()).then(|| Arc::new(instruction)))
    }

    /// Cuts a summary input to `budget` estimated tokens; a native compaction passes none.
    async fn prepare_summary_input(
        &self,
        prompt: &mut maka_agent_engine::prepared_prompt::PreparedPrompt,
        model: &maka_agent_engine::PreparedModel,
        language: maka_agent_facts::language::Language,
        budget: Option<u64>,
    ) -> Result<(), RunError> {
        if let Some(budget) = budget {
            *prompt = maka_agent_engine::context_input::fit_prepared_summary(
                prompt,
                budget,
                language,
                &self.cancellation,
            )
            .await?;
        }
        prompt
            .prepare_media(&model.provider, &self.cancellation)
            .await
    }

    pub(super) fn prepare_step<'a>(
        &'a self,
        view: &'a RunView,
        mode: Preparation,
        driver: &'a super::driver::NativeDriver,
        target: PrepareStepFor,
    ) -> BoxFuture<'a, Result<PreparedStep, RunError>> {
        if self.execution.run_id != view.run || self.log.id() != view.spec.session_id {
            return futures_util::future::ready(Err(RunError::InvalidInput(
                "model capability belongs to another execution".into(),
            )))
            .boxed();
        }
        match mode {
            Preparation::SummaryRepair { attempt } => self
                .prepare_frozen_summary(view, summary_repair::FrozenSummary::Repair(attempt))
                .boxed(),
            Preparation::ContextOverflow { attempt } => self
                .prepare_frozen_summary(view, summary_repair::FrozenSummary::Overflow(attempt))
                .boxed(),
            Preparation::CompactionFallback { main, summary }
            | Preparation::CompactionDeferred { main, summary } => async move {
                let prepared = self
                    .prepare_compaction_fallback(view, main, summary)
                    .await?;
                driver
                    .reuse_step_tools(view, main, prepared.request.step)
                    .await?;
                Ok(prepared)
            }
            .boxed(),
            Preparation::AdoptCompaction(adoption) => async move {
                self.prepare_compacted_main(view, adoption.origin.attempt, Some(&adoption), driver)
                    .await
            }
            .boxed(),
            Preparation::AfterCompaction { attempt } => async move {
                let request = self
                    .state
                    .request(
                        view.run,
                        self.state.model_attempt(view.run, attempt).await?.step,
                    )
                    .await?;
                let evidence: maka_agent_facts::context::RequestContextEvidence =
                    self.decode(view.run, &request.provenance).await?;
                if evidence.codex_preflight.is_some() {
                    self.prepare_main_step(
                        view,
                        Preparation::AfterCompaction { attempt },
                        driver,
                        target,
                    )
                    .await
                } else {
                    self.prepare_compacted_main(view, attempt, None, driver)
                        .await
                }
            }
            .boxed(),
            mode => self.prepare_main_step(view, mode, driver, target).boxed(),
        }
    }

    async fn cached_run_input(&self, view: &RunView) -> Result<Arc<RunInput>, RunError> {
        if view.run == self.execution.run_id
            && let Some((reference, input)) = self.replay_cache.spec_input.lock().unwrap().as_ref()
            && reference == &view.spec.input
        {
            return Ok(input.clone());
        }
        let input: Arc<RunInput> = Arc::new(self.decode(view.run, &view.spec.input).await?);
        if view.run == self.execution.run_id {
            *self.replay_cache.spec_input.lock().unwrap() =
                Some((view.spec.input.clone(), input.clone()));
        }
        Ok(input)
    }

    async fn cached_spec_system(&self, view: &RunView) -> Result<Option<SystemPrompt>, RunError> {
        if view.run == self.execution.run_id
            && let Some((reference, system)) =
                self.replay_cache.spec_system.lock().unwrap().as_ref()
            && reference == &view.spec.system_prompt
        {
            return Ok(system.clone());
        }
        let system: Option<SystemPrompt> = self.decode(view.run, &view.spec.system_prompt).await?;
        if view.run == self.execution.run_id {
            *self.replay_cache.spec_system.lock().unwrap() =
                Some((view.spec.system_prompt.clone(), system.clone()));
        }
        Ok(system)
    }

    async fn prepare_main_step(
        &self,
        view: &RunView,
        mode: Preparation,
        driver: &super::driver::NativeDriver,
        target: PrepareStepFor,
    ) -> Result<PreparedStep, RunError> {
        let input = self.cached_run_input(view).await?;
        if matches!(input.as_ref(), RunInput::HistorySource { .. }) {
            return Err(unsupported("history-source-is-not-a-model-request"));
        }
        if let Preparation::Prefix { attempt, proof } = &mode {
            self.validate_prefix(view, *attempt, proof).await?;
        }
        let mut summary = matches!(mode, Preparation::Summary)
            || matches!(input.as_ref(), RunInput::ContextCompact { .. });
        let model = tokio::select! {
            biased;
            _ = self.cancellation.cancelled() => return Err(RunError::Cancelled),
            result = self.source.capture() => result?,
        };
        let switch = self.switch_plan(view, &mode, &model).await?;
        summary |= switch.is_some();
        if !summary
            && view.run == self.execution.run_id
            && let Some((prev_step, digests)) =
                self.replay_cache.pending_chunks.lock().unwrap().take()
            && view.steps.contains_key(&prev_step)
        {
            let mut committed = self.replay_cache.committed_chunks.lock().unwrap();
            for key in digests {
                if committed.len() >= 2048 {
                    break;
                }
                committed.insert(key);
            }
        }
        let previous = switch.as_ref().and_then(|plan| plan.previous.as_ref());
        let source = previous.map_or(self.source.as_ref(), |(source, _)| source);
        let model = previous.map_or(&model, |(_, model)| model);
        let preflight = switch.as_ref().map(|plan| &plan.evidence);
        let (definitions, catalog, bound_config) = if summary {
            (Vec::new(), None, None)
        } else {
            let bound = driver.bind_step_tools(view, model, false).await?;
            (bound.definitions, Some(bound.catalog), Some(bound.config))
        };
        let definitions: Vec<_> = definitions.into_iter().map(Arc::new).collect();
        let queue = self.state.queue();
        let (mut cut, notifications, prefetched_step, prefetched_calibration) = if !summary
            && view.run == self.execution.run_id
            && !matches!(input.as_ref(), RunInput::Continuation { .. })
            && view.replans.is_empty()
        {
            let candidate_prefix = if preflight.is_none()
                && !matches!(mode, Preparation::Prefix { .. })
                && view.terminal.is_none()
                && view.external.is_none()
            {
                self.replay_cache
                    .prompt_prefix
                    .lock()
                    .unwrap()
                    .take()
                    .and_then(|cached| cached.take())
            } else {
                None
            };
            let prev_check = candidate_prefix.as_ref().and_then(|(prev, _)| {
                (prev.run == view.run
                    && prev.control_version == view.control_version
                    && prev.input_ref == view.spec.input
                    && prev.baseline == view.baseline
                    && prev.source.current_revision <= view.revision)
                    .then(|| (prev.source.current.clone(), prev.source.current_revision))
            });
            let history = self
                .state
                .session_history(view.spec.owner.clone(), view.spec.session_id.clone());
            let snapshot = history
                .prepare_step_snapshot(view.run, view.revision, prev_check)
                .await?;
            let prefetched = PrefetchedMainStep {
                current: snapshot.current,
                cut: snapshot.cut,
                has_risk_adjudication: snapshot.has_risk_adjudication,
                prev_prefix: candidate_prefix,
                prev_cut_matches: snapshot.prev_cut_matches,
                delta_after: snapshot.delta_after,
                delta_facts: snapshot.delta_facts.into_iter().map(Arc::new).collect(),
            };
            (
                Some(snapshot.steering),
                snapshot.notifications,
                Some(prefetched),
                snapshot.calibration,
            )
        } else {
            let cut = if summary {
                None
            } else {
                Some(
                    queue
                        .steering(view.spec.session_id.clone(), view.run)
                        .await?,
                )
            };
            let notifications = if summary {
                Vec::new()
            } else {
                self.state
                    .cells()
                    .notifications(view.run, None, 128)
                    .await?
            };
            (cut, notifications, None, None)
        };
        let prefix_attempt = match &mode {
            Preparation::Prefix { attempt, .. }
                if !view.model_steered(*attempt)
                    && cut.as_ref().is_none_or(|cut| cut.entries.is_empty())
                    && notifications.is_empty() =>
            {
                Some(*attempt)
            }
            _ => None,
        };
        let ProjectedStepInput {
            mut system,
            mut messages,
            source_evidence,
            reader,
            previous_checkpoint_id,
            summary_options,
            tail:
                ReplayedTail {
                    cells: recovered_cells,
                    compaction_request,
                    last_emitted_attempt,
                    has_steering: prior_steering,
                },
        } = self
            .project_step_input(
                view,
                &input,
                model,
                summary,
                prefix_attempt,
                preflight.is_some(),
                prefetched_step,
            )
            .await?;
        let reader = &reader;
        let (
            steering_refs,
            steering_contents,
            steering_evidence,
            steering,
            steering_thinking_level,
            notification_sources,
        ) = box_future(|| async {
            let delivery = if let Some(cut) = &mut cut {
                driver
                    .owner
                    .prepare_steering_delivery(&view.spec.session_id, cut)
                    .await
                    .map_err(RunError::InvalidInput)?
            } else {
                None
            };
            let mut steering_refs = Vec::new();
            let mut steering_contents = Vec::new();
            let mut steering_evidence = Vec::new();
            let mut steering_efforts = maka_agent_facts::message::ThinkingLevelBatch::default();
            for entry in cut.as_ref().into_iter().flat_map(|cut| &cut.entries) {
                let request = &entry.request;
                if request.spec.workspace != view.spec.workspace
                    || request.spec.permission_basis != view.spec.permission_basis
                {
                    return Err(RunError::InvalidInput(
                        "steering workspace basis changed".into(),
                    ));
                }
                let source_bytes = super::steering::steering_content(
                    &queue,
                    request,
                    &request.source,
                    delivery.as_deref(),
                )
                .await?;
                let input_bytes = super::steering::steering_content(
                    &queue,
                    request,
                    &request.spec.input,
                    delivery.as_deref(),
                )
                .await?;
                let resource_bytes = queue
                    .content(
                        view.spec.session_id.clone(),
                        request.id.clone(),
                        request.resources.clone(),
                    )
                    .await?;
                let source: maka_agent_facts::message::RootSourceMessage =
                    serde_json::from_slice(&source_bytes).map_err(RunError::Json)?;
                source
                    .validate()
                    .map_err(|error| RunError::InvalidInput(error.into()))?;
                let steering_input: RunInput =
                    serde_json::from_slice(&input_bytes).map_err(RunError::Json)?;
                let RunInput::Message { content, .. } = &steering_input else {
                    return Err(RunError::InvalidInput(
                        "steering is not message input".into(),
                    ));
                };
                if content != &source.message.content {
                    return Err(RunError::InvalidInput(
                        "steering input and original source differ".into(),
                    ));
                }
                let resources: Value =
                    serde_json::from_slice(&resource_bytes).map_err(RunError::Json)?;
                if resources["attachments"]
                    != serde_json::to_value(&content.attachments).map_err(RunError::Json)?
                {
                    return Err(RunError::InvalidInput(
                        "steering immutable resources differ from input".into(),
                    ));
                }
                messages
                    .append(
                        preparation::project_input(
                            &self.state.artifacts(),
                            &maka_agent_state::artifacts::SessionScope {
                                owner: view.spec.owner.clone(),
                                session: view.spec.session_id.clone(),
                            },
                            content,
                            view.spec.language,
                            self.media_projection(model.input_modalities()),
                            true,
                            source.message.origin.as_ref(),
                            (self.include_user_message_ids && source.message.origin.is_none())
                                .then_some(source.message.message_id.as_str()),
                            &self.resources,
                            &self.cancellation,
                        )
                        .await?,
                    )
                    .await?;
                steering_efforts.push(
                    content
                        .turn_recommendations
                        .as_ref()
                        .and_then(|rec| rec.thinking_level),
                );
                merge_skill(&mut system, content)?;
                steering_evidence.push(json!({"input": steering_input, "resources": resources}));
                steering_refs.push(request.source.clone());
                steering_contents.push(ContentBlob::new(source_bytes));
            }
            let steering_thinking_level = steering_efforts.finish();
            let steering = cut
                .as_ref()
                .filter(|cut| !cut.entries.is_empty())
                .map(|cut| maka_agent_state::queue::Consume {
                    session: view.spec.session_id.clone(),
                    expected_revision: cut.revision,
                    requests: cut
                        .entries
                        .iter()
                        .map(|entry| entry.request.id.clone())
                        .collect(),
                })
                .map(|cut| maka_agent_state::queue::SteeringAdmission::Model {
                    cut,
                    update: delivery.map(|d| d as Arc<dyn maka_agent_state::queue::SteeringUpdate>),
                });
            let notification_through = view.revision;
            let mut notification_sources = Vec::with_capacity(notifications.len());
            let mut seen_knowledge_cells = std::collections::BTreeSet::new();
            for notice in &notifications {
                // Project each cell's child graph once per step cut instead of repeating up to 256 KiB per notice.
                let knowledge = seen_knowledge_cells
                    .insert(notice.cell)
                    .then(|| FrozenCellKnowledge::capture(view, notice.cell))
                    .transpose()?;
                let dependencies = self
                    .append_notification(
                        reader,
                        view,
                        notification_through,
                        notice,
                        knowledge.as_ref(),
                        model.input_modalities(),
                        &mut messages,
                    )
                    .await?;
                notification_sources.push(FrozenNotification {
                    cell: notice.cell,
                    id: notice.id,
                    through: notification_through,
                    content: notice.content.clone(),
                    dependencies,
                    knowledge,
                });
            }
            Ok::<_, RunError>((
                steering_refs,
                steering_contents,
                steering_evidence,
                steering,
                steering_thinking_level,
                notification_sources,
            ))
        })
        .await?;
        let is_baka_main_turn = !summary
            && driver.owner.settings.baka
            && driver.owner.baka.is(&view.spec.session_id)
            && !definitions.is_empty();
        if matches!(mode, Preparation::ResumeFromHistory) {
            if let Some(reason) = view
                .retry_pending
                .and_then(|attempt| view.attempts.get(&attempt))
                .and_then(withheld)
            {
                messages
                    .append(maka_model::prompt::Message::user(withheld_note(
                        view.spec.language,
                        &reason,
                    )))
                    .await?;
            } else {
                append_continuation_cue(view.spec.language, &mut messages).await?;
            }
        } else if !summary && let Preparation::ToolContinuation { attempt } = mode {
            let truncated_without_tools = view.attempts.get(&attempt).is_some_and(|state| {
                !state.has_tools
                    && state.closed.as_ref().is_some_and(|closed| {
                        closed.outcome == maka_agent_facts::accounting::Outcome::Success
                            && serde_json::from_value::<
                                maka_agent_facts::context::ModelClosureProtocol,
                            >(closed.protocol.clone())
                            .is_ok_and(|protocol| {
                                protocol.summary.is_none()
                                    && protocol.compaction.is_none()
                                    && protocol.finish_reason
                                        == maka_agent_facts::model::ModelFinishReason::Length
                            })
                    })
            });
            if truncated_without_tools && last_emitted_attempt != Some(attempt) {
                messages
                    .append(maka_model::prompt::Message::user(
                        length_limit_no_output_cue(view.spec.language),
                    ))
                    .await?;
            } else if messages.needs_continuation_cue() {
                append_continuation_cue(view.spec.language, &mut messages).await?;
            }
        } else if !summary && matches!(mode, Preparation::RequiredToolFallback { .. }) {
            messages
                .append(maka_model::prompt::Message::user(
                    required_tool_fallback_cue(view.spec.language),
                ))
                .await?;
        }
        let manual_continuation_admission =
            matches!(input.as_ref(), RunInput::Continuation { .. }) && view.steps.is_empty();
        let step_effort =
            if !summary && !manual_continuation_admission && source.accepted.ephemeral_effort {
                let fresh_steering = !steering_refs.is_empty();
                let requested = if fresh_steering {
                    steering_thinking_level
                } else if !prior_steering && let RunInput::Message { content, .. } = input.as_ref()
                {
                    content
                        .turn_recommendations
                        .as_ref()
                        .and_then(|rec| rec.thinking_level)
                } else {
                    None
                };
                if let Some((level, directive)) = select_step_effort(
                    requested,
                    source.accepted.ephemeral_effort,
                    (&model.provider.kind, &model.options),
                    source.accepted.thinking_level,
                    source.accepted.declared_thinking_levels(),
                    || fresh_steering || !view.attempts.keys().any(|id| view.model_steered(*id)),
                    || super::decisions::effort::StepEscalationSignals {
                        fresh_steering,
                        prior_steps: view.steps.len(),
                        has_tool_failure: !fresh_steering
                            && view.tools.values().any(|tool| {
                                tool.prohibited_before_host.is_some()
                                    || tool.approval_refusal.is_some()
                                    || tool
                                        .accepted
                                        .as_ref()
                                        .is_some_and(|a| a.outcome != AcceptedResult::Succeeded)
                            }),
                        has_attempt_failure: !fresh_steering
                            && view.attempts.values().any(|attempt| {
                                attempt.has_provider_failure_evidence() || attempt.retry.is_some()
                            }),
                    },
                ) {
                    messages.append(directive).await?;
                    Some(level)
                } else {
                    None
                }
            } else {
                None
            };
        let purpose = if summary {
            ModelPurpose::Summary
        } else {
            ModelPurpose::Main
        };
        let native_compaction =
            purpose == ModelPurpose::Summary && native_compaction(&summary_options, model);
        let context = model.context.as_ref();
        validate_native_compaction_producer(native_compaction, context)?;
        let settings = PromptSettings {
            operation: if native_compaction {
                ModelOperation::CodexCompaction
            } else {
                context.map_or(ModelOperation::Inference, |value| value.operation)
            },
            codex: context.and_then(|value| value.codex.as_ref()),
            language: view.spec.language,
            provider: &model.provider,
            options: &model.options,
            context_window: context.and_then(|value| value.model_context_window),
            tool_choice: if is_baka_main_turn {
                ToolChoiceMode::Required
            } else {
                ToolChoiceMode::Auto
            },
        };
        let accounting = maka_agent_facts::accounting::ModelEvidence {
            binding: source.accepted.binding.clone(),
            model_id: model.provider.model.clone(),
            purpose,
            quote: Some(source.quote(model).await?),
        };
        let adapter = self.executor.binding(&model.provider)?;
        let dynamic_context = vec![dynamic_context_section(view)];
        let rendered = Arc::new(render_system_text(
            system.as_ref().map(|value| value.text.as_str()),
            view,
        ));
        let mut retain_prompt = matches!(target, PrepareStepFor::Dispatch)
            && purpose == ModelPurpose::Main
            && matches!(
                model.provider.kind,
                maka_model::ProviderKind::OpenaiChatCompletions
                    | maka_model::ProviderKind::OpenaiCompatible { .. }
                    | maka_model::ProviderKind::OpenaiResponses
                    | maka_model::ProviderKind::OpenResponses(_)
                    | maka_model::ProviderKind::Anthropic
                    | maka_model::ProviderKind::BuiltinLocal
            );
        let (mut prompt, shared_snapshot) = if retain_prompt {
            box_future(|| {
                preparation::prepare_dispatch_prompt(
                    messages,
                    &settings,
                    &self.cancellation,
                    rendered.clone(),
                )
            })
            .await?
        } else if purpose == ModelPurpose::Summary {
            (box_future(|| messages.finish()).await?, None)
        } else {
            let prompt = box_future(|| {
                preparation::prepare_prompt(
                    messages,
                    &settings,
                    &self.cancellation,
                    Some(rendered.clone()),
                    purpose,
                    None,
                )
            })
            .await?;
            (prompt, None)
        };
        let continuation = match input.as_ref() {
            RunInput::Continuation { claim, .. } if view.steps.is_empty() => Some(claim),
            _ => None,
        };
        let prepared = box_future(|| async {
            // The replay digest covers the logical prompt before tool-dependent wire preparation.
            let logical_prompt_digest = continuation
                .filter(|claim| claim.replay.uses_logical_prompt())
                .map(|_| maka_agent_engine::digest(&prompt.model().identity()))
                .transpose()?;
            let covered_prefix = if purpose == ModelPurpose::Summary {
                let covered = CoveredPrefix::capture(&prompt).await?;
                let instruction = self.summary_instruction(view, native_compaction, summary_options.prompt.as_deref()).await?;
                prompt.initialize_overlays(Some(rendered), true, instruction).await?;
                let budget = (!native_compaction).then(|| maka_agent_engine::context_input::summary_budget(model.context.as_ref()));
                self.prepare_summary_input(&mut prompt, model, view.spec.language, budget).await?;
                Some(covered)
            } else {
                None
            };
            let mut revisions = system
                .as_ref()
                .map(|value| value.sources.clone())
                .unwrap_or_default();
            revisions.push(adapter.source().clone());
            revisions.push(model.revision.clone());
            let frozen_system = system.clone();
            let surface_value = CompositionSurface {
                system_prompt: system.map(|value| value.text),
                tools: definitions.clone(),
                sources: revisions,
            };
            let surface = ContentBlob::json(&surface_value)?;
            let tool_contracts = match catalog.as_ref() {
                Some(catalog) => driver.tool_contracts(catalog, &definitions)?,
                None => std::collections::BTreeMap::new(),
            };
            let tool_contracts_blob = (!tool_contracts.is_empty())
                .then(|| ContentBlob::json(&tool_contracts))
                .transpose()?;
            let cached_wire = if !summary && matches!(target, PrepareStepFor::Dispatch) {
                self.replay_cache.wire.lock().unwrap().take()
            } else {
                None
            };
            let inherited_wire = if !summary && matches!(target, PrepareStepFor::Dispatch) {
                self.replay_cache
                    .inherited_wire
                    .lock()
                    .unwrap()
                    .take()
                    .or_else(|| {
                        (matches!(mode, Preparation::Initial) && view.run == self.execution.run_id)
                            .then(|| self.handoffs.take(&view.spec.owner, &view.spec.session_id))
                            .flatten()
                            .and_then(|handoff| handoff.wire)
                    })
            } else {
                None
            };
            let reusable_wire = if let Some(snapshot) = &shared_snapshot
                && !summary
                && preflight.is_none()
                && compaction_request.is_none()
                && steering_refs.is_empty()
                && notification_sources.is_empty()
                && view.replans.is_empty()
                && matches!(settings.operation, ModelOperation::Inference)
            {
                let scope = wire_prefix::Scope::new(
                    view,
                    &source_evidence,
                    surface.reference(),
                    tool_contracts_blob.as_ref().map(ContentBlob::reference),
                    view.baseline.as_ref(),
                    previous_checkpoint_id.as_deref(),
                    model,
                )?;
                let prior = match (&mode, cached_wire, inherited_wire) {
                    (
                        Preparation::ToolContinuation { attempt }
                        | Preparation::RequiredToolFallback { attempt },
                        Some(cached),
                        _,
                    ) => {
                        match cached.take() {
                            Some((previous, _metadata)) => previous
                                .extend(self, &scope, view, *attempt, &source_evidence, snapshot)
                                .await?,
                            None => None,
                        }
                    }
                    (Preparation::Initial, _, Some(cached)) => match cached.take() {
                        Some((previous, _metadata)) => {
                            let encoding = maka_model::WireEncoding::new(
                                settings.language,
                                settings.provider,
                                settings.options,
                                &definitions,
                            )?;
                            previous
                                .extend(
                                    &view.spec.owner,
                                    &view.spec.session_id,
                                    encoding.codec(),
                                    snapshot,
                                )
                                .await?
                        }
                        None => None,
                    },
                    _ => None,
                };
                let prepared = if matches!(
                    mode,
                    Preparation::Initial
                        | Preparation::ToolContinuation { .. }
                        | Preparation::RequiredToolFallback { .. }
                ) {
                    if let Some(wire) = snapshot
                        .prepare_chat_wire_with_ephemeral_tail(
                            &mut prompt,
                            &settings,
                            &definitions,
                            prior,
                            usize::from(step_effort.is_some()),
                            &self.cancellation,
                        )
                        .await?
                        && let Some(logical_root) = snapshot.prefix_identity(wire.messages()).await?
                    {
                        Some((scope, wire, logical_root))
                    } else {
                        None
                    }
                } else {
                    None
                };
                #[cfg(test)]
                match mode {
                    Preparation::ToolContinuation { .. }
                    | Preparation::RequiredToolFallback { .. } => {
                        let hit = prepared
                            .as_ref()
                            .is_some_and(|(_, wire, _)| wire.reused_messages() > 0);
                        let mut stats = self.replay_cache.prefix_stats.lock().unwrap();
                        if hit {
                            stats.wire_hits += 1;
                        } else {
                            stats.wire_misses += 1;
                        }
                        replay_cache::record_session_prefix_stat(
                            &self.execution.session_id,
                            |s| {
                                if hit {
                                    s.wire_hits += 1;
                                } else {
                                    s.wire_misses += 1;
                                }
                            },
                        );
                    }
                    Preparation::Initial => {
                        let reused = prepared
                            .as_ref()
                            .map_or(0, |(_, wire, _)| wire.reused_messages());
                        if reused > 0 {
                            let mut stats = self.replay_cache.prefix_stats.lock().unwrap();
                            stats.inherited_wire_hits += 1;
                            stats.inherited_wire_reused_messages = reused;
                            replay_cache::record_session_prefix_stat(
                                &self.execution.session_id,
                                |s| {
                                    s.inherited_wire_hits += 1;
                                    s.inherited_wire_reused_messages = reused;
                                },
                            );
                        }
                    }
                    _ => {}
                }
                prepared
            } else {
                drop(cached_wire);
                drop(inherited_wire);
                None
            };
            let needs_responses_confirm = self
                .conversation
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|conversation| conversation.needs_confirmation());
            let responses_confirm = if needs_responses_confirm
                && retain_prompt
                && preflight.is_none()
                && compaction_request.is_none()
                && steering_refs.is_empty()
                && notification_sources.is_empty()
                && view.replans.is_empty()
                && matches!(
                    model.provider.kind,
                    maka_model::ProviderKind::OpenaiResponses
                        | maka_model::ProviderKind::OpenResponses(_)
                )
                && let Preparation::ToolContinuation { attempt: prev_id }
                    | Preparation::RequiredToolFallback { attempt: prev_id } = mode
            {
                self.responses_confirmation_candidate(view, &source_evidence.current, prev_id)
                    .await?
            } else {
                None
            };
            preparation::prepare_wire(
                &settings,
                &mut prompt,
                &definitions,
                model.main_output_limit,
                &self.cancellation,
            )
            .await?;
            let calibration = if purpose == ModelPurpose::Main {
                match prefetched_calibration {
                    Some(sample) => self.calibration_from_sample(
                        sample,
                        model,
                        previous_checkpoint_id.as_deref(),
                    )?,
                    None => {
                        self.calibration(
                            view,
                            &source_evidence,
                            model,
                            previous_checkpoint_id.as_deref(),
                        )
                        .await?
                    }
                }
            } else {
                None
            };
            let request = preparation::prepare_request(
                &settings,
                prompt.clone(),
                definitions.clone(),
                preparation::OutputBudget::Compute(model.main_output_limit),
                purpose,
                calibration,
            )?;
            if purpose == ModelPurpose::Main {
                let active_memory = self
                    .active_memory_for_baseline(view.run, view.baseline.as_ref())
                    .await?;
                self.check_pinned_window(
                    model,
                    &request.context_breakdown,
                    active_memory.as_deref(),
                )?;
            }
            if let Some(claim) = continuation {
                if preflight.is_some() {
                    preparation::validate_continuation_source(
                        &self.state, &self.execution, claim,
                        &view.spec.permission_basis, &view.spec.workspace,
                    ).await?;
                } else {
                maka_agent_engine::preparation::validate_continuation(
                    &self.state,
                    &self.execution,
                    claim,
                    &view.spec.permission_basis,
                    &view.spec.workspace,
                    &prompt,
                    &request,
                    logical_prompt_digest.as_deref(),
                )
                .await?;
                }
            }
            let shared_snapshot = shared_snapshot.filter(|_| !prompt.has_rewritten_media());
            let shared = shared_snapshot.is_some();
            let (prompt_content, chunks, media, layout, cleanup) = match shared_snapshot {
                Some(snapshot) => snapshot.freeze(&self.resources, &self.cancellation).await?,
                None => preparation::snapshot_prompt(
                    self.preparation_io()?,
                    self.resources.clone(),
                    &request.request.prompt,
                    &self.cancellation,
                )
                .await?,
            }
            .into_parts();
            retain_prompt &= shared || media.is_empty();
            if !shared {
                let cleanup_evidence = self.cleanup.clone();
                self.workers.spawn(async move {
                    if let Err(error) = cleanup.await {
                        cleanup_evidence.observe(&error);
                    }
                });
            }
            let mut frozen = FrozenInput {
                continuing: preflight.map(|_| self.source.accepted.clone()),
                accepted: source.accepted.clone(),
                adapter: adapter.source().clone(),
                item_acceptance: purpose == ModelPurpose::Main
                    && adapter.supports_item_acceptance(),
                route_identity: request.route_identity.clone(),
                operation: request.request.operation,
                language: request.request.language,
                prompt: prompt_content,
                prompt_chunks: chunks.iter().map(|chunk| chunk.reference().clone()).collect(),
                prompt_media: media.iter().map(|blob| blob.reference().clone()).collect(),
                layout,
                covered_prefix,
                normalization: request.request.prompt.normalization().cloned(),
                wire: FrozenWire::capture(&request.request.prompt)?,
                notifications: notification_sources,
                recovered_cells,
                instructions: request.request.prompt.instructions().map(str::to_owned),
                system: frozen_system,
                tool_choice: request.request.tool_choice,
                instructions_text: None,
                system_text: None,
            };
            let (body, texts) = frozen.seal()?;
            let recovery_value = FrozenRecovery {
                protocol: format!("{PROTOCOL}/recovery"),
                version: VERSION,
                request: body.reference().clone(),
                adapter: adapter.source().clone(),
                contract: original_recovery_contract(
                    &adapter,
                    &model.provider,
                    &definitions,
                    frozen.operation,
                ),
            };
            let recovery_contract = ContentBlob::json(&recovery_value)?;
            let capture = ContentBlob::json(&source_evidence)?;
            let mut projection_value = json!({
                "execution": self.execution, "canonicalRevision": source_evidence.current_revision,
                "input": view.spec.input, "historicalSourceDigest": source_evidence.cut.digest,
                "steering": steering_refs,
                "notificationsDigest": maka_agent_engine::digest(&frozen.notifications)?,
                "recoveredCellsDigest": maka_agent_engine::digest(&frozen.recovered_cells)?,
            });
            if let Some(delta) = &view.spec.work_facts_delta {
                projection_value["workFactsDelta"] = json!(delta);
            }
            if let Some(level) = step_effort {
                projection_value["stepEffort"] = json!(level);
            }
            let projection = ContentBlob::json(&projection_value)?;
            let mut request_context = model.context.clone();
            if let Some(context) = request_context.as_mut() {
                context.operation = settings.operation;
            }
            let compaction_request = compaction_request.filter(|key| summary || matches!(mode,
                Preparation::ToolContinuation { attempt }
                | Preparation::RequiredToolFallback { attempt }
                | Preparation::Notifications { attempt }
                | Preparation::Steering { attempt } if attempt == key.attempt
            ));
            let provenance_value = json!({
                "inputDigest": request.input_digest,
                "compactionRequest": compaction_request,
                "resumeModel": summary_options.resume_model,
                "routeIdentity": request.route_identity,
                "requestCompression": model.provider.request_compression,
                "modelInputPolicy": {"modalities": model.input_modalities(), "imageInput": model.provider.image_input},
                "breakdown": request.context_breakdown,
                "estimatedInputTokens":request.estimated_input_tokens,
                "modelContext": request_context,
                "codexPreflight": preflight,
                "previousCheckpointId":previous_checkpoint_id,
                "steering": steering_evidence,
            });
            let provenance = ContentBlob::json(&provenance_value)?;
            let tool_catalog_digest = maka_agent_engine::digest(&definitions)?;
            let composition = RequestComposition {
                surface: surface.reference().clone(),
                dynamic_context,
                tool_catalog_digest,
                provider_options: Some(model.options.clone()),
                max_output_tokens: request.request.max_output_tokens,
            };
            let (prior_purpose, prior_recovery, prior_required_tool_fallback_of) =
                match (!summary).then_some(view.current_step).flatten() {
                    Some(step) => {
                        let cached = (view.run == self.execution.run_id)
                            .then(|| *self.replay_cache.last_step.lock().unwrap())
                            .flatten()
                            .filter(|(cached_step, _, _, _)| *cached_step == step);
                        match cached {
                            Some((_, prior_purpose, prior_recovery, prior_fallback)) => {
                                (Some(prior_purpose), prior_recovery, prior_fallback)
                            }
                            None => {
                                let prior = reader.request(view.run, step).await?;
                                (
                                    Some(prior.accounting.purpose),
                                    prior.compaction_recovery,
                                    prior.required_tool_fallback_of,
                                )
                            }
                        }
                    }
                    None => (None, None, None),
                };
            let required_tool_fallback_of = if summary {
                None
            } else if let Preparation::RequiredToolFallback { attempt } = mode {
                Some(attempt)
            } else {
                prior_required_tool_fallback_of
            };
            let spec = RequestSpec {
                schema_version: SCHEMA_VERSION,
                step: StepId::new(),
                composition,
                accounting,
                summary_repair_of: None,
                required_tool_choice: request.request.tool_choice == ToolChoiceMode::Required,
                required_tool_fallback_of,
                compaction_recovery: match (&mode, view.current_step) {
                    (_, _) if summary || matches!(mode, Preparation::AfterCompaction { .. }) => {
                        None
                    }
                    (_, Some(step)) => prior_recovery.or_else(|| {
                        if prior_purpose != Some(ModelPurpose::Summary) {
                            return None;
                        }
                        view.current_attempt.filter(|id| {
                            view.attempts
                                .get(id)
                                .is_some_and(|attempt| attempt.step == step)
                        })
                    }),
                    (_, None) => None,
                },
                source_capture: capture.reference().clone(),
                source_digest: source_evidence.cut.digest.clone(),
                effective_source_digest: projection.reference().digest.clone(),
                provenance: provenance.reference().clone(),
                tool_contracts: tool_contracts_blob.as_ref().map(|blob| blob.reference().clone()),
                projection: Some(match &mode {
                    Preparation::Prefix { proof, .. } => proof.clone(),
                    _ => projection.reference().clone(),
                }),
                adjudications: Vec::new(),
                steering: steering_refs,
                request: body.reference().clone(),
                request_contents: frozen.content_refs(),
                recovery_contract: recovery_contract.reference().clone(),
                protocol: PROTOCOL.into(),
                protocol_version: VERSION,
            };
            let next_wire = reusable_wire
                .map(|(scope, wire, logical_root)| {
                    wire_prefix::StepWirePrefix::new(
                        scope,
                        wire,
                        source_evidence,
                        &spec,
                        logical_root,
                    )
                })
                .transpose()?;
            let step_launch = match (summary, matches!(target, PrepareStepFor::Dispatch), bound_config) {
                (false, true, Some(config)) => Some(Box::new(PreparedStepLaunch {
                    step: spec.step,
                    request_ref: spec.request.clone(),
                    surface_ref: spec.composition.surface.clone(),
                    provenance_ref: spec.provenance.clone(),
                    recovery_ref: spec.recovery_contract.clone(),
                    frozen,
                    recovery: recovery_value,
                    surface: surface_value,
                    provenance: provenance_value,
                    tool_contracts,
                    tool_context: model.provider.tool_context(),
                    config,
                })),
                _ => None,
            };
            let mut all_chunk_keys: Vec<(String, u64)> =
                Vec::with_capacity(chunks.len() + 2);
            all_chunk_keys.push((surface.reference().digest.clone(), surface.reference().bytes));
            if let Some(blob) = &tool_contracts_blob {
                all_chunk_keys.push((blob.reference().digest.clone(), blob.reference().bytes));
            }
            all_chunk_keys.extend(
                chunks
                    .iter()
                    .map(|chunk| (chunk.reference().digest.clone(), chunk.reference().bytes)),
            );
            Ok((PreparedStep {
                prompt: None,
                notifications,
                request: spec,
                contents: {
                    let mut contents = vec![
                        body,
                        recovery_contract,
                        capture,
                        provenance,
                        projection,
                    ];
                    if view.run == self.execution.run_id {
                        let committed = self.replay_cache.committed_chunks.lock().unwrap();
                        if !committed.contains(&(
                            surface.reference().digest.clone(),
                            surface.reference().bytes,
                        )) {
                            contents.push(surface);
                        }
                        if let Some(blob) = tool_contracts_blob
                            && !committed.contains(&(
                                blob.reference().digest.clone(),
                                blob.reference().bytes,
                            ))
                        {
                            contents.push(blob);
                        }
                        contents.extend(chunks.into_iter().filter(|chunk| {
                            !committed.contains(&(
                                chunk.reference().digest.clone(),
                                chunk.reference().bytes,
                            ))
                        }));
                    } else {
                        contents.push(surface);
                        if let Some(blob) = tool_contracts_blob {
                            contents.push(blob);
                        }
                        contents.extend(chunks);
                    }
                    contents.extend(media);
                    contents.extend(steering_contents);
                    contents.extend(texts);
                    contents
                },
                steering,
            }, next_wire, step_launch, all_chunk_keys, responses_confirm))
        })
        .await;
        let (mut prepared, next_wire, step_launch, all_chunk_keys, responses_confirm) =
            if retain_prompt && prepared.is_ok() {
                prepared
            } else {
                match prompt.close().await {
                    Ok(()) => prepared,
                    Err(close) => Err(match prepared {
                        Ok(_) => self.cleanup.preparation_failed(close),
                        Err(error) => preparation::preparation_cleanup_error(error, close),
                    }),
                }
            }?;
        if let Some(catalog) = catalog
            && let Err(error) = driver.install_step_tools(prepared.request.step, catalog)
        {
            return Err(if retain_prompt && let Err(close) = prompt.close().await {
                preparation::preparation_cleanup_error(error, close)
            } else {
                error
            });
        }
        if retain_prompt {
            prepared.prompt = Some(Box::new(prompt));
            if let Some(next_wire) = next_wire {
                let bytes = next_wire.heap_bytes();
                let cached = self.resources.retain_idle(next_wire, bytes);
                *self.replay_cache.wire.lock().unwrap() = cached;
            }
        }
        if !summary {
            if view.run == self.execution.run_id {
                *self.replay_cache.last_step.lock().unwrap() = Some((
                    prepared.request.step,
                    purpose,
                    prepared.request.compaction_recovery,
                    prepared.request.required_tool_fallback_of,
                ));
                *self.replay_cache.pending_chunks.lock().unwrap() =
                    Some((prepared.request.step, all_chunk_keys));
            }
            *self.replay_cache.launch.lock().unwrap() = step_launch;
            *self.replay_cache.responses_confirm.lock().unwrap() = responses_confirm
                .map(|(response_id, settled)| (prepared.request.step, response_id, settled));
        }
        Ok(prepared)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Main step projection optionally reuses a single-transaction step snapshot"
    )]
    fn project_step_input<'a>(
        &'a self,
        view: &'a RunView,
        input: &'a RunInput,
        model: &'a maka_agent_engine::PreparedModel,
        summary: bool,
        prefix_attempt: Option<ModelAttemptId>,
        conversion: bool,
        prefetched: Option<PrefetchedMainStep>,
    ) -> BoxFuture<'a, Result<ProjectedStepInput<'a>, RunError>> {
        Box::pin(async move {
            let history = self
                .state
                .session_history(view.spec.owner.clone(), view.spec.session_id.clone());
            let (
                root,
                mut current,
                prefetched_cut,
                prefetched_risk,
                prefetched_prefix,
                prefetched_prev_matches,
                prefetched_delta,
            ) = if let Some(prefetched) = prefetched {
                (
                    view.run,
                    prefetched.current,
                    Some(prefetched.cut),
                    Some(prefetched.has_risk_adjudication),
                    prefetched.prev_prefix,
                    prefetched.prev_cut_matches,
                    Some((prefetched.delta_after, prefetched.delta_facts)),
                )
            } else {
                let root = if view.run == self.execution.run_id
                    && let Some((cached_run, cached_root)) =
                        *self.replay_cache.ancestry_root.lock().unwrap()
                    && cached_run == view.run
                {
                    cached_root
                } else {
                    let root = history.ancestry_root(view.run).await?;
                    if view.run == self.execution.run_id {
                        *self.replay_cache.ancestry_root.lock().unwrap() = Some((view.run, root));
                    }
                    root
                };
                (
                    root,
                    history.capture().await?,
                    None,
                    None,
                    None,
                    false,
                    None,
                )
            };
            let mut summary_view = None;
            let mut summary_request = None;
            if summary && !matches!(input, RunInput::ContextCompact { .. }) {
                let mut revision = view.revision;
                if let Some(step) = view.current_step {
                    let pending = self.state.request(view.run, step).await?;
                    if pending.accounting.purpose == ModelPurpose::Main {
                        let source: RequestSource =
                            self.decode(view.run, &pending.source_capture).await?;
                        revision = source.current_revision;
                        if !conversion {
                            let evidence: maka_agent_facts::context::RequestContextEvidence =
                                self.decode(view.run, &pending.provenance).await?;
                            summary_request = evidence.compaction_request;
                        }
                    }
                }
                // An automatic Summary starts from the same source as its pending
                // Main. Later results and newly consumed inputs remain in the tail.
                let before = revision
                    .checked_sub(1)
                    .ok_or_else(|| unsupported("summary-source-revision"))?;
                let anchor = self
                    .state
                    .history(view.run, before, 1)
                    .await?
                    .pop()
                    .filter(|record| record.revision == revision)
                    .ok_or_else(|| unsupported("summary-source-revision"))?;
                let sequence = history
                    .fact_sequence(&current, view.run, anchor.id)
                    .await?
                    .ok_or_else(|| unsupported("summary-source-sequence"))?;
                current = history.capture_at(sequence).await?;
                if revision != view.revision {
                    summary_view = Some(history.view_at(&current, view.run).await?);
                }
            }
            let view = summary_view.as_ref().unwrap_or(view);
            let mut source_evidence = RequestSource {
                cut: match prefetched_cut {
                    Some(cut) => cut,
                    None => history.capture_before(root).await?,
                },
                current,
                current_revision: view.revision,
            };
            let captured = HistorySource::live(&self.state, &source_evidence.current);
            let reader = &captured;
            let summary_options = reader
                .compaction_options(view.run, summary_request.as_ref())
                .await?;
            let operation = if summary && native_compaction(&summary_options, model) {
                ModelOperation::CodexCompaction
            } else {
                ModelOperation::Inference
            };
            let target = ReplayTarget::new(model, operation);
            let target = if conversion {
                target.converting()
            } else {
                target
            };
            let mut has_main_attempt = false;
            if summary {
                for attempt in view.attempts.values() {
                    if reader
                        .request(view.run, attempt.step)
                        .await?
                        .accounting
                        .purpose
                        == ModelPurpose::Main
                    {
                        has_main_attempt = true;
                        break;
                    }
                }
            }
            let pre_turn_summary = summary && !has_main_attempt;
            let (system, messages, previous_checkpoint_id, mut tail) = if pre_turn_summary {
                box_future(|| async {
                    drop(prefetched_prefix);
                    let mut system = self.cached_spec_system(view).await?;
                    if !matches!(input, RunInput::Continuation { .. }) {
                        resolve_input_skills(&self.state, view, input, &mut system).await?;
                    }
                    let mut messages = preparation::PromptBuilder::new(
                        self.preparation_io()?,
                        self.resources.clone(),
                        &self.cancellation,
                    )
                    .await?;
                    let before = history.capture_before(view.run).await?;
                    let previous_checkpoint_id = if let Some(baseline) = &view.baseline {
                        if let RunInput::Continuation { claim, .. } = input {
                            resolve_continuation_skills(
                                &self.state,
                                claim.source.execution.run_id,
                                &mut system,
                            )
                            .await?;
                        }
                        self.append_compacted(
                            reader,
                            view.run,
                            baseline,
                            target,
                            view.spec.language,
                            &mut messages,
                        )
                        .await?;
                        Some(self.switch_checkpoint_id(view, baseline).await?)
                    } else {
                        match input {
                            RunInput::Continuation { claim, .. } => {
                                self.inherited_messages(
                                    target,
                                    reader,
                                    claim.source.execution.run_id,
                                    view.spec.language,
                                    model.input_modalities(),
                                    &mut system,
                                    &mut messages,
                                )
                                .await?
                                .0
                            }
                            _ => {
                                self.canonical_messages(
                                    target,
                                    &before,
                                    model.input_modalities(),
                                    view.spec.language,
                                    &mut messages,
                                )
                                .await?
                                .0
                            }
                        }
                    };
                    source_evidence.current = before;
                    source_evidence.current_revision = 0;
                    Ok::<_, RunError>((
                        system,
                        messages,
                        previous_checkpoint_id,
                        ReplayedTail::default(),
                    ))
                })
                .await?
            } else if view.baseline.is_some() {
                box_future(|| async {
                    let mut system;
                    let mut messages;
                    let previous_checkpoint_id;
                    let tail;
                    let prompt_prefix_eligible = !summary
                        && !conversion
                        && prefix_attempt.is_none()
                        && !matches!(input, RunInput::Continuation { .. })
                        && view.run == self.execution.run_id
                        && view.terminal.is_none()
                        && view.external.is_none()
                        && view.replans.is_empty();
                    let target_digest = prompt_prefix_eligible
                        .then(|| {
                            maka_agent_engine::digest(&(
                                target.model,
                                target.codex,
                                &model.provider.kind,
                                operation,
                                conversion,
                            ))
                        })
                        .transpose()?;
                    let prefetched_slice = prefetched_delta
                        .as_ref()
                        .map(|(after, facts)| (*after, facts.as_slice()));
                    let cached_prefix = if prompt_prefix_eligible {
                        self.take_prompt_prefix(
                            view,
                            &source_evidence,
                            model,
                            target_digest.as_deref(),
                            &history,
                            reader,
                            prefetched_prefix,
                            prefetched_prev_matches,
                            prefetched_slice,
                        )
                        .await?
                    } else {
                        drop(prefetched_prefix);
                        None
                    };
                    let seed_state = if let Some(prev) = cached_prefix {
                        system = prev.system;
                        previous_checkpoint_id = prev.previous_checkpoint_id;
                        messages = prev.builder;
                        let mut ignored_system = None;
                        let (replayed_tail, recorded_after, allowed_attempts) = box_future(|| {
                            self.semantic_tail_from(
                                target,
                                reader,
                                view,
                                prefix_attempt,
                                model.input_modalities(),
                                &mut ignored_system,
                                &mut messages,
                                prev.covered_through,
                                prev.prev_revision,
                                prev.prev_revision,
                                prev.recorded,
                                prev.last_emitted_attempt,
                                prev.allowed_attempts,
                                replay::FailureNote::Include,
                                prefetched_slice,
                            )
                        })
                        .await?;
                        tail = replayed_tail;
                        Some((
                            prev.covered_through,
                            recorded_after,
                            allowed_attempts,
                            prev.last_mcp_tools,
                        ))
                    } else {
                        system = self.cached_spec_system(view).await?;
                        if !matches!(input, RunInput::Continuation { .. }) {
                            resolve_input_skills(&self.state, view, input, &mut system).await?;
                        }
                        messages = preparation::PromptBuilder::new(
                            self.preparation_io()?,
                            self.resources.clone(),
                            &self.cancellation,
                        )
                        .await?;
                        if !summary {
                            self.append_pinned_for_baseline(
                                &mut messages,
                                view.run,
                                view.baseline.as_ref(),
                            )
                            .await?;
                        }
                        if let RunInput::Continuation { claim, .. } = input {
                            resolve_continuation_skills(
                                &self.state,
                                claim.source.execution.run_id,
                                &mut system,
                            )
                            .await?;
                        }
                        let (checkpoint, replayed_tail, last_mcp_tools, compacted_tail) = self
                            .project_history(
                                target,
                                reader,
                                prefix_attempt,
                                model.input_modalities(),
                                view.spec.language,
                                &mut messages,
                            )
                            .await?;
                        previous_checkpoint_id = checkpoint;
                        tail = replayed_tail;
                        compacted_tail.and_then(|compacted| {
                            (Some(&compacted.baseline) == view.baseline.as_ref()
                                && compacted.revision == view.revision)
                                .then_some((
                                    compacted.covered_through,
                                    compacted.recorded,
                                    compacted.allowed_attempts,
                                    last_mcp_tools,
                                ))
                        })
                    };
                    if prompt_prefix_eligible
                        && let Some(target_digest) = target_digest
                        && let Some((
                            covered_through,
                            recorded_after,
                            allowed_attempts,
                            last_mcp_tools,
                        )) = seed_state
                    {
                        self.seed_prompt_prefix(
                            view,
                            model,
                            &source_evidence,
                            covered_through,
                            target_digest,
                            system.as_ref(),
                            previous_checkpoint_id.as_deref(),
                            &messages,
                            &tail,
                            recorded_after,
                            allowed_attempts,
                            last_mcp_tools,
                        )
                        .await?;
                    }
                    Ok::<_, RunError>((system, messages, previous_checkpoint_id, tail))
                })
                .await?
            } else if let Some((after, request)) = if prefetched_risk == Some(false) {
                None
            } else {
                self.latest_replan(reader, view).await?
            } {
                box_future(|| async {
                    drop(prefetched_prefix);
                    let mut messages = preparation::PromptBuilder::new(
                        self.preparation_io()?,
                        self.resources.clone(),
                        &self.cancellation,
                    )
                    .await?;
                    if !summary {
                        self.append_pinned_for_baseline(
                            &mut messages,
                            view.run,
                            view.baseline.as_ref(),
                        )
                        .await?;
                    }
                    let (source, baseline) = box_future(|| {
                        self.request_base(target, reader, view.run, &request, &mut messages)
                    })
                    .await?;
                    source_evidence.cut = source.cut;
                    let mut system = baseline;
                    let previous_checkpoint_id =
                        self.request_checkpoint(reader, view.run, &request).await?;
                    let tail = box_future(|| {
                        self.semantic_tail(
                            target,
                            reader,
                            view,
                            prefix_attempt,
                            model.input_modalities(),
                            &mut system,
                            &mut messages,
                            after,
                            replay::FailureNote::Include,
                        )
                    })
                    .await?;
                    Ok::<_, RunError>((system, messages, previous_checkpoint_id, tail))
                })
                .await?
            } else {
                box_future(|| async {
                    let mut system;
                    let mut messages;
                    let previous_checkpoint_id;
                    let tail;
                    let prompt_prefix_eligible = !summary
                        && !conversion
                        && prefix_attempt.is_none()
                        && !matches!(input, RunInput::Continuation { .. })
                        && view.run == self.execution.run_id
                        && view.terminal.is_none()
                        && view.external.is_none()
                        && view.replans.is_empty();
                    let target_digest = prompt_prefix_eligible
                        .then(|| {
                            maka_agent_engine::digest(&(
                                target.model,
                                target.codex,
                                &model.provider.kind,
                                operation,
                                conversion,
                            ))
                        })
                        .transpose()?;
                    let prefetched_slice = prefetched_delta
                        .as_ref()
                        .map(|(after, facts)| (*after, facts.as_slice()));
                    let cached_prefix = if prompt_prefix_eligible {
                        self.take_prompt_prefix(
                            view,
                            &source_evidence,
                            model,
                            target_digest.as_deref(),
                            &history,
                            reader,
                            prefetched_prefix,
                            prefetched_prev_matches,
                            prefetched_slice,
                        )
                        .await?
                    } else {
                        drop(prefetched_prefix);
                        None
                    };
                    let (replayed_tail, recorded_after, allowed_attempts, last_mcp_tools) =
                        if let Some(prev) = cached_prefix {
                            system = prev.system;
                            previous_checkpoint_id = prev.previous_checkpoint_id;
                            messages = prev.builder;
                            let (replayed_tail, recorded_after, allowed_attempts) =
                                box_future(|| {
                                    self.semantic_tail_from(
                                        target,
                                        reader,
                                        view,
                                        prefix_attempt,
                                        model.input_modalities(),
                                        &mut system,
                                        &mut messages,
                                        0,
                                        prev.prev_revision,
                                        prev.prev_revision,
                                        prev.recorded,
                                        prev.last_emitted_attempt,
                                        prev.allowed_attempts,
                                        replay::FailureNote::Include,
                                        prefetched_slice,
                                    )
                                })
                                .await?;
                            (
                                replayed_tail,
                                recorded_after,
                                allowed_attempts,
                                prev.last_mcp_tools,
                            )
                        } else {
                            system = self.cached_spec_system(view).await?;
                            if !matches!(input, RunInput::Continuation { .. }) {
                                resolve_input_skills(&self.state, view, input, &mut system).await?;
                            }
                            let inherited = match target_digest.as_deref() {
                                Some(target_digest) => {
                                    self.inherited_history(
                                        target,
                                        view,
                                        model,
                                        target_digest,
                                        &source_evidence.cut,
                                    )
                                    .await?
                                }
                                None => None,
                            };
                            let (checkpoint, mut last_mcp_tools) =
                                if let Some(inherited) = inherited {
                                    messages = inherited.builder;
                                    (inherited.previous_checkpoint_id, inherited.last_mcp_tools)
                                } else {
                                    messages = preparation::PromptBuilder::new(
                                        self.preparation_io()?,
                                        self.resources.clone(),
                                        &self.cancellation,
                                    )
                                    .await?;
                                    if !summary {
                                        self.append_pinned(&mut messages).await?;
                                    }
                                    match input {
                                        RunInput::Continuation { claim, .. } => {
                                            self.inherited_messages(
                                                target,
                                                reader,
                                                claim.source.execution.run_id,
                                                view.spec.language,
                                                model.input_modalities(),
                                                &mut system,
                                                &mut messages,
                                            )
                                            .await?
                                        }
                                        _ => {
                                            self.canonical_messages(
                                                target,
                                                &source_evidence.cut,
                                                model.input_modalities(),
                                                view.spec.language,
                                                &mut messages,
                                            )
                                            .await?
                                        }
                                    }
                                };
                            previous_checkpoint_id = checkpoint;
                            box_future(|| {
                                self.project_message_input(
                                    reader,
                                    view,
                                    input,
                                    model.input_modalities(),
                                    false,
                                    Some(&mut last_mcp_tools),
                                    &mut messages,
                                )
                            })
                            .await?;
                            let (replayed_tail, recorded_after, allowed_attempts) =
                                box_future(|| {
                                    self.semantic_tail_from(
                                        target,
                                        reader,
                                        view,
                                        prefix_attempt,
                                        model.input_modalities(),
                                        &mut system,
                                        &mut messages,
                                        0,
                                        0,
                                        0,
                                        recovered::RecordedInputs::default(),
                                        None,
                                        std::collections::BTreeSet::new(),
                                        replay::FailureNote::Include,
                                        prefetched_slice,
                                    )
                                })
                                .await?;
                            (
                                replayed_tail,
                                recorded_after,
                                allowed_attempts,
                                last_mcp_tools,
                            )
                        };
                    tail = replayed_tail;
                    if prompt_prefix_eligible && let Some(target_digest) = target_digest {
                        self.seed_prompt_prefix(
                            view,
                            model,
                            &source_evidence,
                            0,
                            target_digest,
                            system.as_ref(),
                            previous_checkpoint_id.as_deref(),
                            &messages,
                            &tail,
                            recorded_after,
                            allowed_attempts,
                            last_mcp_tools,
                        )
                        .await?;
                    }
                    Ok::<_, RunError>((system, messages, previous_checkpoint_id, tail))
                })
                .await?
            };
            if summary {
                tail.compaction_request = summary_request;
            }
            Ok(ProjectedStepInput {
                system,
                messages,
                source_evidence,
                reader: captured,
                summary_options,
                previous_checkpoint_id,
                tail,
            })
        })
    }

    async fn no_base_change_in_delta(
        &self,
        reader: &HistorySource<'_>,
        view: &RunView,
        prev_revision: u64,
        own_checkpoint_id: Option<&str>,
        prefetched: Option<(u64, &[Arc<RecordedFact>])>,
    ) -> Result<bool, RunError> {
        if prev_revision >= view.revision {
            return Ok(true);
        }
        let mut base_changed = false;
        let mut inspect = |facts: &[Arc<RecordedFact>]| -> bool {
            for fact in facts {
                match &fact.fact {
                    Fact::ContextCompacted { .. } => {
                        if own_checkpoint_id == Some(fact.id.to_string().as_str()) {
                            // The checkpoint this prefix was seeded for supersedes any earlier
                            // pre-compaction StepPrepared in the same delta.
                            base_changed = false;
                        } else {
                            return false;
                        }
                    }
                    Fact::StepPrepared { adjudications, .. } if !adjudications.is_empty() => {
                        base_changed = true;
                    }
                    _ => {}
                }
            }
            true
        };
        if let Some((after, facts)) = prefetched
            && after == prev_revision
            && facts
                .last()
                .is_some_and(|fact| fact.revision == view.revision)
        {
            return Ok(inspect(facts) && !base_changed);
        }
        let mut after = prev_revision;
        while after < view.revision {
            let page = self
                .replay_history_prefetched(reader, view, after, prefetched)
                .await?;
            let Some(last) = page.last() else {
                break;
            };
            if !inspect(&page) {
                return Ok(false);
            }
            after = last.revision;
        }
        Ok(!base_changed)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Prompt prefix validation checks the exact run frontier, baseline, and snapshot cut"
    )]
    async fn take_prompt_prefix(
        &self,
        view: &RunView,
        source_evidence: &RequestSource,
        model: &maka_agent_engine::PreparedModel,
        target_digest: Option<&str>,
        history: &maka_agent_state::session_history::SessionHistory,
        reader: &HistorySource<'_>,
        prefetched_prefix: Option<(
            replay_cache::StepPromptPrefix,
            tokio::sync::OwnedSemaphorePermit,
        )>,
        prefetched_prev_matches: bool,
        prefetched_slice: Option<(u64, &[Arc<RecordedFact>])>,
    ) -> Result<Option<RestoredPromptPrefix>, RunError> {
        let (candidate, verified_from_snapshot) = if prefetched_slice.is_some() {
            (prefetched_prefix, true)
        } else {
            (
                self.replay_cache
                    .prompt_prefix
                    .lock()
                    .unwrap()
                    .take()
                    .and_then(|cached| cached.take()),
                false,
            )
        };
        let restored = match candidate {
            Some((prev, prev_permit))
                if prev.run == view.run
                    && prev.control_version == view.control_version
                    && prev.input_ref == view.spec.input
                    && prev.baseline == view.baseline
                    && prev.source.cut == source_evidence.cut
                    && prev.source.current_revision <= source_evidence.current_revision
                    && prev.source.current.through_sequence
                        <= source_evidence.current.through_sequence
                    && prev.input_modalities == model.input_modalities()
                    && prev.language == view.spec.language
                    && target_digest == Some(prev.target_digest.as_str())
                    && (if verified_from_snapshot {
                        prefetched_prev_matches
                    } else {
                        history
                            .capture_at(prev.source.current.through_sequence)
                            .await?
                            == prev.source.current
                    })
                    && self
                        .no_base_change_in_delta(
                            reader,
                            view,
                            prev.source.current_revision,
                            prev.previous_checkpoint_id.as_deref(),
                            prefetched_slice,
                        )
                        .await? =>
            {
                if let Some(builder) = preparation::PromptBuilder::try_from_prefix(
                    self.preparation_io()?,
                    self.resources.clone(),
                    &self.cancellation,
                    &prev.prompt,
                )
                .await?
                {
                    // Release the cached prompt bytes and their resident permit now
                    // that the prefix has been copied into the new builder.
                    let replay_cache::StepPromptPrefix {
                        system,
                        previous_checkpoint_id,
                        covered_through,
                        source: prev_source,
                        recorded,
                        last_emitted_attempt,
                        allowed_attempts,
                        last_mcp_tools,
                        prompt: prev_prompt,
                        ..
                    } = prev;
                    drop(prev_prompt);
                    drop(prev_permit);
                    Some(RestoredPromptPrefix {
                        builder,
                        system,
                        previous_checkpoint_id,
                        covered_through,
                        prev_revision: prev_source.current_revision,
                        recorded,
                        last_emitted_attempt,
                        allowed_attempts,
                        last_mcp_tools,
                    })
                } else {
                    drop(prev);
                    drop(prev_permit);
                    None
                }
            }
            _ => None,
        };
        #[cfg(test)]
        {
            let mut stats = self.replay_cache.prefix_stats.lock().unwrap();
            if let Some(restored) = &restored {
                stats.prompt_hits += 1;
                stats.last_prompt_start_after = Some(restored.prev_revision);
                stats.last_prompt_covered_through = Some(restored.covered_through);
            } else {
                stats.prompt_misses += 1;
                stats.last_prompt_start_after = None;
                stats.last_prompt_covered_through = None;
            }
            let hit = restored.is_some();
            replay_cache::record_session_prefix_stat(&self.execution.session_id, |s| {
                if hit {
                    s.prompt_hits += 1;
                } else {
                    s.prompt_misses += 1;
                }
            });
        }
        Ok(restored)
    }

    pub(super) fn allows_memory_replay(&self) -> bool {
        self.allow_memory_replay
    }

    fn cached_memory_for_baseline(
        &self,
        baseline: Option<&ContentRef>,
    ) -> Option<Arc<maka_agent_facts::memory::MemoryProjection>> {
        if let Some(baseline) = baseline
            && let Some((digest, memory)) = self.compacted_memory.lock().unwrap().as_ref()
            && digest == &baseline.digest
        {
            return memory.clone();
        }
        self.memory.clone()
    }

    pub(super) fn seed_compacted_memory(
        &self,
        baseline: &ContentRef,
        compacted: &maka_agent_facts::context::CompactedContext,
    ) -> Option<Arc<maka_agent_facts::memory::MemoryProjection>> {
        if !self.allows_memory_replay() {
            return None;
        }
        let effective = compacted
            .memory_projection
            .clone()
            .map(Arc::new)
            .or_else(|| self.memory.clone());
        *self.compacted_memory.lock().unwrap() = Some((baseline.digest.clone(), effective.clone()));
        effective
    }

    pub(super) async fn active_memory_for_baseline(
        &self,
        run: RunId,
        baseline: Option<&ContentRef>,
    ) -> Result<Option<Arc<maka_agent_facts::memory::MemoryProjection>>, RunError> {
        if !self.allows_memory_replay() {
            return Ok(None);
        }
        let Some(baseline) = baseline else {
            return Ok(self.memory.clone());
        };
        if let Some((digest, cached)) = self.compacted_memory.lock().unwrap().as_ref()
            && digest == &baseline.digest
        {
            return Ok(cached.clone());
        }
        let bytes = self.state.content(run, baseline.clone()).await?;
        let compacted: maka_agent_facts::context::CompactedContext =
            serde_json::from_slice(&bytes).map_err(RunError::Json)?;
        Ok(self.seed_compacted_memory(baseline, &compacted))
    }

    fn pinned_digest(&self, baseline: Option<&ContentRef>) -> Result<Option<String>, RunError> {
        if !self.allows_memory_replay() {
            return Ok(None);
        }
        match self.cached_memory_for_baseline(baseline) {
            Some(memory) if !memory.entries.is_empty() => Ok(Some(maka_agent_engine::digest(
                &memory.pinned_message().map_err(RunError::Json)?,
            )?)),
            _ => Ok(Some("baka:recalled-only".into())),
        }
    }

    /// Keep this Run's last prompt and wire prefixes for the next Run of the session.
    pub(super) fn hand_off_prompt_prefix(&self) {
        let prompt = self.replay_cache.prompt_prefix.lock().unwrap().take();
        let wire = self
            .replay_cache
            .wire
            .lock()
            .unwrap()
            .take()
            .and_then(|cached| {
                let (step_wire, permit) = cached.take()?;
                let handoff = step_wire.into_handoff();
                let bytes = handoff.heap_bytes();
                self.resources
                    .retain_idle_with_permit(handoff, bytes, Some(permit))
            });
        self.handoffs.put(prompt, wire);
    }

    /// Rebuild the history before a new Run from the previous Run's last prompt
    /// prefix plus that Run's remaining facts. The result equals replaying the
    /// session up to `cut` only when `cut` adds nothing but the previous Run's own
    /// facts, so any other change falls back to the full replay.
    async fn inherited_history(
        &self,
        target: ReplayTarget<'_>,
        view: &RunView,
        model: &maka_agent_engine::PreparedModel,
        target_digest: &str,
        cut: &maka_agent_state::session_history::HistoryCut,
    ) -> Result<Option<InheritedHistory>, RunError> {
        let Some(handoff) = self.handoffs.take(&view.spec.owner, &view.spec.session_id) else {
            return Ok(None);
        };
        if let Some(wire) = handoff.wire {
            *self.replay_cache.inherited_wire.lock().unwrap() = Some(wire);
        }
        let Some((prev, permit)) = handoff.prompt.and_then(|prefix| prefix.take()) else {
            return Ok(None);
        };
        if prev.run == view.run
            || !prev.stable_when_sealed
            || prev.target_digest != target_digest
            || prev.input_modalities != model.input_modalities()
            || prev.language != view.spec.language
            || prev.pinned != self.pinned_digest(view.baseline.as_ref())?
            || prev.source.current.through_sequence > cut.through_sequence
        {
            return Ok(None);
        }
        let reader = HistorySource::live(&self.state, cut);
        if !self
            .history
            .verify_single_run_tail(
                cut,
                prev.source.cut.through_sequence,
                prev.run,
                &prev.source.current,
            )
            .await?
        {
            return Ok(None);
        }
        let prev_view = reader.view(prev.run).await?;
        if prev_view.terminal.is_none()
            || !matches!(prev_view.spec.origin, RunOrigin::Local)
            || !self
                .no_base_change_in_delta(
                    &reader,
                    &prev_view,
                    prev.source.current_revision,
                    prev.previous_checkpoint_id.as_deref(),
                    None,
                )
                .await?
        {
            return Ok(None);
        }
        let Some(mut builder) = preparation::PromptBuilder::try_from_prefix(
            self.preparation_io()?,
            self.resources.clone(),
            &self.cancellation,
            &prev.prompt,
        )
        .await?
        else {
            return Ok(None);
        };
        let replay_cache::StepPromptPrefix {
            source,
            covered_through,
            previous_checkpoint_id,
            recorded,
            last_emitted_attempt,
            allowed_attempts,
            last_mcp_tools,
            prompt,
            ..
        } = prev;
        drop(prompt);
        drop(permit);
        self.semantic_tail_from(
            target,
            &reader,
            &prev_view,
            None,
            model.input_modalities(),
            &mut None,
            &mut builder,
            covered_through,
            source.current_revision,
            source.current_revision,
            recorded,
            last_emitted_attempt,
            allowed_attempts,
            replay::FailureNote::Include,
            None,
        )
        .await?;
        #[cfg(test)]
        {
            self.replay_cache
                .prefix_stats
                .lock()
                .unwrap()
                .inherited_hits += 1;
            replay_cache::record_session_prefix_stat(&self.execution.session_id, |s| {
                s.inherited_hits += 1;
            });
        }
        Ok(Some(InheritedHistory {
            builder,
            previous_checkpoint_id,
            last_mcp_tools,
        }))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Prompt prefix seeding captures the exact validated frontier and replay state"
    )]
    async fn seed_prompt_prefix(
        &self,
        view: &RunView,
        model: &maka_agent_engine::PreparedModel,
        source_evidence: &RequestSource,
        covered_through: u64,
        target_digest: String,
        system: Option<&SystemPrompt>,
        previous_checkpoint_id: Option<&str>,
        messages: &preparation::PromptBuilder,
        tail: &ReplayedTail,
        recorded_after: recovered::RecordedInputs,
        allowed_attempts: std::collections::BTreeSet<ModelAttemptId>,
        last_mcp_tools: LastMcpTools,
    ) -> Result<(), RunError> {
        if tail.compaction_request.is_some()
            || !recorded_after.unfinished_provider_calls.is_empty()
            || view.attempts.iter().any(|(id, a)| {
                allowed_attempts.contains(id)
                    && a.closed.is_none()
                    && !(a.interrupted.is_some()
                        && a.cleanup == maka_plugin_core::operation::OperationCleanup::Confirmed)
            })
            || !view.tools.values().all(|t| {
                t.accepted.is_some()
                    || t.prohibited_before_host.is_some()
                    || matches!(t.decision, Some(ToolDecision::Rejected { .. }))
            })
        {
            return Ok(());
        }
        let Some(prompt_bytes) = messages.prefix_snapshot_bytes().await else {
            return Ok(());
        };
        let pinned = self.pinned_digest(view.baseline.as_ref())?;
        let stable_when_sealed = view.tools.values().all(|tool| tool.accepted.is_some())
            && view
                .attempts
                .values()
                .all(|attempt| attempt.closed.is_some());
        let estimated_bytes = replay_cache::StepPromptPrefix::estimated_heap_bytes(
            prompt_bytes,
            source_evidence,
            &view.spec.input,
            view.baseline.as_ref(),
            &target_digest,
            system,
            previous_checkpoint_id,
            &recorded_after,
            &allowed_attempts,
            &last_mcp_tools,
            pinned.as_deref(),
        );
        if let Some(reservation) = self
            .resources
            .try_reserve_idle::<replay_cache::StepPromptPrefix>(estimated_bytes)
            && let Some(prompt_state) = messages.snapshot_prefix().await?
        {
            let next_prefix = replay_cache::StepPromptPrefix {
                run: view.run,
                control_version: view.control_version,
                source: source_evidence.clone(),
                input_ref: view.spec.input.clone(),
                baseline: view.baseline.clone(),
                covered_through,
                target_digest,
                input_modalities: model.input_modalities(),
                language: view.spec.language,
                system: system.cloned(),
                previous_checkpoint_id: previous_checkpoint_id.map(str::to_owned),
                recorded: recorded_after,
                allowed_attempts,
                last_emitted_attempt: tail.last_emitted_attempt,
                last_mcp_tools,
                pinned,
                stable_when_sealed,
                prompt: prompt_state,
            };
            let cached = reservation.commit(next_prefix);
            *self.replay_cache.prompt_prefix.lock().unwrap() = cached;
        }
        Ok(())
    }

    pub(super) async fn step_tool_model(
        &self,
        view: &RunView,
        request: &RequestSpec,
    ) -> Result<maka_agent_engine::PreparedModel, RunError> {
        if self.execution.run_id != view.run || self.log.id() != view.spec.session_id {
            return Err(RunError::InvalidInput(
                "tool model belongs to another execution".into(),
            ));
        }
        let reader = self.history_reader(view.run).await?;
        let frozen = self.frozen_input(&reader, view.run, request).await?;
        if request.request_contents != frozen.content_refs() {
            return Err(unsupported("frozen-tool-model-source-changed"));
        }
        let original = self.workers.spawn({
            let source = self.request_source(&frozen)?;
            async move { source.capture().await }
        });
        let mut model = original
            .await
            .map_err(|error| RunError::Internal(error.to_string()))??;
        let provenance: Value = self.decode(view.run, &request.provenance).await?;
        validate_model_input_policy(&provenance, &mut model)?;
        let binding = self.executor.binding(&model.provider)?;
        if !same_adapter(binding.source(), &frozen.adapter)
            || preparation::route_identity(&model.provider)? != frozen.route_identity
        {
            return Err(unsupported("frozen-tool-model-route-changed"));
        }
        let surface: CompositionSurface =
            self.decode(view.run, &request.composition.surface).await?;
        let recovery: FrozenRecovery = self
            .protocol_data(
                view.run,
                &request.recovery_contract,
                "recovery-contract-schema",
            )
            .await?;
        if recovery.request != request.request
            || recovery.adapter != frozen.adapter
            || recovery.protocol != format!("{PROTOCOL}/recovery")
            || recovery.version != VERSION
            || recovery.contract
                != original_recovery_contract(
                    &binding,
                    &model.provider,
                    &surface.tools,
                    frozen.operation,
                )
        {
            return Err(super::driver::source_authority_changed(
                "original model binding contract changed",
            ));
        }
        Ok(model)
    }

    async fn history_reader(&self, run: RunId) -> Result<HistorySource<'_>, RunError> {
        let view = self.state.frontier(run).await?;
        let history = self
            .state
            .session_history(view.spec.owner.clone(), view.spec.session_id.clone());
        let cut = history.capture().await?;
        Ok(HistorySource::live(&self.state, &cut))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Notification projection binds its original history cut, Cell evidence and target prompt"
    )]
    async fn append_notification(
        &self,
        reader: &HistorySource<'_>,
        view: &RunView,
        through: u64,
        notification: &maka_agent_state::cells::PendingNotification,
        knowledge: Option<&FrozenCellKnowledge>,
        modalities: maka_agent_facts::configuration::InputModalities,
        messages: &mut preparation::PromptBuilder,
    ) -> Result<Vec<ContentRef>, RunError> {
        let (message, mut dependencies) = preparation::project_cell_notification_from(
            reader.notification_source(),
            &maka_agent_state::artifacts::ArtifactScope {
                owner: view.spec.owner.clone(),
                session: view.spec.session_id.clone(),
                run: view.run,
                through,
            },
            notification,
            view.spec.language,
            self.media_projection(modalities),
            &self.resources,
            &self.cancellation,
        )
        .await?;
        messages.append_cell_message(message).await?;
        if let Some(knowledge) = knowledge {
            let (message, extra) = preparation::project_cell_knowledge(
                reader.notification_source(),
                &self.history,
                &maka_agent_state::artifacts::ArtifactScope {
                    owner: view.spec.owner.clone(),
                    session: view.spec.session_id.clone(),
                    run: view.run,
                    through: knowledge.through,
                },
                knowledge.cell,
                &knowledge.children,
                view.spec.language,
                self.media_projection(modalities),
                &self.resources,
                &self.cancellation,
            )
            .await?;
            messages.append_cell_message(message).await?;
            for reference in extra {
                if !dependencies.contains(&reference) {
                    dependencies.push(reference);
                }
            }
        }
        Ok(dependencies)
    }

    async fn selected_mcp_servers(
        &self,
        reader: &HistorySource<'_>,
        view: &RunView,
    ) -> Result<std::collections::BTreeMap<String, Vec<String>>, RunError> {
        #[derive(Deserialize, Default)]
        #[serde(rename_all = "camelCase")]
        struct McpSelection {
            #[serde(default)]
            definitions: Vec<ToolName>,
            #[serde(default)]
            internal_bindings: std::collections::BTreeMap<String, Option<String>>,
        }
        #[derive(Deserialize)]
        struct ToolName {
            name: String,
        }
        let selection: McpSelection = reader.decode(view.run, &view.spec.tool_selection).await?;
        let mut servers: std::collections::BTreeMap<String, Vec<String>> =
            std::collections::BTreeMap::new();
        for definition in selection.definitions {
            if !definition.name.starts_with("mcp__") {
                continue;
            }
            let Some(Some(generation)) = selection.internal_bindings.get(&definition.name) else {
                continue;
            };
            let Some(server) = generation
                .strip_prefix("mcp:")
                .and_then(|rest| rest.rsplit_once(':'))
                .map(|(server, _)| server)
            else {
                continue;
            };
            servers
                .entry(server.to_owned())
                .or_default()
                .push(definition.name);
        }
        for tools in servers.values_mut() {
            tools.sort();
        }
        Ok(servers)
    }

    async fn selected_mcp_tool_names(
        &self,
        reader: &HistorySource<'_>,
        run: RunId,
    ) -> Result<LastMcpTools, RunError> {
        let view = reader.view(run).await?;
        if !matches!(view.spec.backend, BackendSpec::Model { .. }) {
            return Ok(None);
        }
        let servers = self.selected_mcp_servers(reader, &view).await?;
        Ok(Some(
            servers
                .into_values()
                .flat_map(|tools| tools.into_iter())
                .collect(),
        ))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Message projection tracks source history, model capabilities, and predecessor MCP tool selection"
    )]
    fn project_message_input<'a>(
        &'a self,
        reader: &'a HistorySource<'_>,
        view: &'a RunView,
        input: &'a RunInput,
        modalities: maka_agent_facts::configuration::InputModalities,
        steering: bool,
        last_mcp_tools: Option<&'a mut LastMcpTools>,
        messages: &'a mut preparation::PromptBuilder,
    ) -> BoxFuture<'a, Result<(), RunError>> {
        Box::pin(async move {
            if matches!(input, RunInput::HistorySource { .. }) {
                return Err(unsupported(
                    "history-source-requires-bound-snapshot-projection",
                ));
            }
            let projects_user_message = matches!(
                input,
                RunInput::Continuation { .. }
                    | RunInput::CheckpointHandoff { .. }
                    | RunInput::Message { .. }
            );
            let mcp_section = if !steering
                && projects_user_message
                && matches!(view.spec.backend, BackendSpec::Model { .. })
                && let Some(previous) = last_mcp_tools
            {
                let servers = self.selected_mcp_servers(reader, view).await?;
                let (section, current) = mcp_context_section(&servers, previous.as_ref());
                *previous = Some(current);
                section
            } else {
                None
            };
            if matches!(
                input,
                RunInput::Continuation { .. } | RunInput::CheckpointHandoff { .. }
            ) {
                append_continuation_cue(view.spec.language, messages).await?;
                if let Some(section) = mcp_section {
                    messages
                        .append(maka_model::prompt::Message::user(section))
                        .await?;
                }
                return Ok(());
            }
            if let RunInput::Message {
                content,
                source_messages,
                ..
            } = input
            {
                let scope = maka_agent_state::artifacts::SessionScope {
                    owner: view.spec.owner.clone(),
                    session: view.spec.session_id.clone(),
                };
                if source_messages.is_empty() {
                    let projected_content = match mcp_section.as_deref() {
                        Some(section) => {
                            let mut cloned = content.clone();
                            append_mcp_section(&mut cloned, section);
                            std::borrow::Cow::Owned(cloned)
                        }
                        None => std::borrow::Cow::Borrowed(content),
                    };
                    messages
                        .append(
                            preparation::project_input_from(
                                reader.media_source(scope.clone().into()),
                                projected_content.as_ref(),
                                view.spec.language,
                                self.media_projection(modalities),
                                steering,
                                None,
                                None,
                                &self.resources,
                                &self.cancellation,
                            )
                            .await?,
                        )
                        .await?;
                } else {
                    let last = source_messages.len().saturating_sub(1);
                    for (index, source) in source_messages.iter().enumerate() {
                        let projected_content = if index == last {
                            match mcp_section.as_deref() {
                                Some(section) => {
                                    let mut cloned = source.message.content.clone();
                                    append_mcp_section(&mut cloned, section);
                                    std::borrow::Cow::Owned(cloned)
                                }
                                None => std::borrow::Cow::Borrowed(&source.message.content),
                            }
                        } else {
                            std::borrow::Cow::Borrowed(&source.message.content)
                        };
                        messages
                            .append(
                                preparation::project_input_from(
                                    reader.media_source(scope.clone().into()),
                                    projected_content.as_ref(),
                                    view.spec.language,
                                    self.media_projection(modalities),
                                    steering,
                                    source.message.origin.as_ref(),
                                    (self.include_user_message_ids
                                        && source.message.origin.is_none())
                                    .then_some(source.message.message_id.as_str()),
                                    &self.resources,
                                    &self.cancellation,
                                )
                                .await?,
                            )
                            .await?;
                    }
                }
                if !steering && let Some(reference) = &view.spec.work_facts_delta {
                    let delta = reader.decode(view.run, reference).await?;
                    messages
                        .append(Message::user(work_facts_text(&view.spec, delta)?))
                        .await?;
                }
            }
            Ok(())
        })
    }

    async fn latest_replan(
        &self,
        reader: &HistorySource<'_>,
        view: &RunView,
    ) -> Result<Option<(u64, RequestSpec)>, RunError> {
        if let HistorySource::Live { history, cut, .. } = reader
            && !history.has_risk_adjudication(cut, view.run).await?
        {
            return Ok(None);
        }
        let mut after = 0;
        let mut latest = None;
        loop {
            let page = self.replay_history(reader, view, after).await?;
            let Some(last) = page.last() else {
                break;
            };
            after = last.revision;
            for item in page {
                if let Fact::StepPrepared {
                    step,
                    adjudications,
                    ..
                } = &item.fact
                    && !adjudications.is_empty()
                {
                    // Admission binds the request's adjudications to this fact.
                    latest = Some((item.revision, *step));
                }
            }
        }
        match latest {
            Some((revision, step)) => Ok(Some((revision, reader.request(view.run, step).await?))),
            None => Ok(None),
        }
    }
    fn decode_replay_frozen_bytes(
        protocol: &str,
        protocol_version: u32,
        bytes: &[u8],
    ) -> Result<(Vec<FrozenNotification>, Vec<FrozenCellKnowledge>), RunError> {
        if protocol != PROTOCOL || protocol_version != VERSION {
            return Err(unsupported("frozen-input-protocol-version"));
        }
        let fields: ReplayFrozenFields = serde_json::from_slice(bytes)
            .map_err(|_| unsupported("frozen-input-manifest-schema"))?;
        Ok((fields.notifications, fields.recovered_cells))
    }

    async fn replay_frozen_fields(
        &self,
        reader: &HistorySource<'_>,
        run: RunId,
        request: &RequestSpec,
    ) -> Result<(Vec<FrozenNotification>, Vec<FrozenCellKnowledge>), RunError> {
        if request.protocol != PROTOCOL || request.protocol_version != VERSION {
            return Err(unsupported("frozen-input-protocol-version"));
        }
        let fields: ReplayFrozenFields =
            reader
                .decode(run, &request.request)
                .await
                .map_err(|error| match error {
                    RunError::Json(_) => unsupported("frozen-input-manifest-schema"),
                    other => other,
                })?;
        Ok((fields.notifications, fields.recovered_cells))
    }

    async fn frozen_input(
        &self,
        reader: &HistorySource<'_>,
        run: RunId,
        request: &RequestSpec,
    ) -> Result<FrozenInput, RunError> {
        if request.protocol != PROTOCOL || request.protocol_version != VERSION {
            return Err(unsupported("frozen-input-protocol-version"));
        }
        let surface: CompositionSurface = reader.decode(run, &request.composition.surface).await?;
        super::driver::validate_tool_digest(request, &surface)?;
        let value: Value = reader.decode(run, &request.request).await?;
        let frozen: FrozenInput = serde_json::from_value(value)
            .map_err(|_| unsupported("frozen-input-manifest-schema"))?;
        hydrate_frozen_input(frozen, |reference| async move {
            reader.decode(run, &reference).await
        })
        .await
    }
    async fn restore_frozen(
        &self,
        reader: &HistorySource<'_>,
        run: RunId,
        request: &RequestSpec,
        frozen: &FrozenInput,
    ) -> Result<maka_agent_engine::prepared_prompt::PreparedPrompt, RunError> {
        if request.protocol != PROTOCOL || request.protocol_version != VERSION {
            return Err(unsupported("frozen-input-protocol"));
        }
        if request.request_contents != frozen.content_refs() {
            return Err(unsupported("frozen-input-content-dependencies"));
        }
        let prompt = frozen
            .restore_prompt(
                self.preparation_io()?,
                self.resources.clone(),
                reader.content_source(),
                run,
                &self.cancellation,
            )
            .await?;
        Ok(prompt
            .with_frozen_transport(frozen.instructions.as_deref(), frozen.normalization.clone()))
    }
    pub(super) fn check_pinned_window(
        &self,
        model: &maka_agent_engine::PreparedModel,
        budget: &maka_agent_facts::context::PreparedContextBreakdown,
        memory: Option<&maka_agent_facts::memory::MemoryProjection>,
    ) -> Result<(), RunError> {
        if let Some(memory) = memory {
            memory
                .check_window(
                    model.context.as_ref().and_then(|context| {
                        maka_agent_facts::context::effective_input_limit(
                            context.model_context_window,
                            context.context_window,
                        )
                    }),
                    budget.fixed_tokens(),
                )
                .map_err(RunError::InvalidInput)?;
        }
        Ok(())
    }

    async fn append_pinned(
        &self,
        messages: &mut preparation::PromptBuilder,
    ) -> Result<(), RunError> {
        if self.allows_memory_replay()
            && let Some(memory) = &self.memory
            && !memory.entries.is_empty()
        {
            messages
                .append_pinned_memory(memory.pinned_message().map_err(RunError::Json)?)
                .await?;
        }
        Ok(())
    }

    pub(super) async fn append_pinned_for_baseline(
        &self,
        messages: &mut preparation::PromptBuilder,
        run: RunId,
        baseline: Option<&ContentRef>,
    ) -> Result<(), RunError> {
        if let Some(memory) = self.active_memory_for_baseline(run, baseline).await?
            && !memory.entries.is_empty()
        {
            messages
                .append_pinned_memory(memory.pinned_message().map_err(RunError::Json)?)
                .await?;
        }
        Ok(())
    }
    async fn append_frozen_base(
        &self,
        target: ReplayTarget<'_>,
        reader: &HistorySource<'_>,
        run: RunId,
        request: &RequestSpec,
        frozen: &FrozenInput,
        messages: &mut preparation::PromptBuilder,
    ) -> Result<(), RunError> {
        let prompt = self.restore_frozen(reader, run, request, frozen).await?;
        let result = async {
            let source = prompt
                .recipes()
                .ok_or_else(|| unsupported("frozen-recipe-source"))?;
            let mut cursor = source.open(0);
            while let Some(recipe) = cursor.next().await? {
                if recipe.is_pinned_memory() {
                    continue;
                }
                if !matches!(
                    recipe,
                    maka_agent_facts::model::prompt_source::source::MessageRecipe::System { .. }
                ) && let Some(recipe) = target.recipe(recipe).await?
                {
                    messages.append_recipe(&recipe).await?;
                }
            }
            Ok(())
        }
        .await;
        prompt
            .close()
            .await
            .map_err(|error| self.cleanup.preparation_failed(error))?;
        result
    }
    async fn request_base(
        &self,
        target: ReplayTarget<'_>,
        reader: &HistorySource<'_>,
        run: RunId,
        request: &RequestSpec,
        messages: &mut preparation::PromptBuilder,
    ) -> Result<(RequestSource, Option<SystemPrompt>), RunError> {
        let frozen = self.frozen_input(reader, run, request).await?;
        self.append_frozen_base(target, reader, run, request, &frozen, messages)
            .await?;
        let source: RequestSource = reader.decode(run, &request.source_capture).await?;
        let system = frozen.system;
        Ok((source, system))
    }

    async fn decode<T: serde::de::DeserializeOwned>(
        &self,
        run: RunId,
        reference: &ContentRef,
    ) -> Result<T, RunError> {
        let bytes = self.state.content(run, reference.clone()).await?;
        serde_json::from_slice(&bytes).map_err(RunError::Json)
    }

    async fn protocol_data<T: serde::de::DeserializeOwned>(
        &self,
        run: RunId,
        reference: &ContentRef,
        feature: &str,
    ) -> Result<T, RunError> {
        let bytes = self.state.content(run, reference.clone()).await?;
        serde_json::from_slice(&bytes).map_err(|_| unsupported(feature))
    }

    /// Computes replay evidence only. The Owner alone creates/adopts the new claim and Run.
    pub(super) async fn prepare_continuation(
        &self,
        source_run: RunId,
        memory: Option<&maka_agent_facts::memory::MemoryProjection>,
        mut system: Option<SystemPrompt>,
    ) -> Result<PreparedContinuation, RunError> {
        let reader = &self.history_reader(source_run).await?;
        use maka_agent_facts::continuation::{
            REPLAY_VERSION, ReplayEvidence, RunBoundary, SessionBase,
        };
        let original = self.state.frontier(source_run).await?;
        if original.terminal.is_none()
            || original.spec.session_id != self.execution.session_id
            || source_run == self.execution.run_id
        {
            return Err(RunError::InvalidInput(
                "continuation requires a sealed source and fresh target in the same Session".into(),
            ));
        }
        let resolved = self
            .state
            .session_history(
                original.spec.owner.clone(),
                original.spec.session_id.clone(),
            )
            .continuation_source(source_run, original.revision)
            .await?;
        let base = SessionBase {
            high_water: resolved.base.through_sequence,
            digest: resolved.base.digest,
        };
        let model = self.source.capture().await?;
        // Admission seals the inherited source; native preflight may replace its
        // opaque state before ordinary inference performs replay admission.
        let cut = self.history.capture().await?;
        let target = if self.initial_switch_plan(&cut, &model).await?.is_some() {
            ReplayTarget::new(&model, ModelOperation::CodexCompaction).converting()
        } else {
            ReplayTarget::new(&model, ModelOperation::Inference)
        };
        let mut messages = preparation::PromptBuilder::new(
            self.preparation_io()?,
            self.resources.clone(),
            &self.cancellation,
        )
        .await?;
        if let Err(original) = async {
            if let Some(memory) = memory
                && !memory.entries.is_empty()
            {
                messages
                    .append_pinned_memory(memory.pinned_message().map_err(RunError::Json)?)
                    .await?;
            }
            self.inherited_messages(
                target,
                reader,
                source_run,
                original.spec.language,
                model.input_modalities(),
                &mut system,
                &mut messages,
            )
            .await?;
            append_continuation_cue(original.spec.language, &mut messages).await?;
            if !messages.has_non_system_messages() {
                return Err(RunError::InvalidInput(
                    "continuation source has no user prompt".into(),
                ));
            }
            Ok(())
        }
        .await
        {
            return Err(match messages.close().await {
                Ok(()) => original,
                Err(close) => {
                    let error = preparation::preparation_cleanup_error(original, close);
                    self.cleanup.observe(&error);
                    error
                }
            });
        }
        let settings = PromptSettings {
            operation: ModelOperation::Inference,
            codex: model
                .context
                .as_ref()
                .and_then(|context| context.codex.as_ref()),
            language: original.spec.language,
            provider: &model.provider,
            options: &model.options,
            context_window: model
                .context
                .as_ref()
                .and_then(|context| context.model_context_window),
            tool_choice: ToolChoiceMode::Auto,
        };
        let mut rendered = system.map(|system| system.text).unwrap_or_default();
        if !rendered.is_empty() {
            rendered.push_str("\n\n");
        }
        rendered.push_str(&format!(
            "{}\n{}",
            maka_agent_facts::i18n::session::context_data_heading(original.spec.language),
            json!({"cwd":original.spec.workspace,"sessionId":original.spec.session_id})
        ));
        let prompt = preparation::prepare_prompt(
            messages,
            &settings,
            &self.cancellation,
            Some(Arc::new(rendered)),
            ModelPurpose::Main,
            None,
        )
        .await?;
        let result = async {
            preparation::validate_replay_boundary(&prompt).await?;
            Ok(PreparedContinuation {
                source: RunBoundary {
                    execution: ExecutionIdentity {
                        session_id: original.spec.session_id.clone(),
                        turn_id: original.spec.turn_id.clone(),
                        run_id: source_run,
                    },
                    high_water: original.revision,
                    digest: resolved.digest,
                },
                base,
                replay: ReplayEvidence {
                    version: REPLAY_VERSION,
                    digest: maka_agent_engine::digest(&prompt.model().identity())?,
                    route_identity: preparation::route_identity(&model.provider)?,
                },
            })
        }
        .await;
        prompt
            .close()
            .await
            .map_err(|error| self.cleanup.preparation_failed(error))?;
        result
    }

    fn canonical_messages<'a>(
        &'a self,
        target: ReplayTarget<'a>,
        cut: &'a maka_agent_state::session_history::HistoryCut,
        modalities: maka_agent_facts::configuration::InputModalities,
        language: maka_agent_facts::language::Language,
        messages: &'a mut preparation::PromptBuilder,
    ) -> BoxFuture<'a, Result<(Option<String>, LastMcpTools), RunError>> {
        Box::pin(async move {
            let reader = HistorySource::live(&self.state, cut);
            self.project_history(target, &reader, None, modalities, language, messages)
                .await
                .map(|(previous, _, last_mcp, _)| (previous, last_mcp))
        })
    }

    fn project_history<'a>(
        &'a self,
        target: ReplayTarget<'a>,
        reader: &'a HistorySource<'_>,
        prefix_attempt: Option<ModelAttemptId>,
        modalities: maka_agent_facts::configuration::InputModalities,
        language: maka_agent_facts::language::Language,
        messages: &'a mut preparation::PromptBuilder,
    ) -> BoxFuture<'a, Result<ProjectedHistory, RunError>> {
        Box::pin(async move {
            struct Frame<'reader, 'source: 'reader> {
                reader: std::borrow::Cow<'reader, HistorySource<'source>>,
                covered: u64,
                order: std::collections::BTreeMap<u64, (RunId, u64)>,
            }
            let mut last_mcp_tools = None;
            let (
                mut current,
                mut frames,
                mut covered,
                previous_checkpoint_id,
                mut order,
                compacted_baseline,
            ) = box_future(|| async {
                let mut current = std::borrow::Cow::Borrowed(reader);
                let mut frames = Vec::new();
                loop {
                    let reader = current.as_ref();
                    if let Some(snapshot) = reader.as_snapshot() {
                        let manifest = snapshot.manifest().await?;
                        manifest
                            .validate()
                            .map_err(|error| RunError::InvalidInput(error.into()))?;
                        if matches!(
                            manifest.origin,
                            maka_agent_facts::history_snapshot::Origin::Imported { .. }
                        ) {
                            self.imported_messages(
                                target,
                                snapshot,
                                reader.source_path(),
                                modalities,
                                language,
                                messages,
                            )
                            .await?;
                            return Ok((
                                current,
                                frames,
                                None,
                                None,
                                std::collections::BTreeMap::new(),
                                None,
                            ));
                        }
                    }
                    let (base, mut order, min_seen) = if let Some((history, cut)) = reader.as_live()
                    {
                        let plan = history.project_base_plan(cut).await?;
                        let (base, min_seen) = match plan.base {
                            maka_agent_state::session_history::ProjectBase::None => (None, None),
                            maka_agent_state::session_history::ProjectBase::Compacted {
                                sequence,
                                id,
                                run,
                                baseline,
                            } => (
                                Some(ProjectScanBase::Compacted { id, run, baseline }),
                                Some(sequence),
                            ),
                            maka_agent_state::session_history::ProjectBase::Request {
                                sequence,
                                run,
                                request,
                            } => (
                                Some(ProjectScanBase::Request {
                                    sequence,
                                    run,
                                    request,
                                }),
                                Some(sequence),
                            ),
                            maka_agent_state::session_history::ProjectBase::Snapshot {
                                sequence,
                                run,
                            } => (Some(ProjectScanBase::Snapshot { sequence, run }), Some(sequence)),
                            maka_agent_state::session_history::ProjectBase::UnsupportedNonLocal {
                                ..
                            } => {
                                return Err(unsupported("historical-installation-backend"));
                            }
                        };
                        (base, plan.order, min_seen)
                    } else {
                        scan_snapshot_base_plan(reader).await?
                    };
                    let (covered, previous_checkpoint_id, compacted_baseline) = match base {
                        None => (None, None, None),
                        Some(ProjectScanBase::Request {
                            sequence,
                            run,
                            request,
                        }) => {
                            self.request_base(target, reader, run, &request, messages)
                                .await?;
                            last_mcp_tools = self.selected_mcp_tool_names(reader, run).await?;
                            (
                                Some(sequence),
                                self.request_checkpoint(reader, run, &request).await?,
                                None,
                            )
                        }
                        Some(ProjectScanBase::Compacted { id, run, baseline }) => {
                            let capture = self
                                .append_compacted(
                                    reader, run, &baseline, target, language, messages,
                                )
                                .await?;
                            let through = capture.current.through_sequence;
                            // A proactive summary can cover an earlier sequence than the
                            // ContextCompacted adoption fact; collect any tail items between.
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
                                    let (items, next) =
                                        reader.previous_page(Some(bound), 256).await?;
                                    let mut done = false;
                                    for item in items.into_iter().rev() {
                                        if item.sequence <= through {
                                            done = true;
                                            break;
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
                            let anchor = (frames.is_empty() && run == self.execution.run_id)
                                .then_some(baseline);
                            (Some(through), Some(id.to_string()), anchor)
                        }
                        Some(ProjectScanBase::Snapshot { sequence, run }) => {
                            let nested = reader.nested(run).await?;
                            frames.push(Frame {
                                reader: current,
                                covered: sequence,
                                order,
                            });
                            current = std::borrow::Cow::Owned(nested);
                            continue;
                        }
                    };
                    return Ok::<_, RunError>((
                        current,
                        frames,
                        covered,
                        previous_checkpoint_id,
                        order,
                        compacted_baseline,
                    ));
                }
            })
            .await?;
            loop {
                let reader = current.as_ref();
                let mut tail = ReplayedTail::default();
                let mut compacted_tail = None;
                let single_current_run = frames.is_empty()
                    && compacted_baseline.is_some()
                    && order.values().all(|(run, _)| *run == self.execution.run_id);
                if let Some((history, cut)) = reader.as_live() {
                    const REPLAY_BATCH_RUNS: usize = 16;
                    let ordered: Vec<(u64, RunId, u64)> = order
                        .into_iter()
                        .map(|(admission, (run, through))| (admission, run, through))
                        .collect();
                    let mut idx = 0;
                    while idx < ordered.len() {
                        let end = (idx + REPLAY_BATCH_RUNS).min(ordered.len());
                        let mut batch = history
                            .runs_replay_batch(
                                cut,
                                covered,
                                ordered[idx..end].to_vec(),
                                REPLAY_BATCH_BUDGET,
                            )
                            .await?;
                        idx += batch.consumed.max(1);
                        let raw_steps: Vec<_> = batch
                            .entries
                            .iter_mut()
                            .map(|entry| std::mem::take(&mut entry.steps))
                            .collect();
                        let decoded_steps: Vec<BTreeMap<StepId, replay_cache::ReplayStep>> =
                            if raw_steps.iter().any(|steps| !steps.is_empty()) {
                                tokio::task::spawn_blocking(move || {
                                    raw_steps
                                        .into_iter()
                                        .map(|steps| {
                                            let mut map = BTreeMap::new();
                                            for (step_id, step_data) in steps {
                                                map.insert(
                                                    step_id,
                                                    Self::decode_batched_step(&step_data)?,
                                                );
                                            }
                                            Ok::<_, RunError>(map)
                                        })
                                        .collect::<Result<Vec<_>, _>>()
                                })
                                .await
                                .map_err(|error| {
                                    RunError::Internal(format!(
                                        "replay batch decode task failed: {error}"
                                    ))
                                })??
                            } else {
                                vec![BTreeMap::new(); batch.entries.len()]
                            };
                        for (entry, mut step_cache) in batch.entries.into_iter().zip(decoded_steps)
                        {
                            let run = entry.run;
                            let after = entry.after_revision;
                            let view = entry.view;
                            if let Some(input_bytes) = entry.input_bytes {
                                let input: RunInput =
                                    serde_json::from_slice(&input_bytes).map_err(RunError::Json)?;
                                self.project_message_input(
                                    reader,
                                    &view,
                                    &input,
                                    modalities,
                                    false,
                                    Some(&mut last_mcp_tools),
                                    messages,
                                )
                                .await?;
                            }
                            let facts: Vec<Arc<RecordedFact>> =
                                entry.facts.into_iter().map(Arc::new).collect();
                            let mut tool_calls = entry.tool_calls;
                            let preloaded = (!entry.inline_contents.is_empty())
                                .then(|| Arc::new(entry.inline_contents));
                            let attempt = (run == self.execution.run_id)
                                .then_some(prefix_attempt)
                                .flatten();
                            let (knowledge, recorded, allowed_attempts) = self
                                .semantic_tail_with_caches(
                                    target,
                                    reader,
                                    &view,
                                    attempt,
                                    modalities,
                                    &mut None,
                                    messages,
                                    after,
                                    0,
                                    after,
                                    recovered::RecordedInputs::default(),
                                    None,
                                    std::collections::BTreeSet::new(),
                                    replay::FailureNote::Include,
                                    Some((0, facts.as_slice())),
                                    &mut step_cache,
                                    &mut tool_calls,
                                    preloaded.as_ref(),
                                )
                                .await?;
                            if single_current_run && run == self.execution.run_id {
                                tail = knowledge;
                                compacted_tail = compacted_baseline.as_ref().map(|baseline| {
                                    CompactedTailState {
                                        baseline: baseline.clone(),
                                        covered_through: after,
                                        revision: view.revision,
                                        recorded,
                                        allowed_attempts,
                                    }
                                });
                            } else if run == self.execution.run_id {
                                tail = knowledge;
                            }
                        }
                    }
                } else {
                    for (admission, (run, through)) in order {
                        let after = match covered {
                            Some(covered) if admission <= covered => {
                                reader.run_revision_through(run, covered).await?
                            }
                            _ => 0,
                        };
                        if after >= through {
                            continue;
                        }
                        let source = reader.run_source(run).await?;
                        if matches!(source.spec.backend, BackendSpec::Historical {}) {
                            continue;
                        }
                        let view = reader.view(run).await?;
                        if !covered.is_some_and(|covered| admission <= covered) {
                            let input: RunInput = reader.decode(run, &view.spec.input).await?;
                            self.project_message_input(
                                reader,
                                &view,
                                &input,
                                modalities,
                                false,
                                Some(&mut last_mcp_tools),
                                messages,
                            )
                            .await?;
                        }
                        let attempt = (run == self.execution.run_id)
                            .then_some(prefix_attempt)
                            .flatten();
                        if single_current_run && run == self.execution.run_id {
                            let (knowledge, recorded, allowed_attempts) = self
                                .semantic_tail_from(
                                    target,
                                    reader,
                                    &view,
                                    attempt,
                                    modalities,
                                    &mut None,
                                    messages,
                                    after,
                                    0,
                                    after,
                                    recovered::RecordedInputs::default(),
                                    None,
                                    std::collections::BTreeSet::new(),
                                    replay::FailureNote::Include,
                                    None,
                                )
                                .await?;
                            tail = knowledge;
                            compacted_tail =
                                compacted_baseline
                                    .as_ref()
                                    .map(|baseline| CompactedTailState {
                                        baseline: baseline.clone(),
                                        covered_through: after,
                                        revision: view.revision,
                                        recorded,
                                        allowed_attempts,
                                    });
                        } else {
                            let knowledge = self
                                .semantic_tail(
                                    target,
                                    reader,
                                    &view,
                                    attempt,
                                    modalities,
                                    &mut None,
                                    messages,
                                    after,
                                    replay::FailureNote::Include,
                                )
                                .await?;
                            if run == self.execution.run_id {
                                tail = knowledge;
                            }
                        }
                    }
                }
                let Some(frame) = frames.pop() else {
                    return Ok((previous_checkpoint_id, tail, last_mcp_tools, compacted_tail));
                };
                current = frame.reader;
                covered = Some(frame.covered);
                order = frame.order;
            }
        })
    }

    async fn request_checkpoint(
        &self,
        reader: &HistorySource<'_>,
        run: RunId,
        request: &RequestSpec,
    ) -> Result<Option<String>, RunError> {
        let evidence: maka_agent_facts::context::RequestContextEvidence =
            reader.decode(run, &request.provenance).await?;
        Ok(evidence.previous_checkpoint_id)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Inherited replay keeps its original source, target, model capabilities and mutable prompt owners explicit"
    )]
    fn inherited_messages<'a>(
        &'a self,
        target: ReplayTarget<'a>,
        reader: &'a HistorySource<'_>,
        mut source_run: RunId,
        language: maka_agent_facts::language::Language,
        modalities: maka_agent_facts::configuration::InputModalities,
        system: &'a mut Option<SystemPrompt>,
        messages: &'a mut preparation::PromptBuilder,
    ) -> BoxFuture<'a, Result<(Option<String>, LastMcpTools), RunError>> {
        Box::pin(async move {
            let mut ancestry = Vec::new();
            let mut seen = std::collections::BTreeSet::new();
            loop {
                if !seen.insert(source_run) {
                    return Err(RunError::InvalidInput(
                        "continuation ancestry is cyclic".into(),
                    ));
                }
                let prior = reader.view(source_run).await?;
                if prior.spec.session_id != self.execution.session_id {
                    return Err(RunError::InvalidInput(
                        "continuation ancestry crosses Sessions".into(),
                    ));
                }
                let input: RunInput = reader.decode(source_run, &prior.spec.input).await?;
                let predecessor = input
                    .inherited_claim()
                    .map(|claim| claim.source.execution.run_id);
                ancestry.push((prior, input));
                let Some(predecessor) = predecessor else {
                    break;
                };
                source_run = predecessor;
            }
            #[expect(
                clippy::large_enum_variant,
                reason = "Replay resolves one history base at a time and keeps that captured base inline"
            )]
            enum Base {
                Request { after: u64, request: RequestSpec },
                Compacted { id: FactId, baseline: ContentRef },
            }
            let mut selected = None;
            for (index, (prior, _)) in ancestry.iter().enumerate() {
                let mut after = 0;
                let mut base = None;
                while after < prior.revision {
                    let page = reader.history(prior.run, after, 256).await?;
                    if page.is_empty() {
                        break;
                    }
                    for fact in page {
                        if fact.revision > prior.revision {
                            break;
                        }
                        after = fact.revision;
                        match fact.fact {
                            Fact::StepPrepared {
                                step,
                                adjudications,
                                ..
                            } if !adjudications.is_empty() => {
                                let request = reader.request(prior.run, step).await?;
                                if !request.adjudications.is_empty() {
                                    base = Some(Base::Request { after, request });
                                }
                            }
                            Fact::ContextCompacted { baseline } => {
                                base = Some(Base::Compacted {
                                    id: fact.id,
                                    baseline,
                                })
                            }
                            _ => {}
                        }
                    }
                }
                if let Some(base) = base {
                    selected = Some((index, base));
                    break;
                }
            }
            if let Some((index, base)) = selected {
                let run = ancestry[index].0.run;
                let (previous, covered, request_after, mut last_mcp_tools) = match base {
                    Base::Request { after, request } => {
                        let (_, baseline) = self
                            .request_base(target, reader, run, &request, messages)
                            .await?;
                        *system = baseline;
                        let last_mcp = self.selected_mcp_tool_names(reader, run).await?;
                        (
                            self.request_checkpoint(reader, run, &request).await?,
                            None,
                            Some(after),
                            last_mcp,
                        )
                    }
                    Base::Compacted { id, baseline } => {
                        let capture = self
                            .append_compacted(reader, run, &baseline, target, language, messages)
                            .await?;
                        let (anchor, anchor_input) = &ancestry[index];
                        if !run_went_through_skill_preparation(
                            &anchor.spec.trigger,
                            &anchor.spec.session_id,
                            anchor_input,
                        ) {
                            let history = self.state.session_history(
                                anchor.spec.owner.clone(),
                                anchor.spec.session_id.clone(),
                            );
                            let before = history.capture_before(anchor.run).await?;
                            inherit_prior_skills(&self.state, &history, before, system).await?;
                        }
                        (
                            Some(id.to_string()),
                            Some(capture.current.through_sequence),
                            None,
                            None,
                        )
                    }
                };
                for (position, (prior, input)) in
                    ancestry.into_iter().enumerate().take(index + 1).rev()
                {
                    merge_input_skills(system, &input)?;
                    let admission = reader.run_source(prior.run).await?.admission_sequence;
                    let after = match (position == index).then_some(request_after).flatten() {
                        Some(after) => after,
                        None => match covered {
                            Some(through) if admission <= through => {
                                reader.run_revision_through(prior.run, through).await?
                            }
                            _ => 0,
                        },
                    };
                    if !(position == index && request_after.is_some())
                        && !covered.is_some_and(|through| admission <= through)
                    {
                        self.project_message_input(
                            reader,
                            &prior,
                            &input,
                            modalities,
                            false,
                            Some(&mut last_mcp_tools),
                            messages,
                        )
                        .await?;
                    }
                    let _ = self
                        .semantic_tail(
                            target,
                            reader,
                            &prior,
                            None,
                            modalities,
                            system,
                            messages,
                            after,
                            replay::FailureNote::Omit,
                        )
                        .await?;
                }
                Ok((previous, last_mcp_tools))
            } else {
                let (root, root_input) = ancestry.last().expect("source ancestry");
                let history = self
                    .state
                    .session_history(root.spec.owner.clone(), root.spec.session_id.clone());
                let cut = history.capture_before(root.run).await?;
                if !run_went_through_skill_preparation(
                    &root.spec.trigger,
                    &root.spec.session_id,
                    root_input,
                ) {
                    inherit_prior_skills(&self.state, &history, cut.clone(), system).await?;
                }
                let (previous, mut last_mcp_tools) = self
                    .canonical_messages(target, &cut, modalities, language, messages)
                    .await?;
                for (prior, input) in ancestry.into_iter().rev() {
                    merge_input_skills(system, &input)?;
                    self.project_message_input(
                        reader,
                        &prior,
                        &input,
                        modalities,
                        false,
                        Some(&mut last_mcp_tools),
                        messages,
                    )
                    .await?;
                    let _ = self
                        .semantic_tail(
                            target,
                            reader,
                            &prior,
                            None,
                            modalities,
                            system,
                            messages,
                            0,
                            replay::FailureNote::Omit,
                        )
                        .await?;
                }
                Ok((previous, last_mcp_tools))
            }
        })
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Semantic replay keeps the exact history frontier and mutable prompt owners in one borrowed scope"
    )]
    fn semantic_tail<'a>(
        &'a self,
        target: ReplayTarget<'a>,
        reader: &'a HistorySource<'_>,
        view: &'a RunView,
        prefix_attempt: Option<ModelAttemptId>,
        modalities: maka_agent_facts::configuration::InputModalities,
        system: &'a mut Option<SystemPrompt>,
        messages: &'a mut preparation::PromptBuilder,
        after_revision: u64,
        failure_note: replay::FailureNote,
    ) -> BoxFuture<'a, Result<ReplayedTail, RunError>> {
        Box::pin(async move {
            let (tail, _, _) = self
                .semantic_tail_from(
                    target,
                    reader,
                    view,
                    prefix_attempt,
                    modalities,
                    system,
                    messages,
                    after_revision,
                    0,
                    after_revision,
                    recovered::RecordedInputs::default(),
                    None,
                    std::collections::BTreeSet::new(),
                    failure_note,
                    None,
                )
                .await?;
            Ok(tail)
        })
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Incremental semantic replay extends an exact prior frontier without re-scanning earlier revisions"
    )]
    fn semantic_tail_from<'a>(
        &'a self,
        target: ReplayTarget<'a>,
        reader: &'a HistorySource<'_>,
        view: &'a RunView,
        prefix_attempt: Option<ModelAttemptId>,
        modalities: maka_agent_facts::configuration::InputModalities,
        system: &'a mut Option<SystemPrompt>,
        messages: &'a mut preparation::PromptBuilder,
        covered_through: u64,
        recorded_after: u64,
        start_after: u64,
        base_recorded: recovered::RecordedInputs,
        last_emitted_attempt: Option<ModelAttemptId>,
        allowed_attempts: std::collections::BTreeSet<ModelAttemptId>,
        failure_note: replay::FailureNote,
        prefetched: Option<(u64, &'a [Arc<RecordedFact>])>,
    ) -> BoxFuture<'a, Result<TailReplayOutcome, RunError>> {
        Box::pin(async move {
            let mut step_cache = BTreeMap::new();
            let mut tool_calls = BTreeMap::new();
            let mut preloaded: Option<Arc<BTreeMap<ContentRef, Arc<[u8]>>>> = None;
            let mut batch_facts: Option<Vec<Arc<RecordedFact>>> = None;
            let has_warm_history =
                self.live_replay(reader, view.run) && self.replay_cache.has_history();
            if recorded_after == 0
                && prefetched.is_none()
                && !has_warm_history
                && view.revision > 64
                && let Some((history, cut)) = reader.as_live()
            {
                let mut batch = history
                    .runs_replay_batch(
                        cut,
                        None,
                        vec![(0, view.run, view.revision)],
                        REPLAY_BATCH_BUDGET,
                    )
                    .await?;
                if let Some(entry) = batch.entries.pop() {
                    step_cache = Self::decode_batched_steps(entry.steps).await?;
                    tool_calls = entry.tool_calls;
                    if !entry.inline_contents.is_empty() {
                        preloaded = Some(Arc::new(entry.inline_contents));
                    }
                    batch_facts = Some(
                        entry
                            .facts
                            .into_iter()
                            .take_while(|fact| fact.revision <= view.revision)
                            .map(Arc::new)
                            .collect(),
                    );
                }
            }
            let effective_prefetched = match batch_facts.as_deref() {
                Some(facts) => Some((0, facts)),
                None => prefetched,
            };
            self.semantic_tail_with_caches(
                target,
                reader,
                view,
                prefix_attempt,
                modalities,
                system,
                messages,
                covered_through,
                recorded_after,
                start_after,
                base_recorded,
                last_emitted_attempt,
                allowed_attempts,
                failure_note,
                effective_prefetched,
                &mut step_cache,
                &mut tool_calls,
                preloaded.as_ref(),
            )
            .await
        })
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Incremental semantic replay extends an exact prior frontier and reuses per-run step and tool-call caches"
    )]
    fn semantic_tail_with_caches<'a>(
        &'a self,
        target: ReplayTarget<'a>,
        reader: &'a HistorySource<'_>,
        view: &'a RunView,
        prefix_attempt: Option<ModelAttemptId>,
        modalities: maka_agent_facts::configuration::InputModalities,
        system: &'a mut Option<SystemPrompt>,
        messages: &'a mut preparation::PromptBuilder,
        covered_through: u64,
        recorded_after: u64,
        start_after: u64,
        base_recorded: recovered::RecordedInputs,
        last_emitted_attempt: Option<ModelAttemptId>,
        allowed_attempts: std::collections::BTreeSet<ModelAttemptId>,
        failure_note: replay::FailureNote,
        prefetched: Option<(u64, &'a [Arc<RecordedFact>])>,
        step_cache: &'a mut BTreeMap<StepId, replay_cache::ReplayStep>,
        tool_calls: &'a mut BTreeMap<ToolKey, maka_agent_facts::model::ModelToolCall>,
        preloaded: Option<&'a PreloadedContents>,
    ) -> BoxFuture<'a, Result<TailReplayOutcome, RunError>> {
        Box::pin(async move {
            let recorded = self
                .recorded_inputs_from(
                    reader,
                    view,
                    covered_through,
                    recorded_after,
                    base_recorded,
                    prefetched,
                    step_cache,
                    tool_calls,
                )
                .await?;
            let mut replay = replay::TailReplay::new(
                self,
                target,
                reader,
                view,
                prefix_attempt,
                modalities,
                system,
                messages,
                recorded,
                step_cache,
                tool_calls,
                preloaded,
                failure_note,
            )
            .with_prefix_state(last_emitted_attempt, allowed_attempts);
            let mut after = start_after;
            loop {
                let page = self
                    .replay_history_prefetched(reader, view, after, prefetched)
                    .await?;
                if page.is_empty() {
                    break;
                }
                for fact in &page {
                    after = fact.revision;
                    if let Some(work) = replay.apply(fact)? {
                        work.await?;
                    }
                }
            }
            replay.finish_with_state().await
        })
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Accepted-result projection binds the exact history cut, Cell evidence and model capabilities"
    )]
    async fn project_accepted(
        &self,
        reader: &HistorySource<'_>,
        view: &RunView,
        through: u64,
        original_cells: &BTreeMap<maka_agent_facts::cells::CellId, FrozenCellKnowledge>,
        evidence: maka_agent_facts::tool_output::AcceptedToolResult,
        modalities: maka_agent_facts::configuration::InputModalities,
        inline_return: Option<&[u8]>,
    ) -> Result<maka_model::prompt::ToolOutput, RunError> {
        use maka_agent_facts::tool_output::AcceptedToolResult;
        use maka_model::prompt::ToolOutput;
        use maka_plugin_core::operation::{OperationOutcome, OperationResult, Receipt};
        let language = view.spec.language;
        let evidence = match evidence {
            AcceptedToolResult::ObservedOperation { reply } => AcceptedToolResult::Operation {
                reply: reader.operation_reply(view.run, &reply).await?,
                result: None,
            },
            evidence => evidence,
        };
        Ok(match evidence {
            AcceptedToolResult::Local { result }
            | AcceptedToolResult::Host { result }
            | AcceptedToolResult::Operation {
                result: Some(result),
                ..
            } => {
                self.returned_projection(reader, view, through, &result, inline_return, modalities)
                    .await?
            }
            AcceptedToolResult::Operation {
                reply,
                result: None,
            } => match reply.receipt {
                Receipt::Recorded {
                    outcome:
                        OperationOutcome::Returned {
                            result: OperationResult::Success { value },
                        },
                    ..
                } => ToolOutput::Json(value),
                Receipt::Recorded {
                    outcome:
                        OperationOutcome::Returned {
                            result: OperationResult::Failure { diagnostic },
                        },
                    ..
                } => ToolOutput::ErrorText(diagnostic),
                Receipt::Recorded {
                    outcome: OperationOutcome::NotExecuted { proof },
                    ..
                } => ToolOutput::ErrorJson(json!({"notExecuted": proof})),
                _ => {
                    return Err(RunError::ReconciliationRequired(
                        "unresolved original operation cannot enter model context".into(),
                    ));
                }
            },
            AcceptedToolResult::ObservedOperation { .. } => {
                unreachable!("resolved operation evidence")
            }
            AcceptedToolResult::RecoveredCell { cell, evidence } => {
                let (message, _dependencies) = preparation::project_cell_final(
                    reader.notification_source(),
                    &maka_agent_state::artifacts::ArtifactScope {
                        owner: view.spec.owner.clone(),
                        session: view.spec.session_id.clone(),
                        run: view.run,
                        through,
                    },
                    cell,
                    &evidence,
                    language,
                    self.media_projection(modalities),
                    &self.resources,
                    &self.cancellation,
                )
                .await?;
                let Message::User { content, .. } = message else {
                    return Err(RunError::Internal(
                        "Cell final projection lost its data role".into(),
                    ));
                };
                let knowledge = original_cells.get(&cell).ok_or_else(|| {
                    RunError::ReconciliationRequired(
                        "Cell knowledge is absent from the selected canonical head".into(),
                    )
                })?;
                let (message, _) = preparation::project_cell_knowledge(
                    reader.notification_source(),
                    &self.history,
                    &maka_agent_state::artifacts::ArtifactScope {
                        owner: view.spec.owner.clone(),
                        session: view.spec.session_id.clone(),
                        run: view.run,
                        through: knowledge.through,
                    },
                    cell,
                    &knowledge.children,
                    language,
                    self.media_projection(modalities),
                    &self.resources,
                    &self.cancellation,
                )
                .await?;
                let Message::User {
                    content: additional,
                    ..
                } = message
                else {
                    return Err(RunError::Internal(
                        "Cell knowledge lost its data role".into(),
                    ));
                };
                let mut content = content;
                content.extend(additional);
                ToolOutput::Content(content)
            }
            AcceptedToolResult::Provider {
                output, is_error, ..
            } => {
                if is_error {
                    ToolOutput::ErrorJson(output)
                } else {
                    ToolOutput::Json(output)
                }
            }
            AcceptedToolResult::ProviderOutcomeUnknown => {
                ToolOutput::ErrorText("Provider tool outcome unknown".into())
            }
            AcceptedToolResult::Rejected { diagnostic }
            | AcceptedToolResult::OutcomeUnknown { diagnostic } => {
                ToolOutput::ErrorText(diagnostic)
            }
            AcceptedToolResult::RiskAdjudicated { blocker, decision } => match decision {
                RiskDecision::RecordExternalObservation { evidence } => {
                    let evidence: Value = reader.decode(view.run, &evidence).await?;
                    ToolOutput::Json(
                        json!({"humanRiskAdjudication": blocker, "decision": "record_external_observation", "evidence": evidence, "operationSuccessNotInferred": true}),
                    )
                }
                RiskDecision::AuthorizeReplan { evidence } => {
                    let evidence: Value = reader.decode(view.run, &evidence).await?;
                    ToolOutput::Json(
                        json!({"humanRiskAdjudication": blocker, "decision": "authorize_replan", "evidence": evidence, "operationSuccessNotInferred": true}),
                    )
                }
                RiskDecision::CancelBlockedRun { diagnostic } => ToolOutput::ErrorText(diagnostic),
            },
        })
    }

    pub(super) fn validate_transport_selection(
        &self,
        view: &RunView,
        attempt: ModelAttemptId,
        phase: maka_agent_facts::model::retry_transport::RetryTransportPhase,
    ) -> Result<(), RunError> {
        use maka_agent_facts::model::retry_transport::RetryTransportPhase;
        if view.run != self.execution.run_id || view.spec.session_id != self.execution.session_id {
            return Err(RunError::InvalidInput(
                "transport selection belongs to another execution".into(),
            ));
        }
        if !view.attempts.contains_key(&attempt) {
            return Err(RunError::InvalidInput(
                "transport selection lost its original attempt".into(),
            ));
        }
        if phase == RetryTransportPhase::Primary && view.retry_phase != phase {
            return Err(unsupported("canonical-transport-cannot-reset-to-primary"));
        }
        let conversation = self.conversation.lock().unwrap().as_ref().cloned();
        if let Some(conversation) = conversation {
            if conversation.retry_transport_phase() != view.retry_phase {
                return Err(unsupported(
                    "canonical-transport-phase-differs-from-conversation",
                ));
            }
            if phase == RetryTransportPhase::Fallback
                && view.retry_phase != phase
                && !conversation.fallback_availability().can_fallback()
            {
                return Err(unsupported("canonical-fallback-transport-unavailable"));
            }
        }
        Ok(())
    }

    async fn responses_confirmation_candidate(
        &self,
        view: &RunView,
        cut: &maka_agent_facts::history_snapshot::HistoryCut,
        prev_id: ModelAttemptId,
    ) -> Result<Option<(String, Vec<String>)>, RunError> {
        let Some(prev) = view.attempts.get(&prev_id) else {
            return Ok(None);
        };
        if !prev.has_tools
            || prev.recovery.is_some()
            || prev.retry.is_some()
            || view.model_steered(prev_id)
            || view.retry_pending.is_some()
        {
            return Ok(None);
        }
        let Some(closed) = prev.closed.as_ref() else {
            return Ok(None);
        };
        if closed.outcome != maka_agent_facts::accounting::Outcome::Success {
            return Ok(None);
        }
        let Ok(protocol) = serde_json::from_value::<maka_agent_facts::context::ModelClosureProtocol>(
            closed.protocol.clone(),
        ) else {
            return Ok(None);
        };
        if protocol.summary.is_some() || protocol.compaction.is_some() {
            return Ok(None);
        }
        let Some(response_id) = protocol
            .response_id
            .or_else(|| {
                protocol
                    .provider_options
                    .as_ref()
                    .and_then(|opts| opts.get("openai"))
                    .and_then(|openai| openai.get("responseId"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .filter(|id| !id.is_empty())
        else {
            return Ok(None);
        };
        let reader = HistorySource::live(&self.state, cut);
        let Some(settled) = self
            .settled_local_tools_for_attempt(&reader, view, prev_id)
            .await?
        else {
            return Ok(None);
        };
        Ok(Some((response_id, settled)))
    }

    pub(super) async fn start_model(
        &self,
        view: &RunView,
        attempt: ModelAttemptId,
        input: AdmittedModelInput,
        witness: maka_agent_engine::ModelWitness,
        driver: &super::driver::NativeDriver,
    ) -> Result<ModelConnection, RunError> {
        if view.run != self.execution.run_id {
            return Err(RunError::InvalidInput(
                "model start belongs to another execution".into(),
            ));
        }
        let work = self.original_cleanup.work(attempt, &self.cancellation);
        let _activation = work.activate()?;
        self.original_cleanup.own(attempt, witness.clone());
        let cached = if input.request.accounting.purpose == ModelPurpose::Main {
            let hit = self
                .replay_cache
                .launch
                .lock()
                .unwrap()
                .take()
                .filter(|launch| {
                    launch.step == input.request.step
                        && launch.request_ref == input.request.request
                        && launch.surface_ref == input.request.composition.surface
                        && launch.provenance_ref == input.request.provenance
                        && launch.recovery_ref == input.request.recovery_contract
                });
            #[cfg(test)]
            if hit.is_some() {
                self.replay_cache
                    .prefix_stats
                    .lock()
                    .unwrap()
                    .fast_launch_hits += 1;
            }
            hit
        } else {
            None
        };
        let result = async {
            let fast_launch = match (cached, driver.installed_step_tools(input.request.step)) {
                (Some(launch), Some(bound_catalog)) => {
                    let current = maka_agent_authority::permissions::Access::live_configuration(
                        driver.access.as_ref(),
                    )
                    .await?;
                    let live_model = self.source.capture().await?;
                    if launch.config == current
                        && launch.tool_context == live_model.provider.tool_context()
                    {
                        driver
                            .validate_cached_step_catalog(
                                &input.request,
                                &launch.surface,
                                &launch.tool_contracts,
                                &bound_catalog,
                                &current,
                            )
                            .await?;
                        Some((launch, live_model))
                    } else {
                        driver.catalog_for_request(view, &input.request).await?;
                        None
                    }
                }
                _ => {
                    driver.catalog_for_request(view, &input.request).await?;
                    None
                }
            };
            box_future(|| {
                self.start_admitted_model(view, attempt, input, witness, driver, &work, fast_launch)
            })
            .await
        }
        .await;
        let error = match result {
            Ok(Some(connection)) => return Ok(connection),
            Ok(None) => None,
            Err(error) => Some(error),
        };
        // No worker was launched, so there is no model stream left to clean up.
        let fact = self
            .original_cleanup
            .publish_confirmed(attempt, witnessed_at()?)
            .await
            .map_err(|cleanup| {
                if matches!(cleanup.as_ref(), RunError::PublicationUncertain { .. }) {
                    tracing::error!(%cleanup, ?error, "Model start cleanup publication retained after uncertain original commit");
                    return RunError::CleanupUnconfirmed;
                }
                RunError::ReconciliationRequired(match &error {
                    Some(error) => {
                        format!("model source stopped before dispatch: {error}; {cleanup}")
                    }
                    None => {
                        format!("prevented model source cleanup metadata unresolved: {cleanup}")
                    }
                })
            })?;
        match error {
            Some(error) => Err(error),
            None => Ok(Box::pin(stream::iter([Ok(ModelObservation::Recorded {
                fact,
            })]))),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn start_admitted_model(
        &self,
        caller_view: &RunView,
        attempt: ModelAttemptId,
        input: AdmittedModelInput,
        witness: maka_agent_engine::ModelWitness,
        driver: &super::driver::NativeDriver,
        work: &original::ModelWork,
        fast_launch: Option<(Box<PreparedStepLaunch>, maka_agent_engine::PreparedModel)>,
    ) -> Result<Option<ModelConnection>, RunError> {
        let AdmittedModelInput {
            request,
            bytes,
            prompt,
        } = input;
        let run = self.execution.run_id;
        if request.protocol != PROTOCOL || request.protocol_version != VERSION {
            return Err(unsupported(&request.protocol));
        }
        if request.request.bytes != bytes.len() as u64
            || request.request.digest != maka_agent_facts::artifact::content_digest(&bytes)
        {
            return Err(RunError::ReconciliationRequired(
                "frozen model input changed".into(),
            ));
        }
        let (frozen, recovery, surface, provenance, live_model, owned_view) = match fast_launch {
            Some((launch, live_model)) => {
                let PreparedStepLaunch {
                    frozen,
                    recovery,
                    surface,
                    provenance,
                    ..
                } = *launch;
                (
                    frozen,
                    recovery,
                    surface,
                    provenance,
                    Some(live_model),
                    None,
                )
            }
            None => {
                let frozen: FrozenInput = serde_json::from_slice(&bytes)
                    .map_err(|_| unsupported("frozen-input-manifest-schema"))?;
                let frozen = hydrate_frozen_input(frozen, |reference| async move {
                    self.decode(run, &reference).await
                })
                .await?;
                let recovery: FrozenRecovery = self
                    .protocol_data(run, &request.recovery_contract, "recovery-contract-schema")
                    .await?;
                let surface: CompositionSurface =
                    self.decode(run, &request.composition.surface).await?;
                let provenance: Value = self.decode(run, &request.provenance).await?;
                let view = self.state.frontier(run).await?;
                (frozen, recovery, surface, provenance, None, Some(view))
            }
        };
        let source = self.request_source(&frozen)?;
        if recovery.protocol != format!("{PROTOCOL}/recovery")
            || recovery.version != VERSION
            || recovery.request != request.request
            || recovery.adapter != frozen.adapter
        {
            return Err(unsupported("admitted-recovery-contract"));
        }
        let context_evidence: maka_agent_facts::context::RequestContextEvidence =
            serde_json::from_value(provenance.clone()).map_err(RunError::Json)?;
        let expected_breakdown: maka_agent_facts::context::PreparedContextBreakdown =
            serde_json::from_value(
                provenance
                    .get("breakdown")
                    .ok_or_else(|| unsupported("frozen-budget-signature"))?
                    .clone(),
            )
            .map_err(RunError::Json)?;
        if request.request_contents != frozen.content_refs() {
            return Err(unsupported("frozen-input-content-dependencies"));
        }
        let view = owned_view.as_ref().unwrap_or(caller_view);
        if view
            .attempts
            .get(&attempt)
            .is_none_or(|original| original.step != request.step)
        {
            return Err(RunError::InvalidInput(
                "model source lost its original admitted attempt".into(),
            ));
        }
        if work.cancellation.is_cancelled() || view.finish_requested() {
            work.cancellation.cancel();
            return Ok(None);
        }
        let access = &driver.access;
        let progress = access.progress.get().cloned();
        let history = self
            .state
            .session_history(view.spec.owner.clone(), view.spec.session_id.clone());
        let cut = history.capture().await?;
        let io = self.preparation_io()?;
        let resources = self.resources.clone();
        let access = access.clone();
        let memory = self
            .active_memory_for_baseline(view.run, view.baseline.as_ref())
            .await?;
        let contract_ref = request.recovery_contract.clone();
        let can_replay_without_output = recovery.contract.is_some();
        let prefix_request = request.request.clone();
        let prefix_adapter = frozen.adapter.clone();
        let executor = self.executor.clone();
        let conversation = self.conversation.clone();
        let confirm_candidate = if request.accounting.purpose == ModelPurpose::Main {
            self.replay_cache
                .responses_confirm
                .lock()
                .unwrap()
                .take()
                .filter(|(step, _, _)| *step == request.step)
                .map(|(_, response_id, settled)| (response_id, settled))
        } else {
            None
        };
        let retry_phase = view.retry_phase;
        let proactive = view.proactive_summary == Some(attempt);
        let cancellation = work.cancellation.clone();
        let cleanup = self.cleanup.clone();
        let state = self.state.clone();
        let log = self.log.clone();
        let preview = self.preview.clone();
        let attempt_binding = maka_agent_facts::model::assembly::AttemptBinding {
            execution: self.execution.clone(),
            step_id: request.step,
            attempt_id: attempt,
            purpose: request.accounting.purpose,
        };
        let mut writer = maka_agent_facts::model::assembly::AttemptWriter::new(
            attempt_binding.clone(),
            frozen.item_acceptance,
            cut.through_sequence,
        )?;
        // Bind in admission order, not when an arbitrarily delayed stream first emits.
        if request.accounting.purpose == ModelPurpose::Main {
            preview.send_replace(Some(writer.snapshot()));
        }
        let (send, recv) = mpsc::channel(4);
        let original_cleanup = self.original_cleanup.clone();
        self.workers.spawn(work.worker.track_future(async move {
            let _preview_owner = PreviewOwner {
                sender: preview.clone(),
                scope: attempt_binding.clone(),
            };
            let authorization_failure = Arc::new(std::sync::Mutex::new(None));
            let mut stream_opened = false;
            let mut late_cleanup = None;
            let mut private_cut = None;
            let mut pending_first_token: Option<UnixMillis> = None;
            let mut cleanup_already_published = false;
            let mut materialization: Option<maka_agent_engine::prepared_prompt::PreparedPrompt> =
                None;
            let result = async {
                if cancellation.is_cancelled() {
                    return Err(RunError::Cancelled);
                }
                let mut prepared = match live_model {
                    Some(prepared) => prepared,
                    None => source.capture().await?,
                };
                validate_model_input_policy(&provenance, &mut prepared)?;
                let binding = executor.binding(&prepared.provider)?;
                if !same_adapter(binding.source(), &frozen.adapter) {
                    return Err(unsupported("model-adapter-changed"));
                }
                if preparation::route_identity(&prepared.provider)? != frozen.route_identity
                    || recovery.contract
                        != original_recovery_contract(
                            &binding,
                            &prepared.provider,
                            &surface.tools,
                            frozen.operation,
                        )
                {
                    return Err(unsupported("admitted-recovery-contract-changed"));
                }
                let observation = ObservationProtocol {
                    progress,
                    run,
                    attempt,
                    contract_ref,
                    binding: binding.clone(),
                    contract: recovery.contract.clone(),
                    witness: witness.clone(),
                    history: history.clone(),
                    state: state.clone(),
                    preview: preview.clone(),
                    scope: attempt_binding,
                };
                let item_acceptance = request.accounting.purpose == ModelPurpose::Main
                    && binding.supports_item_acceptance();
                if item_acceptance != frozen.item_acceptance {
                    return Err(unsupported("item-acceptance-contract"));
                }
                // Warm transport evidence belongs to the activation in the original request.
                let transport_adapter = (binding.source() == &frozen.adapter)
                    .then(|| binding.source().clone());
                let transport_route = frozen.route_identity.clone();
                let factory = Arc::new(FrozenMaterializer {
                    io,
                    resources,
                    history,
                    cut,
                    run,
                    frozen,
                    surface,
                    request: request.clone(),
                    access: access.clone(),
                    model_source: source.clone(),
                    executor: executor.clone(),
                    provenance,
                    recovery,
                    authorization_failure: authorization_failure.clone(),
                    provider: prepared.provider,
                    budget: expected_breakdown,
                    memory,
                    tool_digest_checked: std::sync::OnceLock::new(),
                });
                let (prompt, input) = factory.build(&cancellation, prompt).await?;
                let source = maka_agent_ports::model::RequestSource {
                    cleanup: prompt.cleanup(),
                    frozen: factory,
                };
                materialization = Some(prompt);
                if cancellation.is_cancelled() {
                    return Err(RunError::Cancelled);
                }
                let conversation = if request.accounting.purpose == ModelPurpose::Main {
                    let mut owned = conversation.lock().unwrap();
                    let conversation = owned.get_or_insert_with(|| {
                        maka_model::Conversation::with_retry_transport_phase(retry_phase)
                    });
                    if retry_phase
                        == maka_agent_facts::model::retry_transport::RetryTransportPhase::Fallback
                        && conversation.retry_transport_phase() != retry_phase
                        && !conversation.try_switch_fallback_transport()
                    {
                        return Err(unsupported("canonical-fallback-transport-unavailable"));
                    }
                    if conversation.retry_transport_phase() != retry_phase {
                        return Err(unsupported(
                            "canonical-transport-phase-differs-from-conversation",
                        ));
                    }
                    Some(conversation.clone())
                } else {
                    None
                };
                if let (Some(conversation), Some((response_id, settled_ids))) =
                    (&conversation, confirm_candidate.as_ref())
                    && conversation.needs_confirmation()
                {
                    let settled_refs: Vec<&str> = settled_ids.iter().map(String::as_str).collect();
                    let _ = conversation
                        .confirm(&input.prompt, &settled_refs, Some(response_id.as_str()))
                        .await;
                }
                let mut stream = match executor
                    .stream_with_source(
                        input,
                        cancellation.clone(),
                        conversation.clone(),
                        binding,
                        Some(source),
                    )
                    .await
                {
                    Ok(stream) => stream,
                    Err(maka_model::StreamOpeningError::Preparation(error)) => {
                        return Err(RunError::Model(error));
                    }
                    Err(maka_model::StreamOpeningError::Cleanup(error)) => {
                        original_cleanup.retain_failure(error);
                        return Err(original_cleanup.physical.unconfirmed());
                    }
                };
                stream_opened = true;
                let mut received = AssertUnwindSafe(receive(
                    &mut stream,
                    &mut writer,
                    item_acceptance,
                    &observation,
                    &send,
                    &cancellation,
                    &log,
                    &mut pending_first_token,
                ))
                .catch_unwind()
                .await;
                let completed_turn = match &mut received {
                    Ok(Ok(ReceiveOutcome::Completed(turn))) => turn.take(),
                    _ => None,
                };
                if !matches!(&received, Ok(Ok(ReceiveOutcome::Completed(_)))) {
                    let cut = writer.snapshot();
                    if cut.binding.purpose == ModelPurpose::Main && cut.revision > 0 {
                        private_cut = Some(cut);
                    }
                }
                let failure = match &received {
                    Ok(Err(RunError::Model(failure)))
                        if !matches!(
                            failure,
                            maka_model::ModelError::Cancelled
                                | maka_model::ModelError::CleanupUnconfirmed
                                | maka_model::ModelError::LocalAuthorization(_)
                        ) =>
                    {
                        Some(failure.clone())
                    }
                    _ => None,
                };
                let terminal = match &received {
                    Ok(Err(error)) => {
                        terminal_outcome(error, request.accounting.purpose).map(|outcome| {
                            (
                                outcome,
                                format_retry_diagnostic(
                                    error,
                                    maka_agent_facts::model::error::ProviderFailure::now_unix_ms(),
                                ),
                            )
                        })
                    }
                    _ => None,
                };
                let steered_closure =
                    if matches!(&received, Ok(Ok(ReceiveOutcome::Steered))) {
                        // Fence further admissions from this response while its own transport closes.
                        // Include any buffered first-token timestamp in the same atomic commit so
                        // ModelFirstTokenObserved is never appended after ModelClosed.
                        cancellation.cancel();
                        Some(
                            witness
                                .closed_with_all(
                                    pending_first_token.take(),
                                    vec![],
                                    maka_agent_facts::accounting::Outcome::Aborted,
                                    Some(
                                        maka_agent_state::fold::ModelClosure::STEERED_DIAGNOSTIC
                                            .into(),
                                    ),
                                    Default::default(),
                                    Value::Null,
                                    None,
                                    witnessed_at()?,
                                )
                                .await,
                        )
                    } else {
                        None
                    };
                let observer = stream.cleanup_observer();
                let settled = stream.cancel_and_wait().await;
                let source_settled = settled.is_ok();
                let terminal_publication = async {
                    if let Some(turn) = completed_turn {
                        let prompt_closed = if source_settled {
                            match materialization.as_ref() {
                                Some(prompt) => match prompt.close().await {
                                    Ok(()) => {
                                        materialization = None;
                                        true
                                    }
                                    Err(_) => false,
                                },
                                None => true,
                            }
                        } else {
                            false
                        };
                        #[cfg(test)]
                        let cleanup_barrier =
                            std::env::var_os("MAKA_TEST_MODEL_CLEANUP_BARRIER").is_some();
                        #[cfg(not(test))]
                        let cleanup_barrier = false;
                        let coalesced_cleanup = (prompt_closed && !cleanup_barrier)
                            .then_some(maka_plugin_core::operation::OperationCleanup::Confirmed);
                        let fact = witness
                            .closed_with_all(
                                turn.first_token_at,
                                turn.parts,
                                maka_agent_facts::accounting::Outcome::Success,
                                None,
                                turn.usage,
                                turn.protocol,
                                coalesced_cleanup.clone(),
                                witnessed_at()?,
                            )
                            .await?;
                        if coalesced_cleanup.is_some() {
                            original_cleanup.mark_confirmed(attempt);
                            cleanup_already_published = true;
                        }
                        emit(
                            &send,
                            &cancellation,
                            Ok(ModelObservation::Recorded { fact }),
                        )
                        .await;
                        return Ok::<(), RunError>(());
                    }
                    if let Some(first_at) = pending_first_token.take() {
                        let fact = witness.first_token(first_at).await?;
                        emit(
                            &send,
                            &cancellation,
                            Ok(ModelObservation::Recorded { fact }),
                        )
                        .await;
                    }
                    let partial = || {
                        if source_settled {
                            private_cut.as_deref().map(private_partial_blob).transpose()
                        } else {
                            Ok(None)
                        }
                    };
                    if let Some(closure) = steered_closure {
                        let fact = closure?;
                        emit(
                            &send,
                            &cancellation,
                            Ok(ModelObservation::Recorded { fact }),
                        )
                        .await;
                    }
                    if let Some(failure) = failure {
                        let transport =
                            if source_settled {
                                transport_adapter.zip(conversation.as_ref()).map(|(transport_adapter, conversation)|
                            maka_agent_facts::model::retry_transport::ModelTransportEvidence{
                                adapter:transport_adapter,route_identity:transport_route,
                                fallback:conversation.fallback_availability(),
                            })
                            } else {
                                None
                            };
                        let protocol =
                            maka_agent_facts::context::ModelFailureProtocol { failure, transport };
                        if let Some((outcome, diagnostic)) = terminal {
                            let fact = witness
                                .closed_with_private(
                                    outcome,
                                    Some(diagnostic),
                                    Default::default(),
                                    serde_json::to_value(protocol).map_err(RunError::Json)?,
                                    partial()?,
                                    witnessed_at()?,
                                )
                                .await?;
                            emit(
                                &send,
                                &cancellation,
                                Ok(ModelObservation::Recorded { fact }),
                            )
                            .await;
                        } else {
                            let fact = witness
                                .source_failure(ContentBlob::json(&protocol)?, witnessed_at()?)
                                .await?;
                            emit(
                                &send,
                                &cancellation,
                                Ok(ModelObservation::Recorded { fact }),
                            )
                            .await;
                            if let Some(partial) = partial()? {
                                let fact =
                                    witness.private_partial(partial, witnessed_at()?).await?;
                                emit(
                                    &send,
                                    &cancellation,
                                    Ok(ModelObservation::Recorded { fact }),
                                )
                                .await;
                            }
                        }
                    } else if let Some(partial) = partial()? {
                        let fact = witness.private_partial(partial, witnessed_at()?).await?;
                        emit(
                            &send,
                            &cancellation,
                            Ok(ModelObservation::Recorded { fact }),
                        )
                        .await;
                    }
                    if source_settled {
                        private_cut = None;
                    }
                    Ok::<(), RunError>(())
                }
                .await;
                if let Err(error) = settled {
                    match error.observer() {
                        Some(_) => {
                            late_cleanup = Some(observer);
                            return Err(RunError::CleanupUnconfirmed);
                        }
                        None => {
                            original_cleanup.retain_failure(error);
                            return Err(original_cleanup.physical.unconfirmed());
                        }
                    }
                }
                terminal_publication?;
                #[cfg(test)]
                if let Some(path) = std::env::var_os("MAKA_TEST_MODEL_CLEANUP_BARRIER") {
                    tokio::fs::write(path, attempt.to_string())
                        .await
                        .map_err(|_| {
                            RunError::Internal("model cleanup test barrier failed".into())
                        })?;
                    std::future::pending::<()>().await;
                }
                match received {
                    Ok(Ok(_)) => Ok(()),
                    Ok(Err(error)) => Err(error),
                    Err(_) => Err(RunError::ReconciliationRequired(
                        "original model stream observer panicked".into(),
                    )),
                }
            }
            .await;
            let mut result = result;
            let mut cleanup_state = if result.as_ref().is_err_and(RunError::is_cleanup_unconfirmed)
            {
                maka_plugin_core::operation::OperationCleanup::Unconfirmed
            } else if let Some(prompt) = materialization.as_ref() {
                match prompt.close().await {
                    Ok(()) => maka_plugin_core::operation::OperationCleanup::Confirmed,
                    Err(error) => {
                        let diagnostic = error.to_string();
                        result = Err(cleanup.preparation_failed(error));
                        maka_plugin_core::operation::OperationCleanup::Failed { diagnostic }
                    }
                }
            } else {
                maka_plugin_core::operation::OperationCleanup::Confirmed
            };
            if late_cleanup.is_none()
                && cleanup_state != maka_plugin_core::operation::OperationCleanup::Confirmed
            {
                original_cleanup
                    .physical
                    .observe(&RunError::CleanupUnconfirmed);
                if let Some(prompt) = materialization.take() {
                    original_cleanup.retain(prompt);
                }
            }
            if late_cleanup.is_none() && private_cut.is_some() {
                original_cleanup.retain_partial(
                    private_cut
                        .take()
                        .expect("original unacknowledged private cut"),
                );
                cleanup_state = maka_plugin_core::operation::OperationCleanup::Failed {
                    diagnostic: result
                        .as_ref()
                        .expect_err("private partial publication failed")
                        .to_string(),
                };
            }
            let cleanup_confirmed = cleanup_already_published
                || cleanup_state == maka_plugin_core::operation::OperationCleanup::Confirmed;
            let cleanup_recorded = if cleanup_already_published {
                true
            } else {
                let cleanup_publication = async {
                    let fact = if cleanup_confirmed {
                        original_cleanup
                            .publish_confirmed(attempt, witnessed_at()?)
                            .await
                            .map_err(|error| {
                                if matches!(error.as_ref(), RunError::PublicationUncertain { .. }) {
                                    tracing::error!(%error, %attempt, "Model cleanup publication retained after uncertain original commit");
                                    return RunError::CleanupUnconfirmed;
                                }
                                RunError::ReconciliationRequired(format!(
                                    "original model cleanup metadata unresolved: {error}"
                                ))
                            })?
                    } else {
                        witness.cleanup(cleanup_state, witnessed_at()?).await?
                    };
                    Ok::<_, RunError>(fact)
                }
                .await;
                let recorded = cleanup_publication.is_ok();
                match cleanup_publication {
                    Ok(fact) => {
                        emit(
                            &send,
                            &cancellation,
                            Ok(ModelObservation::Recorded { fact }),
                        )
                        .await
                    }
                    Err(error) => {
                        cleanup.observe(&error);
                        emit(&send, &cancellation, Err(error)).await;
                    }
                }
                recorded
            };
            if let Some(observer) = late_cleanup {
                original_cleanup.follow(
                    attempt,
                    observer,
                    materialization.take(),
                    private_cut.take(),
                );
            } else if let Some(cut) = private_cut {
                original_cleanup.retain_partial(cut);
            }
            if let Err(error) = result {
                cleanup.observe(&error);
                let denial = authorization_failure.lock().unwrap().clone();
                if let Some(refusal) = local_authorization_outcome(
                    denial,
                    &error,
                    proactive,
                    cleanup_confirmed,
                    cleanup_recorded,
                ) {
                    // This local refusal is the outcome, not a wake hint. Deliver
                    // it even when the bounded observation channel is full.
                    let _ = send.send(Err(refusal)).await;
                    return;
                }
                // Preparation failure and lost local observation are not upstream closure.
                if proactive || !stream_opened || !matches!(&error, RunError::Model(_)) {
                    emit(&send, &cancellation, Err(error)).await;
                    return;
                }
                let published = async {
                    let view = state.frontier(run).await?;
                    // Stop and finish replace ordinary retry; the token alone does not.
                    if matches!(error, RunError::Model(maka_model::ModelError::Cancelled))
                        && (view.stopped || view.finish_requested())
                    {
                        return Ok(());
                    }
                    // ContextOverflow recovery requires ModelInterrupted in state::fold:
                    // Main emits Err(error) below so the engine interrupts and assesses;
                    // Summary already closed with Outcome::Error for compaction fallback.
                    if matches!(
                        error,
                        RunError::Model(maka_model::ModelError::ContextOverflow { .. })
                    ) {
                        return Ok(());
                    }
                    let evidence =
                        if matches!(error, RunError::Model(maka_model::ModelError::Cancelled))
                            && can_replay_without_output
                            && !writer.has_output()
                            && !view.stopped
                            && !view.finish_requested()
                        {
                            RecoveryEvidence {
                                recovery: AttemptRecovery::FrozenRetrySafe { not_before: None },
                                contents: vec![],
                            }
                        } else {
                            let parts = canonical_parts_for(&state, &view, attempt).await?;
                            // Cancellation is not provider evidence. Defer nonempty accepted
                            // prefixes to cold reconciliation, which applies the crash-recovery
                            // continuation proofs.
                            if matches!(error, RunError::Model(maka_model::ModelError::Cancelled))
                                && !parts.is_empty()
                            {
                                return Ok(());
                            }
                            if let RunError::Model(failure) = &error
                                && let Some(evidence) = codex_switch::fallback_recovery(
                                    &context_evidence, &request, failure, &view.attempts[&attempt],
                                )
                            {
                                evidence
                            } else {
                            recovery_for_failure(
                                &error,
                                run,
                                attempt,
                                prefix_request,
                                prefix_adapter,
                                &parts,
                                withheld_before(&view, attempt),
                            )?
                            }
                        };
                    if let Some(fact) = witness.recovery(evidence, witnessed_at()?).await? {
                        emit(
                            &send,
                            &cancellation,
                            Ok(ModelObservation::Recorded { fact }),
                        )
                        .await;
                    }
                    Ok::<(), RunError>(())
                }
                .await;
                if let Err(error) = published {
                    emit(&send, &cancellation, Err(error)).await;
                } else if terminal_outcome(&error, request.accounting.purpose).is_none() {
                    emit(&send, &cancellation, Err(error)).await;
                }
            }
        }));
        Ok(Some(Box::pin(stream::unfold(recv, |mut recv| async {
            recv.recv().await.map(|value| (value, recv))
        }))))
    }

    async fn canonical_parts(
        &self,
        view: &RunView,
        attempt: ModelAttemptId,
    ) -> Result<Vec<maka_agent_facts::model::ModelPart>, RunError> {
        canonical_parts_for(&self.state, view, attempt).await
    }

    async fn validate_prefix(
        &self,
        view: &RunView,
        attempt: ModelAttemptId,
        reference: &ContentRef,
    ) -> Result<(), RunError> {
        let reader = &self.history_reader(view.run).await?;
        let proof: PrefixProof = self
            .protocol_data(view.run, reference, "prefix-proof-schema")
            .await?;
        let original = view
            .attempts
            .get(&attempt)
            .ok_or_else(|| RunError::InvalidInput("prefix attempt is missing".into()))?;
        let request = self.state.request(view.run, original.step).await?;
        let frozen = self.frozen_input(reader, view.run, &request).await?;
        if frozen.adapter != proof.adapter || frozen.accepted != self.source.accepted {
            return Err(RunError::ReconciliationRequired(
                "prefix adapter contract changed".into(),
            ));
        }
        let parts = match &proof.basis {
            PrefixBasis::ProviderFailure { failure }
                if frozen.item_acceptance
                    && failure.retained_output_safe()
                    && failure.retryable() =>
            {
                failure.validate()?;
                self.canonical_parts(view, attempt).await?
            }
            PrefixBasis::ClosedItems { contract } if contract == &request.recovery_contract => {
                self.validate_cold_contract(view, attempt, &request, &frozen)
                    .await?
            }
            _ => return Err(unsupported("prefix-proof-version")),
        };
        if proof.run != view.run
            || proof.attempt != attempt
            || proof.request != request.request
            || proof.items != parts.len() as u64
            || proof.items != original.observed
            || proof.digest != maka_agent_engine::digest(&parts)?
        {
            return Err(RunError::ReconciliationRequired(
                "model prefix protocol evidence differs from canonical output".into(),
            ));
        }
        ensure_no_unknown_provider_effect(attempt, &parts)?;
        Ok(())
    }

    async fn validate_cold_contract(
        &self,
        view: &RunView,
        attempt: ModelAttemptId,
        request: &RequestSpec,
        frozen: &FrozenInput,
    ) -> Result<Vec<maka_agent_facts::model::ModelPart>, RunError> {
        let recovery: FrozenRecovery = self
            .protocol_data(
                view.run,
                &request.recovery_contract,
                "recovery-contract-schema",
            )
            .await?;
        if recovery.protocol != format!("{PROTOCOL}/recovery")
            || recovery.version != VERSION
            || recovery.request != request.request
            || recovery.adapter != frozen.adapter
        {
            return Err(unsupported("recovery-contract-version"));
        }
        let mut model = self.request_source(frozen)?.capture().await?;
        let provenance: Value = self.decode(view.run, &request.provenance).await?;
        validate_model_input_policy(&provenance, &mut model)?;
        let binding = self.executor.binding(&model.provider)?;
        let Some(contract) = recovery.contract.as_ref() else {
            return Err(unsupported("provider-effects-or-unproved-adapter"));
        };
        let surface: CompositionSurface =
            self.decode(view.run, &request.composition.surface).await?;
        if !same_adapter(binding.source(), &frozen.adapter)
            || preparation::route_identity(&model.provider)? != frozen.route_identity
            || original_recovery_contract(
                &binding,
                &model.provider,
                &surface.tools,
                frozen.operation,
            )
            .as_ref()
                != Some(contract)
        {
            return Err(unsupported("recovery-adapter-contract-changed"));
        }
        let mut parts = Vec::new();
        let observed = view.attempts[&attempt].observed;
        while (parts.len() as u64) < observed {
            let next = parts.len() as u64;
            let page = self
                .state
                .model_items(
                    view.run,
                    attempt,
                    next.checked_sub(1),
                    (observed - next).min(256) as u32,
                )
                .await?;
            if page.is_empty() {
                return Err(unsupported("incomplete-canonical-prefix"));
            }
            for item in page {
                if item.revision > view.revision {
                    return Err(unsupported("model-prefix-after-canonical-cut"));
                }
                let Fact::ModelObserved {
                    index,
                    part,
                    continuation,
                    ..
                } = item.fact
                else {
                    unreachable!("model_items returns canonical parts");
                };
                let reference = continuation
                    .ok_or_else(|| unsupported("closed-item-without-continuation-proof"))?;
                let proof: ItemContinuation = self
                    .protocol_data(view.run, &reference, "continuation-proof-schema")
                    .await?;
                let cursor = binding
                    .continuation_cursor(contract, &part)
                    .ok_or_else(|| unsupported("unreplayable-signature-item"))?;
                if index != parts.len() as u64
                    || proof.protocol != format!("{PROTOCOL}/continuation")
                    || proof.version != VERSION
                    || proof.run != view.run
                    || proof.attempt != attempt
                    || proof.contract != request.recovery_contract
                    || proof.index != index
                    || proof.part_digest != maka_agent_engine::digest(&part)?
                    || proof.cursor != cursor
                {
                    return Err(unsupported("closed-item-proof-mismatch"));
                }
                parts.push(part);
            }
        }
        ensure_no_unknown_provider_effect(attempt, &parts)?;
        Ok(parts)
    }

    pub(super) async fn assess_recovery(
        &self,
        view: &RunView,
        attempt: ModelAttemptId,
        request: RequestSpec,
    ) -> Result<RecoveryEvidence, RunError> {
        let reader = &self.history_reader(view.run).await?;
        if request.protocol != PROTOCOL || request.protocol_version != VERSION {
            return Err(unsupported("request-protocol-version"));
        }
        let original = view
            .attempts
            .get(&attempt)
            .ok_or_else(|| RunError::InvalidInput("model attempt is missing".into()))?;
        if let Some(AttemptRecovery::ProjectPrefixSafe { prefix, .. }) = &original.recovery {
            self.validate_prefix(view, attempt, prefix).await?;
            return Ok(RecoveryEvidence {
                recovery: original.recovery.clone().expect("checked recovery"),
                contents: vec![],
            });
        }
        // Only a failure actually recorded by this adapter can prove replay safety.
        let failure = if let Some(reference) = &original.source_failure {
            let protocol: maka_agent_facts::context::ModelFailureProtocol =
                reader.decode(view.run, reference).await?;
            Some(protocol.failure)
        } else if let Some(closed) = original
            .closed
            .as_ref()
            .filter(|closed| closed.outcome == maka_agent_facts::accounting::Outcome::Error)
        {
            let protocol: maka_agent_facts::context::ModelFailureProtocol =
                serde_json::from_value(closed.protocol.clone()).map_err(RunError::Json)?;
            Some(protocol.failure)
        } else {
            None
        };
        let Some(failure) = failure else {
            let frozen = self.frozen_input(reader, view.run, &request).await?;
            let parts = self
                .validate_cold_contract(view, attempt, &request, &frozen)
                .await?;
            if parts.is_empty()
                && !original
                    .closed
                    .as_ref()
                    .is_some_and(maka_agent_state::fold::ModelClosure::steered)
            {
                return Ok(RecoveryEvidence {
                    recovery: AttemptRecovery::Blocked {
                        diagnostic:
                            "the original source has no failure or accepted-item replay proof"
                                .into(),
                    },
                    contents: vec![],
                });
            }
            let proof = ContentBlob::json(&PrefixProof {
                run: view.run,
                attempt,
                request: request.request.clone(),
                adapter: frozen.adapter,
                items: parts.len() as u64,
                digest: maka_agent_engine::digest(&parts)?,
                basis: PrefixBasis::ClosedItems {
                    contract: request.recovery_contract,
                },
            })?;
            return Ok(RecoveryEvidence {
                recovery: AttemptRecovery::ProjectPrefixSafe {
                    prefix: proof.reference().clone(),
                    not_before: None,
                },
                contents: vec![proof],
            });
        };
        // A Summary closes on overflow instead of being interrupted, so it has no overflow
        // recovery of its own: the engine falls back to its Main or fails the Run.
        if request.accounting.purpose == ModelPurpose::Summary
            && matches!(failure, maka_model::ModelError::ContextOverflow { .. })
        {
            return Ok(RecoveryEvidence {
                recovery: AttemptRecovery::Blocked {
                    diagnostic: "the summary request exceeded the model's context limit".into(),
                },
                contents: vec![],
            });
        }
        let frozen = self.frozen_input(reader, view.run, &request).await?;
        let parts = self.canonical_parts(view, attempt).await?;
        if !parts.is_empty() && !frozen.item_acceptance {
            return Err(unsupported("retained-item-contract"));
        }
        let evidence = reader.decode(view.run, &request.provenance).await?;
        if let Some(evidence) =
            codex_switch::fallback_recovery(&evidence, &request, &failure, original)
        {
            return Ok(evidence);
        }
        recovery_for_failure(
            &RunError::Model(failure),
            view.run,
            attempt,
            request.request,
            frozen.adapter,
            &parts,
            withheld_before(view, attempt),
        )
    }

    pub(super) async fn observe_model(
        &self,
        _run: RunId,
        _attempt: ModelAttemptId,
        _descriptor: ContentRef,
        _after_index: u64,
        _witness: maka_agent_engine::ModelWitness,
    ) -> Result<ModelConnection, RunError> {
        Err(unsupported("original-response-observation"))
    }
    pub(super) async fn finish(&self) -> Result<(), RunError> {
        self.workers.close();
        self.workers.wait().await;
        if self.cleanup.confirmed() {
            Ok(())
        } else {
            Err(RunError::CleanupUnconfirmed)
        }
    }
}

async fn canonical_parts_for(
    state: &Store,
    view: &RunView,
    attempt: ModelAttemptId,
) -> Result<Vec<maka_agent_facts::model::ModelPart>, RunError> {
    let mut parts = Vec::new();
    const PAGE: u32 = 256;
    loop {
        let page = state
            .model_items(view.run, attempt, (parts.len() as u64).checked_sub(1), PAGE)
            .await?;
        let done = page.len() < PAGE as usize;
        for item in page {
            if item.revision > view.revision {
                return Ok(parts);
            }
            let Fact::ModelObserved { index, part, .. } = item.fact else {
                unreachable!("model_items returns canonical parts");
            };
            if index != parts.len() as u64 {
                return Err(RunError::ReconciliationRequired(
                    "canonical model prefix is not contiguous".into(),
                ));
            }
            parts.push(part);
        }
        if done {
            return Ok(parts);
        }
    }
}

fn extend_observation(
    content: &mut Vec<maka_model::prompt::ContentPart>,
    output: maka_model::prompt::ToolOutput,
) -> Result<(), RunError> {
    use maka_model::prompt::{ContentPart, ToolOutput};
    match output {
        ToolOutput::Text(text) => content.push(ContentPart::text(text)),
        ToolOutput::ErrorText(text) => {
            content.push(ContentPart::text(format!("Tool error: {text}")))
        }
        ToolOutput::Json(value) => content.push(ContentPart::text(
            serde_json::to_string(&value).map_err(RunError::Json)?,
        )),
        ToolOutput::ErrorJson(value) => content.push(ContentPart::text(format!(
            "Tool error: {}",
            serde_json::to_string(&value).map_err(RunError::Json)?
        ))),
        ToolOutput::Content(parts) => content.extend(parts),
    }
    Ok(())
}

async fn flush_assistant(
    messages: &mut preparation::PromptBuilder,
    parts: &mut Vec<maka_model::prompt::AssistantPart>,
) -> Result<(), RunError> {
    if !parts.is_empty() {
        messages
            .append(Message::Assistant {
                content: std::mem::take(parts),
                provider_options: None,
            })
            .await?;
    }
    Ok(())
}

fn validate_provider_input_policy(
    provenance: &Value,
    provider: &mut maka_model::ProviderConfig,
) -> Result<(), RunError> {
    let original = provenance
        .get("modelInputPolicy")
        .ok_or_else(|| unsupported("original-model-input-policy"))?;
    if original.get("modalities").is_some() {
        if original
            != &json!({"modalities": provider.input_modalities, "imageInput": provider.image_input})
        {
            return Err(super::driver::source_authority_changed(
                "original model input policy changed",
            ));
        }
        return Ok(());
    }
    // Pre-audio/video frozen requests recorded {"vision": capabilities.vision != Some(false), "imageInput": ...};
    // preserve that exact original authority without granting audio/video modalities or Files API transport.
    let legacy_vision = provider.capabilities.vision != Some(false);
    if original != &json!({"vision": legacy_vision, "imageInput": provider.image_input}) {
        return Err(super::driver::source_authority_changed(
            "original model input policy changed",
        ));
    }
    provider.input_modalities.image = legacy_vision;
    provider.input_modalities.audio = false;
    provider.input_modalities.video = false;
    provider.media_transport = Default::default();
    Ok(())
}

fn validate_model_input_policy(
    provenance: &Value,
    model: &mut maka_agent_engine::PreparedModel,
) -> Result<(), RunError> {
    validate_provider_input_policy(provenance, &mut model.provider)
}

fn same_adapter(current: &SourceRevision, original: &SourceRevision) -> bool {
    // The Agent package revision covers much more than the model adapter.
    current.kind == original.kind
        && current.name == original.name
        && current.package_id == original.package_id
        && current.entry_id == original.entry_id
}

fn original_recovery_contract(
    binding: &maka_agent_ports::model::Binding,
    provider: &maka_model::ProviderConfig,
    tools: &[Arc<maka_agent_facts::tools::ToolDefinition>],
    operation: ModelOperation,
) -> Option<maka_agent_ports::model::RecoveryContract> {
    // Untyped request overlays could add remote tools outside the captured function catalog.
    if operation != ModelOperation::Inference
        || provider
            .body_overlay
            .as_ref()
            .is_some_and(|overlay| !overlay.is_empty())
    {
        return None;
    }
    binding.recovery_contract(&provider.kind, tools)
}

fn unsupported(feature: &str) -> RunError {
    RunError::from(BlockerKind::UnsupportedProtocol {
        protocol: format!("{PROTOCOL}/{feature}"),
        version: VERSION,
    })
}

struct PreviewOwner {
    sender: tokio::sync::watch::Sender<Option<Arc<maka_agent_facts::model::assembly::AttemptCut>>>,
    scope: maka_agent_facts::model::assembly::AttemptBinding,
}
impl Drop for PreviewOwner {
    fn drop(&mut self) {
        self.sender.send_if_modified(|cut| {
            if cut.as_ref().is_some_and(|cut| cut.binding == self.scope) {
                *cut = None;
                true
            } else {
                false
            }
        });
    }
}
fn publish_preview(
    sender: &tokio::sync::watch::Sender<Option<Arc<maka_agent_facts::model::assembly::AttemptCut>>>,
    cut: Arc<maka_agent_facts::model::assembly::AttemptCut>,
) {
    sender.send_if_modified(|current| {
        if current
            .as_ref()
            .is_some_and(|current| current.binding == cut.binding)
        {
            *current = Some(cut);
            true
        } else {
            false
        }
    });
}

struct ObservationProtocol {
    progress: Option<std::sync::Weak<super::worker_progress::Run>>,
    run: RunId,
    attempt: ModelAttemptId,
    contract_ref: ContentRef,
    binding: maka_agent_ports::model::Binding,
    contract: Option<maka_agent_ports::model::RecoveryContract>,
    witness: maka_agent_engine::ModelWitness,
    history: maka_agent_state::session_history::SessionHistory,
    state: Store,
    preview: tokio::sync::watch::Sender<Option<Arc<maka_agent_facts::model::assembly::AttemptCut>>>,
    scope: maka_agent_facts::model::assembly::AttemptBinding,
}
impl ObservationProtocol {
    fn progress_part(&self, part: &maka_agent_facts::model::ModelPart) {
        if self.scope.purpose == ModelPurpose::Main
            && let maka_agent_facts::model::ModelPart::Text {
                text_kind: maka_agent_facts::model::TextKind::Text,
                text,
                provider_options,
            } = part
            && provider_options
                .as_deref()
                .and_then(maka_agent_facts::model::responses_message_phase)
                == Some("commentary")
            && let Some(p) = self.progress.as_ref().and_then(std::sync::Weak::upgrade)
        {
            p.commentary(text.chunks().flat_map(str::chars));
        }
    }

    fn continuation(
        &self,
        index: u64,
        part: &maka_agent_facts::model::ModelPart,
    ) -> Result<Option<ContentBlob>, RunError> {
        self.contract
            .as_ref()
            .and_then(|contract| self.binding.continuation_cursor(contract, part))
            .map(|cursor| -> Result<ContentBlob, RunError> {
                Ok(ContentBlob::json(&ItemContinuation {
                    protocol: format!("{PROTOCOL}/continuation"),
                    version: VERSION,
                    run: self.run,
                    attempt: self.attempt,
                    contract: self.contract_ref.clone(),
                    index,
                    part_digest: maka_agent_engine::digest(part)?,
                    cursor,
                })?)
            })
            .transpose()
    }
    async fn part(
        &self,
        part: maka_agent_facts::model::ModelPart,
        index: u64,
        writer: &mut maka_agent_facts::model::assembly::AttemptWriter,
        send: &mpsc::Sender<Result<ModelObservation, RunError>>,
        cancellation: &CancellationToken,
    ) -> Result<bool, RunError> {
        self.progress_part(&part);
        let continuation = self.continuation(index, &part)?;
        let replayable = continuation.is_some();
        let fact = self
            .witness
            .part(index, part, continuation, witnessed_at()?)
            .await?;
        emit(send, cancellation, Ok(ModelObservation::Recorded { fact })).await;
        let cut = self.history.capture().await?;
        let sequence = self
            .history
            .fact_sequence(&cut, self.run, fact)
            .await?
            .ok_or_else(|| {
                RunError::ReconciliationRequired(
                    "committed model witness has no canonical sequence".into(),
                )
            })?;
        writer.recorded(maka_agent_facts::model::assembly::PartReceipt {
            part: maka_agent_facts::model::recorded::RecordedPartRef {
                event_id: fact.to_string(),
                ordinal: index,
            },
            sequence,
        });
        publish_preview(&self.preview, writer.snapshot());
        Ok(replayable)
    }
}
struct CompletedModelTurn {
    first_token_at: Option<UnixMillis>,
    parts: Vec<(u64, maka_agent_facts::model::ModelPart, Option<ContentBlob>)>,
    usage: maka_agent_facts::model::ModelUsage,
    protocol: Value,
}

enum ReceiveOutcome {
    Completed(Option<Box<CompletedModelTurn>>),
    Steered,
}

async fn pending_steering(log: &SessionStore, state: &Store, run: RunId) -> Result<(), RunError> {
    let mut changes = log.subscribe_commits()?;
    let queue = state.queue();
    loop {
        changes.borrow_and_update();
        if queue.has_pending_steering(log.id().into(), run).await? {
            return Ok(());
        }
        changes
            .changed()
            .await
            .map_err(|_| maka_event_log::StoreError::ConnectionClosed)?;
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Stream receiver tracks optional deferred first-token timestamp across fallback paths"
)]
async fn receive(
    stream: &mut maka_model::ModelStream,
    writer: &mut maka_agent_facts::model::assembly::AttemptWriter,
    item_acceptance: bool,
    observation: &ObservationProtocol,
    send: &mpsc::Sender<Result<ModelObservation, RunError>>,
    cancellation: &CancellationToken,
    log: &SessionStore,
    pending_first_token: &mut Option<UnixMillis>,
) -> Result<ReceiveOutcome, RunError> {
    use maka_agent_facts::model::{ModelEvent, recorded::ModelObservation as RawObservation};
    let private_summary = observation.scope.purpose == ModelPurpose::Summary;
    let mut pending = BTreeMap::new();
    let mut emitted = 0u64;
    let mut saw_token = false;
    let mut saw_provider_tool = false;
    let mut clock = crate::model_time::ModelTime::new();
    let mut provider_inputs = std::collections::BTreeSet::new();
    let mut can_steer = !private_summary && observation.contract.is_some();
    let steering = pending_steering(log, &observation.state, observation.run);
    tokio::pin!(steering);
    let flush = tokio::time::sleep(std::time::Duration::from_millis(25));
    tokio::pin!(flush);
    loop {
        // Only poll steering between complete event observations. Dropping a
        // partially published item could leave its tool or replay proof orphaned.
        // Flush buffered parts at most 25ms after the first one completed, even
        // when later stream events arrive faster than the batching delay.
        let has_buffered = !pending.is_empty();
        let next = tokio::select! {
            biased;
            _ = &mut flush, if has_buffered => {
                if let Some(first_at) = pending_first_token.take() {
                    let fact = observation.witness.first_token(first_at).await?;
                    emit(send, cancellation, Ok(ModelObservation::Recorded { fact })).await;
                }
                while let Some(part) = pending.remove(&emitted) {
                    can_steer &= observation
                        .part(part, emitted, writer, send, cancellation)
                        .await?;
                    emitted += 1;
                }
                if !pending.is_empty() {
                    flush.as_mut().reset(
                        tokio::time::Instant::now() + std::time::Duration::from_millis(25),
                    );
                }
                continue;
            }
            next = stream.next() => next,
            result = &mut steering, if can_steer => {
                result?;
                return Ok(ReceiveOutcome::Steered);
            }
        };
        let Some(next) = next else { break };
        let emission = next?;
        match &emission.event {
            ModelEvent::ToolInputStarted {
                id,
                provider_executed: true,
                ..
            } => {
                provider_inputs.insert(id.clone());
            }
            ModelEvent::ToolCall(call) if call.provider_executed => {
                // Argument generation belongs to the model. A terminal-only receipt
                // cannot tell us when the provider actually began running the tool.
                if provider_inputs.remove(&call.id) {
                    clock.tool_started(&call.id);
                } else {
                    clock.unmeasured_tool();
                }
            }
            ModelEvent::ProviderToolResult { id, .. } => clock.tool_finished(id),
            _ => {}
        }
        if !private_summary
            && let Some(progress) = observation
                .progress
                .as_ref()
                .and_then(std::sync::Weak::upgrade)
        {
            use crate::contract::WorkerProgressKind as Kind;
            match &emission.event {
                ModelEvent::PartStarted { text_kind, .. } => progress.phase(
                    if *text_kind == maka_agent_facts::model::TextKind::Thinking {
                        Kind::Thinking
                    } else {
                        Kind::Generating
                    },
                ),
                ModelEvent::ToolCall(call) if call.provider_executed => progress.start(
                    &call.id,
                    &call.name,
                    call.input.as_json().unwrap_or(&serde_json::Value::Null),
                ),
                ModelEvent::ProviderToolResult { id, .. } => progress.finish(id),
                _ => {}
            }
        }
        let finished = matches!(&emission.event, ModelEvent::Finished { .. });
        let model_time_ms = finished.then(|| clock.millis()).flatten();
        let first_token = !saw_token
            && match &emission.event {
                ModelEvent::PartDelta { text, .. } | ModelEvent::ToolInputDelta { text, .. } => {
                    !text.is_empty()
                }
                ModelEvent::ToolInputStarted { name, .. } => !name.is_empty(),
                ModelEvent::ToolCall(_) => true,
                _ => false,
            };
        let at = std::time::SystemTime::now();
        let observations = writer.push(emission.event, at)?;
        if !private_summary {
            publish_preview(&observation.preview, writer.snapshot());
        }
        if !private_summary
            && matches!(&observations[..], [.., RawObservation::Part(_)])
            && !saw_provider_tool
        {
            for event in &observations {
                if let RawObservation::Part(record) = event
                    && matches!(
                        record.part.as_ref(),
                        maka_agent_facts::model::ModelPart::ToolCall { call }
                            if call.provider_executed
                    )
                {
                    saw_provider_tool = true;
                }
            }
        }
        if first_token {
            let first_at = observation_time(at)?;
            saw_token = true;
            if private_summary || saw_provider_tool {
                let fact = observation.witness.first_token(first_at).await?;
                emit(send, cancellation, Ok(ModelObservation::Recorded { fact })).await;
            } else {
                *pending_first_token = Some(first_at);
            }
        }
        if item_acceptance && !private_summary && !finished {
            let was_empty = pending.is_empty();
            for event in observations {
                if let RawObservation::Part(record) = event {
                    pending.insert(record.ordinal, record.part.as_ref().clone());
                }
            }
            if was_empty && !pending.is_empty() {
                flush
                    .as_mut()
                    .reset(tokio::time::Instant::now() + std::time::Duration::from_millis(25));
            }
            if saw_provider_tool {
                if let Some(first_at) = pending_first_token.take() {
                    let fact = observation.witness.first_token(first_at).await?;
                    emit(send, cancellation, Ok(ModelObservation::Recorded { fact })).await;
                }
                while let Some(part) = pending.remove(&emitted) {
                    can_steer &= observation
                        .part(part, emitted, writer, send, cancellation)
                        .await?;
                    emitted += 1;
                }
                if !pending.is_empty() {
                    flush
                        .as_mut()
                        .reset(tokio::time::Instant::now() + std::time::Duration::from_millis(25));
                }
            }
        }
        if finished {
            let step = writer.completed()?;
            let first_buffered = emitted;
            let mut buffered = Vec::new();
            if !private_summary {
                for record in step
                    .parts()
                    .iter()
                    .filter(|record| record.ordinal >= first_buffered)
                {
                    let part = record.part.as_ref().clone();
                    observation.progress_part(&part);
                    let continuation = observation.continuation(record.ordinal, &part)?;
                    buffered.push((record.ordinal, part, continuation));
                }
            }
            let summary = if private_summary {
                let result = maka_agent_facts::context::SummaryResult::from_parts(
                    step.finish_reason,
                    step.parts().iter().map(|record| record.part.as_ref()),
                );
                match &result {
                    maka_agent_facts::context::SummaryResult::Text { .. }
                        if step.compaction.is_some() =>
                    {
                        None
                    }
                    _ => Some(result),
                }
            } else {
                None
            };
            let protocol = serde_json::to_value(maka_agent_facts::context::ModelClosureProtocol {
                model_time_ms,
                finish_reason: step.finish_reason,
                provider_options: step.provider_options.map(Arc::unwrap_or_clone),
                cache_read_reported: (step.usage.cache_read_tokens == Some(0)).then_some(true),
                response_id: step.response_id,
                model: step.model,
                timestamp: step.timestamp,
                compaction: step.compaction,
                summary,
            })
            .map_err(RunError::Json)?;
            if !private_summary {
                return Ok(ReceiveOutcome::Completed(Some(Box::new(
                    CompletedModelTurn {
                        first_token_at: pending_first_token.take(),
                        parts: buffered,
                        usage: step.usage,
                        protocol,
                    },
                ))));
            }
            let fact = observation
                .witness
                .closed_with_parts(
                    buffered,
                    maka_agent_facts::accounting::Outcome::Success,
                    None,
                    step.usage,
                    protocol,
                    witnessed_at()?,
                )
                .await?;
            emit(send, cancellation, Ok(ModelObservation::Recorded { fact })).await;
            return Ok(ReceiveOutcome::Completed(None));
        }
    }
    Err(maka_model::ModelError::Adapter(
        "original stream ended without an upstream Finished receipt".into(),
    )
    .into())
}
fn private_partial_blob(
    cut: &maka_agent_facts::model::assembly::AttemptCut,
) -> Result<ContentBlob, RunError> {
    let partial = cut.partial().ok_or_else(|| {
        RunError::InvalidInput("private model partial requires its original Main cut".into())
    })?;
    Ok(ContentBlob::json(
        &maka_agent_facts::model::recorded::PrivateModelPartial {
            binding: cut.binding.clone(),
            revision: cut.revision,
            depends_on: cut.depends_on,
            partial,
        },
    )?)
}
fn witnessed_at() -> Result<UnixMillis, RunError> {
    observation_time(std::time::SystemTime::now())
}

fn observation_time(time: std::time::SystemTime) -> Result<UnixMillis, RunError> {
    let at = time
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|error| RunError::Internal(error.to_string()))?
        .as_millis()
        .try_into()
        .map_err(|_| RunError::Internal("model observation timestamp overflows".into()))?;
    Ok(UnixMillis(at))
}

fn local_authorization_outcome(
    denial: Option<materialize::Denial>,
    error: &RunError,
    proactive: bool,
    cleanup_confirmed: bool,
    cleanup_recorded: bool,
) -> Option<RunError> {
    if !cleanup_confirmed || !cleanup_recorded {
        return None;
    }
    match denial {
        Some(materialize::Denial::Memory(message)) => Some(RunError::FrozenMemoryDenied(message)),
        Some(materialize::Denial::Other(message))
            if !proactive
                && !error.is_cleanup_unconfirmed()
                && !matches!(
                    error,
                    RunError::Cancelled | RunError::Model(maka_model::ModelError::Cancelled)
                ) =>
        {
            Some(RunError::Model(maka_model::ModelError::LocalAuthorization(
                message,
            )))
        }
        _ if !proactive => match error {
            RunError::Model(maka_model::ModelError::LocalAuthorization(message)) => Some(
                RunError::Model(maka_model::ModelError::LocalAuthorization(message.clone())),
            ),
            _ => None,
        },
        _ => None,
    }
}

fn terminal_outcome(
    error: &RunError,
    purpose: ModelPurpose,
) -> Option<maka_agent_facts::accounting::Outcome> {
    let RunError::Model(error) = error else {
        return None;
    };
    if matches!(
        error,
        maka_model::ModelError::ImageInputPayloadTooLarge { .. }
            | maka_model::ModelError::LocalAuthorization(_)
    ) || (purpose == ModelPurpose::Main
        && matches!(error, maka_model::ModelError::ContextOverflow { .. }))
    {
        return None;
    }
    (crate::model::inference_outcome(error) == maka_agent_facts::accounting::Outcome::Error)
        .then_some(maka_agent_facts::accounting::Outcome::Error)
}

fn input_has_skill_preparation(input: &RunInput) -> bool {
    let RunInput::Message {
        content,
        source_messages,
        ..
    } = input
    else {
        return false;
    };
    if source_messages.is_empty() {
        super::skills::has_receipt(content)
    } else {
        source_messages
            .iter()
            .any(|source| super::skills::has_receipt(&source.message.content))
    }
}

/// Background wake-ups (`SessionCompletion`, `ScheduledTask`, `Goal`,
/// `CheckpointHandoff`, `ContextCompact`) bypass `prepare_skills`, so inherit
/// the most recent prepared Run's skill catalog to keep `system.text` stable
/// across turns and preserve prompt caches.
/// True when this Run went through `prepare_skills` (so an absent skill receipt
/// means no skill library is configured or the catalog is empty, avoiding any
/// backwards history walk on interactive turns).
fn run_went_through_skill_preparation(
    trigger: &maka_agent_facts::durable::Trigger,
    session_id: &str,
    input: &RunInput,
) -> bool {
    if input_has_skill_preparation(input) {
        return true;
    }
    let maka_agent_facts::durable::Trigger::Message { .. } = trigger else {
        return false;
    };
    let RunInput::Message {
        source_messages, ..
    } = input
    else {
        return false;
    };
    if source_messages.is_empty() {
        return true;
    }
    source_messages.iter().any(|source| {
        matches!(
            &source.message.origin,
            None | Some(
                maka_agent_facts::message::MessageOrigin::Room { .. }
                    | maka_agent_facts::message::MessageOrigin::RoomSpace { .. }
            )
        ) || matches!(
            &source.message.origin,
            Some(maka_agent_facts::message::MessageOrigin::Session { execution, .. })
                if execution.session_id != session_id
        )
    })
}

async fn inherit_prior_skills(
    state: &maka_agent_state::Store,
    history: &maka_agent_state::session_history::SessionHistory,
    mut before: maka_agent_state::session_history::HistoryCut,
    system: &mut Option<SystemPrompt>,
) -> Result<(), RunError> {
    while let Some(prior) = history.latest(&before).await? {
        if let Ok(prior_input) =
            serde_json::from_slice::<RunInput>(&state.content(prior.run, prior.spec.input).await?)
            && run_went_through_skill_preparation(
                &prior.spec.trigger,
                &prior.spec.session_id,
                &prior_input,
            )
        {
            merge_input_skills(system, &prior_input)?;
            break;
        }
        before = history.capture_before(prior.run).await?;
    }
    Ok(())
}

async fn resolve_continuation_skills(
    state: &maka_agent_state::Store,
    source_run: RunId,
    system: &mut Option<SystemPrompt>,
) -> Result<(), RunError> {
    let mut ancestry = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut current = source_run;
    while seen.insert(current) {
        let view = state.frontier(current).await?;
        let input: RunInput =
            serde_json::from_slice(&state.content(current, view.spec.input.clone()).await?)
                .map_err(|error| RunError::InvalidInput(error.to_string()))?;
        let predecessor = input
            .inherited_claim()
            .map(|claim| claim.source.execution.run_id);
        ancestry.push((view, input));
        let Some(predecessor) = predecessor else {
            break;
        };
        current = predecessor;
    }
    let (root, root_input) = ancestry.last().expect("continuation ancestry");
    if !run_went_through_skill_preparation(&root.spec.trigger, &root.spec.session_id, root_input) {
        let history = state.session_history(root.spec.owner.clone(), root.spec.session_id.clone());
        let before = history.capture_before(root.run).await?;
        inherit_prior_skills(state, &history, before, system).await?;
    }
    for (_, input) in ancestry.into_iter().rev() {
        merge_input_skills(system, &input)?;
    }
    Ok(())
}

pub(super) async fn resolve_input_skills(
    state: &maka_agent_state::Store,
    view: &RunView,
    input: &RunInput,
    system: &mut Option<SystemPrompt>,
) -> Result<(), RunError> {
    merge_input_skills(system, input)?;
    if run_went_through_skill_preparation(&view.spec.trigger, &view.spec.session_id, input) {
        return Ok(());
    }
    let history = state.session_history(view.spec.owner.clone(), view.spec.session_id.clone());
    let before = history.capture_before(view.run).await?;
    inherit_prior_skills(state, &history, before, system).await
}

pub(super) fn merge_input_skills(
    system: &mut Option<SystemPrompt>,
    input: &RunInput,
) -> Result<(), RunError> {
    let RunInput::Message {
        content,
        source_messages,
        ..
    } = input
    else {
        return Ok(());
    };
    if source_messages.is_empty() {
        return merge_skill(system, content);
    }
    let mut seen = std::collections::BTreeSet::new();
    for source in source_messages {
        if let Some(skill) =
            super::skills::prompt(&source.message.content).map_err(RunError::InvalidInput)?
            && seen.insert(maka_agent_engine::digest(&skill)?)
        {
            append_skill(system, skill);
        }
    }
    Ok(())
}
fn merge_skill(
    system: &mut Option<SystemPrompt>,
    content: &maka_agent_facts::input::MessageInput,
) -> Result<(), RunError> {
    if let Some(skill) = super::skills::prompt(content).map_err(RunError::InvalidInput)? {
        append_skill(system, skill);
    }
    Ok(())
}
fn has_skill_section(system_text: &str, skill_text: &str) -> bool {
    system_text == skill_text
        || system_text
            .strip_suffix(skill_text)
            .is_some_and(|prefix| prefix.ends_with("\n\n"))
        || system_text
            .strip_prefix(skill_text)
            .is_some_and(|rest| rest.starts_with("\n\n"))
        || system_text.contains(&format!("\n\n{skill_text}\n\n"))
}
fn append_skill(system: &mut Option<SystemPrompt>, skill: SystemPrompt) {
    match system {
        Some(system) => {
            if !has_skill_section(&system.text, &skill.text) {
                system.text.push_str("\n\n");
                system.text.push_str(&skill.text);
            }
            for source in skill.sources {
                if !system.sources.contains(&source) {
                    system.sources.push(source);
                }
            }
        }
        None => *system = Some(skill),
    }
}

async fn emit(
    send: &mpsc::Sender<Result<ModelObservation, RunError>>,
    _cancellation: &CancellationToken,
    value: Result<ModelObservation, RunError>,
) {
    // This channel only wakes the driver. Canonical evidence precedes every Recorded ack.
    let _ = send.try_send(value);
}

fn ensure_no_unknown_provider_effect(
    attempt: ModelAttemptId,
    parts: &[maka_agent_facts::model::ModelPart],
) -> Result<(), RunError> {
    match missing_provider_result(parts) {
        Some(call) => Err(RunError::from(BlockerKind::ProviderEffectUnknown {
            attempt,
            call: call.to_owned(),
        })),
        None => Ok(()),
    }
}

fn withheld(attempt: &maka_agent_state::fold::Attempt) -> Option<String> {
    let closed = attempt
        .closed
        .as_ref()
        .filter(|closed| closed.outcome == maka_agent_facts::accounting::Outcome::Error)?;
    let protocol: maka_agent_facts::context::ModelFailureProtocol =
        serde_json::from_value(closed.protocol.clone()).ok()?;
    match protocol.failure {
        maka_model::ModelError::Provider(failure)
            if failure.reason()
                == maka_agent_facts::model::error::ProviderFailureReason::Withheld =>
        {
            Some(failure.message().to_owned())
        }
        _ => None,
    }
}

fn withheld_before(view: &RunView, attempt: ModelAttemptId) -> bool {
    withheld_before_in(&view.attempts, view.proactive_summary, attempt)
}

fn withheld_before_in(
    attempts: &BTreeMap<ModelAttemptId, maka_agent_state::fold::Attempt>,
    proactive_summary: Option<ModelAttemptId>,
    attempt: ModelAttemptId,
) -> bool {
    attempts.iter().any(|(id, earlier)| {
        *id != attempt && Some(*id) != proactive_summary && withheld(earlier).is_some()
    })
}

fn withheld_note(language: maka_agent_facts::language::Language, reason: &str) -> String {
    maka_agent_facts::i18n::driver::withheld_response_note(language, reason)
}

fn missing_provider_result(parts: &[maka_agent_facts::model::ModelPart]) -> Option<&str> {
    use maka_agent_facts::model::ModelPart;
    let results: std::collections::BTreeSet<_> = parts
        .iter()
        .filter_map(|part| match part {
            ModelPart::ToolResult { id, .. } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    for part in parts {
        if let ModelPart::ToolCall { call } = part
            && call.provider_executed
            && !results.contains(call.id.as_str())
        {
            return Some(&call.id);
        }
    }
    None
}

fn recovery_for_failure(
    error: &RunError,
    run: RunId,
    attempt: ModelAttemptId,
    request: ContentRef,
    adapter: SourceRevision,
    parts: &[maka_agent_facts::model::ModelPart],
    withheld_before: bool,
) -> Result<RecoveryEvidence, RunError> {
    if let RunError::Model(maka_model::ModelError::ContextOverflow { observed_output }) = error {
        if !observed_output && !parts.is_empty() {
            return Err(RunError::ReconciliationRequired(
                "provider no-output overflow contradicts recorded model parts".into(),
            ));
        }
        return Ok(RecoveryEvidence {
            recovery: AttemptRecovery::ContextOverflow {
                observed_output: *observed_output,
            },
            contents: vec![],
        });
    }
    let blocked = || RecoveryEvidence {
        recovery: AttemptRecovery::Blocked {
            diagnostic: "original adapter supplied no safe replay or prefix continuation proof"
                .into(),
        },
        contents: vec![],
    };
    let RunError::Model(maka_model::ModelError::Provider(failure)) = error else {
        return Ok(blocked());
    };
    failure.validate()?;
    // The model hears about one withheld response and chooses another approach; a second ends the Run.
    if failure.reason() == maka_agent_facts::model::error::ProviderFailureReason::Withheld {
        return Ok(if withheld_before {
            blocked()
        } else {
            RecoveryEvidence {
                recovery: AttemptRecovery::ContinueFromHistory { not_before: None },
                contents: vec![],
            }
        });
    }
    if !failure.retryable() {
        return Ok(blocked());
    }
    if failure.retry_at_unix_ms().is_some_and(|at| {
        retry_wait_exceeded(
            at,
            maka_agent_facts::model::error::ProviderFailure::now_unix_ms(),
        )
    }) {
        return Ok(RecoveryEvidence {
            recovery: AttemptRecovery::Blocked {
                diagnostic: "provider asked to retry after more than 15 minutes".into(),
            },
            contents: vec![],
        });
    }
    let not_before = failure
        .retry_at_unix_ms()
        .map(|time| i64::try_from(time).map(UnixMillis))
        .transpose()
        .map_err(|_| RunError::InvalidInput("provider retry deadline overflows".into()))?;
    if parts.is_empty() && failure.replay_safe() {
        return Ok(RecoveryEvidence {
            recovery: AttemptRecovery::FrozenRetrySafe { not_before },
            contents: vec![],
        });
    }
    if missing_provider_result(parts).is_none()
        && !parts.is_empty()
        && failure.retained_output_safe()
    {
        let proof = ContentBlob::json(&PrefixProof {
            run,
            attempt,
            request,
            adapter,
            items: parts.len() as u64,
            digest: maka_agent_engine::digest(&parts)?,
            basis: PrefixBasis::ProviderFailure {
                failure: failure.clone(),
            },
        })?;
        return Ok(RecoveryEvidence {
            recovery: AttemptRecovery::ProjectPrefixSafe {
                prefix: proof.reference().clone(),
                not_before,
            },
            contents: vec![proof],
        });
    }
    // The stream ended without a verbatim-replayable prefix; continue from canonical history.
    Ok(RecoveryEvidence {
        recovery: AttemptRecovery::ContinueFromHistory { not_before },
        contents: vec![],
    })
}

/// Format a concise MCP tool inventory only on the first Model turn with
/// selected MCP tools or when a Run's frozen selected `mcp__*` tool set
/// differs from its actual predecessor Run in session history. Computing this
/// during model-input projection keeps queued edits/removals accurate, leaves
/// persisted user messages clean, and preserves byte-identical KV prefix caches.
fn mcp_context_section(
    servers: &std::collections::BTreeMap<String, Vec<String>>,
    previous: Option<&std::collections::BTreeSet<String>>,
) -> (Option<String>, std::collections::BTreeSet<String>) {
    let current: std::collections::BTreeSet<String> = servers
        .values()
        .flat_map(|tools| tools.iter().cloned())
        .collect();
    let changed = match previous {
        None => !current.is_empty(),
        Some(prev) => prev != &current,
    };
    if !changed {
        return (None, current);
    }
    let mut section = String::from("<mcp_servers>\n");
    if servers.is_empty() {
        section.push_str("No external MCP servers are currently connected.\n");
    } else {
        section.push_str(
            "Connected MCP servers available as tools (inspect schemas via ALL_TOOLS or tool_search):\n",
        );
        for (server, tools) in servers {
            section.push_str(&format!("- {server}: {}\n", tools.join(", ")));
        }
    }
    section.push_str("</mcp_servers>");
    (Some(section), current)
}

fn append_mcp_section(content: &mut maka_agent_facts::input::MessageInput, section: &str) {
    if !content.text.is_empty() {
        content.text.push_str("\n\n");
    }
    content.text.push_str(section);
}

pub(crate) async fn append_continuation_cue(
    language: maka_agent_facts::language::Language,
    messages: &mut preparation::PromptBuilder,
) -> Result<(), RunError> {
    if messages.needs_continuation_cue() {
        let cue = maka_agent_facts::i18n::driver::continuation_cue(language);
        messages
            .append(maka_model::prompt::Message::user(cue))
            .await?;
    }
    Ok(())
}

fn length_limit_no_output_cue(language: maka_agent_facts::language::Language) -> &'static str {
    maka_agent_facts::i18n::driver::length_limit_no_output_cue(language)
}

fn required_tool_fallback_cue(language: maka_agent_facts::language::Language) -> &'static str {
    maka_agent_facts::i18n::driver::required_tool_fallback_cue(language)
}

/// The longest provider-requested wait a Run sleeps through before ending instead.
const MAX_RETRY_WAIT_MS: u64 = 15 * 60 * 1_000;

fn retry_wait_exceeded(retry_at_unix_ms: u64, now_unix_ms: u64) -> bool {
    retry_at_unix_ms.saturating_sub(now_unix_ms) > MAX_RETRY_WAIT_MS
}

fn format_retry_diagnostic(error: &RunError, now_unix_ms: u64) -> String {
    let base = error.to_string();
    let RunError::Model(maka_model::ModelError::Provider(failure)) = error else {
        return base;
    };
    let Some(at) = failure
        .retry_at_unix_ms()
        .filter(|at| retry_wait_exceeded(*at, now_unix_ms))
    else {
        return base;
    };
    match i64::try_from(at)
        .ok()
        .and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok())
    {
        Some(ts) => format!("{base} (the service asks to retry after {ts})"),
        None => format!("{base} (the service asks to retry after more than 15 minutes)"),
    }
}

#[cfg(test)]
mod policy_tests {
    use super::*;
    use maka_agent_facts::configuration::{
        InputModalities, MediaTransportCapabilities, ModelCapabilities,
    };
    use maka_model::{ProviderConfig, ProviderKind};

    fn sample_provider(
        vision: Option<bool>,
        modalities: InputModalities,
        media_transport: MediaTransportCapabilities,
    ) -> ProviderConfig {
        ProviderConfig {
            remote: None,
            adapter: None,
            connection_id: Some("conn-1".into()),
            kind: ProviderKind::OpenaiResponses,
            base_url: "https://api.openai.com/v1".into(),
            model: "gpt-6.3-astra".into(),
            auth: maka_model::ProviderAuth::ApiKey("sk-test".into()),
            headers: Default::default(),
            network: Default::default(),
            capabilities: ModelCapabilities {
                vision,
                ..Default::default()
            },
            image_input: None,
            body_overlay: None,
            request_compression: Default::default(),
            input_modalities: modalities,
            media_transport,
        }
    }

    #[test]
    fn legacy_vision_policy_matches_capabilities_vision_and_survives_compaction_redispatch() {
        let legacy_provenance = json!({
            "modelInputPolicy": { "vision": true, "imageInput": null }
        });
        let legacy_route_baseline = preparation::route_identity(&sample_provider(
            None,
            InputModalities {
                image: true,
                audio: false,
                video: false,
                pdf: false,
            },
            MediaTransportCapabilities::default(),
        ))
        .unwrap();

        // Upgraded provider has explicit text-only modalities (image=false) + vision=None,
        // plus newly enabled OpenAI Files API media_transport.
        let mut adopted_provider = sample_provider(
            None,
            InputModalities {
                image: false,
                audio: true,
                video: true,
                pdf: false,
            },
            MediaTransportCapabilities {
                files_api: true,
                server_video_read: true,
                inline_video_file: false,
            },
        );
        validate_provider_input_policy(&legacy_provenance, &mut adopted_provider).unwrap();
        assert_eq!(
            adopted_provider.input_modalities,
            InputModalities {
                image: true,
                audio: false,
                video: false,
                pdf: false,
            }
        );
        assert_eq!(
            adopted_provider.media_transport,
            MediaTransportCapabilities::default()
        );
        assert_eq!(
            preparation::route_identity(&adopted_provider).unwrap(),
            legacy_route_baseline
        );

        // Second dispatch after compaction keeps the original legacy provenance untouched,
        // so fresh provider capture validates and reproduces the exact same route_identity.
        let mut redispatch_provider = sample_provider(
            None,
            InputModalities {
                image: false,
                audio: true,
                video: true,
                pdf: false,
            },
            MediaTransportCapabilities {
                files_api: true,
                server_video_read: true,
                inline_video_file: false,
            },
        );
        validate_provider_input_policy(&legacy_provenance, &mut redispatch_provider).unwrap();
        assert_eq!(
            preparation::route_identity(&redispatch_provider).unwrap(),
            legacy_route_baseline
        );

        // Mismatched legacy vision (false vs capabilities.vision=None -> true) is rejected.
        let mismatched = json!({
            "modelInputPolicy": { "vision": false, "imageInput": null }
        });
        assert!(validate_provider_input_policy(&mismatched, &mut redispatch_provider).is_err());

        // New modalities-format policy remains strict without relaxing to legacy semantics.
        let modern_provenance = json!({
            "modelInputPolicy": {
                "modalities": { "image": false, "audio": false, "video": false, "pdf": false },
                "imageInput": null
            }
        });
        let mut audio_provider = sample_provider(
            None,
            InputModalities {
                image: false,
                audio: true,
                video: false,
                pdf: false,
            },
            MediaTransportCapabilities::default(),
        );
        assert!(validate_provider_input_policy(&modern_provenance, &mut audio_provider).is_err());
    }
}
