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
    Entry, Page, Query,
    database::{Key, Keyset},
    matches_query, page, prepare,
};
use crate::{
    Error,
    exact::rows::Row,
    maka02::{DATABASE, Header, decode, tables},
    transcript::{identity, source_cwd, title},
};
use maka_capabilities::filesystem::database::{Query as Statement, Table};
use std::{cmp::Reverse, collections::HashSet};

struct Session {
    key: Key,
    last_message_at: Option<u64>,
    edit_family: String,
    title: String,
    archived: bool,
    header: Header,
}

pub async fn list(
    views: &(impl crate::access::ReadSource + ?Sized),
    root: &str,
    query: Query,
) -> Result<Page, Error> {
    let query = prepare(query)?;
    let keyset = Keyset::new("maka02", root, &query)?;
    let after = keyset.position(query.cursor.as_deref())?;
    let [table] = tables(
        views,
        root,
        DATABASE,
        vec![Statement {
            sql: "SELECT session_id,name,created_at,last_message_at,is_archived,
                         revision_root_session_id,payload_json
                  FROM session_metadata WHERE subagent_parent_session_id IS NULL"
                .into(),
            parameters: vec![],
        }],
    )
    .await?;
    let sessions = tokio::task::spawn_blocking(move || listed(&table)).await??;
    page(
        query.limit,
        sessions
            .into_iter()
            .filter(|session| query.include_archived || !session.archived)
            .filter(|session| after.as_ref().is_none_or(|after| &session.key < after))
            .map(|session| (session.key.clone(), session.into_entry()))
            .filter(|(_, entry)| matches_query(entry, &query))
            .map(|(key, entry)| Ok((keyset.cursor(key)?, entry))),
    )
}

/// 0.2 kept every version of an edited chat, and listed the newest finished one.
fn listed(table: &Table) -> Result<Vec<Session>, Error> {
    let mut sessions = Row::all(table)
        .map(Session::read)
        .collect::<Result<Vec<_>, _>>()?;
    sessions.retain(Session::is_listed);
    sessions.sort_by_cached_key(|session| {
        (
            session.header.is_unfinished_edit(),
            Reverse(session.last_message_at),
            Reverse(session.key.updated_at),
            session.key.id.clone(),
        )
    });
    let mut families = HashSet::new();
    sessions.retain(|session| families.insert(session.edit_family.clone()));
    sessions.sort_by(|left, right| right.key.cmp(&left.key));
    Ok(sessions)
}

impl Session {
    fn read(row: Row<'_>) -> Result<Self, Error> {
        let id = row.text("session_id")?;
        identity(id)?;
        let name = title(row.optional_text("name")?.unwrap_or_default());
        let last_message_at = row.optional_time("last_message_at")?;
        Ok(Self {
            key: Key {
                updated_at: last_message_at
                    .or(row.optional_time("created_at")?)
                    .unwrap_or_default(),
                id: id.into(),
            },
            last_message_at,
            edit_family: row
                .optional_text("revision_root_session_id")?
                .unwrap_or(id)
                .into(),
            title: if name.is_empty() { id.into() } else { name },
            archived: row.integer("is_archived")? != 0,
            // One damaged chat must not hide the others. Reading it reports the damage.
            header: decode(row.text("payload_json")?).unwrap_or_default(),
        })
    }

    fn is_listed(&self) -> bool {
        // 0.2 didn't set the time of a branch until the user continued it.
        (self.last_message_at.is_some() || self.header.is_copy()) && self.header.is_listed()
    }

    fn into_entry(self) -> Entry {
        Entry {
            id: self.key.id,
            path: DATABASE.into(),
            title: self.title,
            cwd: source_cwd(self.header.cwd),
            updated_at: Some(self.key.updated_at),
            archived: self.archived,
        }
    }
}
