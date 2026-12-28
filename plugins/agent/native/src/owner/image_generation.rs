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

use super::{Owner, RunAccess};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use maka_agent_authority::permissions::Access as _;
use maka_agent_facts::configuration::CredentialVersionBasis;
use maka_agent_facts::{
    capability::ContentBlock,
    configuration::policy::ImageGenerationPolicy,
    tool_call::{ToolOrigin, ToolRejection},
    tool_output::{ToolContent, ToolOutput, ToolSuccess},
    tools::{
        PreparationFuture, PreparedEffect, ToolCallContext, ToolDefinition, ToolError, ToolHandler,
        ToolNesting, ToolPreparer, ToolRegistration, ToolSemantics,
    },
};
use maka_agent_ports::provider::{Connection, Context as ProviderContext, Definition, Identity};
use maka_agent_state::artifacts::SessionScope;
use maka_fs_tools::{MutationExecutor, ReadExecutor, WriteCoordinator};
use maka_model::ProviderAuth;
use maka_model::image_generation::{
    AspectRatio, ImageBackground, ImageGenerationError, ImageGenerationRequest, ImageInputBytes,
    ImageQuality,
};
use maka_providers::image_generation::ImageCandidate;
use maka_sandbox::Sandbox;
use maka_tools::request::{BindingFuture, BindingRequest, BoundTool, RequestBinding};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Weak};
use tokio_util::sync::CancellationToken;

pub(in crate::owner) const NAME: &str = "GenerateImage";

const DESCRIPTION: &str = "Generate or edit an image using the configured image generation model. Pass reference_images (workspace relative paths, attachment:<id>, or maka://session/... references) to edit or guide generation from existing images. Optionally pass output_path (relative to the workspace) to save the generated image file into the workspace. Returns artifactId, attachment (attachment:<id>), uri, ref, and images[]. To show a generated image to the user in your reply, embed ![description](attachment:<id>). To inspect or edit it later, pass attachment:<id> (or uri) to Read or reference_images. In Code Mode, pass the returned object (or an entry of images[]) to image(...) to inspect or emit it.";

const MAX_REFERENCE_IMAGE_BYTES: usize = 32 * 1024 * 1024;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GenerateImageInput {
    /// Detailed description of the image to generate or the edit to apply.
    prompt: String,
    /// Optional reference images for editing or style guidance (workspace relative path, attachment:<id>, or session artifact URI).
    #[serde(default)]
    reference_images: Option<Vec<String>>,
    /// Optional transparency mask image path for inpainting (requires reference_images; supported by OpenAI/ChatGPT/Magpie models).
    #[serde(default)]
    mask: Option<String>,
    /// Desired aspect ratio.
    #[serde(default)]
    aspect_ratio: Option<AspectRatio>,
    /// Desired rendering quality.
    #[serde(default)]
    quality: Option<ImageQuality>,
    /// Desired background transparency mode.
    #[serde(default)]
    background: Option<ImageBackground>,
    /// Optional relative path inside the workspace where the generated image will also be saved.
    #[serde(default)]
    output_path: Option<String>,
}

#[allow(dead_code)]
#[derive(Serialize, JsonSchema)]
#[schemars(inline)]
enum ImageKindSchema {
    #[serde(rename = "image")]
    Image,
}

#[allow(dead_code)]
#[derive(Serialize, JsonSchema)]
#[schemars(inline)]
enum SessionFileKindSchema {
    #[serde(rename = "session_file")]
    SessionFile,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(inline)]
struct SessionFileRefSchema {
    kind: SessionFileKindSchema,
    session_id: String,
    relative_path: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(inline)]
struct GeneratedImageItemSchema {
    kind: ImageKindSchema,
    artifact_id: String,
    attachment: String,
    uri: String,
    mime_type: String,
    width: u32,
    height: u32,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<String>")]
    revised_prompt: Option<String>,
    #[serde(rename = "ref")]
    reference: SessionFileRefSchema,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GenerateImageOutputSchema {
    kind: ImageKindSchema,
    model: String,
    display_name: String,
    connection: String,
    mime_type: String,
    width: u32,
    height: u32,
    count: usize,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<String>")]
    saved_path: Option<String>,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<String>")]
    revised_prompt: Option<String>,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<String>")]
    text: Option<String>,
    artifact_id: String,
    attachment: String,
    uri: String,
    #[serde(rename = "ref")]
    reference: SessionFileRefSchema,
    images: Vec<GeneratedImageItemSchema>,
}

pub(in crate::owner) fn declaration() -> ToolRegistration {
    ToolRegistration {
        definition: ToolDefinition {
            provider: None,
            name: NAME.into(),
            description: DESCRIPTION.into(),
            input_schema: serde_json::to_value(schemars::schema_for!(GenerateImageInput))
                .expect("GenerateImage schema"),
            output_schema: Some(
                serde_json::to_value(schemars::schema_for!(GenerateImageOutputSchema))
                    .expect("GenerateImage output schema"),
            ),
            freeform: None,
        },
        nesting: ToolNesting::Nestable,
        semantics: ToolSemantics::Parallel,
        handler: ToolHandler::Declaration(NAME.into()),
    }
}

pub(in crate::owner) fn bind_for_run(
    owner: Arc<Owner>,
    access: Arc<RunAccess>,
    tools: maka_tools::ToolCatalog,
) -> Result<maka_tools::ToolCatalog, String> {
    if !tools.contains(NAME) {
        return Ok(tools);
    }
    tools
        .with_request_binding(
            [NAME.to_owned()].into(),
            Arc::new(ImageGenBinding { owner, access }),
        )
        .map_err(|_| "agent_image_generation_binding_invalid".to_owned())
}

pub(super) struct CandidateCache {
    catalog_revision: u64,
    public_snapshot: Weak<maka_providers::catalog::Snapshot>,
    candidates: Arc<Vec<ImageCandidate>>,
}

struct ImageGenBinding {
    owner: Arc<Owner>,
    access: Arc<RunAccess>,
}

impl RequestBinding for ImageGenBinding {
    fn bind(&self, request: BindingRequest) -> BindingFuture {
        let owner = self.owner.clone();
        let access = self.access.clone();
        Box::pin(async move {
            let mut result = BTreeMap::new();
            if !request.tools.contains(NAME) {
                return Ok(result);
            }
            if request.cancellation.is_cancelled() {
                return Err(ToolError::Failed(
                    "Image generation binding cancelled".into(),
                ));
            }
            let policy = owner
                .configuration
                .runtime_policy()
                .await
                .map_err(|_| ToolError::Failed("settings_store_unavailable".into()))?;
            let mut remote_host_root_id: Option<String> = None;
            let resolved = match &policy.policy.image_generation {
                ImageGenerationPolicy::Disabled => None,
                ImageGenerationPolicy::Target {
                    host_root_id: Some(root_id),
                    connection_id,
                    model_id,
                } => {
                    remote_host_root_id = Some(root_id.clone());
                    Some(ImageCandidate {
                        connection_id: connection_id.clone(),
                        connection_name: owner
                            .remote_inference
                            .peer_name(root_id)
                            .unwrap_or_else(|| root_id.clone()),
                        provider_package_id: "remote".into(),
                        provider_name: "remote".into(),
                        model_id: model_id.clone(),
                        display_name: model_id.clone(),
                        wire: maka_providers::image_generation::ImageWire::OpenAiImages,
                        supports_edits: true,
                        supports_mask: true,
                        supports_quality: true,
                        supports_background: true,
                    })
                }
                ImageGenerationPolicy::Target {
                    host_root_id: None,
                    connection_id,
                    ..
                } => {
                    let catalog = owner
                        .configuration
                        .model_catalog(Some(connection_id))
                        .await
                        .map_err(|_| ToolError::Failed("settings_store_unavailable".into()))?;
                    let snapshot = owner
                        .catalog
                        .snapshot
                        .read()
                        .await
                        .clone()
                        .map_err(ToolError::Failed)?;
                    maka_providers::image_generation::resolve(
                        &policy.policy.image_generation,
                        &catalog.connections,
                        None,
                        Some(&snapshot),
                    )
                }
                ImageGenerationPolicy::Auto => {
                    let catalog_revision = owner
                        .configuration
                        .catalog_revision()
                        .await
                        .map_err(|_| ToolError::Failed("settings_store_unavailable".into()))?;
                    let snapshot = owner
                        .catalog
                        .snapshot
                        .read()
                        .await
                        .clone()
                        .map_err(ToolError::Failed)?;
                    let cached = {
                        let guard = owner
                            .image_generation_cache
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        guard.as_ref().and_then(|entry| {
                            if entry.catalog_revision == catalog_revision
                                && entry
                                    .public_snapshot
                                    .upgrade()
                                    .is_some_and(|existing| Arc::ptr_eq(&existing, &snapshot))
                            {
                                Some(Arc::clone(&entry.candidates))
                            } else {
                                None
                            }
                        })
                    };
                    let candidates = match cached {
                        Some(candidates) => candidates,
                        None => {
                            let catalog =
                                owner.configuration.model_catalog(None).await.map_err(|_| {
                                    ToolError::Failed("settings_store_unavailable".into())
                                })?;
                            let computed = Arc::new(maka_providers::image_generation::candidates(
                                &catalog.connections,
                                Some(&snapshot),
                            ));
                            let mut guard = owner
                                .image_generation_cache
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            *guard = Some(CandidateCache {
                                catalog_revision: catalog.revision,
                                public_snapshot: Arc::downgrade(&snapshot),
                                candidates: Arc::clone(&computed),
                            });
                            computed
                        }
                    };
                    let active_connection_id = request
                        .model
                        .as_ref()
                        .and_then(|m| m.connection_id.as_deref());
                    maka_providers::image_generation::resolve_from_candidates(
                        &policy.policy.image_generation,
                        &candidates,
                        active_connection_id,
                    )
                }
            };
            let bound = match resolved {
                Some(candidate) => BoundTool::Prepared(Arc::new(BoundGenerator {
                    owner,
                    access,
                    candidate,
                    remote_host_root_id,
                })),
                None => BoundTool::Unavailable,
            };
            result.insert(NAME.into(), bound);
            Ok(result)
        })
    }
}

struct BoundGenerator {
    owner: Arc<Owner>,
    access: Arc<RunAccess>,
    candidate: ImageCandidate,
    remote_host_root_id: Option<String>,
}

impl ToolPreparer for BoundGenerator {
    fn names(&self) -> Vec<String> {
        vec![NAME.into()]
    }

    fn prepare(
        &self,
        name: String,
        input: Value,
        context: ToolCallContext,
        cancellation: CancellationToken,
    ) -> PreparationFuture {
        let owner = self.owner.clone();
        let access = self.access.clone();
        let candidate = self.candidate.clone();
        let remote_host_root_id = self.remote_host_root_id.clone();
        Box::pin(async move {
            if cancellation.is_cancelled() {
                return Err(ToolRejection::Cancelled);
            }
            if name != NAME {
                return Err(ToolRejection::Unavailable);
            }
            let invalid = |message: String| ToolRejection::InvalidInput { message };
            let parsed: GenerateImageInput =
                serde_json::from_value(input).map_err(|e| invalid(e.to_string()))?;
            if parsed.prompt.trim().is_empty() {
                return Err(invalid("prompt must not be empty".into()));
            }
            let refs = parsed.reference_images.unwrap_or_default();
            if parsed.mask.is_some() && refs.is_empty() {
                return Err(invalid("mask requires at least one reference image".into()));
            }
            if !refs.is_empty() && !candidate.supports_edits {
                return Err(invalid(format!(
                    "model {} does not support image editing",
                    candidate.model_id
                )));
            }
            if parsed.mask.is_some() && !candidate.supports_mask {
                return Err(invalid(format!(
                    "model {} does not support mask editing",
                    candidate.model_id
                )));
            }
            let output_path: Option<PathBuf> = parsed
                .output_path
                .as_deref()
                .map(validate_relative_workspace_path)
                .transpose()
                .map_err(invalid)?;
            if let Some(ref rel_path) = output_path {
                precheck_workspace_write(&access, &context.call.origin, rel_path)
                    .await
                    .map_err(invalid)?;
            }
            let job = ExecuteGenerateImage {
                owner,
                access,
                candidate,
                remote_host_root_id,
                session_id: context.execution.session_id,
                origin: context.call.origin,
                prompt: parsed.prompt,
                reference_images: refs,
                mask: parsed.mask,
                aspect_ratio: parsed.aspect_ratio,
                quality: parsed.quality,
                background: parsed.background,
                output_path,
            };
            Ok(
                PreparedEffect::new(move |cancellation| job.run(cancellation))
                    .presented(format!("maka.agent.Builtin@1/{NAME}")),
            )
        })
    }
}

struct ExecuteGenerateImage {
    owner: Arc<Owner>,
    access: Arc<RunAccess>,
    candidate: ImageCandidate,
    remote_host_root_id: Option<String>,
    session_id: String,
    origin: ToolOrigin,
    prompt: String,
    reference_images: Vec<String>,
    mask: Option<String>,
    aspect_ratio: Option<AspectRatio>,
    quality: Option<ImageQuality>,
    background: Option<ImageBackground>,
    output_path: Option<PathBuf>,
}

impl ExecuteGenerateImage {
    fn run(
        self,
        cancellation: CancellationToken,
    ) -> futures_util::future::BoxFuture<'static, Result<ToolSuccess, ToolError>> {
        Box::pin(async move {
            let mut ref_bytes = Vec::with_capacity(self.reference_images.len());
            for source in &self.reference_images {
                ref_bytes.push(
                    load_input_image(
                        &self.owner,
                        &self.access,
                        &self.session_id,
                        &self.origin,
                        source,
                        &cancellation,
                    )
                    .await?,
                );
            }
            let mask_bytes = match self.mask.as_deref() {
                Some(source) => Some(
                    load_input_image(
                        &self.owner,
                        &self.access,
                        &self.session_id,
                        &self.origin,
                        source,
                        &cancellation,
                    )
                    .await?,
                ),
                None => None,
            };

            let response = if let Some(host_root_id) = self.remote_host_root_id.as_deref() {
                let router = self.owner.remote_inference.router().ok_or_else(|| {
                    ToolError::Failed("remote host routing is unavailable".into())
                })?;
                let (_meta, response) = crate::remote_inference::model::generate_remote_image(
                    &router,
                    host_root_id,
                    &self.candidate.connection_id,
                    &self.candidate.model_id,
                    &self.prompt,
                    ref_bytes,
                    mask_bytes,
                    self.aspect_ratio,
                    self.quality,
                    self.background,
                    &cancellation,
                )
                .await
                .map_err(ToolError::Failed)?;
                response
            } else {
                invoke_with_refresh(
                    &self.owner,
                    &self.candidate,
                    &self.session_id,
                    &self.prompt,
                    ref_bytes,
                    mask_bytes,
                    self.aspect_ratio,
                    self.quality,
                    self.background,
                    &cancellation,
                )
                .await?
            };

            let mut saved_path_str = None;
            if let Some(rel_path) = self.output_path.as_ref()
                && let Some(first) = response.images.first()
            {
                write_workspace_image(
                    &self.access,
                    &self.origin,
                    rel_path,
                    first.bytes.clone(),
                    &cancellation,
                )
                .await?;
                saved_path_str = Some(rel_path.to_string_lossy().into_owned());
            }

            let primary = &response.images[0];
            let mut summary = format!(
                "Generated image ({}x{}, {}) using {} ({})",
                primary.width,
                primary.height,
                primary.mime_type,
                self.candidate.display_name,
                self.candidate.connection_name
            );
            if let Some(ref saved) = saved_path_str {
                summary.push_str(&format!("\nSaved to workspace: {saved}"));
            }
            if let Some(ref revised) = primary.revised_prompt {
                summary.push_str(&format!("\nRevised prompt: {revised}"));
            }
            if let Some(ref text) = response.text {
                summary.push_str(&format!("\nModel note: {text}"));
            }

            let images_meta: Vec<Value> = response
                .images
                .iter()
                .map(|img| {
                    json!({
                        "mimeType": img.mime_type,
                        "width": img.width,
                        "height": img.height,
                        "revisedPrompt": img.revised_prompt,
                    })
                })
                .collect();
            let meta = json!({
                "model": self.candidate.model_id,
                "displayName": self.candidate.display_name,
                "connection": self.candidate.connection_name,
                "mimeType": primary.mime_type,
                "width": primary.width,
                "height": primary.height,
                "count": response.images.len(),
                "savedPath": saved_path_str,
                "revisedPrompt": primary.revised_prompt,
                "text": response.text,
                "images": images_meta,
            });
            let mut parts = Vec::with_capacity(1 + response.images.len());
            parts.push(ToolContent::Text(summary));
            for img in response.images {
                parts.push(ToolContent::Media {
                    content: ContentBlock::Image {
                        data: STANDARD.encode(&img.bytes),
                        mime_type: img.mime_type,
                    },
                    detail: None,
                });
            }
            Ok(ToolSuccess::content(ToolOutput::Json(meta), parts).with_attached_image_refs())
        })
    }
}

struct OAuthRetry {
    binding: crate::model::oauth::Credential,
    rejected_basis: CredentialVersionBasis,
    provider: Identity,
    definition: Arc<Definition>,
    connection: Connection,
    network: maka_network::Policy,
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn execute_local(
    owner: &Arc<Owner>,
    connection_id: &str,
    model_id: &str,
    session_id: &str,
    prompt: &str,
    reference_images: Vec<ImageInputBytes>,
    mask: Option<ImageInputBytes>,
    aspect_ratio: Option<AspectRatio>,
    quality: Option<ImageQuality>,
    background: Option<ImageBackground>,
    cancellation: &CancellationToken,
) -> Result<
    (
        ImageCandidate,
        maka_model::image_generation::ImageGenerationResponse,
    ),
    String,
> {
    let catalog = owner
        .configuration
        .model_catalog(Some(connection_id))
        .await
        .map_err(|_| "settings_store_unavailable".to_owned())?;
    let snapshot = owner
        .catalog
        .snapshot
        .read()
        .await
        .clone()
        .map_err(|e| e.to_string())?;
    let policy = ImageGenerationPolicy::Target {
        host_root_id: None,
        connection_id: connection_id.to_owned(),
        model_id: model_id.to_owned(),
    };
    let candidate = maka_providers::image_generation::resolve(
        &policy,
        &catalog.connections,
        None,
        Some(&snapshot),
    )
    .ok_or_else(|| format!("image generation model '{model_id}' is unavailable on this Host"))?;
    let response = invoke_with_refresh(
        owner,
        &candidate,
        session_id,
        prompt,
        reference_images,
        mask,
        aspect_ratio,
        quality,
        background,
        cancellation,
    )
    .await
    .map_err(|e| format!("{e:?}"))?;
    Ok((candidate, response))
}

#[allow(clippy::too_many_arguments)]
async fn invoke_with_refresh(
    owner: &Arc<Owner>,
    candidate: &ImageCandidate,
    session_id: &str,
    prompt: &str,
    reference_images: Vec<ImageInputBytes>,
    mask: Option<ImageInputBytes>,
    aspect_ratio: Option<AspectRatio>,
    quality: Option<ImageQuality>,
    background: Option<ImageBackground>,
    cancellation: &CancellationToken,
) -> Result<maka_model::image_generation::ImageGenerationResponse, ToolError> {
    let mut prepared = build_request(
        owner,
        candidate,
        session_id,
        prompt,
        reference_images,
        mask,
        aspect_ratio,
        quality,
        background,
        cancellation,
    )
    .await?;

    match maka_model::image_generation::generate(&prepared.request, cancellation).await {
        Ok(response) => Ok(response),
        Err(ImageGenerationError::Unauthorized { .. })
            if let Some(retry) = prepared.oauth_retry.take() =>
        {
            let transport = owner
                .credentials
                .executor
                .transport(&retry.network)
                .map_err(|e| ToolError::Failed(e.to_string()))?;
            let refreshed = retry
                .binding
                .force_refresh_native(
                    retry.rejected_basis,
                    retry.provider,
                    retry.definition.clone(),
                    ProviderContext {
                        transport,
                        cancellation: cancellation.clone(),
                        interaction: None,
                    },
                )
                .await
                .map_err(|_| {
                    ToolError::Failed("Image generation authentication refresh failed".into())
                })?;
            let credentials = retry
                .definition
                .authorize(
                    retry.connection,
                    Some(refreshed.credential().clone()),
                    session_id.to_owned(),
                )
                .await
                .map_err(|e| {
                    ToolError::Failed(format!("Image generation authorization failed: {e}"))
                })?;
            prepared.request.auth = Some(into_provider_auth(credentials));
            maka_model::image_generation::generate(&prepared.request, cancellation)
                .await
                .map_err(map_gen_error)
        }
        Err(error) => Err(map_gen_error(error)),
    }
}

struct PreparedImageRequest {
    request: ImageGenerationRequest,
    oauth_retry: Option<OAuthRetry>,
}

fn into_provider_auth(credentials: maka_agent_ports::model::Credentials) -> ProviderAuth {
    match credentials {
        maka_agent_ports::model::Credentials::ApiKey(key) => ProviderAuth::ApiKey(key),
        maka_agent_ports::model::Credentials::RequestHeaders(headers) => {
            ProviderAuth::RequestHeaders(headers)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn build_request(
    owner: &Arc<Owner>,
    candidate: &ImageCandidate,
    session_id: &str,
    prompt: &str,
    reference_images: Vec<ImageInputBytes>,
    mask: Option<ImageInputBytes>,
    aspect_ratio: Option<AspectRatio>,
    quality: Option<ImageQuality>,
    background: Option<ImageBackground>,
    cancellation: &CancellationToken,
) -> Result<PreparedImageRequest, ToolError> {
    let Some(material) = owner
        .configuration
        .observe_enabled_connection(candidate.connection_id.clone())
        .await
        .map_err(|_| ToolError::Failed("settings_store_unavailable".into()))?
    else {
        return Err(ToolError::Failed(
            "Image generation connection is no longer available".into(),
        ));
    };
    let row = &material.connection;
    let base_url =
        maka_providers::image_generation::base_url_for(row).map_err(ToolError::Failed)?;
    let snapshot = owner
        .catalog
        .snapshot
        .read()
        .await
        .clone()
        .map_err(ToolError::Failed)?;
    let definition =
        Arc::new(maka_providers::definition(&row.provider, snapshot).map_err(ToolError::Failed)?);
    let network = maka_network::Policy::from_host_settings(
        &material.network.proxy,
        material.network.password.as_deref(),
    )
    .await
    .map_err(|e| ToolError::Failed(format!("Invalid network configuration: {e}")))?;

    let connection = Connection {
        id: row.connection_id.clone(),
        revision: row.revision,
        configuration: row.configuration.clone(),
    };

    let (credential, oauth_retry) = match material.credential.as_ref() {
        Some(snapshot) if snapshot.credential().refresh_at.is_some() => {
            let transport = owner
                .credentials
                .executor
                .transport(&network)
                .map_err(|e| ToolError::Failed(e.to_string()))?;
            let binding = owner
                .credentials
                .refresh
                .bind(snapshot.clone())
                .map_err(|_| {
                    ToolError::Failed("Image generation authentication unavailable".into())
                })?;
            let resolved = binding
                .resolve_native(
                    row.provider.clone(),
                    definition.clone(),
                    ProviderContext {
                        transport,
                        cancellation: cancellation.clone(),
                        interaction: None,
                    },
                )
                .await
                .map_err(|_| {
                    ToolError::Failed("Image generation authentication refresh failed".into())
                })?;
            let retry = OAuthRetry {
                binding,
                rejected_basis: resolved.basis().clone(),
                provider: row.provider.clone(),
                definition: definition.clone(),
                connection: connection.clone(),
                network: network.clone(),
            };
            (Some(resolved.credential().clone()), Some(retry))
        }
        Some(snapshot) => (Some(snapshot.credential().clone()), None),
        None => (None, None),
    };

    let credentials = definition
        .authorize(connection, credential, session_id.to_owned())
        .await
        .map_err(|e| ToolError::Failed(format!("Image generation authorization failed: {e}")))?;

    Ok(PreparedImageRequest {
        request: ImageGenerationRequest {
            wire: candidate.wire,
            base_url,
            model: candidate.model_id.clone(),
            auth: Some(into_provider_auth(credentials)),
            headers: material.request_headers,
            network,
            prompt: prompt.to_owned(),
            reference_images,
            mask,
            aspect_ratio,
            quality,
            background,
        },
        oauth_retry,
    })
}

fn map_gen_error(error: ImageGenerationError) -> ToolError {
    ToolError::Failed(error.to_string())
}

async fn capture_workspace_policy(
    access: &Arc<RunAccess>,
    origin: &ToolOrigin,
) -> Result<
    (
        PathBuf,
        cap_std::fs::Dir,
        Option<Arc<maka_sandbox::filesystem::Compiled>>,
    ),
    ToolError,
> {
    let sandbox = access.sandbox_floor(origin).await?;
    let policy = match sandbox {
        Sandbox::Managed { filesystem, .. } => {
            Some(Arc::new(filesystem.compile().map_err(|e| {
                ToolError::Failed(format!("Invalid filesystem policy: {e}"))
            })?))
        }
        Sandbox::Disabled => None,
        Sandbox::External { .. } => {
            return Err(ToolError::Failed(
                "Workspace image file access requires a local workspace".into(),
            ));
        }
    };
    let live = access.live_configuration().await?;
    let workspace = live.workspace;
    let (path, dir, _identity) =
        tokio::task::spawn_blocking(move || maka_workspace_support::capture_selected(&workspace))
            .await
            .map_err(|e| ToolError::Failed(format!("Workspace capture failed: {e}")))?
            .map_err(|e| ToolError::Failed(format!("Workspace unavailable: {e}")))?;
    Ok((path, dir, policy))
}

async fn precheck_workspace_write(
    access: &Arc<RunAccess>,
    origin: &ToolOrigin,
    rel_path: &Path,
) -> Result<(), String> {
    let (captured_path, _dir, policy) = capture_workspace_policy(access, origin)
        .await
        .map_err(|e| e.to_string())?;
    if let Some(compiled) = policy {
        let target = captured_path.join(rel_path);
        if !compiled.access(&target).can_write() {
            return Err("Workspace write permission is required to save output_path".into());
        }
    }
    Ok(())
}

async fn load_input_image(
    owner: &Arc<Owner>,
    access: &Arc<RunAccess>,
    session_id: &str,
    origin: &ToolOrigin,
    source: &str,
    cancellation: &CancellationToken,
) -> Result<ImageInputBytes, ToolError> {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return Err(ToolError::Failed(
            "Reference image path cannot be empty".into(),
        ));
    }
    let bytes = if let Some((target_session, artifact_id)) =
        parse_session_artifact_ref(trimmed, session_id)?
    {
        owner
            .authorize_session_attachment_read(session_id, &target_session)
            .await
            .map_err(|e| ToolError::Failed(super::session_tools::humanize_agent_error(e)))?;
        let scope = SessionScope {
            owner: owner.run_owner(),
            session: target_session,
        };
        let resolved_id = owner
            .durable
            .artifacts()
            .resolve(scope.clone(), artifact_id)
            .await
            .map_err(|e| ToolError::Failed(format!("Failed to read session image: {e}")))?
            .ok_or_else(|| ToolError::Failed(format!("Session image not found: {trimmed}")))?
            .id;
        let loaded = owner
            .durable
            .artifacts()
            .with_reference_content(scope, resolved_id, |_artifact, reader| {
                let mut buf = Vec::new();
                reader
                    .take((MAX_REFERENCE_IMAGE_BYTES + 1) as u64)
                    .read_to_end(&mut buf)?;
                Ok::<_, std::io::Error>(buf)
            })
            .await
            .map_err(|e| ToolError::Failed(format!("Failed to read session image: {e}")))?
            .ok_or_else(|| ToolError::Failed(format!("Session image not found: {trimmed}")))?
            .map_err(|e| ToolError::Failed(format!("Failed to read session image: {e}")))?;
        if loaded.len() > MAX_REFERENCE_IMAGE_BYTES {
            return Err(ToolError::Failed(
                "Reference image exceeds size limit".into(),
            ));
        }
        loaded
    } else {
        let rel = validate_relative_workspace_path(trimmed).map_err(ToolError::Failed)?;
        let (path, dir, policy) = capture_workspace_policy(access, origin).await?;
        let executor = ReadExecutor::from_directory(path, dir, policy)?;
        executor
            .copy_workspace_binary(
                rel,
                |meta| {
                    if meta.bytes > MAX_REFERENCE_IMAGE_BYTES as u64 {
                        return Err(ToolError::Failed(
                            "Reference image exceeds size limit".into(),
                        ));
                    }
                    Ok(Vec::with_capacity(meta.bytes as usize))
                },
                cancellation.clone(),
            )
            .await?
    };
    let mime = maka_fs_tools::image::validate(&bytes).map_err(|_| {
        ToolError::Failed(format!(
            "Reference image must be a valid PNG, JPEG, GIF, or WebP: {trimmed}"
        ))
    })?;
    Ok(ImageInputBytes {
        bytes,
        mime_type: mime.to_owned(),
    })
}

fn parse_session_artifact_ref(
    source: &str,
    session_id: &str,
) -> Result<Option<(String, String)>, ToolError> {
    super::attachments::parse_session_attachment_ref(source, session_id, "image")
        .map_err(ToolError::Failed)
}

fn validate_relative_workspace_path(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("path must not be empty".into());
    }
    let path = Path::new(trimmed);
    if path.is_absolute() {
        return Err("path must be relative to the workspace".into());
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(seg) => normalized.push(seg),
            Component::CurDir => {}
            _ => return Err("path must stay inside the workspace without '..'".into()),
        }
    }
    if normalized.as_os_str().is_empty() {
        return Err("path must name a file".into());
    }
    Ok(normalized)
}

async fn write_workspace_image(
    access: &Arc<RunAccess>,
    origin: &ToolOrigin,
    rel_path: &Path,
    bytes: Vec<u8>,
    cancellation: &CancellationToken,
) -> Result<(), ToolError> {
    let (path, dir, policy) = capture_workspace_policy(access, origin).await?;
    let executor = MutationExecutor::from_directory(path, dir, WriteCoordinator::shared(), policy)?;
    executor
        .write_bytes(rel_path.to_path_buf(), bytes, true, cancellation.clone())
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_artifact_uri_parses_same_and_cross_session_refs() {
        assert_eq!(
            parse_session_artifact_ref("attachment:art-1", "sess-a").unwrap(),
            Some(("sess-a".into(), "art-1".into()))
        );
        assert_eq!(
            parse_session_artifact_ref("maka://session/sess-a/attachments/art-2", "sess-a")
                .unwrap(),
            Some(("sess-a".into(), "art-2".into()))
        );
        assert_eq!(
            parse_session_artifact_ref("maka://session/sess-b/attachments/art-2", "sess-a")
                .unwrap(),
            Some(("sess-b".into(), "art-2".into()))
        );
        assert_eq!(
            parse_session_artifact_ref("assets/photo.png", "sess-a").unwrap(),
            None
        );
    }

    #[test]
    fn relative_workspace_path_rejects_escape_and_nul() {
        assert!(validate_relative_workspace_path("").is_err());
        assert!(validate_relative_workspace_path("foo\0bar.png").is_err());
        assert!(validate_relative_workspace_path("/etc/passwd").is_err());
        assert!(validate_relative_workspace_path("../escape.png").is_err());
        assert_eq!(
            validate_relative_workspace_path("./assets/out.png").unwrap(),
            PathBuf::from("assets/out.png")
        );
    }

    #[test]
    fn declaration_exposes_typed_image_reference_output_schema() {
        let reg = declaration();
        let schema = reg
            .definition
            .output_schema
            .expect("GenerateImage declares output_schema");
        let props = schema["properties"]
            .as_object()
            .expect("output schema has properties");
        for key in ["artifactId", "attachment", "uri", "ref", "images"] {
            assert!(props.contains_key(key), "missing output property {key}");
        }
        let required: Vec<&str> = schema["required"]
            .as_array()
            .expect("output schema has required")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        for key in [
            "savedPath",
            "revisedPrompt",
            "text",
            "artifactId",
            "attachment",
            "uri",
            "ref",
            "images",
        ] {
            assert!(required.contains(&key), "missing required output key {key}");
        }
        assert_eq!(props["kind"]["enum"], json!(["image"]));
        assert_eq!(
            props["ref"]["properties"]["kind"]["enum"],
            json!(["session_file"])
        );
        assert!(reg.definition.description.contains("attachment:<id>"));
    }

    #[tokio::test]
    async fn read_attachment_decodes_projected_generated_image_without_output_path() {
        use maka_agent_facts::{
            artifact::PublishedArtifact,
            durable::{
                BackendSpec, Budget, ContentRef, ExecutionIdentity, ExternalTaskId, Fact, RunId,
                RunOrigin, RunOwner, RunSpec, SCHEMA_VERSION, Trigger, UnixMillis,
            },
            execution::CollaborationMode,
            executor,
            external_effects::{
                ExternalEffectDescriptor, ExternalEffectEvent, ExternalEffectKey,
                StoredExternalReturn,
            },
            language::Language,
            read::ReadInput,
        };
        use maka_agent_state::{Admission, Change, ContentBlob, DriverDomain, Store};
        use maka_event_log::{
            RootStore,
            root::{RootNamespaces, RootOwner},
        };
        use maka_plugin_core::operation::OperationCleanup;

        const PNG_1X1: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0xF0, 0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF, 0x89, 0x99,
            0x3D, 0x1D, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];

        let dir = tempfile::tempdir().unwrap();
        let ns = RootNamespaces {
            ownership: dir.path().join("owners"),
            control: dir.path().join("control"),
        };
        let root_owner = Arc::new(RootOwner::create(&dir.path().join("root"), &ns).unwrap());
        let catalog: Vec<_> = maka_event_log::ROOT_MIGRATIONS
            .iter()
            .chain(maka_agent_state::MIGRATIONS)
            .copied()
            .collect();
        let root = Arc::new(RootStore::open(root_owner, &catalog).await.unwrap());
        let writer = root.data_writer().unwrap();
        let store = Store::new(writer.clone(), DriverDomain::new(writer.clone()).unwrap()).unwrap();

        let owner = RunOwner {
            deployment: uuid::Uuid::new_v4(),
            namespace: serde_json::from_value(json!([uuid::Uuid::new_v4()])).unwrap(),
        };
        let session_id = "sess-gen-read";
        let run_id: RunId = serde_json::from_value(json!(uuid::Uuid::from_u128(2))).unwrap();
        let placeholder = ContentBlob::json(&json!({})).unwrap();
        let placeholder_ref = placeholder.reference().clone();
        let binding = executor::Binding {
            executor_id: executor::ExecutorId::try_from("fixture".to_owned()).unwrap(),
            package_id: "maka.agent".into(),
            entry_id: "agent".into(),
            activation: "act-1".into(),
        };
        let executor_binding = ContentBlob::json(&binding).unwrap();
        let executor_binding_ref = executor_binding.reference().clone();
        let task_descriptor = ContentBlob::json(&executor::TaskDescriptor {
            protocol: executor::NATIVE_TASK_PROTOCOL.into(),
            source: binding,
            payload: json!({}),
        })
        .unwrap();
        let task_descriptor_ref = task_descriptor.reference().clone();
        let run_input = ContentBlob::json(&maka_agent_facts::input::RunInput::ContextCompact {
            request_fingerprint: "fp-gen-1".into(),
        })
        .unwrap();
        let run_input_ref = run_input.reference().clone();
        let spec = RunSpec {
            schema_version: SCHEMA_VERSION,
            session_id: session_id.into(),
            owner: owner.clone(),
            turn_id: "turn-gen-1".into(),
            origin: RunOrigin::Local,
            trigger: Trigger::ContextCompact,
            workspace: dir.path().to_string_lossy().into_owned(),
            permission_basis: maka_sandbox::workspace::PermissionBasis {
                boundary_revision: 1,
                binding: maka_sandbox::workspace::BindingStamp {
                    id: uuid::Uuid::new_v4(),
                    permission_epoch: 1,
                },
            },
            permission_ceiling: maka_sandbox::Permissions {
                sandbox: maka_sandbox::Sandbox::Disabled,
                approval: maka_sandbox::Approval::Never,
            },
            host_capabilities: Default::default(),
            network_approval_ceiling: None,
            filesystem_approval_ceiling: None,
            backend: BackendSpec::Executor {
                selection: executor::Selection {
                    host_root_id: None,
                    executor: "fixture".into(),
                    settings: Default::default(),
                },
                descriptor: executor_binding_ref,
            },
            collaboration: CollaborationMode::Agent,
            language: Language::EN,
            tool_discovery: false,
            allowed_tools: None,
            mcp_revision: None,
            compaction_prompt: None,
            memory_projection: None,
            work_facts_delta: None,
            memory_admission: Default::default(),
            automatic_memory_epoch: None,
            system_prompt: placeholder_ref.clone(),
            tool_selection: placeholder_ref.clone(),
            input: run_input_ref,
            budget: Budget {
                tokens: None,
                retries: 0,
                deadline: None,
            },
            budget_basis: None,
        };
        let admitted = store
            .admit(Admission::with_identity(
                run_id,
                spec,
                UnixMillis(1),
                vec![placeholder, executor_binding, run_input],
            ))
            .await
            .unwrap();

        let execution = ExecutionIdentity {
            session_id: session_id.into(),
            turn_id: "turn-gen-1".into(),
            run_id,
        };
        let success = ToolSuccess::content(
            ToolOutput::Json(json!({
                "model": "gpt-image-2",
                "mimeType": "image/png",
                "width": 1,
                "height": 1,
                "count": 1,
                "images": [{ "mimeType": "image/png", "width": 1, "height": 1 }],
            })),
            vec![
                ToolContent::Text("Generated image".into()),
                ToolContent::Media {
                    content: ContentBlock::Image {
                        data: STANDARD.encode(PNG_1X1),
                        mime_type: "image/png".into(),
                    },
                    detail: None,
                },
            ],
        )
        .with_attached_image_refs();
        let normalized = success
            .into_durable("event-gen-1", std::time::SystemTime::UNIX_EPOCH, &execution)
            .unwrap();
        let ToolOutput::Json(output_json) = &normalized.output else {
            panic!("expected Json output");
        };
        let artifact_id = output_json["artifactId"].as_str().unwrap().to_owned();
        let published: Vec<PublishedArtifact> = normalized
            .artifacts
            .iter()
            .map(|item| {
                let evidence = item.evidence();
                PublishedArtifact {
                    artifact: item.artifact().clone(),
                    payload: ContentRef {
                        digest: evidence.digest,
                        bytes: evidence.bytes,
                    },
                }
            })
            .collect();
        let return_blob = ContentBlob::json(&StoredExternalReturn::from_output(
            &normalized.output,
            normalized.is_error,
            &normalized.projection,
            published,
            normalized.display_budget_chars,
        ))
        .unwrap();
        let task = ExternalTaskId::new();
        let effect_key = ExternalEffectKey {
            task,
            operation: uuid::Uuid::new_v4(),
        };
        let effect_descriptor = ContentBlob::json(&ExternalEffectDescriptor {
            schema_version: SCHEMA_VERSION,
            protocol: "maka.agent.native.external/v1".into(),
            execution: execution.clone(),
            key: effect_key,
            origin: ToolOrigin::External {
                task,
                operation: effect_key.operation,
                package_id: "maka.agent".into(),
                entry_id: "agent".into(),
                activation: "act-1".into(),
            },
            operation_id: format!("external:{}:{}", effect_key.task, effect_key.operation),
            name: NAME.into(),
            input: json!({ "prompt": "a red square" }),
            definition: declaration().definition,
            catalog_digest: placeholder_ref.digest.clone(),
            resources: vec![],
        })
        .unwrap();
        let effect_descriptor_ref = effect_descriptor.reference().clone();
        let claim = store.claim(run_id).await.unwrap();
        let task_commit = store
            .append(
                &claim,
                admitted.head,
                vec![
                    Change::new(
                        Fact::ExternalTaskPrepared {
                            task,
                            descriptor: task_descriptor_ref,
                            live_workspace: false,
                        },
                        UnixMillis(2),
                    ),
                    Change::new(Fact::ExternalTaskAdmitted { task }, UnixMillis(3)),
                ],
                vec![task_descriptor],
            )
            .await
            .unwrap();
        store
            .append(
                &claim,
                task_commit.head,
                vec![
                    Change::new(
                        Fact::ExternalEffect {
                            event: ExternalEffectEvent::Prepared {
                                key: effect_key,
                                descriptor: effect_descriptor_ref,
                            },
                        },
                        UnixMillis(4),
                    ),
                    Change::new(
                        Fact::ExternalEffect {
                            event: ExternalEffectEvent::Admitted {
                                key: effect_key,
                                approval: None,
                            },
                        },
                        UnixMillis(5),
                    ),
                ],
                vec![effect_descriptor],
            )
            .await
            .unwrap();
        store
            .observe_artifacts(
                run_id,
                vec![
                    Change::new(
                        Fact::ExternalEffect {
                            event: ExternalEffectEvent::CleanupObserved {
                                key: effect_key,
                                cleanup: OperationCleanup::Confirmed,
                            },
                        },
                        UnixMillis(6),
                    ),
                    Change::new(
                        Fact::ExternalEffect {
                            event: ExternalEffectEvent::Returned {
                                key: effect_key,
                                output: return_blob.reference().clone(),
                                finish_turn: false,
                            },
                        },
                        UnixMillis(7),
                    ),
                ],
                vec![return_blob],
                normalized.artifacts,
            )
            .await
            .unwrap();

        let stop = CancellationToken::new();
        let req = ReadInput {
            path: format!("attachment:{artifact_id}"),
            offset: None,
            limit: None,
        }
        .resolve()
        .unwrap();
        let read_out = maka_files_native::resource::read_attachment(
            writer.clone(),
            owner.clone(),
            session_id.into(),
            artifact_id.clone(),
            req,
            false,
            &stop,
        )
        .await
        .expect("Read should decode projected generated image in the same session");
        match read_out {
            maka_files_native::Output::Image { bytes, mime_type } => {
                assert_eq!(mime_type, "image/png");
                assert_eq!(bytes, PNG_1X1);
            }
            maka_files_native::Output::Json(_)
            | maka_files_native::Output::Audio { .. }
            | maka_files_native::Output::MediaRef { .. } => {
                panic!("expected Output::Image")
            }
        }

        let cross_req = ReadInput {
            path: format!("attachment:{artifact_id}"),
            offset: None,
            limit: None,
        }
        .resolve()
        .unwrap();
        let cross_session = maka_files_native::resource::read_attachment(
            writer.clone(),
            owner.clone(),
            "other-session".into(),
            artifact_id.clone(),
            cross_req,
            false,
            &stop,
        )
        .await;
        assert!(
            cross_session.is_err(),
            "projected image must stay scoped to its owning session"
        );

        // Cross-Run Code Mode reuse (e.g. Turn 1 store(GenerateImage()) -> Turn 2 generatedImage(load()))
        // Use a lexicographically smaller RunId than Run 1 so rebuild_session also proves causal ordering.
        use maka_agent_facts::{
            attachment::StorageRef,
            cells::{
                CellEvent, CellObservation, CellOutput, CellOwner, CellVmBinding,
                SessionPublication,
            },
            tool_output::ImageOutput,
        };
        let run2_id: RunId = serde_json::from_value(json!(uuid::Uuid::from_u128(1))).unwrap();
        let placeholder2 = ContentBlob::json(&json!({})).unwrap();
        let placeholder2_ref = placeholder2.reference().clone();
        let binding2 = executor::Binding {
            executor_id: executor::ExecutorId::try_from("fixture".to_owned()).unwrap(),
            package_id: "maka.agent".into(),
            entry_id: "agent".into(),
            activation: "act-2".into(),
        };
        let binding2_blob = ContentBlob::json(&binding2).unwrap();
        let run2_input = ContentBlob::json(&maka_agent_facts::input::RunInput::ContextCompact {
            request_fingerprint: "fp-gen-2".into(),
        })
        .unwrap();
        let run2_spec = RunSpec {
            schema_version: SCHEMA_VERSION,
            session_id: session_id.into(),
            owner: owner.clone(),
            turn_id: "turn-gen-2".into(),
            origin: RunOrigin::Local,
            trigger: Trigger::ContextCompact,
            workspace: dir.path().to_string_lossy().into_owned(),
            permission_basis: maka_sandbox::workspace::PermissionBasis {
                boundary_revision: 1,
                binding: maka_sandbox::workspace::BindingStamp {
                    id: uuid::Uuid::new_v4(),
                    permission_epoch: 1,
                },
            },
            permission_ceiling: maka_sandbox::Permissions {
                sandbox: maka_sandbox::Sandbox::Disabled,
                approval: maka_sandbox::Approval::Never,
            },
            host_capabilities: Default::default(),
            network_approval_ceiling: None,
            filesystem_approval_ceiling: None,
            backend: BackendSpec::Executor {
                selection: executor::Selection {
                    host_root_id: None,
                    executor: "fixture".into(),
                    settings: Default::default(),
                },
                descriptor: binding2_blob.reference().clone(),
            },
            collaboration: CollaborationMode::Agent,
            language: Language::EN,
            tool_discovery: false,
            allowed_tools: None,
            mcp_revision: None,
            compaction_prompt: None,
            memory_projection: None,
            work_facts_delta: None,
            memory_admission: Default::default(),
            automatic_memory_epoch: None,
            system_prompt: placeholder2_ref.clone(),
            tool_selection: placeholder2_ref.clone(),
            input: run2_input.reference().clone(),
            budget: Budget {
                tokens: None,
                retries: 0,
                deadline: None,
            },
            budget_basis: None,
        };
        let admitted2 = store
            .admit(Admission::with_identity(
                run2_id,
                run2_spec,
                UnixMillis(10),
                vec![placeholder2, binding2_blob, run2_input],
            ))
            .await
            .unwrap();
        let claim2 = store.claim(run2_id).await.unwrap();
        let task2 = ExternalTaskId::new();
        let effect2 = ExternalEffectKey {
            task: task2,
            operation: uuid::Uuid::new_v4(),
        };
        let cell_owner = CellOwner::External {
            run: run2_id,
            key: effect2,
        };
        let cell_id = cell_owner.cell_id().unwrap();
        let task2_desc = ContentBlob::json(&executor::TaskDescriptor {
            protocol: executor::NATIVE_TASK_PROTOCOL.into(),
            source: binding2,
            payload: json!({}),
        })
        .unwrap();
        let effect2_desc = ContentBlob::json(&ExternalEffectDescriptor {
            schema_version: SCHEMA_VERSION,
            protocol: "maka.agent.native.external/v1".into(),
            execution: ExecutionIdentity {
                session_id: session_id.into(),
                turn_id: "turn-gen-2".into(),
                run_id: run2_id,
            },
            key: effect2,
            origin: ToolOrigin::External {
                task: task2,
                operation: effect2.operation,
                package_id: "maka.agent".into(),
                entry_id: "agent".into(),
                activation: "act-2".into(),
            },
            operation_id: format!("external:{}:{}", effect2.task, effect2.operation),
            name: NAME.into(),
            input: json!({}),
            definition: declaration().definition,
            catalog_digest: placeholder2_ref.digest.clone(),
            resources: vec![],
        })
        .unwrap();
        let task2_commit = store
            .append(
                &claim2,
                admitted2.head,
                vec![
                    Change::new(
                        Fact::ExternalTaskPrepared {
                            task: task2,
                            descriptor: task2_desc.reference().clone(),
                            live_workspace: false,
                        },
                        UnixMillis(11),
                    ),
                    Change::new(Fact::ExternalTaskAdmitted { task: task2 }, UnixMillis(12)),
                ],
                vec![task2_desc],
            )
            .await
            .unwrap();
        let effect2_commit = store
            .append(
                &claim2,
                task2_commit.head,
                vec![
                    Change::new(
                        Fact::ExternalEffect {
                            event: ExternalEffectEvent::Prepared {
                                key: effect2,
                                descriptor: effect2_desc.reference().clone(),
                            },
                        },
                        UnixMillis(13),
                    ),
                    Change::new(
                        Fact::ExternalEffect {
                            event: ExternalEffectEvent::Admitted {
                                key: effect2,
                                approval: None,
                            },
                        },
                        UnixMillis(14),
                    ),
                ],
                vec![effect2_desc],
            )
            .await
            .unwrap();
        let source_blob =
            ContentBlob::json(&json!({ "source": "generatedImage(load('cover'))" })).unwrap();
        let vm_blob = ContentBlob::json(&json!({ "vm": "js" })).unwrap();
        let cell_obs = ContentBlob::json(&CellObservation::Completed {
            cell_id,
            content: vec![CellOutput::Image {
                image: ImageOutput {
                    mime_type: "image/png".into(),
                    reference: StorageRef::SessionFile {
                        session_id: session_id.into(),
                        relative_path: artifact_id.clone(),
                    },
                    detail: None,
                },
            }],
            result: Value::Null,
        })
        .unwrap();
        store
            .append(
                &claim2,
                effect2_commit.head,
                vec![
                    Change {
                        id: cell_id.started_fact_id(),
                        at: UnixMillis(15),
                        fact: Fact::Cell {
                            event: CellEvent::Started {
                                cell: cell_id,
                                owner: cell_owner,
                                source: source_blob.reference().clone(),
                            },
                        },
                    },
                    Change::new(
                        Fact::Cell {
                            event: CellEvent::VmBound {
                                cell: cell_id,
                                binding: CellVmBinding {
                                    runtime: "js".into(),
                                    version: 1,
                                    descriptor: vm_blob.reference().clone(),
                                },
                            },
                        },
                        UnixMillis(16),
                    ),
                ],
                vec![source_blob, vm_blob],
            )
            .await
            .unwrap();
        // Before Completed, a Running return carrying Run 1's projected image must already be
        // readable at the Run 2 cut (e.g. after yield_control()).
        let running_return = ContentBlob::json(&StoredExternalReturn::from_output(
            &ToolOutput::Json(json!({ "state": "running", "cell_id": cell_id })),
            false,
            &maka_agent_facts::tool_output::DurableToolProjection::Content {
                parts: vec![maka_agent_facts::tool_output::ProjectionPart::Artifact {
                    image: ImageOutput {
                        mime_type: "image/png".into(),
                        reference: StorageRef::SessionFile {
                            session_id: session_id.into(),
                            relative_path: artifact_id.clone(),
                        },
                        detail: None,
                    },
                }],
            },
            vec![],
            None,
        ))
        .unwrap();
        let running_commit = store
            .observe_artifacts(
                run2_id,
                vec![
                    Change::new(
                        Fact::ExternalEffect {
                            event: ExternalEffectEvent::CleanupObserved {
                                key: effect2,
                                cleanup: OperationCleanup::Confirmed,
                            },
                        },
                        UnixMillis(17),
                    ),
                    Change::new(
                        Fact::ExternalEffect {
                            event: ExternalEffectEvent::Returned {
                                key: effect2,
                                output: running_return.reference().clone(),
                                finish_turn: false,
                            },
                        },
                        UnixMillis(18),
                    ),
                ],
                vec![running_return],
                vec![],
            )
            .await
            .expect("Running return referencing Run 1's projected image must commit");

        let artifacts = maka_agent_state::artifacts::ArtifactStore::new(writer);
        let running_bytes = artifacts
            .with_content(
                maka_agent_state::artifacts::ArtifactScope {
                    owner: owner.clone(),
                    session: session_id.into(),
                    run: run2_id,
                    through: running_commit.head.revision,
                },
                artifact_id.clone(),
                |_artifact, reader| {
                    let mut buf = Vec::new();
                    reader.read_to_end(&mut buf).unwrap();
                    buf
                },
            )
            .await
            .unwrap()
            .expect("cross-Run image must be readable at the Running cut before Cell completion");
        assert_eq!(running_bytes, PNG_1X1);

        let completed2_commit = store
            .append(
                &claim2,
                running_commit.head,
                vec![Change::new(
                    Fact::Cell {
                        event: CellEvent::Completed {
                            cell: cell_id,
                            result: cell_obs.reference().clone(),
                            publication: SessionPublication {
                                values: BTreeMap::new(),
                                loaded_tools: None,
                            },
                        },
                    },
                    UnixMillis(19),
                )],
                vec![cell_obs],
            )
            .await
            .expect(
                "same-session cross-Run CellEvent::Completed must bind Run 1's projected image",
            );

        // An Interrupted cell carrying a foreign-session image in prior_output must still commit
        // its terminal interruption without granting the foreign image.
        let effect3 = ExternalEffectKey {
            task: task2,
            operation: uuid::Uuid::new_v4(),
        };
        let effect3_desc = ContentBlob::json(&ExternalEffectDescriptor {
            schema_version: SCHEMA_VERSION,
            protocol: "maka.agent.native.external/v1".into(),
            execution: ExecutionIdentity {
                session_id: session_id.into(),
                turn_id: "turn-gen-2".into(),
                run_id: run2_id,
            },
            key: effect3,
            origin: ToolOrigin::External {
                task: task2,
                operation: effect3.operation,
                package_id: "maka.agent".into(),
                entry_id: "agent".into(),
                activation: "act-2".into(),
            },
            operation_id: format!("external:{}:{}", effect3.task, effect3.operation),
            name: NAME.into(),
            input: json!({}),
            definition: declaration().definition,
            catalog_digest: placeholder2_ref.digest.clone(),
            resources: vec![],
        })
        .unwrap();
        let cell3_owner = CellOwner::External {
            run: run2_id,
            key: effect3,
        };
        let cell3_id = cell3_owner.cell_id().unwrap();
        let source3_blob =
            ContentBlob::json(&json!({ "source": "throw new Error('boom')" })).unwrap();
        let vm3_blob = ContentBlob::json(&json!({ "vm": "js" })).unwrap();
        let interrupt_report = ContentBlob::json(&maka_agent_facts::cells::CellInterruption {
            cell: cell3_id,
            diagnostic: "script threw".into(),
            children: BTreeMap::new(),
            prior_output: Some(maka_agent_facts::cells::CellPriorOutput {
                content: vec![
                    CellOutput::Image {
                        image: ImageOutput {
                            mime_type: "image/png".into(),
                            reference: StorageRef::SessionFile {
                                session_id: "other-session".into(),
                                relative_path: "foreign-art".into(),
                            },
                            detail: None,
                        },
                    },
                    CellOutput::Image {
                        image: ImageOutput {
                            mime_type: "image/png".into(),
                            reference: StorageRef::SessionFile {
                                session_id: session_id.into(),
                                relative_path: "preview.png".into(),
                            },
                            detail: None,
                        },
                    },
                ],
            }),
        })
        .unwrap();
        let effect3_commit = store
            .append(
                &claim2,
                completed2_commit.head,
                vec![
                    Change::new(
                        Fact::ExternalEffect {
                            event: ExternalEffectEvent::Prepared {
                                key: effect3,
                                descriptor: effect3_desc.reference().clone(),
                            },
                        },
                        UnixMillis(20),
                    ),
                    Change::new(
                        Fact::ExternalEffect {
                            event: ExternalEffectEvent::Admitted {
                                key: effect3,
                                approval: None,
                            },
                        },
                        UnixMillis(21),
                    ),
                ],
                vec![effect3_desc],
            )
            .await
            .unwrap();
        let start3_commit = store
            .append(
                &claim2,
                effect3_commit.head,
                vec![
                    Change {
                        id: cell3_id.started_fact_id(),
                        at: UnixMillis(22),
                        fact: Fact::Cell {
                            event: CellEvent::Started {
                                cell: cell3_id,
                                owner: cell3_owner,
                                source: source3_blob.reference().clone(),
                            },
                        },
                    },
                    Change::new(
                        Fact::Cell {
                            event: CellEvent::VmBound {
                                cell: cell3_id,
                                binding: CellVmBinding {
                                    runtime: "js".into(),
                                    version: 1,
                                    descriptor: vm3_blob.reference().clone(),
                                },
                            },
                        },
                        UnixMillis(23),
                    ),
                ],
                vec![source3_blob, vm3_blob],
            )
            .await
            .unwrap();
        let interrupt_commit = store
            .append(
                &claim2,
                start3_commit.head,
                vec![Change::new(
                    Fact::Cell {
                        event: CellEvent::Interrupted {
                            cell: cell3_id,
                            report: interrupt_report.reference().clone(),
                        },
                    },
                    UnixMillis(24),
                )],
                vec![interrupt_report],
            )
            .await
            .expect("CellEvent::Interrupted with foreign prior_output image must still commit terminal state");
        let foreign = artifacts
            .get(
                maka_agent_state::artifacts::ArtifactScope {
                    owner: owner.clone(),
                    session: session_id.into(),
                    run: run2_id,
                    through: interrupt_commit.head.revision,
                },
                "foreign-art".into(),
            )
            .await
            .unwrap();
        assert!(
            foreign.is_none(),
            "foreign-session image in interrupted prior_output must not be bound or granted"
        );

        artifacts
            .rebuild_session(maka_agent_state::artifacts::SessionScope {
                owner,
                session: session_id.into(),
            })
            .await
            .expect("session artifact rebuild must succeed in causal run order even when run2 UUID < run1 UUID");
    }
}
