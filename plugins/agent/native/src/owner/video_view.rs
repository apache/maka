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
use maka_agent_facts::{
    attachment::{normalize_media_mime, probe_media_mime},
    capability::ContentBlock,
    tool_call::{ToolOrigin, ToolRejection},
    tool_output::{ToolContent, ToolOutput, ToolSuccess},
    tools::{
        PreparationFuture, PreparedEffect, ToolCallContext, ToolDefinition, ToolError, ToolHandler,
        ToolNesting, ToolPreparer, ToolRegistration, ToolSemantics,
    },
};
use maka_agent_state::artifacts::SessionScope;
use maka_fs_tools::ReadExecutor;
use maka_sandbox::Sandbox;
use maka_tools::request::{BindingFuture, BindingRequest, BoundTool, RequestBinding};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use tempfile::NamedTempFile;
use tokio_util::sync::CancellationToken;

mod codex_cloud;
mod local;

pub(in crate::owner) use codex_cloud::CodexVideoUploadCache;

pub(in crate::owner) const NAME: &str = "VideoView";
const PRESENTATION: &str = "maka.agent.Builtin@1/VideoView";

const DESCRIPTION: &str = "Inspect a local workspace video or session video attachment (attachment:<id> or maka://session/...) by extracting timestamped frames and optional audio. Calling with only `path` returns metadata and an overview window. Specify `start`/`end` (seconds), `fps`, `resolution` (short side px, default 360), `modalities` (`frames`, `audio`, or `[]` for metadata only), or `cursor` (`next_cursor` from a previous call) to zoom into details or paginate.";

const RESOURCES_ONLY_DESCRIPTION: &str = "Inspect a Maka session video attachment (attachment:<id> or maka://session/<id>/attachments/<id>; no local workspace file access) by extracting timestamped frames and optional audio. Calling with only `path` returns metadata and an overview window. Specify `start`/`end` (seconds), `fps`, `resolution` (short side px, default 360), `modalities` (`frames`, `audio`, or `[]` for metadata only), or `cursor` (`next_cursor` from a previous call) to zoom into details or paginate.";

const DEFAULT_RESOLUTION_PX: u32 = 360;
const MIN_RESOLUTION_PX: u32 = 64;
const MAX_RESOLUTION_PX: u32 = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum VideoModality {
    Frames,
    Audio,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct VideoViewInput {
    /// Workspace path (relative or inside the workspace), `attachment:<id>`, or `maka://session/<id>/attachments/<id>`.
    path: String,
    /// Inclusive window start time in seconds (default 0).
    #[serde(default)]
    start: Option<f64>,
    /// Exclusive window end time in seconds.
    #[serde(default)]
    end: Option<f64>,
    /// Frame sampling rate in frames per second (0 < fps <= 60). Omit for an automatic overview.
    #[serde(default)]
    fps: Option<f64>,
    /// Target maximum short side in pixels (default 360, range 64..=2048).
    #[serde(default)]
    resolution: Option<u32>,
    /// Requested modalities: `["frames", "audio"]`, `["frames"]`, `["audio"]`, or `[]` for metadata only.
    #[serde(default)]
    modalities: Option<Vec<VideoModality>>,
    /// Pagination cursor (`next_cursor`) from a previous VideoView call.
    #[serde(default)]
    cursor: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub(super) struct VideoMetadata {
    pub duration_seconds: Option<f64>,
    pub width: u32,
    pub height: u32,
    pub source_fps: Option<f64>,
    pub has_audio: bool,
}

pub(super) struct VideoFrame {
    pub timestamp_seconds: f64,
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

pub(super) struct VideoAudioClip {
    pub label: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

pub(super) struct VideoViewOutput {
    pub metadata: VideoMetadata,
    pub window_seconds: Option<[f64; 2]>,
    pub frames: Vec<VideoFrame>,
    pub audio: Option<VideoAudioClip>,
    pub audio_status: String,
    pub next_cursor: Option<String>,
    pub backend: &'static str,
}

#[derive(Clone, Debug)]
pub(super) struct VideoViewRequest {
    pub start: Option<f64>,
    pub end: Option<f64>,
    pub fps: Option<f64>,
    pub resolution: u32,
    pub want_frames: bool,
    pub want_audio: bool,
    pub audio_omitted_for_model: bool,
    pub cursor: Option<String>,
}

pub(super) struct PreparedVideoSource {
    file: NamedTempFile,
    pub file_name: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub sha256_hex: String,
}

impl PreparedVideoSource {
    pub(super) fn path(&self) -> &Path {
        self.file.path()
    }
}

pub(in crate::owner) fn declaration() -> ToolRegistration {
    ToolRegistration {
        definition: ToolDefinition {
            provider: None,
            name: NAME.into(),
            description: DESCRIPTION.into(),
            input_schema: serde_json::to_value(schemars::schema_for!(VideoViewInput))
                .expect("VideoView schema"),
            output_schema: None,
            freeform: None,
        },
        nesting: ToolNesting::DirectOnly,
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
            Arc::new(VideoViewBinding { owner, access }),
        )
        .map_err(|_| "agent_video_view_binding_invalid".to_owned())
}

struct VideoViewBinding {
    owner: Arc<Owner>,
    access: Arc<RunAccess>,
}

fn should_expose_video_view(modalities: maka_agent_facts::configuration::InputModalities) -> bool {
    !modalities.video && modalities.image
}

impl RequestBinding for VideoViewBinding {
    fn bind(&self, request: BindingRequest) -> BindingFuture {
        let owner = self.owner.clone();
        let access = self.access.clone();
        Box::pin(async move {
            let mut result = BTreeMap::new();
            if !request.tools.contains(NAME) {
                return Ok(result);
            }
            if request.cancellation.is_cancelled() {
                return Err(ToolError::Failed("VideoView binding cancelled".into()));
            }
            let Some(model) = request.model.as_ref() else {
                result.insert(NAME.into(), BoundTool::Unavailable);
                return Ok(result);
            };
            if !should_expose_video_view(model.input_modalities) {
                result.insert(NAME.into(), BoundTool::Unavailable);
                return Ok(result);
            }

            let resources_only = access.resources_only();
            let handler: Arc<dyn ToolPreparer> = Arc::new(BoundVideoView {
                owner,
                access,
                supports_audio: model.input_modalities.audio,
                connection_id: model.connection_id.clone(),
                resources_only,
            });
            let bound = if resources_only {
                let mut schema = serde_json::to_value(schemars::schema_for!(VideoViewInput))
                    .expect("VideoView schema");
                if let Some(path_obj) = schema
                    .pointer_mut("/properties/path")
                    .and_then(Value::as_object_mut)
                {
                    path_obj.insert(
                        "description".into(),
                        Value::String(
                            "Session video attachment URI only: `attachment:<id>` or `maka://session/<id>/attachments/<id>`."
                                .into(),
                        ),
                    );
                }
                BoundTool::Input {
                    handler,
                    schema,
                    description: Some(RESOURCES_ONLY_DESCRIPTION.into()),
                }
            } else {
                BoundTool::Prepared(handler)
            };
            result.insert(NAME.into(), bound);
            Ok(result)
        })
    }
}

struct BoundVideoView {
    owner: Arc<Owner>,
    access: Arc<RunAccess>,
    supports_audio: bool,
    connection_id: Option<String>,
    resources_only: bool,
}

fn parse_view_request(
    input: &VideoViewInput,
    supports_audio: bool,
) -> Result<VideoViewRequest, String> {
    if input.path.trim().is_empty() || input.path.contains('\0') {
        return Err("path must not be empty".into());
    }
    if let Some(start) = input.start
        && (!start.is_finite() || start < 0.0)
    {
        return Err("start must be a non-negative finite number".into());
    }
    if let Some(end) = input.end {
        if !end.is_finite() || end <= 0.0 {
            return Err("end must be a positive finite number".into());
        }
        if let Some(start) = input.start
            && end <= start
        {
            return Err("end must be greater than start".into());
        }
    }
    if let Some(fps) = input.fps
        && (!fps.is_finite() || fps <= 0.0 || fps > 60.0)
    {
        return Err("fps must be in (0, 60]".into());
    }
    if let Some(cursor) = input.cursor.as_deref()
        && cursor.trim().is_empty()
    {
        return Err("cursor must not be empty".into());
    }

    let resolution = input
        .resolution
        .unwrap_or(DEFAULT_RESOLUTION_PX)
        .clamp(MIN_RESOLUTION_PX, MAX_RESOLUTION_PX);

    let (want_frames, requested_audio) = match input.modalities.as_deref() {
        None => (true, supports_audio),
        Some(mods) => (
            mods.contains(&VideoModality::Frames),
            mods.contains(&VideoModality::Audio),
        ),
    };
    let want_audio = requested_audio && supports_audio;
    let audio_omitted_for_model = requested_audio && !supports_audio;

    Ok(VideoViewRequest {
        start: input.start,
        end: input.end,
        fps: input.fps,
        resolution,
        want_frames,
        want_audio,
        audio_omitted_for_model,
        cursor: input.cursor.clone(),
    })
}

impl ToolPreparer for BoundVideoView {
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
        let supports_audio = self.supports_audio;
        let connection_id = self.connection_id.clone();
        let resources_only = self.resources_only;
        Box::pin(async move {
            if cancellation.is_cancelled() {
                return Err(ToolRejection::Cancelled);
            }
            if name != NAME {
                return Err(ToolRejection::Unavailable);
            }
            let invalid = |message: String| ToolRejection::InvalidInput { message };
            let parsed: VideoViewInput =
                serde_json::from_value(input).map_err(|e| invalid(e.to_string()))?;
            let view_req = parse_view_request(&parsed, supports_audio).map_err(invalid)?;
            let path_raw = parsed.path.trim().to_owned();
            let title =
                render_video_title(&path_raw, parsed.start, parsed.end, parsed.cursor.is_some());
            let session_id = context.execution.session_id.clone();
            let origin = context.call.origin.clone();

            let effect = PreparedEffect::new(move |cancellation| {
                Box::pin(async move {
                    let source = load_video_source(
                        &owner,
                        &access,
                        &session_id,
                        &origin,
                        &path_raw,
                        resources_only,
                        &cancellation,
                    )
                    .await?;

                    let output = inspect_with_routing(
                        &owner,
                        connection_id.as_deref(),
                        &session_id,
                        &source,
                        &view_req,
                        &cancellation,
                    )
                    .await?;

                    Ok(build_tool_success(&source.file_name, output))
                })
            })
            .presented(PRESENTATION.into());
            Ok(match title {
                Some(title) => effect.titled(title),
                None => effect,
            })
        })
    }
}

fn local_exec_context(owner: &Arc<Owner>) -> Result<local::LocalExecContext, ToolError> {
    #[cfg(windows)]
    {
        let root = owner
            .store
            .owned_root()
            .map_err(|e| ToolError::Failed(format!("State root unavailable: {e}")))?;
        Ok(local::LocalExecContext {
            backend: Some(Arc::new(maka_host_runtime::sandbox::windows::Backend::new(
                root.canonical_path(),
                &owner.helper,
            ))),
            state_root: Some(root.canonical_path().to_path_buf()),
            helper: Some(owner.helper.clone()),
        })
    }
    #[cfg(not(windows))]
    {
        let _ = owner;
        Ok(local::LocalExecContext::default())
    }
}

async fn inspect_with_routing(
    owner: &Arc<Owner>,
    connection_id: Option<&str>,
    session_id: &str,
    source: &PreparedVideoSource,
    req: &VideoViewRequest,
    cancellation: &CancellationToken,
) -> Result<VideoViewOutput, ToolError> {
    let is_local_cursor = req.cursor.as_deref().is_some_and(local::is_local_cursor);
    if !is_local_cursor && let Some(connection_id) = connection_id {
        match codex_cloud::inspect(owner, connection_id, session_id, source, req, cancellation)
            .await
        {
            Ok(output) => return Ok(output),
            Err(codex_cloud::CloudInspectError::Cancelled) => {
                return Err(ToolError::Failed("VideoView cancelled".into()));
            }
            Err(codex_cloud::CloudInspectError::NotApplicable) => {}
            Err(codex_cloud::CloudInspectError::Fallback(reason)) => {
                if req.cursor.is_some() {
                    return Err(ToolError::Failed(format!(
                        "Codex cloud VideoView pagination failed ({reason}); pass explicit start/end seconds to continue locally"
                    )));
                }
                tracing::warn!(
                    stage = "video_view_codex_fallback",
                    reason = %reason,
                    "Codex cloud VideoView unavailable; falling back to local ffmpeg backend"
                );
            }
        }
    }
    let exec_ctx = local_exec_context(owner)?;
    local::inspect(source, req, &exec_ctx, cancellation).await
}

fn format_title_timecode(seconds: f64) -> String {
    let total_tenths = (seconds.max(0.0) * 10.0).round() as u64;
    let tenths = total_tenths % 10;
    let total_secs = total_tenths / 10;
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    let base = if hours > 0 {
        format!("{hours}:{mins:02}:{secs:02}")
    } else {
        format!("{mins}:{secs:02}")
    };
    if tenths > 0 {
        format!("{base}.{tenths}")
    } else {
        base
    }
}

fn render_video_title(
    path: &str,
    start: Option<f64>,
    end: Option<f64>,
    continuation: bool,
) -> Option<maka_agent_facts::display::Text> {
    let base = maka_agent_facts::display::Text::single_line(path)?.fallback;
    let target = match (start, end) {
        (Some(s), Some(e)) => format!(
            "{base} · {}–{}",
            format_title_timecode(s),
            format_title_timecode(e)
        ),
        (Some(s), None) => format!("{base} · {}–", format_title_timecode(s)),
        (None, Some(e)) => format!("{base} · 0:00–{}", format_title_timecode(e)),
        (None, None) => base,
    };
    Some(maka_agent_facts::display::Text::for_locales(|locale| {
        let action = maka_agent_facts::i18n::tool_title::inspect_video(locale);
        if continuation {
            maka_agent_facts::i18n::tool_title::with_target_continued(locale, action, &target)
        } else {
            maka_agent_facts::i18n::tool_title::with_target(locale, action, &target)
        }
    }))
}

fn build_tool_success(file_name: &str, output: VideoViewOutput) -> ToolSuccess {
    let frame_timestamps: Vec<f64> = output
        .frames
        .iter()
        .map(|frame| (frame.timestamp_seconds * 1000.0).round() / 1000.0)
        .collect();
    let meta = json!({
        "file_name": file_name,
        "duration_seconds": output.metadata.duration_seconds,
        "width": output.metadata.width,
        "height": output.metadata.height,
        "source_fps": output.metadata.source_fps,
        "has_audio": output.metadata.has_audio,
        "window_seconds": output.window_seconds,
        "frame_count": output.frames.len(),
        "frame_timestamps": frame_timestamps,
        "audio_status": output.audio_status,
        "next_cursor": output.next_cursor,
        "backend": output.backend,
    });

    if output.frames.is_empty() && output.audio.is_none() {
        return meta.into();
    }

    let mut parts = Vec::with_capacity(1 + output.frames.len() * 2 + 2);
    parts.push(ToolContent::Text(meta.to_string()));
    for frame in output.frames {
        parts.push(ToolContent::Text(format!(
            "Frame at {:.3}s.",
            frame.timestamp_seconds
        )));
        parts.push(ToolContent::Media {
            content: ContentBlock::Image {
                data: STANDARD.encode(&frame.bytes),
                mime_type: frame.mime_type,
            },
            detail: None,
        });
    }
    if let Some(audio) = output.audio {
        parts.push(ToolContent::Text(audio.label));
        parts.push(ToolContent::Media {
            content: ContentBlock::Audio {
                data: STANDARD.encode(&audio.bytes),
                mime_type: audio.mime_type,
            },
            detail: None,
        });
    }

    ToolSuccess::content(ToolOutput::Json(meta), parts)
}

fn parse_session_artifact_ref(
    source: &str,
    session_id: &str,
) -> Result<Option<(String, String)>, ToolError> {
    super::attachments::parse_session_attachment_ref(source, session_id, "video")
        .map_err(ToolError::Failed)
}

fn resolve_workspace_rel_path(
    raw: &str,
    workspace_root: &Path,
    workspace_dir: Option<&cap_std::fs::Dir>,
) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("path must not be empty".into());
    }
    let candidate = maka_fs_tools::normalize_system_alias(PathBuf::from(trimmed));
    let rel_input = if candidate.is_absolute() {
        let stripped = match workspace_dir {
            Some(dir) => maka_fs_tools::relative_to_captured(&candidate, workspace_root, dir),
            None => candidate.strip_prefix(workspace_root).ok(),
        };
        stripped.ok_or_else(|| "path must stay inside the selected workspace".to_owned())?
    } else {
        candidate.as_path()
    };
    let mut normalized = PathBuf::new();
    for component in rel_input.components() {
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

fn extension_for_video_mime(mime: &str) -> &'static str {
    match mime {
        "video/mp4" => ".mp4",
        "video/webm" => ".webm",
        "video/quicktime" => ".mov",
        "video/x-matroska" => ".mkv",
        "video/ogg" => ".ogv",
        "video/mpeg" => ".mpeg",
        "video/3gpp" => ".3gp",
        "video/x-msvideo" => ".avi",
        _ => ".mp4",
    }
}

fn spool_and_hash(
    mut reader: impl std::io::Read,
    suffix: &str,
    cancellation: &CancellationToken,
) -> Result<(NamedTempFile, u64, String), ToolError> {
    let mut temp = tempfile::Builder::new()
        .prefix("maka-video-")
        .suffix(suffix)
        .tempfile()
        .map_err(|e| ToolError::Failed(format!("Failed to create temporary video file: {e}")))?;
    let mut hasher = Sha256::new();
    let mut total = 0u64;
    let mut buf = [0u8; 64 * 1024];
    loop {
        if cancellation.is_cancelled() {
            return Err(ToolError::Failed("VideoView cancelled".into()));
        }
        let n = reader
            .read(&mut buf)
            .map_err(|e| ToolError::Failed(format!("Failed to read video bytes: {e}")))?;
        if n == 0 {
            break;
        }
        temp.write_all(&buf[..n])
            .map_err(|e| ToolError::Failed(format!("Failed to write temporary video file: {e}")))?;
        hasher.update(&buf[..n]);
        total = total
            .checked_add(n as u64)
            .ok_or_else(|| ToolError::Failed("Video file size overflow".into()))?;
    }
    temp.flush()
        .map_err(|e| ToolError::Failed(format!("Failed to flush temporary video file: {e}")))?;
    Ok((temp, total, hex::encode(hasher.finalize())))
}

fn probe_temp_file_mime(
    file: &mut std::fs::File,
    total: u64,
) -> Result<Option<&'static str>, ToolError> {
    probe_media_mime(total, |off, len| {
        file.seek(SeekFrom::Start(off))?;
        let max_len = usize::try_from(total.saturating_sub(off))
            .unwrap_or(len)
            .min(len);
        let mut buf = vec![0u8; max_len];
        let mut filled = 0usize;
        while filled < max_len {
            let n = file.read(&mut buf[filled..])?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        buf.truncate(filled);
        Ok(buf)
    })
    .map_err(|e| ToolError::Failed(format!("Failed to probe video MIME type: {e}")))
}

async fn load_video_source(
    owner: &Arc<Owner>,
    access: &Arc<RunAccess>,
    session_id: &str,
    origin: &ToolOrigin,
    source: &str,
    resources_only: bool,
    cancellation: &CancellationToken,
) -> Result<PreparedVideoSource, ToolError> {
    if let Some((target_session, artifact_id)) = parse_session_artifact_ref(source, session_id)? {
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
            .map_err(|e| ToolError::Failed(format!("Failed to read session video: {e}")))?
            .ok_or_else(|| ToolError::Failed(format!("Session video not found: {source}")))?
            .id;
        let cancel = cancellation.clone();
        let spooled = owner
            .durable
            .artifacts()
            .with_reference_content(scope, resolved_id, move |artifact, reader| {
                let mime = artifact
                    .mime_type
                    .as_deref()
                    .map(normalize_media_mime)
                    .unwrap_or_default();
                if !mime.starts_with("video/") {
                    return Err(ToolError::Failed(format!(
                        "Attachment {} is not a video (MIME: {})",
                        artifact.name,
                        if mime.is_empty() { "unknown" } else { &mime }
                    )));
                }
                let suffix = extension_for_video_mime(&mime);
                let (mut temp, size_bytes, sha256_hex) = spool_and_hash(reader, suffix, &cancel)?;
                let probed =
                    probe_temp_file_mime(temp.as_file_mut(), size_bytes)?.ok_or_else(|| {
                        ToolError::Failed(format!(
                            "Attachment {} is not a recognized video container",
                            artifact.name
                        ))
                    })?;
                if !probed.starts_with("video/") {
                    return Err(ToolError::Failed(format!(
                        "Attachment {} is not a video (detected MIME: {probed})",
                        artifact.name
                    )));
                }
                Ok(PreparedVideoSource {
                    file: temp,
                    file_name: artifact.name.clone(),
                    mime_type: probed.to_owned(),
                    size_bytes,
                    sha256_hex,
                })
            })
            .await
            .map_err(|e| ToolError::Failed(format!("Failed to read session video: {e}")))?
            .ok_or_else(|| ToolError::Failed(format!("Session video not found: {source}")))??;
        return Ok(spooled);
    }

    if resources_only {
        return Err(ToolError::Failed(
            "This session can only inspect Maka session video attachments (attachment:<id> or maka://session/<id>/attachments/<id>), not local workspace files".into(),
        ));
    }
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
                "Workspace video access requires a local workspace".into(),
            ));
        }
    };
    let live = access.live_configuration().await?;
    let workspace = live.workspace;
    let raw_path = source.to_owned();
    let (workspace_root, dir, rel) = tokio::task::spawn_blocking(move || {
        let (workspace_root, dir, _identity) = maka_workspace_support::capture_selected(&workspace)
            .map_err(|e| ToolError::Failed(format!("Workspace unavailable: {e}")))?;
        let rel = resolve_workspace_rel_path(&raw_path, &workspace_root, Some(&dir))
            .map_err(ToolError::Failed)?;
        Ok::<_, ToolError>((workspace_root, dir, rel))
    })
    .await
    .map_err(|e| ToolError::Failed(format!("Workspace capture failed: {e}")))??;
    let file_name = rel
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("video.mp4")
        .to_owned();
    let executor = ReadExecutor::from_directory(workspace_root, dir, policy)?;
    let spooled = executor
        .copy_workspace_binary(
            rel,
            |_meta| HashingTempFile::new(".bin"),
            cancellation.clone(),
        )
        .await?;
    let (mut temp, size_bytes, sha256_hex) = spooled.finish()?;
    let file_name_for_probe = file_name.clone();
    tokio::task::spawn_blocking(move || -> Result<PreparedVideoSource, ToolError> {
        let probed = probe_temp_file_mime(temp.as_file_mut(), size_bytes)?.ok_or_else(|| {
            ToolError::Failed(format!(
                "File is not a recognized video: {file_name_for_probe}"
            ))
        })?;
        if !probed.starts_with("video/") {
            return Err(ToolError::Failed(format!(
                "File {file_name_for_probe} is not a video (detected MIME: {probed})"
            )));
        }
        Ok(PreparedVideoSource {
            file: temp,
            file_name: file_name_for_probe,
            mime_type: probed.to_owned(),
            size_bytes,
            sha256_hex,
        })
    })
    .await
    .map_err(|e| ToolError::Failed(format!("Video probe task failed: {e}")))?
}

struct HashingTempFile {
    file: NamedTempFile,
    hasher: Sha256,
    bytes: u64,
}

impl HashingTempFile {
    fn new(suffix: &str) -> Result<Self, ToolError> {
        let file = tempfile::Builder::new()
            .prefix("maka-video-")
            .suffix(suffix)
            .tempfile()
            .map_err(|e| {
                ToolError::Failed(format!("Failed to create temporary video file: {e}"))
            })?;
        Ok(Self {
            file,
            hasher: Sha256::new(),
            bytes: 0,
        })
    }

    fn finish(mut self) -> Result<(NamedTempFile, u64, String), ToolError> {
        self.file
            .flush()
            .map_err(|e| ToolError::Failed(format!("Failed to flush temporary video file: {e}")))?;
        Ok((self.file, self.bytes, hex::encode(self.hasher.finalize())))
    }
}

impl std::io::Write for HashingTempFile {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.file.write(buf)?;
        self.hasher.update(&buf[..n]);
        self.bytes = self
            .bytes
            .checked_add(n as u64)
            .ok_or_else(|| std::io::Error::other("video size overflow"))?;
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command as StdCommand;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn make_synthetic_mp4(duration_secs: u32) -> Option<PreparedVideoSource> {
        let temp = tempfile::Builder::new()
            .prefix("test-vid-")
            .suffix(".mp4")
            .tempfile()
            .ok()?;
        let status = StdCommand::new("ffmpeg")
            .args([
                "-y",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                &format!("color=c=blue:s=160x120:d={duration_secs}"),
                "-f",
                "lavfi",
                "-i",
                &format!("sine=frequency=440:duration={duration_secs}"),
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-movflags",
                "faststart",
            ])
            .arg(temp.path())
            .status()
            .ok()?;
        if !status.success() {
            return None;
        }
        let bytes = std::fs::read(temp.path()).ok()?;
        let sha = hex::encode(Sha256::digest(&bytes));
        Some(PreparedVideoSource {
            file: temp,
            file_name: "demo.mp4".into(),
            mime_type: "video/mp4".into(),
            size_bytes: bytes.len() as u64,
            sha256_hex: sha,
        })
    }

    #[tokio::test]
    async fn local_ffmpeg_extracts_frames_24khz_wav_and_paginates_cursor() {
        let Some(source) = make_synthetic_mp4(3) else {
            return;
        };
        let cancel = CancellationToken::new();
        let req = VideoViewRequest {
            start: Some(0.0),
            end: Some(3.0),
            fps: Some(5.0),
            resolution: 120,
            want_frames: true,
            want_audio: true,
            audio_omitted_for_model: false,
            cursor: None,
        };
        let exec_ctx = local::LocalExecContext::default();
        let page1 = local::inspect(&source, &req, &exec_ctx, &cancel)
            .await
            .unwrap();
        assert_eq!(page1.backend, "local_ffmpeg");
        assert!(page1.metadata.duration_seconds.is_some_and(|d| d >= 2.5));
        assert_eq!(page1.metadata.width, 160);
        assert_eq!(page1.metadata.height, 120);
        assert!(page1.metadata.has_audio);
        assert!(!page1.frames.is_empty() && page1.frames.len() <= 12);
        assert_eq!(page1.audio_status, "present");
        let audio = page1.audio.as_ref().expect("24kHz wav audio");
        assert!(audio.bytes.starts_with(b"RIFF"));
        let next_cursor = page1.next_cursor.expect("should paginate past 12 frames");
        assert!(local::is_local_cursor(&next_cursor));

        let page2_req = VideoViewRequest {
            cursor: Some(next_cursor),
            ..req.clone()
        };
        let page2 = local::inspect(&source, &page2_req, &exec_ctx, &cancel)
            .await
            .unwrap();
        assert!(!page2.frames.is_empty());
        assert!(page2.next_cursor.is_none());

        let past_end_req = VideoViewRequest {
            end: Some(1.0),
            cursor: Some("local:v1:1000".into()),
            ..req
        };
        let past_end = local::inspect(&source, &past_end_req, &exec_ctx, &cancel)
            .await
            .unwrap();
        assert!(past_end.frames.is_empty());
        assert_eq!(past_end.audio_status, "out_of_range");
        assert!(past_end.next_cursor.is_none());
    }

    #[tokio::test]
    async fn codex_cloud_uploads_caches_and_recovers_stale_sediment_ref() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://{addr}");

        let uploads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let srv_uploads = uploads.clone();
        let srv_origin = origin.clone();

        let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        let wav_bytes = vec![
            b'R', b'I', b'F', b'F', 36, 0, 0, 0, b'W', b'A', b'V', b'E', b'f', b'm', b't', b' ',
            16, 0, 0, 0, 1, 0, 1, 0, 0xc0, 0x5d, 0, 0, 0x80, 0xbb, 0, 0, 2, 0, 16, 0, b'd', b'a',
            b't', b'a', 0, 0, 0, 0,
        ];
        let wav_b64 = STANDARD.encode(&wav_bytes);

        let server = tokio::spawn(async move {
            let mut mcp_calls = 0usize;
            for _ in 0..9 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let mut header_end = None;
                let mut content_length = 0usize;
                loop {
                    let n = socket.read(&mut buf).await.unwrap();
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if header_end.is_none()
                        && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = Some(pos + 4);
                        let head = String::from_utf8_lossy(&raw[..pos]);
                        for line in head.lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim().eq_ignore_ascii_case("content-length")
                            {
                                content_length = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    if let Some(end) = header_end
                        && raw.len() >= end + content_length
                    {
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&raw[..header_end.unwrap_or(raw.len())]);
                let first_line = head.lines().next().unwrap_or("");
                let (status, body) = if first_line.starts_with("POST /files ") {
                    let n = srv_uploads.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                    (
                        "200 OK",
                        json!({
                            "status": "success",
                            "file_id": format!("file_{n}"),
                            "upload_url": format!("{srv_origin}/blob/{n}")
                        })
                        .to_string(),
                    )
                } else if first_line.starts_with("PUT /blob/") {
                    assert!(!head.to_ascii_lowercase().contains("\nauthorization:"));
                    ("201 Created", String::new())
                } else if first_line.starts_with("POST /files/")
                    && first_line.contains("/uploaded ")
                {
                    ("200 OK", json!({"status": "success"}).to_string())
                } else if first_line.starts_with("POST /wham/apps ") {
                    mcp_calls += 1;
                    if mcp_calls == 2 {
                        (
                            "200 OK",
                            json!({
                                "jsonrpc": "2.0",
                                "id": 1,
                                "result": {
                                    "isError": true,
                                    "content": [{"type": "text", "text": "source_ref sediment://file_1 not found"}]
                                }
                            })
                            .to_string(),
                        )
                    } else {
                        (
                            "200 OK",
                            json!({
                                "jsonrpc": "2.0",
                                "id": 1,
                                "result": {
                                    "isError": false,
                                    "content": [
                                        {"type": "text", "text": json!({
                                            "duration_seconds": 1.0,
                                            "width": 160,
                                            "height": 120,
                                            "source_fps": 25.0,
                                            "has_audio": true,
                                            "window_seconds": [0.0, 1.0],
                                            "frame_count": 1,
                                            "audio_status": "present",
                                            "next_cursor": null
                                        }).to_string()},
                                        {"type": "text", "text": "Frame at 0.000000000 seconds."},
                                        {"type": "image", "mimeType": "image/png", "data": png_b64},
                                        {"type": "text", "text": "Audio samples [0, 24000) at 24000 Hz."},
                                        {"type": "audio", "mimeType": "audio/wav", "data": wav_b64}
                                    ]
                                }
                            })
                            .to_string(),
                        )
                    }
                } else {
                    panic!("unexpected mock request: {first_line}");
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(resp.as_bytes()).await.unwrap();
            }
        });

        let mut temp = NamedTempFile::new().unwrap();
        let stub = b"0000ftypmp420000mp42";
        temp.write_all(stub).unwrap();
        let source = PreparedVideoSource {
            file: temp,
            file_name: "clip.mp4".into(),
            mime_type: "video/mp4".into(),
            size_bytes: stub.len() as u64,
            sha256_hex: hex::encode(Sha256::digest(stub)),
        };

        let client = reqwest::Client::new();
        let headers = BTreeMap::from([("authorization".into(), "Bearer test-token".into())]);
        let endpoints = codex_cloud::CodexCloudEndpoints::from_backend_origin(&origin);
        let cache = CodexVideoUploadCache::default();
        let cancel = CancellationToken::new();
        let req = VideoViewRequest {
            start: Some(0.0),
            end: Some(1.0),
            fps: Some(1.0),
            resolution: 360,
            want_frames: true,
            want_audio: true,
            audio_omitted_for_model: false,
            cursor: None,
        };

        let out1 = codex_cloud::inspect_with_client(
            &client, &headers, "acct-1", &endpoints, &cache, &source, &req, &cancel,
        )
        .await
        .unwrap();
        assert_eq!(out1.backend, "codex_cloud");
        assert_eq!(out1.frames.len(), 1);
        assert!(out1.audio.is_some());
        assert_eq!(uploads.load(std::sync::atomic::Ordering::SeqCst), 1);

        let out2 = codex_cloud::inspect_with_client(
            &client, &headers, "acct-1", &endpoints, &cache, &source, &req, &cancel,
        )
        .await
        .unwrap();
        assert_eq!(out2.frames.len(), 1);
        assert_eq!(uploads.load(std::sync::atomic::Ordering::SeqCst), 2);
        server.await.unwrap();
    }

    #[test]
    fn build_tool_success_keeps_metadata_only_result_as_json_projection() {
        let output = VideoViewOutput {
            metadata: VideoMetadata {
                duration_seconds: Some(12.5),
                width: 1920,
                height: 1080,
                source_fps: Some(30.0),
                has_audio: false,
            },
            window_seconds: None,
            frames: Vec::new(),
            audio: None,
            audio_status: "not_requested".to_string(),
            next_cursor: None,
            backend: "local_ffmpeg",
        };
        let execution = maka_agent_facts::durable::ExecutionIdentity {
            session_id: "sess_1".into(),
            turn_id: "turn_1".into(),
            run_id: maka_agent_facts::durable::RunId::new(),
        };
        let normalized = build_tool_success("silent.mp4", output)
            .into_durable(
                "tu_meta_only",
                std::time::SystemTime::UNIX_EPOCH,
                &execution,
            )
            .unwrap();
        match normalized.projection {
            maka_agent_facts::tool_output::DurableToolProjection::Json { value } => {
                assert_eq!(value["file_name"], "silent.mp4");
                assert_eq!(value["duration_seconds"], 12.5);
                assert_eq!(value["frame_count"], 0);
            }
            other => panic!("expected Json projection for metadata-only result, got {other:?}"),
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn resolve_workspace_rel_path_accepts_macos_tmp_alias() {
        let root = Path::new("/private/tmp/demo-ws");
        assert_eq!(
            resolve_workspace_rel_path("/tmp/demo-ws/media/clip.mp4", root, None).unwrap(),
            PathBuf::from("media/clip.mp4")
        );
        assert!(resolve_workspace_rel_path("/tmp/other/clip.mp4", root, None).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn resolve_workspace_rel_path_accepts_windows_casing_and_verbatim_prefixes() {
        use cap_std::{ambient_authority, fs::Dir};

        let temp = tempfile::tempdir().unwrap();
        let workspace = maka_sandbox::canonical_policy_path(temp.path()).unwrap();
        let dir = Dir::open_ambient_dir(&workspace, ambient_authority()).unwrap();
        let workspace_str = workspace.to_str().unwrap();

        let lower = format!(r"{}\media\clip.mp4", workspace_str.to_ascii_lowercase());
        let forward = format!(
            "{}/media/clip.mp4",
            workspace_str.to_ascii_lowercase().replace('\\', "/")
        );
        let verbatim = format!(r"\\?\{}\media\clip.mp4", workspace_str);

        for candidate in [&lower, &forward, &verbatim] {
            assert_eq!(
                resolve_workspace_rel_path(candidate, &workspace, Some(&dir)).unwrap(),
                PathBuf::from("media").join("clip.mp4"),
                "candidate: {candidate}"
            );
        }

        let verbatim_root = std::fs::canonicalize(temp.path()).unwrap();
        assert_eq!(
            resolve_workspace_rel_path(&lower, &verbatim_root, Some(&dir)).unwrap(),
            PathBuf::from("media").join("clip.mp4")
        );

        let outside = workspace.parent().unwrap().join("other\\clip.mp4");
        assert!(
            resolve_workspace_rel_path(outside.to_str().unwrap(), &workspace, Some(&dir)).is_err()
        );
    }
}
