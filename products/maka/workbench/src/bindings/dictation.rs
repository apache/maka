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

mod recording;
use recording::Recording;

use super::{ApplicationClient, Client, Owner, execute};
use base64::{Engine as _, engine::general_purpose::STANDARD};
#[cfg(any(target_os = "macos", windows))]
use maka_settings_native::dictation::assets::default_voice_assets_dir;
#[cfg(any(target_os = "macos", windows, test))]
use maka_settings_native::dictation::{
    assets::{VoiceAssetManager, WHISPER_BASE_INT8_MODEL_ID},
    local_asr::{
        LocalAsrBackendKind, LocalAsrRegistry, LocalWhisperEngine, WhisperAssetPaths,
        inspect_local_asr_readiness, qwen3_asr_model_display_label,
        resolve_whisper_asset_paths_for_model, resolve_whisper_asset_paths_for_model_checked,
        whisper_model_display_label,
    },
    pipeline::StreamingPipelineConfig,
    qwen3_asr::{
        Qwen3AsrAssetPaths, Qwen3AsrEngine, resolve_qwen3_asset_paths_for_model,
        resolve_qwen3_asset_paths_for_model_checked,
    },
    silero_vad::VadSelectionPolicy,
    streaming::{
        AudioChunk, AudioFormat, VOICE_SAMPLE_RATE_HZ, VoiceEngine, VoiceEngineCapabilities,
        VoiceSession, VoiceSessionConfig,
    },
};
use maka_settings_native::dictation::{
    pipeline::{
        SequencedVoiceEvent, StreamingEventReceiver, StreamingVoiceCoordinator,
        StreamingVoiceEvent, VoiceCancellationHandle,
    },
    silero_vad::VadBackendKind,
    streaming::{TranscriptEvent, VoiceBackendTier, VoiceError},
    vad::EndpointReason,
};
use nsh_core::prelude::*;
#[cfg(target_os = "macos")]
use std::ffi::{CStr, c_char, c_void};
#[cfg(any(target_os = "macos", windows, test))]
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
#[cfg(any(target_os = "macos", windows, test))]
use std::time::SystemTime;
#[cfg(any(target_os = "macos", windows, test))]
use tokio::sync::mpsc;
#[cfg(target_os = "macos")]
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

#[cfg(any(target_os = "macos", windows))]
const PCM_CHANNEL_CAPACITY: usize = 1024;
/// Coalesce queued mic chunks up to 10 seconds (AudioChunk ceiling) so backlogs drain in one shot.
#[cfg(any(target_os = "macos", windows, test))]
const MAX_COALESCED_SAMPLES: usize = (VOICE_SAMPLE_RATE_HZ as usize) * 10;

#[cfg(any(target_os = "macos", windows, test))]
fn try_send_pcm_chunk(tx: &mpsc::Sender<Vec<i16>>, dropped: &AtomicBool, chunk: Vec<i16>) {
    if matches!(tx.try_send(chunk), Err(mpsc::error::TrySendError::Full(_))) {
        dropped.store(true, Ordering::Release);
    }
}

#[cfg(target_os = "macos")]
type Key = Result<String, String>;
#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn maka_has_dictation_key() -> bool;
    fn maka_dictation_prepare(
        model_connection: bool,
        quick_launcher: bool,
        context: *mut c_void,
        done: extern "C" fn(*mut c_void, *const c_char, *const c_char),
    );
}

#[cfg(target_os = "macos")]
extern "C" fn captured(context: *mut c_void, key: *const c_char, error: *const c_char) {
    // SAFETY: preparation calls back exactly once with either a borrowed error or a key.
    unsafe {
        let sender = Box::from_raw(context.cast::<oneshot::Sender<Key>>());
        let string = |p| CStr::from_ptr(p).to_string_lossy().into_owned();
        let _ = sender.send(if !error.is_null() {
            Err(string(error))
        } else {
            Ok(string(key))
        });
    }
}

#[cfg(any(target_os = "macos", windows, test))]
#[derive(Clone, Debug, PartialEq, Eq)]
struct FileStamp {
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    dev_ino: (u64, u64),
}

#[cfg(any(target_os = "macos", windows, test))]
impl FileStamp {
    fn of(path: &Path) -> Result<Self, String> {
        let meta = std::fs::metadata(path).map_err(|err| err.to_string())?;
        #[cfg(unix)]
        let dev_ino = {
            use std::os::unix::fs::MetadataExt;
            (meta.dev(), meta.ino())
        };
        Ok(Self {
            path: path.to_path_buf(),
            len: meta.len(),
            modified: meta.modified().ok(),
            #[cfg(unix)]
            dev_ino,
        })
    }
}

#[cfg(any(target_os = "macos", windows, test))]
#[derive(Clone, Debug, PartialEq, Eq)]
enum LocalEngineFingerprint {
    Whisper {
        model_id: String,
        encoder: FileStamp,
        decoder: FileStamp,
        tokens: FileStamp,
        ort_dylib: FileStamp,
    },
    Qwen3 {
        model_id: String,
        config: FileStamp,
        vocab: FileStamp,
        merges: FileStamp,
        q8_gguf: FileStamp,
    },
}

#[cfg(any(target_os = "macos", windows, test))]
impl LocalEngineFingerprint {
    fn of_whisper(model_id: &str, paths: &WhisperAssetPaths) -> Result<Self, String> {
        Ok(Self::Whisper {
            model_id: model_id.to_owned(),
            encoder: FileStamp::of(&paths.encoder_path)?,
            decoder: FileStamp::of(&paths.decoder_path)?,
            tokens: FileStamp::of(&paths.tokens_path)?,
            ort_dylib: FileStamp::of(&paths.ort_dylib_path)?,
        })
    }

    fn of_qwen3(model_id: &str, paths: &Qwen3AsrAssetPaths) -> Result<Self, String> {
        Ok(Self::Qwen3 {
            model_id: model_id.to_owned(),
            config: FileStamp::of(&paths.config_path)?,
            vocab: FileStamp::of(&paths.vocab_path)?,
            merges: FileStamp::of(&paths.merges_path)?,
            q8_gguf: FileStamp::of(&paths.q8_gguf_path)?,
        })
    }

    fn model_id(&self) -> &str {
        match self {
            Self::Whisper { model_id, .. } | Self::Qwen3 { model_id, .. } => model_id.as_str(),
        }
    }
}

#[cfg(any(target_os = "macos", windows, test))]
#[derive(Clone)]
enum CachedVoiceEngine {
    OnnxWhisper(LocalWhisperEngine),
    CandleQwen3(Qwen3AsrEngine),
}

#[cfg(any(target_os = "macos", windows, test))]
impl CachedVoiceEngine {
    fn is_healthy(&self) -> bool {
        match self {
            Self::OnnxWhisper(_) => true,
            Self::CandleQwen3(engine) => engine.is_healthy(),
        }
    }

    fn retire_on_evict(&self) {
        if let Self::CandleQwen3(engine) = self {
            engine.shutdown();
        }
    }

    async fn retire_on_evict_and_wait(&self) {
        if let Self::CandleQwen3(engine) = self {
            engine.shutdown_and_wait().await;
        }
    }
}

#[cfg(any(target_os = "macos", windows, test))]
impl VoiceEngine for CachedVoiceEngine {
    fn engine_id(&self) -> &str {
        match self {
            Self::OnnxWhisper(engine) => engine.engine_id(),
            Self::CandleQwen3(engine) => engine.engine_id(),
        }
    }

    fn capabilities(&self) -> VoiceEngineCapabilities {
        match self {
            Self::OnnxWhisper(engine) => engine.capabilities(),
            Self::CandleQwen3(engine) => engine.capabilities(),
        }
    }

    fn start_session(
        &self,
        config: VoiceSessionConfig,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<Box<dyn VoiceSession>, VoiceError>> + Send + '_,
        >,
    > {
        match self {
            Self::OnnxWhisper(engine) => engine.start_session(config),
            Self::CandleQwen3(engine) => engine.start_session(config),
        }
    }
}

#[cfg(any(target_os = "macos", windows, test))]
struct CachedLocalEngine {
    fingerprint: LocalEngineFingerprint,
    engine: CachedVoiceEngine,
}

#[cfg(any(target_os = "macos", windows, test))]
fn take_evicted_cache_if_not(
    cache: &Mutex<Option<CachedLocalEngine>>,
    keep_model_id: Option<&str>,
) -> Option<CachedLocalEngine> {
    let mut guard = cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard
        .as_ref()
        .is_some_and(|cached| keep_model_id != Some(cached.fingerprint.model_id()))
    {
        guard.take()
    } else {
        None
    }
}

#[cfg(any(target_os = "macos", windows, test))]
fn evict_cache_if_not(cache: &Mutex<Option<CachedLocalEngine>>, keep_model_id: Option<&str>) {
    if let Some(entry) = take_evicted_cache_if_not(cache, keep_model_id) {
        entry.engine.retire_on_evict();
    }
}

#[cfg(any(target_os = "macos", windows, test))]
async fn evict_cache_if_not_and_wait(
    cache: &Mutex<Option<CachedLocalEngine>>,
    keep_model_id: Option<&str>,
) {
    if let Some(entry) = take_evicted_cache_if_not(cache, keep_model_id) {
        entry.engine.retire_on_evict_and_wait().await;
    }
}

#[cfg(any(target_os = "macos", windows))]
fn local_engine_cache() -> &'static Mutex<Option<CachedLocalEngine>> {
    static CACHE: OnceLock<Mutex<Option<CachedLocalEngine>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

#[cfg(any(target_os = "macos", windows, test))]
#[derive(Clone, Debug, PartialEq, Eq)]
struct LocalNativeRequest {
    model_id: String,
    language: Option<String>,
}

#[cfg(any(target_os = "macos", windows, test))]
fn parse_local_native_request(
    connection: Option<&serde_json::Value>,
) -> Option<LocalNativeRequest> {
    let conn = connection?;
    if conn.get("localNative").and_then(serde_json::Value::as_bool) != Some(true) {
        return None;
    }
    let model_id = conn
        .get("modelId")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(WHISPER_BASE_INT8_MODEL_ID)
        .to_owned();
    let language = conn
        .get("language")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Some(LocalNativeRequest { model_id, language })
}

#[cfg(test)]
fn resolve_cached_local_engine_with_verifiers<VW, VQ>(
    manager: VoiceAssetManager,
    model_id: &str,
    cache: &Mutex<Option<CachedLocalEngine>>,
    verify_whisper: VW,
    verify_qwen3: VQ,
) -> Result<(VoiceAssetManager, CachedVoiceEngine), String>
where
    VW: FnMut(&VoiceAssetManager, &str) -> Result<WhisperAssetPaths, String>,
    VQ: FnMut(&VoiceAssetManager, &str) -> Result<Qwen3AsrAssetPaths, String>,
{
    let (mgr, engine, displaced) =
        resolve_cached_local_engine_inner(manager, model_id, cache, verify_whisper, verify_qwen3)?;
    if let Some(old) = displaced {
        old.retire_on_evict();
    }
    Ok((mgr, engine))
}

#[cfg(any(target_os = "macos", windows, test))]
fn resolve_cached_local_engine_inner<VW, VQ>(
    manager: VoiceAssetManager,
    model_id: &str,
    cache: &Mutex<Option<CachedLocalEngine>>,
    mut verify_whisper: VW,
    mut verify_qwen3: VQ,
) -> Result<
    (
        VoiceAssetManager,
        CachedVoiceEngine,
        Option<CachedVoiceEngine>,
    ),
    String,
>
where
    VW: FnMut(&VoiceAssetManager, &str) -> Result<WhisperAssetPaths, String>,
    VQ: FnMut(&VoiceAssetManager, &str) -> Result<Qwen3AsrAssetPaths, String>,
{
    let registry = LocalAsrRegistry::builtin();
    let Some(descriptor) = registry.get(model_id) else {
        return Err(format!("Unsupported local voice model '{model_id}'"));
    };
    let backend = descriptor.backend;
    let model_label = match backend {
        LocalAsrBackendKind::CandleQwen3 => qwen3_asr_model_display_label(model_id),
        LocalAsrBackendKind::OnnxWhisper => whisper_model_display_label(model_id),
    };

    let readiness = inspect_local_asr_readiness(Some(&manager), Some(model_id), false);
    if !readiness.ready {
        evict_cache_if_not(cache, None);
        let message = match readiness.blocked_reason.as_deref() {
            Some("local_assets_not_installed") => format!(
                "Local voice model is not installed. Download {model_label} in Dictation settings."
            ),
            Some("local_assets_corrupted") => format!(
                "Local voice model failed integrity verification. Reinstall {model_label} in Dictation settings."
            ),
            Some("local_runtime_missing") => {
                "ONNX Runtime library is not installed. Install ONNX Runtime or set ORT_DYLIB_PATH to use on-device dictation."
                    .to_owned()
            }
            _ => readiness
                .detail
                .unwrap_or_else(|| "Local voice transcription is not ready".to_owned()),
        };
        return Err(message);
    }

    match backend {
        LocalAsrBackendKind::OnnxWhisper => {
            // Fast path: stat-only metadata check (0 Whisper weight SHA-256 reads) against the resident cache.
            let fast_paths =
                resolve_whisper_asset_paths_for_model_checked(&manager, model_id, false)
                    .map_err(|err| err.to_string())?;
            let fast_fingerprint = LocalEngineFingerprint::of_whisper(model_id, &fast_paths)?;
            {
                let guard = cache
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if let Some(cached) = guard.as_ref()
                    && cached.fingerprint == fast_fingerprint
                    && cached.engine.is_healthy()
                {
                    return Ok((manager, cached.engine.clone(), None));
                }
            }

            // Cold load or file change: run full SHA-256 verification exactly once (outside the lock)
            // and hand the verified paths directly to the worker so it never re-hashes on first decode.
            let verified_paths = match verify_whisper(&manager, model_id) {
                Ok(paths) => paths,
                Err(err) => {
                    evict_cache_if_not(cache, None);
                    return Err(err);
                }
            };
            let verified_fingerprint =
                LocalEngineFingerprint::of_whisper(model_id, &verified_paths)?;

            let engine = CachedVoiceEngine::OnnxWhisper(LocalWhisperEngine::from_verified_paths(
                model_id.to_owned(),
                verified_paths,
            ));
            let replaced = {
                let mut guard = cache
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                guard.replace(CachedLocalEngine {
                    fingerprint: verified_fingerprint,
                    engine: engine.clone(),
                })
            };
            Ok((manager, engine, replaced.map(|old| old.engine)))
        }
        LocalAsrBackendKind::CandleQwen3 => {
            // Fast path: stat-only metadata check (0 GGUF/tokenizer SHA-256 reads) against resident cache.
            let fast_paths = resolve_qwen3_asset_paths_for_model_checked(&manager, model_id, false)
                .map_err(|err| err.to_string())?;
            let fast_fingerprint = LocalEngineFingerprint::of_qwen3(model_id, &fast_paths)?;
            {
                let guard = cache
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if let Some(cached) = guard.as_ref()
                    && cached.fingerprint == fast_fingerprint
                    && cached.engine.is_healthy()
                {
                    return Ok((manager, cached.engine.clone(), None));
                }
            }

            // Cold load or file change: verify SHA-256 digests once outside the cache lock.
            let verified_paths = match verify_qwen3(&manager, model_id) {
                Ok(paths) => paths,
                Err(err) => {
                    evict_cache_if_not(cache, None);
                    return Err(err);
                }
            };
            let verified_fingerprint = LocalEngineFingerprint::of_qwen3(model_id, &verified_paths)?;

            let engine = CachedVoiceEngine::CandleQwen3(Qwen3AsrEngine::from_paths_for_model(
                model_id,
                verified_paths,
            ));
            let replaced = {
                let mut guard = cache
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                guard.replace(CachedLocalEngine {
                    fingerprint: verified_fingerprint,
                    engine: engine.clone(),
                })
            };
            Ok((manager, engine, replaced.map(|old| old.engine)))
        }
    }
}

#[cfg(test)]
fn resolve_cached_local_engine_with_verifier<V>(
    manager: VoiceAssetManager,
    model_id: &str,
    cache: &Mutex<Option<CachedLocalEngine>>,
    verify_paths: V,
) -> Result<(VoiceAssetManager, CachedVoiceEngine), String>
where
    V: FnMut(&VoiceAssetManager, &str) -> Result<WhisperAssetPaths, String>,
{
    resolve_cached_local_engine_with_verifiers(manager, model_id, cache, verify_paths, |mgr, id| {
        resolve_qwen3_asset_paths_for_model(mgr, id).map_err(|err| err.to_string())
    })
}

#[cfg(any(target_os = "macos", windows))]
async fn resolve_cached_local_engine(
    model_id: String,
) -> Result<(VoiceAssetManager, CachedVoiceEngine), String> {
    if LocalAsrRegistry::builtin().get(&model_id).is_none() {
        return Err(format!("Unsupported local voice model '{model_id}'"));
    }
    // Synchronously release any different cached tier before verifying/loading the new one
    // so unified memory never hosts two large Qwen3-ASR weights concurrently.
    evict_cache_if_not_and_wait(local_engine_cache(), Some(&model_id)).await;
    let (manager, engine, displaced) = tokio::task::spawn_blocking(move || {
        let root_dir = default_voice_assets_dir()
            .ok_or_else(|| "Unable to determine local voice assets directory".to_owned())?;
        let manager = VoiceAssetManager::for_local_reads(root_dir);
        resolve_cached_local_engine_inner(
            manager,
            &model_id,
            local_engine_cache(),
            |mgr, id| resolve_whisper_asset_paths_for_model(mgr, id).map_err(|err| err.to_string()),
            |mgr, id| resolve_qwen3_asset_paths_for_model(mgr, id).map_err(|err| err.to_string()),
        )
    })
    .await
    .map_err(|_| "Local voice engine initialization task panicked".to_owned())??;
    if let Some(old) = displaced {
        old.retire_on_evict_and_wait().await;
    }
    Ok((manager, engine))
}

#[cfg(any(target_os = "macos", windows, test))]
async fn transcribe_local_qwen3_wav_in_process<F, Fut>(
    local_req: &LocalNativeRequest,
    wav: Vec<u8>,
    cancelled: CancellationToken,
    resolve_engine: F,
) -> Result<String, String>
where
    F: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = Result<(VoiceAssetManager, CachedVoiceEngine), String>>,
{
    let (_, engine) = resolve_engine(local_req.model_id.clone()).await?;
    match engine {
        CachedVoiceEngine::CandleQwen3(qwen3) => qwen3
            .transcribe_wav(wav, local_req.language.clone(), cancelled)
            .await
            .map_err(|err| match err {
                VoiceError::SessionCancelled => "Dictation cancelled".into(),
                VoiceError::EmptyAudio => "dictation.error.no_audio_recorded".into(),
                other => other.to_string(),
            }),
        CachedVoiceEngine::OnnxWhisper(_) => Err(format!(
            "Expected CandleQwen3 engine for '{}'",
            local_req.model_id
        )),
    }
}

struct PcmPumpOutcome {
    coordinator: StreamingVoiceCoordinator,
    pushed_samples: usize,
    fatal_error: Option<String>,
}

#[cfg(any(target_os = "macos", windows, test))]
async fn run_pcm_pump(
    mut pcm_rx: mpsc::Receiver<Vec<i16>>,
    mut coordinator: StreamingVoiceCoordinator,
    cancelled: CancellationToken,
    dropped_pcm: Arc<AtomicBool>,
) -> PcmPumpOutcome {
    let mut pushed_samples = 0usize;
    let mut fatal_error: Option<String> = None;

    loop {
        if dropped_pcm.load(Ordering::Acquire) {
            let _ = coordinator.cancel().await;
            break;
        }

        let first = tokio::select! {
            biased;
            _ = cancelled.cancelled() => {
                let _ = coordinator.cancel().await;
                break;
            }
            next = pcm_rx.recv() => match next {
                Some(samples) => samples,
                None => break,
            },
        };

        if dropped_pcm.load(Ordering::Acquire) {
            let _ = coordinator.cancel().await;
            break;
        }

        let mut batch = first;
        while batch.len() < MAX_COALESCED_SAMPLES {
            match pcm_rx.try_recv() {
                Ok(more) => {
                    batch.extend_from_slice(&more);
                }
                Err(_) => break,
            }
        }
        if batch.is_empty() {
            continue;
        }

        let mut stop_loop = false;
        let mut offset = 0usize;
        while offset < batch.len() {
            if dropped_pcm.load(Ordering::Acquire) {
                let _ = coordinator.cancel().await;
                stop_loop = true;
                break;
            }
            let end = (offset + MAX_COALESCED_SAMPLES).min(batch.len());
            let slice = batch[offset..end].to_vec();
            offset = end;
            let timestamp_ms = AudioFormat::PCM_16KHZ_MONO.duration_ms_for_samples(pushed_samples);
            let sample_count = slice.len();
            let chunk = match AudioChunk::pcm_16khz_mono(slice, Some(timestamp_ms)) {
                Ok(chunk) => chunk,
                Err(err) => {
                    fatal_error = Some(err.to_string());
                    stop_loop = true;
                    break;
                }
            };

            let push_result = tokio::select! {
                biased;
                _ = cancelled.cancelled() => {
                    let _ = coordinator.cancel().await;
                    stop_loop = true;
                    break;
                }
                res = coordinator.push_audio(chunk) => res,
            };

            match push_result {
                Ok(()) => {
                    pushed_samples = pushed_samples.saturating_add(sample_count);
                }
                Err(VoiceError::SessionCancelled) => {
                    stop_loop = true;
                    break;
                }
                Err(err) => {
                    fatal_error = Some(err.to_string());
                    stop_loop = true;
                    break;
                }
            }
        }
        if stop_loop {
            break;
        }
    }

    PcmPumpOutcome {
        coordinator,
        pushed_samples,
        fatal_error,
    }
}

fn vad_backend_label(backend: VadBackendKind) -> &'static str {
    match backend {
        VadBackendKind::SileroV5 => "silero_v5",
        VadBackendKind::EnergyFallback => "energy_fallback",
        VadBackendKind::Custom => "custom",
    }
}

fn voice_tier_label(tier: VoiceBackendTier) -> &'static str {
    match tier {
        VoiceBackendTier::FastCpu => "fast_cpu",
        VoiceBackendTier::QualityCpu => "quality_cpu",
        VoiceBackendTier::QualityGpu => "quality_gpu",
        VoiceBackendTier::Remote => "remote",
    }
}

fn endpoint_reason_label(reason: EndpointReason) -> &'static str {
    match reason {
        EndpointReason::SilenceHangover => "silence_hangover",
        EndpointReason::MaxUtteranceDuration => "max_utterance_duration",
        EndpointReason::ExplicitFlush => "explicit_flush",
    }
}

fn serialize_stream_event(envelope: SequencedVoiceEvent) -> serde_json::Value {
    let seq = envelope.seq;
    match envelope.event {
        StreamingVoiceEvent::SessionStarted {
            engine_id,
            tier,
            vad,
        } => serde_json::json!({
            "seq": seq,
            "type": "session_started",
            "engineId": engine_id,
            "tier": voice_tier_label(tier),
            "vadBackend": vad.as_ref().map(|info| vad_backend_label(info.backend)),
            "vadFallbackReason": vad.and_then(|info| info.fallback_reason),
        }),
        StreamingVoiceEvent::SpeechStarted { start_ms } => serde_json::json!({
            "seq": seq,
            "type": "speech_started",
            "startMs": start_ms,
        }),
        StreamingVoiceEvent::VadEndpoint { range_ms, reason } => serde_json::json!({
            "seq": seq,
            "type": "vad_endpoint",
            "startMs": range_ms.start_ms,
            "endMs": range_ms.end_ms,
            "reason": endpoint_reason_label(reason),
        }),
        StreamingVoiceEvent::Transcript(TranscriptEvent::Partial {
            stable_prefix,
            unstable_tail,
            seq: partial_seq,
        }) => serde_json::json!({
            "seq": seq,
            "type": "partial",
            "stablePrefix": stable_prefix,
            "unstableTail": unstable_tail,
            "partialSeq": partial_seq,
        }),
        StreamingVoiceEvent::Transcript(TranscriptEvent::Endpoint {
            utterance_id,
            text,
            refined,
            range_ms,
        }) => serde_json::json!({
            "seq": seq,
            "type": "endpoint",
            "utteranceId": utterance_id,
            "text": text,
            "refined": refined,
            "startMs": range_ms.start_ms,
            "endMs": range_ms.end_ms,
        }),
        StreamingVoiceEvent::Transcript(TranscriptEvent::Final { text, refined }) => {
            serde_json::json!({
                "seq": seq,
                "type": "final",
                "text": text,
                "refined": refined,
            })
        }
        StreamingVoiceEvent::Transcript(TranscriptEvent::Cancelled) => serde_json::json!({
            "seq": seq,
            "type": "cancelled",
        }),
        StreamingVoiceEvent::Failed { code, message } => serde_json::json!({
            "seq": seq,
            "type": "failed",
            "code": code,
            "message": message,
        }),
    }
}

struct StreamingSessionBridge {
    pump_task: tokio::sync::Mutex<Option<tokio::task::JoinHandle<PcmPumpOutcome>>>,
    events_rx: tokio::sync::Mutex<Option<StreamingEventReceiver>>,
    cancel_handle: VoiceCancellationHandle,
    finishing: Arc<AtomicBool>,
    dropped_pcm: Arc<AtomicBool>,
}

pub(super) fn legacy_key() -> bool {
    #[cfg(target_os = "macos")]
    unsafe {
        maka_has_dictation_key()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

fn cancel_recording(
    recorded: &AtomicBool,
    cancelled: &CancellationToken,
    stream_cancel: &Mutex<Option<VoiceCancellationHandle>>,
    directory: &Mutex<Option<Arc<tempfile::TempDir>>>,
    stop: impl FnOnce(),
) {
    let was_cancelled = cancelled.is_cancelled();
    cancelled.cancel();
    if let Some(handle) = stream_cancel
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take()
    {
        handle.cancel();
    }
    let was_recorded = recorded.swap(false, Ordering::AcqRel);
    if !was_cancelled && !was_recorded {
        stop();
    }
    directory.lock().unwrap().take();
}

#[class]
pub struct MessageDictation {
    owner: Arc<Owner>,
    source: ApplicationClient,
    model: OnceLock<(Client, serde_json::Value)>,
    streaming: OnceLock<Arc<StreamingSessionBridge>>,
    stream_cancel: Arc<Mutex<Option<VoiceCancellationHandle>>>,
    directory: Mutex<Option<Arc<tempfile::TempDir>>>,
    capture: Mutex<Option<Recording>>,
    key: OnceLock<String>,
    recorded: Arc<AtomicBool>,
    cancelled: CancellationToken,
}

impl MessageDictation {
    pub(super) fn new(owner: Arc<Owner>, source: ApplicationClient) -> Result<Self, String> {
        let directory = tempfile::tempdir().map_err(|e| e.to_string())?;
        Ok(Self {
            owner,
            source,
            model: OnceLock::new(),
            streaming: OnceLock::new(),
            stream_cancel: Arc::new(Mutex::new(None)),
            directory: Mutex::new(Some(Arc::new(directory))),
            capture: Mutex::new(None),
            key: OnceLock::new(),
            recorded: Arc::new(AtomicBool::new(false)),
            cancelled: CancellationToken::new(),
        })
    }
}

impl Drop for MessageDictation {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[class]
impl MessageDictation {
    pub async fn start(
        this: Instance<Self>,
        connection: Option<serde_json::Value>,
        quick_launcher: Option<bool>,
    ) -> Result<bool, String> {
        #[cfg(any(target_os = "macos", windows))]
        {
            // NSH installs the storage context for async engine tasks.
            let prefix =
                this.with(|r| format!("dictation.{}.", r.owner.client().source().state_domain));
            if nsh_core::storage::Storage::get_item(&format!("{prefix}enabled")).as_deref()
                != Some("true")
            {
                return Err("dictation.error.off".into());
            }
            let device = nsh_core::storage::Storage::get_item(&format!("{prefix}microphone"))
                .unwrap_or_default();
            #[cfg(windows)]
            if connection.is_none() {
                return Err("dictation.error.model_connection_required".into());
            }
            #[cfg(target_os = "macos")]
            let model_connection = connection.is_some();
            let local_native = parse_local_native_request(connection.as_ref());
            if let Some(connection) = connection {
                let (owner, source) = this.with(|r| (r.owner.clone(), r.source.clone()));
                let client =
                    execute(owner.clone(), async move { source.resolve(&owner).await }).await?;
                this.with(|r| {
                    r.model
                        .set((client, connection))
                        .map_err(|_| "Already recording")
                })?;
            }

            // Start the real-time streaming pipeline + Silero/Energy VAD when localNative is active.
            let pcm_tx = if let Some(req) = local_native {
                let (owner, cancelled) = this.with(|r| (r.owner.clone(), r.cancelled.clone()));
                if cancelled.is_cancelled() {
                    return Err("Dictation cancelled".into());
                }
                let (pcm_tx, cancel_handle, bridge) = execute(owner, async move {
                    let (manager, engine) = resolve_cached_local_engine(req.model_id).await?;
                    let config = StreamingPipelineConfig {
                        session: VoiceSessionConfig {
                            language_hint: req.language,
                            ..VoiceSessionConfig::continuous()
                        },
                        vad_policy: VadSelectionPolicy::AutoPreferSilero,
                        ..StreamingPipelineConfig::default()
                    };
                    let (coordinator, events_rx) = StreamingVoiceCoordinator::start_with_engine(
                        &engine,
                        config,
                        Some(&manager),
                    )
                    .await
                    .map_err(|err| err.to_string())?;
                    let cancel_handle = coordinator.cancellation_handle();
                    let finishing = coordinator.finishing_handle();
                    let dropped_pcm = Arc::new(AtomicBool::new(false));
                    let (pcm_tx, pcm_rx) = mpsc::channel::<Vec<i16>>(PCM_CHANNEL_CAPACITY);
                    let pump_task = tokio::spawn(run_pcm_pump(
                        pcm_rx,
                        coordinator,
                        cancelled,
                        dropped_pcm.clone(),
                    ));
                    Ok::<_, String>((
                        (pcm_tx, dropped_pcm.clone()),
                        cancel_handle.clone(),
                        Arc::new(StreamingSessionBridge {
                            pump_task: tokio::sync::Mutex::new(Some(pump_task)),
                            events_rx: tokio::sync::Mutex::new(Some(events_rx)),
                            cancel_handle,
                            finishing,
                            dropped_pcm,
                        }),
                    ))
                })
                .await?;
                let cancelled_now = this.with(|r| {
                    if r.cancelled.is_cancelled() {
                        cancel_handle.cancel();
                        return true;
                    }
                    *r.stream_cancel
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                        Some(cancel_handle.clone());
                    let _ = r.streaming.set(bridge);
                    false
                });
                if cancelled_now {
                    return Ok(false);
                }
                Some(pcm_tx)
            } else {
                evict_cache_if_not_and_wait(local_engine_cache(), None).await;
                None
            };

            let cancel_streaming_on_error = || {
                this.with(|r| {
                    if let Some(handle) = r
                        .stream_cancel
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .take()
                    {
                        handle.cancel();
                    }
                });
            };

            let started = async {
                let (owner, directory, cancelled) = this.with(|r| {
                    (
                        r.owner.clone(),
                        r.directory.lock().unwrap().clone(),
                        r.cancelled.clone(),
                    )
                });
                #[cfg(target_os = "macos")]
                let key = {
                    let (tx, rx) = oneshot::channel::<Key>();
                    // SAFETY: preparation owns the sender through the permission decision.
                    unsafe {
                        maka_dictation_prepare(
                            model_connection,
                            quick_launcher.unwrap_or(false),
                            Box::into_raw(Box::new(tx)).cast(),
                            captured,
                        );
                    }
                    rx.await.map_err(|e| e.to_string())??
                };
                #[cfg(windows)]
                let key = {
                    let _ = quick_launcher;
                    String::from("model")
                };
                if cancelled.is_cancelled() {
                    return Ok(false);
                }
                let input = execute(owner, async move {
                    tokio::task::spawn_blocking(move || {
                        if cancelled.is_cancelled() {
                            return Err("Dictation cancelled".into());
                        }
                        Recording::start(
                            &device,
                            directory.ok_or("Dictation cancelled")?,
                            move |frame| {
                                if let Some((tx, dropped)) = &pcm_tx {
                                    try_send_pcm_chunk(tx, dropped, frame.to_vec());
                                }
                            },
                        )
                    })
                    .await
                    .map_err(|e| e.to_string())?
                })
                .await?;
                this.with(|r| {
                    let mut capture = r.capture.lock().unwrap();
                    if r.cancelled.is_cancelled() {
                        return Ok(false);
                    }
                    r.key
                        .set(key)
                        .map_err(|_| "Already recording".to_string())?;
                    *capture = Some(input);
                    Ok(true)
                })
            }
            .await;
            if !matches!(started, Ok(true)) {
                cancel_streaming_on_error();
            }
            started
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            let _ = (this, connection, quick_launcher);
            Err("dictation.error.macos_required".into())
        }
    }

    pub async fn level(this: Instance<Self>) -> Result<f64, String> {
        this.with(|r| {
            r.capture
                .lock()
                .unwrap()
                .as_ref()
                .map_or(Ok(-1.), Recording::level)
        })
    }

    /// Pull the next ordered streaming dictation event (`session_started`, `speech_started`,
    /// `partial`, `vad_endpoint`, `endpoint`, `final`, `cancelled`, `failed`), or `null`
    /// when this session is non-streaming (cloud batch fallback) or the stream has closed.
    pub async fn next_event(this: Instance<Self>) -> Result<Option<serde_json::Value>, String> {
        let (owner, bridge, cancelled) = this.with(|r| {
            (
                r.owner.clone(),
                r.streaming.get().cloned(),
                r.cancelled.clone(),
            )
        });
        let Some(bridge) = bridge else {
            return Ok(None);
        };
        execute(owner, async move {
            let mut guard = bridge.events_rx.lock().await;
            let Some(rx) = guard.as_mut() else {
                return Ok(None);
            };
            let next = tokio::select! {
                biased;
                _ = cancelled.cancelled() => {
                    // Drain at most one already-queued Cancelled event if available, then close.
                    let ev = rx.try_recv().ok();
                    if ev.is_none() {
                        *guard = None;
                    }
                    ev
                }
                ev = rx.recv() => ev,
            };
            match next {
                Some(envelope) => {
                    if envelope.event.is_terminal() {
                        *guard = None;
                    }
                    Ok(Some(serialize_stream_event(envelope)))
                }
                None => {
                    *guard = None;
                    Ok(None)
                }
            }
        })
        .await
    }

    pub fn cancel(&self) {
        cancel_recording(
            &self.recorded,
            &self.cancelled,
            &self.stream_cancel,
            &self.directory,
            || drop(self.capture.lock().unwrap().take()),
        );
    }

    pub async fn finish(this: Instance<Self>) -> Result<String, String> {
        let (owner, directory, key, model, streaming, recorded, cancelled, capture) =
            this.with(|r| {
                (
                    r.owner.clone(),
                    r.directory.lock().unwrap().clone(),
                    r.key.get().cloned(),
                    r.model.get().cloned(),
                    r.streaming.get().cloned(),
                    r.recorded.clone(),
                    r.cancelled.clone(),
                    r.capture.lock().unwrap().take(),
                )
            });
        let key = key.ok_or("Recording has not started")?;
        execute(owner, async move {
            let directory = directory.ok_or("Dictation cancelled")?;
            let wav_path = directory.path().join("speech.wav");
            let live = streaming.filter(|_| !recorded.load(Ordering::Acquire));
            if let Some(bridge) = &live {
                bridge.finishing.store(true, Ordering::Release);
                if bridge.dropped_pcm.load(Ordering::Acquire) {
                    bridge.cancel_handle.cancel();
                }
            }
            if let Some(input) = capture {
                let stopped = tokio::task::spawn_blocking(move || input.finish())
                    .await
                    .map_err(|e| e.to_string())??;
                recorded.store(stopped, Ordering::Release);
            }
            if cancelled.is_cancelled() {
                return Err("Dictation cancelled".into());
            }
            if !recorded.load(Ordering::Acquire) {
                return Err("dictation.error.no_audio_recorded".into());
            }

            #[cfg(any(target_os = "macos", windows))]
            let cancelled_for_batch = cancelled.clone();
            let transcribe_wav = |wav: Vec<u8>| async move {
                if let Some((client, connection)) = model {
                    #[cfg(any(target_os = "macos", windows))]
                    if let Some(local_req) = parse_local_native_request(Some(&connection)) {
                        let is_qwen3 = LocalAsrRegistry::builtin()
                            .get(&local_req.model_id)
                            .is_some_and(|desc| desc.backend == LocalAsrBackendKind::CandleQwen3);
                        if is_qwen3 {
                            return transcribe_local_qwen3_wav_in_process(
                                &local_req,
                                wav,
                                cancelled_for_batch,
                                resolve_cached_local_engine,
                            )
                            .await;
                        }
                        evict_cache_if_not_and_wait(
                            local_engine_cache(),
                            Some(&local_req.model_id),
                        )
                        .await;
                    } else {
                        evict_cache_if_not_and_wait(local_engine_cache(), None).await;
                    }
                    let payload = tokio::task::spawn_blocking(move || {
                        let encoded = STANDARD.encode(wav);
                        if connection
                            .get("localNative")
                            .and_then(serde_json::Value::as_bool)
                            == Some(true)
                        {
                            let mut obj = serde_json::json!({
                                "localNative": true,
                                "audio": encoded,
                            });
                            if let Some(model_id) = connection
                                .get("modelId")
                                .and_then(serde_json::Value::as_str)
                                .filter(|s| !s.trim().is_empty())
                            {
                                obj["model"] = serde_json::Value::String(model_id.to_owned());
                            }
                            if let Some(language) = connection
                                .get("language")
                                .and_then(serde_json::Value::as_str)
                                .filter(|s| !s.trim().is_empty())
                            {
                                obj["language"] = serde_json::Value::String(language.to_owned());
                            }
                            obj
                        } else {
                            serde_json::json!({
                                "connection": connection,
                                "audio": encoded,
                            })
                        }
                    })
                    .await
                    .map_err(|err| format!("Dictation payload encoding failed: {err}"))?;
                    let result = client
                        .query("settings", "transcribeDictation", payload)
                        .await
                        .map_err(|e| e.to_string())?;
                    result
                        .as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| "Missing transcript".into())
                } else {
                    transcribe(wav, &key).await
                }
            };

            let batch = || async {
                tokio::select! {
                    biased;
                    _ = cancelled.cancelled() => Err("Dictation cancelled".into()),
                    result = async {
                        let wav = tokio::fs::read(&wav_path).await.map_err(|e| e.to_string())?;
                        transcribe_wav(wav).await
                    } => result,
                }
            };
            if let Some(bridge) = live {
                let pump_handle = bridge.pump_task.lock().await.take();
                if let Some(pump_handle) = pump_handle {
                    if bridge.dropped_pcm.load(Ordering::Acquire) {
                        bridge.cancel_handle.cancel();
                        let _ = pump_handle.await;
                        return batch().await;
                    }

                    let mut outcome = tokio::select! {
                        biased;
                        _ = cancelled.cancelled() => return Err("Dictation cancelled".into()),
                        joined = pump_handle => joined.map_err(|err| format!("Streaming dictation pump failed: {err}"))?,
                    };

                    if cancelled.is_cancelled() {
                        let _ = outcome.coordinator.cancel().await;
                        return Err("Dictation cancelled".into());
                    }

                    if bridge.dropped_pcm.load(Ordering::Acquire) {
                        let _ = outcome.coordinator.cancel().await;
                        return batch().await;
                    }

                    if let Some(err) = outcome.fatal_error {
                        let _ = outcome.coordinator.cancel().await;
                        return Err(err);
                    }
                    if outcome.pushed_samples == 0 {
                        let _ = outcome.coordinator.cancel().await;
                        return Err("dictation.error.no_audio_recorded".into());
                    }

                    let finished = tokio::select! {
                        biased;
                        _ = cancelled.cancelled() => {
                            let _ = outcome.coordinator.cancel().await;
                            return Err("Dictation cancelled".into());
                        }
                        res = outcome.coordinator.finish() => res,
                    };

                    return match finished {
                        Ok(TranscriptEvent::Final { text, .. }) => Ok(text),
                        Ok(TranscriptEvent::Cancelled) | Err(VoiceError::SessionCancelled) => {
                            Err("Dictation cancelled".into())
                        }
                        Err(VoiceError::EmptyAudio) => {
                            Err("dictation.error.no_audio_recorded".into())
                        }
                        Err(err) => Err(err.to_string()),
                        Ok(_) => Err("Missing final transcript".into()),
                    };
                }
            }

            batch().await
        })
        .await
    }
}

async fn transcribe(wav: Vec<u8>, key: &str) -> Result<String, String> {
    use reqwest::{
        Client,
        multipart::{Form, Part},
        redirect::Policy,
    };
    let file = Part::bytes(wav)
        .file_name("speech.wav")
        .mime_str("audio/wav")
        .map_err(|e| e.to_string())?;
    let response = Client::builder()
        .timeout(Duration::from_secs(90))
        .redirect(Policy::none())
        .build()
        .map_err(|e| e.to_string())?
        .post("https://api.deepseek.com/v1/tools/asr")
        .bearer_auth(key)
        .multipart(Form::new().part("file", file))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?;
    #[derive(serde::Deserialize)]
    struct Transcript {
        text: String,
    }
    let result: Transcript =
        serde_json::from_slice(&response.bytes().await.map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    Ok(result.text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_settings_native::dictation::vad::VadConfig;
    use maka_settings_native::dictation::{
        local_asr::{
            LocalAsrWorker, WHISPER_DEFAULT_EOT, WhisperCrossCache, WhisperInferenceBackend,
            WhisperModelConfig, WhisperSelfCache, WhisperTokenTable, WhisperTranscriber,
        },
        streaming::UtteranceRangeMs,
    };
    use std::collections::VecDeque;

    struct ScriptedBackend {
        config: WhisperModelConfig,
        tokens: VecDeque<i64>,
    }

    impl WhisperInferenceBackend for ScriptedBackend {
        fn config(&self) -> &WhisperModelConfig {
            &self.config
        }
        fn encode(
            &mut self,
            _mel: &[f32],
            _n_mels: usize,
            _n_frames: usize,
        ) -> Result<WhisperCrossCache, VoiceError> {
            Ok(WhisperCrossCache {
                k: vec![0.0; 2],
                v: vec![0.0; 2],
                layers: 1,
                audio_ctx: 1,
                state_dim: 2,
            })
        }
        fn decode_step(
            &mut self,
            tokens: &[i64],
            offset: i64,
            _self_cache: &mut WhisperSelfCache,
            _cross_cache: &WhisperCrossCache,
        ) -> Result<Vec<f32>, VoiceError> {
            let mut logits = vec![-10.0f32; self.config.n_vocab];
            if tokens == [self.config.sot] && offset == 0 {
                logits[50_260] = 10.0;
                return Ok(logits);
            }
            let next = self.tokens.pop_front().unwrap_or(self.config.eot);
            logits[next as usize] = 10.0;
            Ok(logits)
        }
    }

    fn test_token_table() -> WhisperTokenTable {
        let hello = STANDARD.encode("你好".as_bytes());
        let world = STANDARD.encode("世界".as_bytes());
        let txt = format!("{hello} 10\n{world} 11\n= 50257\n");
        WhisperTokenTable::parse(&txt).unwrap()
    }

    #[test]
    fn parse_local_native_request_handles_cloud_and_local_targets() {
        assert_eq!(parse_local_native_request(None), None);
        assert_eq!(
            parse_local_native_request(Some(&serde_json::json!({
                "connectionId": "conn-deepgram",
                "revision": 3
            }))),
            None
        );
        assert_eq!(
            parse_local_native_request(Some(&serde_json::json!({
                "localNative": true,
                "modelId": "whisper-base-int8",
                "language": "zh"
            }))),
            Some(LocalNativeRequest {
                model_id: "whisper-base-int8".into(),
                language: Some("zh".into()),
            })
        );
        assert_eq!(
            parse_local_native_request(Some(&serde_json::json!({
                "localNative": true,
                "modelId": "whisper-small-int8",
                "language": "zh"
            }))),
            Some(LocalNativeRequest {
                model_id: "whisper-small-int8".into(),
                language: Some("zh".into()),
            })
        );
    }

    #[test]
    fn serialize_stream_event_formats_all_variants_consistently() {
        let partial = serialize_stream_event(SequencedVoiceEvent {
            seq: 3,
            event: StreamingVoiceEvent::Transcript(TranscriptEvent::Partial {
                stable_prefix: "你好".into(),
                unstable_tail: "世界".into(),
                seq: 2,
            }),
        });
        assert_eq!(partial["seq"], 3);
        assert_eq!(partial["type"], "partial");
        assert_eq!(partial["stablePrefix"], "你好");
        assert_eq!(partial["unstableTail"], "世界");
        assert_eq!(partial["partialSeq"], 2);

        let ep = serialize_stream_event(SequencedVoiceEvent {
            seq: 4,
            event: StreamingVoiceEvent::Transcript(TranscriptEvent::Endpoint {
                utterance_id: 1,
                text: "你好世界".into(),
                refined: false,
                range_ms: UtteranceRangeMs {
                    start_ms: 100,
                    end_ms: 1500,
                },
            }),
        });
        assert_eq!(ep["type"], "endpoint");
        assert_eq!(ep["utteranceId"], 1);
        assert_eq!(ep["text"], "你好世界");
        assert_eq!(ep["startMs"], 100);
        assert_eq!(ep["endMs"], 1500);
    }

    #[tokio::test]
    async fn pcm_pump_coalesces_streams_partials_and_commits_final() {
        let worker = LocalAsrWorker::spawn_with_loader(|| {
            let backend = ScriptedBackend {
                config: WhisperModelConfig::default(),
                tokens: VecDeque::from(vec![
                    10,
                    WHISPER_DEFAULT_EOT,
                    10,
                    11,
                    WHISPER_DEFAULT_EOT,
                    10,
                    11,
                    WHISPER_DEFAULT_EOT,
                ]),
            };
            Ok(WhisperTranscriber::with_backend(
                backend,
                test_token_table(),
            ))
        });
        let engine = LocalWhisperEngine::with_worker(worker)
            .with_partial_cadence(2048, 2048)
            .with_blocking_partials(true);
        let (coordinator, events) = StreamingVoiceCoordinator::start_with_engine(
            &engine,
            StreamingPipelineConfig {
                session: VoiceSessionConfig {
                    language_hint: Some("zh".into()),
                    vad: Some(VadConfig::default()),
                    ..VoiceSessionConfig::default()
                },
                vad_policy: VadSelectionPolicy::ForceEnergy,
                ..StreamingPipelineConfig::default()
            },
            None,
        )
        .await
        .unwrap();

        let cancelled = CancellationToken::new();
        let (pcm_tx, pcm_rx) = mpsc::channel::<Vec<i16>>(16);
        let pump = tokio::spawn(run_pcm_pump(
            pcm_rx,
            coordinator,
            cancelled,
            Arc::new(AtomicBool::new(false)),
        ));

        // Chunk 1 covers VAD speech onset (1536 samples) + 2560 active samples so partial #1 runs;
        // chunk 2 adds another 2048 active samples so partial #2 runs and finish() reuses its exact decode.
        pcm_tx.send(vec![3000i16; 4096]).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        pcm_tx.send(vec![3000i16; 2048]).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        pcm_tx.send(vec![3000i16; 512]).await.unwrap();
        drop(pcm_tx);

        let mut outcome = pump.await.unwrap();
        assert!(outcome.fatal_error.is_none());
        assert_eq!(outcome.pushed_samples, 6656);

        let final_ev = outcome.coordinator.finish().await.unwrap();
        assert_eq!(
            final_ev,
            TranscriptEvent::Final {
                text: "你好世界".into(),
                refined: false,
            }
        );

        let collected: Vec<serde_json::Value> = events
            .collect_all()
            .await
            .into_iter()
            .map(serialize_stream_event)
            .collect();
        assert!(collected.iter().any(|ev| ev["type"] == "session_started"));
        assert!(collected.iter().any(|ev| ev["type"] == "partial"));
        assert!(
            collected
                .iter()
                .any(|ev| ev["type"] == "final" && ev["text"] == "你好世界")
        );
    }

    #[tokio::test]
    async fn pcm_pump_cancel_aborts_immediately_and_emits_cancelled() {
        let worker = LocalAsrWorker::spawn_with_loader(|| {
            let backend = ScriptedBackend {
                config: WhisperModelConfig::default(),
                tokens: VecDeque::from(vec![10, 11, WHISPER_DEFAULT_EOT]),
            };
            Ok(WhisperTranscriber::with_backend(
                backend,
                test_token_table(),
            ))
        });
        let engine = LocalWhisperEngine::with_worker(worker);
        let (coordinator, events) = StreamingVoiceCoordinator::start_with_engine(
            &engine,
            StreamingPipelineConfig {
                session: VoiceSessionConfig {
                    vad: Some(VadConfig::default()),
                    ..VoiceSessionConfig::default()
                },
                vad_policy: VadSelectionPolicy::ForceEnergy,
                ..StreamingPipelineConfig::default()
            },
            None,
        )
        .await
        .unwrap();

        let cancelled = CancellationToken::new();
        let stream_cancel = Mutex::new(Some(coordinator.cancellation_handle()));
        let recorded = AtomicBool::new(false);
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("speech.wav");
        std::fs::write(&wav, b"stub").unwrap();

        let (pcm_tx, pcm_rx) = mpsc::channel::<Vec<i16>>(16);
        let pump = tokio::spawn(run_pcm_pump(
            pcm_rx,
            coordinator,
            cancelled.clone(),
            Arc::new(AtomicBool::new(false)),
        ));
        pcm_tx.send(vec![2000i16; 1024]).await.unwrap();

        let stopped = AtomicBool::new(false);
        let directory = Mutex::new(Some(Arc::new(dir)));
        cancel_recording(&recorded, &cancelled, &stream_cancel, &directory, || {
            stopped.store(true, Ordering::SeqCst);
        });
        assert!(stopped.load(Ordering::SeqCst));
        assert!(!wav.exists(), "cancel must delete temporary WAV buffer");

        let _ = pump.await.unwrap();
        let collected: Vec<serde_json::Value> = events
            .collect_all()
            .await
            .into_iter()
            .map(serialize_stream_event)
            .collect();
        assert!(collected.iter().any(|ev| ev["type"] == "cancelled"));
        assert!(!collected.iter().any(|ev| ev["type"] == "final"));
    }

    #[tokio::test]
    async fn continuous_dictation_transcribes_speech_after_ten_minutes_of_silence() {
        let engine = LocalWhisperEngine::with_worker(LocalAsrWorker::spawn_with_loader(|| {
            Ok(WhisperTranscriber::with_backend(
                ScriptedBackend {
                    config: WhisperModelConfig::default(),
                    tokens: VecDeque::from(vec![10, 11, WHISPER_DEFAULT_EOT]),
                },
                test_token_table(),
            ))
        }));
        let (coordinator, _events) = StreamingVoiceCoordinator::start_with_engine(
            &engine,
            StreamingPipelineConfig {
                session: VoiceSessionConfig::continuous(),
                vad_policy: VadSelectionPolicy::ForceEnergy,
                ..Default::default()
            },
            None,
        )
        .await
        .unwrap();
        let (tx, rx) = mpsc::channel(2);
        let pump = tokio::spawn(run_pcm_pump(
            rx,
            coordinator,
            CancellationToken::new(),
            Arc::new(AtomicBool::new(false)),
        ));
        for _ in 0..60 {
            tx.send(vec![0; 160_000]).await.unwrap();
        }
        tx.send(vec![2000; 3200]).await.unwrap();
        drop(tx);
        let mut outcome = pump.await.unwrap();
        assert_eq!(outcome.fatal_error, None);
        assert_eq!(outcome.pushed_samples, 9_603_200);
        assert_eq!(
            outcome.coordinator.finish().await.unwrap(),
            TranscriptEvent::Final {
                text: "你好世界".into(),
                refined: false
            }
        );
    }

    #[tokio::test]
    async fn pcm_pump_reports_an_explicit_limit_instead_of_returning_a_truncated_transcript() {
        let worker = LocalAsrWorker::spawn_with_loader(|| {
            let backend = ScriptedBackend {
                config: WhisperModelConfig::default(),
                tokens: VecDeque::from(vec![10, 11, WHISPER_DEFAULT_EOT]),
            };
            Ok(WhisperTranscriber::with_backend(
                backend,
                test_token_table(),
            ))
        });
        let engine = LocalWhisperEngine::with_worker(worker);
        let (coordinator, _events) = StreamingVoiceCoordinator::start_with_engine(
            &engine,
            StreamingPipelineConfig {
                session: VoiceSessionConfig {
                    max_duration_ms: 250,
                    vad: Some(VadConfig::default()),
                    ..VoiceSessionConfig::default()
                },
                vad_policy: VadSelectionPolicy::ForceEnergy,
                ..StreamingPipelineConfig::default()
            },
            None,
        )
        .await
        .unwrap();

        let cancelled = CancellationToken::new();
        let (pcm_tx, pcm_rx) = mpsc::channel::<Vec<i16>>(16);
        let pump = tokio::spawn(run_pcm_pump(
            pcm_rx,
            coordinator,
            cancelled,
            Arc::new(AtomicBool::new(false)),
        ));

        pcm_tx.send(vec![2000i16; 3200]).await.unwrap();
        pcm_tx.reserve_many(16).await.unwrap();
        pcm_tx.send(vec![2000i16; 3200]).await.unwrap();
        drop(pcm_tx);

        let mut outcome = pump.await.unwrap();
        assert_eq!(
            outcome.fatal_error,
            Some(
                VoiceError::DurationLimitExceeded {
                    limit_ms: 250,
                    attempted_ms: 400
                }
                .to_string()
            )
        );
        assert_eq!(outcome.pushed_samples, 3200);
        let final_ev = outcome.coordinator.finish().await.unwrap();
        assert_eq!(
            final_ev,
            TranscriptEvent::Final {
                text: "你好世界".into(),
                refined: false,
            }
        );
    }

    #[test]
    fn try_send_pcm_chunk_marks_dropped_only_on_channel_full() {
        let (tx, rx) = mpsc::channel::<Vec<i16>>(1);
        let dropped = AtomicBool::new(false);

        try_send_pcm_chunk(&tx, &dropped, vec![1, 2, 3]);
        assert!(!dropped.load(Ordering::Acquire));

        // Channel is now full: overflow must be recorded so finish() falls back to full WAV.
        try_send_pcm_chunk(&tx, &dropped, vec![4, 5, 6]);
        assert!(dropped.load(Ordering::Acquire));

        // Closing receiver without overflow must not falsely flag dropped frames.
        let (tx2, rx2) = mpsc::channel::<Vec<i16>>(1);
        let dropped2 = AtomicBool::new(false);
        drop(rx2);
        try_send_pcm_chunk(&tx2, &dropped2, vec![7, 8, 9]);
        assert!(!dropped2.load(Ordering::Acquire));

        drop(rx);
    }

    #[tokio::test]
    async fn pcm_pump_skips_intermediate_partials_when_finishing_and_coalesces_backlog() {
        let decode_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let decode_calls_clone = decode_calls.clone();
        struct CountingBackend {
            config: WhisperModelConfig,
            tokens: VecDeque<i64>,
            calls: Arc<std::sync::atomic::AtomicUsize>,
        }
        impl WhisperInferenceBackend for CountingBackend {
            fn config(&self) -> &WhisperModelConfig {
                &self.config
            }
            fn encode(
                &mut self,
                _mel: &[f32],
                _n_mels: usize,
                _n_frames: usize,
            ) -> Result<WhisperCrossCache, VoiceError> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                Ok(WhisperCrossCache {
                    k: vec![0.0; 2],
                    v: vec![0.0; 2],
                    layers: 1,
                    audio_ctx: 1,
                    state_dim: 2,
                })
            }
            fn decode_step(
                &mut self,
                tokens: &[i64],
                offset: i64,
                _self_cache: &mut WhisperSelfCache,
                _cross_cache: &WhisperCrossCache,
            ) -> Result<Vec<f32>, VoiceError> {
                let mut logits = vec![-10.0f32; self.config.n_vocab];
                if tokens == [self.config.sot] && offset == 0 {
                    logits[50_260] = 10.0;
                    return Ok(logits);
                }
                let next = self.tokens.pop_front().unwrap_or(self.config.eot);
                logits[next as usize] = 10.0;
                Ok(logits)
            }
        }

        let worker = LocalAsrWorker::spawn_with_loader(move || {
            let backend = CountingBackend {
                config: WhisperModelConfig::default(),
                tokens: VecDeque::from(vec![10, 11, WHISPER_DEFAULT_EOT]),
                calls: decode_calls_clone.clone(),
            };
            Ok(WhisperTranscriber::with_backend(
                backend,
                test_token_table(),
            ))
        });
        let engine = LocalWhisperEngine::with_worker(worker).with_partial_cadence(1600, 1600);
        let (coordinator, events) = StreamingVoiceCoordinator::start_with_engine(
            &engine,
            StreamingPipelineConfig {
                session: VoiceSessionConfig {
                    language_hint: Some("zh".into()),
                    vad: Some(VadConfig::default()),
                    ..VoiceSessionConfig::default()
                },
                vad_policy: VadSelectionPolicy::ForceEnergy,
                ..StreamingPipelineConfig::default()
            },
            None,
        )
        .await
        .unwrap();

        // Mark finishing before draining 3 seconds of queued PCM chunks (>1s old coalesce cap).
        coordinator.mark_finishing();
        let (pcm_tx, pcm_rx) = mpsc::channel::<Vec<i16>>(64);
        for _ in 0..30 {
            pcm_tx.try_send(vec![3000i16; 1600]).unwrap();
        }
        drop(pcm_tx);

        let mut outcome = run_pcm_pump(
            pcm_rx,
            coordinator,
            CancellationToken::new(),
            Arc::new(AtomicBool::new(false)),
        )
        .await;
        assert!(outcome.fatal_error.is_none());
        assert_eq!(outcome.pushed_samples, 48_000);

        let final_ev = outcome.coordinator.finish().await.unwrap();
        assert_eq!(
            final_ev,
            TranscriptEvent::Final {
                text: "你好世界".into(),
                refined: false,
            }
        );
        assert_eq!(
            decode_calls.load(Ordering::SeqCst),
            1,
            "finishing drain must skip intermediate partials and run exactly one final decode"
        );
        let collected: Vec<serde_json::Value> = events
            .collect_all()
            .await
            .into_iter()
            .map(serialize_stream_event)
            .collect();
        assert!(
            !collected.iter().any(|ev| ev["type"] == "partial"),
            "no intermediate partial should be emitted once finishing is signaled"
        );
    }

    #[tokio::test]
    async fn pcm_pump_short_circuits_immediately_when_dropped_pcm_is_set() {
        let worker = LocalAsrWorker::spawn_with_loader(|| {
            let backend = ScriptedBackend {
                config: WhisperModelConfig::default(),
                tokens: VecDeque::from(vec![10, 11, WHISPER_DEFAULT_EOT]),
            };
            Ok(WhisperTranscriber::with_backend(
                backend,
                test_token_table(),
            ))
        });
        let engine = LocalWhisperEngine::with_worker(worker);
        let (coordinator, events) = StreamingVoiceCoordinator::start_with_engine(
            &engine,
            StreamingPipelineConfig {
                session: VoiceSessionConfig {
                    language_hint: Some("zh".into()),
                    vad: Some(VadConfig::default()),
                    ..VoiceSessionConfig::default()
                },
                vad_policy: VadSelectionPolicy::ForceEnergy,
                ..StreamingPipelineConfig::default()
            },
            None,
        )
        .await
        .unwrap();

        let (pcm_tx, pcm_rx) = mpsc::channel::<Vec<i16>>(16);
        for _ in 0..8 {
            pcm_tx.try_send(vec![3000i16; 1600]).unwrap();
        }
        drop(pcm_tx);

        // Overflow flag already set: pump must cancel coordinator and skip draining backlog.
        let dropped = Arc::new(AtomicBool::new(true));
        let outcome = run_pcm_pump(pcm_rx, coordinator, CancellationToken::new(), dropped).await;
        assert_eq!(outcome.pushed_samples, 0);
        assert!(outcome.fatal_error.is_none());

        let collected: Vec<serde_json::Value> = events
            .collect_all()
            .await
            .into_iter()
            .map(serialize_stream_event)
            .collect();
        assert!(collected.iter().any(|ev| ev["type"] == "cancelled"));
        assert!(!collected.iter().any(|ev| ev["type"] == "partial"));
    }

    #[tokio::test]
    async fn cached_local_engine_hot_hit_skips_sha256_and_file_change_retriggers_single_verification()
     {
        use maka_settings_native::dictation::assets::{
            AssetError, AssetSource, ONNX_RUNTIME_ASSET_ID, StagingWriter, VoiceAssetCatalog,
            VoiceAssetKind, VoiceAssetSpec, WHISPER_SMALL_INT8_DECODER_ASSET_ID,
            WHISPER_SMALL_INT8_ENCODER_ASSET_ID, WHISPER_SMALL_INT8_MODEL_ID,
            WHISPER_SMALL_INT8_TOKENS_ASSET_ID,
        };
        use maka_settings_native::dictation::local_asr::resolve_whisper_asset_paths_for_model;
        use maka_settings_native::dictation::streaming::VoiceEngine;

        struct NoopAssetSource;
        impl AssetSource for NoopAssetSource {
            fn fetch<'a>(
                &'a self,
                _spec: &'a VoiceAssetSpec,
                _writer: StagingWriter,
                _cancel: CancellationToken,
            ) -> std::pin::Pin<
                Box<
                    dyn std::future::Future<Output = Result<StagingWriter, AssetError>> + Send + 'a,
                >,
            > {
                Box::pin(async { Err(AssetError::DownloadFailed("offline test".into())) })
            }
        }

        fn write_asset(
            root: &Path,
            id: &str,
            kind: VoiceAssetKind,
            rel_path: &str,
            bytes: &[u8],
            sha256: &str,
        ) -> VoiceAssetSpec {
            let full = root.join(rel_path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(&full, bytes).unwrap();
            VoiceAssetSpec {
                id: id.into(),
                kind,
                display_name: format!("Test {id}"),
                version: "1.0.0".into(),
                license: "MIT".into(),
                relative_path: rel_path.into(),
                download_url: format!("https://example.com/{rel_path}"),
                sha256: sha256.into(),
                expected_bytes: bytes.len() as u64,
                platform: None,
                archive_extract: None,
            }
        }

        let root = tempfile::tempdir().unwrap();
        let enc_bytes = b"whisper-small-enc-payload-v1";
        let dec_bytes = b"whisper-small-dec-payload-v1";
        let tok_bytes = b"whisper-small-tok-payload-v1";
        let (ort_bytes, ort_sha): (Vec<u8>, &str) = {
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            {
                let mut b = vec![0u8; 32];
                b[0..4].copy_from_slice(&0xFEED_FACFu32.to_le_bytes());
                b[4..8].copy_from_slice(&0x0100_000Cu32.to_le_bytes());
                b[12..16].copy_from_slice(&6u32.to_le_bytes());
                (
                    b,
                    "995e430ee5f995404e3e36bbeb88bd97161e0cc898d6f954ce25950780d9cc5f",
                )
            }
            #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
            {
                let mut b = vec![0u8; 32];
                b[0..4].copy_from_slice(&0xFEED_FACFu32.to_le_bytes());
                b[4..8].copy_from_slice(&0x0100_0007u32.to_le_bytes());
                b[12..16].copy_from_slice(&6u32.to_le_bytes());
                (
                    b,
                    "da8f6b6f01538de4111c0f3b08bedbd10b1096fb47b77efbc7f1b8ba755998b8",
                )
            }
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            {
                let mut b = vec![0u8; 32];
                b[0..4].copy_from_slice(b"\x7fELF");
                b[4] = 2;
                b[5] = 1;
                b[16..18].copy_from_slice(&3u16.to_le_bytes());
                b[18..20].copy_from_slice(&62u16.to_le_bytes());
                (
                    b,
                    "42a84a1e78edfe489382534a9fa4327fba2ae4011171a01bece53c9ade04ac92",
                )
            }
            #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
            {
                let mut b = vec![0u8; 32];
                b[0..4].copy_from_slice(b"\x7fELF");
                b[4] = 2;
                b[5] = 1;
                b[16..18].copy_from_slice(&3u16.to_le_bytes());
                b[18..20].copy_from_slice(&183u16.to_le_bytes());
                (
                    b,
                    "ba3db53238281abef7223b86135772b9af326daec73298e304bb1f6eccf3af67",
                )
            }
            #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
            {
                let mut b = vec![0u8; 128];
                b[0..2].copy_from_slice(b"MZ");
                b[60..64].copy_from_slice(&64u32.to_le_bytes());
                b[64..68].copy_from_slice(b"PE\0\0");
                b[68..70].copy_from_slice(&0x8664u16.to_le_bytes());
                b[86..88].copy_from_slice(&0x2000u16.to_le_bytes());
                (
                    b,
                    "8191fc0d99aa20f6b98728fd935661b98ec082e6b717edb81776bc3d63680d8d",
                )
            }
            #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
            {
                let mut b = vec![0u8; 128];
                b[0..2].copy_from_slice(b"MZ");
                b[60..64].copy_from_slice(&64u32.to_le_bytes());
                b[64..68].copy_from_slice(b"PE\0\0");
                b[68..70].copy_from_slice(&0xAA64u16.to_le_bytes());
                b[86..88].copy_from_slice(&0x2000u16.to_le_bytes());
                (
                    b,
                    "146dfcc9dde8c692bff925c19d00475c4a85183ed45bd248af0c13de95d9d274",
                )
            }
        };

        let mut catalog = VoiceAssetCatalog::new();
        catalog
            .register(write_asset(
                root.path(),
                WHISPER_SMALL_INT8_ENCODER_ASSET_ID,
                VoiceAssetKind::AsrModel,
                "asr/whisper-small-int8/small-encoder.int8.onnx",
                enc_bytes,
                "ef229885ac3b1ac8c9b2dbf2a6eae1510d6f90b2e939ae6f5ee9d9f2055ae6ef",
            ))
            .unwrap();
        catalog
            .register(write_asset(
                root.path(),
                WHISPER_SMALL_INT8_DECODER_ASSET_ID,
                VoiceAssetKind::AsrModel,
                "asr/whisper-small-int8/small-decoder.int8.onnx",
                dec_bytes,
                "bf0de72d409b4eea6f73b829f1ab8b761254d320613a4d03dbfcc723fc7751d9",
            ))
            .unwrap();
        catalog
            .register(write_asset(
                root.path(),
                WHISPER_SMALL_INT8_TOKENS_ASSET_ID,
                VoiceAssetKind::AsrModel,
                "asr/whisper-small-int8/small-tokens.txt",
                tok_bytes,
                "66442788d8ec73c54ec06daf5d2839a8411bb7ff170474ba23aa94d44ac3a614",
            ))
            .unwrap();
        catalog
            .register(write_asset(
                root.path(),
                ONNX_RUNTIME_ASSET_ID,
                VoiceAssetKind::OnnxRuntime,
                "runtime/onnxruntime-1.22.0/libonnxruntime.dylib",
                &ort_bytes,
                ort_sha,
            ))
            .unwrap();

        let make_manager = || {
            VoiceAssetManager::new(
                root.path().to_path_buf(),
                catalog.clone(),
                Arc::new(NoopAssetSource),
            )
        };

        let cache = Mutex::new(None);
        let verify_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let verifier = |calls: &Arc<std::sync::atomic::AtomicUsize>| {
            let calls = Arc::clone(calls);
            move |mgr: &VoiceAssetManager, id: &str| {
                calls.fetch_add(1, Ordering::SeqCst);
                resolve_whisper_asset_paths_for_model(mgr, id).map_err(|err| err.to_string())
            }
        };

        // 1. Cold start: runs full SHA-256 verification exactly once.
        let (_, eng1) = resolve_cached_local_engine_with_verifier(
            make_manager(),
            WHISPER_SMALL_INT8_MODEL_ID,
            &cache,
            verifier(&verify_calls),
        )
        .expect("cold resolve succeeds");
        assert_eq!(verify_calls.load(Ordering::SeqCst), 1);
        assert_eq!(eng1.engine_id(), WHISPER_SMALL_INT8_MODEL_ID);

        // 2. Hot mic-press hit: unchanged files must NOT re-hash (0 additional verifications).
        let (_, eng2) = resolve_cached_local_engine_with_verifier(
            make_manager(),
            WHISPER_SMALL_INT8_MODEL_ID,
            &cache,
            verifier(&verify_calls),
        )
        .expect("hot resolve succeeds");
        assert_eq!(
            verify_calls.load(Ordering::SeqCst),
            1,
            "hot cache hit must skip SHA-256 verification"
        );
        assert_eq!(eng2.engine_id(), WHISPER_SMALL_INT8_MODEL_ID);

        let advance_mtime = |path: &Path, secs: u64| {
            let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
            file.set_modified(SystemTime::now() + std::time::Duration::from_secs(secs))
                .unwrap();
        };

        // 3. Atomic file replacement (same valid content + advanced mtime): triggers exactly 1 re-verify.
        let dec_path = root
            .path()
            .join("asr/whisper-small-int8/small-decoder.int8.onnx");
        let tmp_dec = root
            .path()
            .join("asr/whisper-small-int8/small-decoder.int8.onnx.new");
        std::fs::write(&tmp_dec, dec_bytes).unwrap();
        advance_mtime(&tmp_dec, 2);
        std::fs::rename(&tmp_dec, &dec_path).unwrap();

        let _ = resolve_cached_local_engine_with_verifier(
            make_manager(),
            WHISPER_SMALL_INT8_MODEL_ID,
            &cache,
            verifier(&verify_calls),
        )
        .expect("replaced valid file re-verifies cleanly");
        assert_eq!(
            verify_calls.load(Ordering::SeqCst),
            2,
            "file replacement must trigger a single fresh SHA-256 verification"
        );

        // 4. Same-length tampered file (corrupted bytes + advanced mtime): must fail closed & evict cache.
        let bad_bytes = b"WHISPER-SMALL-DEC-CORRUPT-XX";
        assert_eq!(bad_bytes.len(), dec_bytes.len());
        std::fs::write(&tmp_dec, bad_bytes).unwrap();
        advance_mtime(&tmp_dec, 4);
        std::fs::rename(&tmp_dec, &dec_path).unwrap();

        let err = resolve_cached_local_engine_with_verifier(
            make_manager(),
            WHISPER_SMALL_INT8_MODEL_ID,
            &cache,
            verifier(&verify_calls),
        )
        .err()
        .expect("tampered file must fail SHA-256 verification");
        assert!(
            err.contains("SHA-256") || err.contains("checksum") || err.contains("integrity"),
            "unexpected corruption error: {err}"
        );
        assert_eq!(verify_calls.load(Ordering::SeqCst), 3);
        assert!(
            cache.lock().unwrap().is_none(),
            "failed verification must evict stale cached engine"
        );
    }

    #[tokio::test]
    async fn evict_cache_if_not_releases_resident_engine_on_model_or_cloud_switch() {
        use maka_settings_native::dictation::assets::{
            WHISPER_BASE_INT8_MODEL_ID, WHISPER_SMALL_INT8_MODEL_ID,
        };

        let root = tempfile::tempdir().unwrap();
        let make_stamp = |name: &str| {
            let p = root.path().join(name);
            std::fs::write(&p, b"stamp").unwrap();
            FileStamp::of(&p).unwrap()
        };
        let make_entry = |model_id: &str| CachedLocalEngine {
            fingerprint: LocalEngineFingerprint::Whisper {
                model_id: model_id.into(),
                encoder: make_stamp("enc"),
                decoder: make_stamp("dec"),
                tokens: make_stamp("tok"),
                ort_dylib: make_stamp("ort"),
            },
            engine: CachedVoiceEngine::OnnxWhisper(LocalWhisperEngine::with_worker(
                LocalAsrWorker::spawn_with_loader(|| {
                    Ok(WhisperTranscriber::with_backend(
                        ScriptedBackend {
                            config: WhisperModelConfig::default(),
                            tokens: VecDeque::from(vec![WHISPER_DEFAULT_EOT]),
                        },
                        test_token_table(),
                    ))
                }),
            )),
        };

        let cache = Mutex::new(Some(make_entry(WHISPER_SMALL_INT8_MODEL_ID)));

        // Staying on whisper-small-int8 keeps the resident engine.
        evict_cache_if_not(&cache, Some(WHISPER_SMALL_INT8_MODEL_ID));
        assert!(
            cache.lock().unwrap().is_some(),
            "keeping active whisper-small-int8 must retain cached engine"
        );

        // Switching to whisper-base-int8 immediately evicts whisper-small-int8.
        evict_cache_if_not(&cache, Some(WHISPER_BASE_INT8_MODEL_ID));
        assert!(
            cache.lock().unwrap().is_none(),
            "switching to whisper-base-int8 must evict cached whisper-small-int8 engine"
        );

        // Switching to cloud recording (None) immediately evicts any resident engine.
        *cache.lock().unwrap() = Some(make_entry(WHISPER_SMALL_INT8_MODEL_ID));
        evict_cache_if_not(&cache, None);
        assert!(
            cache.lock().unwrap().is_none(),
            "switching to cloud dictation must evict cached whisper engine"
        );
    }

    #[tokio::test]
    async fn resolve_cached_local_engine_supports_qwen3_with_filestamp_cache_and_eviction() {
        use maka_settings_native::dictation::assets::{
            AssetError, AssetSource, QWEN3_ASR_0_6B_CONFIG_ASSET_ID,
            QWEN3_ASR_0_6B_MERGES_ASSET_ID, QWEN3_ASR_0_6B_Q8_GGUF_RELATIVE_PATH,
            QWEN3_ASR_0_6B_Q8_GGUF_SHA256_RELATIVE_PATH, QWEN3_ASR_0_6B_Q8_MODEL_ID,
            QWEN3_ASR_0_6B_VOCAB_ASSET_ID, QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID, StagingWriter,
            VoiceAssetCatalog, VoiceAssetKind, VoiceAssetSpec,
        };

        struct NoopSource;
        impl AssetSource for NoopSource {
            fn fetch<'a>(
                &'a self,
                _spec: &'a VoiceAssetSpec,
                _writer: StagingWriter,
                _cancel: CancellationToken,
            ) -> std::pin::Pin<
                Box<
                    dyn std::future::Future<Output = Result<StagingWriter, AssetError>> + Send + 'a,
                >,
            > {
                Box::pin(async { Err(AssetError::DownloadFailed("offline test".into())) })
            }
        }

        fn build_minimal_qwen3_gguf(source_sha: &str, fill_byte: u8) -> Vec<u8> {
            fn push_str(buf: &mut Vec<u8>, s: &str) {
                buf.extend_from_slice(&(s.len() as u64).to_le_bytes());
                buf.extend_from_slice(s.as_bytes());
            }
            let mut buf = Vec::new();
            buf.extend_from_slice(b"GGUF");
            buf.extend_from_slice(&3u32.to_le_bytes()); // version 3
            buf.extend_from_slice(&1u64.to_le_bytes()); // tensor_count = 1
            buf.extend_from_slice(&3u64.to_le_bytes()); // kv_count = 3
            for (k, v) in [
                ("general.architecture", "qwen3_asr"),
                ("qwen3_asr.quant_preset", "q8_0"),
                ("qwen3_asr.source_sha256", source_sha),
            ] {
                push_str(&mut buf, k);
                buf.extend_from_slice(&8u32.to_le_bytes()); // GGUF string type
                push_str(&mut buf, v);
            }
            // Tensor info: thinker.model.embed_tokens.weight [1, 32] Q8_0 (type=8, 34 bytes)
            push_str(&mut buf, "thinker.model.embed_tokens.weight");
            buf.extend_from_slice(&2u32.to_le_bytes()); // n_dims = 2
            buf.extend_from_slice(&1u64.to_le_bytes()); // dim0 = 1
            buf.extend_from_slice(&32u64.to_le_bytes()); // dim1 = 32
            buf.extend_from_slice(&8u32.to_le_bytes()); // GGML_TYPE_Q8_0
            buf.extend_from_slice(&0u64.to_le_bytes()); // offset = 0
            // Pad to 32-byte alignment, then append 34-byte Q8_0 block.
            let rem = buf.len() % 32;
            if rem != 0 {
                buf.resize(buf.len() + (32 - rem), 0u8);
            }
            buf.resize(buf.len() + 34, fill_byte);
            buf
        }

        let root = tempfile::tempdir().unwrap();
        let write_file = |rel: &str, bytes: &[u8]| {
            let p = root.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, bytes).unwrap();
        };

        // Fixed known payloads + exact SHA-256 digests:
        // b"{}" -> 44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a
        // b"\n" -> 01ba4719c80b6fe911b091a7c05124b64eeece964e09c058ef8f9805daca546b
        let empty_json = b"{}";
        let empty_json_sha = "44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a";
        let newline = b"\n";
        let newline_sha = "01ba4719c80b6fe911b091a7c05124b64eeece964e09c058ef8f9805daca546b";
        let weights_source_sha = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

        let make_spec = |id: &str, rel: &str, bytes_len: u64, sha: &str| VoiceAssetSpec {
            id: id.into(),
            kind: VoiceAssetKind::AsrModel,
            display_name: id.into(),
            version: "qwen3-test".into(),
            license: "Apache-2.0".into(),
            relative_path: rel.into(),
            download_url: format!("https://example.com/{rel}"),
            sha256: sha.into(),
            expected_bytes: bytes_len,
            platform: None,
            archive_extract: None,
        };

        let mut catalog = VoiceAssetCatalog::new();
        catalog
            .register(make_spec(
                QWEN3_ASR_0_6B_CONFIG_ASSET_ID,
                "asr/qwen3-asr-0.6b/config.json",
                empty_json.len() as u64,
                empty_json_sha,
            ))
            .unwrap();
        catalog
            .register(make_spec(
                QWEN3_ASR_0_6B_VOCAB_ASSET_ID,
                "asr/qwen3-asr-0.6b/vocab.json",
                empty_json.len() as u64,
                empty_json_sha,
            ))
            .unwrap();
        catalog
            .register(make_spec(
                QWEN3_ASR_0_6B_MERGES_ASSET_ID,
                "asr/qwen3-asr-0.6b/merges.txt",
                newline.len() as u64,
                newline_sha,
            ))
            .unwrap();
        catalog
            .register(make_spec(
                QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID,
                "asr/qwen3-asr-0.6b/model.safetensors",
                128,
                weights_source_sha,
            ))
            .unwrap();

        let make_manager = || {
            VoiceAssetManager::new(
                root.path().to_path_buf(),
                catalog.clone(),
                Arc::new(NoopSource),
            )
        };
        let cache = Mutex::new(None);
        let qwen_verify_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let qwen_verifier = |calls: &Arc<std::sync::atomic::AtomicUsize>| {
            let calls = Arc::clone(calls);
            move |mgr: &VoiceAssetManager, id: &str| {
                calls.fetch_add(1, Ordering::SeqCst);
                resolve_qwen3_asset_paths_for_model(mgr, id).map_err(|err| err.to_string())
            }
        };

        // 0. Uninstalled Qwen3 returns an actionable install error.
        let missing_err = resolve_cached_local_engine_with_verifiers(
            make_manager(),
            QWEN3_ASR_0_6B_Q8_MODEL_ID,
            &cache,
            |mgr, id| resolve_whisper_asset_paths_for_model(mgr, id).map_err(|e| e.to_string()),
            qwen_verifier(&qwen_verify_calls),
        )
        .err()
        .expect("uninstalled Qwen3 must fail fast");
        assert!(missing_err.contains("Qwen3-ASR 0.6B"));
        assert_eq!(qwen_verify_calls.load(Ordering::SeqCst), 0);

        // Install all 4 Qwen3 files + valid .sha256 sidecar.
        write_file("asr/qwen3-asr-0.6b/config.json", empty_json);
        write_file("asr/qwen3-asr-0.6b/vocab.json", empty_json);
        write_file("asr/qwen3-asr-0.6b/merges.txt", newline);
        let gguf_v1 = build_minimal_qwen3_gguf(weights_source_sha, 0x11);
        write_file(QWEN3_ASR_0_6B_Q8_GGUF_RELATIVE_PATH, &gguf_v1);
        // Compute exact GGUF SHA-256 via manager.verify() and write matching sidecar.
        let gguf_sha_v1 = make_manager()
            .verify(QWEN3_ASR_0_6B_WEIGHTS_ASSET_ID)
            .unwrap()
            .sha256;
        write_file(
            QWEN3_ASR_0_6B_Q8_GGUF_SHA256_RELATIVE_PATH,
            format!("{gguf_sha_v1}\n").as_bytes(),
        );

        // 1. Cold start resolves Qwen3 engine and verifies SHA-256 once.
        let (_, eng1) = resolve_cached_local_engine_with_verifiers(
            make_manager(),
            QWEN3_ASR_0_6B_Q8_MODEL_ID,
            &cache,
            |mgr, id| resolve_whisper_asset_paths_for_model(mgr, id).map_err(|e| e.to_string()),
            qwen_verifier(&qwen_verify_calls),
        )
        .expect("cold Qwen3 resolve succeeds");
        assert_eq!(qwen_verify_calls.load(Ordering::SeqCst), 1);
        assert_eq!(eng1.engine_id(), QWEN3_ASR_0_6B_Q8_MODEL_ID);
        assert!(matches!(eng1, CachedVoiceEngine::CandleQwen3(_)));

        // 2. Hot mic-press hit reuses cached Qwen3 engine with 0 re-hashes.
        let (_, eng2) = resolve_cached_local_engine_with_verifiers(
            make_manager(),
            QWEN3_ASR_0_6B_Q8_MODEL_ID,
            &cache,
            |mgr, id| resolve_whisper_asset_paths_for_model(mgr, id).map_err(|e| e.to_string()),
            qwen_verifier(&qwen_verify_calls),
        )
        .expect("hot Qwen3 resolve succeeds");
        assert_eq!(qwen_verify_calls.load(Ordering::SeqCst), 1);
        assert_eq!(eng2.engine_id(), QWEN3_ASR_0_6B_Q8_MODEL_ID);

        let advance_mtime = |path: &Path, secs: u64| {
            let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
            file.set_modified(SystemTime::now() + std::time::Duration::from_secs(secs))
                .unwrap();
        };

        // 3. Atomic GGUF replacement triggers exactly 1 fresh SHA-256 verification and retires old worker.
        let gguf_full = root.path().join(QWEN3_ASR_0_6B_Q8_GGUF_RELATIVE_PATH);
        let tmp_gguf = root
            .path()
            .join("asr/qwen3-asr-0.6b/qwen3-asr-0.6b-q8_0.gguf.new");
        std::fs::write(&tmp_gguf, &gguf_v1).unwrap();
        advance_mtime(&tmp_gguf, 2);
        std::fs::rename(&tmp_gguf, &gguf_full).unwrap();

        let _ = resolve_cached_local_engine_with_verifiers(
            make_manager(),
            QWEN3_ASR_0_6B_Q8_MODEL_ID,
            &cache,
            |mgr, id| resolve_whisper_asset_paths_for_model(mgr, id).map_err(|e| e.to_string()),
            qwen_verifier(&qwen_verify_calls),
        )
        .expect("replaced valid GGUF re-verifies cleanly");
        assert_eq!(qwen_verify_calls.load(Ordering::SeqCst), 2);
        assert!(
            !eng1.is_healthy(),
            "old cached Qwen3 worker must be shut down on replacement"
        );

        // 4. Same-length tampered GGUF (sidecar mismatch) fails closed and evicts cache.
        let gguf_corrupt = build_minimal_qwen3_gguf(weights_source_sha, 0xFF);
        assert_eq!(gguf_corrupt.len(), gguf_v1.len());
        std::fs::write(&tmp_gguf, &gguf_corrupt).unwrap();
        advance_mtime(&tmp_gguf, 4);
        std::fs::rename(&tmp_gguf, &gguf_full).unwrap();

        let corrupt_err = resolve_cached_local_engine_with_verifiers(
            make_manager(),
            QWEN3_ASR_0_6B_Q8_MODEL_ID,
            &cache,
            |mgr, id| resolve_whisper_asset_paths_for_model(mgr, id).map_err(|e| e.to_string()),
            qwen_verifier(&qwen_verify_calls),
        )
        .err()
        .expect("tampered GGUF must fail integrity verification");
        assert!(corrupt_err.contains("integrity"));
        assert_eq!(qwen_verify_calls.load(Ordering::SeqCst), 3);
        assert!(cache.lock().unwrap().is_none());
    }

    #[tokio::test]
    async fn qwen3_desktop_streaming_entry_emits_quality_cpu_and_quality_gpu_tiers_end_to_end() {
        use maka_settings_native::dictation::qwen3_asr::{
            Qwen3AsrWorker, Qwen3DeviceMode, Qwen3InferenceBackend,
        };

        struct ScriptedQwen3DesktopBackend;
        impl Qwen3InferenceBackend for ScriptedQwen3DesktopBackend {
            fn open_session(&mut self, _: u64, _: Option<String>, _: bool) {}
            fn feed_session(
                &mut self,
                _: u64,
                _: &[i16],
                _: &CancellationToken,
            ) -> Result<Option<String>, VoiceError> {
                Ok(Some("跨平台".into()))
            }
            fn flush_session_endpoint(
                &mut self,
                _: u64,
                _: &CancellationToken,
            ) -> Result<Option<String>, VoiceError> {
                Ok(Some("跨平台语音".into()))
            }
            fn finish_session(
                &mut self,
                _: u64,
                _: &CancellationToken,
            ) -> Result<String, VoiceError> {
                Ok("跨平台语音输入".into())
            }
            fn close_session(&mut self, _: u64) {}
            fn transcribe_pcm16(
                &mut self,
                _: &[i16],
                _: Option<&str>,
                _: &CancellationToken,
            ) -> Result<String, VoiceError> {
                Ok("跨平台语音输入".into())
            }
        }

        for (device_mode, expected_tier) in [
            (Qwen3DeviceMode::Cpu, "quality_cpu"),
            (Qwen3DeviceMode::Metal, "quality_gpu"),
        ] {
            let worker =
                Qwen3AsrWorker::spawn_with_loader(move |_cancel| Ok(ScriptedQwen3DesktopBackend));
            let engine = CachedVoiceEngine::CandleQwen3(Qwen3AsrEngine::with_worker_and_device(
                worker,
                device_mode,
            ));

            let (coordinator, events) = StreamingVoiceCoordinator::start_with_engine(
                &engine,
                StreamingPipelineConfig {
                    session: VoiceSessionConfig {
                        language_hint: Some("zh".into()),
                        vad: Some(VadConfig::default()),
                        ..VoiceSessionConfig::default()
                    },
                    vad_policy: VadSelectionPolicy::ForceEnergy,
                    ..StreamingPipelineConfig::default()
                },
                None,
            )
            .await
            .unwrap();

            let cancelled = CancellationToken::new();
            let (pcm_tx, pcm_rx) = mpsc::channel::<Vec<i16>>(16);
            let pump = tokio::spawn(run_pcm_pump(
                pcm_rx,
                coordinator,
                cancelled,
                Arc::new(AtomicBool::new(false)),
            ));

            pcm_tx.send(vec![3000i16; 4096]).await.unwrap();
            tokio::time::sleep(Duration::from_millis(40)).await;
            pcm_tx.send(vec![3000i16; 2048]).await.unwrap();
            drop(pcm_tx);

            let mut outcome = pump.await.unwrap();
            assert!(outcome.fatal_error.is_none());
            assert_eq!(outcome.pushed_samples, 6144);

            let final_ev = outcome.coordinator.finish().await.unwrap();
            assert_eq!(
                final_ev,
                TranscriptEvent::Final {
                    text: "跨平台语音输入".into(),
                    refined: false,
                }
            );

            let collected: Vec<serde_json::Value> = events
                .collect_all()
                .await
                .into_iter()
                .map(serialize_stream_event)
                .collect();
            assert!(
                collected.iter().any(|ev| {
                    ev["type"] == "session_started"
                        && ev["engineId"] == "qwen3-asr-0.6b-q8"
                        && ev["tier"] == expected_tier
                }),
                "expected session_started with tier={expected_tier}, got {collected:?}"
            );
            assert!(collected.iter().any(|ev| ev["type"] == "partial"));
            assert!(
                collected
                    .iter()
                    .any(|ev| ev["type"] == "final" && ev["text"] == "跨平台语音输入")
            );
        }
    }

    #[tokio::test]
    async fn qwen3_1_7b_missing_error_and_tier_switch_eviction_work() {
        use maka_settings_native::dictation::assets::{
            AssetError, AssetSource, QWEN3_ASR_0_6B_Q8_MODEL_ID, QWEN3_ASR_1_7B_CONFIG_ASSET_ID,
            QWEN3_ASR_1_7B_CONFIG_RELATIVE_PATH, QWEN3_ASR_1_7B_MERGES_ASSET_ID,
            QWEN3_ASR_1_7B_MERGES_RELATIVE_PATH, QWEN3_ASR_1_7B_Q8_GGUF_RELATIVE_PATH,
            QWEN3_ASR_1_7B_Q8_GGUF_SHA256_RELATIVE_PATH, QWEN3_ASR_1_7B_Q8_MODEL_ID,
            QWEN3_ASR_1_7B_VOCAB_ASSET_ID, QWEN3_ASR_1_7B_VOCAB_RELATIVE_PATH,
            QWEN3_ASR_1_7B_WEIGHTS_1_ASSET_ID, QWEN3_ASR_1_7B_WEIGHTS_1_RELATIVE_PATH,
            QWEN3_ASR_1_7B_WEIGHTS_2_ASSET_ID, QWEN3_ASR_1_7B_WEIGHTS_2_RELATIVE_PATH,
            StagingWriter, VoiceAssetCatalog, VoiceAssetKind, VoiceAssetSpec,
            qwen3_combined_source_sha256,
        };
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct NoopSource;
        impl AssetSource for NoopSource {
            fn fetch<'a>(
                &'a self,
                _: &'a VoiceAssetSpec,
                _: StagingWriter,
                _: tokio_util::sync::CancellationToken,
            ) -> std::pin::Pin<
                Box<
                    dyn std::future::Future<Output = Result<StagingWriter, AssetError>> + Send + 'a,
                >,
            > {
                Box::pin(async { Err(AssetError::DownloadFailed("unused".into())) })
            }
        }

        let root = tempfile::TempDir::new().unwrap();
        let write_file = |rel: &str, bytes: &[u8]| {
            let full = root.path().join(rel);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(&full, bytes).unwrap();
        };

        let empty_json = b"{}";
        let empty_json_sha = "44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a";
        let newline = b"
";
        let newline_sha = "01ba4719c80b6fe911b091a7c05124b64eeece964e09c058ef8f9805daca546b";
        let s1_sha = "1111111111111111111111111111111111111111111111111111111111111111";
        let s2_sha = "2222222222222222222222222222222222222222222222222222222222222222";
        let combined_sha = qwen3_combined_source_sha256(&[s1_sha, s2_sha]);

        let make_spec = |id: &str, rel: &str, len: u64, sha: &str| VoiceAssetSpec {
            id: id.into(),
            kind: VoiceAssetKind::AsrModel,
            display_name: id.into(),
            version: "test".into(),
            license: "Apache-2.0".into(),
            relative_path: rel.into(),
            download_url: format!("https://example.invalid/{id}"),
            sha256: sha.into(),
            expected_bytes: len,
            platform: None,
            archive_extract: None,
        };

        let catalog = VoiceAssetCatalog::from_specs([
            make_spec(
                QWEN3_ASR_1_7B_CONFIG_ASSET_ID,
                QWEN3_ASR_1_7B_CONFIG_RELATIVE_PATH,
                empty_json.len() as u64,
                empty_json_sha,
            ),
            make_spec(
                QWEN3_ASR_1_7B_VOCAB_ASSET_ID,
                QWEN3_ASR_1_7B_VOCAB_RELATIVE_PATH,
                empty_json.len() as u64,
                empty_json_sha,
            ),
            make_spec(
                QWEN3_ASR_1_7B_MERGES_ASSET_ID,
                QWEN3_ASR_1_7B_MERGES_RELATIVE_PATH,
                newline.len() as u64,
                newline_sha,
            ),
            make_spec(
                QWEN3_ASR_1_7B_WEIGHTS_1_ASSET_ID,
                QWEN3_ASR_1_7B_WEIGHTS_1_RELATIVE_PATH,
                128,
                s1_sha,
            ),
            make_spec(
                QWEN3_ASR_1_7B_WEIGHTS_2_ASSET_ID,
                QWEN3_ASR_1_7B_WEIGHTS_2_RELATIVE_PATH,
                64,
                s2_sha,
            ),
        ])
        .unwrap();

        let make_manager = || {
            VoiceAssetManager::new(
                root.path().to_path_buf(),
                catalog.clone(),
                Arc::new(NoopSource),
            )
        };
        let cache = Mutex::new(None);
        let calls = Arc::new(AtomicUsize::new(0));
        let verifier = |c: &Arc<AtomicUsize>| {
            let c = Arc::clone(c);
            move |mgr: &VoiceAssetManager, id: &str| {
                c.fetch_add(1, Ordering::SeqCst);
                resolve_qwen3_asset_paths_for_model(mgr, id).map_err(|err| err.to_string())
            }
        };

        let missing_err = resolve_cached_local_engine_with_verifiers(
            make_manager(),
            QWEN3_ASR_1_7B_Q8_MODEL_ID,
            &cache,
            |mgr, id| resolve_whisper_asset_paths_for_model(mgr, id).map_err(|e| e.to_string()),
            verifier(&calls),
        )
        .err()
        .expect("uninstalled 1.7B must fail fast");
        assert!(
            missing_err.contains("Qwen3-ASR 1.7B"),
            "missing error must name 1.7B tier: {missing_err}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        // Build minimal valid GGUF header stamped with combined 1.7B source SHA-256.
        let mut gguf = Vec::new();
        gguf.extend_from_slice(b"GGUF");
        gguf.extend_from_slice(&3u32.to_le_bytes());
        gguf.extend_from_slice(&1u64.to_le_bytes());
        gguf.extend_from_slice(&3u64.to_le_bytes());
        let write_str = |buf: &mut Vec<u8>, s: &str| {
            buf.extend_from_slice(&(s.len() as u64).to_le_bytes());
            buf.extend_from_slice(s.as_bytes());
        };
        for (k, v) in [
            ("general.architecture", "qwen3_asr"),
            ("qwen3_asr.quant_preset", "q8_0"),
            ("qwen3_asr.source_sha256", combined_sha.as_str()),
        ] {
            write_str(&mut gguf, k);
            gguf.extend_from_slice(&8u32.to_le_bytes());
            write_str(&mut gguf, v);
        }
        write_str(&mut gguf, "thinker.model.embed_tokens.weight");
        gguf.extend_from_slice(&2u32.to_le_bytes());
        gguf.extend_from_slice(&2u64.to_le_bytes());
        gguf.extend_from_slice(&32u64.to_le_bytes());
        gguf.extend_from_slice(&8u32.to_le_bytes());
        gguf.extend_from_slice(&0u64.to_le_bytes());
        while gguf.len() % 32 != 0 {
            gguf.push(0);
        }
        gguf.extend_from_slice(&[0u8; 68]);

        write_file(QWEN3_ASR_1_7B_CONFIG_RELATIVE_PATH, empty_json);
        write_file(QWEN3_ASR_1_7B_VOCAB_RELATIVE_PATH, empty_json);
        write_file(QWEN3_ASR_1_7B_MERGES_RELATIVE_PATH, newline);
        write_file(QWEN3_ASR_1_7B_Q8_GGUF_RELATIVE_PATH, &gguf);
        let gguf_sha = make_manager()
            .verify(QWEN3_ASR_1_7B_WEIGHTS_1_ASSET_ID)
            .unwrap()
            .sha256;
        write_file(
            QWEN3_ASR_1_7B_Q8_GGUF_SHA256_RELATIVE_PATH,
            format!(
                "{gguf_sha}
"
            )
            .as_bytes(),
        );

        let (_, eng1) = resolve_cached_local_engine_with_verifiers(
            make_manager(),
            QWEN3_ASR_1_7B_Q8_MODEL_ID,
            &cache,
            |mgr, id| resolve_whisper_asset_paths_for_model(mgr, id).map_err(|e| e.to_string()),
            verifier(&calls),
        )
        .expect("1.7B engine resolution must succeed");
        assert_eq!(eng1.engine_id(), QWEN3_ASR_1_7B_Q8_MODEL_ID);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Switching target back to 0.6B must evict cached 1.7B engine.
        evict_cache_if_not(&cache, Some(QWEN3_ASR_0_6B_Q8_MODEL_ID));
        assert!(cache.lock().unwrap().is_none());
    }

    #[tokio::test]
    async fn desktop_qwen3_batch_fallback_reuses_cached_engine_and_awaits_eviction() {
        use maka_settings_native::dictation::assets::{
            QWEN3_ASR_0_6B_Q8_MODEL_ID, QWEN3_ASR_1_7B_Q8_MODEL_ID,
        };
        use maka_settings_native::dictation::qwen3_asr::{Qwen3AsrWorker, Qwen3InferenceBackend};
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let loader_calls = Arc::new(AtomicUsize::new(0));
        let backend_dropped = Arc::new(AtomicBool::new(false));
        let loader_calls_bg = Arc::clone(&loader_calls);
        let backend_dropped_bg = Arc::clone(&backend_dropped);

        struct ReuseBackend {
            dropped: Arc<AtomicBool>,
        }
        impl Drop for ReuseBackend {
            fn drop(&mut self) {
                std::thread::sleep(std::time::Duration::from_millis(50));
                self.dropped.store(true, Ordering::SeqCst);
            }
        }
        impl Qwen3InferenceBackend for ReuseBackend {
            fn open_session(&mut self, _: u64, _: Option<String>, _: bool) {}
            fn feed_session(
                &mut self,
                _: u64,
                _: &[i16],
                _: &CancellationToken,
            ) -> Result<Option<String>, VoiceError> {
                Ok(None)
            }
            fn flush_session_endpoint(
                &mut self,
                _: u64,
                _: &CancellationToken,
            ) -> Result<Option<String>, VoiceError> {
                Ok(None)
            }
            fn finish_session(
                &mut self,
                _: u64,
                _: &CancellationToken,
            ) -> Result<String, VoiceError> {
                Ok("stream-ok".into())
            }
            fn close_session(&mut self, _: u64) {}
            fn transcribe_pcm16(
                &mut self,
                _: &[i16],
                lang: Option<&str>,
                _: &CancellationToken,
            ) -> Result<String, VoiceError> {
                Ok(format!("batch-reused:{}", lang.unwrap_or("auto")))
            }
        }

        let worker = Qwen3AsrWorker::spawn_with_loader(move |_| {
            loader_calls_bg.fetch_add(1, Ordering::SeqCst);
            Ok(ReuseBackend {
                dropped: Arc::clone(&backend_dropped_bg),
            })
        });
        let cached_engine = CachedVoiceEngine::CandleQwen3(Qwen3AsrEngine::with_worker(worker));
        let tmp_dir = tempfile::TempDir::new().unwrap();
        let mgr = VoiceAssetManager::for_local_reads(tmp_dir.path().to_path_buf());

        // Minimal 16 kHz mono WAV fixture.
        let samples = vec![100i16; 320];
        let data_len = (samples.len() * 2) as u32;
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&16000u32.to_le_bytes());
        wav.extend_from_slice(&32000u32.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        for s in samples {
            wav.extend_from_slice(&s.to_le_bytes());
        }

        let req = LocalNativeRequest {
            model_id: QWEN3_ASR_1_7B_Q8_MODEL_ID.to_owned(),
            language: Some("zh".to_owned()),
        };

        // Two sequential batch/retry transcriptions reuse the single resident Qwen3 engine
        // (loader_calls == 1, never double-loading 1.7B weights).
        for _ in 0..2 {
            let mgr_c = mgr.clone();
            let eng_c = cached_engine.clone();
            let transcript = transcribe_local_qwen3_wav_in_process(
                &req,
                wav.clone(),
                CancellationToken::new(),
                move |_| async move { Ok((mgr_c, eng_c)) },
            )
            .await
            .expect("in-process batch fallback must succeed");
            assert_eq!(transcript, "batch-reused:zh");
        }
        assert_eq!(loader_calls.load(Ordering::SeqCst), 1);

        // Synchronous eviction on tier switch awaits full backend Drop before returning.
        let dummy_file = tmp_dir.path().join("dummy");
        std::fs::write(&dummy_file, b"x").unwrap();
        let stamp = FileStamp::of(&dummy_file).unwrap();
        let cache = Mutex::new(Some(CachedLocalEngine {
            fingerprint: LocalEngineFingerprint::Qwen3 {
                model_id: QWEN3_ASR_1_7B_Q8_MODEL_ID.to_owned(),
                config: stamp.clone(),
                vocab: stamp.clone(),
                merges: stamp.clone(),
                q8_gguf: stamp,
            },
            engine: cached_engine,
        }));
        evict_cache_if_not_and_wait(&cache, Some(QWEN3_ASR_0_6B_Q8_MODEL_ID)).await;
        assert!(cache.lock().unwrap().is_none());
        assert!(
            backend_dropped.load(Ordering::SeqCst),
            "evict_cache_if_not_and_wait must await full backend drop before returning"
        );
    }
}
