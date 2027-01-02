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
    Owner, Scope, check_cancelled, cut, data, encoded_bytes, imported, open, projection, source,
    stream, wire,
};
use crate::contract::{SessionReadInput, SessionSourceNext, SessionSourcePage, SessionSourceRole};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use maka_agent_facts::read::{MAX_PAGE_CHARS, json_char_utf16_len};
use maka_agent_state::session_history::source_tree::{SourceItem, SourceTree};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceCursor {
    session_id: String,
    through: u64,
    position: SourcePosition,
    offset: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum SourcePosition {
    Row(wire::HistoryRowAddress),
    Delivered { message_id: String },
}

impl SourceCursor {
    fn resolve(input: SessionReadInput) -> Result<Self, String> {
        if input.position.is_some() || input.anchor.is_some() || input.search_query.is_some() {
            return Err("Source view accepts sessionId and row or delivered messageId, or the returned next".into());
        }
        match (input.session_id, input.row, input.cursor, input.message_id) {
            (Some(session_id), None, None, Some(message_id)) => Ok(Self {
                session_id,
                through: 0,
                position: SourcePosition::Delivered { message_id },
                offset: 0,
            }),
            (Some(session_id), Some(row), None, None) if !session_id.trim().is_empty() => {
                if row.field != wire::HistoryField::Body {
                    return Err("agent_history_field_invalid".into());
                }
                Ok(Self {
                    session_id,
                    through: row
                        .through
                        .filter(|n| *n > 0)
                        .ok_or("Source view requires row.through")?,
                    position: SourcePosition::Row(row.position),
                    offset: 0,
                })
            }
            (None, None, Some(token), None) if token.len() <= MAX_PAGE_CHARS => {
                let bytes = URL_SAFE_NO_PAD
                    .decode(token)
                    .map_err(|_| "agent_cursor_invalid")?;
                serde_json::from_slice(&bytes).map_err(|_| "agent_cursor_invalid".into())
            }
            _ => Err("Source view requires sessionId and row or delivered messageId, or the returned next".into()),
        }
    }

    fn next(&self) -> Result<SessionSourceNext, String> {
        let bytes = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        Ok(SessionSourceNext::Source {
            cursor: URL_SAFE_NO_PAD.encode(bytes),
        })
    }
}

pub(crate) async fn session_source(
    owner: &Owner,
    scope: &Scope,
    input: SessionReadInput,
) -> Result<SessionSourcePage, String> {
    let input = SourceCursor::resolve(input)?;
    let history = open(owner, scope, &input.session_id).await?;
    let position = match &input.position {
        SourcePosition::Row(position) => position,
        SourcePosition::Delivered { message_id } => {
            let body = owner
                .delivered_worker_text(scope, &input.session_id, message_id)
                .await?;
            let text = body
                .get(usize::try_from(input.offset).map_err(|_| "agent_cursor_invalid")?..)
                .ok_or("agent_cursor_invalid")?
                .to_owned();
            check_cancelled(scope)?;
            let excerpt = source::RenderedExcerpt {
                offset: input.offset,
                total: body.len() as u64,
                text,
                format: wire::SourceFormat::Text,
            };
            return page(input, SessionSourceRole::Assistant, excerpt);
        }
    };
    let cut = cut(&history, Some(input.through)).await?;
    let tree = SourceTree::live(&history, &cut, Some(&scope.cancellation))
        .await
        .map_err(|error| error.to_string())?;
    check_cancelled(scope)?;
    let (item, order) = tree
        .item_with_order(position)
        .await
        .map_err(|e| e.to_string())?;
    let data = tree
        .source_for_path(position.path(), source::snapshot_id(position))
        .await
        .map_err(|e| e.to_string())?;
    let row = match &item {
        SourceItem::Canonical(fact) => {
            projection::message_row(&data, fact, position, &scope.cancellation)
                .await?
                .ok_or("agent_history_field_invalid")?
        }
        SourceItem::Imported {
            message,
            message_ordinal,
            part_ordinal,
        } => {
            let data::DataSource::Snapshot(snapshot) = &data else {
                return Err("agent_history_import_scope_invalid".into());
            };
            imported::row(
                snapshot,
                message,
                *message_ordinal,
                *part_ordinal,
                position.clone(),
                order,
                &scope.cancellation,
            )
            .await?
        }
    };
    let chunk = &row.chunk;
    if !row.visible
        || chunk.field != wire::HistoryField::Body
        || chunk.tool.is_some()
        || chunk.source_citation
        || !chunk.attachments.is_empty()
        || chunk.has_references
    {
        return Err("agent_history_field_invalid".into());
    }
    let role = match chunk.role {
        wire::Role::User if chunk.origin.is_none() => SessionSourceRole::User,
        wire::Role::Assistant
            if chunk.final_output
                || matches!(chunk.position, wire::HistoryRowAddress::Imported { .. }) =>
        {
            SessionSourceRole::Assistant
        }
        _ => return Err("agent_history_field_invalid".into()),
    };
    let (_, body) = row
        .fields
        .iter()
        .find(|(field, _)| *field == wire::SourceField::Body)
        .ok_or("agent_history_field_invalid")?;
    let excerpt = stream::field_excerpt(
        &data,
        &item,
        body,
        None,
        wire::SourcePosition::After {
            offset: input.offset,
        },
        3 * MAX_PAGE_CHARS,
        false,
        false,
        &scope.cancellation,
    )
    .await?;
    check_cancelled(scope)?;
    if excerpt.format != wire::SourceFormat::Text {
        return Err("agent_history_field_invalid".into());
    }
    page(input, role, excerpt)
}

fn page(
    mut input: SourceCursor,
    role: SessionSourceRole,
    excerpt: source::RenderedExcerpt,
) -> Result<SessionSourcePage, String> {
    let source::RenderedExcerpt {
        offset,
        total,
        mut text,
        ..
    } = excerpt;
    if text.is_empty() {
        return Err("agent_cursor_invalid".into());
    }
    let mut page = SessionSourcePage {
        role,
        offset,
        total_bytes: total,
        text: String::new(),
        next: None,
    };
    let end = offset + text.len() as u64;
    if end == total
        && encoded_bytes(&page)? + text.chars().map(json_char_utf16_len).sum::<usize>()
            <= MAX_PAGE_CHARS
    {
        page.text = text;
        return Ok(page);
    }
    input.offset = end;
    page.next = Some(input.next()?);
    let mut remaining = MAX_PAGE_CHARS.saturating_sub(encoded_bytes(&page)?);
    let mut bytes = 0;
    for ch in text.chars() {
        let Some(rest) = remaining.checked_sub(json_char_utf16_len(ch)) else {
            break;
        };
        remaining = rest;
        bytes += ch.len_utf8();
    }
    if bytes == 0 {
        return Err("agent_history_source_address_too_large".into());
    }
    text.truncate(bytes);
    page.text = text;
    if offset + bytes as u64 != end {
        input.offset = offset + bytes as u64;
        page.next = Some(input.next()?);
    }
    Ok(page)
}
