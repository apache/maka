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
    BatchAudio, DEEPSEEK_ASR_URL, DEEPSEEK_MAX_WAV_BYTES, MultipartPayloadSpec,
    OPENAI_MAX_WAV_BYTES, ResolvedEndpoint, TranscriptionError, TranscriptionHints,
    is_loopback_url, map_http_error, parse_transcript_response, parse_trusted_base_url,
    sanitize_error_code,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use maka_agent_facts::configuration::policy::{DictationAudioDestination, DictationProtocol};
use reqwest::{StatusCode, Url, header::HeaderMap};
use serde_json::{Value, json};
use std::fmt;

pub const DEEPGRAM_MAX_WAV_BYTES: usize = 25 * 1024 * 1024;
// DashScope inline Data URI enforces a 10 MB ceiling after Base64 expansion (~4/3x).
pub const DASHSCOPE_MAX_WAV_BYTES: usize = 7 * 1024 * 1024;
pub const VOLCENGINE_MAX_WAV_BYTES: usize = 25 * 1024 * 1024;

const MAX_HINT_TERMS: usize = 20;
const MAX_HINT_TERM_CHARS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TranscriberCapabilities {
    pub max_wav_bytes: usize,
    pub requires_model: bool,
    pub supports_language_hint: bool,
    pub supports_prompt_hint: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub enum PreparedBody {
    Multipart {
        spec: MultipartPayloadSpec,
        audio_bytes: Vec<u8>,
    },
    RawBytes {
        content_type: &'static str,
        bytes: Vec<u8>,
    },
    Json(Value),
}

impl fmt::Debug for PreparedBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Multipart { spec, audio_bytes } => f
                .debug_struct("Multipart")
                .field("spec", spec)
                .field("audio_bytes_len", &audio_bytes.len())
                .finish(),
            Self::RawBytes {
                content_type,
                bytes,
            } => f
                .debug_struct("RawBytes")
                .field("content_type", content_type)
                .field("bytes_len", &bytes.len())
                .finish(),
            Self::Json(_) => write!(f, "Json([REDACTED])"),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct PreparedHttpRequest {
    pub url: Url,
    pub headers: Vec<(&'static str, String)>,
    pub body: PreparedBody,
}

fn is_sensitive_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("authorization")
        || name.eq_ignore_ascii_case("x-api-key")
        || name.eq_ignore_ascii_case("x-api-app-key")
        || name.eq_ignore_ascii_case("x-api-access-key")
}

impl fmt::Debug for PreparedHttpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let redacted_headers: Vec<(&str, &str)> = self
            .headers
            .iter()
            .map(|(k, v)| {
                if is_sensitive_header(k) {
                    (*k, "[REDACTED]")
                } else {
                    (*k, v.as_str())
                }
            })
            .collect();
        f.debug_struct("PreparedHttpRequest")
            .field("url", &self.url)
            .field("headers", &redacted_headers)
            .field("body", &self.body)
            .finish()
    }
}

/// Pure wire-codec contract for speech-to-text protocols.
/// Transport security (timeouts, redirect denial, proxy bypass, bounded reads)
/// is enforced uniformly by `execute_prepared_request`.
pub trait SpeechTranscriber: Sync {
    fn protocol(&self) -> DictationProtocol;
    fn capabilities(&self) -> TranscriberCapabilities;

    fn supports_batch_model(&self, _model: &str) -> bool {
        true
    }

    fn resolve_url(
        &self,
        base_url: &str,
        allow_loopback: bool,
    ) -> Result<(Url, bool, DictationAudioDestination), TranscriptionError>;

    fn build_request(
        &self,
        audio: BatchAudio,
        endpoint: &ResolvedEndpoint,
        hints: &TranscriptionHints,
    ) -> Result<PreparedHttpRequest, TranscriptionError>;

    fn parse_response(
        &self,
        status: StatusCode,
        headers: &HeaderMap,
        body: &[u8],
    ) -> Result<String, TranscriptionError>;
}

static DEEPSEEK_TRANSCRIBER: DeepseekTranscriber = DeepseekTranscriber;
static OPENAI_TRANSCRIBER: OpenAiTranscriber = OpenAiTranscriber;
static DEEPGRAM_TRANSCRIBER: DeepgramTranscriber = DeepgramTranscriber;
static DASHSCOPE_TRANSCRIBER: DashscopeTranscriber = DashscopeTranscriber;
static VOLCENGINE_FLASH_TRANSCRIBER: VolcengineFlashTranscriber = VolcengineFlashTranscriber;

pub fn transcriber_for(protocol: DictationProtocol) -> &'static dyn SpeechTranscriber {
    match protocol {
        DictationProtocol::DeepseekToolsAsr => &DEEPSEEK_TRANSCRIBER,
        DictationProtocol::OpenaiAudioTranscriptions => &OPENAI_TRANSCRIBER,
        DictationProtocol::DeepgramListenV1 => &DEEPGRAM_TRANSCRIBER,
        DictationProtocol::DashscopeAsr => &DASHSCOPE_TRANSCRIBER,
        DictationProtocol::VolcengineAsrFlash => &VOLCENGINE_FLASH_TRANSCRIBER,
    }
}

fn resolve_https_or_loopback(
    base_url: &str,
    allow_loopback: bool,
) -> Result<(Url, bool, DictationAudioDestination), TranscriptionError> {
    let parsed = parse_trusted_base_url(base_url)?;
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
    let destination = if loopback {
        DictationAudioDestination::HostLoopback
    } else {
        DictationAudioDestination::RemoteEndpoint
    };
    Ok((parsed, loopback, destination))
}

fn required_model(endpoint: &ResolvedEndpoint) -> Result<String, TranscriptionError> {
    endpoint
        .model
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .ok_or(TranscriptionError::MissingModel)
}

fn non_empty_trimmed(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

fn parse_hint_terms(prompt: &str) -> Vec<String> {
    let mut terms = Vec::new();
    for part in prompt.split([',', '，', '\n', ';', '；']) {
        let trimmed = part.trim();
        if trimmed.is_empty() || trimmed.chars().count() > MAX_HINT_TERM_CHARS {
            continue;
        }
        if !terms.iter().any(|existing| existing == trimmed) {
            terms.push(trimmed.to_owned());
            if terms.len() >= MAX_HINT_TERMS {
                break;
            }
        }
    }
    terms
}

fn bearer_headers(endpoint: &ResolvedEndpoint) -> Vec<(&'static str, String)> {
    match endpoint.api_key.as_deref().filter(|s| !s.is_empty()) {
        Some(secret) => vec![("Authorization", format!("Bearer {secret}"))],
        None => Vec::new(),
    }
}

struct DeepseekTranscriber;

impl SpeechTranscriber for DeepseekTranscriber {
    fn protocol(&self) -> DictationProtocol {
        DictationProtocol::DeepseekToolsAsr
    }

    fn capabilities(&self) -> TranscriberCapabilities {
        TranscriberCapabilities {
            max_wav_bytes: DEEPSEEK_MAX_WAV_BYTES,
            requires_model: false,
            supports_language_hint: false,
            supports_prompt_hint: false,
        }
    }

    fn resolve_url(
        &self,
        base_url: &str,
        _allow_loopback: bool,
    ) -> Result<(Url, bool, DictationAudioDestination), TranscriptionError> {
        let parsed = parse_trusted_base_url(base_url)?;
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

    fn build_request(
        &self,
        audio: BatchAudio,
        endpoint: &ResolvedEndpoint,
        _hints: &TranscriptionHints,
    ) -> Result<PreparedHttpRequest, TranscriptionError> {
        let spec = MultipartPayloadSpec {
            file_field: "file",
            file_name: audio.file_name,
            mime_type: audio.mime_type,
            text_fields: Vec::new(),
        };
        Ok(PreparedHttpRequest {
            url: endpoint.url.clone(),
            headers: bearer_headers(endpoint),
            body: PreparedBody::Multipart {
                spec,
                audio_bytes: audio.bytes,
            },
        })
    }

    fn parse_response(
        &self,
        status: StatusCode,
        _headers: &HeaderMap,
        body: &[u8],
    ) -> Result<String, TranscriptionError> {
        if !status.is_success() {
            return Err(map_http_error(status, body));
        }
        parse_transcript_response(body)
    }
}

struct OpenAiTranscriber;

impl SpeechTranscriber for OpenAiTranscriber {
    fn protocol(&self) -> DictationProtocol {
        DictationProtocol::OpenaiAudioTranscriptions
    }

    fn capabilities(&self) -> TranscriberCapabilities {
        TranscriberCapabilities {
            max_wav_bytes: OPENAI_MAX_WAV_BYTES,
            requires_model: true,
            supports_language_hint: true,
            supports_prompt_hint: true,
        }
    }

    fn resolve_url(
        &self,
        base_url: &str,
        allow_loopback: bool,
    ) -> Result<(Url, bool, DictationAudioDestination), TranscriptionError> {
        let (mut parsed, loopback, destination) =
            resolve_https_or_loopback(base_url, allow_loopback)?;
        let trimmed_path = parsed.path().trim_end_matches('/');
        let target_path = if trimmed_path.ends_with("/audio/transcriptions") {
            trimmed_path.to_owned()
        } else if trimmed_path.is_empty() {
            "/v1/audio/transcriptions".to_owned()
        } else {
            format!("{trimmed_path}/audio/transcriptions")
        };
        parsed.set_path(&target_path);
        Ok((parsed, loopback, destination))
    }

    fn build_request(
        &self,
        audio: BatchAudio,
        endpoint: &ResolvedEndpoint,
        hints: &TranscriptionHints,
    ) -> Result<PreparedHttpRequest, TranscriptionError> {
        let model = required_model(endpoint)?;
        let mut text_fields = vec![("model", model), ("response_format", "json".to_owned())];
        if let Some(language) = non_empty_trimmed(hints.language.as_deref()) {
            text_fields.push(("language", language.to_owned()));
        }
        if let Some(prompt) = non_empty_trimmed(hints.prompt.as_deref()) {
            text_fields.push(("prompt", prompt.to_owned()));
        }
        let spec = MultipartPayloadSpec {
            file_field: "file",
            file_name: audio.file_name,
            mime_type: audio.mime_type,
            text_fields,
        };
        Ok(PreparedHttpRequest {
            url: endpoint.url.clone(),
            headers: bearer_headers(endpoint),
            body: PreparedBody::Multipart {
                spec,
                audio_bytes: audio.bytes,
            },
        })
    }

    fn parse_response(
        &self,
        status: StatusCode,
        _headers: &HeaderMap,
        body: &[u8],
    ) -> Result<String, TranscriptionError> {
        if !status.is_success() {
            return Err(map_http_error(status, body));
        }
        parse_transcript_response(body)
    }
}

struct DeepgramTranscriber;

impl SpeechTranscriber for DeepgramTranscriber {
    fn protocol(&self) -> DictationProtocol {
        DictationProtocol::DeepgramListenV1
    }

    fn capabilities(&self) -> TranscriberCapabilities {
        TranscriberCapabilities {
            max_wav_bytes: DEEPGRAM_MAX_WAV_BYTES,
            requires_model: true,
            supports_language_hint: true,
            supports_prompt_hint: true,
        }
    }

    fn supports_batch_model(&self, model: &str) -> bool {
        let lower = model.trim().to_ascii_lowercase();
        !(lower == "flux" || lower.starts_with("flux-") || lower.starts_with("flux_"))
    }

    fn resolve_url(
        &self,
        base_url: &str,
        allow_loopback: bool,
    ) -> Result<(Url, bool, DictationAudioDestination), TranscriptionError> {
        let (mut parsed, loopback, destination) =
            resolve_https_or_loopback(base_url, allow_loopback)?;
        let trimmed_path = parsed.path().trim_end_matches('/');
        let target_path = if trimmed_path.ends_with("/listen") {
            trimmed_path.to_owned()
        } else if trimmed_path.is_empty() {
            "/v1/listen".to_owned()
        } else {
            format!("{trimmed_path}/listen")
        };
        parsed.set_path(&target_path);
        Ok((parsed, loopback, destination))
    }

    fn build_request(
        &self,
        audio: BatchAudio,
        endpoint: &ResolvedEndpoint,
        hints: &TranscriptionHints,
    ) -> Result<PreparedHttpRequest, TranscriptionError> {
        let model = required_model(endpoint)?;
        if !self.supports_batch_model(&model) {
            return Err(TranscriptionError::InvalidInput(
                "Selected model requires streaming and is incompatible with Deepgram batch transcription".into(),
            ));
        }
        let mut url = endpoint.url.clone();
        {
            let mut query = url.query_pairs_mut();
            query.clear();
            query.append_pair("model", &model);
            query.append_pair("smart_format", "true");
            if let Some(language) = non_empty_trimmed(hints.language.as_deref()) {
                query.append_pair("language", language);
            } else {
                query.append_pair("detect_language", "true");
            }
            if let Some(prompt) = non_empty_trimmed(hints.prompt.as_deref()) {
                let lower_model = model.to_ascii_lowercase();
                let param_name = if lower_model.starts_with("nova-3") {
                    "keyterm"
                } else {
                    "keywords"
                };
                for term in parse_hint_terms(prompt) {
                    query.append_pair(param_name, &term);
                }
            }
        }
        let headers = match endpoint.api_key.as_deref().filter(|s| !s.is_empty()) {
            Some(secret) => vec![("Authorization", format!("Token {secret}"))],
            None => Vec::new(),
        };
        Ok(PreparedHttpRequest {
            url,
            headers,
            body: PreparedBody::RawBytes {
                content_type: audio.mime_type,
                bytes: audio.bytes,
            },
        })
    }

    fn parse_response(
        &self,
        status: StatusCode,
        _headers: &HeaderMap,
        body: &[u8],
    ) -> Result<String, TranscriptionError> {
        if !status.is_success() {
            return Err(map_http_error(status, body));
        }
        let value: Value = serde_json::from_slice(body).map_err(|_| {
            TranscriptionError::InvalidResponse("Invalid transcription response".into())
        })?;
        value
            .pointer("/results/channels/0/alternatives/0/transcript")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| TranscriptionError::InvalidResponse("Missing transcript".into()))
    }
}

struct DashscopeTranscriber;

impl SpeechTranscriber for DashscopeTranscriber {
    fn protocol(&self) -> DictationProtocol {
        DictationProtocol::DashscopeAsr
    }

    fn capabilities(&self) -> TranscriberCapabilities {
        TranscriberCapabilities {
            max_wav_bytes: DASHSCOPE_MAX_WAV_BYTES,
            requires_model: true,
            supports_language_hint: true,
            supports_prompt_hint: true,
        }
    }

    fn supports_batch_model(&self, model: &str) -> bool {
        let lower = model.trim().to_ascii_lowercase();
        !lower.contains("realtime")
            && !lower.contains("filetrans")
            && !lower.starts_with("paraformer")
            && !lower.starts_with("fun-asr")
            && !lower.starts_with("gummy")
            && !lower.starts_with("sensevoice")
    }

    fn resolve_url(
        &self,
        base_url: &str,
        allow_loopback: bool,
    ) -> Result<(Url, bool, DictationAudioDestination), TranscriptionError> {
        let (mut parsed, loopback, destination) =
            resolve_https_or_loopback(base_url, allow_loopback)?;
        let trimmed_path = parsed.path().trim_end_matches('/');
        let target_path = if trimmed_path.ends_with("/multimodal-generation/generation") {
            trimmed_path.to_owned()
        } else if matches!(
            trimmed_path,
            "" | "/compatible-mode" | "/compatible-mode/v1" | "/api/v1" | "/v1"
        ) {
            "/api/v1/services/aigc/multimodal-generation/generation".to_owned()
        } else {
            format!("{trimmed_path}/services/aigc/multimodal-generation/generation")
        };
        parsed.set_path(&target_path);
        Ok((parsed, loopback, destination))
    }

    fn build_request(
        &self,
        audio: BatchAudio,
        endpoint: &ResolvedEndpoint,
        hints: &TranscriptionHints,
    ) -> Result<PreparedHttpRequest, TranscriptionError> {
        let model = required_model(endpoint)?;
        if !self.supports_batch_model(&model) {
            return Err(TranscriptionError::InvalidInput(
                "Selected model is incompatible with DashScope synchronous batch transcription"
                    .into(),
            ));
        }
        let data_url = format!(
            "data:{};base64,{}",
            audio.mime_type,
            STANDARD.encode(&audio.bytes)
        );
        let mut messages = Vec::with_capacity(2);
        if let Some(prompt) = non_empty_trimmed(hints.prompt.as_deref()) {
            messages.push(json!({
                "role": "system",
                "content": [{ "text": prompt }],
            }));
        }
        messages.push(json!({
            "role": "user",
            "content": [{ "audio": data_url }],
        }));

        let mut asr_options = serde_json::Map::new();
        asr_options.insert("enable_itn".into(), Value::Bool(true));
        if let Some(language) = non_empty_trimmed(hints.language.as_deref()) {
            asr_options.insert("language".into(), Value::String(language.to_owned()));
        }

        let payload = json!({
            "model": model,
            "input": { "messages": messages },
            "parameters": {
                "result_format": "message",
                "asr_options": Value::Object(asr_options),
            },
        });

        Ok(PreparedHttpRequest {
            url: endpoint.url.clone(),
            headers: bearer_headers(endpoint),
            body: PreparedBody::Json(payload),
        })
    }

    fn parse_response(
        &self,
        status: StatusCode,
        _headers: &HeaderMap,
        body: &[u8],
    ) -> Result<String, TranscriptionError> {
        if !status.is_success() {
            return Err(map_http_error(status, body));
        }
        let value: Value = serde_json::from_slice(body).map_err(|_| {
            TranscriptionError::InvalidResponse("Invalid transcription response".into())
        })?;
        if let Some(err_code) = value
            .get("code")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Err(map_dashscope_business_error(err_code));
        }
        if let Some(content) = value.pointer("/output/choices/0/message/content") {
            if let Some(text) = content.as_str() {
                return Ok(text.to_owned());
            }
            if let Some(blocks) = content.as_array() {
                if blocks.is_empty() {
                    return Ok(String::new());
                }
                let mut combined = String::new();
                let mut found_text = false;
                for block in blocks {
                    if let Some(text) = block.get("text").and_then(Value::as_str) {
                        found_text = true;
                        combined.push_str(text);
                    }
                }
                if found_text {
                    return Ok(combined);
                }
            }
        }
        if let Some(text) = value.pointer("/output/text").and_then(Value::as_str) {
            return Ok(text.to_owned());
        }
        Err(TranscriptionError::InvalidResponse(
            "Missing transcript".into(),
        ))
    }
}

fn map_dashscope_business_error(raw_code: &str) -> TranscriptionError {
    let detail = sanitize_error_code(raw_code);
    let lower = raw_code.trim().to_ascii_lowercase();
    let (code, status) = if lower.contains("invalidapikey")
        || lower.contains("unauthorized")
        || lower.contains("accessdenied")
        || lower.contains("forbidden")
    {
        ("dictation_auth_failed", 401)
    } else if lower.contains("throttl") || lower.contains("ratelimit") {
        ("dictation_rate_limited", 429)
    } else if lower.contains("invalidparameter") || lower.contains("invalidargument") {
        ("dictation_http_error", 400)
    } else {
        ("dictation_http_error", 502)
    };
    TranscriptionError::HttpStatus {
        code,
        status,
        detail,
    }
}

struct VolcengineFlashTranscriber;

fn volcengine_auth_headers(secret: &str) -> Vec<(&'static str, String)> {
    // Support both Volcengine Speech consoles without extra credential columns:
    // legacy `<app_id>:<access_token>` -> X-Api-App-Key + X-Api-Access-Key;
    // single API key -> X-Api-Key.
    if let Some((app_id, access_key)) = secret.split_once(':')
        && !app_id.is_empty()
        && !access_key.is_empty()
        && !app_id.chars().any(char::is_whitespace)
        && !access_key.chars().any(char::is_whitespace)
        && !access_key.contains(':')
    {
        return vec![
            ("X-Api-App-Key", app_id.to_owned()),
            ("X-Api-Access-Key", access_key.to_owned()),
        ];
    }
    vec![("X-Api-Key", secret.to_owned())]
}

fn map_volcengine_status_error(raw_code: &str) -> TranscriptionError {
    let detail = sanitize_error_code(raw_code);
    let (code, status) = match raw_code.trim() {
        "45000010" | "45000030" | "45000031" => ("dictation_auth_failed", 401),
        "55000031" => ("dictation_rate_limited", 429),
        c if c.starts_with("450") => ("dictation_http_error", 400),
        c if c.starts_with("550") => ("dictation_service_unavailable", 503),
        _ => ("dictation_http_error", 502),
    };
    TranscriptionError::HttpStatus {
        code,
        status,
        detail,
    }
}

impl SpeechTranscriber for VolcengineFlashTranscriber {
    fn protocol(&self) -> DictationProtocol {
        DictationProtocol::VolcengineAsrFlash
    }

    fn capabilities(&self) -> TranscriberCapabilities {
        TranscriberCapabilities {
            max_wav_bytes: VOLCENGINE_MAX_WAV_BYTES,
            requires_model: true,
            supports_language_hint: true,
            supports_prompt_hint: true,
        }
    }

    fn supports_batch_model(&self, model: &str) -> bool {
        let lower = model.trim().to_ascii_lowercase();
        !(lower.contains(".sauc.") || lower.ends_with(".sauc"))
    }

    fn resolve_url(
        &self,
        base_url: &str,
        allow_loopback: bool,
    ) -> Result<(Url, bool, DictationAudioDestination), TranscriptionError> {
        let (mut parsed, loopback, destination) =
            resolve_https_or_loopback(base_url, allow_loopback)?;
        let trimmed_path = parsed.path().trim_end_matches('/');
        let target_path = if trimmed_path.ends_with("/recognize/flash") {
            trimmed_path.to_owned()
        } else if trimmed_path.is_empty() || trimmed_path == "/api/v3" {
            "/api/v3/auc/bigmodel/recognize/flash".to_owned()
        } else {
            format!("{trimmed_path}/auc/bigmodel/recognize/flash")
        };
        parsed.set_path(&target_path);
        Ok((parsed, loopback, destination))
    }

    fn build_request(
        &self,
        audio: BatchAudio,
        endpoint: &ResolvedEndpoint,
        hints: &TranscriptionHints,
    ) -> Result<PreparedHttpRequest, TranscriptionError> {
        let resource_id = required_model(endpoint)?;
        if !self.supports_batch_model(&resource_id) {
            return Err(TranscriptionError::InvalidInput(
                "Selected resource ID requires streaming and is incompatible with Volcengine flash transcription".into(),
            ));
        }
        let mut headers = match endpoint.api_key.as_deref().filter(|s| !s.is_empty()) {
            Some(secret) => volcengine_auth_headers(secret),
            None => Vec::new(),
        };
        headers.push(("X-Api-Resource-Id", resource_id));
        headers.push(("X-Api-Request-Id", uuid::Uuid::new_v4().to_string()));
        headers.push(("X-Api-Sequence", "-1".to_owned()));

        let mut audio_obj = serde_json::Map::new();
        audio_obj.insert("data".into(), Value::String(STANDARD.encode(&audio.bytes)));
        // Volcengine Flash ASR expects language under audio (regional codes such as zh-CN, en-US, ja-JP).
        if let Some(language) = non_empty_trimmed(hints.language.as_deref()) {
            audio_obj.insert("language".into(), Value::String(language.to_owned()));
        }

        let mut request_obj = serde_json::Map::new();
        request_obj.insert("model_name".into(), Value::String("bigmodel".into()));
        request_obj.insert("enable_itn".into(), Value::Bool(true));
        request_obj.insert("enable_punc".into(), Value::Bool(true));
        if let Some(prompt) = non_empty_trimmed(hints.prompt.as_deref()) {
            let terms = parse_hint_terms(prompt);
            if !terms.is_empty() {
                let hotwords: Vec<Value> = terms
                    .into_iter()
                    .map(|word| json!({ "word": word }))
                    .collect();
                let context_json = json!({ "hotwords": hotwords }).to_string();
                request_obj.insert("corpus".into(), json!({ "context": context_json }));
            }
        }

        let payload = json!({
            "user": { "uid": "maka" },
            "audio": Value::Object(audio_obj),
            "request": Value::Object(request_obj),
        });

        Ok(PreparedHttpRequest {
            url: endpoint.url.clone(),
            headers,
            body: PreparedBody::Json(payload),
        })
    }

    fn parse_response(
        &self,
        status: StatusCode,
        headers: &HeaderMap,
        body: &[u8],
    ) -> Result<String, TranscriptionError> {
        if !status.is_success() {
            let mut err = map_http_error(status, body);
            if let TranscriptionError::HttpStatus { detail, .. } = &mut err
                && detail.is_none()
                && let Some(header_code) = headers
                    .get("x-api-status-code")
                    .and_then(|v| v.to_str().ok())
                    .and_then(sanitize_error_code)
            {
                *detail = Some(header_code);
            }
            return Err(err);
        }
        if let Some(api_code) = headers
            .get("x-api-status-code")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if api_code == "20000003" {
                return Ok(String::new());
            }
            if api_code != "20000000" {
                return Err(map_volcengine_status_error(api_code));
            }
        }
        let value: Value = serde_json::from_slice(body).map_err(|_| {
            TranscriptionError::InvalidResponse("Invalid transcription response".into())
        })?;
        value
            .pointer("/result/text")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| TranscriptionError::InvalidResponse("Missing transcript".into()))
    }
}
