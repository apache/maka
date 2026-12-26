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

use crate::{
    Error, ExactContent, ExactMedia, ExactMessage, ExactPart, ExactRecord, ExactSink,
    ExactTranscript, MediaBody, Transcript,
    exact::{content, lines::Rows},
    source::Selection,
    transcript::{self, Records},
};
use futures_util::future::BoxFuture;
use maka_agent_facts::{
    history_snapshot::{HistoricalRole, ImportedTurnOrdinal},
    import::{Content, Record, Source},
    input::MessageInput,
    model::{ModelPart, ModelToolCall, TextKind, ToolInput},
    tool_output::ToolOutput,
};
use maka_capabilities::filesystem::{
    OpenFile, PinnedFile, ReadDirectory, ReadError, ReadViewInput, Reader, Symlinks,
    entries::{Kind, ReadFile},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    io,
};

const CURRENT_VERSION: u64 = 4;

pub(crate) fn archived_ids(reader: &Reader<'_>) -> Result<Option<BTreeSet<String>>, Error> {
    #[derive(Deserialize)]
    struct Registry {
        global: Option<Global>,
    }
    #[derive(Deserialize)]
    struct Global {
        #[serde(default, rename = "archivedSessionIds")]
        archived: BTreeSet<String>,
    }
    let page = match reader.read(ReadViewInput {
        file: ReadFile {
            path: "storages/workspace.json".into(),
            offset: 0,
            limit: 16 * 1024 * 1024,
        },
        symlinks: Symlinks::Reject,
    }) {
        Ok(page) => page,
        Err(ReadError::Io(e)) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(Some(BTreeSet::new()));
        }
        Err(ReadError::Io(e))
            if matches!(
                e.kind(),
                io::ErrorKind::PermissionDenied | io::ErrorKind::UnexpectedEof
            ) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error.into()),
    };
    if page.next_offset.is_some() {
        return Ok(None);
    }
    let Ok(registry) = serde_json::from_slice::<Registry>(&page.bytes) else {
        return Ok(None);
    };
    Ok(Some(
        registry
            .global
            .map(|global| global.archived)
            .unwrap_or_default(),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Header {
    pub id: String,
    pub version: u64,
    pub cwd: Option<String>,
    delegation_depth: u64,
    origin: Option<String>,
}

impl Header {
    pub(crate) fn is_subagent(&self) -> bool {
        self.delegation_depth != 0 || self.origin.as_deref() == Some("subagent")
    }
}

fn generation(name: &str) -> Option<u64> {
    let stem = name
        .strip_suffix(".zstd")
        .unwrap_or(name)
        .strip_suffix(".jsonl")?;
    if stem == "session" {
        return Some(0);
    }
    let digits = stem.strip_prefix("session.v")?;
    if digits.starts_with('0') || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

pub(crate) fn sqlite_routed(reader: &Reader<'_>, base: &str, id: &str) -> Result<bool, Error> {
    let hash = hex::encode(Sha256::digest(id.as_bytes()));
    let path = if base.is_empty() {
        format!(".segments/{hash}.json")
    } else {
        format!("{base}/.segments/{hash}.json")
    };
    match reader.file_info(OpenFile {
        path,
        symlinks: Symlinks::Reject,
    }) {
        Ok(_) => Ok(true),
        Err(ReadError::Io(e)) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn latest(reader: &Reader<'_>, directory: &str) -> Result<Option<String>, Error> {
    let mut latest = None;
    let result = reader.visit_directory(directory, Symlinks::Reject, |item| {
        if matches!(item.kind, Kind::File)
            && let Some(version) = generation(&item.name)
        {
            let candidate = (version, item.name);
            if latest.as_ref().is_none_or(|previous| &candidate > previous) {
                latest = Some(candidate);
            }
        }
        Ok::<_, ReadError>(())
    });
    match result {
        Ok(()) => Ok(latest.map(|(_, name)| format!("{directory}/{name}"))),
        Err(ReadError::Io(e))
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound
                    | io::ErrorKind::PermissionDenied
                    | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(None)
        }
        Err(e) => Err(e.into()),
    }
}

fn session_segment(id: &str) -> String {
    let mut segment = String::with_capacity(id.len());
    for unit in id.encode_utf16() {
        if let Ok(b) = u8::try_from(unit)
            && (b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            && !matches!(id, "." | "..")
        {
            segment.push(char::from(b));
        } else {
            write!(segment, "~{unit:04X}").expect("writing to String");
        }
    }
    segment
}

pub(crate) fn log_version(path: &str, id: &str) -> Option<u64> {
    if id.len() > 1024 || transcript::identity(id).is_err() || path.contains('\\') {
        return None;
    }
    let (parent, leaf) = path.rsplit_once('/')?;
    let (project, session) = parent.rsplit_once('/')?;
    let project = project.strip_prefix("sessions/").unwrap_or(project);
    if matches!(project, "" | "." | "..") || project.contains('/') || session != session_segment(id)
    {
        return None;
    }
    generation(leaf).filter(|v| *v <= CURRENT_VERSION)
}

pub(crate) async fn validate_selection(
    dir: &ReadDirectory,
    selection: &Selection,
) -> Result<(), Error> {
    let path = &selection.path;
    let (parent, _) = path
        .rsplit_once('/')
        .ok_or(Error::Invalid("invalid DeepSeek Harness path"))?;
    let (base, expected_depth) = if dir.location().ends_with("sessions") {
        ("", 3)
    } else {
        ("sessions", 4)
    };
    if path.split('/').count() != expected_depth
        || log_version(path, &selection.session_id).is_none()
    {
        return Err(Error::Invalid("invalid DeepSeek Harness selection"));
    }
    let parent = parent.to_owned();
    let id = selection.session_id.clone();
    let current = dir
        .with_reader(move |reader| {
            if sqlite_routed(&reader, base, &id)? {
                return Err(Error::Invalid("DeepSeek Harness session moved to SQLite"));
            }
            latest(&reader, &parent)
        })
        .await??;
    if current.as_ref() != Some(path) {
        return Err(Error::Invalid("DeepSeek Harness generation has changed"));
    }
    Ok(())
}

fn blocks(message: &Value) -> &[Value] {
    message["content"].as_array().map_or(&[], Vec::as_slice)
}

fn attachment_name(block: &Value) -> &str {
    block["attachment"]["name"]
        .as_str()
        .and_then(|name| name.rsplit(['/', '\\']).next())
        .filter(|name| !name.is_empty() && !name.chars().any(char::is_control))
        .unwrap_or("attachment")
}

fn user_message(event: &Value, version: u64) -> Option<&Value> {
    let data = &event["data"];
    let message = match event["type"].as_str()? {
        "user/message" => data,
        "steering/message" if version == 0 => data.get("message").unwrap_or(data),
        _ => return None,
    };
    match message["source"]["kind"].as_str()? {
        "user" | "bot" | "user-question-reply" => Some(message),
        "im" if message["source"]["form"] == "relay" => Some(message),
        _ => None,
    }
}

fn user_prompt(data: &Value) -> Option<String> {
    blocks(data)
        .iter()
        .find_map(|block| match block["type"].as_str()? {
            "text" => block["text"]
                .as_str()
                .filter(|t| !t.trim().is_empty())
                .map(transcript::title),
            "image" | "file" => Some(format!("[{}]", attachment_name(block))),
            _ => None,
        })
}

#[derive(Default)]
pub(crate) struct Summary {
    pub title: Option<String>,
    pub cwd: Option<String>,
    pub has_user: bool,
}

impl Summary {
    pub fn observe<'a>(&mut self, event: &'a Value, version: u64) -> Option<&'a Value> {
        match event["type"].as_str()? {
            "session/title" => {
                if let Some(text) = event["data"]["title"]
                    .as_str()
                    .filter(|t| !t.trim().is_empty())
                {
                    self.title = Some(transcript::title(text));
                }
            }
            "workspace-root/change" => {
                self.cwd = event["data"]["cwd"].as_str().map(str::to_owned);
            }
            _ => {
                let data = user_message(event, version)?;
                let prompt = user_prompt(data)?;
                self.title.get_or_insert(prompt);
                self.has_user = true;
                return Some(data);
            }
        }
        None
    }
}

struct PendingCall {
    id: String,
    name: String,
    index: usize,
    started: bool,
}

#[derive(Default)]
struct Conversation {
    summary: Summary,
    turn: Option<ImportedTurnOrdinal>,
    turn_id: Option<String>,
    calls: BTreeMap<String, PendingCall>,
}

impl Conversation {
    fn close_interrupted(&mut self, messages: &mut Vec<ExactMessage>) {
        let mut pending = std::mem::take(&mut self.calls)
            .into_values()
            .collect::<Vec<_>>();
        pending.sort_unstable_by_key(|call| call.index);
        for call in pending {
            let text = if call.started {
                "TOOL_OUTCOME_UNKNOWN: The session was interrupted. The tool may have run, but its result was not recorded."
            } else {
                "TOOL_NOT_STARTED: The session was interrupted before the tool started."
            };
            messages.push(ExactMessage {
                reply_info: None,
                source_message_id: Some(format!("interrupted:{}", call.id)),
                source_turn_id: self.turn_id.clone(),
                turn_ordinal: self
                    .turn
                    .expect("a pending tool belongs to an assistant turn"),
                timestamp: None,
                role: HistoricalRole::Tool,
                parts: vec![ExactPart::ToolReturn {
                    call_id: call.id,
                    name: call.name,
                    output: ToolOutput::Text(text.into()),
                    is_error: true,
                    projection: vec![ExactContent::Text(text.into())],
                }],
                provider_metadata: json!({"type":"interrupted-tool-result"}),
            });
        }
    }

    fn project(
        &mut self,
        dir: Option<&ReadDirectory>,
        event: &Value,
        line: u64,
        version: u64,
    ) -> Result<Vec<ExactMessage>, Error> {
        let data = &event["data"];
        let kind = content::string(event, "type")?;
        let mut parts = Vec::new();
        let (role, message) = match kind {
            "turn/start" => {
                self.turn = Some(content::next_turn(self.turn)?);
                self.turn_id = data["turn"].as_u64().map(|turn| format!("turn:{turn}"));
                return Ok(vec![]);
            }
            "tool/call" => {
                if let Some(id) = data["callId"].as_str()
                    && let Some(call) = self.calls.get_mut(id)
                {
                    call.started = true;
                }
                return Ok(vec![]);
            }
            "user/message" | "steering/message" | "session/title" | "workspace-root/change" => {
                let Some(data) = self.summary.observe(event, version) else {
                    return Ok(vec![]);
                };
                let mut text = Vec::new();
                let mut media = Vec::new();
                for block in body(dir, data, false)? {
                    match block {
                        ExactContent::Text(value) => text.push(value),
                        ExactContent::Media(item) => media.push(item),
                    }
                }
                parts.push(ExactPart::Input {
                    content: MessageInput::from(text.join("\n")),
                    media,
                });
                (HistoricalRole::User, data)
            }
            "assistant/message" => {
                let message = message_body(data, version)?;
                for (index, block) in blocks(message).iter().enumerate() {
                    let part = match content::string(block, "type")? {
                        kind @ ("text" | "reasoning") => {
                            let text = content::string(block, "text")?;
                            if text.is_empty() {
                                continue;
                            }
                            content::text(text, kind == "reasoning", None)
                        }
                        "tool-call" => {
                            let original = content::string(block, "id")?;
                            let name = content::string(block, "name")?;
                            transcript::identity(original)?;
                            transcript::identity(name)?;
                            let id = format!("call:{line}:{index}");
                            if self
                                .calls
                                .insert(
                                    original.into(),
                                    PendingCall {
                                        id: id.clone(),
                                        name: name.into(),
                                        index,
                                        started: false,
                                    },
                                )
                                .is_some()
                            {
                                return Err(Error::Invalid(
                                    "overlapping DeepSeek Harness tool calls",
                                ));
                            }
                            ExactPart::Model {
                                part: ModelPart::ToolCall {
                                    call: ModelToolCall {
                                        id,
                                        name: name.into(),
                                        input: ToolInput::from_json(
                                            content::string(block, "arguments")?.into(),
                                        ),
                                        provider_options: None,
                                        provider_executed: false,
                                    },
                                },
                            }
                        }
                        _ => continue,
                    };
                    parts.push(part);
                }
                (HistoricalRole::Assistant, message)
            }
            "tool/result" if event["surfaceOp"]["op"] == "replace" => return Ok(vec![]),
            "tool/result" => {
                let message = message_body(data, version)?;
                let legacy = version == 0 && data.get("message").is_none();
                let results = if legacy || message["toolCallId"].is_string() {
                    std::slice::from_ref(message)
                } else {
                    blocks(message)
                };
                for (index, result) in results.iter().enumerate() {
                    let original =
                        content::string(result, if legacy { "callId" } else { "toolCallId" })?;
                    let (call_id, name) = self
                        .calls
                        .remove(original)
                        .map(|call| (call.id, call.name))
                        .unwrap_or_else(|| (format!("result:{line}:{index}"), "tool".into()));
                    let projection = body(dir, result, true)?;
                    let text = projection
                        .iter()
                        .filter_map(|part| match part {
                            ExactContent::Text(text) => Some(text.as_str()),
                            ExactContent::Media(_) => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    parts.push(ExactPart::ToolReturn {
                        call_id,
                        name,
                        output: ToolOutput::Text(text),
                        is_error: result["isError"].as_bool().unwrap_or(false),
                        projection,
                    });
                }
                (HistoricalRole::Tool, message)
            }
            "session" => return Err(Error::Invalid("multiple DeepSeek Harness headers")),
            _ => return Ok(vec![]),
        };
        if parts.is_empty() {
            return Ok(vec![]);
        }
        let turn = *self.turn.get_or_insert(ImportedTurnOrdinal(0));
        let fallback = format!("line:{line}");
        let id = content::source_id(message.get("id"))?.unwrap_or(&fallback);
        let turn_id = self.turn_id.get_or_insert_with(|| format!("line:{line}"));
        let timestamp = content::timestamp(event.get("time"), false)?;
        let metadata = json!({
            "type": kind,
            "seq": event["seq"].as_u64(),
            "model": message.get("source").or_else(|| message.get("provenance")).and_then(|source|source["model"].as_str())
        });
        Ok(vec![ExactMessage {
            reply_info: None,
            source_message_id: Some(id.into()),
            source_turn_id: Some(turn_id.clone()),
            turn_ordinal: turn,
            timestamp,
            role,
            parts,
            provider_metadata: metadata,
        }])
    }
}

fn message_body(data: &Value, version: u64) -> Result<&Value, Error> {
    let message = match data.get("message") {
        Some(message) => message,
        None if version == 0 => data,
        None => return Err(Error::Invalid("missing DeepSeek Harness message")),
    };
    if !message["content"].is_array() {
        return Err(Error::Invalid("missing DeepSeek Harness message content"));
    }
    Ok(message)
}

pub(crate) async fn read_exact(
    dir: &ReadDirectory,
    file: &PinnedFile,
    selection: &Selection,
    sink: &mut dyn ExactSink,
) -> Result<ExactTranscript, Error> {
    stream(Some(dir), file, selection, sink).await
}

async fn stream(
    dir: Option<&ReadDirectory>,
    file: &PinnedFile,
    selection: &Selection,
    sink: &mut dyn ExactSink,
) -> Result<ExactTranscript, Error> {
    let mut rows = Rows::open(file, crate::jsonl::Framing::Harness);
    let mut conversation = Conversation::default();
    let mut header = None;
    let mut next = rows.next().await;
    while let Some(row) = next {
        let mut messages = match (row.value, &header) {
            (Some(value), None) => {
                if value["type"] != "session" {
                    return Err(Error::Invalid("missing DeepSeek Harness header"));
                }
                let parsed: Header = serde_json::from_value(value)?;
                if parsed.id != selection.session_id
                    || parsed.is_subagent()
                    || log_version(&selection.path, &parsed.id) != Some(parsed.version)
                {
                    return Err(Error::Invalid(
                        "DeepSeek Harness header does not match selection",
                    ));
                }
                header = Some(parsed);
                vec![]
            }
            (Some(value), Some(parsed)) => {
                conversation.project(dir, &value, row.number, parsed.version)?
            }
            (None, _) => vec![],
        };
        next = rows.next().await;
        if let Some(header) = &header
            && !conversation.calls.is_empty()
            && next.as_ref().is_none_or(|next| {
                next.value.as_ref().is_some_and(|event| {
                    matches!(
                        event["type"].as_str(),
                        Some("turn/start" | "turn/end" | "step/end" | "assistant/message")
                    ) || user_message(event, header.version).is_some()
                })
            })
        {
            conversation.close_interrupted(&mut messages);
        }
        sink.record(ExactRecord {
            raw_record: row.raw_record,
            messages,
        })
        .await?;
    }
    let fingerprint = rows.finish().await?;
    let header = header
        .filter(|_| conversation.summary.has_user)
        .ok_or(Error::Invalid("no DeepSeek Harness user messages"))?;
    Ok(ExactTranscript {
        title: conversation
            .summary
            .title
            .unwrap_or_else(|| header.id.clone()),
        source: Source {
            adapter: "deepseek-harness".into(),
            session_id: header.id,
        },
        cwd: transcript::source_cwd(conversation.summary.cwd.or(header.cwd)),
        fingerprint,
    })
}

fn body(
    dir: Option<&ReadDirectory>,
    message: &Value,
    tool: bool,
) -> Result<Vec<ExactContent>, Error> {
    let mut parts = Vec::new();
    for block in blocks(message) {
        match block["type"].as_str() {
            Some("text") => parts.push(ExactContent::Text(
                content::string(block, "text")?.to_owned(),
            )),
            Some(kind @ ("image" | "file")) => {
                let name = attachment_name(block);
                if let Some(dir) = dir
                    && (!tool || kind == "image")
                    && let Some(item) = attachment(dir, &block["attachment"], name, kind)
                {
                    parts.push(ExactContent::Media(item));
                } else {
                    parts.push(ExactContent::Text(format!("[{name}]")));
                }
            }
            _ => {}
        }
    }
    Ok(parts)
}

fn attachment(
    dir: &ReadDirectory,
    reference: &Value,
    name: &str,
    kind: &str,
) -> Option<ExactMedia> {
    let hash = reference["attachmentId"]
        .as_str()
        .and_then(|s| s.strip_prefix("sha256:"))
        .filter(|hash| {
            hash.len() == 64
                && hash
                    .bytes()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        })?;
    let (area, mime_type) = if kind == "image" {
        let mime = reference["mediaType"]
            .as_str()
            .filter(|s| s.starts_with("image/"))?;
        ("objects", mime)
    } else {
        ("file-objects", "application/octet-stream")
    };
    Some(ExactMedia {
        name: name.to_owned(),
        mime_type: mime_type.to_owned(),
        detail: None,
        body: MediaBody::ContentAddressed(Box::new(crate::exact::ContentAddressedFile {
            directory: (!dir.location().ends_with("sessions")).then(|| dir.clone()),
            path: format!("attachments/v1/{area}/{}/{hash}", &hash[..2]),
            digest: format!("sha256:{hash}"),
            bytes: reference["bytes"].as_u64(),
        })),
    })
}

#[derive(Default)]
struct History(Records);

impl ExactSink for History {
    fn record(&mut self, record: ExactRecord) -> BoxFuture<'_, Result<(), Error>> {
        Box::pin(async move {
            for message in record.messages {
                for part in message.parts {
                    let content = match part {
                        ExactPart::Input { content, .. } => Content::User { text: content.text },
                        ExactPart::Model {
                            part:
                                ModelPart::Text {
                                    text, text_kind, ..
                                },
                        } => {
                            let body = text.chunks().collect::<String>();
                            let (text, thinking) = if text_kind == TextKind::Thinking {
                                (String::new(), Some(body))
                            } else {
                                (body, None)
                            };
                            Content::Assistant {
                                text,
                                thinking,
                                model: message.provider_metadata["model"]
                                    .as_str()
                                    .map(str::to_owned),
                            }
                        }
                        ExactPart::Model {
                            part: ModelPart::ToolCall { call },
                        } => Content::ToolCall {
                            call_id: call.id,
                            name: call.name,
                            input: Some(match call.input {
                                ToolInput::Json(value) => value,
                                ToolInput::InvalidJson { raw } => Value::String(raw),
                            }),
                        },
                        ExactPart::ToolReturn {
                            call_id,
                            output: ToolOutput::Text(text),
                            is_error,
                            ..
                        } => Content::ToolResult {
                            call_id,
                            output: Value::String(text),
                            is_error,
                        },
                        _ => {
                            return Err(Error::Invalid("unexpected DeepSeek Harness message part"));
                        }
                    };
                    self.0.push(Record {
                        source_message_id: message
                            .source_message_id
                            .clone()
                            .ok_or(Error::Invalid("missing message identity"))?,
                        source_turn_id: message
                            .source_turn_id
                            .clone()
                            .ok_or(Error::Invalid("missing turn identity"))?,
                        timestamp: message.timestamp,
                        content,
                    })?;
                }
            }
            Ok(())
        })
    }
}

pub(crate) async fn read(file: &PinnedFile, selection: &Selection) -> Result<Transcript, Error> {
    let mut history = History::default();
    let result = stream(None, file, selection, &mut history).await?;
    Ok(Transcript {
        source: result.source,
        cwd: result.cwd,
        title: result.title,
        fingerprint: result.fingerprint,
        records: history.0.finish()?,
    })
}
