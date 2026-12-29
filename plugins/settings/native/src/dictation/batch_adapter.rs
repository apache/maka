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

//! Degenerate batch-WAV adapter implementing `VoiceEngine` / `VoiceSession`
//! over existing `SpeechTranscriber` protocols and `execute_transcription()`.
//!
//! Proves that whole-utterance WAV transcription is a strict degenerate case of
//! the streaming contract: bounded PCM buffering (owning the 44-byte RIFF/WAVE
//! header and per-protocol remote ceiling here rather than in the streaming
//! contract), off-executor WAV encoding, direct delegation to `execute_transcription()`,
//! immediate buffer release on `cancel()` or `Drop` with zero remote calls, and
//! `TranscriptEvent::Final` output on `finish()`.

use super::streaming::{
    AudioChunk, AudioFormat, DEFAULT_MAX_SESSION_DURATION_MS, PCM16_BYTES_PER_SAMPLE,
    TranscriptEvent, VoiceBackendTier, VoiceEngine, VoiceEngineCapabilities, VoiceError,
    VoiceSession, VoiceSessionConfig, VoiceSessionState, VoiceSessionStateMachine,
};
use super::{
    BatchAudio, OPENAI_MAX_WAV_BYTES, ResolvedEndpoint, SpeechTranscriber, TranscriptionError,
    TranscriptionHints, TranscriptionRequest, execute_transcription, transcriber_for,
};
use futures_util::future::BoxFuture;
use maka_agent_facts::configuration::policy::MAX_DICTATION_PROMPT_CHARS;

pub const WAV_HEADER_BYTES: usize = 44;
pub const MAX_BATCH_WAV_BYTES: usize = OPENAI_MAX_WAV_BYTES;

/// Encode 16 kHz mono PCM16 samples into a standard 44-byte RIFF/WAVE payload.
pub fn encode_pcm16_wav(samples: &[i16], format: AudioFormat) -> Result<Vec<u8>, VoiceError> {
    format.validate()?;
    if samples.is_empty() {
        return Err(VoiceError::EmptyAudio);
    }
    let data_bytes = samples
        .len()
        .checked_mul(PCM16_BYTES_PER_SAMPLE)
        .ok_or_else(|| VoiceError::InvalidAudio("PCM sample buffer overflow".into()))?;
    let data_bytes_u32 = u32::try_from(data_bytes)
        .map_err(|_| VoiceError::InvalidAudio("WAV payload exceeds 4 GiB RIFF limit".into()))?;
    let riff_size = 36u32
        .checked_add(data_bytes_u32)
        .ok_or_else(|| VoiceError::InvalidAudio("WAV header size overflow".into()))?;
    let byte_rate = format
        .sample_rate_hz
        .saturating_mul(u32::from(format.channels))
        .saturating_mul(u32::from(format.bits_per_sample / 8));
    let block_align = format.channels.saturating_mul(format.bits_per_sample / 8);

    let mut wav = Vec::with_capacity(WAV_HEADER_BYTES + data_bytes);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_size.to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM format
    wav.extend_from_slice(&format.channels.to_le_bytes());
    wav.extend_from_slice(&format.sample_rate_hz.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&block_align.to_le_bytes());
    wav.extend_from_slice(&format.bits_per_sample.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes_u32.to_le_bytes());
    for &sample in samples {
        wav.extend_from_slice(&sample.to_le_bytes());
    }
    Ok(wav)
}

/// Adapts Maka's existing batch `SpeechTranscriber` protocols into the unified
/// `VoiceEngine` contract, reusing `execute_transcription()` without duplicating
/// HTTP transport or wire-encoding logic.
#[derive(Clone)]
pub struct BatchTranscriberEngine {
    engine_id: String,
    transcriber: &'static dyn SpeechTranscriber,
    endpoint: ResolvedEndpoint,
    network_policy: maka_network::Policy,
}

impl BatchTranscriberEngine {
    pub fn new(endpoint: ResolvedEndpoint, network_policy: maka_network::Policy) -> Self {
        let transcriber = transcriber_for(endpoint.protocol);
        Self {
            engine_id: format!("batch_{:?}", endpoint.protocol).to_ascii_lowercase(),
            transcriber,
            endpoint,
            network_policy,
        }
    }

    /// Concrete session constructor (also allows inspecting buffered PCM bytes in tests).
    pub fn start_batch_session(
        &self,
        config: VoiceSessionConfig,
    ) -> Result<BatchVoiceSession, VoiceError> {
        config.validate()?;
        let transcriber_caps = self.transcriber.capabilities();
        let model = self
            .endpoint
            .model
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        if transcriber_caps.requires_model && model.is_none() {
            return Err(TranscriptionError::MissingModel.into());
        }
        if let Some(model) = model
            && !self.transcriber.supports_batch_model(model)
        {
            return Err(TranscriptionError::InvalidInput(
                "Selected transcription model requires streaming and is not supported by batch dictation"
                    .into(),
            )
            .into());
        }
        let hints = build_transcription_hints(&config)?;
        let engine_caps = self.capabilities();
        let effective_max_wav_bytes = config.max_audio_bytes.min(engine_caps.max_audio_bytes);
        if effective_max_wav_bytes < WAV_HEADER_BYTES + PCM16_BYTES_PER_SAMPLE {
            return Err(VoiceError::InvalidConfig(
                "Effective WAV byte limit is too small to hold audio data".into(),
            ));
        }
        let effective_max_duration_ms = config.max_duration_ms.min(engine_caps.max_duration_ms);
        // Account for the 44-byte RIFF/WAVE header so encoded output never exceeds the ceiling.
        let max_pcm_bytes = (effective_max_wav_bytes - WAV_HEADER_BYTES) & !1;
        let lifecycle =
            VoiceSessionStateMachine::new(config.format, max_pcm_bytes, effective_max_duration_ms)?;

        Ok(BatchVoiceSession {
            format: config.format,
            hints,
            lifecycle,
            pcm_samples: Vec::new(),
            endpoint: self.endpoint.clone(),
            network_policy: self.network_policy.clone(),
        })
    }
}

impl VoiceEngine for BatchTranscriberEngine {
    fn engine_id(&self) -> &str {
        &self.engine_id
    }

    fn capabilities(&self) -> VoiceEngineCapabilities {
        let caps = self.transcriber.capabilities();
        VoiceEngineCapabilities {
            tier: VoiceBackendTier::Remote,
            streaming: false,
            built_in_vad: false,
            second_pass_refinement: false,
            vocabulary_biasing: caps.supports_prompt_hint,
            on_demand_runtime: false,
            max_audio_bytes: caps.max_wav_bytes.min(MAX_BATCH_WAV_BYTES),
            max_duration_ms: DEFAULT_MAX_SESSION_DURATION_MS,
        }
    }

    fn start_session(
        &self,
        config: VoiceSessionConfig,
    ) -> BoxFuture<'_, Result<Box<dyn VoiceSession>, VoiceError>> {
        Box::pin(async move {
            let session = self.start_batch_session(config)?;
            Ok(Box::new(session) as Box<dyn VoiceSession>)
        })
    }
}

/// Bounded PCM-buffering session that encodes a single WAV payload off-executor
/// and delegates HTTP delivery to `execute_transcription()` on `finish()`.
pub struct BatchVoiceSession {
    format: AudioFormat,
    hints: TranscriptionHints,
    lifecycle: VoiceSessionStateMachine,
    pcm_samples: Vec<i16>,
    endpoint: ResolvedEndpoint,
    network_policy: maka_network::Policy,
}

impl BatchVoiceSession {
    /// Current buffered PCM byte count. Drops to 0 immediately on `cancel()` or `finish()`.
    pub fn buffered_pcm_bytes(&self) -> usize {
        self.pcm_samples
            .len()
            .saturating_mul(PCM16_BYTES_PER_SAMPLE)
    }

    fn release_buffer(&mut self) {
        self.pcm_samples.clear();
        self.pcm_samples.shrink_to_fit();
    }
}

impl Drop for BatchVoiceSession {
    fn drop(&mut self) {
        let _ = self.cancel();
    }
}

impl VoiceSession for BatchVoiceSession {
    fn state(&self) -> VoiceSessionState {
        self.lifecycle.state()
    }

    fn push_audio(
        &mut self,
        chunk: AudioChunk,
    ) -> BoxFuture<'_, Result<Vec<TranscriptEvent>, VoiceError>> {
        Box::pin(async move {
            if !self.lifecycle.accept_chunk(&chunk)? {
                return Ok(Vec::new());
            }
            self.pcm_samples.extend_from_slice(chunk.samples());
            Ok(Vec::new())
        })
    }

    fn latest_partial(&self) -> Option<TranscriptEvent> {
        None
    }

    fn flush_endpoint(&mut self) -> BoxFuture<'_, Result<Option<TranscriptEvent>, VoiceError>> {
        Box::pin(async move {
            self.lifecycle.ensure_active()?;
            Ok(None)
        })
    }

    fn finish(&mut self) -> BoxFuture<'_, Result<TranscriptEvent, VoiceError>> {
        Box::pin(async move {
            self.lifecycle.ensure_active()?;
            if self.pcm_samples.is_empty() {
                return Err(VoiceError::EmptyAudio);
            }
            self.lifecycle.begin_finish()?;

            let samples = std::mem::take(&mut self.pcm_samples);
            let format = self.format;
            let hints = self.hints.clone();
            let endpoint = self.endpoint.clone();
            let network_policy = self.network_policy.clone();

            let outcome: Result<String, VoiceError> = async {
                // Keep PCM -> WAV encoding off Tokio worker threads; execute_transcription()
                // then handles wire encoding, transport timeouts, redirect denial, and bounded reads.
                let wav = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, VoiceError> {
                    let wav = encode_pcm16_wav(&samples, format)?;
                    drop(samples);
                    Ok(wav)
                })
                .await
                .map_err(|_| {
                    VoiceError::Transcription(TranscriptionError::InvalidInput(
                        "Invalid transcription payload".into(),
                    ))
                })??;

                let request = TranscriptionRequest {
                    audio: BatchAudio {
                        bytes: wav,
                        file_name: "speech.wav",
                        mime_type: "audio/wav",
                    },
                    endpoint,
                    hints,
                    network_policy,
                };
                Ok(execute_transcription(request).await?)
            }
            .await;

            match outcome {
                Ok(transcript) => self.lifecycle.complete_finish(transcript, false),
                Err(err) => {
                    self.lifecycle.fail_finish();
                    Err(err)
                }
            }
        })
    }

    fn cancel(&mut self) -> Option<TranscriptEvent> {
        self.release_buffer();
        self.lifecycle.cancel()
    }
}

fn build_transcription_hints(
    config: &VoiceSessionConfig,
) -> Result<TranscriptionHints, VoiceError> {
    let language = config
        .language_hint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let prompt_part = config
        .prompt_hint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let vocab = config.normalized_vocabulary_hints();

    let prompt = match (prompt_part, vocab.is_empty()) {
        (Some(p), true) => Some(p.to_owned()),
        (None, false) => Some(vocab.join(", ")),
        (Some(p), false) => Some(format!("{p}, {}", vocab.join(", "))),
        (None, true) => None,
    };

    if let Some(combined) = prompt.as_deref()
        && combined.chars().count() > MAX_DICTATION_PROMPT_CHARS
    {
        return Err(VoiceError::InvalidConfig(format!(
            "Combined prompt_hint and vocabulary_hints exceed {MAX_DICTATION_PROMPT_CHARS} characters"
        )));
    }

    Ok(TranscriptionHints { language, prompt })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictation::{DASHSCOPE_MAX_WAV_BYTES, DEEPSEEK_MAX_WAV_BYTES, OPENAI_MAX_WAV_BYTES};
    use maka_agent_facts::configuration::policy::{DictationAudioDestination, DictationProtocol};
    use reqwest::Url;
    use std::net::SocketAddr;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn loopback_endpoint(addr: SocketAddr, protocol: DictationProtocol) -> ResolvedEndpoint {
        let path = match protocol {
            DictationProtocol::DeepgramListenV1 => "/v1/listen",
            _ => "/v1/audio/transcriptions",
        };
        ResolvedEndpoint {
            url: Url::parse(&format!("http://{addr}{path}")).unwrap(),
            protocol,
            model: Some("whisper-1".into()),
            api_key: Some("secret-token".into()),
            is_loopback: true,
            audio_destination: DictationAudioDestination::HostLoopback,
        }
    }

    async fn read_http_request(socket: &mut tokio::net::TcpStream) -> Vec<u8> {
        let mut req_buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let mut expected_total: Option<usize> = None;
        loop {
            let n = socket.read(&mut chunk).await.unwrap();
            if n == 0 {
                break;
            }
            req_buf.extend_from_slice(&chunk[..n]);
            if expected_total.is_none()
                && let Some(header_end) = req_buf.windows(4).position(|w| w == b"\r\n\r\n")
            {
                let headers = String::from_utf8_lossy(&req_buf[..header_end]);
                let content_len = headers
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                expected_total = Some(header_end + 4 + content_len);
            }
            if let Some(total) = expected_total
                && req_buf.len() >= total
            {
                break;
            }
        }
        req_buf
    }

    #[tokio::test]
    async fn batch_adapter_encodes_valid_wav_and_transcribes_over_real_loopback_http() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let req = read_http_request(&mut socket).await;
            let req_text = String::from_utf8_lossy(&req);
            assert!(req_text.starts_with("POST /v1/audio/transcriptions HTTP/1.1"));
            assert!(req_text.contains("name=\"model\""));
            assert!(req_text.contains("whisper-1"));
            assert!(req_text.contains("name=\"language\""));
            assert!(req_text.contains("zh"));
            assert!(req_text.contains("name=\"prompt\""));
            assert!(req_text.contains("Maka, Qwen3-ASR"));

            let riff_pos = req
                .windows(4)
                .position(|w| w == b"RIFF")
                .expect("multipart upload must carry RIFF/WAVE bytes");
            let wav = &req[riff_pos..riff_pos + WAV_HEADER_BYTES + 12];
            assert_eq!(&wav[8..12], b"WAVE");
            assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 16_000);
            assert_eq!(u16::from_le_bytes(wav[22..24].try_into().unwrap()), 1);
            assert_eq!(u16::from_le_bytes(wav[34..36].try_into().unwrap()), 16);
            assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()), 12);
            assert_eq!(i16::from_le_bytes(wav[44..46].try_into().unwrap()), 100);
            assert_eq!(i16::from_le_bytes(wav[54..56].try_into().unwrap()), -600);

            let body = r#"{"text":"hello from loopback"}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(resp.as_bytes()).await.unwrap();
        });

        let engine = BatchTranscriberEngine::new(
            loopback_endpoint(addr, DictationProtocol::OpenaiAudioTranscriptions),
            maka_network::Policy::default(),
        );
        let caps = engine.capabilities();
        assert_eq!(caps.tier, VoiceBackendTier::Remote);
        assert!(!caps.streaming);
        assert!(!caps.built_in_vad);
        assert!(!caps.second_pass_refinement);
        assert!(caps.vocabulary_biasing);
        assert_eq!(caps.max_audio_bytes, OPENAI_MAX_WAV_BYTES);

        let config = VoiceSessionConfig {
            language_hint: Some("zh".into()),
            vocabulary_hints: vec!["Maka".into(), "Qwen3-ASR".into(), "Maka".into()],
            ..Default::default()
        };
        let mut session = engine.start_batch_session(config).unwrap();
        assert!(
            session
                .push_audio(
                    AudioChunk::pcm_16khz_mono(vec![100, -200, 300, -400], Some(0)).unwrap()
                )
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            session
                .push_audio(AudioChunk::pcm_16khz_mono(vec![500, -600], Some(1)).unwrap())
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(session.latest_partial(), None);
        assert_eq!(session.flush_endpoint().await.unwrap(), None);
        assert_eq!(session.buffered_pcm_bytes(), 12);

        let event = session.finish().await.unwrap();
        assert_eq!(
            event,
            TranscriptEvent::Final {
                text: "hello from loopback".into(),
                refined: false,
            }
        );
        assert_eq!(session.state(), VoiceSessionState::Finished);
        assert_eq!(session.buffered_pcm_bytes(), 0);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn batch_adapter_cancel_and_drop_never_contact_loopback_endpoint() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let engine = BatchTranscriberEngine::new(
            loopback_endpoint(addr, DictationProtocol::OpenaiAudioTranscriptions),
            maka_network::Policy::default(),
        );

        let mut session = engine
            .start_batch_session(VoiceSessionConfig::default())
            .unwrap();
        session
            .push_audio(AudioChunk::pcm_16khz_mono(vec![1_000; 1_600], None).unwrap())
            .await
            .unwrap();
        assert_eq!(session.buffered_pcm_bytes(), 3_200);

        assert_eq!(session.cancel(), Some(TranscriptEvent::Cancelled));
        assert_eq!(session.cancel(), None);
        assert_eq!(session.buffered_pcm_bytes(), 0);
        assert_eq!(session.state(), VoiceSessionState::Cancelled);
        assert_eq!(
            session
                .push_audio(AudioChunk::pcm_16khz_mono(vec![1; 16], None).unwrap())
                .await
                .unwrap_err(),
            VoiceError::SessionCancelled
        );
        assert_eq!(
            session.finish().await.unwrap_err(),
            VoiceError::SessionCancelled
        );
        drop(session);

        // Dropping an active session mid-recording also sends zero requests.
        {
            let mut dropped_session = engine
                .start_batch_session(VoiceSessionConfig::default())
                .unwrap();
            dropped_session
                .push_audio(AudioChunk::pcm_16khz_mono(vec![2_000; 800], None).unwrap())
                .await
                .unwrap();
        }

        // Confirm no TCP connection reached the loopback listener.
        assert!(
            tokio::time::timeout(Duration::from_millis(40), listener.accept())
                .await
                .is_err(),
            "cancelled or dropped sessions must never initiate HTTP requests"
        );
    }

    #[tokio::test]
    async fn batch_adapter_http_error_maps_and_converges_to_failed_terminal_state() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let _ = read_http_request(&mut socket).await;
            let body =
                r#"{"error":{"code":"upstream_overloaded","message":"secret internal trace"}}"#;
            let resp = format!(
                "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(resp.as_bytes()).await.unwrap();
        });

        let engine = BatchTranscriberEngine::new(
            loopback_endpoint(addr, DictationProtocol::OpenaiAudioTranscriptions),
            maka_network::Policy::default(),
        );
        let mut session = engine
            .start_batch_session(VoiceSessionConfig::default())
            .unwrap();
        session
            .push_audio(AudioChunk::pcm_16khz_mono(vec![500; 320], None).unwrap())
            .await
            .unwrap();

        let err = session.finish().await.unwrap_err();
        assert_eq!(err.code(), "dictation_service_unavailable");
        assert!(!err.to_string().contains("secret internal trace"));
        assert_eq!(session.state(), VoiceSessionState::Failed);
        assert_eq!(session.buffered_pcm_bytes(), 0);

        // Failed session is terminal: cancel() returns None instead of emitting stale Cancelled.
        assert_eq!(session.cancel(), None);
        assert_eq!(session.state(), VoiceSessionState::Failed);
        assert_eq!(
            session
                .push_audio(AudioChunk::pcm_16khz_mono(vec![1; 16], None).unwrap())
                .await
                .unwrap_err(),
            VoiceError::SessionFinished
        );
        assert_eq!(
            session.finish().await.unwrap_err(),
            VoiceError::SessionFinished
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn batch_adapter_enforces_wav_byte_ceiling_and_rejects_empty_audio() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let req = read_http_request(&mut socket).await;
            let header_end = req.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
            let raw_wav = &req[header_end + 4..];
            assert_eq!(raw_wav.len(), 244);
            assert_eq!(&raw_wav[0..4], b"RIFF");
            assert_eq!(&raw_wav[8..12], b"WAVE");

            let body =
                r#"{"results":{"channels":[{"alternatives":[{"transcript":"exact cap ok"}]}]}}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(resp.as_bytes()).await.unwrap();
        });

        let engine = BatchTranscriberEngine::new(
            loopback_endpoint(addr, DictationProtocol::DeepgramListenV1),
            maka_network::Policy::default(),
        );
        // 244-byte WAV ceiling => 200 PCM bytes (100 samples) after 44-byte WAV header.
        let mut session = engine
            .start_batch_session(VoiceSessionConfig {
                max_audio_bytes: 244,
                ..Default::default()
            })
            .unwrap();

        assert_eq!(session.finish().await.unwrap_err(), VoiceError::EmptyAudio);

        session
            .push_audio(AudioChunk::pcm_16khz_mono(vec![42; 100], None).unwrap())
            .await
            .unwrap();
        assert_eq!(session.buffered_pcm_bytes(), 200);

        assert_eq!(
            session
                .push_audio(AudioChunk::pcm_16khz_mono(vec![99], None).unwrap())
                .await
                .unwrap_err(),
            VoiceError::BufferLimitExceeded {
                limit_bytes: 200,
                attempted_bytes: 202,
            }
        );
        assert_eq!(session.buffered_pcm_bytes(), 200);

        assert_eq!(
            session.finish().await.unwrap(),
            TranscriptEvent::Final {
                text: "exact cap ok".into(),
                refined: false,
            }
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn batch_adapter_clamps_duration_and_validates_config_upfront() {
        let addr: SocketAddr = "127.0.0.1:9".parse().unwrap();
        let engine = BatchTranscriberEngine::new(
            loopback_endpoint(addr, DictationProtocol::OpenaiAudioTranscriptions),
            maka_network::Policy::default(),
        );

        // Request 300 s (valid in VoiceSessionConfig), clamped to engine's 120 s cap.
        let mut session = engine
            .start_batch_session(VoiceSessionConfig {
                max_duration_ms: 300_000,
                ..Default::default()
            })
            .unwrap();
        for i in 0..12u64 {
            session
                .push_audio(
                    AudioChunk::pcm_16khz_mono(vec![1i16; 160_000], Some(i * 10_000)).unwrap(),
                )
                .await
                .unwrap();
        }
        assert_eq!(
            session
                .push_audio(AudioChunk::pcm_16khz_mono(vec![1i16], Some(120_000)).unwrap())
                .await
                .unwrap_err(),
            VoiceError::DurationLimitExceeded {
                limit_ms: DEFAULT_MAX_SESSION_DURATION_MS,
                attempted_ms: DEFAULT_MAX_SESSION_DURATION_MS + 1,
            }
        );

        // WAV byte limit smaller than 44-byte header + 1 PCM sample fails closed in batch adapter.
        assert!(matches!(
            engine.start_batch_session(VoiceSessionConfig {
                max_audio_bytes: WAV_HEADER_BYTES,
                ..Default::default()
            }),
            Err(VoiceError::InvalidConfig(_))
        ));

        // Combined prompt_hint + vocabulary_hints obeys MAX_DICTATION_PROMPT_CHARS (1024).
        assert!(
            engine
                .start_batch_session(VoiceSessionConfig {
                    prompt_hint: Some("a".repeat(MAX_DICTATION_PROMPT_CHARS - 5)),
                    vocabulary_hints: vec!["xyz".into()],
                    ..Default::default()
                })
                .is_ok()
        );
        assert!(matches!(
            engine.start_batch_session(VoiceSessionConfig {
                prompt_hint: Some("a".repeat(MAX_DICTATION_PROMPT_CHARS - 4)),
                vocabulary_hints: vec!["xyz".into()],
                ..Default::default()
            }),
            Err(VoiceError::InvalidConfig(_))
        ));
        assert!(matches!(
            engine.start_batch_session(VoiceSessionConfig {
                vocabulary_hints: (0..20)
                    .map(|i| format!("term_{i:02}_{}", "x".repeat(52)))
                    .collect(),
                ..Default::default()
            }),
            Err(VoiceError::InvalidConfig(_))
        ));

        // Missing or blank model rejected upfront when requires_model == true.
        for missing_model in [None, Some("   ".to_owned())] {
            let mut ep = loopback_endpoint(addr, DictationProtocol::OpenaiAudioTranscriptions);
            ep.model = missing_model;
            let err = BatchTranscriberEngine::new(ep, maka_network::Policy::default())
                .start_session(VoiceSessionConfig::default())
                .await
                .err()
                .expect("requires_model=true must fail closed upfront");
            assert_eq!(
                err,
                VoiceError::Transcription(TranscriptionError::MissingModel)
            );
        }

        // Streaming-only model rejected upfront.
        let mut realtime_ep = loopback_endpoint(addr, DictationProtocol::DashscopeAsr);
        realtime_ep.model = Some("qwen3-asr-flash-realtime".into());
        let err = BatchTranscriberEngine::new(realtime_ep, maka_network::Policy::default())
            .start_session(VoiceSessionConfig::default())
            .await
            .err()
            .expect("realtime-only model must be rejected by batch adapter");
        assert_eq!(err.code(), "dictation_invalid_input");

        // Static protocol capability caps and requires_model=false (DeepSeek) allowed without model.
        let dashscope = BatchTranscriberEngine::new(
            loopback_endpoint(addr, DictationProtocol::DashscopeAsr),
            maka_network::Policy::default(),
        );
        assert_eq!(
            dashscope.capabilities().max_audio_bytes,
            DASHSCOPE_MAX_WAV_BYTES
        );

        let mut deepseek_ep = loopback_endpoint(addr, DictationProtocol::DeepseekToolsAsr);
        deepseek_ep.model = None;
        let deepseek = BatchTranscriberEngine::new(deepseek_ep, maka_network::Policy::default());
        assert_eq!(
            deepseek.capabilities().max_audio_bytes,
            DEEPSEEK_MAX_WAV_BYTES
        );
        assert!(!deepseek.capabilities().vocabulary_biasing);
        assert!(
            deepseek
                .start_session(VoiceSessionConfig::default())
                .await
                .is_ok()
        );
    }
}
