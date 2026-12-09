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
    read::ResourceAddress,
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
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Weak};
use tokio_util::sync::CancellationToken;

pub(in crate::owner) const NAME: &str = "GenerateImage";

const DESCRIPTION: &str = "Generate or edit an image using the configured image generation model. Pass reference_images (workspace relative paths, attachment:<id>, or maka://session/... references) to edit or guide generation from existing images. Optionally pass output_path (relative to the workspace) to save the generated image file into the workspace.";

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

pub(in crate::owner) fn declaration() -> ToolRegistration {
    ToolRegistration {
        definition: ToolDefinition {
            provider: None,
            name: NAME.into(),
            description: DESCRIPTION.into(),
            input_schema: serde_json::to_value(schemars::schema_for!(GenerateImageInput))
                .expect("GenerateImage schema"),
            output_schema: None,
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
            let resolved = match &policy.policy.image_generation {
                ImageGenerationPolicy::Disabled => None,
                ImageGenerationPolicy::Target { connection_id, .. } => {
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

            let response = invoke_with_refresh(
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
            .await?;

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
            Ok(ToolSuccess::content(ToolOutput::Json(meta), parts))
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
    let bytes = if let Some(artifact_id) = parse_session_artifact_id(trimmed, session_id)? {
        let scope = SessionScope {
            owner: owner.run_owner(),
            session: session_id.to_owned(),
        };
        let loaded = owner
            .durable
            .artifacts()
            .with_reference_content(scope, artifact_id, |_artifact, reader| {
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

fn parse_session_artifact_id(source: &str, session_id: &str) -> Result<Option<String>, ToolError> {
    if let Some(id) = source.strip_prefix("attachment:") {
        let id = id.trim();
        if id.is_empty() {
            return Err(ToolError::Failed("Invalid attachment reference".into()));
        }
        return Ok(Some(id.to_owned()));
    }
    if source.starts_with("maka://") {
        let parsed = ResourceAddress::parse(source)
            .map_err(|e| ToolError::Failed(format!("Invalid Maka resource URI: {e}")))?;
        return match parsed {
            Some(ResourceAddress::SessionAttachment {
                session_id: target_session,
                attachment_id,
            }) => {
                if target_session != session_id {
                    return Err(ToolError::Failed(
                        "Cannot access image attachments from another session".into(),
                    ));
                }
                Ok(Some(attachment_id))
            }
            Some(ResourceAddress::Attachment(id)) => Ok(Some(id)),
            _ => Err(ToolError::Failed(format!(
                "Unsupported image resource URI: {source}"
            ))),
        };
    }
    Ok(None)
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
    fn session_artifact_uri_enforces_same_session_scope() {
        assert_eq!(
            parse_session_artifact_id("attachment:art-1", "sess-a").unwrap(),
            Some("art-1".into())
        );
        assert_eq!(
            parse_session_artifact_id("maka://session/sess-a/attachments/art-2", "sess-a").unwrap(),
            Some("art-2".into())
        );
        assert!(
            parse_session_artifact_id("maka://session/sess-b/attachments/art-2", "sess-a").is_err()
        );
        assert_eq!(
            parse_session_artifact_id("assets/photo.png", "sess-a").unwrap(),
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
}
