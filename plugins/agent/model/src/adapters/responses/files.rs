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

//! OpenAI Files API streaming upload and process-scoped single-flight cache.
//!
//! Runs strictly at Responses send time (never during offline prompt preparation),
//! keeping large media O(1) in memory and scoped per endpoint + credentials.

use base64::Engine as _;
use bytes::Bytes;
use maka_agent_facts::{
    configuration::MediaTransportCapabilities,
    model::{
        error::ModelError,
        prompt::{ContentPart, FileData, Message, ToolOutput},
        prompt_source::source::{
            Allocate, ChargedBuffer, ContentRecipe, MessageRecipe, SourceBudget, SourceBytes,
            TextSource, ToolOutputRecipe, text,
        },
    },
};
use maka_agent_ports::model::{Credentials as ProviderAuth, Request as ModelRequest, Transport};
use maka_capabilities::http;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    io,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

/// Raw audio byte threshold above which OpenAI Files API routes stage audio via file_id
/// instead of inline base64 audio_url.
pub(crate) const INLINE_AUDIO_LIMIT: u64 = 16 * 1024 * 1024;
const STREAM_CHUNK_BYTES: usize = 64 * 1024;
const MAX_FILES_RESPONSE_BYTES: usize = 256 * 1024;
const FILE_UPLOAD_PURPOSE: &str = "user_data";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct CacheKey {
    base_url: String,
    auth_digest: [u8; 32],
    purpose: &'static str,
    content_sha256: [u8; 32],
    media_type: String,
}

enum CacheEntry {
    Uploading(Arc<watch::Sender<bool>>),
    Ready(String),
}

#[derive(Default)]
pub(super) struct FileStageCache {
    entries: Mutex<HashMap<CacheKey, CacheEntry>>,
}

impl FileStageCache {
    pub(super) fn evict_for_error(&self, reused: &[(CacheKey, String)], error: &ModelError) {
        let error_message = missing_file_error_message(error);
        let matched_any = error_message.is_some_and(|msg| {
            reused
                .iter()
                .any(|(_, file_id)| !file_id.is_empty() && msg.contains(file_id.as_str()))
        });
        let mut entries = self.entries.lock().unwrap();
        for (key, expected_id) in reused {
            if matched_any
                && !error_message.is_some_and(|msg| {
                    !expected_id.is_empty() && msg.contains(expected_id.as_str())
                })
            {
                continue;
            }
            if matches!(entries.get(key), Some(CacheEntry::Ready(current_id)) if current_id == expected_id)
            {
                entries.remove(key);
            }
        }
    }
}

struct InflightGuard<'a> {
    cache: &'a FileStageCache,
    key: CacheKey,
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

#[derive(Clone, Default)]
pub(crate) struct StagedFiles {
    files: Arc<BTreeMap<(usize, usize, usize), String>>,
    pub(crate) has_video_ref: bool,
    pub(super) reused_entries: Vec<(CacheKey, String)>,
}

impl StagedFiles {
    pub(crate) fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub(super) fn has_reused_cache(&self) -> bool {
        !self.reused_entries.is_empty()
    }

    pub(crate) fn lookup(&self, message: usize, sub: usize, media_ordinal: usize) -> Option<&str> {
        self.files
            .get(&(message, sub, media_ordinal))
            .map(String::as_str)
    }

    pub(crate) fn for_content_array(
        &self,
        message: usize,
        sub: usize,
    ) -> Option<Arc<BTreeMap<usize, String>>> {
        let mut slice = BTreeMap::new();
        for (&(m, s, ord), id) in self.files.iter() {
            if m == message && s == sub {
                slice.insert(ord, id.clone());
            }
        }
        (!slice.is_empty()).then(|| Arc::new(slice))
    }
}

pub(crate) fn needs_file_staging(
    media_type: &str,
    raw_len: Option<u64>,
    transport: MediaTransportCapabilities,
) -> bool {
    if !transport.files_api {
        return false;
    }
    let canonical = canonical_mime(media_type);
    if canonical.starts_with("video/") {
        return transport.server_video_read;
    }
    if canonical.starts_with("audio/") {
        return raw_len.is_some_and(|len| len > INLINE_AUDIO_LIMIT);
    }
    false
}

pub(crate) fn filename_for_mime(media_type: &str) -> &'static str {
    match canonical_mime(media_type).as_str() {
        "video/mp4" => "video.mp4",
        "video/webm" => "video.webm",
        "video/quicktime" => "video.mov",
        "video/x-msvideo" => "video.avi",
        "video/x-matroska" => "video.mkv",
        "video/3gpp" => "video.3gp",
        "video/x-flv" => "video.flv",
        "video/ogg" => "video.ogv",
        "audio/wav" | "audio/x-wav" => "audio.wav",
        "audio/mpeg" | "audio/mp3" => "audio.mp3",
        "audio/mp4" | "audio/x-m4a" => "audio.m4a",
        "audio/ogg" => "audio.ogg",
        "audio/flac" => "audio.flac",
        "audio/webm" => "audio.webm",
        "audio/aac" => "audio.aac",
        "audio/aiff" => "audio.aiff",
        m if m.starts_with("video/") => "video.bin",
        m if m.starts_with("audio/") => "audio.bin",
        _ => "media.bin",
    }
}

fn canonical_mime(media_type: &str) -> String {
    media_type
        .split(';')
        .next()
        .unwrap_or(media_type)
        .trim()
        .to_ascii_lowercase()
}

fn missing_file_error_message(error: &ModelError) -> Option<&str> {
    match error {
        ModelError::Provider(failure) => Some(failure.message()),
        ModelError::Http {
            status: 400 | 404,
            message: Some(message),
        } => Some(message.as_str()),
        ModelError::Adapter(message) => Some(message.as_str()),
        _ => None,
    }
}

pub(super) fn is_missing_file_error(error: &ModelError) -> bool {
    let Some(raw) = missing_file_error_message(error) else {
        return false;
    };
    let msg = raw.to_ascii_lowercase();
    msg.contains("no such file")
        || msg.contains("file not found")
        || msg.contains("invalid_file")
        || (msg.contains("file_id")
            && (msg.contains("not found")
                || msg.contains("does not exist")
                || msg.contains("expired")
                || msg.contains("deleted")))
}

pub(crate) struct FixedBudget;

impl SourceBudget for FixedBudget {
    fn allocate(&self, minimum: usize) -> Allocate<'_> {
        Box::pin(async move {
            let cap = minimum.max(STREAM_CHUNK_BYTES);
            Ok(ChargedBuffer::new(vec![0u8; cap], ()))
        })
    }
}

async fn read_text_source(source: &TextSource) -> Result<String, ModelError> {
    let budget: Arc<dyn SourceBudget> = Arc::new(FixedBudget);
    let mut cursor = text::cursor(source.clone(), budget.clone());
    let mut raw = Vec::new();
    loop {
        let buf = budget
            .allocate(1024)
            .await
            .map_err(|e| ModelError::Adapter(e.to_string()))?;
        let read = cursor
            .read_chunk(buf)
            .await
            .map_err(|e| ModelError::Adapter(e.to_string()))?;
        raw.extend_from_slice(&read.buffer.as_ref()[..read.bytes_read]);
        if raw.len() > 1024 {
            return Err(ModelError::Adapter("media_type exceeds 1024 bytes".into()));
        }
        if read.eof {
            break;
        }
    }
    String::from_utf8(raw).map_err(|e| ModelError::Adapter(e.to_string()))
}

async fn hash_source_bytes(
    bytes: &SourceBytes,
    cancellation: &CancellationToken,
) -> Result<[u8; 32], ModelError> {
    if let Some(digest) = bytes.sha256() {
        return Ok(digest);
    }
    if let SourceBytes::Inline(slice) = bytes {
        let mut hasher = Sha256::new();
        hasher.update(slice);
        return Ok(hasher.finalize().into());
    }
    let budget: Arc<dyn SourceBudget> = Arc::new(FixedBudget);
    let mut cursor = bytes.open(budget.clone());
    let mut hasher = Sha256::new();
    loop {
        if cancellation.is_cancelled() {
            return Err(ModelError::Cancelled);
        }
        let buf = budget
            .allocate(STREAM_CHUNK_BYTES)
            .await
            .map_err(|e| ModelError::Adapter(e.to_string()))?;
        let read = cursor
            .read_chunk(buf)
            .await
            .map_err(|e| ModelError::Adapter(e.to_string()))?;
        if read.bytes_read > 0 {
            hasher.update(&read.buffer.as_ref()[..read.bytes_read]);
        }
        if read.eof {
            break;
        }
    }
    Ok(hasher.finalize().into())
}

fn auth_digest(request: &ModelRequest) -> [u8; 32] {
    let mut hasher = Sha256::new();
    match &request.provider.auth {
        ProviderAuth::ApiKey(token) => {
            hasher.update(b"api_key\0");
            hasher.update(token.as_bytes());
        }
        ProviderAuth::RequestHeaders(headers) => {
            hasher.update(b"headers\0");
            for (k, v) in headers {
                hasher.update(k.to_ascii_lowercase().as_bytes());
                hasher.update(b"=");
                hasher.update(v.as_bytes());
                hasher.update(b"\0");
            }
        }
    }
    for (k, v) in &request.provider.headers {
        hasher.update(b"custom:");
        hasher.update(k.to_ascii_lowercase().as_bytes());
        hasher.update(b"=");
        hasher.update(v.as_bytes());
        hasher.update(b"\0");
    }
    hasher.finalize().into()
}

fn upload_headers(
    request: &ModelRequest,
    boundary: &str,
) -> Result<Vec<(String, String)>, ModelError> {
    let mut headers = BTreeMap::from([
        (
            "content-type".into(),
            format!("multipart/form-data; boundary={boundary}"),
        ),
        ("accept".into(), "application/json".into()),
    ]);
    match &request.provider.auth {
        ProviderAuth::ApiKey(token) => {
            headers.insert("authorization".into(), format!("Bearer {token}"));
        }
        ProviderAuth::RequestHeaders(prepared) => {
            for (name, value) in prepared {
                let name = name.to_ascii_lowercase();
                if matches!(name.as_str(), "content-type" | "accept") {
                    continue;
                }
                headers.insert(name, value.clone());
            }
        }
    }
    for (key, value) in &request.provider.headers {
        let key = key.to_ascii_lowercase();
        if matches!(key.as_str(), "content-type" | "accept") {
            continue;
        }
        headers.insert(key, value.clone());
    }
    Ok(headers.into_iter().collect())
}

fn multipart_body(
    bytes: SourceBytes,
    media_type: String,
    boundary: String,
    cancellation: CancellationToken,
) -> http::RequestBody {
    let filename = filename_for_mime(&media_type);
    let prefix = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"purpose\"\r\n\r\n{FILE_UPLOAD_PURPOSE}\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: {media_type}\r\n\r\n"
    );
    let suffix = format!("\r\n--{boundary}--\r\n");

    struct State {
        prefix: Option<http::Bytes>,
        bytes: Option<SourceBytes>,
        cursor: Option<Box<dyn maka_agent_facts::model::prompt_source::source::ByteCursor>>,
        budget: Arc<dyn SourceBudget>,
        suffix: Option<http::Bytes>,
        cancellation: CancellationToken,
    }

    let state = State {
        prefix: Some(http::Bytes::from(prefix)),
        bytes: Some(bytes),
        cursor: None,
        budget: Arc::new(FixedBudget),
        suffix: Some(http::Bytes::from(suffix)),
        cancellation,
    };

    let stream = futures_util::stream::try_unfold(state, |mut state| async move {
        if state.cancellation.is_cancelled() {
            return Err(http::Error::Denied);
        }
        if let Some(prefix) = state.prefix.take() {
            return Ok(Some((prefix, state)));
        }
        if state.cursor.is_none()
            && let Some(source) = state.bytes.take()
        {
            state.cursor = Some(source.open(state.budget.clone()));
        }
        if let Some(cursor) = &mut state.cursor {
            loop {
                if state.cancellation.is_cancelled() {
                    return Err(http::Error::Denied);
                }
                let buf = state
                    .budget
                    .allocate(STREAM_CHUNK_BYTES)
                    .await
                    .map_err(|e| http::Error::Invalid(e.to_string()))?;
                let read = cursor.read_chunk(buf).await.map_err(|e| {
                    if e.kind() == io::ErrorKind::Interrupted {
                        http::Error::Denied
                    } else {
                        http::Error::Invalid(e.to_string())
                    }
                })?;
                if read.bytes_read > 0 {
                    let chunk = read.buffer.into_bytes(read.bytes_read);
                    if read.eof {
                        state.cursor = None;
                    }
                    return Ok(Some((chunk, state)));
                }
                if read.eof {
                    state.cursor = None;
                    break;
                }
            }
        }
        if let Some(suffix) = state.suffix.take() {
            return Ok(Some((suffix, state)));
        }
        Ok(None)
    });

    http::RequestBody::stream(stream)
}

async fn upload_file(
    request: &ModelRequest,
    files_url: &str,
    media_type: &str,
    bytes: SourceBytes,
    network: &dyn Transport,
    idle_timeout: Duration,
    cancellation: &CancellationToken,
) -> Result<String, ModelError> {
    let boundary = format!("----maka-file-{}", uuid::Uuid::new_v4().simple());
    let headers = upload_headers(request, &boundary)?;
    let body = multipart_body(bytes, media_type.to_owned(), boundary, cancellation.clone());
    let upload_cancel = cancellation.child_token();
    let operation = network.request(
        http::Request {
            method: maka_plugin_core::http::Method::Post,
            url: files_url.to_owned(),
            headers,
            body,
        },
        upload_cancel.clone(),
    );
    let response = tokio::select! {
        biased;
        _ = cancellation.cancelled() => {
            upload_cancel.cancel();
            return Err(ModelError::Cancelled);
        }
        result = operation => result?,
    };
    let status = response.head.status;
    let mut raw = Vec::new();
    let read_result: Result<(), ModelError> = loop {
        let next = tokio::select! {
            biased;
            _ = cancellation.cancelled() => break Err(ModelError::Cancelled),
            res = tokio::time::timeout(idle_timeout, response.body.next()) => match res {
                Ok(inner) => inner,
                Err(_) => break Err(ModelError::TimedOut),
            },
        };
        match next {
            Ok(Some(chunk)) => {
                if raw.len().saturating_add(chunk.len()) > MAX_FILES_RESPONSE_BYTES {
                    break Err(ModelError::Adapter(
                        "OpenAI Files API response exceeded 256 KiB".into(),
                    ));
                }
                raw.extend_from_slice(&chunk);
            }
            Ok(None) => break Ok(()),
            Err(http::Error::Denied) => break Err(ModelError::Cancelled),
            Err(http::Error::CleanupUnconfirmed) => break Err(ModelError::CleanupUnconfirmed),
            Err(err) => break Err(ModelError::Adapter(err.to_string())),
        }
    };
    response.body.close().await.map_err(|error| match error {
        http::Error::CleanupUnconfirmed => ModelError::CleanupUnconfirmed,
        other => ModelError::Adapter(other.to_string()),
    })?;
    read_result?;
    if !(200..300).contains(&status) {
        let message = String::from_utf8_lossy(&raw).into_owned();
        let quota_scope = super::super::error::QuotaScope::endpoint(&request.provider.base_url);
        return Err(super::super::error::Evidence {
            quota_scope,
            ..Default::default()
        }
        .provider(
            super::super::error::http_body_error(status, message),
            super::super::retry::at(&response.head),
        ));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&raw)
        .map_err(|e| ModelError::Adapter(format!("invalid OpenAI Files API response: {e}")))?;
    let id = parsed
        .get("id")
        .and_then(serde_json::Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| ModelError::Adapter("OpenAI Files API response missing file id".into()))?;
    Ok(id.to_owned())
}

#[allow(clippy::too_many_arguments)]
async fn upload_or_reuse(
    request: &ModelRequest,
    files_url: &str,
    auth: [u8; 32],
    media_type: String,
    bytes: SourceBytes,
    cache: &FileStageCache,
    network: &dyn Transport,
    idle_timeout: Duration,
    cancellation: &CancellationToken,
) -> Result<(String, CacheKey, bool), ModelError> {
    let sha = hash_source_bytes(&bytes, cancellation).await?;
    let key = CacheKey {
        base_url: request.provider.base_url.clone(),
        auth_digest: auth,
        purpose: FILE_UPLOAD_PURPOSE,
        content_sha256: sha,
        media_type: media_type.clone(),
    };
    loop {
        if cancellation.is_cancelled() {
            return Err(ModelError::Cancelled);
        }
        let slot = {
            let mut entries = cache.entries.lock().unwrap();
            match entries.get(&key) {
                Some(CacheEntry::Ready(id)) => return Ok((id.clone(), key, true)),
                Some(CacheEntry::Uploading(tx)) => Err(tx.subscribe()),
                None => {
                    let (tx, _rx) = watch::channel(false);
                    let tx = Arc::new(tx);
                    entries.insert(key.clone(), CacheEntry::Uploading(tx.clone()));
                    Ok(tx)
                }
            }
        };
        let done = match slot {
            Ok(tx) => tx,
            Err(mut rx) => {
                tokio::select! {
                    biased;
                    _ = cancellation.cancelled() => return Err(ModelError::Cancelled),
                    _ = rx.wait_for(|finished| *finished) => continue,
                }
            }
        };
        let mut guard = InflightGuard {
            cache,
            key: key.clone(),
            done,
            committed: false,
        };
        let file_id = upload_file(
            request,
            files_url,
            &media_type,
            bytes,
            network,
            idle_timeout,
            cancellation,
        )
        .await?;
        {
            let mut entries = cache.entries.lock().unwrap();
            entries.insert(key.clone(), CacheEntry::Ready(file_id.clone()));
            guard.committed = true;
        }
        drop(guard);
        return Ok((file_id, key, false));
    }
}

pub(super) async fn stage_request(
    request: &ModelRequest,
    cache: &FileStageCache,
    network: &dyn Transport,
    idle_timeout: Duration,
    cancellation: &CancellationToken,
) -> Result<StagedFiles, ModelError> {
    let transport = request.provider.media_transport;
    if !transport.files_api {
        return Ok(StagedFiles::default());
    }
    let mut files_url = reqwest::Url::parse(&request.provider.base_url)
        .map_err(|_| ModelError::Adapter("invalid Responses endpoint".into()))?;
    files_url.set_path(&format!("{}/files", files_url.path().trim_end_matches('/')));
    let files_url = files_url.to_string();
    let auth = auth_digest(request);

    let mut staged = BTreeMap::new();
    let mut has_video_ref = false;
    let mut reused_entries = Vec::new();

    if let Some(recipes) = request.prompt.recipes() {
        let mut messages = recipes.open(0);
        let mut msg_idx = 0usize;
        while let Some(message) = messages
            .next()
            .await
            .map_err(|e| ModelError::Adapter(e.to_string()))?
        {
            match message {
                MessageRecipe::User { content, .. } => {
                    let mut parts = content.open(0);
                    let mut media_ord = 0usize;
                    while let Some(part) = parts
                        .next()
                        .await
                        .map_err(|e| ModelError::Adapter(e.to_string()))?
                    {
                        if let ContentRecipe::Media { media, .. } = part {
                            let mime = read_text_source(&media.media_type).await?;
                            let canonical = canonical_mime(&mime);
                            if needs_file_staging(&canonical, media.bytes.len(), transport) {
                                let is_video = canonical.starts_with("video/");
                                let (file_id, key, reused) = upload_or_reuse(
                                    request,
                                    &files_url,
                                    auth,
                                    canonical,
                                    media.bytes,
                                    cache,
                                    network,
                                    idle_timeout,
                                    cancellation,
                                )
                                .await?;
                                if reused {
                                    reused_entries.push((key, file_id.clone()));
                                }
                                staged.insert((msg_idx, 0, media_ord), file_id);
                                has_video_ref |= is_video;
                            }
                            media_ord += 1;
                        }
                    }
                }
                MessageRecipe::Tool { content, .. } => {
                    let mut results = content.open(0);
                    let mut sub_idx = 0usize;
                    while let Some(result) = results
                        .next()
                        .await
                        .map_err(|e| ModelError::Adapter(e.to_string()))?
                    {
                        if let ToolOutputRecipe::Content(content) = result.output {
                            let mut parts = content.open(0);
                            let mut media_ord = 0usize;
                            while let Some(part) = parts
                                .next()
                                .await
                                .map_err(|e| ModelError::Adapter(e.to_string()))?
                            {
                                if let ContentRecipe::Media { media, .. } = part {
                                    let mime = read_text_source(&media.media_type).await?;
                                    let canonical = canonical_mime(&mime);
                                    if needs_file_staging(&canonical, media.bytes.len(), transport)
                                    {
                                        let is_video = canonical.starts_with("video/");
                                        let (file_id, key, reused) = upload_or_reuse(
                                            request,
                                            &files_url,
                                            auth,
                                            canonical,
                                            media.bytes,
                                            cache,
                                            network,
                                            idle_timeout,
                                            cancellation,
                                        )
                                        .await?;
                                        if reused {
                                            reused_entries.push((key, file_id.clone()));
                                        }
                                        staged.insert((msg_idx, sub_idx, media_ord), file_id);
                                        has_video_ref |= is_video;
                                    }
                                    media_ord += 1;
                                }
                            }
                        }
                        sub_idx += 1;
                    }
                }
                MessageRecipe::System { .. } | MessageRecipe::Assistant { .. } => {}
            }
            msg_idx += 1;
        }
    } else if let Some(messages) = request.prompt.memory_messages() {
        for (msg_idx, message) in messages.iter().enumerate() {
            match message {
                Message::User { content, .. } => {
                    let mut media_ord = 0usize;
                    for part in content {
                        if let ContentPart::File {
                            data, media_type, ..
                        } = part
                        {
                            let canonical = canonical_mime(media_type);
                            let raw_len = match data {
                                FileData::Source(src) => Some(src.bytes()),
                                FileData::Data(b64) => Some((b64.len() as u64 * 3) / 4),
                            };
                            if needs_file_staging(&canonical, raw_len, transport) {
                                let bytes = match data {
                                    FileData::Source(src) => SourceBytes::Source(src.byte_source()),
                                    FileData::Data(b64) => {
                                        let decoded = base64::engine::general_purpose::STANDARD
                                            .decode(b64)
                                            .map_err(|e| ModelError::Adapter(e.to_string()))?;
                                        SourceBytes::Inline(Bytes::from(decoded))
                                    }
                                };
                                let is_video = canonical.starts_with("video/");
                                let (file_id, key, reused) = upload_or_reuse(
                                    request,
                                    &files_url,
                                    auth,
                                    canonical,
                                    bytes,
                                    cache,
                                    network,
                                    idle_timeout,
                                    cancellation,
                                )
                                .await?;
                                if reused {
                                    reused_entries.push((key, file_id.clone()));
                                }
                                staged.insert((msg_idx, 0, media_ord), file_id);
                                has_video_ref |= is_video;
                            }
                            media_ord += 1;
                        }
                    }
                }
                Message::Tool { content, .. } => {
                    for (sub_idx, result) in content.iter().enumerate() {
                        if let ToolOutput::Content(parts) = &result.output {
                            let mut media_ord = 0usize;
                            for part in parts {
                                if let ContentPart::File {
                                    data, media_type, ..
                                } = part
                                {
                                    let canonical = canonical_mime(media_type);
                                    let raw_len = match data {
                                        FileData::Source(src) => Some(src.bytes()),
                                        FileData::Data(b64) => Some((b64.len() as u64 * 3) / 4),
                                    };
                                    if needs_file_staging(&canonical, raw_len, transport) {
                                        let bytes = match data {
                                            FileData::Source(src) => {
                                                SourceBytes::Source(src.byte_source())
                                            }
                                            FileData::Data(b64) => {
                                                let decoded =
                                                    base64::engine::general_purpose::STANDARD
                                                        .decode(b64)
                                                        .map_err(|e| {
                                                            ModelError::Adapter(e.to_string())
                                                        })?;
                                                SourceBytes::Inline(Bytes::from(decoded))
                                            }
                                        };
                                        let is_video = canonical.starts_with("video/");
                                        let (file_id, key, reused) = upload_or_reuse(
                                            request,
                                            &files_url,
                                            auth,
                                            canonical,
                                            bytes,
                                            cache,
                                            network,
                                            idle_timeout,
                                            cancellation,
                                        )
                                        .await?;
                                        if reused {
                                            reused_entries.push((key, file_id.clone()));
                                        }
                                        staged.insert((msg_idx, sub_idx, media_ord), file_id);
                                        has_video_ref |= is_video;
                                    }
                                    media_ord += 1;
                                }
                            }
                        }
                    }
                }
                Message::System { .. } | Message::Assistant { .. } => {}
            }
        }
    }

    Ok(StagedFiles {
        files: Arc::new(staged),
        has_video_ref,
        reused_entries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::model::prompt_source::source::TextEncoding;

    #[tokio::test]
    async fn reads_a_media_type_that_was_stored_as_json() {
        let stored = TextSource::new(
            SourceBytes::Inline(Bytes::from_static(b"\"image/png\"")),
            TextEncoding::JsonString,
        );
        assert_eq!(read_text_source(&stored).await.unwrap(), "image/png");
    }
}
