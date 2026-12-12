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
use serde::Deserialize;
use std::path::Path;
use std::process::Stdio;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

const MAX_FRAMES_PER_PAGE: usize = 12;
const OVERVIEW_TARGET_FRAMES: f64 = 8.0;
const MAX_AUDIO_WINDOW_SECS: f64 = 120.0;
const AUDIO_SAMPLE_RATE_HZ: u32 = 24_000;

#[derive(Deserialize)]
struct FfprobeOutput {
    #[serde(default)]
    streams: Vec<FfprobeStream>,
    format: Option<FfprobeFormat>,
}

#[derive(Deserialize)]
struct FfprobeStream {
    codec_type: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    avg_frame_rate: Option<String>,
    r_frame_rate: Option<String>,
    duration: Option<String>,
}

#[derive(Deserialize)]
struct FfprobeFormat {
    duration: Option<String>,
}

fn parse_fraction(raw: &str) -> Option<f64> {
    let (num, den) = raw.split_once('/')?;
    let n: f64 = num.trim().parse().ok()?;
    let d: f64 = den.trim().parse().ok()?;
    if d > 0.0 && n > 0.0 {
        let v = n / d;
        v.is_finite().then_some(v)
    } else {
        None
    }
}

pub(super) fn parse_cursor(cursor: &str) -> Result<f64, String> {
    let rest = cursor
        .trim()
        .strip_prefix("v1:")
        .ok_or_else(|| "invalid VideoView cursor".to_owned())?;
    let ms: u64 = rest
        .parse()
        .map_err(|_| "invalid VideoView cursor timestamp".to_owned())?;
    Ok(ms as f64 / 1000.0)
}

fn encode_cursor(next_start_secs: f64) -> String {
    let ms = (next_start_secs.max(0.0) * 1000.0).round() as u64;
    format!("v1:{ms}")
}

async fn run_command(
    mut cmd: Command,
    binary_label: &str,
    cancellation: &CancellationToken,
) -> Result<std::process::Output, ToolError> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = cmd.spawn().map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            ToolError::Failed(format!(
                "Local video inspection requires `{binary_label}` on PATH (install ffmpeg to inspect local videos)."
            ))
        } else {
            ToolError::Failed(format!("Failed to start {binary_label}: {err}"))
        }
    })?;
    tokio::select! {
        biased;
        _ = cancellation.cancelled() => Err(ToolError::Failed("VideoView cancelled".into())),
        output = child.wait_with_output() => {
            output.map_err(|err| ToolError::Failed(format!("{binary_label} execution failed: {err}")))
        }
    }
}

async fn probe_metadata(
    path: &Path,
    cancellation: &CancellationToken,
) -> Result<VideoMetadata, ToolError> {
    let mut cmd = Command::new("ffprobe");
    cmd.args([
        "-v",
        "quiet",
        "-print_format",
        "json",
        "-show_format",
        "-show_streams",
    ])
    .arg(path);
    let out = run_command(cmd, "ffprobe", cancellation).await?;
    if !out.status.success() {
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
        .filter(|d| d.is_finite() && *d >= 0.0)
        .unwrap_or(0.0);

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
    cancellation: &CancellationToken,
) -> Result<VideoViewOutput, ToolError> {
    let path = source.path();
    let meta = probe_metadata(path, cancellation).await?;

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

    let duration = meta.duration_seconds;
    let base_start = match req.cursor.as_deref() {
        Some(cursor) => parse_cursor(cursor).map_err(ToolError::Failed)?,
        None => req.start.unwrap_or(0.0),
    };
    let req_end = req
        .end
        .map(|e| if duration > 0.0 { e.min(duration) } else { e })
        .unwrap_or(duration);

    if duration > 0.0 && base_start >= duration {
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

    let window_total = (req_end - base_start).max(0.0);
    let effective_fps = match req.fps {
        Some(fps) => fps,
        None if req.start.is_none() && req.end.is_none() && req.cursor.is_none() => {
            if window_total > 0.0 {
                (OVERVIEW_TARGET_FRAMES / window_total).clamp(0.05, 1.0)
            } else {
                1.0
            }
        }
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
    let page_duration = if window_total > 0.0 {
        window_total.min(max_page_secs).min(audio_bound)
    } else {
        1.0
    };
    let page_end = if window_total > 0.0 {
        (base_start + page_duration).min(req_end)
    } else {
        base_start + page_duration
    };
    let has_more = window_total > 0.0 && page_end + 0.05 < req_end;
    let next_cursor = has_more.then(|| encode_cursor(page_end));

    let temp_dir = tempfile::tempdir()
        .map_err(|err| ToolError::Failed(format!("Failed to create video work dir: {err}")))?;

    let mut frames = Vec::new();
    if req.want_frames {
        let short_side = req.resolution;
        let scale_expr = format!(
            "scale='if(gte(iw,ih),-2,min(iw,{short_side}))':'if(gte(iw,ih),min(ih,{short_side}),-2)'"
        );
        let vf = format!("fps={effective_fps},{scale_expr}");
        let pattern = temp_dir.path().join("frame_%04d.png");

        let mut cmd = Command::new("ffmpeg");
        cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin"])
            .args(["-ss", &format!("{base_start:.6}")])
            .args(["-t", &format!("{page_duration:.6}")])
            .arg("-i")
            .arg(path)
            .args(["-vf", &vf])
            .args(["-frames:v", &MAX_FRAMES_PER_PAGE.to_string()])
            .arg(&pattern);

        let out = run_command(cmd, "ffmpeg", cancellation).await?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return Err(ToolError::Failed(format!(
                "ffmpeg failed to extract video frames: {}",
                stderr.trim()
            )));
        }

        let dir_path = temp_dir.path().to_path_buf();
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
        let wav_path = temp_dir.path().join("audio.wav");
        let mut cmd = Command::new("ffmpeg");
        cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin"])
            .args(["-ss", &format!("{base_start:.6}")])
            .args(["-t", &format!("{page_duration:.6}")])
            .arg("-i")
            .arg(path)
            .args([
                "-vn",
                "-ac",
                "1",
                "-ar",
                &AUDIO_SAMPLE_RATE_HZ.to_string(),
                "-f",
                "wav",
            ])
            .arg(&wav_path);

        let out = run_command(cmd, "ffmpeg", cancellation).await?;
        if !out.status.success() {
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
    };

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
