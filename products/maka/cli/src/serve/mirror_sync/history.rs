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

use super::{Publisher, Source, SyncStepError, query_step};
use maka_agent_api::contract::{HistoryChunk, HistoryPage};
use maka_agent_facts::{
    durable::RunOwner,
    history::HistoryRowAddress,
    room::{RoomAuthor, RoomPosition},
    tool_call::ToolSettlement,
};
use maka_agent_ports::session::history::{Cursor, HistoryField, Position, Role};
use maka_agent_state::{
    room::RoomStore,
    session_history::{HistoryCut, SessionHistory},
};
use maka_event_log::{StoreError, connection::Query};
use maka_host_runtime::{HostError, application::host::Client};
use maka_remote_transport::maka_server::{
    MirrorDelta, MirrorHistory, MirrorMessage, MirrorMessagePart, MirrorSession, MirrorSessionKind,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

const BODY_PART_BYTES: usize = 64 * 1024;
const PUSH_PARTS: usize = 512;
const PUSH_BODY_BYTES: usize = 1024 * 1024;
const PUSH_WIRE_BUDGET_BYTES: usize = 3 * 1024 * 1024;
const MIRROR_AGENT_PROJECTION_VERSION: u32 = 3;
const MIRROR_ROOM_PROJECTION_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "state",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub(super) enum HistoryState {
    Agent(AgentHistory),
    Room(RoomHistory),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct AgentHistory {
    pub(super) cut: HistoryCut,
    pub(super) checkpoints: BTreeMap<u64, Checkpoint>,
}

impl AgentHistory {
    /// Retains at most the two newest anchors when loading oversized legacy checkpoints.
    pub(super) fn trim_to_anchors(&mut self) -> bool {
        if self.checkpoints.len() <= 2 {
            return false;
        }
        let keep: Vec<(u64, Checkpoint)> = self
            .checkpoints
            .iter()
            .rev()
            .take(2)
            .map(|(&seq, cp)| (seq, cp.clone()))
            .collect();
        self.checkpoints = keep.into_iter().collect();
        true
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Checkpoint {
    pub(super) cursor: Cursor,
    pub(super) count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RoomHistory {
    pub(super) cut: RoomCut,
    pub(super) tail: Option<String>,
    pub(super) count: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RoomCut {
    pub(super) through: u64,
    pub(super) revision: u64,
    pub(super) amendments: [u8; 32],
}

pub(super) enum HistoryUpdate {
    Unchanged,
    Published(HistoryState),
    Excluded,
}

struct HistoryBatcher<'a, 'b> {
    publisher: &'a mut Publisher<'b>,
    source: &'a Source<'a>,
    session_id: &'a str,
    pending: Vec<MirrorMessagePart>,
    pending_body_bytes: usize,
    pending_wire_bytes: usize,
}

impl<'a, 'b> HistoryBatcher<'a, 'b> {
    fn new(publisher: &'a mut Publisher<'b>, source: &'a Source<'a>, session_id: &'a str) -> Self {
        Self {
            publisher,
            source,
            session_id,
            pending: Vec::new(),
            pending_body_bytes: 0,
            pending_wire_bytes: 0,
        }
    }

    async fn push(
        &mut self,
        part: MirrorMessagePart,
        count: &mut u64,
    ) -> Result<bool, SyncStepError> {
        for mut sub in split_body(part) {
            let sub_body = sub.message.body_text.len();
            let sub_wire = part_json_bytes(&sub);
            if !self.pending.is_empty()
                && (self.pending.len() >= PUSH_PARTS
                    || self.pending_body_bytes.saturating_add(sub_body) > PUSH_BODY_BYTES
                    || self.pending_wire_bytes.saturating_add(sub_wire) > PUSH_WIRE_BUDGET_BYTES)
                && !self.flush(None, None).await?
            {
                return Ok(false);
            }
            *count += 1;
            sub.message.sequence = *count;
            self.pending_body_bytes = self.pending_body_bytes.saturating_add(sub_body);
            self.pending_wire_bytes = self.pending_wire_bytes.saturating_add(sub_wire);
            self.pending.push(sub);
        }
        Ok(true)
    }

    async fn finish(
        mut self,
        count: u64,
        source_digest: Option<String>,
    ) -> Result<bool, SyncStepError> {
        let digest = self
            .publisher
            .supports_history_digests
            .then_some(source_digest)
            .flatten();
        self.flush(Some(count), digest).await
    }

    async fn flush(
        &mut self,
        truncate_after: Option<u64>,
        source_digest: Option<String>,
    ) -> Result<bool, SyncStepError> {
        if !self
            .source
            .permits(self.session_id)
            .await
            .map_err(SyncStepError::Transport)?
        {
            return Ok(false);
        }
        let messages = std::mem::take(&mut self.pending);
        self.pending_body_bytes = 0;
        self.pending_wire_bytes = 0;
        self.publisher
            .send(MirrorDelta {
                history: Some(MirrorHistory {
                    session_id: self.session_id.to_owned(),
                    messages,
                    truncate_after,
                    source_digest,
                }),
                ..Default::default()
            })
            .await
            .map_err(SyncStepError::Transport)?;
        Ok(true)
    }
}

fn json_str_bytes(value: &str) -> usize {
    let mut bytes = 2; // surrounding quotes
    for byte in value.bytes() {
        bytes += match byte {
            b'"' | b'\\' | b'\n' | b'\r' | b'\t' | 0x08 | 0x0c => 2,
            0x00..=0x1f => 6,
            _ => 1,
        };
    }
    bytes
}

fn part_json_bytes(part: &MirrorMessagePart) -> usize {
    // Fixed overhead covers JSON keys, sequence/offset/timestamp integers, and role string.
    160 + json_str_bytes(&part.message.message_id) + json_str_bytes(&part.message.body_text)
}

fn build_anchors(
    before_latest_run: Option<(u64, Checkpoint)>,
    tail: Option<(u64, Checkpoint)>,
) -> BTreeMap<u64, Checkpoint> {
    let mut checkpoints = BTreeMap::new();
    if let Some((seq, cp)) = before_latest_run {
        checkpoints.insert(seq, cp);
    }
    if let Some((seq, cp)) = tail {
        checkpoints.insert(seq, cp);
    }
    checkpoints
}

impl Publisher<'_> {
    pub(super) async fn history(
        &mut self,
        source: &Source<'_>,
        agent_client: &mut Option<Client>,
        session: &MirrorSession,
        old: Option<&mut HistoryState>,
        remote_digest: Option<&str>,
    ) -> Result<HistoryUpdate, SyncStepError> {
        let id = &session.session_id;
        match session.kind {
            MirrorSessionKind::Agent => {
                let old = match old {
                    Some(HistoryState::Agent(old)) => Some(old),
                    _ => None,
                };
                self.agent_history(source, agent_client, id, old, remote_digest)
                    .await
            }
            MirrorSessionKind::Room => {
                let old = match old {
                    Some(HistoryState::Room(old)) => Some(old),
                    _ => None,
                };
                self.room_history(source, id, old, remote_digest).await
            }
        }
    }

    async fn room_history(
        &mut self,
        source: &Source<'_>,
        id: &str,
        mut old: Option<&mut RoomHistory>,
        remote_digest: Option<&str>,
    ) -> Result<HistoryUpdate, SyncStepError> {
        let rooms = RoomStore::new(source.data.clone(), source.owner.clone());
        let (cut, rewritten) = source
            .data
            .query(RoomChange {
                owner: source.owner.clone(),
                session: id.to_owned(),
                previous: old.as_ref().map(|history| history.cut),
            })
            .await
            .map_err(|error| SyncStepError::Session(error.into()))?;
        let through = cut.through;
        if let Some(history) = old
            .as_mut()
            .filter(|history| history.cut.through == through && !rewritten)
        {
            history.cut = cut;
            return Ok(HistoryUpdate::Unchanged);
        }
        let digest = room_source_digest(id, &cut);
        if old.is_none() && remote_digest == Some(digest.as_str()) {
            return Ok(HistoryUpdate::Published(HistoryState::Room(RoomHistory {
                cut,
                tail: None,
                count: 0,
            })));
        }
        let (mut count, mut tail) = old
            .filter(|_| !rewritten)
            .map_or((0, None), |history| (history.count, history.tail.clone()));
        let mut position =
            tail.clone()
                .map_or(RoomPosition::Start, |message_id| RoomPosition::After {
                    message_id,
                });
        let mut batcher = HistoryBatcher::new(self, source, id);
        loop {
            let page = rooms
                .page(id.to_owned(), Some(through), position, 64)
                .await
                .map_err(|error| SyncStepError::Session(error.into()))?;
            if let Some(last) = page.items.last() {
                // Deleted messages still provide a Room cursor.
                tail = Some(last.id.clone());
            }
            for message in page
                .items
                .into_iter()
                .filter(|message| message.deleted_at.is_none())
            {
                let role = match message.author {
                    RoomAuthor::Human
                    | RoomAuthor::RemoteHuman { .. }
                    | RoomAuthor::GuestHuman { .. } => "user",
                    RoomAuthor::Session { .. }
                    | RoomAuthor::Remote { .. }
                    | RoomAuthor::GuestAgent { .. }
                    | RoomAuthor::Scheduled => "assistant",
                };
                let part = MirrorMessagePart {
                    message: MirrorMessage {
                        message_id: message.id,
                        sequence: 0,
                        role: role.to_owned(),
                        body_text: message.content.display_text.unwrap_or(message.content.text),
                        created_at_ms: Some(message.at),
                    },
                    offset: 0,
                };
                if !batcher.push(part, &mut count).await? {
                    return Ok(HistoryUpdate::Excluded);
                }
            }
            let Some(message_id) = page.after else { break };
            position = RoomPosition::After { message_id };
        }
        if !batcher.finish(count, Some(digest)).await? {
            return Ok(HistoryUpdate::Excluded);
        }
        Ok(HistoryUpdate::Published(HistoryState::Room(RoomHistory {
            cut,
            tail,
            count,
        })))
    }

    async fn agent_history(
        &mut self,
        source: &Source<'_>,
        agent_client: &mut Option<Client>,
        id: &str,
        old: Option<&mut AgentHistory>,
        remote_digest: Option<&str>,
    ) -> Result<HistoryUpdate, SyncStepError> {
        let history = SessionHistory::new(source.data.clone(), source.owner.clone(), id.to_owned());
        let cut = history
            .capture()
            .await
            .map_err(|error| SyncStepError::Session(error.into()))?;
        if old.as_ref().is_some_and(|history| history.cut == cut) {
            return Ok(HistoryUpdate::Unchanged);
        }
        let digest = agent_source_digest(id, &cut).map_err(SyncStepError::Session)?;
        if old.is_none() && remote_digest == Some(digest.as_str()) {
            return Ok(HistoryUpdate::Published(HistoryState::Agent(
                AgentHistory {
                    cut,
                    checkpoints: BTreeMap::new(),
                },
            )));
        }
        let plan = source
            .data
            .query(AgentSyncPlan {
                owner: source.owner.clone(),
                session: id.to_owned(),
                through: cut.through_sequence,
                previous: old
                    .as_ref()
                    .filter(|old| !old.checkpoints.is_empty())
                    .map(|old| old.cut.clone()),
            })
            .await
            .map_err(|error| SyncStepError::Session(error.into()))?;
        let prefix = old.as_ref().and_then(|old| {
            plan.earliest
                .and_then(|sequence| old.checkpoints.range(..sequence).next_back())
                .map(|(&sequence, point)| (sequence, point.clone()))
        });
        let keep = prefix.as_ref().map(|(sequence, _)| *sequence);
        let mut count = prefix.as_ref().map_or(0, |(_, point)| point.count);
        let mut position = prefix
            .as_ref()
            .map_or(Position::Start, |(_, point)| Position::After {
                cursor: point.cursor.clone(),
            });
        let mut before_latest_run = match (plan.latest_run, keep, old.as_ref()) {
            (Some(run_seq), Some(keep_seq), Some(old)) => old
                .checkpoints
                .range(..=keep_seq.min(run_seq.saturating_sub(1)))
                .next_back()
                .filter(|&(&seq, _)| seq < run_seq)
                .map(|(&seq, cp)| (seq, cp.clone())),
            _ => None,
        };
        let mut tail = prefix;
        if agent_client.is_none() {
            *agent_client = Some(
                Client::connect_internal(source.socket, source.epoch)
                    .await
                    .map_err(|err| SyncStepError::Transport(err.into()))?,
            );
        }
        let published = async {
            let mut batcher = HistoryBatcher::new(self, source, id);
            loop {
                let client = agent_client
                    .as_ref()
                    .expect("internal mirror Agent client connected");
                let page: HistoryPage = query_step(
                    client,
                    "history",
                    json!({
                        "sessionId": id, "through": cut.through_sequence, "position": position,
                        "view": "conversation", "includeThinking": false,
                    }),
                )
                .await?;
                let HistoryPage::Ready { chunks, after, .. } = page else {
                    return Err(SyncStepError::Session(
                        "unexpected Agent history page".into(),
                    ));
                };
                for chunk in chunks
                    .into_iter()
                    .filter(|chunk| chunk.field == HistoryField::Body)
                {
                    let message_id = match chunk.message_id.clone() {
                        Some(id) => id,
                        None => serde_json::to_string(&chunk.position)
                            .map_err(|error| SyncStepError::Session(error.into()))?,
                    };
                    let sequence = match &chunk.position {
                        HistoryRowAddress::Live { sequence, .. } => *sequence,
                        _ => 0,
                    };
                    let cursor = Cursor {
                        field: chunk.field,
                        position: chunk.position.clone(),
                        offset: chunk.offset + chunk.text.len() as u64,
                    };
                    let body_text = mirror_body_text(&chunk);
                    let part = MirrorMessagePart {
                        message: MirrorMessage {
                            message_id,
                            sequence: 0,
                            role: role(chunk.role).to_owned(),
                            body_text,
                            created_at_ms: chunk.timestamp,
                        },
                        offset: chunk.offset,
                    };
                    if !batcher.push(part, &mut count).await? {
                        return Ok(false);
                    }
                    let point = Checkpoint { cursor, count };
                    if plan.latest_run.is_some_and(|run_seq| sequence < run_seq) {
                        before_latest_run = Some((sequence, point.clone()));
                    }
                    tail = Some((sequence, point));
                }
                let Some(cursor) = after else { break };
                position = Position::After { cursor };
            }
            batcher.finish(count, Some(digest)).await
        }
        .await;
        let published = match published {
            Ok(published) => published,
            Err(error) => {
                if matches!(error, SyncStepError::Transport(_))
                    && let Some(mut client) = agent_client.take()
                {
                    let _ = client.close().await;
                }
                return Err(error);
            }
        };
        if !published {
            return Ok(HistoryUpdate::Excluded);
        }
        let checkpoints = build_anchors(before_latest_run, tail);
        Ok(HistoryUpdate::Published(HistoryState::Agent(
            AgentHistory { cut, checkpoints },
        )))
    }
}

fn split_body(mut part: MirrorMessagePart) -> Vec<MirrorMessagePart> {
    if part.message.body_text.len() <= BODY_PART_BYTES {
        return vec![part];
    }
    let body = std::mem::take(&mut part.message.body_text);
    let mut parts = Vec::new();
    let mut offset = 0;
    while offset < body.len() {
        let end = body.floor_char_boundary((offset + BODY_PART_BYTES).min(body.len()));
        parts.push(MirrorMessagePart {
            message: MirrorMessage {
                message_id: part.message.message_id.clone(),
                sequence: 0,
                role: part.message.role.clone(),
                body_text: body[offset..end].to_owned(),
                created_at_ms: part.message.created_at_ms,
            },
            offset: part.offset + offset as u64,
        });
        offset = end;
    }
    parts
}

struct RoomChange {
    owner: RunOwner,
    session: String,
    previous: Option<RoomCut>,
}

impl Query for RoomChange {
    type Output = (RoomCut, bool);

    fn execute(self, db: &Connection) -> Result<Self::Output, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        let (through, revision) = db
            .prepare_cached(
                "SELECT COALESCE((SELECT MAX(sequence) FROM agent_room_messages
                WHERE owner=?1 AND session=?2),0), revision
             FROM agent_rooms WHERE owner=?1 AND session=?2",
            )?
            .query_row(params![owner, self.session], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()?
            .ok_or(StoreError::SessionNotFound)?;
        if let Some(old) = self
            .previous
            .filter(|old| old.revision == revision && old.through <= through)
        {
            return Ok((RoomCut { through, ..old }, false));
        }

        // The Room revision also tracks topic, roster and reply changes. Hash only edited
        // bodies and tombstones, freezing the old prefix separately from newly appended rows.
        let mut statement = db.prepare_cached(
            "SELECT sequence, CASE WHEN deleted_at IS NULL THEN body_json END
             FROM agent_room_messages WHERE owner=?1 AND session=?2
               AND (edited_at IS NOT NULL OR deleted_at IS NOT NULL) ORDER BY sequence",
        )?;
        let mut rows = statement.query(params![owner, self.session])?;
        let mut digest = Sha256::new();
        let mut prefix = None;
        while let Some(row) = rows.next()? {
            let sequence: u64 = row.get(0)?;
            if self
                .previous
                .is_some_and(|old| prefix.is_none() && sequence > old.through)
            {
                prefix = Some(digest.clone().finalize().into());
            }
            let body: Option<String> = row.get(1)?;
            digest.update(sequence.to_le_bytes());
            digest.update(
                body.as_ref()
                    .map_or(0, |body| body.len() as u64 + 1)
                    .to_le_bytes(),
            );
            if let Some(body) = body {
                digest.update(body.as_bytes());
            }
        }
        let amendments = digest.finalize().into();
        let rewritten = self.previous.is_some_and(|old| {
            old.through > through || old.amendments != prefix.unwrap_or(amendments)
        });
        Ok((
            RoomCut {
                through,
                revision,
                amendments,
            },
            rewritten,
        ))
    }
}

struct AgentSyncPlan {
    owner: RunOwner,
    session: String,
    through: u64,
    previous: Option<HistoryCut>,
}

struct AgentSyncPlanResult {
    earliest: Option<u64>,
    latest_run: Option<u64>,
}

impl Query for AgentSyncPlan {
    type Output = AgentSyncPlanResult;

    fn execute(self, db: &Connection) -> Result<Self::Output, StoreError> {
        let owner = serde_json::to_string(&self.owner)?;
        let Some(namespace): Option<i64> = db
            .query_row(
                "SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2",
                params![owner, self.session],
                |row| row.get(0),
            )
            .optional()?
        else {
            return Ok(AgentSyncPlanResult {
                earliest: None,
                latest_run: None,
            });
        };
        // Repeats the partial index predicate from 0090_normalize_runtime_storage.sql so SQLite
        // can satisfy INDEXED BY agent_session_history_kind.
        let latest_run: Option<u64> = db
            .prepare_cached(
                "SELECT sequence FROM agent_session_history INDEXED BY agent_session_history_kind
                 WHERE namespace_id=?1 AND kind='run_admitted'
                   AND kind NOT IN ('cell','external_task_observed','external_effect')
                   AND sequence<=?2
                 ORDER BY sequence DESC LIMIT 1",
            )?
            .query_row(params![namespace, self.through], |row| row.get(0))
            .optional()?;

        let earliest = match self.previous {
            Some(previous) if self.through > previous.through_sequence => {
                let prefix = db
                    .query_row(
                        "SELECT prefix_digest FROM agent_session_history
                         WHERE namespace_id=?1 AND sequence=?2",
                        params![namespace, previous.through_sequence],
                        |row| {
                            maka_agent_state::session_history::decode_prefix_digest(row.get_ref(0)?)
                        },
                    )
                    .optional()?;
                if prefix.as_ref() == Some(&previous.digest) {
                    // New facts can change the projection of their existing Run's earlier rows.
                    // Historical adoptions replace the visible source tree and invalidate its addresses.
                    let (earliest, replaced): (Option<u64>, bool) = db.query_row(
                        "SELECT MIN(admission_sequence),COALESCE(MAX(historical),0)
                         FROM agent_session_history
                         WHERE namespace_id=?1 AND sequence>?2 AND sequence<=?3",
                        params![namespace, previous.through_sequence, self.through],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )?;
                    earliest.filter(|_| !replaced)
                } else {
                    None
                }
            }
            _ => None,
        };
        Ok(AgentSyncPlanResult {
            earliest,
            latest_run,
        })
    }
}

fn mirror_body_text(chunk: &HistoryChunk) -> String {
    if chunk.role == Role::Compaction {
        return match chunk.compaction.as_ref() {
            Some(compaction) if compaction.duration_ms > 0 => format!(
                "Compacted conversation ({:.1}s)",
                compaction.duration_ms as f64 / 1000.0
            ),
            _ => "Compacted conversation".to_owned(),
        };
    }
    let tool = chunk.tool.as_ref();
    let own_call = tool
        .and_then(|tool| tool.call.as_ref())
        .filter(|call| call.position == chunk.position);
    let own_result = tool
        .and_then(|tool| tool.result.as_ref())
        .filter(|result| result.position == chunk.position);

    if chunk.role == Role::ToolCall || (chunk.text.is_empty() && own_call.is_some()) {
        if let Some(call) = own_call.or_else(|| tool.and_then(|tool| tool.call.as_ref())) {
            if let Some(title) = call
                .title
                .as_deref()
                .map(|title| title.fallback.trim())
                .filter(|title| !title.is_empty())
            {
                return format!("{}: {title}", call.name);
            }
            return call.name.clone();
        }
        return "Tool call".to_owned();
    }

    if chunk.role == Role::ToolResult || (chunk.text.is_empty() && own_result.is_some()) {
        let name = tool
            .and_then(|tool| tool.call.as_ref())
            .map(|call| call.name.as_str())
            .filter(|name| !name.is_empty());
        let Some(result) = own_result else {
            return match name {
                Some(name) => format!("{name} (in progress)"),
                None => "Tool progress".to_owned(),
            };
        };
        let outcome = if result.is_error {
            match result.settlement {
                Some(ToolSettlement::Rejected) => "rejected",
                Some(ToolSettlement::Unknown) => "outcome unknown",
                _ => "failed",
            }
        } else {
            match result.settlement {
                Some(ToolSettlement::Rejected) => "rejected",
                Some(ToolSettlement::Unknown) => "outcome unknown",
                Some(ToolSettlement::Failed) => "failed",
                Some(ToolSettlement::Returned) | None => "completed",
            }
        };
        return match name {
            Some(name) => format!("{name} ({outcome})"),
            None => format!("Tool result ({outcome})"),
        };
    }

    chunk.text.clone()
}

fn role(role: Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::Context => "context",
        Role::Tool => "tool",
        Role::Compaction => "compaction",
        Role::Failure => "failure",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::ToolCall => "tool_call",
        Role::ToolResult => "tool_result",
    }
}

fn hex_digest(bytes: [u8; 32]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(64);
    for byte in bytes {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

pub(super) fn agent_source_digest(session_id: &str, cut: &HistoryCut) -> Result<String, HostError> {
    let owner = serde_json::to_string(&cut.owner)?;
    let mut hasher = Sha256::new();
    hasher.update(b"agent\0");
    hasher.update(MIRROR_AGENT_PROJECTION_VERSION.to_le_bytes());
    hasher.update((session_id.len() as u64).to_le_bytes());
    hasher.update(session_id.as_bytes());
    hasher.update((owner.len() as u64).to_le_bytes());
    hasher.update(owner.as_bytes());
    hasher.update(cut.through_sequence.to_le_bytes());
    hasher.update((cut.digest.len() as u64).to_le_bytes());
    hasher.update(cut.digest.as_bytes());
    Ok(hex_digest(hasher.finalize().into()))
}

fn room_source_digest(session_id: &str, cut: &RoomCut) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"room\0");
    hasher.update(MIRROR_ROOM_PROJECTION_VERSION.to_le_bytes());
    hasher.update((session_id.len() as u64).to_le_bytes());
    hasher.update(session_id.as_bytes());
    hasher.update(cut.through.to_le_bytes());
    hasher.update(cut.amendments);
    hex_digest(hasher.finalize().into())
}
