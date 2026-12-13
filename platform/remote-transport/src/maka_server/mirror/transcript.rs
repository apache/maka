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
    DbResult, Error,
    blocks::{StoredPart, decode_block},
    session,
};
use crate::maka_server::{MakaServerLimits, wire::*};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::collections::VecDeque;
use uuid::Uuid;

pub(super) const TRANSCRIPT_BLOCKS_SQL: &str = "SELECT encoding, logical_bytes, payload
         FROM mirror_message_blocks
         WHERE session_row_id=?1 AND last_seq>?2
         ORDER BY last_seq";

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
    let (session_row_id, session, last_synced_at_ms, revision) = db
        .query_row(
            "SELECT s.id,s.session_id,s.project_id,s.title,s.kind,s.activity,s.archived,
                    s.pending_approvals_count,s.updated_at_ms,r.last_synced_at_ms,s.history_revision
             FROM mirror_sessions s JOIN mirror_roots r USING(root_id)
             WHERE s.root_id=?1 AND s.session_id=?2",
            params![root, id],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    session(row, 1)?,
                    row.get(9)?,
                    row.get::<_, String>(10)?,
                ))
            },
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
    let mut block_stmt = db.prepare_cached(TRANSCRIPT_BLOCKS_SQL)?;
    let mut block_rows = block_stmt.query(params![session_row_id, after])?;
    let mut buffered = VecDeque::<StoredPart>::new();
    let after_u64 = if after < 0 { None } else { Some(after as u64) };

    let has_messages = peek_part(&mut buffered, &mut block_rows, after_u64)?.is_some();
    let mut remaining_rows = row_limit;
    'page: while remaining_rows > 0 && transcript.messages.len() < message_limit {
        let Some(first) = pop_part(&mut buffered, &mut block_rows, after_u64)? else {
            break;
        };
        let source_id = first.source_message_id().to_owned();
        let base_offset = first.body_offset();
        let mut sequence = first.sequence();
        let mut message = first.into_mirror_message();
        if base_offset > 0 {
            message.message_id = format!("{source_id}#{base_offset}");
        }
        let comma = usize::from(!transcript.messages.is_empty());
        let mut message_bytes = json_len(&message)?;
        remaining_rows -= 1;

        if page_bytes + comma + message_bytes > byte_limit {
            break 'page;
        }
        let mut safe_split =
            (page_bytes + comma + message_bytes + cursor_extra_bytes(revision, sequence)?
                <= byte_limit)
                .then_some((message.body_text.len(), sequence));

        let mut split_mid_message = false;
        while let Some(part) = peek_part(&mut buffered, &mut block_rows, after_u64)? {
            let expected_offset = base_offset + message.body_text.len() as u64;
            if part.body_offset() == 0
                || part.body_offset() != expected_offset
                || part.source_message_id() != source_id
            {
                break;
            }
            if remaining_rows == 0 {
                if !transcript.messages.is_empty() {
                    break 'page;
                }
                split_mid_message = true;
                break;
            }
            let added_bytes = json_str_content_len(part.body_text())?;
            let candidate_bytes = message_bytes + added_bytes;
            if page_bytes + comma + candidate_bytes > byte_limit {
                if !transcript.messages.is_empty() {
                    break 'page;
                }
                split_mid_message = true;
                break;
            }
            let part = buffered.pop_front().expect("peeked part present");
            message.body_text.push_str(part.body_text());
            message_bytes = candidate_bytes;
            sequence = part.sequence();
            remaining_rows -= 1;
            if page_bytes + comma + message_bytes + cursor_extra_bytes(revision, sequence)?
                <= byte_limit
            {
                safe_split = Some((message.body_text.len(), sequence));
            }
        }

        let has_more = peek_part(&mut buffered, &mut block_rows, after_u64)?.is_some();
        if !has_more {
            transcript.messages.push(message);
            transcript.next_cursor = None;
            break 'page;
        }
        if page_bytes + comma + message_bytes + cursor_extra_bytes(revision, sequence)?
            <= byte_limit
        {
            page_bytes += comma + message_bytes;
            transcript.messages.push(message);
            transcript.next_cursor = Some(MirrorTranscriptCursor { revision, sequence });
            if split_mid_message {
                break 'page;
            }
            continue;
        }
        if !transcript.messages.is_empty() {
            break 'page;
        }
        let Some((safe_len, safe_seq)) = safe_split else {
            break 'page;
        };
        message.body_text.truncate(safe_len);
        transcript.messages.push(message);
        transcript.next_cursor = Some(MirrorTranscriptCursor {
            revision,
            sequence: safe_seq,
        });
        break 'page;
    }

    if has_messages && transcript.messages.is_empty() {
        return Err(Error::TooLarge(
            "mirror transcript message exceeds the page row or byte budget",
        ));
    }
    Ok(transcript)
}

fn fill_buffer(
    buffered: &mut VecDeque<StoredPart>,
    block_rows: &mut rusqlite::Rows<'_>,
    after_u64: Option<u64>,
) -> DbResult<()> {
    while buffered.is_empty() {
        let Some(row) = block_rows.next()? else {
            break;
        };
        let encoding: i64 = row.get(0)?;
        let logical_bytes: Option<i64> = row.get(1)?;
        let payload: Vec<u8> = row.get(2)?;
        for part in decode_block(payload, encoding, logical_bytes)? {
            if after_u64.is_none_or(|cut| part.sequence() > cut) {
                buffered.push_back(part);
            }
        }
    }
    Ok(())
}

fn peek_part<'a>(
    buffered: &'a mut VecDeque<StoredPart>,
    block_rows: &mut rusqlite::Rows<'_>,
    after_u64: Option<u64>,
) -> DbResult<Option<&'a StoredPart>> {
    fill_buffer(buffered, block_rows, after_u64)?;
    Ok(buffered.front())
}

fn pop_part(
    buffered: &mut VecDeque<StoredPart>,
    block_rows: &mut rusqlite::Rows<'_>,
    after_u64: Option<u64>,
) -> DbResult<Option<StoredPart>> {
    fill_buffer(buffered, block_rows, after_u64)?;
    Ok(buffered.pop_front())
}

fn json_len(value: &impl Serialize) -> DbResult<usize> {
    Ok(serde_json::to_vec(value)?.len())
}

fn json_str_content_len(value: &str) -> DbResult<usize> {
    Ok(serde_json::to_vec(value)?.len().saturating_sub(2))
}

// page_bytes includes the literal null used when there is no cursor.
fn cursor_extra_bytes(revision: Uuid, sequence: u64) -> DbResult<usize> {
    Ok(json_len(&MirrorTranscriptCursor { revision, sequence })? - 4)
}
