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

use super::{Owner, Scope, check_cancelled, cut, encoded_bytes, open, source, stream, wire};
use crate::contract::{SessionSourceInput, SessionSourcePage, SessionSourceRole};
use maka_agent_facts::read::{MAX_PAGE_CHARS, json_char_utf16_len};
use maka_agent_state::session_history::source_tree::SourceTree;

pub(crate) async fn session_source(
    owner: &Owner,
    scope: &Scope,
    input: SessionSourceInput,
) -> Result<SessionSourcePage, String> {
    let history = open(owner, scope, &input.session_id).await?;
    let cut = cut(&history, Some(input.through)).await?;
    let tree = SourceTree::live(&history, &cut)
        .await
        .map_err(|error| error.to_string())?;
    let selected = source::unpaired_without_media(
        &tree,
        &input.position,
        None,
        &mut source::Cache::default(),
        &scope.cancellation,
    )
    .await?;
    let row = &selected.row;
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
        &selected.data,
        &selected.item,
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
    mut input: SessionSourceInput,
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
    page.next = Some(input);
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
    page.next.as_mut().expect("continuation").offset = offset + bytes as u64;
    Ok(page)
}
