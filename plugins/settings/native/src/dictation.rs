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

use crate::contract::{
    DictationChoice, DictationConnection, DictationInput, DictationResolved, DictationStatus,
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
    pub const fn max_base64_len(protocol: DictationProtocol) -> usize {
        let max_bytes = match protocol {
            DictationProtocol::DeepseekToolsAsr => DEEPSEEK_MAX_WAV_BYTES,
            DictationProtocol::OpenaiAudioTranscriptions => OPENAI_MAX_WAV_BYTES,
        };
        max_bytes.div_ceil(3) * 4
    }

    pub fn from_base64_wav(
        encoded: &str,
        protocol: DictationProtocol,
    ) -> Result<Self, TranscriptionError> {
        let max_bytes = match protocol {
            DictationProtocol::DeepseekToolsAsr => DEEPSEEK_MAX_WAV_BYTES,
            DictationProtocol::OpenaiAudioTranscriptions => OPENAI_MAX_WAV_BYTES,
        };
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
    match endpoint.protocol {
        DictationProtocol::DeepseekToolsAsr => Ok(MultipartPayloadSpec {
            file_field: "file",
            file_name: audio.file_name,
            mime_type: audio.mime_type,
            text_fields: Vec::new(),
        }),
        DictationProtocol::OpenaiAudioTranscriptions => {
            let model = endpoint
                .model
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or(TranscriptionError::MissingModel)?
                .to_owned();
            let mut text_fields = vec![("model", model), ("response_format", "json".to_owned())];
            if let Some(language) = hints
                .language
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                text_fields.push(("language", language.to_owned()));
            }
            if let Some(prompt) = hints
                .prompt
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                text_fields.push(("prompt", prompt.to_owned()));
            }
            Ok(MultipartPayloadSpec {
                file_field: "file",
                file_name: audio.file_name,
                mime_type: audio.mime_type,
                text_fields,
            })
        }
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

pub async fn execute_transcription(
    request: TranscriptionRequest,
) -> Result<String, TranscriptionError> {
    let spec = build_multipart_spec(&request.audio, &request.endpoint, &request.hints)?;
    execute_multipart_request(request, spec).await
}

async fn execute_multipart_request(
    request: TranscriptionRequest,
    spec: MultipartPayloadSpec,
) -> Result<String, TranscriptionError> {
    let client = build_http_client(request.endpoint.is_loopback, &request.network_policy)?;
    let form = spec.into_form(request.audio.bytes)?;
    let mut builder = client.post(request.endpoint.url.clone()).multipart(form);
    if let Some(api_key) = request
        .endpoint
        .api_key
        .as_deref()
        .filter(|secret| !secret.is_empty())
    {
        builder = builder.bearer_auth(api_key);
    }
    let response = builder.send().await.map_err(|error| {
        if error.is_timeout() {
            TranscriptionError::Transport {
                code: "dictation_timeout",
                message: "Transcription request timed out".into(),
            }
        } else if request.endpoint.is_loopback && error.is_connect() {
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
    let body = read_bounded_response_body(response, MAX_TRANSCRIPTION_RESPONSE_BYTES).await?;
    if !status.is_success() {
        return Err(map_http_error(status, &body));
    }
    parse_transcript_response(&body)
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
        .or_else(|| value.get("code").and_then(Value::as_str))?;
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
    let mut parsed = parse_trusted_base_url(base_url)?;
    match protocol {
        DictationProtocol::DeepseekToolsAsr => {
            let trimmed_path = parsed.path().trim_end_matches('/');
            if parsed.scheme() != "https"
                || parsed.host_str() != Some("api.deepseek.com")
                || parsed.port().is_some()
                || !matches!(trimmed_path, "" | "/v1")
            {
                return Err(TranscriptionError::UntrustedEndpoint(
                    "DeepSeek ASR requires an official DeepSeek connection".into(),
                ));
            }
            let url = Url::parse(DEEPSEEK_ASR_URL).expect("static DeepSeek ASR URL");
            Ok((url, false, DictationAudioDestination::RemoteEndpoint))
        }
        DictationProtocol::OpenaiAudioTranscriptions => {
            let loopback = is_loopback_url(&parsed);
            if loopback {
                if !allow_loopback {
                    return Err(TranscriptionError::LoopbackNotAuthorized);
                }
            } else if parsed.scheme() != "https" {
                return Err(TranscriptionError::UntrustedEndpoint(
                    "Remote transcription endpoints must use HTTPS".into(),
                ));
            }
            let trimmed_path = parsed.path().trim_end_matches('/');
            let target_path = if trimmed_path.ends_with("/audio/transcriptions") {
                trimmed_path.to_owned()
            } else if trimmed_path.is_empty() {
                "/v1/audio/transcriptions".to_owned()
            } else {
                format!("{trimmed_path}/audio/transcriptions")
            };
            parsed.set_path(&target_path);
            let destination = if loopback {
                DictationAudioDestination::HostLoopback
            } else {
                DictationAudioDestination::RemoteEndpoint
            };
            Ok((parsed, loopback, destination))
        }
    }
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

    match info.protocol {
        AudioTranscriptionProtocol::DeepseekToolsAsr => {
            if !official_deepseek(row) {
                return None;
            }
            Some(ClassifiedConnection {
                supported_protocols: vec![DictationProtocol::DeepseekToolsAsr],
                default_protocol: DictationProtocol::DeepseekToolsAsr,
                default_model: None,
                audio_destination: DictationAudioDestination::RemoteEndpoint,
                is_loopback: false,
                endpoint_host,
                api_key_required: true,
            })
        }
        AudioTranscriptionProtocol::OpenaiAudioTranscriptions => {
            let is_loopback = is_loopback_url(&parsed);
            if !is_loopback && parsed.scheme() != "https" {
                return None;
            }
            Some(ClassifiedConnection {
                supported_protocols: vec![DictationProtocol::OpenaiAudioTranscriptions],
                default_protocol: DictationProtocol::OpenaiAudioTranscriptions,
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
    }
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

    let resolved = resolve_policy_choice(&snapshot.policy, &snapshot.connections, &choices);
    Ok(DictationStatus {
        revision: snapshot.policy_revision,
        policy: snapshot.policy,
        choices,
        resolved,
    })
}

pub(crate) async fn dictation_status_json(store: &ConfigurationStore) -> Result<Value, String> {
    let status = dictation_status(store).await?;
    crate::connections::encode(status)
}

fn choice_auto_runnable(choice: &DictationChoice) -> bool {
    choice.ready
        && match choice.default_protocol {
            DictationProtocol::DeepseekToolsAsr => true,
            DictationProtocol::OpenaiAudioTranscriptions => choice.default_model.is_some(),
        }
}

fn resolve_policy_choice(
    policy: &DictationPolicy,
    catalog_connections: &[ConnectionCatalogEntry],
    choices: &[DictationChoice],
) -> Option<DictationResolved> {
    if let Some(DictationTarget::Connection {
        connection_id,
        protocol,
        model,
    }) = &policy.target
    {
        let requested_model = match protocol {
            DictationProtocol::DeepseekToolsAsr => None,
            DictationProtocol::OpenaiAudioTranscriptions => model
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned),
        };
        if let Some(choice) = choices
            .iter()
            .find(|item| item.basis.connection_id == *connection_id)
        {
            let effective_model = match protocol {
                DictationProtocol::DeepseekToolsAsr => None,
                DictationProtocol::OpenaiAudioTranscriptions => {
                    requested_model.or_else(|| choice.default_model.clone())
                }
            };
            let blocked_reason = if !choice.supported_protocols.contains(protocol) {
                Some("unsupported_protocol".into())
            } else if choice.blocked_reason.is_some() {
                choice.blocked_reason.clone()
            } else if *protocol == DictationProtocol::OpenaiAudioTranscriptions
                && effective_model.is_none()
            {
                Some("missing_model".into())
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

pub(crate) async fn transcribe(
    store: &ConfigurationStore,
    input: DictationInput,
) -> Result<Value, String> {
    transcribe_inner(store, input)
        .await
        .map(Value::String)
        .map_err(|error| error.to_string())
}

pub async fn transcribe_inner(
    store: &ConfigurationStore,
    input: DictationInput,
) -> Result<String, TranscriptionError> {
    let policy = store
        .runtime_policy()
        .await
        .map_err(|_| TranscriptionError::NetworkConfig("Could not read dictation settings".into()))?
        .policy
        .dictation;
    let observation = store
        .observe_usage(input.connection)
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

    let model = match protocol {
        DictationProtocol::DeepseekToolsAsr => None,
        DictationProtocol::OpenaiAudioTranscriptions => {
            input_model.or(policy_model).or(classified.default_model)
        }
    };
    if protocol == DictationProtocol::OpenaiAudioTranscriptions && model.is_none() {
        return Err(TranscriptionError::MissingModel);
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
                connection: lb.clone(),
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
                },
            )
            .await
            .unwrap();

        let transcript = transcribe_inner(
            &store,
            DictationInput {
                connection: lb,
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
                },
            )
            .await
            .unwrap();

        let err = transcribe_inner(
            &store,
            DictationInput {
                connection: lb,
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
                },
            )
            .await
            .unwrap();

        let err = transcribe_inner(
            &store,
            DictationInput {
                connection: lb,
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
                },
            )
            .await
            .unwrap();

        let empty_err = transcribe_inner(
            &store,
            DictationInput {
                connection: lb.clone(),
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
                connection: lb,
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
}
