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

//! Read-only chunk-backed pagination over a frozen canonical prompt layout.
//! Reads only the 32 KiB chunks touched by the requested message page, never
//! copying the full prompt into a CaptureArena or reading raw media bytes.

use super::{
    Layout, List, MESSAGE_FLAGS, PINNED_MEMORY, RECORD_BYTES, Record, WORDS, digest, invalid,
    overflow, role,
};
use maka_agent_facts::model::prompt_source::source::{
    CodexReplayOrigin, MessageRole, REPLAY_ORIGIN_WORDS, ReplayOrigin,
};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, future::Future, io, pin::Pin, sync::Arc};
use tokio_util::sync::CancellationToken;

pub const DEFAULT_CHUNK_BYTES: u64 = 32 * 1024;
pub const MAX_INSPECT_PART_BYTES: usize = 64 * 1024;
const MAX_OPAQUE_INSPECT_JSON_BYTES: u64 = 64 * 1024;

pub type ChunkFuture<'a> = Pin<Box<dyn Future<Output = io::Result<Vec<u8>>> + Send + 'a>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InspectedText {
    pub text: String,
    pub truncated: bool,
    pub total_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InspectedOpaqueMetadata {
    pub opaque_type: String,
    pub origin: Option<String>,
    pub digest: String,
    pub bytes: u64,
    pub replayable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InspectedMedia {
    pub media_type: String,
    pub bytes: u64,
    pub detail: Option<String>,
    pub handling: String,
    pub digest: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InspectedToolOutputPart {
    Text { text: InspectedText, is_json: bool },
    Media(InspectedMedia),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InspectedPart {
    Text(InspectedText),
    Reasoning {
        text: Option<InspectedText>,
        opaque: Option<InspectedOpaqueMetadata>,
    },
    OpaqueCompaction(InspectedOpaqueMetadata),
    Media(InspectedMedia),
    ToolCall {
        tool_call_id: String,
        tool_name: String,
        input: InspectedText,
        input_is_json: bool,
        provider_executed: Option<bool>,
    },
    ToolResult {
        tool_call_id: String,
        tool_name: String,
        is_error: bool,
        is_notification: bool,
        parts: Vec<InspectedToolOutputPart>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InspectedMessage {
    pub index: usize,
    pub role: MessageRole,
    pub is_pinned_memory: bool,
    pub is_native_checkpoint: bool,
    pub parts: Vec<InspectedPart>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InspectedPage {
    pub total_messages: usize,
    pub messages: Vec<InspectedMessage>,
    pub next_index: Option<usize>,
    pub chunks_loaded: usize,
}

struct ChunkStore<'a, F> {
    byte_len: u64,
    chunk_size: u64,
    chunk_count: usize,
    cache: HashMap<usize, Arc<[u8]>>,
    loader: &'a F,
    cancellation: &'a CancellationToken,
}

impl<'a, F> ChunkStore<'a, F>
where
    F: Fn(usize) -> ChunkFuture<'a> + Sync,
{
    fn new(
        byte_len: u64,
        chunk_size: u64,
        chunk_count: usize,
        loader: &'a F,
        cancellation: &'a CancellationToken,
    ) -> io::Result<Self> {
        if chunk_size == 0 || chunk_count == 0 {
            return Err(invalid());
        }
        Ok(Self {
            byte_len,
            chunk_size,
            chunk_count,
            cache: HashMap::new(),
            loader,
            cancellation,
        })
    }

    async fn load_chunk(&mut self, index: usize) -> io::Result<Arc<[u8]>> {
        if index >= self.chunk_count {
            return Err(invalid());
        }
        if let Some(chunk) = self.cache.get(&index) {
            return Ok(chunk.clone());
        }
        if self.cancellation.is_cancelled() {
            return Err(crate::preparation_cancelled("prompt inspection cancelled"));
        }
        let data = (self.loader)(index).await?;
        let expected_start = (index as u64)
            .checked_mul(self.chunk_size)
            .ok_or_else(overflow)?;
        let expected_end = expected_start
            .checked_add(self.chunk_size)
            .ok_or_else(overflow)?
            .min(self.byte_len);
        let expected_len =
            usize::try_from(expected_end.saturating_sub(expected_start)).map_err(|_| overflow())?;
        if data.len() != expected_len {
            return Err(invalid());
        }
        let shared: Arc<[u8]> = Arc::from(data);
        self.cache.insert(index, shared.clone());
        Ok(shared)
    }

    async fn read_exact(&mut self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        let end = offset.checked_add(len as u64).ok_or_else(overflow)?;
        if end > self.byte_len {
            return Err(invalid());
        }
        let mut out = Vec::with_capacity(len);
        let mut cursor = offset;
        while cursor < end {
            let chunk_index = usize::try_from(cursor / self.chunk_size).map_err(|_| overflow())?;
            let chunk_offset = usize::try_from(cursor % self.chunk_size).map_err(|_| overflow())?;
            let chunk = self.load_chunk(chunk_index).await?;
            let take = ((end - cursor) as usize).min(chunk.len().saturating_sub(chunk_offset));
            if take == 0 {
                return Err(invalid());
            }
            out.extend_from_slice(&chunk[chunk_offset..chunk_offset + take]);
            cursor += take as u64;
        }
        Ok(out)
    }

    async fn hash_range(&mut self, offset: u64, len: u64) -> io::Result<[u8; 32]> {
        let end = offset.checked_add(len).ok_or_else(overflow)?;
        if end > self.byte_len {
            return Err(invalid());
        }
        let mut hasher = Sha256::new();
        let mut cursor = offset;
        while cursor < end {
            let chunk_index = usize::try_from(cursor / self.chunk_size).map_err(|_| overflow())?;
            let chunk_offset = usize::try_from(cursor % self.chunk_size).map_err(|_| overflow())?;
            let chunk = self.load_chunk(chunk_index).await?;
            let available = chunk.len().saturating_sub(chunk_offset) as u64;
            let take = (end - cursor).min(available) as usize;
            if take == 0 {
                return Err(invalid());
            }
            hasher.update(&chunk[chunk_offset..chunk_offset + take]);
            cursor += take as u64;
        }
        Ok(hasher.finalize().into())
    }

    async fn read_u64(&mut self, offset: u64) -> io::Result<u64> {
        let bytes = self.read_exact(offset, 8).await?;
        Ok(u64::from_le_bytes(bytes.try_into().map_err(|_| invalid())?))
    }

    async fn read_record(&mut self, offset: u64) -> io::Result<Record> {
        let bytes = self.read_exact(offset, RECORD_BYTES).await?;
        let mut record = [0u64; WORDS];
        for (word, chunk) in record.iter_mut().zip(bytes.as_chunks::<8>().0) {
            *word = u64::from_le_bytes(*chunk);
        }
        Ok(record)
    }

    async fn read_list_item(&mut self, list: List, index: usize) -> io::Result<Record> {
        if index >= list.len {
            return Err(invalid());
        }
        let slot = list
            .offset
            .checked_add((index as u64).checked_mul(8).ok_or_else(overflow)?)
            .ok_or_else(overflow)?;
        let ptr = self.read_u64(slot).await?;
        self.read_record(ptr).await
    }

    async fn read_leaf_span(&mut self, node: u64) -> io::Result<Option<(u64, u64, u64)>> {
        if node == 0 {
            return Ok(None);
        }
        let r = self.read_record(node - 1).await?;
        if r[0] > r[1] || r[1] > self.byte_len {
            return Err(invalid());
        }
        Ok(Some((r[0], r[1], r[2])))
    }

    async fn read_text(&mut self, node: u64, max_bytes: usize) -> io::Result<InspectedText> {
        let Some((start, end, encoding)) = self.read_leaf_span(node).await? else {
            return Ok(InspectedText {
                text: String::new(),
                truncated: false,
                total_bytes: 0,
            });
        };
        let raw_len = end - start;
        if encoding == 0 {
            let take = usize::try_from(raw_len.min(max_bytes as u64)).map_err(|_| overflow())?;
            let bytes = self.read_exact(start, take).await?;
            let text = if raw_len > max_bytes as u64 {
                utf8_prefix(&bytes).to_owned()
            } else {
                String::from_utf8(bytes).map_err(|_| invalid())?
            };
            Ok(InspectedText {
                text,
                truncated: raw_len > max_bytes as u64,
                total_bytes: raw_len,
            })
        } else {
            let full_limit = (max_bytes as u64).saturating_mul(2).max(65_536);
            if raw_len <= full_limit {
                let bytes = self
                    .read_exact(start, usize::try_from(raw_len).map_err(|_| overflow())?)
                    .await?;
                let decoded: String = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
                let total_bytes = decoded.len() as u64;
                if decoded.len() > max_bytes {
                    let cut = decoded.floor_char_boundary(max_bytes);
                    Ok(InspectedText {
                        text: decoded[..cut].to_owned(),
                        truncated: true,
                        total_bytes,
                    })
                } else {
                    Ok(InspectedText {
                        text: decoded,
                        truncated: false,
                        total_bytes,
                    })
                }
            } else {
                let take = usize::try_from(raw_len.min(full_limit)).map_err(|_| overflow())?;
                let bytes = self.read_exact(start, take).await?;
                let prefix = decode_json_string_prefix(&bytes, max_bytes)?;
                Ok(InspectedText {
                    text: prefix,
                    truncated: true,
                    total_bytes: raw_len.saturating_sub(2),
                })
            }
        }
    }

    async fn read_small_text(&mut self, node: u64, max_bytes: usize) -> io::Result<String> {
        Ok(self.read_text(node, max_bytes).await?.text)
    }

    async fn read_json_text(&mut self, node: u64, max_bytes: usize) -> io::Result<InspectedText> {
        let Some((start, end, _)) = self.read_leaf_span(node).await? else {
            return Ok(InspectedText {
                text: String::new(),
                truncated: false,
                total_bytes: 0,
            });
        };
        let raw_len = end - start;
        let take = usize::try_from(raw_len.min(max_bytes as u64)).map_err(|_| overflow())?;
        let bytes = self.read_exact(start, take).await?;
        let text = if raw_len > max_bytes as u64 {
            utf8_prefix(&bytes).to_owned()
        } else {
            String::from_utf8(bytes).map_err(|_| invalid())?
        };
        Ok(InspectedText {
            text,
            truncated: raw_len > max_bytes as u64,
            total_bytes: raw_len,
        })
    }

    async fn read_replay_origin(&mut self, node: u64) -> io::Result<ReplayOrigin> {
        if node == 0 {
            return Ok(ReplayOrigin::Unattested);
        }
        let r = self.read_record(node - 1).await?;
        if r[0] != 0x5245504c4159 {
            return Err(invalid());
        }
        ReplayOrigin::decode(
            r[1..1 + REPLAY_ORIGIN_WORDS]
                .try_into()
                .map_err(|_| invalid())?,
        )
    }

    async fn inspect_opaque_node(
        &mut self,
        node: u64,
        default_type: &str,
        origin: ReplayOrigin,
        target_origin: Option<ReplayOrigin>,
    ) -> io::Result<Option<InspectedOpaqueMetadata>> {
        let Some((start, end, _)) = self.read_leaf_span(node).await? else {
            return Ok(None);
        };
        let bytes = end - start;
        if bytes == 0 {
            return Ok(None);
        }
        let hash = self.hash_range(start, bytes).await?;
        let digest = format!("sha256:{}", hex::encode(hash));
        let mut opaque_type = default_type.to_owned();
        if bytes <= MAX_OPAQUE_INSPECT_JSON_BYTES {
            let raw = self.read_exact(start, bytes as usize).await?;
            if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&raw) {
                opaque_type = classify_opaque_json(&value, default_type);
            }
        }
        let (origin_label, replayable) = describe_replay_origin(origin, target_origin);
        Ok(Some(InspectedOpaqueMetadata {
            opaque_type,
            origin: origin_label,
            digest,
            bytes,
            replayable,
        }))
    }
}

pub fn describe_replay_origin(
    origin: ReplayOrigin,
    target_origin: Option<ReplayOrigin>,
) -> (Option<String>, bool) {
    match origin {
        ReplayOrigin::Unattested => (Some("unattested".into()), false),
        ReplayOrigin::Observed { codex, .. } => {
            let replayable = target_origin.is_some_and(|target| target == origin);
            let label = match (replayable, codex) {
                (true, CodexReplayOrigin::Hashed(_)) => "same_codex_model",
                (true, _) => "same_model",
                (false, CodexReplayOrigin::Hashed(_)) => "other_codex_model",
                (false, _) => "other_model",
            };
            (Some(label.into()), replayable)
        }
    }
}

pub fn classify_opaque_json(value: &serde_json::Value, default_type: &str) -> String {
    let Some(map) = value.as_object() else {
        return default_type.to_owned();
    };
    if let Some(anthropic) = map.get("anthropic").and_then(serde_json::Value::as_object) {
        if anthropic.contains_key("redactedData") {
            return "anthropic_redacted_thinking".into();
        }
        if anthropic.contains_key("signature") {
            return "anthropic_thinking_signature".into();
        }
    }
    if let Some(openai) = map.get("openai").and_then(serde_json::Value::as_object) {
        if openai.contains_key("reasoningEncryptedContent") {
            return "openai_encrypted_reasoning".into();
        }
        if openai.contains_key("itemId") {
            return "openai_reasoning_item".into();
        }
    }
    if let Some(google) = map.get("google").and_then(serde_json::Value::as_object)
        && google.contains_key("thoughtSignature")
    {
        return "google_thought_signature".into();
    }
    if map.get("type").and_then(serde_json::Value::as_str) == Some("compaction")
        || map.contains_key("encrypted_content")
    {
        return "codex_compaction".into();
    }
    default_type.to_owned()
}

pub fn sanitize_opaque_value(
    value: &serde_json::Value,
    default_type: &str,
    origin: ReplayOrigin,
    target_origin: Option<ReplayOrigin>,
) -> Option<InspectedOpaqueMetadata> {
    let raw = serde_json::to_vec(value).ok()?;
    if raw.is_empty() {
        return None;
    }
    let mut hasher = Sha256::new();
    hasher.update(&raw);
    let digest = format!("sha256:{}", hex::encode(hasher.finalize()));
    let opaque_type = classify_opaque_json(value, default_type);
    let (origin_label, replayable) = describe_replay_origin(origin, target_origin);
    Some(InspectedOpaqueMetadata {
        opaque_type,
        origin: origin_label,
        digest,
        bytes: raw.len() as u64,
        replayable,
    })
}

fn utf8_prefix(bytes: &[u8]) -> &str {
    match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => std::str::from_utf8(&bytes[..error.valid_up_to()]).unwrap_or_default(),
    }
}

fn decode_json_string_prefix(bytes: &[u8], max_bytes: usize) -> io::Result<String> {
    if bytes.first() != Some(&b'"') {
        return Err(invalid());
    }
    let mut out = String::new();
    let mut i = 1;
    while i < bytes.len() && out.len() < max_bytes {
        match bytes[i] {
            b'"' => break,
            b'\\' => {
                if i + 1 >= bytes.len() {
                    break;
                }
                i += 1;
                let ch = match bytes[i] {
                    b'"' => '"',
                    b'\\' => '\\',
                    b'/' => '/',
                    b'b' => '\u{0008}',
                    b'f' => '\u{000c}',
                    b'n' => '\n',
                    b'r' => '\r',
                    b't' => '\t',
                    b'u' => {
                        if i + 4 >= bytes.len() {
                            break;
                        }
                        let hex_str =
                            std::str::from_utf8(&bytes[i + 1..i + 5]).map_err(|_| invalid())?;
                        let code = u16::from_str_radix(hex_str, 16).map_err(|_| invalid())?;
                        i += 4;
                        if (0xD800..=0xDBFF).contains(&code) {
                            if i + 6 < bytes.len() && bytes[i + 1] == b'\\' && bytes[i + 2] == b'u'
                            {
                                let low_str = std::str::from_utf8(&bytes[i + 3..i + 7])
                                    .map_err(|_| invalid())?;
                                let low =
                                    u16::from_str_radix(low_str, 16).map_err(|_| invalid())?;
                                if (0xDC00..=0xDFFF).contains(&low) {
                                    let combined = 0x10000
                                        + (((u32::from(code) - 0xD800) << 10)
                                            | (u32::from(low) - 0xDC00));
                                    i += 6;
                                    char::from_u32(combined).unwrap_or(char::REPLACEMENT_CHARACTER)
                                } else {
                                    char::REPLACEMENT_CHARACTER
                                }
                            } else {
                                break;
                            }
                        } else {
                            char::from_u32(u32::from(code)).unwrap_or(char::REPLACEMENT_CHARACTER)
                        }
                    }
                    _ => return Err(invalid()),
                };
                if out.len() + ch.len_utf8() > max_bytes {
                    break;
                }
                out.push(ch);
                i += 1;
            }
            b if b < 0x80 => {
                out.push(b as char);
                i += 1;
            }
            _ => {
                let tail = &bytes[i..];
                let valid = utf8_prefix(tail);
                if valid.is_empty() {
                    break;
                }
                let ch = valid.chars().next().unwrap();
                if out.len() + ch.len_utf8() > max_bytes {
                    break;
                }
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    Ok(out)
}

async fn decode_content_part<'a, F>(
    store: &mut ChunkStore<'a, F>,
    r: Record,
    version: u32,
) -> io::Result<InspectedPart>
where
    F: Fn(usize) -> ChunkFuture<'a> + Sync,
{
    match r[0] {
        1 => Ok(InspectedPart::Text(
            store.read_text(r[1], MAX_INSPECT_PART_BYTES).await?,
        )),
        2 => {
            if r[1] > r[2] || r[2] > store.byte_len {
                return Err(invalid());
            }
            let media_type = store.read_small_text(r[3], 256).await?;
            let detail = if r[4] == 0 {
                None
            } else {
                Some(store.read_small_text(r[4], 64).await?)
            };
            Ok(InspectedPart::Media(InspectedMedia {
                media_type,
                bytes: r[2] - r[1],
                detail,
                handling: "inline_media".into(),
                digest: None,
            }))
        }
        3 => {
            if version != 3 {
                return Err(invalid());
            }
            let expected_bytes = r[2];
            let expected_digest = format!("sha256:{}", hex::encode(digest(&r[6..10])));
            let media_type = store.read_small_text(r[3], 256).await?;
            let detail = if r[4] == 0 {
                None
            } else {
                Some(store.read_small_text(r[4], 64).await?)
            };
            Ok(InspectedPart::Media(InspectedMedia {
                media_type,
                bytes: expected_bytes,
                detail,
                handling: "external_media".into(),
                digest: Some(expected_digest),
            }))
        }
        _ => Err(invalid()),
    }
}

async fn decode_tool_result<'a, F>(
    store: &mut ChunkStore<'a, F>,
    r: Record,
    version: u32,
) -> io::Result<InspectedPart>
where
    F: Fn(usize) -> ChunkFuture<'a> + Sync,
{
    let tool_call_id = store.read_small_text(r[1], 512).await?;
    let tool_name = store.read_small_text(r[2], 512).await?;
    let is_notification = r[3] != 0;
    let (is_error, parts) = match r[5] {
        0 => (
            false,
            vec![InspectedToolOutputPart::Text {
                text: store.read_text(r[6], MAX_INSPECT_PART_BYTES).await?,
                is_json: false,
            }],
        ),
        1 => (
            true,
            vec![InspectedToolOutputPart::Text {
                text: store.read_text(r[6], MAX_INSPECT_PART_BYTES).await?,
                is_json: false,
            }],
        ),
        2 => (
            false,
            vec![InspectedToolOutputPart::Text {
                text: store.read_json_text(r[6], MAX_INSPECT_PART_BYTES).await?,
                is_json: true,
            }],
        ),
        3 => (
            true,
            vec![InspectedToolOutputPart::Text {
                text: store.read_json_text(r[6], MAX_INSPECT_PART_BYTES).await?,
                is_json: true,
            }],
        ),
        4 => {
            let list = List {
                offset: r[6],
                len: usize::try_from(r[7]).map_err(|_| invalid())?,
            };
            let mut out = Vec::with_capacity(list.len);
            for idx in 0..list.len {
                let item = store.read_list_item(list, idx).await?;
                match decode_content_part(store, item, version).await? {
                    InspectedPart::Text(text) => {
                        out.push(InspectedToolOutputPart::Text {
                            text,
                            is_json: false,
                        });
                    }
                    InspectedPart::Media(media) => {
                        out.push(InspectedToolOutputPart::Media(media));
                    }
                    _ => return Err(invalid()),
                }
            }
            (false, out)
        }
        _ => return Err(invalid()),
    };
    Ok(InspectedPart::ToolResult {
        tool_call_id,
        tool_name,
        is_error,
        is_notification,
        parts,
    })
}

async fn decode_assistant_part<'a, F>(
    store: &mut ChunkStore<'a, F>,
    r: Record,
    version: u32,
    target_origin: Option<ReplayOrigin>,
) -> io::Result<InspectedPart>
where
    F: Fn(usize) -> ChunkFuture<'a> + Sync,
{
    match r[0] {
        3 => Ok(InspectedPart::Text(
            store.read_text(r[1], MAX_INSPECT_PART_BYTES).await?,
        )),
        4 => {
            let text = store.read_text(r[1], MAX_INSPECT_PART_BYTES).await?;
            let origin = store.read_replay_origin(r[12]).await?;
            let opaque = store
                .inspect_opaque_node(r[2], "reasoning_opaque", origin, target_origin)
                .await?;
            let visible = (!text.text.is_empty() || text.total_bytes > 0).then_some(text);
            Ok(InspectedPart::Reasoning {
                text: visible,
                opaque,
            })
        }
        5 => {
            let origin = store.read_replay_origin(r[12]).await?;
            let opaque = store
                .inspect_opaque_node(r[1], "codex_compaction", origin, target_origin)
                .await?
                .ok_or_else(invalid)?;
            Ok(InspectedPart::OpaqueCompaction(opaque))
        }
        6 => {
            let tool_call_id = store.read_small_text(r[1], 512).await?;
            let tool_name = store.read_small_text(r[2], 512).await?;
            let input_is_json = r[4] == 0;
            let input = if input_is_json {
                store.read_json_text(r[3], MAX_INSPECT_PART_BYTES).await?
            } else {
                store.read_text(r[3], MAX_INSPECT_PART_BYTES).await?
            };
            let provider_executed = match r[6] {
                0 => None,
                1 => Some(false),
                _ => Some(true),
            };
            Ok(InspectedPart::ToolCall {
                tool_call_id,
                tool_name,
                input,
                input_is_json,
                provider_executed,
            })
        }
        7 => decode_tool_result(store, r, version).await,
        _ => Err(invalid()),
    }
}

#[derive(Clone, Copy, Debug)]
pub struct FrozenInspectOptions {
    pub chunk_count: usize,
    pub chunk_size: u64,
    pub start: usize,
    pub limit: usize,
    pub target_origin: Option<ReplayOrigin>,
}

/// Paginate a frozen canonical prompt directly over its 32 KiB chunks using
/// `Layout.index_offset` and `Layout.message_count`.
pub async fn inspect_frozen_messages<'a, F>(
    layout: &Layout,
    options: FrozenInspectOptions,
    cancellation: &'a CancellationToken,
    loader: &'a F,
) -> io::Result<InspectedPage>
where
    F: Fn(usize) -> ChunkFuture<'a> + Sync,
{
    if !matches!(layout.version, 2 | 3) {
        return Err(invalid());
    }
    let root = List {
        offset: layout.index_offset,
        len: layout.message_count,
    };
    if root
        .offset
        .checked_add((root.len as u64).checked_mul(8).ok_or_else(overflow)?)
        .is_none_or(|end| end > layout.byte_len)
    {
        return Err(invalid());
    }
    let mut store = ChunkStore::new(
        layout.byte_len,
        options.chunk_size,
        options.chunk_count,
        loader,
        cancellation,
    )?;
    let end = options.start.saturating_add(options.limit).min(root.len);
    let mut messages = Vec::with_capacity(end.saturating_sub(options.start));
    for index in options.start..end {
        if cancellation.is_cancelled() {
            return Err(crate::preparation_cancelled("prompt inspection cancelled"));
        }
        let msg = store.read_list_item(root, index).await?;
        let msg_role = role(msg[2])?;
        let is_pinned_memory = (msg[MESSAGE_FLAGS] & PINNED_MEMORY) != 0;
        let is_native_checkpoint = (msg[MESSAGE_FLAGS] & 2) != 0;
        let parts = match msg_role {
            MessageRole::System => vec![InspectedPart::Text(
                store.read_text(msg[0], MAX_INSPECT_PART_BYTES).await?,
            )],
            MessageRole::User => {
                let list = List {
                    offset: msg[3],
                    len: usize::try_from(msg[4]).map_err(|_| invalid())?,
                };
                let mut parts = Vec::with_capacity(list.len);
                for idx in 0..list.len {
                    let item = store.read_list_item(list, idx).await?;
                    parts.push(decode_content_part(&mut store, item, layout.version).await?);
                }
                parts
            }
            MessageRole::Assistant => {
                let list = List {
                    offset: msg[3],
                    len: usize::try_from(msg[4]).map_err(|_| invalid())?,
                };
                let mut parts = Vec::with_capacity(list.len);
                for idx in 0..list.len {
                    let item = store.read_list_item(list, idx).await?;
                    parts.push(
                        decode_assistant_part(
                            &mut store,
                            item,
                            layout.version,
                            options.target_origin,
                        )
                        .await?,
                    );
                }
                parts
            }
            MessageRole::Tool => {
                let list = List {
                    offset: msg[3],
                    len: usize::try_from(msg[4]).map_err(|_| invalid())?,
                };
                let mut parts = Vec::with_capacity(list.len);
                for idx in 0..list.len {
                    let item = store.read_list_item(list, idx).await?;
                    parts.push(decode_tool_result(&mut store, item, layout.version).await?);
                }
                parts
            }
        };
        messages.push(InspectedMessage {
            index,
            role: msg_role,
            is_pinned_memory,
            is_native_checkpoint,
            parts,
        });
    }
    Ok(InspectedPage {
        total_messages: root.len,
        messages,
        next_index: (end < root.len).then_some(end),
        chunks_loaded: store.cache.len(),
    })
}
