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
    PreparedVideoSource, VideoAudioClip, VideoFrame, VideoMetadata, VideoViewOutput,
    VideoViewRequest,
};
use maka_agent_facts::tools::ToolError;
use maka_sandbox::{
    Network, Sandbox,
    filesystem::{Access, Policy, Rule},
};
use serde::Deserialize;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

const MAX_FRAMES_PER_PAGE: usize = 12;
const OVERVIEW_TARGET_FRAMES: f64 = 8.0;
const MAX_AUDIO_WINDOW_SECS: f64 = 60.0;
const AUDIO_SAMPLE_RATE_HZ: u32 = 24_000;
const LOCAL_CURSOR_PREFIX: &str = "local:v1:";
const TIME_EPSILON_SECS: f64 = 1e-6;

#[derive(Default)]
pub(super) struct LocalExecContext {
    #[cfg(windows)]
    pub(super) backend: Option<std::sync::Arc<dyn maka_process::bootstrap::Backend>>,
}

#[derive(Deserialize)]
struct FfprobeOutput {
    #[serde(default)]
    streams: Vec<FfprobeStream>,
    format: Option<FfprobeFormat>,
}

#[derive(Deserialize)]
struct FfprobeFormat {
    duration: Option<String>,
}

#[derive(Deserialize)]
struct FfprobeStream {
    codec_type: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    duration: Option<String>,
    avg_frame_rate: Option<String>,
    r_frame_rate: Option<String>,
}

fn parse_fraction(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "0/0" {
        return None;
    }
    if let Some((num, den)) = trimmed.split_once('/') {
        let n: f64 = num.parse().ok()?;
        let d: f64 = den.parse().ok()?;
        if d > 0.0 && n > 0.0 && n.is_finite() && d.is_finite() {
            return Some(n / d);
        }
        return None;
    }
    let val: f64 = trimmed.parse().ok()?;
    (val > 0.0 && val.is_finite()).then_some(val)
}

pub(super) fn is_local_cursor(raw: &str) -> bool {
    raw.starts_with(LOCAL_CURSOR_PREFIX)
}

fn encode_cursor(seconds: f64) -> String {
    let ms = (seconds.max(0.0) * 1000.0).round() as u64;
    format!("{LOCAL_CURSOR_PREFIX}{ms}")
}

fn parse_cursor(raw: &str) -> Result<f64, String> {
    let Some(ms_str) = raw.strip_prefix(LOCAL_CURSOR_PREFIX) else {
        return Err(
            "Invalid or cloud-only cursor; specify explicit start/end seconds instead".into(),
        );
    };
    let ms: u64 = ms_str.parse().map_err(|_| {
        "Invalid cursor value; specify explicit start/end seconds instead".to_owned()
    })?;
    Ok((ms as f64) / 1000.0)
}

fn resolve_binary_on_path(binary: &str) -> Result<PathBuf, ToolError> {
    let path_var = std::env::var_os("PATH").unwrap_or_default();
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(binary);
        #[cfg(windows)]
        let candidate = if candidate.extension().is_none() {
            candidate.with_extension("exe")
        } else {
            candidate
        };
        if candidate.is_file() {
            return maka_sandbox::canonical_policy_path(&candidate)
                .map_err(|e| ToolError::Failed(format!("Failed to resolve {binary} path: {e}")));
        }
    }
    Err(ToolError::Failed(format!(
        "{binary} is required for local video inspection but was not found in PATH"
    )))
}

fn build_decoder_sandbox(
    executable: &Path,
    canonical_input: &Path,
    canonical_work_dir: &Path,
) -> Result<Sandbox, ToolError> {
    let mut read_roots = BTreeSet::<PathBuf>::new();

    #[cfg(target_os = "macos")]
    let system_dirs: &[&str] = &[
        "/usr",
        "/bin",
        "/sbin",
        "/System",
        "/Library",
        "/opt",
        "/dev",
        "/private/etc",
        "/private/var/db",
    ];
    #[cfg(target_os = "linux")]
    let system_dirs: &[&str] = &[
        "/usr", "/bin", "/sbin", "/lib", "/lib64", "/etc", "/opt", "/dev", "/nix",
    ];
    #[cfg(windows)]
    let system_dirs: &[&str] = &[];

    for dir in system_dirs {
        let path = Path::new(dir);
        if path.exists()
            && let Ok(canonical) = maka_sandbox::canonical_policy_path(path)
        {
            read_roots.insert(canonical);
        }
    }

    #[cfg(windows)]
    {
        for var in ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(val) = std::env::var_os(var) {
                let p = PathBuf::from(val);
                if p.exists()
                    && let Ok(canonical) = maka_sandbox::canonical_policy_path(&p)
                {
                    read_roots.insert(canonical);
                }
            }
        }
    }

    // Allow dynamically linked libraries shipped alongside a non-standard ffmpeg prefix (e.g. Homebrew/Nix/mise).
    if let Some(bin_dir) = executable.parent() {
        let prefix = bin_dir
            .file_name()
            .is_some_and(|n| n == "bin")
            .then(|| bin_dir.parent())
            .flatten()
            .unwrap_or(bin_dir);
        if prefix.parent().is_some() {
            read_roots.insert(prefix.to_path_buf());
        }
    }

    let mut rules: Vec<Rule> = read_roots
        .into_iter()
        .map(|root| Rule::subtree(root, Access::Read))
        .collect();
    #[cfg(target_os = "macos")]
    {
        // Hazard: macOS Seatbelt with default-deny requires literal directory traversal on ancestors
        // (never subtrees) for dyld and path resolution; Linux bwrap mounts ancestors automatically
        // and rejects Scope::Exact on directories.
        let mut ancestors = BTreeSet::<PathBuf>::new();
        for leaf in [executable, canonical_input, canonical_work_dir] {
            for anc in leaf.ancestors().skip(1) {
                ancestors.insert(anc.to_path_buf());
            }
        }
        for anc in ancestors {
            rules.push(Rule::exact(anc, Access::Read));
        }
    }
    rules.push(Rule::exact(canonical_input.to_path_buf(), Access::Read));
    rules.push(Rule::subtree(
        canonical_work_dir.to_path_buf(),
        Access::Write,
    ));

    Ok(Sandbox::Managed {
        filesystem: Policy {
            default: Access::Deny,
            rules,
            deny_globs: Vec::new(),
        },
        network: Network::Denied,
    })
}

struct CapturedOutput {
    success: bool,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

async fn run_sandboxed_tool(
    binary: &'static str,
    args: Vec<std::ffi::OsString>,
    canonical_input: &Path,
    canonical_work_dir: &Path,
    exec_ctx: &LocalExecContext,
    cancellation: &CancellationToken,
) -> Result<CapturedOutput, ToolError> {
    if cancellation.is_cancelled() {
        return Err(ToolError::Failed("VideoView cancelled".into()));
    }
    let exe = tokio::task::spawn_blocking(move || resolve_binary_on_path(binary))
        .await
        .map_err(|e| ToolError::Failed(format!("Failed to locate {binary}: {e}")))??;
    let sandbox = build_decoder_sandbox(&exe, canonical_input, canonical_work_dir)?;

    let mut cmd = maka_process::Command::new(&exe, canonical_work_dir);
    for arg in args {
        cmd.arg(arg);
    }
    #[cfg(windows)]
    if let Some(backend) = &exec_ctx.backend {
        cmd = cmd
            .with_backend(backend.clone())
            .with_startup_cancellation(cancellation.clone());
    }
    #[cfg(not(windows))]
    let _ = exec_ctx;
    let cmd = cmd
        .sandbox(&sandbox)
        .map_err(|e| ToolError::Failed(format!("Failed to configure {binary} sandbox: {e}")))?;

    let spawned = maka_process::pipe::spawn(cmd).await?;
    let maka_process::pipe::Spawned {
        mut child,
        stdin,
        mut stdout,
        mut stderr,
    } = spawned;
    drop(stdin);

    let read_out = tokio::spawn(async move {
        let mut buf = Vec::new();
        stdout.read_to_end(&mut buf).await.map(|_| buf)
    });
    let read_err = tokio::spawn(async move {
        let mut buf = Vec::new();
        stderr.read_to_end(&mut buf).await.map(|_| buf)
    });

    let status = tokio::select! {
        biased;
        _ = cancellation.cancelled() => {
            let _ = child.terminate().await;
            let _ = child.wait().await;
            read_out.abort();
            read_err.abort();
            return Err(ToolError::Failed("VideoView cancelled".into()));
        }
        status = child.wait() => {
            status.map_err(|e| ToolError::Failed(format!("{binary} execution failed: {e}")))?
        }
    };

    let stdout_bytes = read_out
        .await
        .map_err(|e| ToolError::Failed(format!("{binary} stdout read failed: {e}")))?
        .map_err(|e| ToolError::Failed(format!("{binary} stdout read failed: {e}")))?;
    let stderr_bytes = read_err
        .await
        .map_err(|e| ToolError::Failed(format!("{binary} stderr read failed: {e}")))?
        .map_err(|e| ToolError::Failed(format!("{binary} stderr read failed: {e}")))?;

    Ok(CapturedOutput {
        success: status.success(),
        stdout: stdout_bytes,
        stderr: stderr_bytes,
    })
}

async fn probe_metadata(
    canonical_input: &Path,
    canonical_work_dir: &Path,
    exec_ctx: &LocalExecContext,
    cancellation: &CancellationToken,
) -> Result<VideoMetadata, ToolError> {
    let args = vec![
        "-v".into(),
        "error".into(),
        "-protocol_whitelist".into(),
        "file".into(),
        "-print_format".into(),
        "json".into(),
        "-show_format".into(),
        "-show_streams".into(),
        canonical_input.as_os_str().to_owned(),
    ];
    let out = run_sandboxed_tool(
        "ffprobe",
        args,
        canonical_input,
        canonical_work_dir,
        exec_ctx,
        cancellation,
    )
    .await?;
    if !out.success {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(ToolError::Failed(format!(
            "ffprobe failed to inspect video: {}",
            stderr.trim()
        )));
    }
    let parsed: FfprobeOutput = serde_json::from_slice(&out.stdout)
        .map_err(|err| ToolError::Failed(format!("Failed to parse ffprobe metadata: {err}")))?;

    let video_stream = parsed
        .streams
        .iter()
        .find(|s| s.codec_type.as_deref() == Some("video"));
    let has_audio = parsed
        .streams
        .iter()
        .any(|s| s.codec_type.as_deref() == Some("audio"));

    let duration_seconds = parsed
        .format
        .as_ref()
        .and_then(|f| f.duration.as_deref())
        .and_then(|d| d.parse::<f64>().ok())
        .or_else(|| {
            video_stream
                .and_then(|s| s.duration.as_deref())
                .and_then(|d| d.parse::<f64>().ok())
        })
        .filter(|d| d.is_finite() && *d > 0.0);

    let width = video_stream.and_then(|s| s.width).unwrap_or(0);
    let height = video_stream.and_then(|s| s.height).unwrap_or(0);
    let source_fps = video_stream.and_then(|s| {
        s.avg_frame_rate
            .as_deref()
            .and_then(parse_fraction)
            .or_else(|| s.r_frame_rate.as_deref().and_then(parse_fraction))
    });

    Ok(VideoMetadata {
        duration_seconds,
        width,
        height,
        source_fps,
        has_audio,
    })
}

pub(super) async fn inspect(
    source: &PreparedVideoSource,
    req: &VideoViewRequest,
    exec_ctx: &LocalExecContext,
    cancellation: &CancellationToken,
) -> Result<VideoViewOutput, ToolError> {
    let temp_dir = tempfile::tempdir()
        .map_err(|err| ToolError::Failed(format!("Failed to create video work dir: {err}")))?;
    let canonical_input = maka_sandbox::canonical_policy_path(source.path())
        .map_err(|err| ToolError::Failed(format!("Failed to resolve input video path: {err}")))?;
    let canonical_work_dir = maka_sandbox::canonical_policy_path(temp_dir.path())
        .map_err(|err| ToolError::Failed(format!("Failed to resolve video work dir: {err}")))?;

    let meta = probe_metadata(
        &canonical_input,
        &canonical_work_dir,
        exec_ctx,
        cancellation,
    )
    .await?;

    if !req.want_frames && !req.want_audio {
        return Ok(VideoViewOutput {
            metadata: meta,
            window_seconds: None,
            frames: Vec::new(),
            audio: None,
            audio_status: if req.audio_omitted_for_model {
                "omitted_model_unsupported".into()
            } else {
                "not_requested".into()
            },
            next_cursor: None,
            backend: "local_ffmpeg",
        });
    }

    let base_start = match req.cursor.as_deref() {
        Some(cursor) => parse_cursor(cursor).map_err(ToolError::Failed)?,
        None => req.start.unwrap_or(0.0),
    };

    let known_duration = meta.duration_seconds;
    let req_end = match (known_duration, req.end) {
        (Some(dur), Some(end)) => Some(end.min(dur)),
        (Some(dur), None) => Some(dur),
        (None, Some(end)) => Some(end),
        (None, None) => None,
    };

    if known_duration.is_some_and(|dur| base_start >= dur - TIME_EPSILON_SECS)
        || req_end.is_some_and(|end| base_start >= end - TIME_EPSILON_SECS)
    {
        return Ok(VideoViewOutput {
            metadata: meta,
            window_seconds: Some([base_start, base_start]),
            frames: Vec::new(),
            audio: None,
            audio_status: "out_of_range".into(),
            next_cursor: None,
            backend: "local_ffmpeg",
        });
    }

    let effective_fps = match req.fps {
        Some(fps) => fps,
        None if req.start.is_none() && req.end.is_none() => match known_duration {
            Some(dur) => (OVERVIEW_TARGET_FRAMES / dur).clamp(0.05, 1.0),
            None => 1.0,
        },
        None => 1.0,
    };

    let max_page_secs = if req.want_frames {
        (MAX_FRAMES_PER_PAGE as f64) / effective_fps
    } else {
        MAX_AUDIO_WINDOW_SECS
    };
    let audio_bound = if req.want_audio && meta.has_audio {
        MAX_AUDIO_WINDOW_SECS
    } else {
        f64::INFINITY
    };
    let page_cap = max_page_secs.min(audio_bound);
    let page_duration = match req_end {
        Some(end) => (end - base_start).max(0.0).min(page_cap),
        None => page_cap,
    };
    let page_end = match req_end {
        Some(end) => (base_start + page_duration).min(end),
        None => base_start + page_duration,
    };

    let mut frames = Vec::new();
    if req.want_frames {
        let short_side = req.resolution;
        let scale_expr = format!(
            "scale='if(gte(iw,ih),-2,min(iw,{short_side}))':'if(gte(iw,ih),min(ih,{short_side}),-2)'"
        );
        let vf = format!("fps={effective_fps},{scale_expr}");
        let pattern = canonical_work_dir.join("frame_%04d.png");

        let args = vec![
            "-hide_banner".into(),
            "-loglevel".into(),
            "error".into(),
            "-nostdin".into(),
            "-protocol_whitelist".into(),
            "file".into(),
            "-ss".into(),
            format!("{base_start:.6}").into(),
            "-t".into(),
            format!("{page_duration:.6}").into(),
            "-i".into(),
            canonical_input.as_os_str().to_owned(),
            "-vf".into(),
            vf.into(),
            "-frames:v".into(),
            MAX_FRAMES_PER_PAGE.to_string().into(),
            pattern.into_os_string(),
        ];

        let out = run_sandboxed_tool(
            "ffmpeg",
            args,
            &canonical_input,
            &canonical_work_dir,
            exec_ctx,
            cancellation,
        )
        .await?;
        if !out.success {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return Err(ToolError::Failed(format!(
                "ffmpeg failed to extract video frames: {}",
                stderr.trim()
            )));
        }

        let dir_path = canonical_work_dir.clone();
        let extracted = tokio::task::spawn_blocking(move || -> std::io::Result<Vec<Vec<u8>>> {
            let mut entries: Vec<_> = std::fs::read_dir(&dir_path)?
                .filter_map(|e| e.ok())
                .filter(|e| {
                    e.file_name()
                        .to_str()
                        .is_some_and(|n| n.starts_with("frame_") && n.ends_with(".png"))
                })
                .collect();
            entries.sort_by_key(|e| e.file_name());
            let mut out_frames = Vec::with_capacity(entries.len());
            for entry in entries {
                out_frames.push(std::fs::read(entry.path())?);
            }
            Ok(out_frames)
        })
        .await
        .map_err(|err| ToolError::Failed(format!("Failed to collect frames: {err}")))?
        .map_err(|err| ToolError::Failed(format!("Failed to read extracted frames: {err}")))?;

        for (idx, bytes) in extracted.into_iter().enumerate() {
            let timestamp_seconds = base_start + (idx as f64) / effective_fps;
            frames.push(VideoFrame {
                timestamp_seconds,
                mime_type: "image/png".into(),
                bytes,
            });
        }
    }

    let (audio, audio_status) = if !req.want_audio {
        (
            None,
            if req.audio_omitted_for_model {
                "omitted_model_unsupported".into()
            } else {
                "not_requested".into()
            },
        )
    } else if !meta.has_audio {
        (None, "no_audio_track".into())
    } else {
        let wav_path = canonical_work_dir.join("audio.wav");
        let args = vec![
            "-hide_banner".into(),
            "-loglevel".into(),
            "error".into(),
            "-nostdin".into(),
            "-protocol_whitelist".into(),
            "file".into(),
            "-ss".into(),
            format!("{base_start:.6}").into(),
            "-t".into(),
            format!("{page_duration:.6}").into(),
            "-i".into(),
            canonical_input.as_os_str().to_owned(),
            "-vn".into(),
            "-ac".into(),
            "1".into(),
            "-ar".into(),
            AUDIO_SAMPLE_RATE_HZ.to_string().into(),
            "-f".into(),
            "wav".into(),
            wav_path.clone().into_os_string(),
        ];

        let out = run_sandboxed_tool(
            "ffmpeg",
            args,
            &canonical_input,
            &canonical_work_dir,
            exec_ctx,
            cancellation,
        )
        .await?;
        if !out.success {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return Err(ToolError::Failed(format!(
                "ffmpeg failed to extract video audio: {}",
                stderr.trim()
            )));
        }
        let wav_bytes = tokio::fs::read(&wav_path)
            .await
            .map_err(|err| ToolError::Failed(format!("Failed to read extracted audio: {err}")))?;
        let sample_count = wav_bytes.len().saturating_sub(44) / 2;
        if sample_count == 0 {
            (None, "no_audio_in_window".into())
        } else {
            (
                Some(VideoAudioClip {
                    label: format!(
                        "Audio [{base_start:.2}s, {page_end:.2}s] ({sample_count} samples at {AUDIO_SAMPLE_RATE_HZ} Hz)."
                    ),
                    mime_type: "audio/wav".into(),
                    bytes: wav_bytes,
                }),
                "present".into(),
            )
        }
    };

    let has_more = match req_end {
        Some(end) => {
            if req.want_frames && page_end >= end - TIME_EPSILON_SECS {
                false
            } else if page_end + TIME_EPSILON_SECS < end {
                // Only paginate further if unknown-duration didn't already hit EOF (for known duration, end <= duration).
                if known_duration.is_some() {
                    true
                } else {
                    !frames.is_empty() || audio.is_some()
                }
            } else {
                false
            }
        }
        None => {
            let frames_full = req.want_frames && frames.len() >= MAX_FRAMES_PER_PAGE;
            let audio_full = req.want_audio
                && meta.has_audio
                && audio.as_ref().is_some_and(|clip| {
                    let secs = (clip.bytes.len().saturating_sub(44) as f64)
                        / (2.0 * f64::from(AUDIO_SAMPLE_RATE_HZ));
                    secs >= page_duration - 0.1
                });
            frames_full || audio_full
        }
    };
    let next_cursor = has_more.then(|| encode_cursor(page_end));

    Ok(VideoViewOutput {
        metadata: meta,
        window_seconds: Some([base_start, page_end]),
        frames,
        audio,
        audio_status,
        next_cursor,
        backend: "local_ffmpeg",
    })
}
