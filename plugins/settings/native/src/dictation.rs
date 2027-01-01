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

pub mod assets;
pub mod batch_adapter;
pub mod local_asr;
pub mod pipeline;
pub mod qwen3_asr;
pub mod silero_vad;
pub mod streaming;
mod transcribers;
pub mod vad;
pub mod voice_assets_service;

pub use transcribers::{
    DASHSCOPE_MAX_WAV_BYTES, DEEPGRAM_MAX_WAV_BYTES, PreparedBody, PreparedHttpRequest,
    SpeechTranscriber, TranscriberCapabilities, VOLCENGINE_MAX_WAV_BYTES, transcriber_for,
};

use crate::contract::{
    DictationChoice, DictationConnection, DictationInput, DictationPolishTargetSummary,
    DictationResolved, DictationStatus,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use maka_agent_facts::configuration::policy::{
    DictationAudioDestination, DictationPolicy, DictationProtocol, DictationTarget,
    MAX_DICTATION_LANGUAGE_CHARS, MAX_DICTATION_MODEL_CHARS, MAX_DICTATION_PROMPT_CHARS,
    normalize_dictation_optional_value,
};
use maka_agent_facts::configuration::{ConnectionCatalogEntry, ConnectionVersionBasis};
use maka_config::ConfigurationStore;
use maka_plugin_core::scope::Scope;
use maka_providers::AudioTranscriptionProtocol;
use reqwest::Url;
use serde_json::Value;
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;

pub const DEEPSEEK_MAX_WAV_BYTES: usize = 4_000_000;
pub const OPENAI_MAX_WAV_BYTES: usize = 25 * 1024 * 1024;
pub const MAX_DICTATION_AUDIO_BASE64_CHARS: usize = OPENAI_MAX_WAV_BYTES.div_ceil(3) * 4;
pub const MAX_TRANSCRIPTION_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const DEEPSEEK_ASR_URL: &str = "https://api.deepseek.com/v1/tools/asr";
const TRANSCRIPTION_TIMEOUT: Duration = Duration::from_secs(90);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_ERROR_CODE_CHARS: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TranscriptionError {
    InvalidInput(String),
    InvalidAudio(String),
    ConnectionChanged,
    ConnectionNotEligible(String),
    LoopbackNotAuthorized,
    UntrustedEndpoint(String),
    MissingCredential(String),
    MissingModel,
    NetworkConfig(String),
    HttpStatus {
        code: &'static str,
        status: u16,
        detail: Option<String>,
    },
    Transport {
        code: &'static str,
        message: String,
    },
    InvalidResponse(String),
}

impl TranscriptionError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidInput(_) => "dictation_invalid_input",
            Self::InvalidAudio(_) => "dictation_invalid_audio",
            Self::ConnectionChanged => "dictation_connection_changed",
            Self::ConnectionNotEligible(_) => "dictation_connection_not_eligible",
            Self::LoopbackNotAuthorized => "dictation_loopback_not_authorized",
            Self::UntrustedEndpoint(_) => "dictation_untrusted_endpoint",
            Self::MissingCredential(_) => "dictation_missing_credential",
            Self::MissingModel => "dictation_missing_model",
            Self::NetworkConfig(_) => "dictation_network_config",
            Self::HttpStatus { code, .. } => code,
            Self::Transport { code, .. } => code,
            Self::InvalidResponse(_) => "dictation_invalid_response",
        }
    }
}

impl fmt::Display for TranscriptionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(msg)
            | Self::InvalidAudio(msg)
            | Self::ConnectionNotEligible(msg)
            | Self::UntrustedEndpoint(msg)
            | Self::MissingCredential(msg)
            | Self::NetworkConfig(msg)
            | Self::InvalidResponse(msg) => write!(f, "{msg}"),
            Self::ConnectionChanged => {
                write!(f, "The selected transcription connection has changed")
            }
            Self::LoopbackNotAuthorized => write!(
                f,
                "Allow local loopback endpoints in Dictation settings before using this connection"
            ),
            Self::MissingModel => write!(
                f,
                "Configure a transcription model name in Dictation settings first"
            ),
            Self::HttpStatus { status, detail, .. } => {
                let summary = match *status {
                    401 | 403 => "Transcription authentication failed",
                    404 => "Transcription endpoint or model was not found",
                    413 => "Audio recording exceeds the provider size limit",
                    429 => "Transcription rate limit exceeded",
                    500..=599 => "Transcription service is temporarily unavailable",
                    _ => "Transcription request failed",
                };
                match detail.as_deref() {
                    Some(code) if !code.is_empty() => write!(f, "{summary} ({code})"),
                    _ if matches!(*status, 401 | 403 | 404 | 413 | 429 | 500..=599) => {
                        write!(f, "{summary}")
                    }
                    _ => write!(f, "{summary} (HTTP {status})"),
                }
            }
            Self::Transport { message, .. } => write!(f, "{message}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchAudio {
    pub bytes: Vec<u8>,
    pub file_name: &'static str,
    pub mime_type: &'static str,
}

impl BatchAudio {
    pub fn max_wav_bytes(protocol: DictationProtocol) -> usize {
        transcriber_for(protocol).capabilities().max_wav_bytes
    }

    pub fn max_base64_len(protocol: DictationProtocol) -> usize {
        Self::max_wav_bytes(protocol).div_ceil(3) * 4
    }

    pub fn from_base64_wav(
        encoded: &str,
        protocol: DictationProtocol,
    ) -> Result<Self, TranscriptionError> {
        let max_bytes = Self::max_wav_bytes(protocol);
        let max_encoded_len = Self::max_base64_len(protocol);
        // Reject oversized payloads before decoding so base64 allocation stays strictly bounded.
        if encoded.is_empty() || encoded.len() > max_encoded_len {
            return Err(TranscriptionError::InvalidAudio(
                "Invalid WAV recording".into(),
            ));
        }
        let wav = STANDARD
            .decode(encoded)
            .map_err(|_| TranscriptionError::InvalidAudio("Invalid recording".into()))?;
        if wav.len() < 12
            || wav.len() > max_bytes
            || !wav.starts_with(b"RIFF")
            || wav.get(8..12) != Some(b"WAVE")
        {
            return Err(TranscriptionError::InvalidAudio(
                "Invalid WAV recording".into(),
            ));
        }
        Ok(Self {
            bytes: wav,
            file_name: "speech.wav",
            mime_type: "audio/wav",
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TranscriptionHints {
    pub language: Option<String>,
    pub prompt: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct ResolvedEndpoint {
    pub url: Url,
    pub protocol: DictationProtocol,
    pub model: Option<String>,
    pub api_key: Option<String>,
    pub is_loopback: bool,
    pub audio_destination: DictationAudioDestination,
}

impl fmt::Debug for ResolvedEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedEndpoint")
            .field("url", &self.url)
            .field("protocol", &self.protocol)
            .field("model", &self.model)
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("is_loopback", &self.is_loopback)
            .field("audio_destination", &self.audio_destination)
            .finish()
    }
}

pub struct TranscriptionRequest {
    pub audio: BatchAudio,
    pub endpoint: ResolvedEndpoint,
    pub hints: TranscriptionHints,
    pub network_policy: maka_network::Policy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MultipartPayloadSpec {
    pub file_field: &'static str,
    pub file_name: &'static str,
    pub mime_type: &'static str,
    pub text_fields: Vec<(&'static str, String)>,
}

impl MultipartPayloadSpec {
    pub fn into_form(
        self,
        audio_bytes: Vec<u8>,
    ) -> Result<reqwest::multipart::Form, TranscriptionError> {
        let file = reqwest::multipart::Part::bytes(audio_bytes)
            .file_name(self.file_name)
            .mime_str(self.mime_type)
            .map_err(|_| TranscriptionError::InvalidAudio("Invalid WAV recording".into()))?;
        let mut form = reqwest::multipart::Form::new().part(self.file_field, file);
        for (name, value) in self.text_fields {
            form = form.text(name, value);
        }
        Ok(form)
    }
}

pub fn build_multipart_spec(
    audio: &BatchAudio,
    endpoint: &ResolvedEndpoint,
    hints: &TranscriptionHints,
) -> Result<MultipartPayloadSpec, TranscriptionError> {
    let prepared = transcriber_for(endpoint.protocol).build_request(
        BatchAudio {
            bytes: Vec::new(),
            file_name: audio.file_name,
            mime_type: audio.mime_type,
        },
        endpoint,
        hints,
    )?;
    match prepared.body {
        PreparedBody::Multipart { spec, .. } => Ok(spec),
        _ => Err(TranscriptionError::ConnectionNotEligible(
            "Selected protocol does not use multipart uploads".into(),
        )),
    }
}

pub fn build_http_client(
    is_loopback: bool,
    network_policy: &maka_network::Policy,
) -> Result<reqwest::Client, TranscriptionError> {
    let builder = if is_loopback {
        // Authorized loopback services bypass system, environment, and manual HTTP proxies.
        reqwest::Client::builder()
            .no_proxy()
            .retry(reqwest::retry::never())
            .connect_timeout(CONNECT_TIMEOUT)
    } else {
        network_policy.client_builder()
    };
    builder
        .timeout(TRANSCRIPTION_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| TranscriptionError::NetworkConfig("Invalid network configuration".into()))
}

enum EncodedBody {
    Multipart {
        spec: MultipartPayloadSpec,
        audio_bytes: Vec<u8>,
    },
    RawBytes {
        content_type: &'static str,
        bytes: Vec<u8>,
    },
}

struct EncodedHttpRequest {
    url: Url,
    headers: Vec<(&'static str, String)>,
    body: EncodedBody,
}

fn encode_prepared_request(
    prepared: PreparedHttpRequest,
) -> Result<EncodedHttpRequest, TranscriptionError> {
    let body = match prepared.body {
        PreparedBody::Multipart { spec, audio_bytes } => {
            EncodedBody::Multipart { spec, audio_bytes }
        }
        PreparedBody::RawBytes {
            content_type,
            bytes,
        } => EncodedBody::RawBytes {
            content_type,
            bytes,
        },
        PreparedBody::Json(payload) => {
            let bytes = serde_json::to_vec(&payload).map_err(|_| {
                TranscriptionError::InvalidInput("Invalid transcription payload".into())
            })?;
            EncodedBody::RawBytes {
                content_type: "application/json",
                bytes,
            }
        }
    };
    Ok(EncodedHttpRequest {
        url: prepared.url,
        headers: prepared.headers,
        body,
    })
}

pub async fn execute_transcription(
    request: TranscriptionRequest,
) -> Result<String, TranscriptionError> {
    let TranscriptionRequest {
        audio,
        endpoint,
        hints,
        network_policy,
    } = request;
    let is_loopback = endpoint.is_loopback;
    let transcriber = transcriber_for(endpoint.protocol);
    // Base64 encoding and JSON serialization of up to 25 MiB WAVs stay off Tokio worker threads.
    let encoded = tokio::task::spawn_blocking(move || {
        let prepared = transcriber.build_request(audio, &endpoint, &hints)?;
        encode_prepared_request(prepared)
    })
    .await
    .map_err(|_| TranscriptionError::InvalidInput("Invalid transcription payload".into()))??;
    execute_encoded_request(transcriber, encoded, is_loopback, &network_policy).await
}

async fn execute_encoded_request(
    transcriber: &'static dyn SpeechTranscriber,
    encoded: EncodedHttpRequest,
    is_loopback: bool,
    network_policy: &maka_network::Policy,
) -> Result<String, TranscriptionError> {
    let client = build_http_client(is_loopback, network_policy)?;
    let mut builder = client.post(encoded.url);
    for (name, value) in encoded.headers {
        builder = builder.header(name, value);
    }
    builder = match encoded.body {
        EncodedBody::Multipart { spec, audio_bytes } => {
            builder.multipart(spec.into_form(audio_bytes)?)
        }
        EncodedBody::RawBytes {
            content_type,
            bytes,
        } => builder.header("Content-Type", content_type).body(bytes),
    };
    let response = builder.send().await.map_err(|error| {
        if error.is_timeout() {
            TranscriptionError::Transport {
                code: "dictation_timeout",
                message: "Transcription request timed out".into(),
            }
        } else if is_loopback && error.is_connect() {
            TranscriptionError::Transport {
                code: "dictation_loopback_unreachable",
                message: "Could not connect to the local loopback transcription service".into(),
            }
        } else {
            TranscriptionError::Transport {
                code: "dictation_transport_error",
                message: "Transcription network request failed".into(),
            }
        }
    })?;
    let status = response.status();
    let headers = response.headers().clone();
    let body = read_bounded_response_body(response, MAX_TRANSCRIPTION_RESPONSE_BYTES).await?;
    transcriber.parse_response(status, &headers, &body)
}

async fn read_bounded_response_body(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, TranscriptionError> {
    if let Some(len) = response.content_length()
        && len > max_bytes as u64
    {
        return Err(TranscriptionError::InvalidResponse(
            "Transcription response exceeded size limit".into(),
        ));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| TranscriptionError::Transport {
            code: "dictation_transport_error",
            message: "Transcription network request failed".into(),
        })?
    {
        if body.len().saturating_add(chunk.len()) > max_bytes {
            return Err(TranscriptionError::InvalidResponse(
                "Transcription response exceeded size limit".into(),
            ));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

pub fn map_http_error(status: reqwest::StatusCode, body: &[u8]) -> TranscriptionError {
    let status_u16 = status.as_u16();
    let code = match status_u16 {
        401 | 403 => "dictation_auth_failed",
        404 => "dictation_endpoint_not_found",
        413 => "dictation_payload_too_large",
        429 => "dictation_rate_limited",
        500..=599 => "dictation_service_unavailable",
        _ => "dictation_http_error",
    };
    let detail = extract_error_detail(body);
    TranscriptionError::HttpStatus {
        code,
        status: status_u16,
        detail,
    }
}

fn sanitize_error_code(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_ERROR_CODE_CHARS {
        return None;
    }
    if trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        Some(trimmed.to_owned())
    } else {
        None
    }
}

/// Extract only a safe, bounded machine-readable upstream error code/type.
/// Raw upstream error messages and response bodies are never forwarded to users.
fn extract_error_detail(body: &[u8]) -> Option<String> {
    let value: Value = serde_json::from_slice(body).ok()?;
    let error = value.get("error");
    let candidate = error
        .and_then(|err| err.get("code"))
        .and_then(Value::as_str)
        .or_else(|| {
            error
                .and_then(|err| err.get("type"))
                .and_then(Value::as_str)
        })
        .or_else(|| value.get("code").and_then(Value::as_str))
        .or_else(|| value.get("err_code").and_then(Value::as_str))?;
    sanitize_error_code(candidate)
}

pub fn parse_transcript_response(body: &[u8]) -> Result<String, TranscriptionError> {
    let value: Value = serde_json::from_slice(body).map_err(|_| {
        TranscriptionError::InvalidResponse("Invalid transcription response".into())
    })?;
    value
        .get("text")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| TranscriptionError::InvalidResponse("Missing transcript".into()))
}

pub fn official_deepseek(row: &ConnectionCatalogEntry) -> bool {
    let provider = &row.provider;
    provider.name == "deepseek"
        && provider.package_id == maka_providers::api::ID
        && provider.entry_id == provider.package_id
        && provider.scope == Scope::Profile
        && matches!(
            row.configuration
                .get("baseUrl")
                .and_then(Value::as_str)
                .map(|url| url.trim().trim_end_matches('/')),
            Some("https://api.deepseek.com" | "https://api.deepseek.com/v1")
        )
}

fn is_forbidden_v4(ip: Ipv4Addr) -> bool {
    ip.is_unspecified() || ip.is_link_local() || ip.is_broadcast() || ip.is_multicast()
}

fn is_forbidden_v6(ip: Ipv6Addr) -> bool {
    let is_link_local = (ip.segments()[0] & 0xffc0) == 0xfe80;
    ip.is_unspecified()
        || ip.is_multicast()
        || is_link_local
        || ip.to_ipv4_mapped().is_some_and(is_forbidden_v4)
}

fn parse_host_ip(host: &str) -> Option<IpAddr> {
    let bare = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    bare.parse::<IpAddr>().ok()
}

pub fn is_loopback_url(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    if host.eq_ignore_ascii_case("localhost") || host.eq_ignore_ascii_case("localhost.") {
        return true;
    }
    match parse_host_ip(host) {
        Some(IpAddr::V4(ip)) => ip.is_loopback(),
        Some(IpAddr::V6(ip)) => {
            ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
        None => false,
    }
}

fn is_forbidden_url(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return true;
    };
    if host.is_empty() {
        return true;
    }
    match parse_host_ip(host) {
        Some(IpAddr::V4(ip)) => is_forbidden_v4(ip),
        Some(IpAddr::V6(ip)) => is_forbidden_v6(ip),
        None => false,
    }
}

fn parse_trusted_base_url(raw: &str) -> Result<Url, TranscriptionError> {
    let raw = raw.trim();
    if raw.is_empty() || raw.contains(['?', '#']) {
        return Err(TranscriptionError::UntrustedEndpoint(
            "Invalid transcription connection URL".into(),
        ));
    }
    let parsed = Url::parse(raw).map_err(|_| {
        TranscriptionError::UntrustedEndpoint("Invalid transcription connection URL".into())
    })?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || is_forbidden_url(&parsed)
    {
        return Err(TranscriptionError::UntrustedEndpoint(
            "Untrusted transcription connection URL".into(),
        ));
    }
    Ok(parsed)
}

pub fn endpoint_host_display(raw: &str) -> Option<String> {
    let parsed = parse_trusted_base_url(raw).ok()?;
    let host = parsed.host_str()?;
    Some(match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    })
}

pub fn resolve_transcription_url(
    base_url: &str,
    protocol: DictationProtocol,
    allow_loopback: bool,
) -> Result<(Url, bool, DictationAudioDestination), TranscriptionError> {
    transcriber_for(protocol).resolve_url(base_url, allow_loopback)
}

#[derive(Clone, Debug)]
struct ClassifiedConnection {
    supported_protocols: Vec<DictationProtocol>,
    default_protocol: DictationProtocol,
    default_model: Option<String>,
    audio_destination: DictationAudioDestination,
    is_loopback: bool,
    endpoint_host: Option<String>,
    api_key_required: bool,
}

fn classify_connection(row: &ConnectionCatalogEntry) -> Option<ClassifiedConnection> {
    if !row.enabled
        || row.provider.package_id != maka_providers::api::ID
        || row.provider.entry_id != row.provider.package_id
        || row.provider.scope != Scope::Profile
    {
        return None;
    }
    let info = maka_providers::dictation_provider_info(&row.provider.name)?;
    let base_url = row.configuration.get("baseUrl").and_then(Value::as_str)?;
    let parsed = parse_trusted_base_url(base_url).ok()?;
    let endpoint_host = endpoint_host_display(base_url);

    let protocol = match info.protocol {
        AudioTranscriptionProtocol::DeepseekToolsAsr => {
            if !official_deepseek(row) {
                return None;
            }
            return Some(ClassifiedConnection {
                supported_protocols: vec![DictationProtocol::DeepseekToolsAsr],
                default_protocol: DictationProtocol::DeepseekToolsAsr,
                default_model: None,
                audio_destination: DictationAudioDestination::RemoteEndpoint,
                is_loopback: false,
                endpoint_host,
                api_key_required: true,
            });
        }
        AudioTranscriptionProtocol::OpenaiAudioTranscriptions => {
            DictationProtocol::OpenaiAudioTranscriptions
        }
        AudioTranscriptionProtocol::DeepgramListenV1 => DictationProtocol::DeepgramListenV1,
        AudioTranscriptionProtocol::DashscopeAsr => DictationProtocol::DashscopeAsr,
        AudioTranscriptionProtocol::VolcengineAsrFlash => DictationProtocol::VolcengineAsrFlash,
    };

    let is_loopback = is_loopback_url(&parsed);
    if !is_loopback && parsed.scheme() != "https" {
        return None;
    }
    Some(ClassifiedConnection {
        supported_protocols: vec![protocol],
        default_protocol: protocol,
        default_model: info.default_model.map(str::to_owned),
        audio_destination: if is_loopback {
            DictationAudioDestination::HostLoopback
        } else {
            DictationAudioDestination::RemoteEndpoint
        },
        is_loopback,
        endpoint_host,
        api_key_required: !is_loopback && info.api_key_required,
    })
}

fn choice_blocked_reason(
    is_loopback: bool,
    allow_loopback: bool,
    api_key_required: bool,
    has_credential: bool,
) -> Option<String> {
    if is_loopback && !allow_loopback {
        Some("loopback_not_authorized".into())
    } else if api_key_required && !has_credential {
        Some("missing_credential".into())
    } else {
        None
    }
}

fn connection_endpoint_metadata(
    row: &ConnectionCatalogEntry,
) -> (Option<DictationAudioDestination>, Option<String>) {
    if row.provider.package_id == maka_providers::builtin_local::ID
        && row.provider.name == maka_providers::builtin_local::NAME
    {
        return (
            Some(DictationAudioDestination::HostLoopback),
            Some("local".to_owned()),
        );
    }
    let Some(base_url) = row.configuration.get("baseUrl").and_then(Value::as_str) else {
        return (None, None);
    };
    let Ok(parsed) = parse_trusted_base_url(base_url) else {
        return (None, None);
    };
    let destination = if is_loopback_url(&parsed) {
        Some(DictationAudioDestination::HostLoopback)
    } else if parsed.scheme() == "https" {
        Some(DictationAudioDestination::RemoteEndpoint)
    } else {
        None
    };
    (destination, endpoint_host_display(base_url))
}

/// On-demand dictation status query backed by a single atomic SQLite read
/// (policy + connection catalog + batched provider credential presence).
pub async fn dictation_status(store: &ConfigurationStore) -> Result<DictationStatus, String> {
    dictation_status_with_assets(store, None).await
}

pub async fn dictation_status_with_assets(
    store: &ConfigurationStore,
    voice_assets: Option<&voice_assets_service::VoiceAssetsCoordinator>,
) -> Result<DictationStatus, String> {
    let snapshot = store
        .dictation_catalog_snapshot()
        .await
        .map_err(|_| "settings_store_unavailable")?;
    let mut choices = Vec::new();
    for row in &snapshot.connections {
        let Some(classified) = classify_connection(row) else {
            continue;
        };
        let has_credential = snapshot
            .provider_credential_ids
            .contains(&row.connection_id);
        let blocked_reason = choice_blocked_reason(
            classified.is_loopback,
            snapshot.policy.allow_loopback,
            classified.api_key_required,
            has_credential,
        );
        choices.push(DictationChoice {
            name: row.name.clone(),
            provider_name: row.provider.name.clone(),
            basis: ConnectionVersionBasis {
                connection_id: row.connection_id.clone(),
                revision: row.revision,
            },
            supported_protocols: classified.supported_protocols,
            default_protocol: classified.default_protocol,
            default_model: classified.default_model,
            audio_destination: classified.audio_destination,
            endpoint_host: classified.endpoint_host,
            has_credential,
            api_key_required: classified.api_key_required,
            ready: blocked_reason.is_none(),
            blocked_reason,
        });
    }

    let local_native =
        if let Some(DictationTarget::LocalNative { model_id }) = &snapshot.policy.target {
            let local_model_id = model_id.clone();
            if let Some(coordinator) = voice_assets {
                Some(coordinator.local_asr_readiness(local_model_id, false).await)
            } else {
                let default_coordinator = voice_assets_service::VoiceAssetsCoordinator::new();
                Some(
                    default_coordinator
                        .local_asr_readiness(local_model_id, false)
                        .await,
                )
            }
        } else {
            None
        };

    let resolved = resolve_policy_choice(&snapshot.policy, &snapshot.connections, &choices);
    let polish_target = if snapshot.policy.polish.enabled {
        resolve_polish_target_summary(
            &snapshot.policy.polish,
            &snapshot.connections,
            snapshot.default_target.as_ref(),
        )
    } else {
        None
    };
    Ok(DictationStatus {
        revision: snapshot.policy_revision,
        policy: snapshot.policy,
        choices,
        resolved,
        local_native,
        polish_target,
    })
}

fn resolve_polish_target_summary(
    polish: &maka_agent_facts::configuration::policy::DictationPolishPolicy,
    connections: &[ConnectionCatalogEntry],
    default_target: Option<&maka_agent_facts::configuration::ConnectionTarget>,
) -> Option<DictationPolishTargetSummary> {
    let (connection_id, model_id) = match (&polish.connection_id, &polish.model_id) {
        (Some(conn_id), Some(model_id)) => (conn_id.as_str(), model_id.as_str()),
        _ => {
            let target = default_target?;
            (target.connection_id.as_str(), target.model_id.as_str())
        }
    };
    let row = connections.iter().find(|item| {
        item.connection_id == connection_id
            && item.enabled
            && item.enabled_model_ids.iter().any(|id| id == model_id)
    })?;
    let (audio_destination, endpoint_host) = connection_endpoint_metadata(row);
    let is_builtin_local = row.provider.package_id == maka_providers::builtin_local::ID
        && row.provider.name == maka_providers::builtin_local::NAME;
    Some(DictationPolishTargetSummary {
        connection_id: row.connection_id.clone(),
        connection_name: row.name.clone(),
        provider_name: row.provider.name.clone(),
        model_id: model_id.to_owned(),
        is_loopback: is_builtin_local
            || audio_destination == Some(DictationAudioDestination::HostLoopback),
        is_builtin_local,
        endpoint_host,
    })
}

pub(crate) async fn dictation_status_with_assets_json(
    store: &ConfigurationStore,
    voice_assets: Option<&voice_assets_service::VoiceAssetsCoordinator>,
) -> Result<Value, String> {
    let status = dictation_status_with_assets(store, voice_assets).await?;
    crate::connections::encode(status)
}

fn choice_auto_runnable(choice: &DictationChoice) -> bool {
    let transcriber = transcriber_for(choice.default_protocol);
    choice.ready
        && (!transcriber.capabilities().requires_model
            || choice
                .default_model
                .as_deref()
                .is_some_and(|model| transcriber.supports_batch_model(model)))
}

fn resolve_policy_choice(
    policy: &DictationPolicy,
    catalog_connections: &[ConnectionCatalogEntry],
    choices: &[DictationChoice],
) -> Option<DictationResolved> {
    if matches!(policy.target, Some(DictationTarget::LocalNative { .. })) {
        // Explicit on-device mode must never silently resolve to a cloud/remote connection.
        return None;
    }
    if let Some(DictationTarget::Connection {
        connection_id,
        protocol,
        model,
    }) = &policy.target
    {
        let requires_model = transcriber_for(*protocol).capabilities().requires_model;
        let requested_model = if requires_model {
            model
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        } else {
            None
        };
        if let Some(choice) = choices
            .iter()
            .find(|item| item.basis.connection_id == *connection_id)
        {
            let effective_model = if requires_model {
                requested_model.or_else(|| choice.default_model.clone())
            } else {
                None
            };
            let blocked_reason = if !choice.supported_protocols.contains(protocol) {
                Some("unsupported_protocol".into())
            } else if choice.blocked_reason.is_some() {
                choice.blocked_reason.clone()
            } else if requires_model && effective_model.is_none() {
                Some("missing_model".into())
            } else if let Some(model_name) = effective_model.as_deref()
                && !transcriber_for(*protocol).supports_batch_model(model_name)
            {
                Some("incompatible_model".into())
            } else {
                None
            };
            return Some(DictationResolved {
                connection_id: choice.basis.connection_id.clone(),
                name: Some(choice.name.clone()),
                provider_name: Some(choice.provider_name.clone()),
                basis: Some(choice.basis.clone()),
                protocol: *protocol,
                model: effective_model,
                audio_destination: Some(choice.audio_destination),
                endpoint_host: choice.endpoint_host.clone(),
                ready: blocked_reason.is_none(),
                blocked_reason,
            });
        }

        // Fail closed when an explicit target connection is disabled, missing, or ineligible.
        // Never silently fall back to another connection (e.g. from local loopback to cloud).
        if let Some(row) = catalog_connections
            .iter()
            .find(|item| item.connection_id == *connection_id)
        {
            let (audio_destination, endpoint_host) = connection_endpoint_metadata(row);
            let blocked_reason = if !row.enabled {
                "connection_disabled"
            } else {
                "connection_not_eligible"
            };
            return Some(DictationResolved {
                connection_id: row.connection_id.clone(),
                name: Some(row.name.clone()),
                provider_name: Some(row.provider.name.clone()),
                basis: Some(ConnectionVersionBasis {
                    connection_id: row.connection_id.clone(),
                    revision: row.revision,
                }),
                protocol: *protocol,
                model: requested_model,
                audio_destination,
                endpoint_host,
                ready: false,
                blocked_reason: Some(blocked_reason.into()),
            });
        }

        return Some(DictationResolved {
            connection_id: connection_id.clone(),
            name: None,
            provider_name: None,
            basis: None,
            protocol: *protocol,
            model: requested_model,
            audio_destination: None,
            endpoint_host: None,
            ready: false,
            blocked_reason: Some("connection_missing".into()),
        });
    }

    let runnable: Vec<&DictationChoice> = choices
        .iter()
        .filter(|choice| choice_auto_runnable(choice))
        .collect();
    if runnable.len() == 1 {
        let choice = runnable[0];
        return Some(DictationResolved {
            connection_id: choice.basis.connection_id.clone(),
            name: Some(choice.name.clone()),
            provider_name: Some(choice.provider_name.clone()),
            basis: Some(choice.basis.clone()),
            protocol: choice.default_protocol,
            model: choice.default_model.clone(),
            audio_destination: Some(choice.audio_destination),
            endpoint_host: choice.endpoint_host.clone(),
            ready: true,
            blocked_reason: None,
        });
    }
    None
}

/// V1 compatibility endpoint: strictly preserves the official DeepSeek-only contract
/// consumed by existing clients (including iOS DeepSeek consent UX).
pub(crate) async fn dictation_connections(store: &ConfigurationStore) -> Result<Value, String> {
    let snapshot = store
        .dictation_catalog_snapshot()
        .await
        .map_err(|_| "Could not read model connections")?;
    let options: Vec<DictationConnection> = snapshot
        .connections
        .into_iter()
        .filter(|row| {
            row.enabled
                && official_deepseek(row)
                && snapshot
                    .provider_credential_ids
                    .contains(&row.connection_id)
        })
        .map(|row| DictationConnection {
            name: row.name,
            basis: ConnectionVersionBasis {
                connection_id: row.connection_id,
                revision: row.revision,
            },
        })
        .collect();
    crate::connections::encode(options)
}

type ValidatedRequestHints = (Option<String>, Option<String>, Option<String>);

fn validate_request_hints(
    model: Option<String>,
    language: Option<String>,
    prompt: Option<String>,
) -> Result<ValidatedRequestHints, TranscriptionError> {
    let model = normalize_dictation_optional_value("model", model, MAX_DICTATION_MODEL_CHARS)
        .map_err(TranscriptionError::InvalidInput)?;
    let language =
        normalize_dictation_optional_value("language", language, MAX_DICTATION_LANGUAGE_CHARS)
            .map_err(TranscriptionError::InvalidInput)?;
    let prompt = normalize_dictation_optional_value("prompt", prompt, MAX_DICTATION_PROMPT_CHARS)
        .map_err(TranscriptionError::InvalidInput)?;
    Ok((model, language, prompt))
}

pub(crate) async fn transcribe_with_assets(
    store: &ConfigurationStore,
    voice_assets: Option<&voice_assets_service::VoiceAssetsCoordinator>,
    input: DictationInput,
    cancellation: tokio_util::sync::CancellationToken,
) -> Result<Value, String> {
    transcribe_inner_with_assets(store, voice_assets, input, cancellation)
        .await
        .map(Value::String)
        .map_err(|error| error.to_string())
}

pub async fn transcribe_inner(
    store: &ConfigurationStore,
    input: DictationInput,
) -> Result<String, TranscriptionError> {
    transcribe_inner_with_assets(
        store,
        None,
        input,
        tokio_util::sync::CancellationToken::new(),
    )
    .await
}

pub async fn transcribe_inner_with_assets(
    store: &ConfigurationStore,
    voice_assets: Option<&voice_assets_service::VoiceAssetsCoordinator>,
    input: DictationInput,
    cancellation: tokio_util::sync::CancellationToken,
) -> Result<String, TranscriptionError> {
    let policy = store
        .runtime_policy()
        .await
        .map_err(|_| TranscriptionError::NetworkConfig("Could not read dictation settings".into()))?
        .policy
        .dictation;

    let use_local_native = input.local_native
        || (input.connection.is_none()
            && matches!(policy.target, Some(DictationTarget::LocalNative { .. })));
    if use_local_native {
        let (input_model, input_language, _input_prompt) =
            validate_request_hints(input.model, input.language, input.prompt)?;
        let policy_model = match &policy.target {
            Some(DictationTarget::LocalNative { model_id }) => model_id.clone(),
            _ => None,
        };
        let (_, policy_language, _) = validate_request_hints(None, policy.language, policy.prompt)?;
        let effective_model = input_model.or(policy_model);
        let effective_language = input_language.or(policy_language);

        let encoded_audio = input.audio;
        if encoded_audio.is_empty() || encoded_audio.len() > MAX_DICTATION_AUDIO_BASE64_CHARS {
            return Err(TranscriptionError::InvalidAudio(
                "Invalid WAV recording".into(),
            ));
        }
        let wav_bytes = tokio::task::spawn_blocking(move || {
            STANDARD
                .decode(encoded_audio.as_bytes())
                .map_err(|_| TranscriptionError::InvalidAudio("Invalid WAV recording".into()))
        })
        .await
        .map_err(|_| TranscriptionError::InvalidAudio("Invalid recording".into()))??;

        let owned_default;
        let coordinator = match voice_assets {
            Some(existing) => existing,
            None => {
                owned_default = voice_assets_service::VoiceAssetsCoordinator::new();
                &owned_default
            }
        };
        return coordinator
            .transcribe_local_wav(
                wav_bytes,
                effective_model.as_deref(),
                effective_language,
                cancellation,
            )
            .await;
    }

    let connection = input.connection.ok_or_else(|| {
        TranscriptionError::ConnectionNotEligible(
            "Select a speech-to-text connection or enable on-device dictation".into(),
        )
    })?;
    let observation = store
        .observe_usage(connection)
        .await
        .map_err(|_| {
            TranscriptionError::ConnectionNotEligible("Could not read model connection".into())
        })?
        .ok_or(TranscriptionError::ConnectionChanged)?;
    let row = &observation.connection;
    let classified = classify_connection(row).ok_or_else(|| {
        TranscriptionError::ConnectionNotEligible(
            "Select an eligible speech-to-text connection".into(),
        )
    })?;

    let matching_policy_target = match &policy.target {
        Some(DictationTarget::Connection {
            connection_id,
            protocol,
            model,
        }) if *connection_id == row.connection_id => Some((*protocol, model.clone())),
        _ => None,
    };

    let protocol = input
        .protocol
        .or_else(|| matching_policy_target.as_ref().map(|(proto, _)| *proto))
        .unwrap_or(classified.default_protocol);

    if !classified.supported_protocols.contains(&protocol) {
        return Err(TranscriptionError::ConnectionNotEligible(
            "Selected protocol is not supported by this connection".into(),
        ));
    }

    let base_url = row
        .configuration
        .get("baseUrl")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            TranscriptionError::UntrustedEndpoint("Connection is missing baseUrl".into())
        })?;
    let (url, is_loopback, audio_destination) =
        resolve_transcription_url(base_url, protocol, policy.allow_loopback)?;

    let api_key = observation
        .provider_credential()
        .map_err(|_| TranscriptionError::MissingCredential("Could not read credential".into()))?
        .map(|cred| cred.secret);

    if classified.api_key_required && api_key.as_deref().is_none_or(str::is_empty) {
        return Err(TranscriptionError::MissingCredential(
            "Configure the connection API key in Models settings first".into(),
        ));
    }

    let (input_model, input_language, input_prompt) =
        validate_request_hints(input.model, input.language, input.prompt)?;
    let (policy_model, policy_language, policy_prompt) = validate_request_hints(
        matching_policy_target.and_then(|(_, saved)| saved),
        policy.language,
        policy.prompt,
    )?;

    let requires_model = transcriber_for(protocol).capabilities().requires_model;
    let model = if requires_model {
        input_model.or(policy_model).or(classified.default_model)
    } else {
        None
    };
    if requires_model && model.is_none() {
        return Err(TranscriptionError::MissingModel);
    }
    if let Some(model_name) = model.as_deref()
        && !transcriber_for(protocol).supports_batch_model(model_name)
    {
        return Err(TranscriptionError::InvalidInput(
            "Selected model is not supported for batch dictation".into(),
        ));
    }

    let hints = TranscriptionHints {
        language: input_language.or(policy_language),
        prompt: input_prompt.or(policy_prompt),
    };

    let encoded_audio = input.audio;
    if encoded_audio.is_empty() || encoded_audio.len() > BatchAudio::max_base64_len(protocol) {
        return Err(TranscriptionError::InvalidAudio(
            "Invalid WAV recording".into(),
        ));
    }
    let audio =
        tokio::task::spawn_blocking(move || BatchAudio::from_base64_wav(&encoded_audio, protocol))
            .await
            .map_err(|_| TranscriptionError::InvalidAudio("Invalid recording".into()))??;

    let network = &observation.network;
    let network_policy = if is_loopback {
        maka_network::Policy::default()
    } else {
        maka_network::Policy::from_host_settings(&network.proxy, network.password.as_deref())
            .await
            .map_err(|error| match error {
                maka_network::Error::ProxyDiscovery(_) => {
                    TranscriptionError::NetworkConfig("System proxy discovery failed".into())
                }
                _ => TranscriptionError::NetworkConfig("Invalid network configuration".into()),
            })?
    };

    let request = TranscriptionRequest {
        audio,
        endpoint: ResolvedEndpoint {
            url,
            protocol,
            model,
            api_key,
            is_loopback,
            audio_destination,
        },
        hints,
        network_policy,
    };
    execute_transcription(request).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::configuration::policy::{NetworkProxy, ProxyProtocol};
    use maka_agent_facts::configuration::{
        CatalogMutationResult, ConnectionCredentialKind, ConnectionCredentialTarget,
        CredentialLocator, CredentialMutationResult, CredentialVaultQueryResult,
        DeleteCredentialInput, RemoveCatalogConnectionInput,
    };
    use maka_agent_facts::oauth::{LoginStart, Target as OAuthTarget};
    use maka_agent_facts::provider::{AuthenticationInput, Credential as ProviderCredential};
    use maka_config::oauth::enrollment::{LoginCompletion, LoginPreparation};
    use maka_event_log::root::{RootNamespaces, RootOwner};
    use serde_json::json;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn sample_wav_bytes() -> Vec<u8> {
        let mut wav = Vec::from([
            b'R', b'I', b'F', b'F', 0x24, 0x00, 0x00, 0x00, b'W', b'A', b'V', b'E', b'f', b'm',
            b't', b' ', 0x10, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x80, 0x3e, 0x00, 0x00,
            0x00, 0x7d, 0x00, 0x00, 0x02, 0x00, 0x10, 0x00, b'd', b'a', b't', b'a', 0x00, 0x00,
            0x00, 0x00,
        ]);
        wav.extend_from_slice(&[0u8; 32]);
        wav
    }

    fn sample_wav_b64() -> String {
        STANDARD.encode(sample_wav_bytes())
    }

    async fn test_store() -> (tempfile::TempDir, Arc<ConfigurationStore>) {
        let temp = tempfile::tempdir().unwrap();
        let namespaces = RootNamespaces {
            ownership: temp.path().join("owners"),
            control: temp.path().join("control"),
        };
        let owner = Arc::new(RootOwner::create(&temp.path().join("root"), &namespaces).unwrap());
        let store = Arc::new(ConfigurationStore::for_root(owner).await.unwrap());
        (temp, store)
    }

    async fn add_api_connection(
        store: &Arc<ConfigurationStore>,
        name: &str,
        provider_name: &str,
        base_url: &str,
        api_key: Option<&str>,
    ) -> ConnectionVersionBasis {
        let expected_revision = store.catalog().await.unwrap().revision;
        let slug = name.to_ascii_lowercase().replace(' ', "-");
        let provider_json = json!({
            "scope": "profile",
            "packageId": maka_providers::api::ID,
            "entryId": maka_providers::api::ID,
            "name": provider_name,
        });
        let cfg_json = json!({ "baseUrl": base_url });
        let result = store
            .create_connection(
                serde_json::from_value(json!({
                    "expectedCatalogRevision": expected_revision,
                    "connection": {
                        "slug": slug,
                        "name": name,
                        "provider": provider_json,
                        "configuration": cfg_json,
                        "enabled": true,
                        "enabledModelIds": []
                    }
                }))
                .unwrap(),
            )
            .await
            .unwrap();
        let CatalogMutationResult::Committed {
            connection: Some(basis),
            ..
        } = result
        else {
            panic!("expected committed create_connection, got {result:?}");
        };
        if let Some(secret) = api_key {
            let target = ConnectionCredentialTarget {
                connection_id: basis.connection_id.clone(),
                revision: basis.revision,
                slug,
                provider: serde_json::from_value(provider_json).unwrap(),
                configuration: cfg_json.clone(),
            };
            let LoginPreparation::Ready(ticket) = store
                .prepare_oauth_login(LoginStart {
                    expected_credential: None,
                    attempt_id: uuid::Uuid::new_v4().to_string(),
                    target: OAuthTarget::Existing {
                        expected: target,
                        configuration: cfg_json,
                    },
                    authentication: AuthenticationInput {
                        method: "api-key".into(),
                        input: json!({}),
                    },
                })
                .await
                .unwrap()
            else {
                panic!("expected ready credential ticket");
            };
            assert!(ticket.claim().await.unwrap());
            assert!(matches!(
                ticket
                    .complete(
                        ProviderCredential {
                            secret: secret.into(),
                            refresh_at: None,
                        },
                        1,
                    )
                    .await
                    .unwrap(),
                LoginCompletion::Committed { .. }
            ));
        }
        basis
    }

    #[test]
    fn protocol_dispatch_and_multipart_specs() {
        let audio =
            BatchAudio::from_base64_wav(&sample_wav_b64(), DictationProtocol::DeepseekToolsAsr)
                .expect("valid wav");
        let deepseek_endpoint = ResolvedEndpoint {
            url: Url::parse(DEEPSEEK_ASR_URL).unwrap(),
            protocol: DictationProtocol::DeepseekToolsAsr,
            model: None,
            api_key: Some("sk-ds-super-secret".into()),
            is_loopback: false,
            audio_destination: DictationAudioDestination::RemoteEndpoint,
        };
        let hints = TranscriptionHints {
            language: Some("zh".into()),
            prompt: Some("Maka".into()),
        };

        // DeepSeek protocol sends only the WAV file part.
        let ds_spec = build_multipart_spec(&audio, &deepseek_endpoint, &hints).unwrap();
        assert_eq!(ds_spec.file_field, "file");
        assert_eq!(ds_spec.file_name, "speech.wav");
        assert_eq!(ds_spec.mime_type, "audio/wav");
        assert!(ds_spec.text_fields.is_empty());

        // OpenAI protocol sends model, response_format=json, and optional language/prompt.
        let openai_endpoint = ResolvedEndpoint {
            url: Url::parse("https://api.openai.com/v1/audio/transcriptions").unwrap(),
            protocol: DictationProtocol::OpenaiAudioTranscriptions,
            model: Some("gpt-4o-mini-transcribe".into()),
            api_key: Some("sk-oa-super-secret".into()),
            is_loopback: false,
            audio_destination: DictationAudioDestination::RemoteEndpoint,
        };
        let oa_spec = build_multipart_spec(&audio, &openai_endpoint, &hints).unwrap();
        assert_eq!(
            oa_spec.text_fields,
            vec![
                ("model", "gpt-4o-mini-transcribe".to_owned()),
                ("response_format", "json".to_owned()),
                ("language", "zh".to_owned()),
                ("prompt", "Maka".to_owned()),
            ]
        );

        let missing_model = ResolvedEndpoint {
            model: None,
            ..openai_endpoint
        };
        assert_eq!(
            build_multipart_spec(&audio, &missing_model, &hints),
            Err(TranscriptionError::MissingModel)
        );
    }

    #[test]
    fn resolved_endpoint_debug_redacts_api_key() {
        let endpoint = ResolvedEndpoint {
            url: Url::parse("https://api.openai.com/v1/audio/transcriptions").unwrap(),
            protocol: DictationProtocol::OpenaiAudioTranscriptions,
            model: Some("gpt-4o-mini-transcribe".into()),
            api_key: Some("sk-live-secret-9999".into()),
            is_loopback: false,
            audio_destination: DictationAudioDestination::RemoteEndpoint,
        };
        let debug = format!("{endpoint:?}");
        assert!(debug.contains("[REDACTED]"), "debug={debug}");
        assert!(
            !debug.contains("sk-live-secret-9999"),
            "plaintext secret leaked in Debug: {debug}"
        );
    }

    #[test]
    fn http_error_mapping_redacts_raw_upstream_messages() {
        let auth = map_http_error(
            reqwest::StatusCode::UNAUTHORIZED,
            br#"{"error":{"code":"invalid_api_key","message":"Incorrect API key provided: sk-secret-123456"}}"#,
        );
        assert_eq!(auth.code(), "dictation_auth_failed");
        let rendered = auth.to_string();
        assert_eq!(
            rendered,
            "Transcription authentication failed (invalid_api_key)"
        );
        assert!(!rendered.contains("sk-secret-123456"));

        // Arbitrary raw error prose without a safe error code must never be surfaced.
        let leaky = map_http_error(
            reqwest::StatusCode::BAD_REQUEST,
            br#"{"error":{"message":"Bearer sk-leak-token internal stack trace /etc/passwd"}}"#,
        );
        assert_eq!(leaky.code(), "dictation_http_error");
        let leaky_rendered = leaky.to_string();
        assert_eq!(leaky_rendered, "Transcription request failed (HTTP 400)");
        assert!(!leaky_rendered.contains("sk-leak-token"));
        assert!(!leaky_rendered.contains("stack trace"));

        // Overlong or whitespace-containing error codes are rejected.
        let bad_code = map_http_error(
            reqwest::StatusCode::NOT_FOUND,
            br#"{"error":{"code":"model not found with spaces"}}"#,
        );
        assert_eq!(bad_code.code(), "dictation_endpoint_not_found");
        assert_eq!(
            bad_code.to_string(),
            "Transcription endpoint or model was not found"
        );

        let too_large = map_http_error(reqwest::StatusCode::PAYLOAD_TOO_LARGE, b"");
        assert_eq!(too_large.code(), "dictation_payload_too_large");

        let rate = map_http_error(reqwest::StatusCode::TOO_MANY_REQUESTS, b"");
        assert_eq!(rate.code(), "dictation_rate_limited");

        let down = map_http_error(reqwest::StatusCode::BAD_GATEWAY, b"<html>502</html>");
        assert_eq!(down.code(), "dictation_service_unavailable");
        assert_eq!(
            down.to_string(),
            "Transcription service is temporarily unavailable"
        );
    }

    #[test]
    fn url_trust_boundary_and_loopback_gate() {
        let (ds_url, ds_loopback, ds_dest) = resolve_transcription_url(
            "https://api.deepseek.com",
            DictationProtocol::DeepseekToolsAsr,
            false,
        )
        .unwrap();
        assert_eq!(ds_url.as_str(), DEEPSEEK_ASR_URL);
        assert!(!ds_loopback);
        assert_eq!(ds_dest, DictationAudioDestination::RemoteEndpoint);

        assert!(matches!(
            resolve_transcription_url(
                "https://evil.example.com/v1",
                DictationProtocol::DeepseekToolsAsr,
                true,
            ),
            Err(TranscriptionError::UntrustedEndpoint(_))
        ));

        let (oa_url, oa_loopback, oa_dest) = resolve_transcription_url(
            "https://api.groq.com/openai/v1",
            DictationProtocol::OpenaiAudioTranscriptions,
            false,
        )
        .unwrap();
        assert_eq!(
            oa_url.as_str(),
            "https://api.groq.com/openai/v1/audio/transcriptions"
        );
        assert!(!oa_loopback);
        assert_eq!(oa_dest, DictationAudioDestination::RemoteEndpoint);

        // Plain HTTP remote endpoint is rejected.
        assert!(matches!(
            resolve_transcription_url(
                "http://api.example.com/v1",
                DictationProtocol::OpenaiAudioTranscriptions,
                true,
            ),
            Err(TranscriptionError::UntrustedEndpoint(_))
        ));

        // Forbidden metadata / link-local / unspecified IPs are rejected.
        for bad in [
            "http://169.254.169.254/latest",
            "http://0.0.0.0:8000/v1",
            "https://user:pass@api.openai.com/v1",
            "https://api.openai.com/v1?foo=bar",
            "http://[::]/v1",
        ] {
            assert!(
                matches!(
                    resolve_transcription_url(
                        bad,
                        DictationProtocol::OpenaiAudioTranscriptions,
                        true,
                    ),
                    Err(TranscriptionError::UntrustedEndpoint(_))
                ),
                "expected {bad} to be rejected"
            );
        }

        // Loopback is blocked unless allow_loopback is true.
        assert_eq!(
            resolve_transcription_url(
                "http://127.0.0.1:8000/v1",
                DictationProtocol::OpenaiAudioTranscriptions,
                false,
            ),
            Err(TranscriptionError::LoopbackNotAuthorized)
        );
        let (lb_url, lb_flag, lb_dest) = resolve_transcription_url(
            "http://127.0.0.1:8000/v1",
            DictationProtocol::OpenaiAudioTranscriptions,
            true,
        )
        .unwrap();
        assert_eq!(
            lb_url.as_str(),
            "http://127.0.0.1:8000/v1/audio/transcriptions"
        );
        assert!(lb_flag);
        assert_eq!(lb_dest, DictationAudioDestination::HostLoopback);
    }

    #[test]
    fn base64_ceiling_matches_full_25_mib_wav_and_rejects_oversized() {
        assert_eq!(
            BatchAudio::max_base64_len(DictationProtocol::OpenaiAudioTranscriptions),
            34_952_536
        );
        assert_eq!(MAX_DICTATION_AUDIO_BASE64_CHARS, 34_952_536);

        // Full 25 MiB WAV fits within the exact Base64 ceiling and decodes cleanly.
        let mut full_wav = vec![0u8; OPENAI_MAX_WAV_BYTES];
        full_wav[0..4].copy_from_slice(b"RIFF");
        full_wav[8..12].copy_from_slice(b"WAVE");
        let full_b64 = STANDARD.encode(&full_wav);
        assert_eq!(full_b64.len(), MAX_DICTATION_AUDIO_BASE64_CHARS);
        let decoded =
            BatchAudio::from_base64_wav(&full_b64, DictationProtocol::OpenaiAudioTranscriptions)
                .expect("exact 25 MiB WAV must be accepted");
        assert_eq!(decoded.bytes.len(), OPENAI_MAX_WAV_BYTES);

        // 1 byte over 25 MiB exceeds the Base64 pre-check limit before decode.
        let over_openai = "A".repeat(MAX_DICTATION_AUDIO_BASE64_CHARS + 4);
        assert!(matches!(
            BatchAudio::from_base64_wav(&over_openai, DictationProtocol::OpenaiAudioTranscriptions,),
            Err(TranscriptionError::InvalidAudio(_))
        ));

        let over_deepseek =
            "A".repeat(BatchAudio::max_base64_len(DictationProtocol::DeepseekToolsAsr) + 4);
        assert!(matches!(
            BatchAudio::from_base64_wav(&over_deepseek, DictationProtocol::DeepseekToolsAsr),
            Err(TranscriptionError::InvalidAudio(_))
        ));

        // DashScope inline Data URI stays within the 10 MB ceiling after Base64 expansion.
        assert_eq!(
            BatchAudio::max_wav_bytes(DictationProtocol::DashscopeAsr),
            DASHSCOPE_MAX_WAV_BYTES
        );
        assert_eq!(DASHSCOPE_MAX_WAV_BYTES, 7 * 1024 * 1024);
        let dashscope_max_b64 = BatchAudio::max_base64_len(DictationProtocol::DashscopeAsr);
        assert!("data:audio/wav;base64,".len() + dashscope_max_b64 <= 10_000_000);

        let mut full_dashscope_wav = vec![0u8; DASHSCOPE_MAX_WAV_BYTES];
        full_dashscope_wav[0..4].copy_from_slice(b"RIFF");
        full_dashscope_wav[8..12].copy_from_slice(b"WAVE");
        let full_dashscope_b64 = STANDARD.encode(&full_dashscope_wav);
        assert_eq!(full_dashscope_b64.len(), dashscope_max_b64);
        let decoded_dashscope =
            BatchAudio::from_base64_wav(&full_dashscope_b64, DictationProtocol::DashscopeAsr)
                .expect("exact 7 MiB WAV must be accepted for DashScope");
        assert_eq!(decoded_dashscope.bytes.len(), DASHSCOPE_MAX_WAV_BYTES);

        let over_dashscope = "A".repeat(dashscope_max_b64 + 4);
        assert!(matches!(
            BatchAudio::from_base64_wav(&over_dashscope, DictationProtocol::DashscopeAsr),
            Err(TranscriptionError::InvalidAudio(_))
        ));
    }

    #[test]
    fn request_hint_validation_matches_policy_limits() {
        assert!(validate_request_hints(Some("whisper-1\x00".into()), None, None).is_err());
        assert!(validate_request_hints(None, Some("zh\n".into()), None).is_err());
        assert!(
            validate_request_hints(None, None, Some("a".repeat(MAX_DICTATION_PROMPT_CHARS + 1)))
                .is_err()
        );
        assert_eq!(
            validate_request_hints(
                Some("  whisper-1  ".into()),
                Some("  en  ".into()),
                Some("  Maka  ".into()),
            )
            .unwrap(),
            (
                Some("whisper-1".into()),
                Some("en".into()),
                Some("Maka".into()),
            )
        );
    }

    #[tokio::test]
    async fn v1_dictation_connections_stays_deepseek_only_while_choices_are_explicit() {
        let (_temp, store) = test_store().await;

        let ds = add_api_connection(
            &store,
            "DeepSeek Official",
            "deepseek",
            "https://api.deepseek.com",
            Some("sk-ds"),
        )
        .await;
        let _oa = add_api_connection(
            &store,
            "OpenAI Cloud",
            "openai",
            "https://api.openai.com/v1",
            Some("sk-oa"),
        )
        .await;
        let _coding = add_api_connection(
            &store,
            "Tencent Coding",
            "tencent-coding-plan",
            "https://api.lkeap.cloud.tencent.com/coding/v3",
            Some("sk-tc"),
        )
        .await;
        let _openrouter = add_api_connection(
            &store,
            "OpenRouter",
            "openrouter",
            "https://openrouter.ai/api/v1",
            Some("sk-or"),
        )
        .await;
        let _ollama = add_api_connection(
            &store,
            "Local Ollama",
            "ollama",
            "http://127.0.0.1:11434/v1",
            None,
        )
        .await;
        let _custom_lb = add_api_connection(
            &store,
            "Local Whisper",
            "openai-compatible",
            "http://127.0.0.1:8000/v1",
            None,
        )
        .await;

        // V1 dictationConnections must ONLY return official DeepSeek connections so iOS consent UX stays accurate.
        let v1_val = dictation_connections(&store).await.unwrap();
        let v1 = v1_val.as_array().unwrap();
        assert_eq!(v1.len(), 1, "V1 dictationConnections must be DeepSeek-only");
        assert_eq!(v1[0]["name"], "DeepSeek Official");
        assert_eq!(v1[0]["basis"]["connectionId"], ds.connection_id);

        // New choices list contains ONLY explicit ASR providers (DeepSeek, OpenAI, custom openai-compatible).
        // Non-ASR providers (tencent-coding-plan, openrouter, ollama) are excluded.
        let status = dictation_status(&store).await.unwrap();
        let names: Vec<&str> = status
            .choices
            .iter()
            .map(|c| c.provider_name.as_str())
            .collect();
        assert_eq!(names, vec!["deepseek", "openai", "openai-compatible"]);
        // Multiple ready runnable choices with policy.target == None -> no silent auto-pick.
        assert!(status.resolved.is_none());
    }

    #[tokio::test]
    async fn explicit_policy_target_fails_closed_when_disabled_deleted_or_unauthorized() {
        let (_temp, store) = test_store().await;

        let _oa = add_api_connection(
            &store,
            "OpenAI Cloud",
            "openai",
            "https://api.openai.com/v1",
            Some("sk-oa"),
        )
        .await;
        let lb = add_api_connection(
            &store,
            "Local Whisper",
            "openai-compatible",
            "http://127.0.0.1:8000/v1",
            None,
        )
        .await;

        // 1. Explicit loopback target with allow_loopback=false -> blocked (loopback_not_authorized), NEVER falls back to OpenAI.
        store
            .set_dictation(
                0,
                DictationPolicy {
                    target: Some(DictationTarget::Connection {
                        connection_id: lb.connection_id.clone(),
                        protocol: DictationProtocol::OpenaiAudioTranscriptions,
                        model: Some("whisper-large-v3".into()),
                    }),
                    allow_loopback: false,
                    language: None,
                    prompt: None,
                    polish: Default::default(),
                },
            )
            .await
            .unwrap();
        let status = dictation_status(&store).await.unwrap();
        assert_eq!(status.revision, 1);
        let resolved = status.resolved.expect("explicit target must stay pinned");
        assert_eq!(resolved.connection_id, lb.connection_id);
        assert!(!resolved.ready);
        assert_eq!(
            resolved.audio_destination,
            Some(DictationAudioDestination::HostLoopback)
        );
        assert_eq!(
            resolved.blocked_reason.as_deref(),
            Some("loopback_not_authorized")
        );

        // 2. Enable allow_loopback -> ready on loopback.
        store
            .set_dictation(
                1,
                DictationPolicy {
                    target: Some(DictationTarget::Connection {
                        connection_id: lb.connection_id.clone(),
                        protocol: DictationProtocol::OpenaiAudioTranscriptions,
                        model: Some("whisper-large-v3".into()),
                    }),
                    allow_loopback: true,
                    language: None,
                    prompt: None,
                    polish: Default::default(),
                },
            )
            .await
            .unwrap();
        let resolved = dictation_status(&store).await.unwrap().resolved.unwrap();
        assert!(resolved.ready);
        assert_eq!(
            resolved.audio_destination,
            Some(DictationAudioDestination::HostLoopback)
        );

        // 3. Disable the loopback connection -> fail closed with connection_disabled, NEVER fall back to OpenAI!
        let CatalogMutationResult::Committed {
            connection: Some(disabled_basis),
            ..
        } = store
            .update_connection(
                serde_json::from_value(json!({
                    "expected": lb,
                    "changes": { "enabled": false }
                }))
                .unwrap(),
            )
            .await
            .unwrap()
        else {
            panic!("expected committed disable update");
        };
        let resolved = dictation_status(&store)
            .await
            .unwrap()
            .resolved
            .expect("disabled target must fail closed, not return None");
        assert_eq!(resolved.connection_id, lb.connection_id);
        assert!(!resolved.ready);
        assert_eq!(
            resolved.audio_destination,
            Some(DictationAudioDestination::HostLoopback)
        );
        assert_eq!(
            resolved.blocked_reason.as_deref(),
            Some("connection_disabled")
        );

        // 4. Delete the loopback connection -> fail closed with connection_missing, NEVER fall back to OpenAI!
        let removed = store
            .remove_connection(RemoveCatalogConnectionInput {
                expected: disabled_basis,
            })
            .await
            .unwrap();
        assert!(matches!(removed, CatalogMutationResult::Committed { .. }));
        let resolved = dictation_status(&store)
            .await
            .unwrap()
            .resolved
            .expect("deleted target must fail closed, not return None");
        assert_eq!(resolved.connection_id, lb.connection_id);
        assert!(resolved.basis.is_none());
        assert!(resolved.audio_destination.is_none());
        assert!(!resolved.ready);
        assert_eq!(
            resolved.blocked_reason.as_deref(),
            Some("connection_missing")
        );
    }

    #[tokio::test]
    async fn custom_openai_compatible_without_model_is_not_auto_picked_as_ready() {
        let (_temp, store) = test_store().await;

        let lb = add_api_connection(
            &store,
            "Local Whisper",
            "openai-compatible",
            "http://127.0.0.1:8000/v1",
            None,
        )
        .await;
        store
            .set_dictation(
                0,
                DictationPolicy {
                    target: None,
                    allow_loopback: true,
                    language: None,
                    prompt: None,
                    polish: Default::default(),
                },
            )
            .await
            .unwrap();
        let status = dictation_status(&store).await.unwrap();
        assert_eq!(status.choices.len(), 1);
        assert!(status.choices[0].default_model.is_none());
        assert!(
            status.resolved.is_none(),
            "connection with no default model must not auto-resolve as ready"
        );

        // Selecting it explicitly without model yields blocked_reason=missing_model.
        store
            .set_dictation(
                1,
                DictationPolicy {
                    target: Some(DictationTarget::Connection {
                        connection_id: lb.connection_id.clone(),
                        protocol: DictationProtocol::OpenaiAudioTranscriptions,
                        model: None,
                    }),
                    allow_loopback: true,
                    language: None,
                    prompt: None,
                    polish: Default::default(),
                },
            )
            .await
            .unwrap();
        let resolved = dictation_status(&store).await.unwrap().resolved.unwrap();
        assert!(!resolved.ready);
        assert_eq!(resolved.blocked_reason.as_deref(), Some("missing_model"));
    }

    #[tokio::test]
    async fn loopback_transcription_bypasses_proxy_and_decodes_via_spawn_blocking() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut req_buf = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let n = socket.read(&mut chunk).await.unwrap();
                if n == 0 {
                    break;
                }
                req_buf.extend_from_slice(&chunk[..n]);
                if req_buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    // Read body briefly until multipart closing boundary arrives.
                    if req_buf.windows(4).any(|w| w == b"--\r\n") {
                        break;
                    }
                }
            }
            let req_text = String::from_utf8_lossy(&req_buf);
            assert!(req_text.starts_with("POST /v1/audio/transcriptions HTTP/1.1"));
            assert!(req_text.contains("name=\"model\""));
            assert!(req_text.contains("whisper-large-v3"));
            assert!(req_text.contains("name=\"language\""));
            assert!(req_text.contains("zh"));
            assert!(req_text.contains("name=\"prompt\""));
            assert!(req_text.contains("Maka"));

            let body = r#"{"text":"你好 Maka"}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(resp.as_bytes()).await.unwrap();
        });

        let (_temp, store) = test_store().await;
        // Configure an unreachable manual proxy to verify loopback bypasses proxy settings.
        store
            .set_network_proxy(
                0,
                NetworkProxy {
                    enabled: true,
                    protocol: ProxyProtocol::Http,
                    host: "127.0.0.1".into(),
                    port: 1,
                    auth_enabled: false,
                    username: String::new(),
                    bypass_list: vec![],
                    auto_bypass_domains: vec![],
                },
            )
            .await
            .unwrap();

        let lb = add_api_connection(
            &store,
            "Local Whisper",
            "openai-compatible",
            &format!("http://{addr}/v1"),
            None,
        )
        .await;

        // Blocked while allow_loopback is false.
        let blocked = transcribe_inner(
            &store,
            DictationInput {
                connection: Some(lb.clone()),
                local_native: false,
                audio: sample_wav_b64(),
                protocol: Some(DictationProtocol::OpenaiAudioTranscriptions),
                model: Some("whisper-large-v3".into()),
                language: None,
                prompt: None,
            },
        )
        .await;
        assert_eq!(blocked, Err(TranscriptionError::LoopbackNotAuthorized));

        // Authorize loopback and set hints in policy.
        store
            .set_dictation(
                1,
                DictationPolicy {
                    target: Some(DictationTarget::Connection {
                        connection_id: lb.connection_id.clone(),
                        protocol: DictationProtocol::OpenaiAudioTranscriptions,
                        model: Some("whisper-large-v3".into()),
                    }),
                    allow_loopback: true,
                    language: Some("zh".into()),
                    prompt: Some("Maka".into()),
                    polish: Default::default(),
                },
            )
            .await
            .unwrap();

        let transcript = transcribe_inner(
            &store,
            DictationInput {
                connection: Some(lb),
                local_native: false,
                audio: sample_wav_b64(),
                protocol: None,
                model: None,
                language: None,
                prompt: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(transcript, "你好 Maka");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn oversized_response_body_is_rejected() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut req_buf = [0u8; 4096];
            let _ = socket.read(&mut req_buf).await;
            let oversized = vec![b'x'; MAX_TRANSCRIPTION_RESPONSE_BYTES + 1024];
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                oversized.len()
            );
            let _ = socket.write_all(header.as_bytes()).await;
            let _ = socket.write_all(&oversized).await;
        });

        let (_temp, store) = test_store().await;
        let lb = add_api_connection(
            &store,
            "Oversized Local",
            "openai-compatible",
            &format!("http://{addr}/v1"),
            None,
        )
        .await;
        store
            .set_dictation(
                0,
                DictationPolicy {
                    target: Some(DictationTarget::Connection {
                        connection_id: lb.connection_id.clone(),
                        protocol: DictationProtocol::OpenaiAudioTranscriptions,
                        model: Some("whisper-1".into()),
                    }),
                    allow_loopback: true,
                    language: None,
                    prompt: None,
                    polish: Default::default(),
                },
            )
            .await
            .unwrap();

        let err = transcribe_inner(
            &store,
            DictationInput {
                connection: Some(lb),
                local_native: false,
                audio: sample_wav_b64(),
                protocol: None,
                model: None,
                language: None,
                prompt: None,
            },
        )
        .await
        .unwrap_err();
        assert_eq!(err.code(), "dictation_invalid_response");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn oversized_chunked_response_body_without_content_length_is_rejected() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut req_buf = [0u8; 4096];
            let _ = socket.read(&mut req_buf).await;
            let header = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
            let _ = socket.write_all(header.as_bytes()).await;
            let chunk = vec![b'x'; 64 * 1024];
            let chunk_header = format!("{:x}\r\n", chunk.len());
            let chunks_needed = (MAX_TRANSCRIPTION_RESPONSE_BYTES / chunk.len()) + 2;
            for _ in 0..chunks_needed {
                if socket.write_all(chunk_header.as_bytes()).await.is_err() {
                    break;
                }
                if socket.write_all(&chunk).await.is_err() {
                    break;
                }
                if socket.write_all(b"\r\n").await.is_err() {
                    break;
                }
            }
            let _ = socket.write_all(b"0\r\n\r\n").await;
        });

        let (_temp, store) = test_store().await;
        let lb = add_api_connection(
            &store,
            "Chunked Oversized Local",
            "openai-compatible",
            &format!("http://{addr}/v1"),
            None,
        )
        .await;
        store
            .set_dictation(
                0,
                DictationPolicy {
                    target: Some(DictationTarget::Connection {
                        connection_id: lb.connection_id.clone(),
                        protocol: DictationProtocol::OpenaiAudioTranscriptions,
                        model: Some("whisper-1".into()),
                    }),
                    allow_loopback: true,
                    language: None,
                    prompt: None,
                    polish: Default::default(),
                },
            )
            .await
            .unwrap();

        let err = transcribe_inner(
            &store,
            DictationInput {
                connection: Some(lb),
                local_native: false,
                audio: sample_wav_b64(),
                protocol: None,
                model: None,
                language: None,
                prompt: None,
            },
        )
        .await
        .unwrap_err();
        assert_eq!(err.code(), "dictation_invalid_response");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn transcribe_inner_rejects_empty_and_oversized_base64_before_blocking_decode() {
        let (_temp, store) = test_store().await;
        let lb = add_api_connection(
            &store,
            "Local Whisper",
            "openai-compatible",
            "http://127.0.0.1:8000/v1",
            None,
        )
        .await;
        store
            .set_dictation(
                0,
                DictationPolicy {
                    target: Some(DictationTarget::Connection {
                        connection_id: lb.connection_id.clone(),
                        protocol: DictationProtocol::OpenaiAudioTranscriptions,
                        model: Some("whisper-1".into()),
                    }),
                    allow_loopback: true,
                    language: None,
                    prompt: None,
                    polish: Default::default(),
                },
            )
            .await
            .unwrap();

        let empty_err = transcribe_inner(
            &store,
            DictationInput {
                connection: Some(lb.clone()),
                local_native: false,
                audio: String::new(),
                protocol: None,
                model: None,
                language: None,
                prompt: None,
            },
        )
        .await
        .unwrap_err();
        assert_eq!(empty_err.code(), "dictation_invalid_audio");

        let oversized_err = transcribe_inner(
            &store,
            DictationInput {
                connection: Some(lb),
                local_native: false,
                audio: "A".repeat(MAX_DICTATION_AUDIO_BASE64_CHARS + 4),
                protocol: None,
                model: None,
                language: None,
                prompt: None,
            },
        )
        .await
        .unwrap_err();
        assert_eq!(oversized_err.code(), "dictation_invalid_audio");
    }

    #[tokio::test]
    async fn dictation_status_reflects_deleted_credential_immediately_and_preferences_omits_dynamic_fields()
     {
        let (_temp, store) = test_store().await;
        let oa = add_api_connection(
            &store,
            "OpenAI Cloud",
            "openai",
            "https://api.openai.com/v1",
            Some("sk-oa-live"),
        )
        .await;
        store
            .set_dictation(
                0,
                DictationPolicy {
                    target: Some(DictationTarget::Connection {
                        connection_id: oa.connection_id.clone(),
                        protocol: DictationProtocol::OpenaiAudioTranscriptions,
                        model: None,
                    }),
                    allow_loopback: false,
                    language: None,
                    prompt: None,
                    polish: Default::default(),
                },
            )
            .await
            .unwrap();

        let before = dictation_status(&store).await.unwrap();
        assert_eq!(before.revision, 1);
        assert!(before.resolved.as_ref().unwrap().ready);
        assert!(before.choices[0].has_credential);

        // Delete the provider API key -> on-demand dictationStatus immediately reflects fail-closed missing_credential.
        let locator = CredentialLocator::Connection {
            connection_id: oa.connection_id.clone(),
            kind: ConnectionCredentialKind::Provider,
        };
        let CredentialVaultQueryResult::Status { status } =
            store.credential_status(locator).await.unwrap()
        else {
            panic!("expected credential status");
        };
        let basis = status.basis().expect("configured credential basis");
        let oa_row = store
            .catalog()
            .await
            .unwrap()
            .connections
            .into_iter()
            .find(|row| row.connection_id == oa.connection_id)
            .unwrap();
        let deleted = store
            .delete_credential(DeleteCredentialInput {
                expected: basis,
                expected_connection: Some(ConnectionCredentialTarget {
                    connection_id: oa_row.connection_id,
                    revision: oa_row.revision,
                    slug: oa_row.slug,
                    provider: oa_row.provider,
                    configuration: oa_row.configuration,
                }),
            })
            .await
            .unwrap();
        assert!(matches!(
            deleted,
            CredentialMutationResult::Committed { .. }
        ));

        let after = dictation_status(&store).await.unwrap();
        assert!(!after.choices[0].has_credential);
        let resolved = after.resolved.expect("target stays pinned fail-closed");
        assert!(!resolved.ready);
        assert_eq!(
            resolved.blocked_reason.as_deref(),
            Some("missing_credential")
        );

        // assistantPreferences carries persisted dictation policy only (no stale dynamic dictationChoices/dictationResolved).
        let prefs_value = crate::preferences::read(
            &store,
            &maka_providers::catalog::Snapshot::bundled().unwrap(),
            maka_agent_facts::language::LanguagePreference::Auto,
            maka_agent_facts::language::Language::EN,
            json!({}),
        )
        .await
        .unwrap();
        assert!(prefs_value.get("dictation").is_some());
        assert!(prefs_value.get("dictationChoices").is_none());
        assert!(prefs_value.get("dictationResolved").is_none());
    }

    #[tokio::test]
    async fn oauth_connection_is_excluded_from_dictation_choices() {
        let (_temp, store) = test_store().await;
        let _oauth = add_api_connection(
            &store,
            "xAI OAuth",
            "xai-oauth",
            "https://api.x.ai/v1",
            None,
        )
        .await;
        let status = dictation_status(&store).await.unwrap();
        assert!(status.choices.is_empty());
        assert!(status.resolved.is_none());
    }

    #[test]
    fn proprietary_transcriber_wire_codecs_and_secret_redaction() {
        let wav =
            BatchAudio::from_base64_wav(&sample_wav_b64(), DictationProtocol::DeepgramListenV1)
                .expect("valid wav");
        let hints = TranscriptionHints {
            language: Some("en".into()),
            prompt: Some("Maka, Antigravity,  Maka ".into()),
        };

        // Deepgram: URL normalization, Token auth, keyterm for nova-3, redaction in Debug
        let (dg_url, dg_loopback, dg_dest) = resolve_transcription_url(
            "https://api.deepgram.com/v1",
            DictationProtocol::DeepgramListenV1,
            false,
        )
        .expect("deepgram url");
        assert_eq!(dg_url.as_str(), "https://api.deepgram.com/v1/listen");
        assert!(!dg_loopback);
        assert_eq!(dg_dest, DictationAudioDestination::RemoteEndpoint);
        let dg_ep = ResolvedEndpoint {
            url: dg_url,
            protocol: DictationProtocol::DeepgramListenV1,
            model: Some("nova-3".into()),
            api_key: Some("dg-secret-token-xyz".into()),
            is_loopback: false,
            audio_destination: dg_dest,
        };
        let dg_req = transcriber_for(DictationProtocol::DeepgramListenV1)
            .build_request(wav.clone(), &dg_ep, &hints)
            .expect("deepgram request");
        let dg_query: Vec<(String, String)> = dg_req
            .url
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        assert_eq!(
            dg_query,
            vec![
                ("model".into(), "nova-3".into()),
                ("smart_format".into(), "true".into()),
                ("language".into(), "en".into()),
                ("keyterm".into(), "Maka".into()),
                ("keyterm".into(), "Antigravity".into()),
            ]
        );
        assert!(
            dg_req
                .headers
                .iter()
                .any(|(k, v)| *k == "Authorization" && v == "Token dg-secret-token-xyz")
        );
        let dg_debug = format!("{dg_req:?}");
        assert!(!dg_debug.contains("dg-secret-token-xyz"));
        assert!(dg_debug.contains("[REDACTED]"));

        // Deepgram nova-2 uses keywords query parameter and detect_language when language omitted
        let dg_legacy_ep = ResolvedEndpoint {
            model: Some("nova-2".into()),
            ..dg_ep.clone()
        };
        let dg_legacy_req = transcriber_for(DictationProtocol::DeepgramListenV1)
            .build_request(
                wav.clone(),
                &dg_legacy_ep,
                &TranscriptionHints {
                    language: None,
                    prompt: Some("SenseVoice".into()),
                },
            )
            .expect("deepgram nova-2 request");
        let dg_legacy_q: Vec<(String, String)> = dg_legacy_req
            .url
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        assert!(dg_legacy_q.contains(&("detect_language".into(), "true".into())));
        assert!(dg_legacy_q.contains(&("keywords".into(), "SenseVoice".into())));

        // Deepgram response parsing and safe err_code extraction
        let empty_headers = reqwest::header::HeaderMap::new();
        let dg_text = transcriber_for(DictationProtocol::DeepgramListenV1)
            .parse_response(
                reqwest::StatusCode::OK,
                &empty_headers,
                br#"{"results":{"channels":[{"alternatives":[{"transcript":"hello deepgram"}]}]}}"#,
            )
            .expect("deepgram transcript");
        assert_eq!(dg_text, "hello deepgram");
        let dg_err = transcriber_for(DictationProtocol::DeepgramListenV1)
            .parse_response(
                reqwest::StatusCode::UNAUTHORIZED,
                &empty_headers,
                br#"{"err_code":"INVALID_AUTH","err_msg":"secret-token-leak"}"#,
            )
            .unwrap_err();
        assert_eq!(dg_err.code(), "dictation_auth_failed");
        assert!(dg_err.to_string().contains("INVALID_AUTH"));
        assert!(!dg_err.to_string().contains("secret-token-leak"));

        // Alibaba DashScope: Beijing & Intl compatible-mode URL normalization + JSON payload
        let (ds_cn_url, _, _) = resolve_transcription_url(
            "https://dashscope.aliyuncs.com/compatible-mode/v1",
            DictationProtocol::DashscopeAsr,
            false,
        )
        .expect("dashscope cn url");
        assert_eq!(
            ds_cn_url.as_str(),
            "https://dashscope.aliyuncs.com/api/v1/services/aigc/multimodal-generation/generation"
        );
        let (ds_intl_url, _, _) = resolve_transcription_url(
            "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
            DictationProtocol::DashscopeAsr,
            false,
        )
        .expect("dashscope intl url");
        assert_eq!(
            ds_intl_url.as_str(),
            "https://dashscope-intl.aliyuncs.com/api/v1/services/aigc/multimodal-generation/generation"
        );
        let ds_ep = ResolvedEndpoint {
            url: ds_cn_url,
            protocol: DictationProtocol::DashscopeAsr,
            model: Some("qwen3-asr-flash".into()),
            api_key: Some("sk-dashscope-secret".into()),
            is_loopback: false,
            audio_destination: DictationAudioDestination::RemoteEndpoint,
        };
        let ds_req = transcriber_for(DictationProtocol::DashscopeAsr)
            .build_request(wav.clone(), &ds_ep, &hints)
            .expect("dashscope request");
        assert!(
            ds_req
                .headers
                .iter()
                .any(|(k, v)| *k == "Authorization" && v == "Bearer sk-dashscope-secret")
        );
        assert!(!format!("{ds_req:?}").contains("sk-dashscope-secret"));
        let PreparedBody::Json(ds_json) = &ds_req.body else {
            panic!("expected json body for dashscope");
        };
        assert_eq!(ds_json["model"], "qwen3-asr-flash");
        assert_eq!(ds_json["parameters"]["asr_options"]["language"], "en");
        assert_eq!(ds_json["parameters"]["asr_options"]["enable_itn"], true);
        assert_eq!(ds_json["input"]["messages"][0]["role"], "system");
        assert!(
            ds_json["input"]["messages"][1]["content"][0]["audio"]
                .as_str()
                .unwrap()
                .starts_with("data:audio/wav;base64,")
        );
        let ds_text = transcriber_for(DictationProtocol::DashscopeAsr)
            .parse_response(
                reqwest::StatusCode::OK,
                &empty_headers,
                r#"{"output":{"choices":[{"message":{"content":[{"text":"你好百炼"}]}}]}}"#
                    .as_bytes(),
            )
            .expect("dashscope transcript");
        assert_eq!(ds_text, "你好百炼");

        // DashScope VAD returns empty content array on silent audio
        assert_eq!(
            transcriber_for(DictationProtocol::DashscopeAsr)
                .parse_response(
                    reqwest::StatusCode::OK,
                    &empty_headers,
                    br#"{"output":{"choices":[{"message":{"content":[]}}]}}"#,
                )
                .expect("dashscope silent audio"),
            ""
        );

        // Volcengine Doubao Flash: URL normalization, single key vs dual app_id:token, body layout, status headers
        let (vc_url, _, _) = resolve_transcription_url(
            "https://openspeech.bytedance.com/api/v3",
            DictationProtocol::VolcengineAsrFlash,
            false,
        )
        .expect("volcengine url");
        assert_eq!(
            vc_url.as_str(),
            "https://openspeech.bytedance.com/api/v3/auc/bigmodel/recognize/flash"
        );
        let vc_single_ep = ResolvedEndpoint {
            url: vc_url,
            protocol: DictationProtocol::VolcengineAsrFlash,
            model: Some("volc.bigasr.auc_turbo".into()),
            api_key: Some("volc-single-secret-key".into()),
            is_loopback: false,
            audio_destination: DictationAudioDestination::RemoteEndpoint,
        };
        let vc_hints = TranscriptionHints {
            language: Some("zh-CN".into()),
            prompt: hints.prompt.clone(),
        };
        let vc_single_req = transcriber_for(DictationProtocol::VolcengineAsrFlash)
            .build_request(wav.clone(), &vc_single_ep, &vc_hints)
            .expect("volc single request");
        assert!(
            vc_single_req
                .headers
                .iter()
                .any(|(k, v)| *k == "X-Api-Key" && v == "volc-single-secret-key")
        );
        assert!(
            vc_single_req
                .headers
                .iter()
                .any(|(k, v)| *k == "X-Api-Resource-Id" && v == "volc.bigasr.auc_turbo")
        );
        let PreparedBody::Json(ref vc_json) = vc_single_req.body else {
            panic!("expected Volcengine JSON body");
        };
        assert_eq!(vc_json["user"]["uid"], "maka");
        assert!(
            vc_json["audio"]["data"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
        );
        assert_eq!(vc_json["audio"]["language"], "zh-CN");
        assert!(vc_json["request"].get("language").is_none());
        assert_eq!(vc_json["request"]["model_name"], "bigmodel");
        assert_eq!(vc_json["request"]["enable_itn"], true);
        assert_eq!(vc_json["request"]["enable_punc"], true);
        let vc_context: serde_json::Value = serde_json::from_str(
            vc_json["request"]["corpus"]["context"]
                .as_str()
                .expect("volc corpus context string"),
        )
        .expect("valid corpus context json");
        assert_eq!(
            vc_context["hotwords"],
            serde_json::json!([{ "word": "Maka" }, { "word": "Antigravity" }])
        );
        assert!(!format!("{vc_single_req:?}").contains("volc-single-secret-key"));

        let vc_dual_ep = ResolvedEndpoint {
            api_key: Some("12345678:dual-access-secret".into()),
            ..vc_single_ep
        };
        let vc_dual_req = transcriber_for(DictationProtocol::VolcengineAsrFlash)
            .build_request(wav, &vc_dual_ep, &TranscriptionHints::default())
            .expect("volc dual request");
        let PreparedBody::Json(ref vc_dual_json) = vc_dual_req.body else {
            panic!("expected Volcengine JSON body");
        };
        assert!(vc_dual_json["audio"].get("language").is_none());
        assert!(vc_dual_json["request"].get("language").is_none());
        assert!(vc_dual_json["request"].get("corpus").is_none());
        assert!(
            vc_dual_req
                .headers
                .iter()
                .any(|(k, v)| *k == "X-Api-App-Key" && v == "12345678")
        );
        assert!(
            vc_dual_req
                .headers
                .iter()
                .any(|(k, v)| *k == "X-Api-Access-Key" && v == "dual-access-secret")
        );
        let vc_dual_debug = format!("{vc_dual_req:?}");
        assert!(!vc_dual_debug.contains("12345678"));
        assert!(!vc_dual_debug.contains("dual-access-secret"));

        // DashScope HTTP 200 business error returns sanitized code rather than Missing transcript
        let ds_biz_err = transcriber_for(DictationProtocol::DashscopeAsr)
            .parse_response(
                reqwest::StatusCode::OK,
                &empty_headers,
                br#"{"code":"InvalidApiKey","message":"secret-dashscope-detail"}"#,
            )
            .unwrap_err();
        assert_eq!(ds_biz_err.code(), "dictation_auth_failed");
        assert!(ds_biz_err.to_string().contains("InvalidApiKey"));
        assert!(!ds_biz_err.to_string().contains("secret-dashscope-detail"));

        let mut ok_headers = reqwest::header::HeaderMap::new();
        ok_headers.insert("x-api-status-code", "20000000".parse().unwrap());
        let vc_text = transcriber_for(DictationProtocol::VolcengineAsrFlash)
            .parse_response(
                reqwest::StatusCode::OK,
                &ok_headers,
                r#"{"result":{"text":"火山豆包识别成功"}}"#.as_bytes(),
            )
            .expect("volc transcript");
        assert_eq!(vc_text, "火山豆包识别成功");

        let mut silent_headers = reqwest::header::HeaderMap::new();
        silent_headers.insert("x-api-status-code", "20000003".parse().unwrap());
        assert_eq!(
            transcriber_for(DictationProtocol::VolcengineAsrFlash)
                .parse_response(reqwest::StatusCode::OK, &silent_headers, br#"{}"#)
                .expect("silent audio"),
            ""
        );

        let mut rate_headers = reqwest::header::HeaderMap::new();
        rate_headers.insert("x-api-status-code", "55000031".parse().unwrap());
        rate_headers.insert("x-api-message", "internal secret detail".parse().unwrap());
        let vc_err = transcriber_for(DictationProtocol::VolcengineAsrFlash)
            .parse_response(reqwest::StatusCode::OK, &rate_headers, br#"{}"#)
            .unwrap_err();
        assert_eq!(vc_err.code(), "dictation_rate_limited");
        assert!(vc_err.to_string().contains("55000031"));
        assert!(!vc_err.to_string().contains("internal secret detail"));
    }

    #[tokio::test]
    async fn loopback_boundary_executes_deepgram_dashscope_volcengine_and_enforces_limits() {
        async fn spawn_stub(
            response_head: String,
            response_body: Vec<u8>,
        ) -> (std::net::SocketAddr, tokio::sync::oneshot::Receiver<String>) {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let (tx, rx) = tokio::sync::oneshot::channel();
            tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).await.unwrap();
                let req_str = String::from_utf8_lossy(&buf[..n]).into_owned();
                let _ = tx.send(req_str);
                let _ = stream.write_all(response_head.as_bytes()).await;
                let _ = stream.write_all(&response_body).await;
                let _ = stream.shutdown().await;
            });
            (addr, rx)
        }

        let wav =
            BatchAudio::from_base64_wav(&sample_wav_b64(), DictationProtocol::DeepgramListenV1)
                .unwrap();

        // Deepgram over loopback
        let dg_body =
            br#"{"results":{"channels":[{"alternatives":[{"transcript":"loopback deepgram"}]}]}}"#;
        let (dg_addr, dg_rx) = spawn_stub(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                dg_body.len()
            ),
            dg_body.to_vec(),
        )
        .await;
        let (dg_url, is_lb, dest) = resolve_transcription_url(
            &format!("http://{dg_addr}/v1"),
            DictationProtocol::DeepgramListenV1,
            true,
        )
        .unwrap();
        let dg_out = execute_transcription(TranscriptionRequest {
            audio: wav.clone(),
            endpoint: ResolvedEndpoint {
                url: dg_url,
                protocol: DictationProtocol::DeepgramListenV1,
                model: Some("nova-3".into()),
                api_key: Some("dg-key-123".into()),
                is_loopback: is_lb,
                audio_destination: dest,
            },
            hints: TranscriptionHints {
                language: Some("en".into()),
                prompt: Some("Maka".into()),
            },
            network_policy: maka_network::Policy::default(),
        })
        .await
        .expect("deepgram loopback ok");
        assert_eq!(dg_out, "loopback deepgram");
        let captured_dg = dg_rx.await.unwrap();
        assert!(captured_dg.starts_with(
            "POST /v1/listen?model=nova-3&smart_format=true&language=en&keyterm=Maka "
        ));
        assert!(
            captured_dg
                .to_ascii_lowercase()
                .contains("authorization: token dg-key-123")
        );
        assert!(
            captured_dg
                .to_ascii_lowercase()
                .contains("content-type: audio/wav")
        );

        // DashScope over loopback
        let ds_body =
            br#"{"output":{"choices":[{"message":{"content":[{"text":"loopback dashscope"}]}}]}}"#;
        let (ds_addr, ds_rx) = spawn_stub(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                ds_body.len()
            ),
            ds_body.to_vec(),
        )
        .await;
        let (ds_url, is_lb, dest) = resolve_transcription_url(
            &format!("http://{ds_addr}/compatible-mode/v1"),
            DictationProtocol::DashscopeAsr,
            true,
        )
        .unwrap();
        let ds_out = execute_transcription(TranscriptionRequest {
            audio: wav.clone(),
            endpoint: ResolvedEndpoint {
                url: ds_url,
                protocol: DictationProtocol::DashscopeAsr,
                model: Some("qwen3-asr-flash".into()),
                api_key: Some("ds-key-123".into()),
                is_loopback: is_lb,
                audio_destination: dest,
            },
            hints: TranscriptionHints::default(),
            network_policy: maka_network::Policy::default(),
        })
        .await
        .expect("dashscope loopback ok");
        assert_eq!(ds_out, "loopback dashscope");
        let captured_ds = ds_rx.await.unwrap();
        assert!(
            captured_ds.starts_with("POST /api/v1/services/aigc/multimodal-generation/generation ")
        );
        assert!(
            captured_ds
                .to_ascii_lowercase()
                .contains("authorization: bearer ds-key-123")
        );

        // Volcengine Flash over loopback (dual auth)
        let vc_body = br#"{"result":{"text":"loopback volcengine"}}"#;
        let (vc_addr, vc_rx) = spawn_stub(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nX-Api-Status-Code: 20000000\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                vc_body.len()
            ),
            vc_body.to_vec(),
        )
        .await;
        let (vc_url, is_lb, dest) = resolve_transcription_url(
            &format!("http://{vc_addr}/api/v3"),
            DictationProtocol::VolcengineAsrFlash,
            true,
        )
        .unwrap();
        let vc_out = execute_transcription(TranscriptionRequest {
            audio: wav.clone(),
            endpoint: ResolvedEndpoint {
                url: vc_url,
                protocol: DictationProtocol::VolcengineAsrFlash,
                model: Some("volc.bigasr.auc_turbo".into()),
                api_key: Some("app99:tok88".into()),
                is_loopback: is_lb,
                audio_destination: dest,
            },
            hints: TranscriptionHints::default(),
            network_policy: maka_network::Policy::default(),
        })
        .await
        .expect("volc loopback ok");
        assert_eq!(vc_out, "loopback volcengine");
        let captured_vc = vc_rx.await.unwrap();
        assert!(captured_vc.starts_with("POST /api/v3/auc/bigmodel/recognize/flash "));
        assert!(
            captured_vc
                .to_ascii_lowercase()
                .contains("x-api-app-key: app99")
        );
        assert!(
            captured_vc
                .to_ascii_lowercase()
                .contains("x-api-access-key: tok88")
        );
        assert!(
            captured_vc
                .to_ascii_lowercase()
                .contains("x-api-resource-id: volc.bigasr.auc_turbo")
        );

        // Redirect rejection
        let (redir_addr, _rx) = spawn_stub(
            "HTTP/1.1 302 Found\r\nLocation: https://evil.example/steal\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .into(),
            Vec::new(),
        )
        .await;
        let (redir_url, is_lb, dest) = resolve_transcription_url(
            &format!("http://{redir_addr}/v1"),
            DictationProtocol::DeepgramListenV1,
            true,
        )
        .unwrap();
        let redir_err = execute_transcription(TranscriptionRequest {
            audio: wav.clone(),
            endpoint: ResolvedEndpoint {
                url: redir_url,
                protocol: DictationProtocol::DeepgramListenV1,
                model: Some("nova-3".into()),
                api_key: Some("dg-secret".into()),
                is_loopback: is_lb,
                audio_destination: dest,
            },
            hints: TranscriptionHints::default(),
            network_policy: maka_network::Policy::default(),
        })
        .await
        .unwrap_err();
        assert!(matches!(
            redir_err,
            TranscriptionError::HttpStatus { status: 302, .. }
        ));

        // 2 MiB response size cap enforcement
        let oversized = vec![b'a'; MAX_TRANSCRIPTION_RESPONSE_BYTES + 64];
        let (big_addr, _rx) = spawn_stub(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                oversized.len()
            ),
            oversized,
        )
        .await;
        let (big_url, is_lb, dest) = resolve_transcription_url(
            &format!("http://{big_addr}/v1"),
            DictationProtocol::DeepgramListenV1,
            true,
        )
        .unwrap();
        let big_err = execute_transcription(TranscriptionRequest {
            audio: wav,
            endpoint: ResolvedEndpoint {
                url: big_url,
                protocol: DictationProtocol::DeepgramListenV1,
                model: Some("nova-3".into()),
                api_key: Some("dg-secret".into()),
                is_loopback: is_lb,
                audio_destination: dest,
            },
            hints: TranscriptionHints::default(),
            network_policy: maka_network::Policy::default(),
        })
        .await
        .unwrap_err();
        assert_eq!(big_err.code(), "dictation_invalid_response");
    }

    #[tokio::test]
    async fn dictation_status_classifies_deepgram_dashscope_and_volcengine_fail_closed() {
        let (_dir, store) = test_store().await;
        let _dg = add_api_connection(
            &store,
            "Deepgram Prod",
            "deepgram",
            "https://api.deepgram.com/v1",
            Some("dg-key"),
        )
        .await;
        let _ali = add_api_connection(
            &store,
            "Alibaba CN",
            "alibaba-cn",
            "https://dashscope.aliyuncs.com/compatible-mode/v1",
            Some("ali-key"),
        )
        .await;
        let _volc = add_api_connection(
            &store,
            "Doubao Speech",
            "volcengine-speech",
            "https://openspeech.bytedance.com/api/v3",
            None,
        )
        .await;

        let status = dictation_status(&store).await.unwrap();
        assert_eq!(status.choices.len(), 3);

        let dg_choice = status
            .choices
            .iter()
            .find(|c| c.provider_name == "deepgram")
            .unwrap();
        assert_eq!(
            dg_choice.default_protocol,
            DictationProtocol::DeepgramListenV1
        );
        assert_eq!(dg_choice.default_model.as_deref(), Some("nova-3"));
        assert!(dg_choice.ready);

        let ali_choice = status
            .choices
            .iter()
            .find(|c| c.provider_name == "alibaba-cn")
            .unwrap();
        assert_eq!(ali_choice.default_protocol, DictationProtocol::DashscopeAsr);
        assert_eq!(ali_choice.default_model.as_deref(), Some("qwen3-asr-flash"));
        assert!(ali_choice.ready);

        let volc_choice = status
            .choices
            .iter()
            .find(|c| c.provider_name == "volcengine-speech")
            .unwrap();
        assert_eq!(
            volc_choice.default_protocol,
            DictationProtocol::VolcengineAsrFlash
        );
        assert_eq!(
            volc_choice.default_model.as_deref(),
            Some("volc.bigasr.auc_turbo")
        );
        assert!(!volc_choice.ready);
        assert_eq!(
            volc_choice.blocked_reason.as_deref(),
            Some("missing_credential")
        );
    }

    #[tokio::test]
    async fn dictation_status_and_transcribe_reject_streaming_only_models_for_batch_adapters() {
        let (_dir, store) = test_store().await;
        let dg = add_api_connection(
            &store,
            "Deepgram Prod",
            "deepgram",
            "https://api.deepgram.com/v1",
            Some("dg-key"),
        )
        .await;
        let ali = add_api_connection(
            &store,
            "Alibaba CN",
            "alibaba-cn",
            "https://dashscope.aliyuncs.com/compatible-mode/v1",
            Some("ali-key"),
        )
        .await;
        let volc = add_api_connection(
            &store,
            "Doubao Speech",
            "volcengine-speech",
            "https://openspeech.bytedance.com/api/v3",
            Some("volc-key"),
        )
        .await;

        let wav = BatchAudio::from_base64_wav(
            &sample_wav_b64(),
            DictationProtocol::OpenaiAudioTranscriptions,
        )
        .unwrap();
        let cases = [
            (
                dg.clone(),
                DictationProtocol::DeepgramListenV1,
                "flux-general-en",
                "nova-3-medical",
                "https://api.deepgram.com/v1/listen",
            ),
            (
                ali.clone(),
                DictationProtocol::DashscopeAsr,
                "paraformer-realtime-v2",
                "qwen3-asr-flash-2025-09-08",
                "https://dashscope.aliyuncs.com/api/v1/services/aigc/multimodal-generation/generation",
            ),
            (
                ali.clone(),
                DictationProtocol::DashscopeAsr,
                "qwen3-asr-flash-realtime",
                "qwen3-asr-flash",
                "https://dashscope.aliyuncs.com/api/v1/services/aigc/multimodal-generation/generation",
            ),
            (
                ali.clone(),
                DictationProtocol::DashscopeAsr,
                "qwen3-asr-flash-filetrans",
                "qwen3-asr-flash",
                "https://dashscope.aliyuncs.com/api/v1/services/aigc/multimodal-generation/generation",
            ),
            (
                volc.clone(),
                DictationProtocol::VolcengineAsrFlash,
                "volc.bigasr.sauc.duration",
                "volc.bigasr.auc_turbo",
                "https://openspeech.bytedance.com/api/v3/auc/bigmodel/recognize/flash",
            ),
        ];

        let mut revision = 0_u64;
        for (basis, protocol, bad_model, good_model, endpoint_url) in cases {
            store
                .set_dictation(
                    revision,
                    DictationPolicy {
                        target: Some(DictationTarget::Connection {
                            connection_id: basis.connection_id.clone(),
                            protocol,
                            model: Some(bad_model.into()),
                        }),
                        allow_loopback: false,
                        language: None,
                        prompt: None,
                        polish: Default::default(),
                    },
                )
                .await
                .unwrap();
            revision += 1;

            let status = dictation_status(&store).await.unwrap();
            let resolved = status.resolved.expect("resolved target");
            assert!(
                !resolved.ready,
                "{bad_model} on {protocol:?} must not be ready"
            );
            assert_eq!(
                resolved.blocked_reason.as_deref(),
                Some("incompatible_model"),
                "{bad_model} on {protocol:?} must report incompatible_model"
            );

            // Wire codec rejects incompatible models directly as well.
            let codec_err = transcriber_for(protocol)
                .build_request(
                    wav.clone(),
                    &ResolvedEndpoint {
                        url: Url::parse(endpoint_url).unwrap(),
                        protocol,
                        model: Some(bad_model.into()),
                        api_key: Some("secret".into()),
                        is_loopback: false,
                        audio_destination: DictationAudioDestination::RemoteEndpoint,
                    },
                    &TranscriptionHints::default(),
                )
                .unwrap_err();
            assert_eq!(codec_err.code(), "dictation_invalid_input");

            // transcribe() fails closed before decoding audio or issuing any network request.
            let err = transcribe_inner(
                &store,
                DictationInput {
                    connection: Some(resolved.basis.clone().expect("resolved basis")),
                    local_native: false,
                    audio: sample_wav_b64(),
                    protocol: Some(protocol),
                    model: None,
                    language: None,
                    prompt: None,
                },
            )
            .await
            .unwrap_err();
            assert_eq!(err.code(), "dictation_invalid_input");

            // Switching to a batch-compatible model restores ready status.
            store
                .set_dictation(
                    revision,
                    DictationPolicy {
                        target: Some(DictationTarget::Connection {
                            connection_id: basis.connection_id.clone(),
                            protocol,
                            model: Some(good_model.into()),
                        }),
                        allow_loopback: false,
                        language: None,
                        prompt: None,
                        polish: Default::default(),
                    },
                )
                .await
                .unwrap();
            revision += 1;

            let ready_status = dictation_status(&store).await.unwrap();
            let ready_resolved = ready_status.resolved.expect("resolved target");
            assert!(
                ready_resolved.ready,
                "{good_model} on {protocol:?} should be ready"
            );
            assert_eq!(ready_resolved.blocked_reason, None);
        }
    }

    #[tokio::test]
    async fn local_native_policy_never_falls_back_to_cloud_and_fails_closed_when_assets_missing() {
        let (_dir, store) = test_store().await;

        // Add a ready cloud connection so we prove LocalNative NEVER silently falls back to it.
        let _cloud_basis = add_api_connection(
            &store,
            "OpenAI Cloud",
            "openai",
            "https://api.openai.com/v1",
            Some("sk-test-cloud-key"),
        )
        .await;

        let initial = dictation_status(&store).await.unwrap();
        store
            .set_dictation(
                initial.revision,
                DictationPolicy {
                    target: Some(DictationTarget::LocalNative {
                        model_id: Some("whisper-base-int8".into()),
                    }),
                    allow_loopback: false,
                    language: Some("zh".into()),
                    prompt: None,
                    polish: Default::default(),
                },
            )
            .await
            .unwrap();

        let assets_root = tempfile::tempdir().unwrap();
        let mirror_root = tempfile::tempdir().unwrap();
        let coordinator = voice_assets_service::VoiceAssetsCoordinator::with_root_and_source(
            assets_root.path(),
            assets::VoiceAssetCatalog::builtin(),
            std::sync::Arc::new(assets::LocalFileAssetSource::new(mirror_root.path())),
        );

        let status = dictation_status_with_assets(&store, Some(&coordinator))
            .await
            .unwrap();
        assert_eq!(
            status.resolved, None,
            "LocalNative must never resolve to a cloud connection"
        );
        let local = status
            .local_native
            .expect("local_native readiness populated");
        assert_eq!(local.model_id, "whisper-base-int8");
        assert!(!local.ready);
        assert_eq!(
            local.blocked_reason.as_deref(),
            Some("local_assets_not_installed")
        );

        let err = transcribe_inner_with_assets(
            &store,
            Some(&coordinator),
            DictationInput {
                connection: None,
                local_native: true,
                audio: sample_wav_b64(),
                protocol: None,
                model: None,
                language: None,
                prompt: None,
            },
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code(), "dictation_local_asr_unavailable");
        assert!(err.to_string().contains("Download Whisper Base"));

        // Switching back to Connection mode must skip local runtime inspection entirely.
        store
            .set_dictation(
                status.revision,
                DictationPolicy {
                    target: None,
                    allow_loopback: false,
                    language: None,
                    prompt: None,
                    polish: Default::default(),
                },
            )
            .await
            .unwrap();
        let conn_status = dictation_status_with_assets(&store, Some(&coordinator))
            .await
            .unwrap();
        assert!(
            conn_status.local_native.is_none(),
            "connection mode must not trigger local_native runtime inspection"
        );
    }

    #[test]
    fn polish_target_summary_requires_enabled_model_and_uses_snapshot_default_target() {
        use maka_agent_facts::configuration::policy::DictationPolishPolicy;
        use maka_agent_facts::configuration::{ConnectionCatalogEntry, ConnectionTarget};
        use maka_agent_facts::provider::Identity;

        let make_entry = |id: &str, name: &str, base_url: &str, enabled: bool, models: &[&str]| {
            ConnectionCatalogEntry {
                connection_id: id.into(),
                revision: 1,
                slug: id.into(),
                name: name.into(),
                provider: serde_json::from_value::<Identity>(json!({
                    "scope": "profile",
                    "packageId": maka_providers::api::ID,
                    "entryId": maka_providers::api::ID,
                    "name": "openai",
                }))
                .unwrap(),
                enabled,
                configuration: serde_json::json!({ "baseUrl": base_url }),
                enabled_model_ids: models.iter().map(|m| (*m).to_owned()).collect(),
                models: vec![],
                model_overrides: None,
                request_body_overlay: None,
                model_source: None,
                models_fetched_at: None,
                last_test: None,
            }
        };

        let cloud = make_entry(
            "conn-cloud",
            "OpenAI",
            "https://api.openai.com/v1",
            true,
            &["gpt-4o-mini"],
        );
        let loopback = make_entry(
            "conn-local",
            "Ollama Local",
            "http://127.0.0.1:11434/v1",
            true,
            &["qwen3:8b"],
        );
        let disabled_conn = make_entry(
            "conn-off",
            "Disabled",
            "https://api.openai.com/v1",
            false,
            &["gpt-4o-mini"],
        );
        let connections = vec![cloud, loopback, disabled_conn];

        // Explicit connection + enabled model -> ready summary.
        let explicit_ok = resolve_polish_target_summary(
            &DictationPolishPolicy {
                enabled: true,
                connection_id: Some("conn-cloud".into()),
                model_id: Some("gpt-4o-mini".into()),
                dictionary_terms: vec![],
            },
            &connections,
            None,
        )
        .expect("enabled model must resolve");
        assert_eq!(explicit_ok.connection_name, "OpenAI");
        assert_eq!(explicit_ok.model_id, "gpt-4o-mini");
        assert!(!explicit_ok.is_loopback);

        // Connection enabled, but chosen model disabled -> must return None (matches runtime).
        assert!(
            resolve_polish_target_summary(
                &DictationPolishPolicy {
                    enabled: true,
                    connection_id: Some("conn-cloud".into()),
                    model_id: Some("gpt-4.1-disabled".into()),
                    dictionary_terms: vec![],
                },
                &connections,
                None,
            )
            .is_none()
        );

        // Disabled connection -> None even if model id is listed.
        assert!(
            resolve_polish_target_summary(
                &DictationPolishPolicy {
                    enabled: true,
                    connection_id: Some("conn-off".into()),
                    model_id: Some("gpt-4o-mini".into()),
                    dictionary_terms: vec![],
                },
                &connections,
                None,
            )
            .is_none()
        );

        // Default target from the same snapshot resolves loopback cleanly when enabled.
        let default_loopback = ConnectionTarget {
            connection_id: "conn-local".into(),
            model_id: "qwen3:8b".into(),
        };
        let resolved_default = resolve_polish_target_summary(
            &DictationPolishPolicy {
                enabled: true,
                connection_id: None,
                model_id: None,
                dictionary_terms: vec![],
            },
            &connections,
            Some(&default_loopback),
        )
        .expect("enabled default target must resolve");
        assert_eq!(resolved_default.connection_name, "Ollama Local");
        assert!(resolved_default.is_loopback);

        // Default target whose model was disabled must also return None.
        let disabled_default = ConnectionTarget {
            connection_id: "conn-local".into(),
            model_id: "qwen3:disabled".into(),
        };
        assert!(
            resolve_polish_target_summary(
                &DictationPolishPolicy {
                    enabled: true,
                    connection_id: None,
                    model_id: None,
                    dictionary_terms: vec![],
                },
                &connections,
                Some(&disabled_default),
            )
            .is_none()
        );
    }
}
