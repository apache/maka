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

use super::{Publisher, Source, query};
use maka_agent_api::contract::HistoryPage;
use maka_agent_facts::{
    durable::RunOwner,
    history::HistoryRowAddress,
    room::{RoomAuthor, RoomPosition},
};
use maka_agent_ports::session::history::{Cursor, HistoryField, Position};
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
const PUSH_PARTS: usize = 8;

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

impl Publisher<'_> {
    pub(super) async fn history(
        &mut self,
        source: &Source<'_>,
        agent_client: &mut Option<Client>,
        session: &MirrorSession,
        old: Option<&mut HistoryState>,
    ) -> Result<HistoryUpdate, HostError> {
        let id = &session.session_id;
        match session.kind {
            MirrorSessionKind::Agent => {
                let old = match old {
                    Some(HistoryState::Agent(old)) => Some(old),
                    _ => None,
                };
                self.agent_history(source, agent_client, id, old).await
            }
            MirrorSessionKind::Room => {
                let old = match old {
                    Some(HistoryState::Room(old)) => Some(old),
                    _ => None,
                };
                self.room_history(source, id, old).await
            }
        }
    }

    async fn room_history(
        &mut self,
        source: &Source<'_>,
        id: &str,
        mut old: Option<&mut RoomHistory>,
    ) -> Result<HistoryUpdate, HostError> {
        let rooms = RoomStore::new(source.data.clone(), source.owner.clone());
        let (cut, rewritten) = source
            .data
            .query(RoomChange {
                owner: source.owner.clone(),
                session: id.to_owned(),
                previous: old.as_ref().map(|history| history.cut),
            })
            .await?;
        let through = cut.through;
        if let Some(history) = old
            .as_mut()
            .filter(|history| history.cut.through == through && !rewritten)
        {
            history.cut = cut;
            return Ok(HistoryUpdate::Unchanged);
        }
        let (mut count, mut tail) = old
            .filter(|_| !rewritten)
            .map_or((0, None), |history| (history.count, history.tail.clone()));
        let mut position =
            tail.clone()
                .map_or(RoomPosition::Start, |message_id| RoomPosition::After {
                    message_id,
                });
        loop {
            let page = rooms
                .page(id.to_owned(), Some(through), position, 8)
                .await?;
            if let Some(last) = page.items.last() {
                // Deleted messages still provide a Room cursor.
                tail = Some(last.id.clone());
            }
            let rows = page
                .items
                .into_iter()
                .filter(|message| message.deleted_at.is_none())
                .map(|message| {
                    let role = match message.author {
                        RoomAuthor::Human => "user",
                        RoomAuthor::Session { .. } | RoomAuthor::Remote { .. } => "assistant",
                    };
                    MirrorMessagePart {
                        message: MirrorMessage {
                            message_id: message.id,
                            sequence: 0,
                            role: role.to_owned(),
                            body_text: message.content.display_text.unwrap_or(message.content.text),
                            created_at_ms: Some(message.at),
                        },
                        offset: 0,
                    }
                });
            if !self
                .publish_history(source, id, &mut count, rows, page.after.is_none())
                .await?
            {
                return Ok(HistoryUpdate::Excluded);
            }
            let Some(message_id) = page.after else { break };
            position = RoomPosition::After { message_id };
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
    ) -> Result<HistoryUpdate, HostError> {
        let history = SessionHistory::new(source.data.clone(), source.owner.clone(), id.to_owned());
        let cut = history.capture().await?;
        if old.as_ref().is_some_and(|history| history.cut == cut) {
            return Ok(HistoryUpdate::Unchanged);
        }
        let prefix = if let Some(old) = old.as_ref().filter(|old| !old.checkpoints.is_empty()) {
            let earliest = source
                .data
                .query(AgentChange {
                    previous: old.cut.clone(),
                    through: cut.through_sequence,
                })
                .await?;
            earliest.and_then(|sequence| old.checkpoints.range(..sequence).next_back())
        } else {
            None
        };
        let keep = prefix.map(|(&sequence, _)| sequence);
        let mut count = prefix.map_or(0, |(_, point)| point.count);
        let mut position = prefix.map_or(Position::Start, |(_, point)| Position::After {
            cursor: point.cursor.clone(),
        });
        let mut checkpoints = BTreeMap::new();
        if agent_client.is_none() {
            *agent_client = Some(Client::connect_internal(source.socket, source.epoch).await?);
        }
        let published = async {
            loop {
                let client = agent_client
                    .as_ref()
                    .expect("internal mirror Agent client connected");
                let page: HistoryPage = query(
                    client,
                    "history",
                    json!({
                        "sessionId": id, "through": cut.through_sequence, "position": position,
                        "view": "text", "includeThinking": false,
                    }),
                )
                .await?;
                let HistoryPage::Ready { chunks, after, .. } = page else {
                    return Err("unexpected Agent history page".into());
                };
                let mut rows = Vec::with_capacity(chunks.len());
                let mut last = None;
                for chunk in chunks
                    .into_iter()
                    .filter(|chunk| chunk.field == HistoryField::Body)
                {
                    let message_id = match chunk.message_id {
                        Some(id) => id,
                        None => serde_json::to_string(&chunk.position)?,
                    };
                    let sequence = match &chunk.position {
                        HistoryRowAddress::Live { sequence, .. } => *sequence,
                        _ => 0,
                    };
                    let cursor = Cursor {
                        field: chunk.field,
                        position: chunk.position,
                        offset: chunk.offset + chunk.text.len() as u64,
                    };
                    rows.push(MirrorMessagePart {
                        message: MirrorMessage {
                            message_id,
                            sequence: 0,
                            role: role(chunk.role).to_owned(),
                            body_text: chunk.text,
                            created_at_ms: chunk.timestamp,
                        },
                        offset: chunk.offset,
                    });
                    last = Some((sequence, cursor));
                }
                if !self
                    .publish_history(source, id, &mut count, rows, after.is_none())
                    .await?
                {
                    return Ok(false);
                }
                if let Some((sequence, cursor)) = last {
                    checkpoints.insert(sequence, Checkpoint { cursor, count });
                }
                let Some(cursor) = after else { break };
                position = Position::After { cursor };
            }
            Ok::<_, HostError>(true)
        }
        .await;
        let published = match published {
            Ok(published) => published,
            Err(error) => {
                // Drop the shared internal client on query/push error so the next attempt reconnects cleanly.
                if let Some(mut client) = agent_client.take() {
                    let _ = client.close().await;
                }
                return Err(error);
            }
        };
        if !published {
            return Ok(HistoryUpdate::Excluded);
        }
        if let (Some(old), Some(sequence)) = (old, keep) {
            let mut prefix = std::mem::take(&mut old.checkpoints);
            prefix.split_off(&(sequence + 1));
            prefix.append(&mut checkpoints);
            checkpoints = prefix;
        }
        Ok(HistoryUpdate::Published(HistoryState::Agent(
            AgentHistory { cut, checkpoints },
        )))
    }

    async fn publish_history(
        &mut self,
        source: &Source<'_>,
        id: &str,
        count: &mut u64,
        rows: impl IntoIterator<Item = MirrorMessagePart>,
        final_page: bool,
    ) -> Result<bool, HostError> {
        let mut parts = rows.into_iter().flat_map(split_body).peekable();
        while final_page || parts.peek().is_some() {
            if !source.permits(id).await? {
                return Ok(false);
            }
            let messages = parts
                .by_ref()
                .take(PUSH_PARTS)
                .map(|mut part| {
                    *count += 1;
                    part.message.sequence = *count;
                    part
                })
                .collect();
            let last_batch = parts.peek().is_none();
            self.send(MirrorDelta {
                history: Some(MirrorHistory {
                    session_id: id.to_owned(),
                    messages,
                    truncate_after: (final_page && last_batch).then_some(*count),
                }),
                ..Default::default()
            })
            .await?;
            if last_batch {
                break;
            }
        }
        Ok(true)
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
            .query_row(
                "SELECT COALESCE((SELECT MAX(sequence) FROM agent_room_messages
                WHERE owner=?1 AND session=?2),0), revision
             FROM agent_rooms WHERE owner=?1 AND session=?2",
                params![owner, self.session],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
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
            if prefix.is_none() && self.previous.is_some_and(|old| sequence > old.through) {
                prefix = Some(digest.clone().finalize().into());
            }
            let body: Option<&str> = row
                .get_ref(1)?
                .as_str_or_null()
                .map_err(rusqlite::Error::from)?;
            digest.update(sequence.to_le_bytes());
            digest.update(body.map_or(0, |body| body.len() as u64 + 1).to_le_bytes());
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

struct AgentChange {
    previous: HistoryCut,
    through: u64,
}

impl Query for AgentChange {
    type Output = Option<u64>;

    fn execute(self, db: &Connection) -> Result<Self::Output, StoreError> {
        let previous = self.previous;
        let owner = serde_json::to_string(&previous.owner)?;
        let Some((namespace, prefix)) = db
            .query_row(
                "SELECT n.id,h.prefix_digest FROM agent_namespaces n
             JOIN agent_session_history h ON h.namespace_id=n.id AND h.sequence=?3
             WHERE n.owner=?1 AND n.session=?2",
                params![owner, previous.session, previous.through_sequence],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        maka_agent_state::session_history::decode_prefix_digest(row.get_ref(1)?)?,
                    ))
                },
            )
            .optional()?
        else {
            return Ok(None);
        };
        if prefix != previous.digest || self.through <= previous.through_sequence {
            return Ok(None);
        }
        // New facts can change the projection of their existing Run's earlier rows.
        // Historical adoptions replace the visible source tree and invalidate its addresses.
        let (earliest, replaced): (Option<u64>, bool) = db.query_row(
            "SELECT MIN(admission_sequence),COALESCE(MAX(historical),0) FROM agent_session_history
             WHERE namespace_id=?1 AND sequence>?2 AND sequence<=?3",
            params![namespace, previous.through_sequence, self.through],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok(earliest.filter(|_| !replaced))
    }
}

fn role(role: maka_agent_ports::session::history::Role) -> &'static str {
    use maka_agent_ports::session::history::Role::*;
    match role {
        System => "system",
        Context => "context",
        Tool => "tool",
        Compaction => "compaction",
        Failure => "failure",
        User => "user",
        Assistant => "assistant",
        ToolCall => "tool_call",
        ToolResult => "tool_result",
    }
}
