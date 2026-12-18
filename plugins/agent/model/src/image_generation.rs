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

use crate::ProviderAuth;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use maka_agent_facts::attachment::sniff_binary_mime;
use maka_providers::image_generation::ImageWire;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(180);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_IMAGE_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum AspectRatio {
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "1:1")]
    Square,
    #[serde(rename = "3:2")]
    Landscape3x2,
    #[serde(rename = "2:3")]
    Portrait2x3,
    #[serde(rename = "16:9")]
    Landscape16x9,
    #[serde(rename = "9:16")]
    Portrait9x16,
    #[serde(rename = "4:3")]
    Landscape4x3,
    #[serde(rename = "3:4")]
    Portrait3x4,
}

impl AspectRatio {
    fn as_ratio_str(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::Square => Some("1:1"),
            Self::Landscape3x2 => Some("3:2"),
            Self::Portrait2x3 => Some("2:3"),
            Self::Landscape16x9 => Some("16:9"),
            Self::Portrait9x16 => Some("9:16"),
            Self::Landscape4x3 => Some("4:3"),
            Self::Portrait3x4 => Some("3:4"),
        }
    }

    fn as_openai_size(self, model: &str) -> Result<Option<&'static str>, ImageGenerationError> {
        let Some(ratio) = self.as_ratio_str() else {
            return Ok(None);
        };
        let lower = model.to_ascii_lowercase();
        let tail = lower.rsplit('/').next().unwrap_or(&lower);
        if tail.starts_with("dall-e-2") {
            return match self {
                Self::Square => Ok(Some("1024x1024")),
                _ => Err(ImageGenerationError::Invalid(format!(
                    "Model '{model}' does not support aspect ratio '{ratio}'; only 1:1 is supported"
                ))),
            };
        }
        if tail.starts_with("dall-e-3") {
            return match self {
                Self::Square => Ok(Some("1024x1024")),
                Self::Landscape16x9 => Ok(Some("1792x1024")),
                Self::Portrait9x16 => Ok(Some("1024x1792")),
                _ => Err(ImageGenerationError::Invalid(format!(
                    "Model '{model}' does not support aspect ratio '{ratio}'; supported aspect ratios are 1:1, 16:9, and 9:16"
                ))),
            };
        }
        if tail.starts_with("gpt-image-1") || tail == "chatgpt-image-latest" {
            return match self {
                Self::Square => Ok(Some("1024x1024")),
                Self::Landscape3x2 => Ok(Some("1536x1024")),
                Self::Portrait2x3 => Ok(Some("1024x1536")),
                _ => Err(ImageGenerationError::Invalid(format!(
                    "Model '{model}' does not support aspect ratio '{ratio}'; supported aspect ratios are 1:1, 3:2, and 2:3"
                ))),
            };
        }
        Ok(Some(match self {
            Self::Auto => unreachable!("handled above"),
            Self::Square => "1024x1024",
            Self::Landscape3x2 => "1536x1024",
            Self::Portrait2x3 => "1024x1536",
            Self::Landscape16x9 => "1536x864",
            Self::Portrait9x16 => "864x1536",
            Self::Landscape4x3 => "1280x960",
            Self::Portrait3x4 => "960x1280",
        }))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ImageQuality {
    Auto,
    Low,
    Medium,
    High,
}

impl ImageQuality {
    fn as_str(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::Low => Some("low"),
            Self::Medium => Some("medium"),
            Self::High => Some("high"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ImageBackground {
    Auto,
    Transparent,
    Opaque,
}

impl ImageBackground {
    fn as_str(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::Transparent => Some("transparent"),
            Self::Opaque => Some("opaque"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ImageInputBytes {
    pub bytes: Vec<u8>,
    pub mime_type: String,
}

impl ImageInputBytes {
    fn data_url(&self) -> String {
        format!(
            "data:{};base64,{}",
            self.mime_type,
            STANDARD.encode(&self.bytes)
        )
    }
}

#[derive(Clone)]
pub struct ImageGenerationRequest {
    pub wire: ImageWire,
    pub base_url: String,
    pub model: String,
    pub auth: Option<ProviderAuth>,
    pub headers: BTreeMap<String, String>,
    pub network: maka_network::Policy,
    pub prompt: String,
    pub reference_images: Vec<ImageInputBytes>,
    pub mask: Option<ImageInputBytes>,
    pub aspect_ratio: Option<AspectRatio>,
    pub quality: Option<ImageQuality>,
    pub background: Option<ImageBackground>,
}

#[derive(Clone, Debug)]
pub struct GeneratedImage {
    pub bytes: Vec<u8>,
    pub mime_type: String,
    pub width: usize,
    pub height: usize,
    pub revised_prompt: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ImageGenerationResponse {
    pub images: Vec<GeneratedImage>,
    pub text: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ImageGenerationError {
    #[error("Image generation was cancelled")]
    Cancelled,
    #[error("Invalid image generation request: {0}")]
    Invalid(String),
    #[error("Image generation authentication failed (HTTP {status}): {detail}")]
    Unauthorized { status: u16, detail: String },
    #[error("Image generation failed (HTTP {status}): {detail}")]
    Http { status: u16, detail: String },
    #[error("Image generation network error: {0}")]
    Transport(String),
    #[error("Invalid image generation response: {0}")]
    Response(String),
}

pub async fn generate(
    request: &ImageGenerationRequest,
    cancellation: &CancellationToken,
) -> Result<ImageGenerationResponse, ImageGenerationError> {
    if request.prompt.trim().is_empty() {
        return Err(ImageGenerationError::Invalid(
            "prompt must not be empty".into(),
        ));
    }
    if request.mask.is_some() && request.reference_images.is_empty() {
        return Err(ImageGenerationError::Invalid(
            "mask requires at least one reference image".into(),
        ));
    }
    if request.mask.is_some()
        && matches!(
            request.wire,
            ImageWire::OpenRouterImages | ImageWire::OpenRouterChat | ImageWire::XaiImages
        )
    {
        return Err(ImageGenerationError::Invalid(
            "selected image generation model does not support mask editing".into(),
        ));
    }
    let client = request
        .network
        .client_builder()
        .timeout(REQUEST_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| ImageGenerationError::Transport(e.to_string()))?;

    let fut = async {
        match request.wire {
            ImageWire::CodexImages => send_codex_images(&client, request).await,
            ImageWire::OpenAiImages => send_openai_images(&client, request).await,
            ImageWire::XaiImages => send_xai_images(&client, request).await,
            ImageWire::OpenRouterImages => send_openrouter_images(&client, request).await,
            ImageWire::OpenRouterChat => send_openrouter_chat(&client, request).await,
        }
    };

    tokio::select! {
        biased;
        () = cancellation.cancelled() => Err(ImageGenerationError::Cancelled),
        result = fut => result,
    }
}

fn base_headers(
    request: &ImageGenerationRequest,
    codex_images: bool,
) -> Result<HeaderMap, ImageGenerationError> {
    let mut headers = HeaderMap::new();
    for (name, value) in &request.headers {
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|e| ImageGenerationError::Invalid(format!("invalid header name: {e}")))?;
        let value = HeaderValue::from_str(value)
            .map_err(|e| ImageGenerationError::Invalid(format!("invalid header value: {e}")))?;
        headers.insert(name, value);
    }
    match request.auth.as_ref() {
        None | Some(ProviderAuth::Bound { .. }) => {}
        Some(ProviderAuth::ApiKey(key)) if !key.is_empty() => {
            let value = HeaderValue::from_str(&format!("Bearer {key}"))
                .map_err(|e| ImageGenerationError::Invalid(format!("invalid auth header: {e}")))?;
            headers.insert(AUTHORIZATION, value);
        }
        Some(ProviderAuth::ApiKey(_)) => {}
        Some(ProviderAuth::RequestHeaders(auth_headers)) => {
            for (name, value) in auth_headers {
                let name = HeaderName::from_bytes(name.as_bytes()).map_err(|e| {
                    ImageGenerationError::Invalid(format!("invalid auth header name: {e}"))
                })?;
                let value = HeaderValue::from_str(value).map_err(|e| {
                    ImageGenerationError::Invalid(format!("invalid auth header value: {e}"))
                })?;
                headers.insert(name, value);
            }
        }
    }
    headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
    if codex_images {
        headers.insert(
            HeaderName::from_static("x-codex-imagegen-request-id"),
            HeaderValue::from_str(&uuid::Uuid::new_v4().to_string()).expect("uuid is valid header"),
        );
        headers.insert(
            HeaderName::from_static("x-codex-image-turn-id"),
            HeaderValue::from_str(&uuid::Uuid::new_v4().to_string()).expect("uuid is valid header"),
        );
    }
    Ok(headers)
}

async fn send_codex_images(
    client: &reqwest::Client,
    request: &ImageGenerationRequest,
) -> Result<ImageGenerationResponse, ImageGenerationError> {
    let base = request.base_url.trim_end_matches('/');
    let mut body = serde_json::Map::new();
    body.insert("model".into(), json!(request.model));
    body.insert("prompt".into(), json!(request.prompt));
    body.insert("n".into(), json!(1));
    if let Some(size) = request
        .aspect_ratio
        .map(|r| r.as_openai_size(&request.model))
        .transpose()?
        .flatten()
    {
        body.insert("size".into(), json!(size));
    }
    if let Some(quality) = request.quality.and_then(ImageQuality::as_str) {
        body.insert("quality".into(), json!(quality));
    }
    if let Some(background) = request.background.and_then(ImageBackground::as_str) {
        body.insert("background".into(), json!(background));
    }
    let url = if request.reference_images.is_empty() {
        format!("{base}/images/generations")
    } else {
        // ChatGPT's backend only accepts JSON image edits with data URLs, not multipart.
        let images: Vec<Value> = request
            .reference_images
            .iter()
            .map(|img| json!({ "image_url": img.data_url() }))
            .collect();
        body.insert("images".into(), Value::Array(images));
        if let Some(mask) = &request.mask {
            body.insert("mask".into(), json!({ "image_url": mask.data_url() }));
        }
        format!("{base}/images/edits")
    };
    let mut headers = base_headers(request, true)?;
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    let bytes = execute_post(
        client,
        &url,
        headers,
        serde_json::to_vec(&body).map_err(|e| ImageGenerationError::Invalid(e.to_string()))?,
        true,
    )
    .await?;
    decode_images_api_response(request, &bytes).await
}

async fn send_openai_images(
    client: &reqwest::Client,
    request: &ImageGenerationRequest,
) -> Result<ImageGenerationResponse, ImageGenerationError> {
    let base = request.base_url.trim_end_matches('/');
    let lower = request.model.to_ascii_lowercase();
    let tail = lower.rsplit('/').next().unwrap_or(&lower);
    let is_dalle2 = tail.starts_with("dall-e-2");
    let is_dalle3 = tail.starts_with("dall-e-3");
    let is_dalle = is_dalle2 || is_dalle3;
    let size = request
        .aspect_ratio
        .map(|r| r.as_openai_size(&request.model))
        .transpose()?
        .flatten();
    let quality = if is_dalle2 {
        None
    } else if is_dalle3 {
        match request.quality {
            Some(ImageQuality::High) => Some("hd"),
            Some(ImageQuality::Low | ImageQuality::Medium) => Some("standard"),
            Some(ImageQuality::Auto) | None => None,
        }
    } else {
        request.quality.and_then(ImageQuality::as_str)
    };
    let background = if is_dalle {
        None
    } else {
        request.background.and_then(ImageBackground::as_str)
    };
    let headers = base_headers(request, false)?;
    let bytes = if request.reference_images.is_empty() {
        let mut body = serde_json::Map::new();
        body.insert("model".into(), json!(request.model));
        body.insert("prompt".into(), json!(request.prompt));
        body.insert("n".into(), json!(1));
        if let Some(size) = size {
            body.insert("size".into(), json!(size));
        }
        if let Some(quality) = quality {
            body.insert("quality".into(), json!(quality));
        }
        if let Some(background) = background {
            body.insert("background".into(), json!(background));
        }
        // gpt-image-* rejects response_format; only dall-e defaults to URL without it.
        if is_dalle {
            body.insert("response_format".into(), json!("b64_json"));
        }
        let mut headers = headers;
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        let url = format!("{base}/images/generations");
        execute_post(
            client,
            &url,
            headers,
            serde_json::to_vec(&body).map_err(|e| ImageGenerationError::Invalid(e.to_string()))?,
            false,
        )
        .await?
    } else {
        let mut form = reqwest::multipart::Form::new()
            .text("model", request.model.clone())
            .text("prompt", request.prompt.clone())
            .text("n", "1");
        if let Some(size) = size {
            form = form.text("size", size.to_owned());
        }
        if let Some(quality) = quality {
            form = form.text("quality", quality.to_owned());
        }
        if let Some(background) = background {
            form = form.text("background", background.to_owned());
        }
        if is_dalle {
            form = form.text("response_format", "b64_json");
        }
        let field = if request.reference_images.len() > 1 {
            "image[]"
        } else {
            "image"
        };
        for (index, img) in request.reference_images.iter().enumerate() {
            let ext = ext_for_mime(&img.mime_type);
            let part = reqwest::multipart::Part::bytes(img.bytes.clone())
                .file_name(format!("image{index}{ext}"))
                .mime_str(&img.mime_type)
                .map_err(|e| ImageGenerationError::Invalid(e.to_string()))?;
            form = form.part(field, part);
        }
        if let Some(mask) = &request.mask {
            let ext = ext_for_mime(&mask.mime_type);
            let part = reqwest::multipart::Part::bytes(mask.bytes.clone())
                .file_name(format!("mask{ext}"))
                .mime_str(&mask.mime_type)
                .map_err(|e| ImageGenerationError::Invalid(e.to_string()))?;
            form = form.part("mask", part);
        }
        let url = format!("{base}/images/edits");
        let response = client
            .post(&url)
            .headers(headers)
            .multipart(form)
            .send()
            .await
            .map_err(|e| ImageGenerationError::Transport(e.without_url().to_string()))?;
        read_http_response(response, false).await?
    };
    decode_images_api_response(request, &bytes).await
}

async fn send_xai_images(
    client: &reqwest::Client,
    request: &ImageGenerationRequest,
) -> Result<ImageGenerationResponse, ImageGenerationError> {
    let base = request.base_url.trim_end_matches('/');
    let mut body = serde_json::Map::new();
    body.insert("model".into(), json!(request.model));
    body.insert("prompt".into(), json!(request.prompt));
    body.insert("n".into(), json!(1));
    if let Some(ratio) = request.aspect_ratio.and_then(AspectRatio::as_ratio_str) {
        body.insert("aspect_ratio".into(), json!(ratio));
    }
    let url = if request.reference_images.is_empty() {
        format!("{base}/images/generations")
    } else {
        if request.reference_images.len() == 1 {
            let img = &request.reference_images[0];
            body.insert(
                "image".into(),
                json!({ "type": "image_url", "url": img.data_url() }),
            );
        } else {
            let images: Vec<Value> = request
                .reference_images
                .iter()
                .map(|img| json!({ "type": "image_url", "url": img.data_url() }))
                .collect();
            body.insert("images".into(), Value::Array(images));
        }
        format!("{base}/images/edits")
    };
    let mut headers = base_headers(request, false)?;
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    let bytes = execute_post(
        client,
        &url,
        headers,
        serde_json::to_vec(&body).map_err(|e| ImageGenerationError::Invalid(e.to_string()))?,
        false,
    )
    .await?;
    decode_images_api_response(request, &bytes).await
}

async fn send_openrouter_images(
    client: &reqwest::Client,
    request: &ImageGenerationRequest,
) -> Result<ImageGenerationResponse, ImageGenerationError> {
    let base = request.base_url.trim_end_matches('/');
    let mut body = serde_json::Map::new();
    body.insert("model".into(), json!(request.model));
    body.insert("prompt".into(), json!(request.prompt));
    body.insert("n".into(), json!(1));
    if let Some(ratio) = request.aspect_ratio.and_then(AspectRatio::as_ratio_str) {
        body.insert("aspect_ratio".into(), json!(ratio));
    }
    if let Some(quality) = request.quality.and_then(ImageQuality::as_str) {
        body.insert("quality".into(), json!(quality));
    }
    if let Some(background) = request.background.and_then(ImageBackground::as_str) {
        body.insert("background".into(), json!(background));
    }
    if !request.reference_images.is_empty() {
        let refs: Vec<Value> = request
            .reference_images
            .iter()
            .map(|img| json!({ "type": "image_url", "image_url": { "url": img.data_url() } }))
            .collect();
        body.insert("input_references".into(), Value::Array(refs));
    }
    let url = format!("{base}/images");
    let mut headers = base_headers(request, false)?;
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    let bytes = execute_post(
        client,
        &url,
        headers,
        serde_json::to_vec(&body).map_err(|e| ImageGenerationError::Invalid(e.to_string()))?,
        false,
    )
    .await?;
    decode_images_api_response(request, &bytes).await
}

async fn send_openrouter_chat(
    client: &reqwest::Client,
    request: &ImageGenerationRequest,
) -> Result<ImageGenerationResponse, ImageGenerationError> {
    let base = request.base_url.trim_end_matches('/');
    let mut content = vec![json!({ "type": "text", "text": request.prompt })];
    for img in &request.reference_images {
        content.push(json!({
            "type": "image_url",
            "image_url": { "url": img.data_url() }
        }));
    }
    let mut body = serde_json::Map::new();
    body.insert("model".into(), json!(request.model));
    body.insert("stream".into(), json!(false));
    body.insert("modalities".into(), json!(["image", "text"]));
    body.insert(
        "messages".into(),
        json!([{ "role": "user", "content": content }]),
    );
    if let Some(ratio) = request.aspect_ratio.and_then(AspectRatio::as_ratio_str) {
        body.insert("image_config".into(), json!({ "aspect_ratio": ratio }));
    }
    let url = format!("{base}/chat/completions");
    let mut headers = base_headers(request, false)?;
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    let bytes = execute_post(
        client,
        &url,
        headers,
        serde_json::to_vec(&body).map_err(|e| ImageGenerationError::Invalid(e.to_string()))?,
        false,
    )
    .await?;
    decode_chat_modalities_response(request, &bytes).await
}

async fn execute_post(
    client: &reqwest::Client,
    url: &str,
    headers: HeaderMap,
    body: Vec<u8>,
    codex_images: bool,
) -> Result<Vec<u8>, ImageGenerationError> {
    let response = client
        .post(url)
        .headers(headers)
        .body(body)
        .send()
        .await
        .map_err(|e| ImageGenerationError::Transport(e.without_url().to_string()))?;
    read_http_response(response, codex_images).await
}

async fn read_http_response(
    mut response: reqwest::Response,
    codex_images: bool,
) -> Result<Vec<u8>, ImageGenerationError> {
    let status = response.status().as_u16();
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| ImageGenerationError::Transport(e.without_url().to_string()))?
    {
        if bytes.len().saturating_add(chunk.len()) > MAX_IMAGE_BYTES * 2 {
            return Err(ImageGenerationError::Response(
                "response exceeded size limit".into(),
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    if !(200..300).contains(&status) {
        let mut detail = extract_error_detail(&bytes);
        if codex_images && status == 403 {
            detail = format!(
                "{detail} (ChatGPT account plan or workspace may not include image generation)"
            );
        }
        return if status == 401 {
            Err(ImageGenerationError::Unauthorized { status, detail })
        } else {
            Err(ImageGenerationError::Http { status, detail })
        };
    }
    Ok(bytes)
}

async fn decode_images_api_response(
    request: &ImageGenerationRequest,
    bytes: &[u8],
) -> Result<ImageGenerationResponse, ImageGenerationError> {
    let payload: Value = serde_json::from_slice(bytes)
        .map_err(|e| ImageGenerationError::Response(format!("invalid JSON: {e}")))?;
    let items = payload
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| ImageGenerationError::Response("missing data array".into()))?;
    let mut images = Vec::new();
    for item in items {
        let revised_prompt = item
            .get("revised_prompt")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if let Some(b64) = item.get("b64_json").and_then(Value::as_str) {
            let raw = STANDARD
                .decode(b64.trim())
                .map_err(|e| ImageGenerationError::Response(format!("invalid base64: {e}")))?;
            images.push(validate_generated_image(raw, revised_prompt)?);
        } else if let Some(url) = item.get("url").and_then(Value::as_str) {
            let raw = download_image(&request.network, url).await?;
            images.push(validate_generated_image(raw, revised_prompt)?);
        }
    }
    if images.is_empty() {
        return Err(ImageGenerationError::Response(
            "provider returned no images".into(),
        ));
    }
    let text = payload
        .get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Ok(ImageGenerationResponse { images, text })
}

async fn decode_chat_modalities_response(
    request: &ImageGenerationRequest,
    bytes: &[u8],
) -> Result<ImageGenerationResponse, ImageGenerationError> {
    let payload: Value = serde_json::from_slice(bytes)
        .map_err(|e| ImageGenerationError::Response(format!("invalid JSON: {e}")))?;
    let message = payload
        .pointer("/choices/0/message")
        .ok_or_else(|| ImageGenerationError::Response("missing choices[0].message".into()))?;
    let mut sources = Vec::new();
    if let Some(list) = message.get("images").and_then(Value::as_array) {
        for item in list {
            if let Some(url) = item
                .pointer("/image_url/url")
                .or_else(|| item.get("url"))
                .and_then(Value::as_str)
            {
                sources.push(url.to_owned());
            }
        }
    }
    if let Some(list) = message.get("multi_mod_content").and_then(Value::as_array) {
        for item in list {
            if let Some(data) = item.pointer("/inline_data/data").and_then(Value::as_str) {
                let mime = item
                    .pointer("/inline_data/mime_type")
                    .and_then(Value::as_str)
                    .unwrap_or("image/png");
                sources.push(format!("data:{mime};base64,{data}"));
            }
        }
    }
    let mut text_parts = Vec::new();
    match message.get("content") {
        Some(Value::String(s)) => {
            if !s.trim().is_empty() {
                text_parts.push(s.trim().to_owned());
            }
        }
        Some(Value::Array(parts)) => {
            for part in parts {
                if let Some(t) = part.get("text").and_then(Value::as_str)
                    && !t.trim().is_empty()
                {
                    text_parts.push(t.trim().to_owned());
                }
                if let Some(url) = part
                    .pointer("/image_url/url")
                    .or_else(|| part.get("image_url"))
                    .and_then(Value::as_str)
                {
                    sources.push(url.to_owned());
                }
            }
        }
        _ => {}
    }
    let text = (!text_parts.is_empty()).then(|| text_parts.join("\n"));
    if sources.is_empty()
        && let Some(ref body) = text
    {
        for fragment in body.split("(data:image/").skip(1) {
            if let Some(end) = fragment.find(')') {
                sources.push(format!("data:image/{}", &fragment[..end]));
            }
        }
    }
    let mut images = Vec::new();
    for source in sources {
        let raw = if let Some(rest) = source.strip_prefix("data:") {
            let (_, payload) = rest
                .split_once(";base64,")
                .ok_or_else(|| ImageGenerationError::Response("unsupported data URL".into()))?;
            STANDARD
                .decode(payload.trim())
                .map_err(|e| ImageGenerationError::Response(format!("invalid data URL: {e}")))?
        } else {
            download_image(&request.network, &source).await?
        };
        images.push(validate_generated_image(raw, None)?);
    }
    if images.is_empty() {
        let detail = text
            .as_deref()
            .map(|t| format!("provider returned no images: {t}"))
            .unwrap_or_else(|| "provider returned no images".into());
        return Err(ImageGenerationError::Response(detail));
    }
    Ok(ImageGenerationResponse { images, text })
}

async fn download_image(
    network: &maka_network::Policy,
    url: &str,
) -> Result<Vec<u8>, ImageGenerationError> {
    let parsed = reqwest::Url::parse(url)
        .map_err(|_| ImageGenerationError::Response("invalid image URL".into()))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(ImageGenerationError::Response(
            "image URL must use http or https".into(),
        ));
    }
    // Never forward provider credentials to image CDN URLs.
    let client = network
        .client_builder()
        .timeout(DOWNLOAD_TIMEOUT)
        .redirect(reqwest::redirect::Policy::limited(5))
        .build()
        .map_err(|e| ImageGenerationError::Transport(e.to_string()))?;
    let mut response = client
        .get(parsed)
        .send()
        .await
        .map_err(|e| ImageGenerationError::Transport(e.without_url().to_string()))?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(ImageGenerationError::Http {
            status,
            detail: "failed to download generated image".into(),
        });
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| ImageGenerationError::Transport(e.without_url().to_string()))?
    {
        if bytes.len().saturating_add(chunk.len()) > MAX_IMAGE_BYTES {
            return Err(ImageGenerationError::Response(
                "generated image exceeded size limit".into(),
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn validate_generated_image(
    bytes: Vec<u8>,
    revised_prompt: Option<String>,
) -> Result<GeneratedImage, ImageGenerationError> {
    if bytes.is_empty() || bytes.len() > MAX_IMAGE_BYTES {
        return Err(ImageGenerationError::Response(
            "generated image payload is empty or too large".into(),
        ));
    }
    let mime = match sniff_binary_mime(&bytes) {
        Some(mime @ ("image/png" | "image/jpeg" | "image/gif" | "image/webp")) => mime,
        _ => {
            return Err(ImageGenerationError::Response(
                "generated image is not a valid PNG, JPEG, GIF, or WebP".into(),
            ));
        }
    };
    let dimensions = imagesize::blob_size(&bytes)
        .map_err(|e| ImageGenerationError::Response(format!("invalid image dimensions: {e}")))?;
    if dimensions.width == 0 || dimensions.height == 0 {
        return Err(ImageGenerationError::Response(
            "generated image has zero dimensions".into(),
        ));
    }
    Ok(GeneratedImage {
        bytes,
        mime_type: mime.to_owned(),
        width: dimensions.width,
        height: dimensions.height,
        revised_prompt,
    })
}

fn ext_for_mime(mime: &str) -> &'static str {
    match mime {
        "image/jpeg" => ".jpg",
        "image/webp" => ".webp",
        "image/gif" => ".gif",
        _ => ".png",
    }
}

fn extract_error_detail(bytes: &[u8]) -> String {
    if let Ok(value) = serde_json::from_slice::<Value>(bytes) {
        for ptr in ["/error/message", "/detail", "/message", "/error"] {
            if let Some(msg) = value.pointer(ptr).and_then(Value::as_str)
                && !msg.trim().is_empty()
            {
                return msg.trim().chars().take(400).collect();
            }
        }
    }
    let text = String::from_utf8_lossy(bytes);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        "upstream error".into()
    } else {
        trimmed.chars().take(400).collect()
    }
}
