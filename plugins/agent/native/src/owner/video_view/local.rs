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
use maka_process::{ProcessOutcome, Termination};
use maka_sandbox::{
    Network, Sandbox,
    filesystem::{Access, Policy, Rule},
};
use serde::Deserialize;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;

const MAX_FRAMES_PER_PAGE: usize = 12;
const OVERVIEW_TARGET_FRAMES: f64 = 8.0;
const MAX_AUDIO_WINDOW_SECS: f64 = 60.0;
const AUDIO_SAMPLE_RATE_HZ: u32 = 24_000;
const LOCAL_CURSOR_PREFIX: &str = "local:v1:";
const TIME_EPSILON_SECS: f64 = 1e-6;
const DECODER_TIMEOUT_MS: u64 = 120_000;
const DECODER_STDOUT_LIMIT_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Default)]
pub(super) struct LocalExecContext {
    #[cfg(windows)]
    pub(super) backend: Option<std::sync::Arc<dyn maka_process::bootstrap::Backend>>,
    #[cfg(windows)]
    pub(super) state_root: Option<PathBuf>,
    #[cfg(windows)]
    pub(super) helper: Option<PathBuf>,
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

fn wav_data_byte_len(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut pos = 12usize;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().ok()?) as usize;
        pos += 8;
        let available = bytes.len().saturating_sub(pos);
        if id == b"data" {
            return Some(size.min(available));
        }
        let step = size.checked_add(size & 1)?;
        pos = pos.checked_add(step)?;
    }
    None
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

#[cfg(windows)]
fn collect_windows_sibling_dlls(executable: &Path, deduplicate_by_identity: bool) -> Vec<PathBuf> {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

    let Some(bin_dir) = executable.parent() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(bin_dir) else {
        return Vec::new();
    };
    let mut candidates = BTreeSet::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("dll"))
        {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink()
            || !meta.is_file()
            || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
        {
            continue;
        }
        if let Ok(canonical) = maka_sandbox::canonical_policy_path(&path) {
            candidates.insert(canonical);
        }
    }
    if !deduplicate_by_identity {
        return candidates.into_iter().collect();
    }
    let mut seen_ids = BTreeSet::<(u64, [u8; 16])>::new();
    let mut dlls = Vec::with_capacity(candidates.len());
    for canonical in candidates {
        let Ok(file) = std::fs::File::open(&canonical) else {
            continue;
        };
        let Ok(id) = maka_sandbox::windows::file_identity(&file) else {
            continue;
        };
        if seen_ids.insert((id.VolumeSerialNumber, id.FileId.Identifier)) {
            dlls.push(canonical);
        }
    }
    dlls
}

fn build_decoder_sandbox(
    executable: &Path,
    canonical_input: &Path,
    canonical_work_dir: &Path,
    exec_ctx: &LocalExecContext,
) -> Result<Sandbox, ToolError> {
    #[cfg(windows)]
    {
        let windows_mxc = maka_sandbox::windows::mxc::is_available()
            && maka_sandbox::windows::mxc::supports_deny_paths();
        return build_decoder_sandbox_windows(
            executable,
            canonical_input,
            canonical_work_dir,
            windows_mxc,
            exec_ctx.state_root.as_deref(),
            exec_ctx.helper.as_deref(),
        );
    }
    #[cfg(not(windows))]
    {
        let _ = exec_ctx;
        build_decoder_sandbox_unix(executable, canonical_input, canonical_work_dir)
    }
}

#[cfg(windows)]
fn build_decoder_sandbox_windows(
    executable: &Path,
    canonical_input: &Path,
    canonical_work_dir: &Path,
    windows_mxc: bool,
    state_root: Option<&Path>,
    helper: Option<&Path>,
) -> Result<Sandbox, ToolError> {
    let account_home = if windows_mxc {
        None
    } else {
        Some(
            maka_sandbox::account_home()
                .and_then(|home| {
                    maka_sandbox::canonical_policy_path(home).map_err(std::io::Error::other)
                })
                .map_err(|e| ToolError::Failed(format!("Failed to resolve user profile: {e}")))?,
        )
    };
    build_decoder_sandbox_windows_with_home(
        executable,
        canonical_input,
        canonical_work_dir,
        windows_mxc,
        state_root,
        helper,
        account_home.as_deref(),
    )
}

#[cfg(windows)]
fn build_decoder_sandbox_windows_with_home(
    executable: &Path,
    canonical_input: &Path,
    canonical_work_dir: &Path,
    windows_mxc: bool,
    state_root: Option<&Path>,
    helper: Option<&Path>,
    account_home: Option<&Path>,
) -> Result<Sandbox, ToolError> {
    let mut rules = Vec::new();
    let default = if windows_mxc {
        let mut read_roots = BTreeSet::<PathBuf>::new();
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
        if let Some(bin_dir) = executable.parent()
            && bin_dir
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("bin"))
            && let Some(prefix) = bin_dir.parent()
        {
            for lib_name in ["lib", "lib64"] {
                let candidate = prefix.join(lib_name);
                if candidate.is_dir()
                    && let Ok(canonical) = maka_sandbox::canonical_policy_path(&candidate)
                {
                    read_roots.insert(canonical);
                }
            }
        }
        for root in read_roots {
            rules.push(Rule::subtree(root, Access::Read));
        }
        Access::Deny
    } else {
        // Windows account isolation requires a read-default policy without deny
        // globs; deny the user profile (disabling ReadGroup in the restricted
        // token), state root, and native task namespace, then grant only the
        // sandbox helper, decoder executable, sibling DLLs, input file, and work directory.
        let account_home = account_home
            .ok_or_else(|| ToolError::Failed("Failed to resolve user profile".into()))?;
        rules.push(Rule::subtree(account_home.to_path_buf(), Access::Deny));

        if let Some(root) = state_root
            && root.exists()
        {
            let canonical_root = maka_sandbox::canonical_policy_path(root).map_err(|e| {
                ToolError::Failed(format!("Failed to resolve state root path: {e}"))
            })?;
            rules.push(Rule::subtree(canonical_root, Access::Deny));
        }
        let namespace = maka_sandbox::native_task_namespace().map_err(|e| {
            ToolError::Failed(format!("Failed to resolve native task namespace: {e}"))
        })?;
        if namespace.exists() {
            let canonical_ns = maka_sandbox::canonical_policy_path(&namespace).map_err(|e| {
                ToolError::Failed(format!("Failed to resolve native task namespace: {e}"))
            })?;
            rules.push(Rule::subtree(canonical_ns, Access::Deny));
        }
        if let Some(helper) = helper {
            let canonical_helper = maka_sandbox::canonical_policy_path(helper).map_err(|e| {
                ToolError::Failed(format!("Failed to resolve sandbox helper path: {e}"))
            })?;
            rules.push(Rule::exact(canonical_helper, Access::Read));
        }
        Access::Read
    };

    // Hazard: never grant the parent of a bin directory wholesale (e.g. ~/bin/ffmpeg
    // would expose HOME); grant only the executable and regular sibling DLLs needed
    // by shared Windows FFmpeg builds (WinGet, Scoop, Chocolatey, Gyan.dev).
    rules.push(Rule::exact(executable.to_path_buf(), Access::Read));
    for dll in collect_windows_sibling_dlls(executable, !windows_mxc) {
        rules.push(Rule::exact(dll, Access::Read));
    }
    rules.push(Rule::exact(canonical_input.to_path_buf(), Access::Read));
    rules.push(Rule::subtree(
        canonical_work_dir.to_path_buf(),
        Access::Write,
    ));

    Ok(Sandbox::Managed {
        filesystem: Policy {
            default,
            rules,
            deny_globs: Vec::new(),
        },
        network: Network::Denied,
    })
}

#[cfg(not(windows))]
fn build_decoder_sandbox_unix(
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

    for dir in system_dirs {
        let path = Path::new(dir);
        if path.exists()
            && let Ok(canonical) = maka_sandbox::canonical_policy_path(path)
        {
            read_roots.insert(canonical);
        }
    }

    // Hazard: never grant the parent of a bin directory wholesale (e.g. ~/bin/ffmpeg would expose HOME);
    // grant only the executable itself plus sibling lib/lib64 directories when they exist.
    if let Some(bin_dir) = executable.parent()
        && bin_dir.file_name().is_some_and(|n| n == "bin")
        && let Some(prefix) = bin_dir.parent()
    {
        for lib_name in ["lib", "lib64"] {
            let candidate = prefix.join(lib_name);
            if candidate.is_dir()
                && let Ok(canonical) = maka_sandbox::canonical_policy_path(&candidate)
            {
                read_roots.insert(canonical);
            }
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
    rules.push(Rule::exact(executable.to_path_buf(), Access::Read));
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
    stdout: String,
    stderr: String,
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
    let input_for_sandbox = canonical_input.to_path_buf();
    let work_dir_for_sandbox = canonical_work_dir.to_path_buf();
    let sandbox_ctx = exec_ctx.clone();
    let (exe, sandbox) = tokio::task::spawn_blocking(move || {
        let exe = resolve_binary_on_path(binary)?;
        let sandbox = build_decoder_sandbox(
            &exe,
            &input_for_sandbox,
            &work_dir_for_sandbox,
            &sandbox_ctx,
        )?;
        Ok::<_, ToolError>((exe, sandbox))
    })
    .await
    .map_err(|e| ToolError::Failed(format!("Failed to prepare {binary} sandbox: {e}")))??;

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

    let captured = cmd
        .run_with_input(
            Vec::new(),
            DECODER_STDOUT_LIMIT_BYTES,
            DECODER_TIMEOUT_MS,
            cancellation.clone(),
        )
        .await?;

    match captured.outcome {
        ProcessOutcome::Exited(status) => Ok(CapturedOutput {
            success: status.success(),
            stdout: captured.stdout,
            stderr: captured.stderr,
        }),
        ProcessOutcome::Interrupted {
            reason: Termination::Cancelled,
            ..
        } => Err(ToolError::Failed("VideoView cancelled".into())),
        ProcessOutcome::Interrupted {
            reason: Termination::Timeout,
            ..
        } => Err(ToolError::Failed(format!("{binary} timed out"))),
    }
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
        return Err(ToolError::Failed(format!(
            "ffprobe failed to inspect video: {}",
            out.stderr.trim()
        )));
    }
    let parsed: FfprobeOutput = serde_json::from_str(&out.stdout)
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
            return Err(ToolError::Failed(format!(
                "ffmpeg failed to extract video frames: {}",
                out.stderr.trim()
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

    let mut extracted_audio_secs = 0.0f64;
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
            return Err(ToolError::Failed(format!(
                "ffmpeg failed to extract video audio: {}",
                out.stderr.trim()
            )));
        }
        let wav_bytes = tokio::fs::read(&wav_path)
            .await
            .map_err(|err| ToolError::Failed(format!("Failed to read extracted audio: {err}")))?;
        let data_bytes = wav_data_byte_len(&wav_bytes).unwrap_or(0);
        let sample_count = data_bytes / 2;
        extracted_audio_secs = (sample_count as f64) / f64::from(AUDIO_SAMPLE_RATE_HZ);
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
            if page_end + TIME_EPSILON_SECS < end {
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
            let expected_frames =
                ((page_duration * effective_fps).floor() as usize).clamp(1, MAX_FRAMES_PER_PAGE);
            let frames_reached_window = req.want_frames && frames.len() >= expected_frames;
            let audio_reached_window =
                req.want_audio && meta.has_audio && extracted_audio_secs >= page_duration - 0.1;
            frames_reached_window || audio_reached_window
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

#[cfg(all(test, windows))]
mod windows_sandbox_tests {
    use super::*;

    #[test]
    fn windows_decoder_sandbox_supports_account_fallback_and_shared_ffmpeg_dlls() {
        let dir = tempfile::tempdir().unwrap();
        let root = maka_sandbox::canonical_policy_path(dir.path()).unwrap();
        let home = root.join("home");
        let bin = home.join("bin");
        let work = home.join("work");
        let state = root.join("state");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&state).unwrap();

        let exe = bin.join("ffmpeg.exe");
        let dll = bin.join("avcodec-61.dll");
        let dll_hardlink = bin.join("avcodec-alias.dll");
        let unrelated = bin.join("secret.txt");
        let input = home.join("clip.mp4");
        let helper_dir = home
            .join("AppData")
            .join("Local")
            .join("Programs")
            .join("Maka");
        let helper = helper_dir.join("maka.exe");
        let helper_sibling = helper_dir.join("config.json");
        std::fs::create_dir_all(&helper_dir).unwrap();
        std::fs::write(&exe, b"exe").unwrap();
        std::fs::write(&dll, b"dll").unwrap();
        std::fs::hard_link(&dll, &dll_hardlink).unwrap();
        std::fs::write(&unrelated, b"secret").unwrap();
        std::fs::write(&input, b"mp4").unwrap();
        std::fs::write(&helper, b"helper").unwrap();
        std::fs::write(&helper_sibling, b"config").unwrap();

        let account_home =
            maka_sandbox::canonical_policy_path(maka_sandbox::account_home().unwrap()).unwrap();
        let home_secret = account_home.join(".maka").join("secrets.txt");

        // 1. Standard Windows account sandbox fallback (no MXC): read-default, no deny globs,
        // denies user profile + standalone sibling state root, grants exact helper + exe
        // + deduplicated sibling DLLs + input + work dir.
        let Sandbox::Managed {
            filesystem: acct_policy,
            network: acct_net,
        } = build_decoder_sandbox_windows_with_home(
            &exe,
            &input,
            &work,
            false,
            Some(&state),
            Some(&helper),
            Some(&home),
        )
        .unwrap()
        else {
            panic!("expected managed sandbox");
        };
        assert_eq!(acct_net, Network::Denied);
        assert_eq!(acct_policy.default, Access::Read);
        assert!(acct_policy.deny_globs.is_empty());

        let compiled = acct_policy.compile().unwrap();
        assert_eq!(compiled.access(&helper), Access::Read);
        assert_eq!(compiled.access(&helper_sibling), Access::Deny);
        assert_eq!(compiled.access(&exe), Access::Read);
        assert_eq!(compiled.access(&dll), Access::Read);
        assert_eq!(compiled.access(&unrelated), Access::Deny);
        assert_eq!(compiled.access(&input), Access::Read);
        assert_eq!(compiled.access(&work), Access::Write);
        assert_eq!(
            compiled.access(&home.join(".maka").join("secrets.txt")),
            Access::Deny
        );
        // `state` is outside simulated `home`, verifying the standalone `state_root` deny rule.
        assert_eq!(compiled.access(&root.join("outside.txt")), Access::Read);
        assert_eq!(compiled.access(&state.join("db.sqlite")), Access::Deny);

        // Hardlinked sibling DLLs are deduplicated by file identity in account-sandbox mode.
        assert_eq!(collect_windows_sibling_dlls(&exe, true).len(), 1);
        assert_eq!(collect_windows_sibling_dlls(&exe, false).len(), 2);

        // Real account_home wrapper also compiles cleanly and denies real user profile files.
        let Sandbox::Managed {
            filesystem: real_acct_policy,
            ..
        } = build_decoder_sandbox_windows(&exe, &input, &work, false, Some(&state), Some(&helper))
            .unwrap()
        else {
            panic!("expected managed sandbox");
        };
        let compiled_real = real_acct_policy.compile().unwrap();
        assert_eq!(compiled_real.access(&helper), Access::Read);
        assert_eq!(compiled_real.access(&home_secret), Access::Deny);

        // 2. MXC mode: deny-default, still grants exact sibling DLLs while denying non-DLL files in bin/.
        let Sandbox::Managed {
            filesystem: mxc_policy,
            network: mxc_net,
        } = build_decoder_sandbox_windows(&exe, &input, &work, true, Some(&state), Some(&helper))
            .unwrap()
        else {
            panic!("expected managed sandbox");
        };
        assert_eq!(mxc_net, Network::Denied);
        assert_eq!(mxc_policy.default, Access::Deny);

        let compiled_mxc = mxc_policy.compile().unwrap();
        assert_eq!(compiled_mxc.access(&exe), Access::Read);
        assert_eq!(compiled_mxc.access(&dll), Access::Read);
        assert_eq!(compiled_mxc.access(&dll_hardlink), Access::Read);
        assert_eq!(compiled_mxc.access(&unrelated), Access::Deny);
        assert_eq!(compiled_mxc.access(&input), Access::Read);
        assert_eq!(compiled_mxc.access(&work), Access::Write);
    }
}
