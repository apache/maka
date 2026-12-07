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

use super::{DbResult, Error, session};
use crate::maka_server::{MakaServerLimits, wire::*};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;
use uuid::Uuid;

pub(in crate::maka_server) fn get_session_transcript(
    db: &Connection,
    root_id: RegisteredRootId,
    id: &str,
    source_online: bool,
    cursor: Option<MirrorTranscriptCursor>,
    limit: Option<u32>,
    limits: MakaServerLimits,
) -> DbResult<MirrorTranscript> {
    let root = root_id.as_str();
    let (session, last_synced_at_ms, revision) = db
        .query_row(
            "SELECT s.session_id,s.project_id,s.title,s.kind,s.activity,s.archived,
                    s.pending_approvals_count,s.updated_at_ms,r.last_synced_at_ms,s.history_revision
             FROM mirror_sessions s JOIN mirror_roots r USING(root_id)
             WHERE s.root_id=?1 AND s.session_id=?2",
            params![root, id],
            |row| Ok((session(row, 0)?, row.get(8)?, row.get::<_, String>(9)?)),
        )
        .optional()?
        .ok_or(Error::NotFound)?;
    let revision: Uuid = revision
        .parse()
        .map_err(|error: uuid::Error| Error::Internal(error.into()))?;
    let after = if let Some(cursor) = cursor {
        if cursor.revision != revision {
            return Err(Error::Conflict(
                "mirror transcript cursor expired; restart pagination",
            ));
        }
        i64::try_from(cursor.sequence)
            .map_err(|_| Error::Invalid("invalid transcript cursor sequence"))?
    } else {
        -1
    };
    let mut transcript = MirrorTranscript {
        entry: MirrorSessionEntry { root_id, session },
        messages: Vec::new(),
        next_cursor: None,
        pending_approvals: Vec::new(),
        read_only_mirror: true,
        source_online,
        last_synced_at_ms,
    };
    let root = transcript.entry.root_id.as_str();
    let byte_limit = limits.mirror_transcript_bytes.get();
    let mut page_bytes = json_len(&transcript)?;
    if page_bytes > byte_limit {
        return Err(Error::TooLarge(
            "mirror transcript metadata exceeds the page byte budget",
        ));
    }
    let mut approvals = db.prepare_cached(
        "SELECT request_id,summary,created_at_ms FROM mirror_approvals
         WHERE root_id=?1 AND session_id=?2 ORDER BY created_at_ms,request_id",
    )?;
    let approvals = approvals.query_map(params![root, id], |row| {
        Ok(MirrorApproval {
            request_id: row.get(0)?,
            summary: row.get(1)?,
            created_at_ms: row.get(2)?,
        })
    })?;
    for approval in approvals {
        let approval = approval?;
        page_bytes += json_len(&approval)? + usize::from(!transcript.pending_approvals.is_empty());
        if page_bytes > byte_limit {
            return Err(Error::TooLarge(
                "mirror transcript metadata exceeds the page byte budget",
            ));
        }
        transcript.pending_approvals.push(approval);
    }

    let row_limit = limits.mirror_transcript_rows.get();
    let message_limit = limit.unwrap_or(row_limit).clamp(1, row_limit) as usize;
    let mut statement = db.prepare_cached(
        "SELECT sequence,source_message_id,body_offset,role,body_text,created_at_ms
         FROM mirror_messages WHERE root_id=?1 AND session_id=?2 AND sequence>?3
         ORDER BY sequence LIMIT ?4",
    )?;
    let mut rows = statement.query(params![root, id, after, i64::from(row_limit) + 1])?;
    let mut next = rows.next()?;
    let has_messages = next.is_some();
    let mut remaining_rows = row_limit;
    'page: while let Some(row) = next {
        if remaining_rows == 0 || transcript.messages.len() == message_limit {
            break;
        }
        let mut message = message(row)?;
        let mut sequence = message.sequence;
        remaining_rows -= 1;
        loop {
            if message.body_text.len() > byte_limit - page_bytes {
                break 'page;
            }
            next = rows.next()?;
            let Some(row) = next else {
                break;
            };
            let offset: u64 = row.get(2)?;
            if offset == 0
                || offset != message.body_text.len() as u64
                || row.get::<_, String>(1)? != message.message_id
            {
                break;
            }
            if remaining_rows == 0 {
                break 'page;
            }
            message.body_text.push_str(&row.get::<_, String>(4)?);
            sequence = row.get(0)?;
            remaining_rows -= 1;
        }
        let next_cursor = next.map(|_| MirrorTranscriptCursor { revision, sequence });
        let updated_size =
            page_bytes + json_len(&message)? + usize::from(!transcript.messages.is_empty());
        // page_bytes includes the literal null used when there is no cursor.
        let cursor_bytes = next_cursor
            .as_ref()
            .map(json_len)
            .transpose()?
            .map_or(0, |bytes| bytes - 4);
        if updated_size + cursor_bytes > byte_limit {
            break;
        }
        page_bytes = updated_size;
        transcript.messages.push(message);
        transcript.next_cursor = next_cursor;
    }

    if has_messages && transcript.messages.is_empty() {
        return Err(Error::TooLarge(
            "mirror transcript message exceeds the page row or byte budget",
        ));
    }
    Ok(transcript)
}

fn message(row: &Row<'_>) -> rusqlite::Result<MirrorMessage> {
    Ok(MirrorMessage {
        sequence: row.get(0)?,
        message_id: row.get(1)?,
        role: row.get(3)?,
        body_text: row.get(4)?,
        created_at_ms: row.get(5)?,
    })
}

fn json_len(value: &impl Serialize) -> DbResult<usize> {
    Ok(serde_json::to_vec(value)?.len())
}
