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

use super::{Entry, Format};
use crate::{
    Error,
    codex::lineage::{Rollouts, rollout_id},
    deepseek_harness, jsonl,
    transcript::{source_cwd, title},
};
use maka_capabilities::filesystem::FileInfo;
use maka_capabilities::filesystem::ReadViewInput;
use maka_capabilities::filesystem::Reader;
use maka_capabilities::filesystem::Symlinks;
use maka_capabilities::filesystem::entries::ReadFile;
use serde::Deserialize;
use serde_json::value::RawValue;

const CODEX_BUDGET: usize = 512 * 1024;

pub(super) fn read(
    reader: &Reader<'_>,
    format: Format,
    path: String,
    archived: bool,
    info: FileInfo,
) -> Result<Option<Entry>, Error> {
    let budget = match format {
        Format::Codex | Format::DeepseekHarness => CODEX_BUDGET,
        Format::ClaudeCode | Format::Antigravity => 256 * 1024,
    };
    let mut scan = Scan::default();
    if format == Format::DeepseekHarness {
        let mut pending = Vec::new();
        let result = jsonl::stream_chunks(
            jsonl::Input::Catalog(reader, &path, info.length),
            jsonl::Framing::Harness,
            |chunk| scan.harness_chunk(&path, &mut pending, chunk),
        );
        match result {
            Err(Error::Invalid(_) | Error::Unsupported(_)) => return Ok(None),
            Err(error) => return Err(error),
            Ok(_) => {}
        }
        scan.title = scan.harness.title.take();
        scan.cwd = scan.harness.cwd.take().or(scan.cwd);
        scan.has_user_input = scan.harness.has_user;
    } else {
        let head = if format == Format::Codex {
            codex_head(reader, &path)?
        } else {
            Some(window(reader, &path, 0, budget)?)
        };
        let Some((head, complete)) = head else {
            return Ok(None);
        };
        observe(&head, complete, format, &mut scan);
        if format == Format::ClaudeCode {
            if scan.cwd.is_none() {
                scan.cwd = top_string(&head, "cwd");
            }
            if scan.id.is_none() {
                scan.id = top_string(&head, "sessionId");
            }
            if info.length > head.len() as u64 {
                let offset = (info.length.saturating_sub(budget as u64)).max(head.len() as u64);
                let (tail, _) = window(reader, &path, offset, budget)?;
                // Discard the first partial row unless the two windows touch at a newline.
                let start = if offset == head.len() as u64 && head.last() == Some(&b'\n') {
                    0
                } else {
                    tail.iter()
                        .position(|byte| *byte == b'\n')
                        .map_or(tail.len(), |at| at + 1)
                };
                observe(&tail[start..], true, format, &mut scan);
            }
        }
        if format == Format::Antigravity {
            if !scan.has_user_input && antigravity_has_user_input(&head, complete) {
                scan.has_user_input = true;
            }
            if !scan.has_user_input && info.length > head.len() as u64 {
                let offset = (info.length.saturating_sub(budget as u64)).max(head.len() as u64);
                let (tail, _) = window(reader, &path, offset, budget)?;
                let start = if offset == head.len() as u64 && head.last() == Some(&b'\n') {
                    0
                } else {
                    tail.iter()
                        .position(|byte| *byte == b'\n')
                        .map_or(tail.len(), |at| at + 1)
                };
                observe(&tail[start..], true, format, &mut scan);
                if !scan.has_user_input && antigravity_has_user_input(&tail[start..], true) {
                    scan.has_user_input = true;
                }
            }
        }
    }
    if scan.sidechain {
        return Ok(None);
    }
    let filename = path.rsplit('/').next().unwrap_or(&path);
    let id = match format {
        Format::DeepseekHarness => {
            let Some(id) = scan.id.filter(|_| scan.has_user_input) else {
                return Ok(None);
            };
            id
        }
        Format::Codex => {
            let Some(id) = scan
                .id
                .filter(|id| safe_id(id, false) && rollout_id(filename, id).is_some())
            else {
                return Ok(None);
            };
            id
        }
        Format::ClaudeCode => {
            let id = filename.strip_suffix(".jsonl").unwrap_or("");
            if !safe_id(id, true) || scan.id.as_ref().is_some_and(|observed| observed != id) {
                return Ok(None);
            }
            if scan.records == 0 && info.length < budget as u64 {
                return Ok(None);
            }
            id.into()
        }
        Format::Antigravity => {
            if !scan.has_user_input {
                return Ok(None);
            }
            let Some(id) = antigravity_conversation_id(&path).filter(|id| safe_id(id, true)) else {
                return Ok(None);
            };
            id.into()
        }
    };
    Ok(Some(Entry {
        title: scan.title.unwrap_or_else(|| id.clone()),
        id,
        path,
        cwd: source_cwd(scan.cwd),
        updated_at: info.modified_at,
        archived,
    }))
}
/// The title of a reverted Codex thread is the first prompt that it kept, which may be in any of
/// its rollouts.
pub(super) fn kept_title(reader: &Reader<'_>, rollouts: &Rollouts, thread: &str) -> Option<String> {
    let mut title = None;
    rollouts.visit_kept(thread, |path, end| {
        let (mut head, mut complete) = codex_head(reader, path).ok()??;
        if let Some(end) = end.and_then(|end| usize::try_from(end).ok())
            && end <= head.len()
        {
            head.truncate(end);
            complete = true;
        }
        let mut scan = Scan::default();
        observe(&head, complete, Format::Codex, &mut scan);
        title = scan.title.or(title.take());
        head.split_inclusive(|byte| *byte == b'\n')
            .next()
            .map(<[u8]>::to_vec)
    });
    title
}
pub(super) fn safe_id(id: &str, claude: bool) -> bool {
    !id.is_empty()
        && id.bytes().all(|byte| {
            byte == b'-'
                || if claude {
                    byte.is_ascii_hexdigit()
                } else {
                    byte.is_ascii_alphanumeric() || byte == b'_'
                }
        })
}
fn window(
    reader: &Reader<'_>,
    path: &str,
    offset: u64,
    limit: usize,
) -> Result<(Vec<u8>, bool), Error> {
    let page = reader.read(ReadViewInput {
        file: ReadFile {
            path: path.into(),
            offset,
            limit,
        },
        symlinks: Symlinks::Reject,
    })?;
    Ok((page.bytes, page.next_offset.is_none()))
}

/// The start of a rollout, and whether that is all of it. `None` if it can't be decompressed.
fn codex_head(reader: &Reader<'_>, path: &str) -> Result<Option<(Vec<u8>, bool)>, Error> {
    let (raw, complete) = window(reader, path, 0, CODEX_BUDGET)?;
    Ok(if path.ends_with(".jsonl.zst") {
        decompress_head(&raw, CODEX_BUDGET, complete)
    } else {
        Some((raw, complete))
    })
}

fn decompress_head(raw: &[u8], budget: usize, file_fully_read: bool) -> Option<(Vec<u8>, bool)> {
    use std::io::{ErrorKind, Read};
    if !raw.starts_with(&jsonl::ZSTD_MAGIC) {
        return None;
    }
    let mut decoder = zstd::stream::read::Decoder::with_buffer(raw).ok()?;
    decoder.window_log_max(jsonl::ZSTD_WINDOW_LOG_MAX).ok()?;
    let mut out = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    while out.len() < budget {
        let remaining = budget - out.len();
        let target = remaining.min(chunk.len());
        match decoder.read(&mut chunk[..target]) {
            Ok(0) => return Some((out, file_fully_read)),
            Ok(n) => out.extend_from_slice(&chunk[..n]),
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error)
                if !file_fully_read
                    && !out.is_empty()
                    && error.kind() == ErrorKind::UnexpectedEof =>
            {
                return Some((out, false));
            }
            Err(_) => return None,
        }
    }
    Some((out, false))
}
fn antigravity_conversation_id(path: &str) -> Option<&str> {
    let prefix = path
        .strip_suffix("/.system_generated/logs/transcript_full.jsonl")
        .or_else(|| path.strip_suffix("/.system_generated/logs/transcript.jsonl"))?;
    prefix.rsplit('/').next().filter(|id| !id.is_empty())
}

#[derive(Default)]
struct Scan {
    harness: deepseek_harness::Summary,
    generation: Option<u64>,
    id: Option<String>,
    allowed_ancestors: std::collections::BTreeSet<String>,
    cwd: Option<String>,
    title: Option<String>,
    title_priority: u8,
    title_step: Option<u64>,
    sidechain: bool,
    has_user_input: bool,
    records: usize,
}
impl Scan {
    fn harness_chunk(
        &mut self,
        path: &str,
        pending: &mut Vec<u8>,
        chunk: &[u8],
    ) -> Result<(), Error> {
        for part in chunk.split_inclusive(|b| *b == b'\n') {
            if !part.ends_with(b"\n") {
                pending.extend_from_slice(part);
                continue;
            }
            if pending.is_empty() {
                observe(part, true, Format::DeepseekHarness, self);
            } else {
                pending.extend_from_slice(part);
                observe(pending, true, Format::DeepseekHarness, self);
                pending.clear();
            }
            if self.sidechain
                || (self.records != 0 && self.generation.is_none())
                || (self.records == 1
                    && self
                        .id
                        .as_deref()
                        .and_then(|id| deepseek_harness::log_version(path, id))
                        != self.generation)
            {
                return Err(Error::Unsupported(
                    "not a supported top-level DeepSeek Harness session".into(),
                ));
            }
        }
        Ok(())
    }

    fn title(&mut self, priority: u8, text: Option<String>) {
        if priority >= self.title_priority
            && let Some(text) =
                text.filter(|text| !text.trim().is_empty() && !crate::synthetic::instructions(text))
        {
            self.title = Some(title(&text));
            self.title_priority = priority;
        }
    }
}
fn observe(bytes: &[u8], last_complete: bool, format: Format, scan: &mut Scan) {
    for row in bytes.split_inclusive(|byte| *byte == b'\n') {
        if row.last() != Some(&b'\n') && !last_complete {
            continue;
        }
        let Ok(head) = serde_json::from_slice::<Head<'_>>(row) else {
            continue;
        };
        scan.records += 1;
        match format {
            Format::DeepseekHarness => match head.kind {
                Kind::DeepseekSession => {
                    let Ok(header) = serde_json::from_slice::<deepseek_harness::Header>(row) else {
                        scan.sidechain = true;
                        continue;
                    };
                    scan.sidechain |= scan.records != 1 || header.is_subagent();
                    scan.id = Some(header.id);
                    scan.cwd = header.cwd;
                    scan.generation = Some(header.version);
                }
                Kind::DeepseekMeta | Kind::DeepseekUser
                    if head.kind == Kind::DeepseekMeta || !scan.harness.has_user =>
                {
                    if let Ok(event) = serde_json::from_slice::<serde_json::Value>(row)
                        && let Some(version) = scan.generation
                    {
                        scan.harness.observe(&event, version);
                    }
                }
                _ => {}
            },
            Format::Codex => {
                let Some(payload) = head.payload else {
                    continue;
                };
                if head.kind == Kind::Meta {
                    let Ok(meta) = jsonl::decode::<Meta>(payload, 0) else {
                        continue;
                    };
                    if !meta.source.as_ref().is_none_or(Origin::supported) {
                        scan.sidechain = true;
                        continue;
                    }
                    if let Some(id) = meta.id.or(meta.session_id) {
                        let is_ancestor = scan.allowed_ancestors.contains(&id);
                        if scan.id.as_ref().is_some_and(|previous| previous != &id) && !is_ancestor
                        {
                            scan.sidechain = true;
                        }
                        if scan.id.is_none() {
                            scan.id = Some(id);
                        }
                    }
                    if let Some(parent) = meta.forked_from_id.filter(|value| !value.is_empty()) {
                        scan.allowed_ancestors.insert(parent);
                    }
                    if scan.cwd.is_none() {
                        scan.cwd = meta.cwd;
                    }
                } else if head.kind == Kind::Event && scan.title.is_none() {
                    let Ok(event) = jsonl::decode::<UserEvent>(payload, 0) else {
                        continue;
                    };
                    let text = match event.kind {
                        EventKind::User => event.message,
                        EventKind::ItemCompleted => event
                            .item
                            .filter(|item| item.kind == ItemKind::User)
                            .and_then(|item| item.content.map(Text::text)),
                        EventKind::Other => None,
                    };
                    scan.title(1, text);
                }
            }
            Format::ClaudeCode => {
                scan.sidechain |= head.is_sidechain;
                if scan.cwd.is_none() {
                    scan.cwd = head.cwd;
                }
                // A forked session starts with its parent's ID; the last one is its own.
                scan.id = head.session_id.or(scan.id.take());
                scan.title(5, head.custom_title);
                scan.title(
                    4,
                    head.ai_title
                        .or_else(|| (head.kind == Kind::AiTitle).then_some(head.title).flatten()),
                );
                scan.title(
                    3,
                    head.last_prompt.or_else(|| {
                        (head.kind == Kind::LastPrompt)
                            .then_some(head.prompt)
                            .flatten()
                    }),
                );
                scan.title(2, head.summary);
                if scan.title_priority < 1
                    && head.kind == Kind::User
                    && !head.is_meta
                    && !head.is_compact_summary
                    && let Some(message) = head.message
                    && let Ok(message) = jsonl::decode::<Message>(message, 0)
                {
                    let text = message.content.map(Text::text);
                    scan.title(1, text.filter(|text| !crate::claude::synthetic(text)));
                }
            }
            Format::Antigravity => {
                if head.kind == Kind::AntigravityUserInput
                    && head.source.as_deref() != Some("SYSTEM")
                {
                    scan.has_user_input = true;
                    let same_first_step =
                        scan.title_step.is_some() && scan.title_step == head.step_index;
                    if (scan.title_priority < 1 || same_first_step)
                        && let Some(content) = head.content
                    {
                        let request = crate::antigravity::extract_user_request(&content);
                        if !request.trim().is_empty() && !crate::synthetic::instructions(&request) {
                            if scan.title_priority < 1 {
                                scan.title_step = head.step_index;
                            }
                            scan.title(1, Some(request));
                        }
                    }
                }
            }
        }
    }
}
#[derive(Deserialize, PartialEq, Eq)]
enum Kind {
    #[serde(rename = "session")]
    DeepseekSession,
    #[serde(rename = "user/message", alias = "steering/message")]
    DeepseekUser,
    #[serde(rename = "session/title", alias = "workspace-root/change")]
    DeepseekMeta,
    #[serde(rename = "session_meta")]
    Meta,
    #[serde(rename = "event_msg")]
    Event,
    #[serde(rename = "user")]
    User,
    #[serde(rename = "USER_INPUT")]
    AntigravityUserInput,
    #[serde(rename = "ai-title")]
    AiTitle,
    #[serde(rename = "last-prompt")]
    LastPrompt,
    #[serde(other)]
    Other,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Head<'a> {
    #[serde(rename = "type")]
    kind: Kind,
    #[serde(borrow)]
    payload: Option<&'a RawValue>,
    #[serde(borrow)]
    message: Option<&'a RawValue>,
    #[serde(rename = "step_index")]
    step_index: Option<u64>,
    source: Option<String>,
    content: Option<String>,
    session_id: Option<String>,
    cwd: Option<String>,
    #[serde(default)]
    is_sidechain: bool,
    #[serde(default)]
    is_meta: bool,
    #[serde(default)]
    is_compact_summary: bool,
    custom_title: Option<String>,
    ai_title: Option<String>,
    title: Option<String>,
    last_prompt: Option<String>,
    prompt: Option<String>,
    summary: Option<String>,
}
#[derive(Deserialize)]
struct Meta {
    id: Option<String>,
    session_id: Option<String>,
    forked_from_id: Option<String>,
    cwd: Option<String>,
    source: Option<Origin>,
}
#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum Origin {
    Text(String),
    Object { custom: Option<String> },
}
impl Origin {
    pub(super) fn supported(&self) -> bool {
        fn supported(value: &str) -> bool {
            matches!(value, "cli" | "exec" | "vscode" | "atlas" | "chatgpt")
        }
        match self {
            Self::Text(value) if supported(value) => true,
            Self::Text(value) => serde_json::from_str::<Origin>(value).ok().is_some_and(|origin|
                matches!(origin, Self::Object { custom: Some(value) } if supported(&value))),
            Self::Object { custom: Some(value) } => supported(value),
            _ => false,
        }
    }
}
#[derive(Deserialize)]
struct UserEvent {
    #[serde(rename = "type")]
    kind: EventKind,
    message: Option<String>,
    item: Option<Item>,
}
#[derive(Deserialize)]
enum EventKind {
    #[serde(rename = "user_message")]
    User,
    #[serde(rename = "item_completed")]
    ItemCompleted,
    #[serde(other)]
    Other,
}
#[derive(Deserialize)]
struct Item {
    #[serde(rename = "type")]
    kind: ItemKind,
    content: Option<Text>,
}
#[derive(Deserialize, PartialEq, Eq)]
enum ItemKind {
    #[serde(rename = "UserMessage", alias = "usermessage", alias = "user_message")]
    User,
    #[serde(other)]
    Other,
}
#[derive(Deserialize)]
struct Message {
    content: Option<Text>,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum Text {
    Text(String),
    Parts(Vec<Part>),
}
#[derive(Deserialize)]
#[serde(tag = "type")]
enum Part {
    #[serde(rename = "text", alias = "input_text", alias = "output_text")]
    Text { text: String },
    #[serde(other)]
    Other,
}
impl Text {
    fn text(self) -> String {
        match self {
            Self::Text(text) => text,
            Self::Parts(parts) => parts
                .into_iter()
                .filter_map(|part| match part {
                    Part::Text { text } => Some(text),
                    Part::Other => None,
                })
                .collect::<Vec<_>>()
                .join(""),
        }
    }
}

/// Only a complete top-level string is usable when the opening JSONL record is
/// larger than the catalog window. Nested cwd fields and encoded folder names
/// cannot stand in for it.
fn top_string(bytes: &[u8], field: &str) -> Option<String> {
    for line in bytes.split(|byte| *byte == b'\n') {
        let mut index = 0;
        let mut depth = 0;
        let mut key = false;
        while index < line.len() {
            match line[index] {
                b'{' | b'[' => {
                    depth += 1;
                    key = depth == 1 && line[index] == b'{';
                }
                b'}' | b']' => {
                    depth -= 1;
                    key = false;
                }
                b',' if depth == 1 => key = true,
                b'"' => {
                    let end = string_end(line, index)?;
                    if depth == 1 && key {
                        let name: String = serde_json::from_slice(&line[index..end]).ok()?;
                        let mut value = end;
                        while line.get(value).is_some_and(u8::is_ascii_whitespace) {
                            value += 1;
                        }
                        if line.get(value) != Some(&b':') {
                            break;
                        }
                        value += 1;
                        while line.get(value).is_some_and(u8::is_ascii_whitespace) {
                            value += 1;
                        }
                        if name == field && line.get(value) == Some(&b'"') {
                            let end = string_end(line, value)?;
                            return serde_json::from_slice(&line[value..end]).ok();
                        }
                        key = false;
                    }
                    index = end;
                    continue;
                }
                _ => {}
            }
            index += 1;
        }
    }
    None
}
fn string_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut index = start + 1;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 2,
            b'"' => return Some(index + 1),
            _ => index += 1,
        }
    }
    None
}

/// Checks individual Antigravity JSONL rows for a non-system `USER_INPUT` without
/// decoding oversized payloads. A truncated row only matches when `"type"` is
/// `"USER_INPUT"` and `"source"` has already been observed on that same row as a
/// non-`"SYSTEM"` string (or `null`).
fn antigravity_has_user_input(bytes: &[u8], last_complete: bool) -> bool {
    for raw_line in bytes.split_inclusive(|byte| *byte == b'\n') {
        let complete = raw_line.last() == Some(&b'\n') || last_complete;
        let line = raw_line.strip_suffix(b"\n").unwrap_or(raw_line);
        let mut index = 0;
        let mut depth = 0usize;
        let mut key = false;
        let mut kind: Option<String> = None;
        let mut source_known_user = false;
        let mut source_known_system = false;
        while index < line.len() {
            match line[index] {
                b'{' | b'[' => {
                    depth += 1;
                    key = depth == 1 && line[index] == b'{';
                }
                b'}' | b']' => {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                    key = false;
                }
                b',' if depth == 1 => key = true,
                b'"' => {
                    let Some(end) = string_end(line, index) else {
                        break;
                    };
                    if depth == 1 && key {
                        let Ok(name) = serde_json::from_slice::<String>(&line[index..end]) else {
                            break;
                        };
                        let mut value = end;
                        while line.get(value).is_some_and(u8::is_ascii_whitespace) {
                            value += 1;
                        }
                        if line.get(value) != Some(&b':') {
                            break;
                        }
                        value += 1;
                        while line.get(value).is_some_and(u8::is_ascii_whitespace) {
                            value += 1;
                        }
                        if name == "type" && line.get(value) == Some(&b'"') {
                            let Some(val_end) = string_end(line, value) else {
                                break;
                            };
                            if let Ok(parsed) =
                                serde_json::from_slice::<String>(&line[value..val_end])
                            {
                                kind = Some(parsed);
                            }
                            index = val_end;
                            key = false;
                            continue;
                        } else if name == "source" {
                            if line.get(value) == Some(&b'"') {
                                let Some(val_end) = string_end(line, value) else {
                                    break;
                                };
                                if let Ok(parsed) =
                                    serde_json::from_slice::<String>(&line[value..val_end])
                                {
                                    if parsed == "SYSTEM" {
                                        source_known_system = true;
                                    } else {
                                        source_known_user = true;
                                    }
                                }
                                index = val_end;
                                key = false;
                                continue;
                            } else if line[value..].starts_with(b"null") {
                                source_known_user = true;
                                index = value + 4;
                                key = false;
                                continue;
                            }
                        }
                        key = false;
                    }
                    index = end;
                    continue;
                }
                _ => {}
            }
            index += 1;
        }
        if kind.as_deref() == Some("USER_INPUT")
            && !source_known_system
            && (source_known_user || complete)
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn harness_stops_at_an_excluded_header_even_when_split_between_chunks() {
        for (version, depth, keep) in [(4, 0, true), (4, 1, false), (5, 0, false)] {
            let header = serde_json::json!({"type":"session","id":"test","version":version,"delegationDepth":depth}).to_string();
            let path = format!("sessions/project/test/session.v{version}.jsonl.zstd");
            let mut scan = Scan::default();
            let mut pending = Vec::new();
            scan.harness_chunk(&path, &mut pending, header.as_bytes())
                .unwrap();
            let result = scan.harness_chunk(&path, &mut pending, b"\n");
            if keep {
                result.unwrap();
            } else {
                assert!(matches!(result, Err(Error::Unsupported(_))));
            }
        }
    }
}
