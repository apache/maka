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

use crate::contract::{DictationConnection, DictationInput};
use crate::preferences::{DictationChoice, DictationResolved};
use base64::{Engine, engine::general_purpose::STANDARD};
use maka_agent_facts::configuration::policy::{
    DictationAudioDestination, DictationBackendKind, DictationExecutionSite, DictationPolicy,
    DictationProtocol, DictationRecognitionMode, DictationTarget, MAX_DICTATION_LANGUAGE_CHARS,
    MAX_DICTATION_MODEL_CHARS, MAX_DICTATION_PROMPT_CHARS, normalize_dictation_optional_value,
};
use maka_agent_facts::configuration::{
    ConnectionCatalogEntry, ConnectionCredentialKind, ConnectionVersionBasis, CredentialLocator,
    CredentialVaultQueryResult,
};
use maka_config::ConfigurationStore;
use maka_plugin_core::scope::Scope;
use reqwest::Url;
use serde_json::Value;
use std::fmt;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::pin::Pin;
use std::time::Duration;

pub const DEEPSEEK_MAX_WAV_BYTES: usize = 4_000_000;
pub const OPENAI_MAX_WAV_BYTES: usize = 25 * 1024 * 1024;
pub const MAX_TRANSCRIPTION_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const DEEPSEEK_ASR_URL: &str = "https://api.deepseek.com/v1/tools/asr";
const TRANSCRIPTION_TIMEOUT: Duration = Duration::from_secs(90);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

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
                    413 => "Recording exceeds the transcription service size limit",
                    429 => "Transcription rate limit exceeded",
                    500..=599 => "Transcription service is temporarily unavailable",
                    _ => "Transcription request failed",
                };
                if let Some(detail) = detail {
                    write!(f, "{summary} (HTTP {status}): {detail}")
                } else {
                    write!(f, "{summary} (HTTP {status})")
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
    pub fn max_base64_len(protocol: DictationProtocol) -> usize {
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedEndpoint {
    pub url: Url,
    pub protocol: DictationProtocol,
    pub model: Option<String>,
    pub api_key: Option<String>,
    pub is_loopback: bool,
    pub audio_destination: DictationAudioDestination,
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
            .map_err(|e| TranscriptionError::InvalidAudio(e.to_string()))?;
        let mut form = reqwest::multipart::Form::new().part(self.file_field, file);
        for (name, value) in self.text_fields {
            form = form.text(name, value);
        }
        Ok(form)
    }
}

pub trait BatchTranscriber: Send + Sync {
    fn protocol(&self) -> DictationProtocol;

    fn build_spec(
        &self,
        audio: &BatchAudio,
        endpoint: &ResolvedEndpoint,
        hints: &TranscriptionHints,
    ) -> Result<MultipartPayloadSpec, TranscriptionError>;

    fn transcribe<'a>(
        &'a self,
        request: TranscriptionRequest,
    ) -> Pin<Box<dyn Future<Output = Result<String, TranscriptionError>> + Send + 'a>>;
}

pub struct DeepseekToolsAsrTranscriber;

impl BatchTranscriber for DeepseekToolsAsrTranscriber {
    fn protocol(&self) -> DictationProtocol {
        DictationProtocol::DeepseekToolsAsr
    }

    fn build_spec(
        &self,
        audio: &BatchAudio,
        _endpoint: &ResolvedEndpoint,
        _hints: &TranscriptionHints,
    ) -> Result<MultipartPayloadSpec, TranscriptionError> {
        Ok(MultipartPayloadSpec {
            file_field: "file",
            file_name: audio.file_name,
            mime_type: audio.mime_type,
            text_fields: Vec::new(),
        })
    }

    fn transcribe<'a>(
        &'a self,
        request: TranscriptionRequest,
    ) -> Pin<Box<dyn Future<Output = Result<String, TranscriptionError>> + Send + 'a>> {
        Box::pin(async move {
            let spec = self.build_spec(&request.audio, &request.endpoint, &request.hints)?;
            execute_multipart_request(request, spec).await
        })
    }
}

pub struct OpenAiAudioTranscriber;

impl BatchTranscriber for OpenAiAudioTranscriber {
    fn protocol(&self) -> DictationProtocol {
        DictationProtocol::OpenaiAudioTranscriptions
    }

    fn build_spec(
        &self,
        audio: &BatchAudio,
        endpoint: &ResolvedEndpoint,
        hints: &TranscriptionHints,
    ) -> Result<MultipartPayloadSpec, TranscriptionError> {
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

    fn transcribe<'a>(
        &'a self,
        request: TranscriptionRequest,
    ) -> Pin<Box<dyn Future<Output = Result<String, TranscriptionError>> + Send + 'a>> {
        Box::pin(async move {
            let spec = self.build_spec(&request.audio, &request.endpoint, &request.hints)?;
            execute_multipart_request(request, spec).await
        })
    }
}

pub fn transcriber_for(protocol: DictationProtocol) -> Box<dyn BatchTranscriber> {
    match protocol {
        DictationProtocol::DeepseekToolsAsr => Box::new(DeepseekToolsAsrTranscriber),
        DictationProtocol::OpenaiAudioTranscriptions => Box::new(OpenAiAudioTranscriber),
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
        .map_err(|e| TranscriptionError::NetworkConfig(e.to_string()))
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
                message: error.to_string(),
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
    while let Some(chunk) =
        response
            .chunk()
            .await
            .map_err(|error| TranscriptionError::Transport {
                code: "dictation_transport_error",
                message: error.to_string(),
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

fn extract_error_detail(body: &[u8]) -> Option<String> {
    let value: Value = serde_json::from_slice(body).ok()?;
    let raw = value
        .get("error")
        .and_then(|err| err.get("message").or(Some(err)))
        .and_then(Value::as_str)
        .or_else(|| value.get("message").and_then(Value::as_str))?;
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .collect::<String>()
        .trim()
        .chars()
        .take(200)
        .collect();
    (!cleaned.is_empty()).then_some(cleaned)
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

pub fn default_model_for_provider(provider_name: &str) -> &'static str {
    match provider_name {
        "openai" => "gpt-4o-mini-transcribe",
        "groq" => "whisper-large-v3-turbo",
        "siliconflow" => "FunAudioLLM/SenseVoiceSmall",
        "togetherai" => "openai/whisper-large-v3",
        "fireworks-ai" => "whisper-v3-turbo",
        "mistral" => "voxtral-mini-latest",
        _ => "whisper-1",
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
    let base_url = row.configuration.get("baseUrl").and_then(Value::as_str)?;
    let parsed = parse_trusted_base_url(base_url).ok()?;
    let endpoint_host = endpoint_host_display(base_url);

    if official_deepseek(row) {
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

    let info = maka_providers::dictation_provider_info(&row.provider.name)?;
    if !info.openai_compatible_audio {
        return None;
    }

    let is_loopback = is_loopback_url(&parsed);
    if !is_loopback && parsed.scheme() != "https" {
        return None;
    }

    Some(ClassifiedConnection {
        supported_protocols: vec![DictationProtocol::OpenaiAudioTranscriptions],
        default_protocol: DictationProtocol::OpenaiAudioTranscriptions,
        default_model: Some(default_model_for_provider(&row.provider.name).to_owned()),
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

pub(crate) async fn choices_and_resolved(
    store: &ConfigurationStore,
    policy: &DictationPolicy,
) -> Result<(Vec<DictationChoice>, Option<DictationResolved>), String> {
    let catalog = store
        .catalog()
        .await
        .map_err(|_| "settings_store_unavailable")?;
    let mut choices = Vec::new();
    for row in catalog.connections {
        let Some(classified) = classify_connection(&row) else {
            continue;
        };
        let status = store
            .credential_status(CredentialLocator::Connection {
                connection_id: row.connection_id.clone(),
                kind: ConnectionCredentialKind::Provider,
            })
            .await
            .map_err(|_| "settings_store_unavailable")?;
        let has_credential = matches!(
            status,
            CredentialVaultQueryResult::Status { status } if status.basis().is_some()
        );
        let blocked_reason = choice_blocked_reason(
            classified.is_loopback,
            policy.allow_loopback,
            classified.api_key_required,
            has_credential,
        );
        choices.push(DictationChoice {
            name: row.name,
            provider_name: row.provider.name,
            basis: ConnectionVersionBasis {
                connection_id: row.connection_id,
                revision: row.revision,
            },
            supported_protocols: classified.supported_protocols,
            default_protocol: classified.default_protocol,
            default_model: classified.default_model,
            backend_kind: DictationBackendKind::Connection,
            execution_site: DictationExecutionSite::SettingsHost,
            audio_destination: classified.audio_destination,
            recognition_mode: DictationRecognitionMode::Batch,
            is_loopback: classified.is_loopback,
            endpoint_host: classified.endpoint_host,
            has_credential,
            api_key_required: classified.api_key_required,
            ready: blocked_reason.is_none(),
            blocked_reason,
        });
    }

    let resolved = resolve_policy_choice(policy, &choices);
    Ok((choices, resolved))
}

fn resolve_policy_choice(
    policy: &DictationPolicy,
    choices: &[DictationChoice],
) -> Option<DictationResolved> {
    if let Some(DictationTarget::Connection {
        connection_id,
        protocol,
        model,
    }) = &policy.target
    {
        let choice = choices
            .iter()
            .find(|item| item.basis.connection_id == *connection_id)?;
        let effective_model = match protocol {
            DictationProtocol::DeepseekToolsAsr => None,
            DictationProtocol::OpenaiAudioTranscriptions => model
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
                .or_else(|| choice.default_model.clone()),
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
            name: choice.name.clone(),
            provider_name: choice.provider_name.clone(),
            basis: choice.basis.clone(),
            protocol: *protocol,
            model: effective_model,
            backend_kind: choice.backend_kind,
            execution_site: choice.execution_site,
            audio_destination: choice.audio_destination,
            recognition_mode: choice.recognition_mode,
            is_loopback: choice.is_loopback,
            endpoint_host: choice.endpoint_host.clone(),
            ready: blocked_reason.is_none(),
            blocked_reason,
        });
    }

    let ready: Vec<&DictationChoice> = choices.iter().filter(|choice| choice.ready).collect();
    if ready.len() == 1 {
        let choice = ready[0];
        return Some(DictationResolved {
            name: choice.name.clone(),
            provider_name: choice.provider_name.clone(),
            basis: choice.basis.clone(),
            protocol: choice.default_protocol,
            model: choice.default_model.clone(),
            backend_kind: choice.backend_kind,
            execution_site: choice.execution_site,
            audio_destination: choice.audio_destination,
            recognition_mode: choice.recognition_mode,
            is_loopback: choice.is_loopback,
            endpoint_host: choice.endpoint_host.clone(),
            ready: true,
            blocked_reason: None,
        });
    }
    None
}

pub(crate) async fn dictation_connections(store: &ConfigurationStore) -> Result<Value, String> {
    let policy = store
        .runtime_policy()
        .await
        .map_err(|_| "Could not read dictation settings")?
        .policy
        .dictation;
    let (choices, _) = choices_and_resolved(store, &policy)
        .await
        .map_err(|_| "Could not read model connections")?;
    let options: Vec<DictationConnection> = choices
        .into_iter()
        .filter(|choice| choice.ready)
        .map(|choice| DictationConnection {
            name: choice.name,
            basis: choice.basis,
        })
        .collect();
    crate::connections::encode(options)
}

fn validate_request_hints(
    model: Option<String>,
    language: Option<String>,
    prompt: Option<String>,
) -> Result<(Option<String>, Option<String>, Option<String>), TranscriptionError> {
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
            "Select an eligible DeepSeek or OpenAI-compatible connection".into(),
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

    let hints = TranscriptionHints {
        language: input_language.or(policy_language),
        prompt: input_prompt.or(policy_prompt),
    };

    let audio = BatchAudio::from_base64_wav(&input.audio, protocol)?;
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
    transcriber_for(protocol).transcribe(request).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::configuration::policy::{NetworkProxy, ProxyProtocol};
    use maka_agent_facts::configuration::{CatalogMutationResult, ConnectionCredentialTarget};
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

    #[test]
    fn protocol_dispatch_and_multipart_specs() {
        let audio =
            BatchAudio::from_base64_wav(&sample_wav_b64(), DictationProtocol::DeepseekToolsAsr)
                .expect("valid wav");
        let deepseek_endpoint = ResolvedEndpoint {
            url: Url::parse(DEEPSEEK_ASR_URL).unwrap(),
            protocol: DictationProtocol::DeepseekToolsAsr,
            model: None,
            api_key: Some("sk-ds".into()),
            is_loopback: false,
            audio_destination: DictationAudioDestination::RemoteEndpoint,
        };
        let hints = TranscriptionHints {
            language: Some("zh".into()),
            prompt: Some("Maka".into()),
        };
        let ds_transcriber = transcriber_for(DictationProtocol::DeepseekToolsAsr);
        assert_eq!(
            ds_transcriber.protocol(),
            DictationProtocol::DeepseekToolsAsr
        );
        let ds_spec = ds_transcriber
            .build_spec(&audio, &deepseek_endpoint, &hints)
            .unwrap();
        assert_eq!(ds_spec.file_field, "file");
        assert_eq!(ds_spec.file_name, "speech.wav");
        assert_eq!(ds_spec.mime_type, "audio/wav");
        assert!(ds_spec.text_fields.is_empty());

        let oai_endpoint = ResolvedEndpoint {
            url: Url::parse("https://api.openai.com/v1/audio/transcriptions").unwrap(),
            protocol: DictationProtocol::OpenaiAudioTranscriptions,
            model: Some("gpt-4o-mini-transcribe".into()),
            api_key: Some("sk-oai".into()),
            is_loopback: false,
            audio_destination: DictationAudioDestination::RemoteEndpoint,
        };
        let oai_transcriber = transcriber_for(DictationProtocol::OpenaiAudioTranscriptions);
        assert_eq!(
            oai_transcriber.protocol(),
            DictationProtocol::OpenaiAudioTranscriptions
        );
        let oai_spec = oai_transcriber
            .build_spec(&audio, &oai_endpoint, &hints)
            .unwrap();
        assert_eq!(oai_spec.file_field, "file");
        assert_eq!(
            oai_spec.text_fields,
            vec![
                ("model", "gpt-4o-mini-transcribe".into()),
                ("response_format", "json".into()),
                ("language", "zh".into()),
                ("prompt", "Maka".into()),
            ]
        );

        let missing_model_endpoint = ResolvedEndpoint {
            model: Some("   ".into()),
            ..oai_endpoint
        };
        assert_eq!(
            oai_transcriber.build_spec(
                &audio,
                &missing_model_endpoint,
                &TranscriptionHints::default()
            ),
            Err(TranscriptionError::MissingModel)
        );
    }

    #[test]
    fn url_validation_blocks_untrusted_and_unauthorized_loopback() {
        let err = resolve_transcription_url(
            "http://api.openai.com/v1",
            DictationProtocol::OpenaiAudioTranscriptions,
            true,
        )
        .unwrap_err();
        assert_eq!(err.code(), "dictation_untrusted_endpoint");

        for blocked in [
            "http://169.254.169.254/latest/meta-data",
            "https://169.254.169.254/v1",
            "http://0.0.0.0:8000/v1",
            "http://[::]:8000/v1",
            "http://[fe80::1]:8000/v1",
            "http://[::ffff:169.254.169.254]/v1",
            "https://user:pass@api.openai.com/v1",
            "https://api.openai.com/v1?foo=bar",
            "ftp://api.openai.com/v1",
        ] {
            let err = resolve_transcription_url(
                blocked,
                DictationProtocol::OpenaiAudioTranscriptions,
                true,
            )
            .unwrap_err();
            assert_eq!(
                err.code(),
                "dictation_untrusted_endpoint",
                "expected untrusted for {blocked}"
            );
        }

        let err = resolve_transcription_url(
            "https://evil.example.com/v1",
            DictationProtocol::DeepseekToolsAsr,
            true,
        )
        .unwrap_err();
        assert_eq!(err.code(), "dictation_untrusted_endpoint");

        for loopback in [
            "http://127.0.0.1:8000/v1",
            "http://localhost:8080",
            "http://[::1]:9000/v1",
        ] {
            let err = resolve_transcription_url(
                loopback,
                DictationProtocol::OpenaiAudioTranscriptions,
                false,
            )
            .unwrap_err();
            assert_eq!(
                err,
                TranscriptionError::LoopbackNotAuthorized,
                "expected loopback blocked for {loopback}"
            );
        }

        let (url, is_loopback, dest) = resolve_transcription_url(
            "http://127.0.0.1:8000",
            DictationProtocol::OpenaiAudioTranscriptions,
            true,
        )
        .unwrap();
        assert_eq!(
            url.as_str(),
            "http://127.0.0.1:8000/v1/audio/transcriptions"
        );
        assert!(is_loopback);
        assert_eq!(dest, DictationAudioDestination::HostLoopback);

        let (url, is_loopback, dest) = resolve_transcription_url(
            "https://api.groq.com/openai/v1",
            DictationProtocol::OpenaiAudioTranscriptions,
            false,
        )
        .unwrap();
        assert_eq!(
            url.as_str(),
            "https://api.groq.com/openai/v1/audio/transcriptions"
        );
        assert!(!is_loopback);
        assert_eq!(dest, DictationAudioDestination::RemoteEndpoint);
    }

    #[test]
    fn http_error_code_mapping_and_response_parsing() {
        let cases = [
            (reqwest::StatusCode::UNAUTHORIZED, "dictation_auth_failed"),
            (reqwest::StatusCode::FORBIDDEN, "dictation_auth_failed"),
            (
                reqwest::StatusCode::NOT_FOUND,
                "dictation_endpoint_not_found",
            ),
            (
                reqwest::StatusCode::PAYLOAD_TOO_LARGE,
                "dictation_payload_too_large",
            ),
            (
                reqwest::StatusCode::TOO_MANY_REQUESTS,
                "dictation_rate_limited",
            ),
            (
                reqwest::StatusCode::INTERNAL_SERVER_ERROR,
                "dictation_service_unavailable",
            ),
            (
                reqwest::StatusCode::BAD_GATEWAY,
                "dictation_service_unavailable",
            ),
            (reqwest::StatusCode::BAD_REQUEST, "dictation_http_error"),
        ];
        for (status, expected_code) in cases {
            let err = map_http_error(status, br#"{"error":{"message":"invalid model"}}"#);
            assert_eq!(err.code(), expected_code);
            assert!(err.to_string().contains("invalid model"));
        }

        assert_eq!(
            parse_transcript_response(br#"{"text":"hello world"}"#).unwrap(),
            "hello world"
        );
        assert_eq!(
            parse_transcript_response(br#"{"result":"nope"}"#)
                .unwrap_err()
                .code(),
            "dictation_invalid_response"
        );
        assert_eq!(
            parse_transcript_response(b"not json").unwrap_err().code(),
            "dictation_invalid_response"
        );
    }

    async fn spawn_mock_asr_server(
        response_status: &'static str,
        response_body: &'static str,
    ) -> (String, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 64 * 1024];
            let mut received = Vec::new();
            let mut content_length: Option<usize> = None;
            let mut header_end: Option<usize> = None;
            loop {
                let n = socket.read(&mut buf).await.unwrap();
                if n == 0 {
                    break;
                }
                received.extend_from_slice(&buf[..n]);
                if header_end.is_none()
                    && let Some(pos) = received.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    header_end = Some(pos + 4);
                    let headers = String::from_utf8_lossy(&received[..pos]);
                    for line in headers.lines() {
                        if let Some((k, v)) = line.split_once(':')
                            && k.eq_ignore_ascii_case("content-length")
                        {
                            content_length = v.trim().parse::<usize>().ok();
                        }
                    }
                }
                if let (Some(h_end), Some(c_len)) = (header_end, content_length)
                    && received.len() >= h_end + c_len
                {
                    break;
                }
            }
            let reply = format!(
                "HTTP/1.1 {response_status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response_body}",
                response_body.len()
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&received).into_owned()
        });
        (format!("http://127.0.0.1:{}", addr.port()), handle)
    }

    #[tokio::test]
    async fn openai_loopback_wire_request_bypasses_proxy_and_sends_multipart() {
        let (base_url, server) = spawn_mock_asr_server("200 OK", r#"{"text":"你好 Maka"}"#).await;
        let broken_proxy = maka_network::Policy::from_settings(
            &NetworkProxy {
                enabled: true,
                protocol: ProxyProtocol::Http,
                host: "127.0.0.1".into(),
                port: 1,
                auth_enabled: false,
                username: String::new(),
                bypass_list: Vec::new(),
                auto_bypass_domains: Vec::new(),
            },
            None,
        )
        .unwrap();

        let (url, is_loopback, audio_destination) = resolve_transcription_url(
            &base_url,
            DictationProtocol::OpenaiAudioTranscriptions,
            true,
        )
        .unwrap();
        assert!(is_loopback);
        let request = TranscriptionRequest {
            audio: BatchAudio::from_base64_wav(
                &sample_wav_b64(),
                DictationProtocol::OpenaiAudioTranscriptions,
            )
            .unwrap(),
            endpoint: ResolvedEndpoint {
                url,
                protocol: DictationProtocol::OpenaiAudioTranscriptions,
                model: Some("whisper-large-v3-turbo".into()),
                api_key: Some("test-bearer-token".into()),
                is_loopback,
                audio_destination,
            },
            hints: TranscriptionHints {
                language: Some("zh".into()),
                prompt: Some("Maka RFC 8174".into()),
            },
            network_policy: broken_proxy,
        };

        let text = transcriber_for(DictationProtocol::OpenaiAudioTranscriptions)
            .transcribe(request)
            .await
            .unwrap();
        assert_eq!(text, "你好 Maka");

        let raw_http = server.await.unwrap();
        assert!(raw_http.starts_with("POST /v1/audio/transcriptions HTTP/1.1"));
        assert!(
            raw_http
                .to_ascii_lowercase()
                .contains("authorization: bearer test-bearer-token")
        );
        assert!(raw_http.contains(r#"name="file"; filename="speech.wav""#));
        assert!(raw_http.contains("name=\"model\"\r\n\r\nwhisper-large-v3-turbo"));
        assert!(raw_http.contains("name=\"response_format\"\r\n\r\njson"));
        assert!(raw_http.contains("name=\"language\"\r\n\r\nzh"));
        assert!(raw_http.contains("name=\"prompt\"\r\n\r\nMaka RFC 8174"));
    }

    #[tokio::test]
    async fn v1_fallback_and_store_policy_enforcement() {
        let temp = tempfile::tempdir().unwrap();
        let owner = Arc::new(
            RootOwner::create(
                &temp.path().join("root"),
                &RootNamespaces {
                    ownership: temp.path().join("owners"),
                    control: temp.path().join("control"),
                },
            )
            .unwrap(),
        );
        let store = ConfigurationStore::for_root(owner).await.unwrap();

        let (base_url, server) = spawn_mock_asr_server("200 OK", r#"{"text":"local ok"}"#).await;

        let local_provider = json!({
            "packageId": maka_providers::api::ID,
            "entryId": maka_providers::api::ID,
            "scope": "profile",
            "name": "localai"
        });
        let local_cfg = json!({ "baseUrl": format!("{base_url}/v1") });
        let CatalogMutationResult::Committed {
            catalog_revision: rev1,
            connection: Some(local_basis),
            ..
        } = store
            .create_connection(
                serde_json::from_value(json!({
                    "expectedCatalogRevision": 0,
                    "connection": {
                        "slug": "local-whisper",
                        "name": "Local Whisper",
                        "provider": local_provider,
                        "configuration": local_cfg,
                        "enabled": true,
                        "enabledModelIds": []
                    }
                }))
                .unwrap(),
            )
            .await
            .unwrap()
        else {
            panic!("expected committed local connection");
        };

        let ds_provider = json!({
            "packageId": maka_providers::api::ID,
            "entryId": maka_providers::api::ID,
            "scope": "profile",
            "name": "deepseek"
        });
        let ds_cfg = json!({ "baseUrl": "https://api.deepseek.com" });
        let CatalogMutationResult::Committed {
            connection: Some(ds_basis),
            ..
        } = store
            .create_connection(
                serde_json::from_value(json!({
                    "expectedCatalogRevision": rev1,
                    "connection": {
                        "slug": "official-deepseek",
                        "name": "Official DeepSeek",
                        "provider": ds_provider,
                        "configuration": ds_cfg,
                        "enabled": true,
                        "enabledModelIds": []
                    }
                }))
                .unwrap(),
            )
            .await
            .unwrap()
        else {
            panic!("expected committed deepseek connection");
        };
        let ds_target = ConnectionCredentialTarget {
            connection_id: ds_basis.connection_id.clone(),
            revision: ds_basis.revision,
            slug: "official-deepseek".into(),
            provider: serde_json::from_value(ds_provider).unwrap(),
            configuration: ds_cfg.clone(),
        };
        let store = Arc::new(store);
        let LoginPreparation::Ready(ticket) = store
            .prepare_oauth_login(LoginStart {
                expected_credential: None,
                attempt_id: uuid::Uuid::new_v4().to_string(),
                target: OAuthTarget::Existing {
                    expected: ds_target,
                    configuration: ds_cfg,
                },
                authentication: AuthenticationInput {
                    method: "api-key".into(),
                    input: json!({}),
                },
            })
            .await
            .unwrap()
        else {
            panic!("expected login preparation");
        };
        assert!(ticket.claim().await.unwrap());
        assert!(matches!(
            ticket
                .complete(
                    ProviderCredential {
                        secret: "sk-deepseek-test".into(),
                        refresh_at: None,
                    },
                    1,
                )
                .await
                .unwrap(),
            LoginCompletion::Committed(_)
        ));

        let initial_policy = store.runtime_policy().await.unwrap().policy.dictation;
        let (choices, resolved) = choices_and_resolved(&store, &initial_policy).await.unwrap();
        assert_eq!(choices.len(), 2);
        let local_choice = choices
            .iter()
            .find(|c| c.basis.connection_id == local_basis.connection_id)
            .unwrap();
        assert!(local_choice.is_loopback);
        assert!(!local_choice.ready);
        assert_eq!(
            local_choice.blocked_reason.as_deref(),
            Some("loopback_not_authorized")
        );
        let resolved = resolved.unwrap();
        assert_eq!(resolved.basis.connection_id, ds_basis.connection_id);
        assert_eq!(resolved.protocol, DictationProtocol::DeepseekToolsAsr);

        let v1_list = dictation_connections(&store).await.unwrap();
        let v1_arr = v1_list.as_array().unwrap();
        assert_eq!(v1_arr.len(), 1);
        assert_eq!(v1_arr[0]["name"], "Official DeepSeek");

        let err = transcribe_inner(
            &store,
            DictationInput {
                connection: local_basis.clone(),
                audio: sample_wav_b64(),
                protocol: None,
                model: None,
                language: None,
                prompt: None,
            },
        )
        .await
        .unwrap_err();
        assert_eq!(err, TranscriptionError::LoopbackNotAuthorized);

        store
            .set_dictation(
                0,
                DictationPolicy {
                    target: Some(DictationTarget::Connection {
                        connection_id: local_basis.connection_id.clone(),
                        protocol: DictationProtocol::OpenaiAudioTranscriptions,
                        model: Some("sensevoice-small".into()),
                    }),
                    allow_loopback: true,
                    language: Some("en".into()),
                    prompt: Some("Antigravity".into()),
                },
            )
            .await
            .unwrap();

        let bad_input_err = transcribe_inner(
            &store,
            DictationInput {
                connection: local_basis.clone(),
                audio: sample_wav_b64(),
                protocol: None,
                model: Some("bad\0model".into()),
                language: None,
                prompt: None,
            },
        )
        .await
        .unwrap_err();
        assert_eq!(bad_input_err.code(), "dictation_invalid_input");

        let text = transcribe_inner(
            &store,
            DictationInput {
                connection: local_basis,
                audio: sample_wav_b64(),
                protocol: None,
                model: None,
                language: None,
                prompt: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(text, "local ok");

        let raw_http = server.await.unwrap();
        assert!(raw_http.starts_with("POST /v1/audio/transcriptions HTTP/1.1"));
        assert!(!raw_http.to_ascii_lowercase().contains("authorization:"));
        assert!(raw_http.contains("name=\"model\"\r\n\r\nsensevoice-small"));
        assert!(raw_http.contains("name=\"language\"\r\n\r\nen"));
        assert!(raw_http.contains("name=\"prompt\"\r\n\r\nAntigravity"));
    }

    #[test]
    fn request_input_validation_rejects_control_chars_and_excess_length() {
        for (model, language, prompt) in [
            (Some("whisper\0".into()), None, None),
            (Some("m".repeat(MAX_DICTATION_MODEL_CHARS + 1)), None, None),
            (None, Some("zh\n".into()), None),
            (
                None,
                Some("x".repeat(MAX_DICTATION_LANGUAGE_CHARS + 1)),
                None,
            ),
            (None, None, Some("bad\x07prompt".into())),
            (None, None, Some("p".repeat(MAX_DICTATION_PROMPT_CHARS + 1))),
        ] {
            let err = validate_request_hints(model, language, prompt).unwrap_err();
            assert_eq!(err.code(), "dictation_invalid_input");
        }

        let (model, language, prompt) = validate_request_hints(
            Some("  whisper-1  ".into()),
            Some("  zh  ".into()),
            Some("   ".into()),
        )
        .unwrap();
        assert_eq!(model.as_deref(), Some("whisper-1"));
        assert_eq!(language.as_deref(), Some("zh"));
        assert_eq!(prompt, None);
    }

    #[test]
    fn base64_precheck_rejects_oversized_payload_before_decoding() {
        let deepseek_over =
            "!".repeat(BatchAudio::max_base64_len(DictationProtocol::DeepseekToolsAsr) + 1);
        let err = BatchAudio::from_base64_wav(&deepseek_over, DictationProtocol::DeepseekToolsAsr)
            .unwrap_err();
        assert_eq!(
            err,
            TranscriptionError::InvalidAudio("Invalid WAV recording".into())
        );

        let openai_over = "!"
            .repeat(BatchAudio::max_base64_len(DictationProtocol::OpenaiAudioTranscriptions) + 1);
        let err =
            BatchAudio::from_base64_wav(&openai_over, DictationProtocol::OpenaiAudioTranscriptions)
                .unwrap_err();
        assert_eq!(
            err,
            TranscriptionError::InvalidAudio("Invalid WAV recording".into())
        );

        let err = BatchAudio::from_base64_wav("", DictationProtocol::OpenaiAudioTranscriptions)
            .unwrap_err();
        assert_eq!(
            err,
            TranscriptionError::InvalidAudio("Invalid WAV recording".into())
        );
    }

    #[tokio::test]
    async fn response_body_over_limit_is_rejected_for_content_length_and_chunked_streams() {
        // Case 1: Content-Length header exceeds MAX_TRANSCRIPTION_RESPONSE_BYTES.
        let listener_cl = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_cl = listener_cl.local_addr().unwrap();
        let server_cl = tokio::spawn(async move {
            let (mut socket, _) = listener_cl.accept().await.unwrap();
            let mut drain = vec![0u8; 8192];
            let _ = socket.read(&mut drain).await;
            let oversized_len = MAX_TRANSCRIPTION_RESPONSE_BYTES + 1;
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {oversized_len}\r\nConnection: close\r\n\r\n"
            );
            let _ = socket.write_all(reply.as_bytes()).await;
        });

        let (url, is_loopback, dest) = resolve_transcription_url(
            &format!("http://127.0.0.1:{}", addr_cl.port()),
            DictationProtocol::OpenaiAudioTranscriptions,
            true,
        )
        .unwrap();
        let err = transcriber_for(DictationProtocol::OpenaiAudioTranscriptions)
            .transcribe(TranscriptionRequest {
                audio: BatchAudio::from_base64_wav(
                    &sample_wav_b64(),
                    DictationProtocol::OpenaiAudioTranscriptions,
                )
                .unwrap(),
                endpoint: ResolvedEndpoint {
                    url,
                    protocol: DictationProtocol::OpenaiAudioTranscriptions,
                    model: Some("whisper-1".into()),
                    api_key: None,
                    is_loopback,
                    audio_destination: dest,
                },
                hints: TranscriptionHints::default(),
                network_policy: maka_network::Policy::default(),
            })
            .await
            .unwrap_err();
        assert_eq!(err.code(), "dictation_invalid_response");
        assert!(err.to_string().contains("exceeded size limit"));
        let _ = server_cl.await;

        // Case 2: Streaming body without Content-Length exceeds MAX_TRANSCRIPTION_RESPONSE_BYTES.
        let listener_stream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_stream = listener_stream.local_addr().unwrap();
        let server_stream = tokio::spawn(async move {
            let (mut socket, _) = listener_stream.accept().await.unwrap();
            let mut drain = vec![0u8; 8192];
            let _ = socket.read(&mut drain).await;
            let header =
                b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n";
            if socket.write_all(header).await.is_err() {
                return;
            }
            let chunk = vec![b'a'; 64 * 1024];
            for _ in 0..((MAX_TRANSCRIPTION_RESPONSE_BYTES / chunk.len()) + 2) {
                if socket.write_all(&chunk).await.is_err() {
                    break;
                }
            }
        });

        let (url, is_loopback, dest) = resolve_transcription_url(
            &format!("http://127.0.0.1:{}", addr_stream.port()),
            DictationProtocol::OpenaiAudioTranscriptions,
            true,
        )
        .unwrap();
        let err = transcriber_for(DictationProtocol::OpenaiAudioTranscriptions)
            .transcribe(TranscriptionRequest {
                audio: BatchAudio::from_base64_wav(
                    &sample_wav_b64(),
                    DictationProtocol::OpenaiAudioTranscriptions,
                )
                .unwrap(),
                endpoint: ResolvedEndpoint {
                    url,
                    protocol: DictationProtocol::OpenaiAudioTranscriptions,
                    model: Some("whisper-1".into()),
                    api_key: None,
                    is_loopback,
                    audio_destination: dest,
                },
                hints: TranscriptionHints::default(),
                network_policy: maka_network::Policy::default(),
            })
            .await
            .unwrap_err();
        assert_eq!(err.code(), "dictation_invalid_response");
        assert!(err.to_string().contains("exceeded size limit"));
        let _ = server_stream.await;
    }
}
