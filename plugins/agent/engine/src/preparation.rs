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

//! Semantic request preparation. No attempt admission, execution or recovery decisions.
pub use crate::continuation::{
    validate_continuation, validate_continuation_source, validate_replay_boundary,
};
use crate::{RunError, digest, history, prepared_prompt::PreparedPrompt};
use maka_agent_facts::tool_output::ReturnedToolResult;
use maka_agent_facts::{context::ModelPurpose, language::Language};
use maka_model::{ModelRequest, ToolDefinition};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

// Measured usage and separate preparation/adoption follow OpenCode V2
// 55276f2108c8853f94cf16dc530e7754a6ce8318; see docs/code-origin-audit.md and LICENSE.
#[derive(Clone, Copy)]
pub struct Calibration {
    input: u64,
    estimated: u64,
}
impl Calibration {
    pub fn for_route(
        sample: maka_agent_state::session_history::ModelCalibrationSample,
        binding: &maka_agent_facts::execution::ModelBinding,
        model: &str,
        route: &str,
        checkpoint: Option<&str>,
    ) -> Option<Self> {
        (sample.binding.host_root_id == binding.host_root_id
            && sample.binding.connection_id == binding.connection_id
            && sample.binding.model == binding.model
            && sample.model_id == model
            && sample.route_identity == route
            && sample.previous_checkpoint_id.as_deref() == checkpoint
            && sample.input_tokens > 0)
            .then_some(Self {
                input: sample.input_tokens,
                estimated: sample.original_estimate,
            })
    }
    pub fn estimate(self, current: u64) -> u64 {
        if current >= self.estimated {
            self.input.saturating_add(current - self.estimated)
        } else {
            self.input.saturating_sub(self.estimated - current)
        }
    }
}

pub struct PromptSettings<'a> {
    pub operation: maka_agent_facts::context::ModelOperation,
    pub codex: Option<&'a maka_agent_facts::context::CodexRequestProvenance>,
    pub language: Language,
    pub provider: &'a maka_model::ProviderConfig,
    pub options: &'a serde_json::Value,
    pub context_window: Option<u64>,
    pub tool_choice: maka_model::ToolChoiceMode,
}

pub use crate::history::canonical_prompt::PromptPrefixState;
pub use crate::history::preparation_io::PreparationIo;

pub struct PromptBuilder {
    builder: crate::history::canonical_prompt::Builder,
    arena: crate::history::capture_arena::CaptureArena,
    media_capture: Arc<crate::history::canonical_prompt::MediaCapture>,
    resources: maka_model::ModelPreparationResources,
    preparation: Arc<crate::history::preparation::RequestPreparation>,
}
impl PromptBuilder {
    fn initial_staging_bytes() -> usize {
        2 * crate::history::capture_arena::CaptureArena::metadata_bytes()
            + crate::history::preparation::RequestPreparation::metadata_bytes()
            + crate::history::canonical_prompt::Builder::resident_bytes()
            + PreparedPrompt::overlay_plan_bytes(true, true, 2)
    }

    pub async fn new(
        io: PreparationIo,
        resources: maka_model::ModelPreparationResources,
        cancellation: &CancellationToken,
    ) -> Result<Self, RunError> {
        let metadata = Self::initial_staging_bytes();
        let staged = tokio::select! {biased;_=cancellation.cancelled()=>return Err(RunError::Cancelled),staged=resources.reserve_staging(metadata)=>staged?};
        Self::from_staged(io, resources, cancellation, staged).await
    }

    /// Try to allocate a prompt builder without blocking on staging admission.
    /// Optional prefix-seeding paths use this so tight staging budgets never block
    /// or self-deadlock primary request preparation.
    pub async fn try_new(
        io: PreparationIo,
        resources: maka_model::ModelPreparationResources,
        cancellation: &CancellationToken,
    ) -> Result<Option<Self>, RunError> {
        if cancellation.is_cancelled() {
            return Err(RunError::Cancelled);
        }
        let metadata = Self::initial_staging_bytes();
        let Some(staged) = resources.try_reserve_staging(metadata)? else {
            return Ok(None);
        };
        Ok(Some(
            Self::from_staged(io, resources, cancellation, staged).await?,
        ))
    }

    async fn from_staged(
        io: PreparationIo,
        resources: maka_model::ModelPreparationResources,
        cancellation: &CancellationToken,
        staged: maka_model::StagedPreparation,
    ) -> Result<Self, RunError> {
        let preparation = crate::history::preparation::RequestPreparation::new(staged);
        use crate::history::{canonical_prompt::MediaCapture, capture_arena::CaptureArena};
        let resident = CaptureArena::reserve_prefix(&preparation, &resources)?;
        let arena = CaptureArena::new(io.clone(), resident).await?;
        let media_capture = MediaCapture::new(io, resources.clone(), preparation.clone());
        let builder = match crate::history::canonical_prompt::Builder::new_external_media(
            arena.clone(),
            media_capture.clone(),
            resources.clone(),
            preparation.clone(),
            cancellation.clone(),
        ) {
            Ok(builder) => builder,
            Err(error) => {
                let original = RunError::from(error);
                return Err(match arena.close().await {
                    Ok(()) => original,
                    Err(close) => preparation_cleanup_error(original, close),
                });
            }
        };
        Ok(Self {
            builder,
            arena,
            media_capture,
            resources,
            preparation,
        })
    }
    /// Try to hydrate a prompt builder from a cached prefix without blocking on
    /// staging admission. Returning `Ok(None)` lets the caller release the optional
    /// resident cache permit before falling back to ordinary preparation.
    pub async fn try_from_prefix(
        io: PreparationIo,
        resources: maka_model::ModelPreparationResources,
        cancellation: &CancellationToken,
        prefix: &PromptPrefixState,
    ) -> Result<Option<Self>, RunError> {
        if cancellation.is_cancelled() {
            return Err(RunError::Cancelled);
        }
        let metadata = Self::initial_staging_bytes();
        let Some(staged) = resources.try_reserve_staging(metadata)? else {
            return Ok(None);
        };
        let preparation = crate::history::preparation::RequestPreparation::new(staged);
        use crate::history::{canonical_prompt::MediaCapture, capture_arena::CaptureArena};
        let desired = prefix.bytes.len().saturating_add(256 * 1024);
        let resident = CaptureArena::reserve_prefix_with_min(&preparation, &resources, desired)?;
        let arena = CaptureArena::new(io.clone(), resident).await?;
        let media_capture = match &prefix.media {
            Some(media) => {
                MediaCapture::from_prefix(io, resources.clone(), preparation.clone(), media).await
            }
            None => Ok(MediaCapture::new(
                io,
                resources.clone(),
                preparation.clone(),
            )),
        };
        let media_capture = match media_capture {
            Ok(media_capture) => media_capture,
            Err(error) => {
                let original = RunError::from(error);
                return Err(match arena.close().await {
                    Ok(()) => original,
                    Err(close) => preparation_cleanup_error(original, close),
                });
            }
        };
        let builder = match crate::history::canonical_prompt::Builder::from_prefix(
            arena.clone(),
            media_capture.clone(),
            resources.clone(),
            preparation.clone(),
            cancellation.clone(),
            prefix,
        )
        .await
        {
            Ok(builder) => builder,
            Err(error) => {
                let original = RunError::from(error);
                let main_close = arena.close().await;
                let media_close = match media_capture.current_arena() {
                    Some(media) => media.close().await,
                    None => Ok(()),
                };
                return Err(match main_close.and(media_close) {
                    Ok(()) => original,
                    Err(close) => preparation_cleanup_error(original, close),
                });
            }
        };
        Ok(Some(Self {
            builder,
            arena,
            media_capture,
            resources,
            preparation,
        }))
    }
    pub async fn prefix_snapshot_bytes(&self) -> Option<usize> {
        self.builder.prefix_snapshot_bytes().await
    }
    pub async fn snapshot_prefix(&self) -> Result<Option<PromptPrefixState>, RunError> {
        Ok(self.builder.snapshot_prefix().await?)
    }
    pub fn has_media(&self) -> bool {
        self.builder.has_media()
    }
    pub async fn append(&mut self, message: maka_model::prompt::Message) -> Result<(), RunError> {
        self.builder
            .append(message, false)
            .await
            .map_err(RunError::Preparation)
    }
    pub async fn append_cell_message(
        &mut self,
        message: maka_model::prompt::Message,
    ) -> Result<(), RunError> {
        self.builder
            .append_degradable_media(message)
            .await
            .map_err(RunError::Preparation)
    }
    pub async fn append_pinned_memory(&mut self, text: String) -> Result<(), RunError> {
        self.builder
            .append(maka_model::prompt::Message::user(text), true)
            .await?;
        Ok(())
    }
    pub async fn append_recipe(
        &mut self,
        recipe: &maka_agent_facts::model::prompt_source::source::MessageRecipe,
    ) -> Result<(), RunError> {
        self.builder.append_recipe(recipe, None).await?;
        Ok(())
    }
    pub fn has_non_system_messages(&self) -> bool {
        self.builder.has_non_system_messages()
    }
    pub fn needs_continuation_cue(&self) -> bool {
        self.builder.needs_continuation_cue()
    }
    pub fn effort_in_force(&self) -> Option<&serde_json::Value> {
        self.builder.effort_in_force()
    }
    pub async fn close(&self) -> std::io::Result<()> {
        let main = self.arena.close().await;
        let media = match self.media_capture.current_arena() {
            Some(media) => media.close().await,
            None => Ok(()),
        };
        main?;
        media
    }

    pub async fn finish(self) -> Result<PreparedPrompt, RunError> {
        self.finish_with_system(None)
            .await
            .map(|(prompt, _)| prompt)
    }

    async fn finish_with_system(
        self,
        system: Option<&maka_agent_facts::model::prompt_source::source::MessageRecipe>,
    ) -> Result<(PreparedPrompt, Option<SharedSnapshot>), RunError> {
        let (captured, layout) = match self.builder.finish_with_system(system).await {
            Ok(captured) => captured,
            Err(error) => {
                let original = RunError::from(error);
                let main_close = self.arena.close().await;
                let media_close = match self.media_capture.current_arena() {
                    Some(media) => media.close().await,
                    None => Ok(()),
                };
                return Err(match main_close.and(media_close) {
                    Ok(()) => original,
                    Err(close) => preparation_cleanup_error(original, close),
                });
            }
        };
        let snapshot = layout.map(|layout| {
            SharedSnapshot::new(
                layout,
                self.arena.clone(),
                captured.media_arena.clone(),
                captured.media_entries,
            )
        });
        let prompt = PreparedPrompt::from_canonical(
            captured.prompt,
            self.arena,
            captured.media_arena,
            self.resources,
            self.preparation,
            captured.resident_bytes,
        );
        Ok((prompt, snapshot))
    }
}

pub async fn prepare_prompt(
    builder: PromptBuilder,
    settings: &PromptSettings<'_>,
    cancellation: &CancellationToken,
    system: Option<Arc<String>>,
    purpose: ModelPurpose,
    instruction: Option<Arc<String>>,
) -> Result<PreparedPrompt, RunError> {
    let prompt = builder.finish().await?;
    initialize_prompt(prompt, settings, cancellation, system, purpose, instruction).await
}

/// Initial and tool-continuation requests keep their capture through publication
/// and dispatch and reuse it to publish frozen bytes when media is unchanged.
pub async fn prepare_dispatch_prompt(
    builder: PromptBuilder,
    settings: &PromptSettings<'_>,
    cancellation: &CancellationToken,
    system: Arc<String>,
) -> Result<(PreparedPrompt, Option<SharedSnapshot>), RunError> {
    let recipe = crate::prepared_prompt::OwnedOverlay::system(system.clone()).recipe();
    let (prompt, snapshot) = builder.finish_with_system(Some(&recipe)).await?;
    let prompt = initialize_prompt(
        prompt,
        settings,
        cancellation,
        Some(system),
        ModelPurpose::Main,
        None,
    )
    .await?;
    Ok((prompt, snapshot))
}

async fn initialize_prompt(
    mut prompt: PreparedPrompt,
    settings: &PromptSettings<'_>,
    cancellation: &CancellationToken,
    system: Option<Arc<String>>,
    purpose: ModelPurpose,
    instruction: Option<Arc<String>>,
) -> Result<PreparedPrompt, RunError> {
    let result = async {
        prompt
            .initialize_overlays(system, purpose == ModelPurpose::Summary, instruction)
            .await?;
        prompt.prepare_media(settings.provider, cancellation).await
    }
    .await;
    if let Err(error) = result {
        return Err(match prompt.close().await {
            Ok(()) => error,
            Err(close) => preparation_cleanup_error(error, close),
        });
    }
    Ok(prompt)
}

#[derive(Debug, thiserror::Error)]
#[error("{original}; closing the original preparation also failed: {cleanup}")]
struct PreparationAbort {
    #[source]
    original: RunError,
    cleanup: std::io::Error,
}
pub fn preparation_cleanup_error(original: RunError, cleanup: std::io::Error) -> RunError {
    RunError::PreparationCleanup(std::io::Error::other(PreparationAbort {
        original,
        cleanup,
    }))
}

pub use maka_agent_facts::history_snapshot::RequestSource;

pub async fn prepare_wire(
    settings: &PromptSettings<'_>,
    prompt: &mut PreparedPrompt,
    definitions: &[Arc<ToolDefinition>],
    max_output_tokens: Option<u64>,
    cancellation: &CancellationToken,
) -> Result<(), RunError> {
    prompt
        .compile_wire(
            settings.language,
            settings.provider,
            settings.options,
            definitions,
            cancellation,
        )
        .await?;
    prompt
        .fit_image_request(
            settings.language,
            settings.provider,
            settings.options,
            definitions,
            max_output_tokens,
            cancellation,
        )
        .await?;
    Ok(())
}

pub struct PreparedRequest {
    pub context_breakdown: maka_agent_facts::context::PreparedContextBreakdown,
    pub estimated_input_tokens: u64,
    pub request: ModelRequest,
    pub input_digest: String,
    pub route_identity: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputBudget {
    /// Compute the effective output cap from configured model limits and context window.
    Compute(Option<u64>),
    /// Preserve an already-frozen effective output cap without recomputing floors or clamps.
    Frozen(Option<u64>),
}

pub fn prepare_request(
    settings: &PromptSettings<'_>,
    prompt: PreparedPrompt,
    definitions: Vec<Arc<ToolDefinition>>,
    output_budget: OutputBudget,
    purpose: ModelPurpose,
    calibration: Option<Calibration>,
) -> Result<PreparedRequest, RunError> {
    let prompt = prompt.model();
    let format = match settings.provider.kind {
        maka_model::ProviderKind::OpenaiChatCompletions
        | maka_model::ProviderKind::OpenaiCompatible { .. }
        | maka_model::ProviderKind::BuiltinLocal => maka_model::prompt::WireFormat::ChatCompletions,
        maka_model::ProviderKind::OpenaiResponses | maka_model::ProviderKind::OpenResponses(_) => {
            maka_model::prompt::WireFormat::Responses
        }
        maka_model::ProviderKind::Anthropic => maka_model::prompt::WireFormat::Anthropic,
    };
    let wire = prompt
        .wire(format)
        .ok_or_else(|| RunError::Internal("request evidence requires prepared wire".into()))?;
    let mut context_breakdown = prompt.breakdown().clone();
    context_breakdown.accumulate(&maka_agent_facts::context::measure::breakdown(
        &[],
        &definitions,
    ));
    context_breakdown
        .validate()
        .map_err(|error| RunError::Internal(error.into()))?;
    let estimated_input_tokens = calibration
        .filter(|_| purpose == ModelPurpose::Main)
        .map_or_else(
            || context_breakdown.estimated_tokens(),
            |baseline| baseline.estimate(context_breakdown.estimated_tokens()),
        );
    let max_output_tokens = match output_budget {
        OutputBudget::Frozen(limit) => limit,
        OutputBudget::Compute(configured) => {
            let requested_output = maka_agent_facts::context::effective_output_limit(configured);
            let requested_output = if purpose == ModelPurpose::Summary {
                requested_output.max(
                    settings
                        .context_window
                        .unwrap_or(200_000)
                        .saturating_mul(4)
                        .div_ceil(100)
                        .max(1),
                )
            } else {
                requested_output
            };
            Some(crate::context_input::output_limit(
                settings.context_window,
                estimated_input_tokens,
                requested_output,
                purpose,
            ))
        }
    };
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Evidence<'a> {
        #[serde(skip_serializing_if = "maka_agent_facts::context::ModelOperation::is_inference")]
        operation: maka_agent_facts::context::ModelOperation,
        projection: &'static str,
        #[serde(skip_serializing_if = "Language::is_english")]
        language: Language,
        prompt_root: &'a str,
        wire_codec: &'a str,
        wire_root: &'a str,
        route_identity: &'a str,
        tools: &'a [Arc<ToolDefinition>],
        #[serde(skip_serializing_if = "maka_model::ToolChoiceMode::is_auto")]
        tool_choice: maka_model::ToolChoiceMode,
        provider_options: &'a serde_json::Value,
        #[serde(skip_serializing_if = "Option::is_none")]
        max_output_tokens: Option<u64>,
    }
    let route_identity = route_identity(settings.provider)?;
    let input_digest = digest(&Evidence {
        operation: settings.operation,
        projection: "maka.model-history.v1",
        language: settings.language,
        prompt_root: prompt.identity(),
        wire_codec: &wire.codec,
        wire_root: &wire.identity,
        route_identity: &route_identity,
        tools: &definitions,
        tool_choice: settings.tool_choice,
        provider_options: settings.options,
        max_output_tokens,
    })?;
    Ok(PreparedRequest {
        context_breakdown,
        estimated_input_tokens,
        request: ModelRequest {
            operation: settings.operation,
            language: settings.language,
            provider: settings.provider.clone(),
            prompt,
            tools: definitions,
            tool_choice: settings.tool_choice,
            provider_options: settings.options.clone(),
            max_output_tokens,
        },
        input_digest,
        route_identity,
    })
}

mod snapshot;
pub use crate::history::canonical_prompt::Layout as FrozenPromptLayout;
pub use crate::history::canonical_prompt::inspect as prompt_inspect;
pub use snapshot::{
    ContentSource, FrozenPrompt, SharedSnapshot, restore_prompt, restore_prompt_from,
    snapshot_prompt,
};
mod media_source;
pub use media_source::MediaSource;

/// Model input modalities paired with whether `VideoView` is actually bound in this step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MediaProjection {
    pub modalities: maka_agent_facts::configuration::InputModalities,
    pub video_view_available: bool,
}

impl MediaProjection {
    pub const fn new(
        modalities: maka_agent_facts::configuration::InputModalities,
        video_view_available: bool,
    ) -> Self {
        Self {
            modalities,
            video_view_available,
        }
    }

    pub const fn modalities_only(
        modalities: maka_agent_facts::configuration::InputModalities,
    ) -> Self {
        Self {
            modalities,
            video_view_available: false,
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Projection keeps source content, language, model capabilities and preparation resources explicit"
)]
pub async fn project_input(
    artifacts: &maka_agent_state::artifacts::ArtifactStore,
    scope: &maka_agent_state::artifacts::SessionScope,
    content: &maka_agent_facts::input::MessageInput,
    language: Language,
    media_projection: MediaProjection,
    steering: bool,
    origin: Option<&maka_agent_facts::message::MessageOrigin>,
    user_message_id: Option<&str>,
    resources: &maka_model::ModelPreparationResources,
    cancellation: &CancellationToken,
) -> Result<maka_model::prompt::Message, RunError> {
    project_input_from(
        MediaSource::Live {
            artifacts,
            scope: scope.clone().into(),
        },
        content,
        language,
        media_projection,
        steering,
        origin,
        user_message_id,
        resources,
        cancellation,
    )
    .await
}

#[expect(
    clippy::too_many_arguments,
    reason = "Projection keeps source content, language, model capabilities and preparation resources explicit"
)]
pub async fn project_input_from(
    media: MediaSource<'_>,
    content: &maka_agent_facts::input::MessageInput,
    language: Language,
    media_projection: MediaProjection,
    steering: bool,
    origin: Option<&maka_agent_facts::message::MessageOrigin>,
    user_message_id: Option<&str>,
    _resources: &maka_model::ModelPreparationResources,
    cancellation: &CancellationToken,
) -> Result<maka_model::prompt::Message, RunError> {
    let modalities = media_projection.modalities;
    use maka_agent_facts::attachment::{AttachmentKind, StorageRef};
    use maka_model::prompt::{ContentPart, Message};
    let mut message = history::user::project(
        content,
        &history::resources::Resources::native(media.session()),
        steering,
        language,
        origin,
        user_message_id,
    )?;
    let Message::User { content: parts, .. } = &mut message else {
        unreachable!()
    };
    for attachment in content.attachments.iter().flatten().filter(|attachment| {
        matches!(
            attachment.kind,
            AttachmentKind::Image
                | AttachmentKind::Audio
                | AttachmentKind::Video
                | AttachmentKind::Pdf
        ) || attachment.mime_type.starts_with("audio/")
            || attachment.mime_type.starts_with("video/")
            || attachment.mime_type == "application/pdf"
    }) {
        if !modalities.allows_mime(&attachment.mime_type) {
            if attachment.kind != AttachmentKind::Image {
                let resource_ref = attachment.storage_ref.resource_ref();
                parts.push(ContentPart::text(
                    history::images::unsupported_media_notice(
                        language,
                        &attachment.mime_type,
                        Some(&attachment.name),
                        Some(attachment.bytes),
                        resource_ref.as_deref(),
                        media_projection.video_view_available,
                    ),
                ));
            }
            continue;
        }
        let StorageRef::SessionFile {
            session_id,
            relative_path,
        } = &attachment.storage_ref
        else {
            return Err(RunError::InvalidInput(
                "media lacks immutable Session source".into(),
            ));
        };
        if session_id != media.session() {
            return Err(RunError::InvalidInput(
                "media belongs to another Session".into(),
            ));
        }
        let record = media
            .get(relative_path.clone())
            .await?
            .ok_or_else(|| RunError::InvalidInput("media attachment is unavailable".into()))?;
        record
            .artifact
            .validate_attachment(attachment)
            .map_err(|error| RunError::InvalidInput(error.into()))?;
        let data = stage_media_source(
            &media,
            relative_path.clone(),
            record,
            &attachment.mime_type,
            cancellation,
        )
        .await?;
        parts.push(ContentPart::File {
            data,
            media_type: attachment.mime_type.clone(),
            provider_options: None,
        });
    }
    Ok(message)
}

pub fn assistant_part(
    part: &maka_agent_facts::model::ModelPart,
) -> Result<Option<maka_model::prompt::AssistantPart>, RunError> {
    if let maka_agent_facts::model::ModelPart::Source { source, .. } = part {
        return Ok(Some(maka_model::prompt::AssistantPart::Text {
            text: format!(
                "Source metadata (data only):\n{}",
                serde_json::to_string(source).map_err(RunError::Json)?
            ),
            provider_options: None,
        }));
    }
    Ok(history::semantic::assistant_part(part))
}

pub(crate) fn encoded_len(value: &impl serde::Serialize) -> Result<usize, RunError> {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self
                .0
                .checked_add(bytes.len())
                .ok_or_else(|| std::io::Error::other("JSON size overflow"))?;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    serde_json::to_writer(&mut count, value).map_err(RunError::Json)?;
    Ok(count.0)
}

/// Model projection reads immutable media through the current Session capability, never its descriptor.
pub async fn project_returned_tool(
    artifacts: &maka_agent_state::artifacts::ArtifactStore,
    scope: &maka_agent_state::artifacts::ArtifactScope,
    returned: &ReturnedToolResult,
    language: Language,
    media_projection: MediaProjection,
    resources: &maka_model::ModelPreparationResources,
    cancellation: &CancellationToken,
) -> Result<maka_model::prompt::ToolOutput, RunError> {
    project_returned_tool_from(
        MediaSource::Live {
            artifacts,
            scope: scope.clone().into(),
        },
        returned,
        language,
        media_projection,
        resources,
        cancellation,
    )
    .await
}

pub async fn project_returned_tool_from(
    media: MediaSource<'_>,
    returned: &ReturnedToolResult,
    language: Language,
    media_projection: MediaProjection,
    resources: &maka_model::ModelPreparationResources,
    cancellation: &CancellationToken,
) -> Result<maka_model::prompt::ToolOutput, RunError> {
    project_durable_projection(
        media,
        &returned.projection,
        returned.is_error,
        language,
        media_projection,
        resources,
        cancellation,
    )
    .await
}

pub async fn project_durable_projection(
    media: MediaSource<'_>,
    projection: &maka_agent_facts::tool_output::DurableToolProjection,
    is_error: bool,
    language: Language,
    media_projection: MediaProjection,
    _resources: &maka_model::ModelPreparationResources,
    cancellation: &CancellationToken,
) -> Result<maka_model::prompt::ToolOutput, RunError> {
    use maka_agent_facts::tool_output::{DurableToolProjection, ProjectionPart};
    use maka_model::prompt::{ContentPart, ToolOutput};
    let modalities = media_projection.modalities;
    projection
        .validate(media.session())
        .map_err(|error| RunError::InvalidInput(error.into()))?;
    let output = match projection {
        DurableToolProjection::Text { text } => ToolOutput::Text(text.clone()),
        DurableToolProjection::Json { value } => ToolOutput::Json(value.clone()),
        DurableToolProjection::Failure => ToolOutput::ErrorText(
            maka_agent_facts::tool_output::DURABLE_TOOL_PROJECTION_FAILURE_MESSAGE.into(),
        ),
        DurableToolProjection::Content { parts } => {
            let mut content = Vec::with_capacity(parts.len());
            if is_error {
                content.push(ContentPart::text("Tool reported an error:"));
            }
            for part in parts {
                match part {
                    ProjectionPart::Text { text } => content.push(ContentPart::text(text.clone())),
                    ProjectionPart::Artifact { image } => {
                        content.push(image_reference(&image.reference)?);
                        if !modalities.image {
                            content.push(ContentPart::text(history::images::no_vision(language)));
                            continue;
                        }
                        let data = projection_media_from(
                            &media,
                            &image.reference,
                            &image.mime_type,
                            cancellation,
                        )
                        .await?;
                        content.push(ContentPart::File {
                            data,
                            media_type: image.mime_type.clone(),
                            provider_options: image
                                .detail
                                .map(|detail| serde_json::json!({"openai":{"imageDetail":detail}})),
                        });
                    }
                    ProjectionPart::Audio { audio } => {
                        if !modalities.audio {
                            let uri = audio.reference.resource_ref();
                            content.push(ContentPart::text(
                                history::images::unsupported_media_notice(
                                    language,
                                    &audio.mime_type,
                                    None,
                                    None,
                                    uri.as_deref(),
                                    media_projection.video_view_available,
                                ),
                            ));
                            continue;
                        }
                        let data = projection_media_from(
                            &media,
                            &audio.reference,
                            &audio.mime_type,
                            cancellation,
                        )
                        .await?;
                        content.push(ContentPart::File {
                            data,
                            media_type: audio.mime_type.clone(),
                            provider_options: None,
                        });
                    }
                    ProjectionPart::Video { video } => {
                        if !modalities.video {
                            let uri = video.reference.resource_ref();
                            content.push(ContentPart::text(
                                history::images::unsupported_media_notice(
                                    language,
                                    &video.mime_type,
                                    None,
                                    None,
                                    uri.as_deref(),
                                    media_projection.video_view_available,
                                ),
                            ));
                            continue;
                        }
                        let data = projection_media_from(
                            &media,
                            &video.reference,
                            &video.mime_type,
                            cancellation,
                        )
                        .await?;
                        content.push(ContentPart::File {
                            data,
                            media_type: video.mime_type.clone(),
                            provider_options: None,
                        });
                    }
                }
            }
            ToolOutput::Content(content)
        }
    };
    Ok(if is_error {
        match output {
            ToolOutput::Text(text) => ToolOutput::ErrorText(text),
            ToolOutput::Json(value) => ToolOutput::ErrorJson(value),
            output => output,
        }
    } else {
        output
    })
}

fn image_reference(
    reference: &maka_agent_facts::attachment::StorageRef,
) -> Result<maka_model::prompt::ContentPart, RunError> {
    let uri = reference
        .resource_ref()
        .ok_or_else(|| RunError::InvalidInput("tool image lacks a Session reference".into()))?;
    Ok(maka_model::prompt::ContentPart::text(format!(
        "To show this image in your reply, use ![description]({uri}). Use the same URL for a link to the original."
    )))
}

async fn projection_media_from(
    media: &MediaSource<'_>,
    reference: &maka_agent_facts::attachment::StorageRef,
    mime: &str,
    cancellation: &CancellationToken,
) -> Result<maka_model::prompt::FileData, RunError> {
    let maka_agent_facts::attachment::StorageRef::SessionFile {
        session_id,
        relative_path,
    } = reference
    else {
        return Err(RunError::InvalidInput(
            "tool media lacks immutable Session source".into(),
        ));
    };
    if session_id != media.session() {
        return Err(RunError::InvalidInput(
            "tool media belongs to another Session".into(),
        ));
    }
    let record = media
        .get(relative_path.clone())
        .await?
        .ok_or_else(|| RunError::InvalidInput("tool media unavailable at original cut".into()))?;
    stage_media_source(media, relative_path.clone(), record, mime, cancellation).await
}

async fn stage_media_source(
    media: &MediaSource<'_>,
    id: String,
    expected: maka_agent_facts::artifact::PublishedArtifact,
    mime: &str,
    cancellation: &CancellationToken,
) -> Result<maka_model::prompt::FileData, RunError> {
    if cancellation.is_cancelled() {
        return Err(RunError::Cancelled);
    }
    if expected.payload.bytes == 0 {
        return Err(RunError::InvalidInput("media payload is empty".into()));
    }
    let normalized = maka_agent_facts::attachment::normalize_media_mime(mime);
    if expected
        .artifact
        .mime_type
        .as_deref()
        .map(maka_agent_facts::attachment::normalize_media_mime)
        .as_deref()
        != Some(normalized.as_str())
        || expected.artifact.size_bytes != expected.payload.bytes
    {
        return Err(RunError::InvalidInput("media changed after capture".into()));
    }
    let head_len = u32::try_from(expected.payload.bytes.min(64 * 1024)).unwrap_or(64 * 1024);
    let head = media
        .chunk(id.clone(), 0, head_len)
        .await?
        .ok_or_else(|| RunError::InvalidInput("media unavailable at original cut".into()))?;
    if head.record != expected {
        return Err(RunError::InvalidInput("media changed after capture".into()));
    }
    let mime_ok = if normalized.starts_with("audio/") {
        maka_agent_facts::tool_output::audio::valid_mime(&normalized)
            && maka_agent_facts::tool_output::bytes_compatible_with_av_mime(&head.bytes)
    } else if normalized.starts_with("video/") {
        maka_agent_facts::tool_output::audio::valid_video_mime(&normalized)
            && maka_agent_facts::tool_output::bytes_compatible_with_av_mime(&head.bytes)
    } else {
        maka_agent_facts::attachment::sniff_binary_mime(&head.bytes) == Some(normalized.as_str())
    };
    if !mime_ok {
        let reason = "media MIME does not match bytes".into();
        return Err(if normalized.starts_with("image/") {
            RunError::InvalidImage(reason)
        } else {
            RunError::InvalidInput(reason)
        });
    }
    let source = media
        .byte_source(id, expected, cancellation.clone())
        .await?;
    Ok(maka_model::prompt::FileData::Source(source))
}

pub fn route_identity(provider: &maka_model::ProviderConfig) -> Result<String, RunError> {
    // Credential refresh and lossless HTTP content coding must not change replay
    // identity; the caller reauthorizes and encodes transport separately.
    let mut payload = serde_json::json!({
        "adapter": provider.adapter,
        "kind": provider.kind,
        "model": provider.model,
        "baseUrl": provider.base_url,
        "headers": provider.headers,
        "imageInput": provider.image_input,
        "bodyOverlay": provider.body_overlay,
    });
    if provider.media_transport
        != maka_agent_facts::configuration::MediaTransportCapabilities::default()
    {
        payload["mediaTransport"] = serde_json::json!(provider.media_transport);
    }
    digest(&payload)
}

mod cell_notification;
pub use cell_notification::{
    NotificationSource, project_cell_final, project_cell_notification,
    project_cell_notification_from,
};

mod cell_knowledge;
pub use cell_knowledge::project_cell_knowledge;

#[test]
fn calibration_follows_the_current_model_route_and_checkpoint() {
    use maka_agent_facts::execution::ModelBinding;
    use maka_agent_state::session_history::ModelCalibrationSample;

    let binding = ModelBinding {
        host_root_id: None,
        connection_id: "primary".into(),
        connection_slug: "primary".into(),
        model: "chosen".into(),
    };
    let sample = ModelCalibrationSample {
        binding: binding.clone(),
        model_id: "served".into(),
        input_tokens: 84_400,
        original_estimate: 104_000,
        route_identity: "route".into(),
        previous_checkpoint_id: Some("base".into()),
    };
    let apply = |binding: &ModelBinding, model: &str, route: &str, checkpoint: &str| {
        Calibration::for_route(sample.clone(), binding, model, route, Some(checkpoint))
    };
    assert_eq!(
        apply(&binding, "served", "route", "base")
            .unwrap()
            .estimate(105_000),
        85_400
    );
    assert!(apply(&binding, "other", "route", "base").is_none());
    assert!(apply(&binding, "served", "other", "base").is_none());
    assert!(apply(&binding, "served", "route", "next").is_none());
    for other in [
        ModelBinding {
            host_root_id: Some("remote".into()),
            ..binding.clone()
        },
        ModelBinding {
            connection_id: "secondary".into(),
            ..binding.clone()
        },
        ModelBinding {
            model: "other".into(),
            ..binding
        },
    ] {
        assert!(apply(&other, "served", "route", "base").is_none());
    }
}
