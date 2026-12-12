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
use crate::owner::Owner;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use maka_agent_facts::configuration::CredentialVersionBasis;
use maka_agent_ports::model::Credentials as ModelCredentials;
use maka_agent_ports::provider::{Connection, Context as ProviderContext, Definition, Identity};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

const DEFAULT_CHATGPT_BACKEND: &str = "https://chatgpt.com/backend-api";
const VIDEO_VIEW_TOOL_NAME: &str = "video understanding_video_view";
const VIDEO_VIEW_RESOURCE_URI: &str =
    "/connector_openai_video_tool/implicit_link::connector_openai_video_tool/video_view";
const STREAM_CHUNK_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug)]
pub(super) struct CodexCloudEndpoints {
    pub files_url: String,
    pub wham_apps_url: String,
}

impl Default for CodexCloudEndpoints {
    fn default() -> Self {
        Self::from_backend_origin(DEFAULT_CHATGPT_BACKEND)
    }
}

impl CodexCloudEndpoints {
    pub(super) fn from_backend_origin(origin: &str) -> Self {
        let base = origin.trim_end_matches('/');
        Self {
            files_url: format!("{base}/files"),
            wham_apps_url: format!("{base}/wham/apps"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct UploadCacheKey {
    files_url: String,
    account_scope: String,
    sha256: String,
}

enum CacheEntry {
    Uploading(Arc<watch::Sender<bool>>),
    Ready(String),
}

#[derive(Default)]
pub(in crate::owner) struct CodexVideoUploadCache {
    entries: Mutex<HashMap<UploadCacheKey, CacheEntry>>,
}

impl CodexVideoUploadCache {
    fn evict_matching(&self, key: &UploadCacheKey, expected_ref: &str) {
        let mut entries = self.entries.lock().unwrap();
        if matches!(entries.get(key), Some(CacheEntry::Ready(current)) if current == expected_ref) {
            entries.remove(key);
        }
    }
}

struct InflightGuard<'a> {
    cache: &'a CodexVideoUploadCache,
    key: UploadCacheKey,
    done: Arc<watch::Sender<bool>>,
    committed: bool,
}

impl Drop for InflightGuard<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let mut entries = self.cache.entries.lock().unwrap();
            if matches!(entries.get(&self.key), Some(CacheEntry::Uploading(tx)) if Arc::ptr_eq(tx, &self.done))
            {
                entries.remove(&self.key);
            }
        }
        let _ = self.done.send(true);
    }
}

pub(super) enum CloudInspectError {
    Cancelled,
    NotApplicable,
    Fallback(String),
}

#[derive(Debug)]
pub(super) enum RawCloudError {
    Cancelled,
    Unauthorized,
    StaleSourceRef(String),
    Fallback(String),
}

struct OAuthRetry {
    binding: crate::model::oauth::Credential,
    rejected_basis: CredentialVersionBasis,
    provider: Identity,
    definition: Arc<Definition>,
    connection: Connection,
    network: maka_network::Policy,
}

struct AuthorizedCodexClient {
    client: reqwest::Client,
    headers: BTreeMap<String, String>,
    account_scope: String,
    oauth_retry: Option<OAuthRetry>,
}

async fn authorize_codex(
    owner: &Arc<Owner>,
    connection_id: &str,
    session_id: &str,
    cancellation: &CancellationToken,
) -> Result<AuthorizedCodexClient, CloudInspectError> {
    let Some(material) = owner
        .configuration
        .observe_enabled_connection(connection_id.to_owned())
        .await
        .map_err(|e| CloudInspectError::Fallback(format!("settings store unavailable: {e}")))?
    else {
        return Err(CloudInspectError::Fallback(
            "Codex connection is no longer available".into(),
        ));
    };
    let row = &material.connection;
    if row.provider.package_id != maka_providers::codex::ID {
        return Err(CloudInspectError::Fallback(
            "connection is not a Codex OAuth provider".into(),
        ));
    }
    let snapshot = owner
        .catalog
        .snapshot
        .read()
        .await
        .clone()
        .map_err(CloudInspectError::Fallback)?;
    let definition = Arc::new(
        maka_providers::definition(&row.provider, snapshot).map_err(CloudInspectError::Fallback)?,
    );
    let network = maka_network::Policy::from_host_settings(
        &material.network.proxy,
        material.network.password.as_deref(),
    )
    .await
    .map_err(|e| CloudInspectError::Fallback(format!("invalid network policy: {e}")))?;

    let connection = Connection {
        id: row.connection_id.clone(),
        revision: row.revision,
        configuration: row.configuration.clone(),
    };

    let (credential, oauth_retry) = match material.credential.as_ref() {
        Some(snapshot) if snapshot.credential().refresh_at.is_some() => {
            let transport = owner
                .credentials
                .executor
                .transport(&network)
                .map_err(|e| CloudInspectError::Fallback(e.to_string()))?;
            let binding = owner
                .credentials
                .refresh
                .bind(snapshot.clone())
                .map_err(|_| {
                    CloudInspectError::Fallback("Codex OAuth refresh unavailable".into())
                })?;
            let resolved = binding
                .resolve_native(
                    row.provider.clone(),
                    definition.clone(),
                    ProviderContext {
                        transport,
                        cancellation: cancellation.clone(),
                        interaction: None,
                    },
                )
                .await
                .map_err(|_| {
                    if cancellation.is_cancelled() {
                        CloudInspectError::Cancelled
                    } else {
                        CloudInspectError::Fallback("Codex OAuth token refresh failed".into())
                    }
                })?;
            let retry = OAuthRetry {
                binding,
                rejected_basis: resolved.basis().clone(),
                provider: row.provider.clone(),
                definition: definition.clone(),
                connection: connection.clone(),
                network: network.clone(),
            };
            (Some(resolved.credential().clone()), Some(retry))
        }
        Some(snapshot) => (Some(snapshot.credential().clone()), None),
        None => {
            return Err(CloudInspectError::Fallback(
                "Codex OAuth credential missing".into(),
            ));
        }
    };

    let credentials = definition
        .authorize(connection, credential, session_id.to_owned())
        .await
        .map_err(|e| {
            if cancellation.is_cancelled() {
                CloudInspectError::Cancelled
            } else {
                CloudInspectError::Fallback(format!("Codex authorization failed: {e}"))
            }
        })?;
    let headers = extract_headers(credentials)?;
    let account_scope = headers
        .get("chatgpt-account-id")
        .cloned()
        .unwrap_or_else(|| connection_id.to_owned());
    let client = network
        .client_builder()
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| CloudInspectError::Fallback(format!("HTTP client build failed: {e}")))?;

    Ok(AuthorizedCodexClient {
        client,
        headers,
        account_scope,
        oauth_retry,
    })
}

fn extract_headers(
    credentials: ModelCredentials,
) -> Result<BTreeMap<String, String>, CloudInspectError> {
    match credentials {
        ModelCredentials::RequestHeaders(headers) => Ok(headers),
        ModelCredentials::ApiKey(_) => Err(CloudInspectError::Fallback(
            "Codex cloud video requires OAuth request headers".into(),
        )),
    }
}

pub(super) async fn inspect(
    owner: &Arc<Owner>,
    connection_id: &str,
    session_id: &str,
    source: &PreparedVideoSource,
    req: &VideoViewRequest,
    cancellation: &CancellationToken,
) -> Result<VideoViewOutput, CloudInspectError> {
    if !matches!(source.mime_type.as_str(), "video/mp4" | "video/webm") {
        return Err(CloudInspectError::NotApplicable);
    }
    let mut auth = authorize_codex(owner, connection_id, session_id, cancellation).await?;
    let endpoints = CodexCloudEndpoints::default();
    match inspect_with_client(
        &auth.client,
        &auth.headers,
        &auth.account_scope,
        &endpoints,
        &owner.codex_video_cache,
        source,
        req,
        cancellation,
    )
    .await
    {
        Ok(output) => Ok(output),
        Err(RawCloudError::Cancelled) => Err(CloudInspectError::Cancelled),
        Err(RawCloudError::Unauthorized) => {
            let Some(retry) = auth.oauth_retry.take() else {
                return Err(CloudInspectError::Fallback(
                    "Codex cloud video returned HTTP 401".into(),
                ));
            };
            let transport = owner
                .credentials
                .executor
                .transport(&retry.network)
                .map_err(|e| CloudInspectError::Fallback(e.to_string()))?;
            let refreshed = retry
                .binding
                .force_refresh_native(
                    retry.rejected_basis,
                    retry.provider,
                    retry.definition.clone(),
                    ProviderContext {
                        transport,
                        cancellation: cancellation.clone(),
                        interaction: None,
                    },
                )
                .await
                .map_err(|_| {
                    if cancellation.is_cancelled() {
                        CloudInspectError::Cancelled
                    } else {
                        CloudInspectError::Fallback("Codex OAuth force refresh failed".into())
                    }
                })?;
            let credentials = retry
                .definition
                .authorize(
                    retry.connection,
                    Some(refreshed.credential().clone()),
                    session_id.to_owned(),
                )
                .await
                .map_err(|e| CloudInspectError::Fallback(format!("Codex re-auth failed: {e}")))?;
            auth.headers = extract_headers(credentials)?;
            inspect_with_client(
                &auth.client,
                &auth.headers,
                &auth.account_scope,
                &endpoints,
                &owner.codex_video_cache,
                source,
                req,
                cancellation,
            )
            .await
            .map_err(|e| match e {
                RawCloudError::Cancelled => CloudInspectError::Cancelled,
                RawCloudError::Unauthorized => CloudInspectError::Fallback(
                    "Codex cloud video returned HTTP 401 after refresh".into(),
                ),
                RawCloudError::StaleSourceRef(msg) | RawCloudError::Fallback(msg) => {
                    CloudInspectError::Fallback(msg)
                }
            })
        }
        Err(RawCloudError::StaleSourceRef(msg) | RawCloudError::Fallback(msg)) => {
            Err(CloudInspectError::Fallback(msg))
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn inspect_with_client(
    client: &reqwest::Client,
    headers: &BTreeMap<String, String>,
    account_scope: &str,
    endpoints: &CodexCloudEndpoints,
    cache: &CodexVideoUploadCache,
    source: &PreparedVideoSource,
    req: &VideoViewRequest,
    cancellation: &CancellationToken,
) -> Result<VideoViewOutput, RawCloudError> {
    let mut retried_stale = false;
    loop {
        let (source_ref, key, reused) = upload_or_reuse(
            client,
            headers,
            account_scope,
            endpoints,
            cache,
            source,
            cancellation,
        )
        .await?;

        match call_video_view(client, headers, endpoints, &source_ref, req, cancellation).await {
            Ok(output) => return Ok(output),
            Err(RawCloudError::StaleSourceRef(msg)) if reused && !retried_stale => {
                cache.evict_matching(&key, &source_ref);
                retried_stale = true;
                tracing::debug!(reason = %msg, "evicted stale Codex sediment:// video ref; retrying upload");
            }
            Err(other) => return Err(other),
        }
    }
}

async fn upload_or_reuse(
    client: &reqwest::Client,
    headers: &BTreeMap<String, String>,
    account_scope: &str,
    endpoints: &CodexCloudEndpoints,
    cache: &CodexVideoUploadCache,
    source: &PreparedVideoSource,
    cancellation: &CancellationToken,
) -> Result<(String, UploadCacheKey, bool), RawCloudError> {
    let key = UploadCacheKey {
        files_url: endpoints.files_url.clone(),
        account_scope: account_scope.to_owned(),
        sha256: source.sha256_hex.clone(),
    };

    loop {
        if cancellation.is_cancelled() {
            return Err(RawCloudError::Cancelled);
        }
        let waiter = {
            let mut entries = cache.entries.lock().unwrap();
            match entries.get(&key) {
                Some(CacheEntry::Ready(source_ref)) => {
                    return Ok((source_ref.clone(), key, true));
                }
                Some(CacheEntry::Uploading(tx)) => Some(tx.subscribe()),
                None => {
                    let (tx, _rx) = watch::channel(false);
                    entries.insert(key.clone(), CacheEntry::Uploading(Arc::new(tx)));
                    None
                }
            }
        };

        if let Some(mut rx) = waiter {
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => return Err(RawCloudError::Cancelled),
                _ = rx.wait_for(|done| *done) => continue,
            }
        }

        let done = {
            let entries = cache.entries.lock().unwrap();
            match entries.get(&key) {
                Some(CacheEntry::Uploading(tx)) => tx.clone(),
                _ => continue,
            }
        };
        let mut guard = InflightGuard {
            cache,
            key: key.clone(),
            done,
            committed: false,
        };

        let source_ref =
            upload_video_file(client, headers, endpoints, source, cancellation).await?;
        {
            let mut entries = cache.entries.lock().unwrap();
            entries.insert(key.clone(), CacheEntry::Ready(source_ref.clone()));
            guard.committed = true;
        }
        drop(guard);
        return Ok((source_ref, key, false));
    }
}

#[derive(Deserialize)]
struct CreateFileResponse {
    status: String,
    file_id: Option<String>,
    upload_url: Option<String>,
}

#[derive(Deserialize)]
struct UploadedResponse {
    status: String,
}

fn apply_codex_headers(
    mut req: reqwest::RequestBuilder,
    headers: &BTreeMap<String, String>,
) -> reqwest::RequestBuilder {
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    req
}

fn sanitize_reqwest_error(stage: &str, err: reqwest::Error) -> RawCloudError {
    // Hazard: reqwest::Error Display embeds the full URL including Azure Blob SAS query credentials.
    RawCloudError::Fallback(format!("{stage}: {}", err.without_url()))
}

async fn send_cancellable(
    stage: &str,
    fut: impl std::future::Future<Output = Result<reqwest::Response, reqwest::Error>>,
    cancellation: &CancellationToken,
) -> Result<reqwest::Response, RawCloudError> {
    tokio::select! {
        biased;
        _ = cancellation.cancelled() => Err(RawCloudError::Cancelled),
        res = fut => res.map_err(|e| sanitize_reqwest_error(stage, e)),
    }
}

async fn read_text_cancellable(
    stage: &str,
    res: reqwest::Response,
    cancellation: &CancellationToken,
) -> Result<String, RawCloudError> {
    tokio::select! {
        biased;
        _ = cancellation.cancelled() => Err(RawCloudError::Cancelled),
        body = res.text() => body.map_err(|e| sanitize_reqwest_error(stage, e)),
    }
}

async fn read_json_cancellable<T: serde::de::DeserializeOwned>(
    stage: &str,
    res: reqwest::Response,
    cancellation: &CancellationToken,
) -> Result<T, RawCloudError> {
    let body = read_text_cancellable(stage, res, cancellation).await?;
    serde_json::from_str(&body)
        .map_err(|e| RawCloudError::Fallback(format!("{stage} invalid JSON: {e}")))
}

fn streaming_file_body(path: &Path) -> Result<reqwest::Body, RawCloudError> {
    let path = path.to_path_buf();
    let stream = futures_util::stream::try_unfold(
        (None::<tokio::fs::File>, path),
        |(mut maybe_file, path)| async move {
            let file = match maybe_file.as_mut() {
                Some(f) => f,
                None => {
                    let f = tokio::fs::File::open(&path).await?;
                    maybe_file = Some(f);
                    maybe_file.as_mut().unwrap()
                }
            };
            let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
            let n = file.read(&mut buf).await?;
            if n == 0 {
                return Ok::<_, std::io::Error>(None);
            }
            buf.truncate(n);
            Ok(Some((buf, (maybe_file, path))))
        },
    );
    Ok(reqwest::Body::wrap_stream(stream))
}

async fn upload_video_file(
    client: &reqwest::Client,
    headers: &BTreeMap<String, String>,
    endpoints: &CodexCloudEndpoints,
    source: &PreparedVideoSource,
    cancellation: &CancellationToken,
) -> Result<String, RawCloudError> {
    let create_req = apply_codex_headers(client.post(&endpoints.files_url), headers).json(&json!({
        "file_name": source.file_name,
        "file_size": source.size_bytes,
        "use_case": "multimodal",
    }));
    let create_res = send_cancellable(
        "Codex /files request failed",
        create_req.send(),
        cancellation,
    )
    .await?;
    if create_res.status() == reqwest::StatusCode::UNAUTHORIZED {
        return Err(RawCloudError::Unauthorized);
    }
    if !create_res.status().is_success() {
        return Err(RawCloudError::Fallback(format!(
            "Codex /files create returned HTTP {}",
            create_res.status()
        )));
    }
    let created: CreateFileResponse =
        read_json_cancellable("Codex /files response", create_res, cancellation).await?;
    if created.status != "success" {
        return Err(RawCloudError::Fallback(format!(
            "Codex /files create status: {}",
            created.status
        )));
    }
    let file_id = created
        .file_id
        .filter(|id| !id.is_empty())
        .ok_or_else(|| RawCloudError::Fallback("Codex /files response missing file_id".into()))?;
    let upload_url = created
        .upload_url
        .filter(|u| !u.is_empty())
        .ok_or_else(|| {
            RawCloudError::Fallback("Codex /files response missing upload_url".into())
        })?;

    // Hazard: presigned Azure Blob SAS URLs reject foreign Authorization headers and must not receive ChatGPT tokens.
    let body = streaming_file_body(source.path())?;
    let put_req = client
        .put(&upload_url)
        .header("x-ms-blob-type", "BlockBlob")
        .header("content-type", &source.mime_type)
        .header("content-length", source.size_bytes.to_string())
        .body(body);
    let put_res =
        send_cancellable("Codex blob upload failed", put_req.send(), cancellation).await?;
    if !put_res.status().is_success() {
        return Err(RawCloudError::Fallback(format!(
            "Codex blob upload returned HTTP {}",
            put_res.status()
        )));
    }

    let uploaded_url = format!("{}/{file_id}/uploaded", endpoints.files_url);
    let done_req = apply_codex_headers(client.post(&uploaded_url), headers).json(&json!({}));
    let done_res = send_cancellable(
        "Codex /files/uploaded request failed",
        done_req.send(),
        cancellation,
    )
    .await?;
    if done_res.status() == reqwest::StatusCode::UNAUTHORIZED {
        return Err(RawCloudError::Unauthorized);
    }
    if !done_res.status().is_success() {
        return Err(RawCloudError::Fallback(format!(
            "Codex /files/uploaded returned HTTP {}",
            done_res.status()
        )));
    }
    let finalized: UploadedResponse =
        read_json_cancellable("Codex /files/uploaded response", done_res, cancellation).await?;
    if finalized.status != "success" {
        return Err(RawCloudError::Fallback(format!(
            "Codex /files/uploaded status: {}",
            finalized.status
        )));
    }

    Ok(format!("sediment://{file_id}"))
}

fn is_stale_source_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("source_ref")
        || lower.contains("sediment://")
        || lower.contains("no such file")
        || (lower.contains("file")
            && (lower.contains("not found")
                || lower.contains("expired")
                || lower.contains("missing")))
}

async fn call_video_view(
    client: &reqwest::Client,
    headers: &BTreeMap<String, String>,
    endpoints: &CodexCloudEndpoints,
    source_ref: &str,
    req: &VideoViewRequest,
    cancellation: &CancellationToken,
) -> Result<VideoViewOutput, RawCloudError> {
    let mut modalities = Vec::new();
    if req.want_frames {
        modalities.push("frames");
    }
    if req.want_audio {
        modalities.push("audio");
    }
    let mut args = serde_json::Map::new();
    args.insert("source_ref".into(), json!(source_ref));
    args.insert("modalities".into(), json!(modalities));
    args.insert("resolution".into(), json!(req.resolution));
    if let Some(start) = req.start {
        args.insert("start".into(), json!(start));
    }
    if let Some(end) = req.end {
        args.insert("end".into(), json!(end));
    }
    if let Some(fps) = req.fps {
        args.insert("fps".into(), json!(fps));
    }
    if let Some(cursor) = &req.cursor {
        args.insert("cursor".into(), json!(cursor));
    }

    let payload = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": VIDEO_VIEW_TOOL_NAME,
            "arguments": Value::Object(args),
            "_meta": {
                "_codex_apps": {
                    "resource_uri": VIDEO_VIEW_RESOURCE_URI,
                }
            }
        }
    });

    let mcp_req = apply_codex_headers(client.post(&endpoints.wham_apps_url), headers)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .json(&payload);
    let mcp_res = send_cancellable(
        "Codex wham/apps request failed",
        mcp_req.send(),
        cancellation,
    )
    .await?;
    if mcp_res.status() == reqwest::StatusCode::UNAUTHORIZED {
        return Err(RawCloudError::Unauthorized);
    }
    if !mcp_res.status().is_success() {
        return Err(RawCloudError::Fallback(format!(
            "Codex wham/apps returned HTTP {}",
            mcp_res.status()
        )));
    }
    let is_sse = mcp_res
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.to_ascii_lowercase().contains("text/event-stream"));
    let body_text =
        read_text_cancellable("Codex wham/apps body read failed", mcp_res, cancellation).await?;
    let rpc: Value = parse_wham_rpc_body(&body_text, is_sse)?;

    if let Some(err) = rpc.get("error") {
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Codex wham/apps JSON-RPC error");
        return Err(RawCloudError::Fallback(msg.to_owned()));
    }
    let result = rpc
        .get("result")
        .ok_or_else(|| RawCloudError::Fallback("Codex wham/apps missing result".into()))?;
    let content = result
        .get("content")
        .and_then(Value::as_array)
        .ok_or_else(|| RawCloudError::Fallback("Codex wham/apps missing content array".into()))?;

    if result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        let msg = content
            .iter()
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(" ");
        if is_stale_source_error(&msg) {
            return Err(RawCloudError::StaleSourceRef(msg));
        }
        return Err(RawCloudError::Fallback(if msg.is_empty() {
            "Codex video_view returned tool error".into()
        } else {
            msg
        }));
    }

    parse_cloud_content(content, req)
}

fn parse_wham_rpc_body(body: &str, is_sse: bool) -> Result<Value, RawCloudError> {
    if !is_sse {
        return serde_json::from_str(body)
            .map_err(|e| RawCloudError::Fallback(format!("Invalid Codex wham/apps JSON: {e}")));
    }
    let mut last_rpc: Option<Value> = None;
    for line in body.lines() {
        let Some(data) = line.strip_prefix("data:").map(str::trim) else {
            continue;
        };
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(data)
            && (val.get("result").is_some() || val.get("error").is_some())
        {
            last_rpc = Some(val);
        }
    }
    last_rpc.ok_or_else(|| {
        RawCloudError::Fallback("Codex wham/apps SSE missing JSON-RPC result".into())
    })
}

fn parse_frame_timestamp(text: &str) -> Option<f64> {
    let rest = text.trim().strip_prefix("Frame at ")?;
    let num = rest.split_whitespace().next()?;
    num.trim_end_matches('s').parse::<f64>().ok()
}

fn parse_cloud_content(
    content: &[Value],
    req: &VideoViewRequest,
) -> Result<VideoViewOutput, RawCloudError> {
    let mut meta = VideoMetadata {
        duration_seconds: None,
        width: 0,
        height: 0,
        source_fps: None,
        has_audio: false,
    };
    let mut window_seconds: Option<[f64; 2]> = None;
    let mut audio_status = if req.audio_omitted_for_model {
        "omitted_model_unsupported".to_owned()
    } else {
        "not_requested".to_owned()
    };
    let mut next_cursor: Option<String> = None;

    let mut frames = Vec::new();
    let mut audio: Option<VideoAudioClip> = None;
    let mut pending_frame_ts: Option<f64> = None;
    let mut pending_audio_label: Option<String> = None;
    let mut parsed_header = false;

    for block in content {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => {
                let Some(text) = block.get("text").and_then(Value::as_str) else {
                    continue;
                };
                if !parsed_header
                    && let Ok(header) = serde_json::from_str::<Value>(text)
                    && header.is_object()
                {
                    parsed_header = true;
                    meta.duration_seconds = header
                        .get("duration_seconds")
                        .or_else(|| header.get("video_duration_seconds"))
                        .and_then(Value::as_f64)
                        .filter(|d| d.is_finite() && *d > 0.0);
                    meta.width = header
                        .get("width")
                        .and_then(Value::as_u64)
                        .and_then(|v| u32::try_from(v).ok())
                        .unwrap_or(0);
                    meta.height = header
                        .get("height")
                        .and_then(Value::as_u64)
                        .and_then(|v| u32::try_from(v).ok())
                        .unwrap_or(0);
                    meta.source_fps = header.get("source_fps").and_then(Value::as_f64);
                    meta.has_audio = header
                        .get("has_audio")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if let Some(arr) = header.get("window_seconds").and_then(Value::as_array)
                        && arr.len() == 2
                        && let (Some(a), Some(b)) = (arr[0].as_f64(), arr[1].as_f64())
                    {
                        window_seconds = Some([a, b]);
                    }
                    if let Some(status) = header.get("audio_status").and_then(Value::as_str) {
                        audio_status = if req.audio_omitted_for_model {
                            "omitted_model_unsupported".to_owned()
                        } else {
                            status.to_owned()
                        };
                    }
                    next_cursor = header
                        .get("next_cursor")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                } else if let Some(ts) = parse_frame_timestamp(text) {
                    pending_frame_ts = Some(ts);
                } else if text.to_ascii_lowercase().starts_with("audio") {
                    pending_audio_label = Some(text.to_owned());
                }
            }
            Some("image") => {
                let Some(data) = block.get("data").and_then(Value::as_str) else {
                    continue;
                };
                let bytes = STANDARD.decode(data).map_err(|e| {
                    RawCloudError::Fallback(format!("Invalid base64 image from Codex cloud: {e}"))
                })?;
                let Some(sniffed) = maka_agent_facts::attachment::sniff_mime(&bytes)
                    .filter(|m| m.starts_with("image/"))
                else {
                    return Err(RawCloudError::Fallback(
                        "Codex cloud returned unrecognized image frame bytes".into(),
                    ));
                };
                let timestamp_seconds = pending_frame_ts.take().unwrap_or(frames.len() as f64);
                frames.push(VideoFrame {
                    timestamp_seconds,
                    mime_type: sniffed.to_owned(),
                    bytes,
                });
            }
            Some("audio") if req.want_audio => {
                let Some(data) = block.get("data").and_then(Value::as_str) else {
                    continue;
                };
                let bytes = STANDARD.decode(data).map_err(|e| {
                    RawCloudError::Fallback(format!("Invalid base64 audio from Codex cloud: {e}"))
                })?;
                if bytes.is_empty() {
                    audio_status = "no_audio_in_window".into();
                    continue;
                }
                let declared = block
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .map(maka_agent_facts::attachment::normalize_media_mime)
                    .unwrap_or_else(|| "audio/wav".to_owned());
                let mime_type = maka_agent_facts::attachment::sniff_mime(&bytes)
                    .filter(|m| m.starts_with("audio/"))
                    .map(str::to_owned)
                    .unwrap_or(declared);
                if !maka_agent_facts::tool_output::audio::valid_mime(&mime_type) {
                    return Err(RawCloudError::Fallback(format!(
                        "Codex cloud returned unsupported audio MIME: {mime_type}"
                    )));
                }
                let label = pending_audio_label
                    .take()
                    .unwrap_or_else(|| "Audio track segment.".into());
                audio = Some(VideoAudioClip {
                    label,
                    mime_type,
                    bytes,
                });
            }
            _ => {}
        }
    }

    Ok(VideoViewOutput {
        metadata: meta,
        window_seconds,
        frames,
        audio,
        audio_status,
        next_cursor,
        backend: "codex_cloud",
    })
}
