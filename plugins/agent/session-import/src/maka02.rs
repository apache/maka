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

//! Chats of Maka 0.1 and 0.2, the TypeScript app that came before this one.
mod attachments;
mod publish;
mod runtime_events;
mod session_messages;
mod turn;
mod wire;

use crate::{
    Error, ExactSink, ExactTranscript, access::ReadSource, exact::rows::Row, transcript::source_cwd,
};
use maka_capabilities::filesystem::{
    OpenFile, ReadDirectory, ReadError, Symlinks,
    database::{Cell, Query, Read, Table},
};
use serde::Deserialize;
use std::{collections::HashSet, io::ErrorKind, path::Path};
use turn::Record;
pub(crate) use wire::decode;

pub(crate) const DATABASE: &str = "runtime.sqlite";
const OFFLOADED: &str = "context-offload.sqlite";
const SESSION: &str = "SELECT * FROM session_metadata
    WHERE session_id=?1 AND subagent_parent_session_id IS NULL";
/// A query must use every parameter that comes with it.
const NO_ROWS: &str = "SELECT NULL WHERE ?1 IS NULL";

struct Store {
    table: &'static str,
    select: &'static str,
    extra_table: &'static str,
    select_extra: &'static str,
    read: fn(&Table, &Table) -> Result<Vec<Record>, Error>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Header {
    pub cwd: Option<String>,
    role: Option<String>,
    #[serde(default)]
    labels: Vec<String>,
    revision_state: Option<Progress>,
    conversation_copy: Option<ConversationCopy>,
    transcript_ledger_version: Option<u64>,
}

#[derive(Deserialize)]
struct ConversationCopy {
    state: Option<Progress>,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Progress {
    Preparing,
    Committed,
}

impl Header {
    fn of(session: Row<'_>) -> Result<Self, Error> {
        decode(session.text("payload_json")?)
    }

    pub fn is_listed(&self) -> bool {
        self.role.is_none()
            && self.transcript_ledger_version != Some(0)
            && !self.labels.iter().any(|label| {
                matches!(
                    label.as_str(),
                    "mode:side_conversation"
                        | "personal-assistant"
                        | "personal-assistant-background"
                )
            })
            && self
                .conversation_copy
                .as_ref()
                .is_none_or(|copy| copy.state != Some(Progress::Preparing))
    }

    pub fn is_copy(&self) -> bool {
        self.conversation_copy.is_some()
    }

    pub fn is_unfinished_edit(&self) -> bool {
        self.revision_state == Some(Progress::Preparing)
    }

    fn store(&self, has_openings: bool) -> Store {
        // 0.1 wrote version 1 too, but only 0.2 keeps the openings that say which runs to show.
        if self.transcript_ledger_version == Some(1) && has_openings {
            runtime_events::STORE
        } else {
            session_messages::STORE
        }
    }
}

struct Chat {
    title: String,
    cwd: Option<String>,
    session: Table,
    store: Store,
    rows: Table,
    extra_rows: Table,
    artifacts: Table,
    offloaded: Table,
}

pub(crate) async fn read_exact(
    views: &(impl ReadSource + ?Sized),
    root: &str,
    session_id: &str,
    sink: &mut dyn ExactSink,
) -> Result<ExactTranscript, Error> {
    let directory = views.directory(root.into()).await?;
    Chat::load(views, &directory, root, session_id)
        .await?
        .publish(directory, session_id, sink)
        .await
}

impl Chat {
    /// The old app may be writing, so a chat and its rows come from one read.
    async fn load(
        views: &(impl ReadSource + ?Sized),
        directory: &ReadDirectory,
        root: &str,
        session_id: &str,
    ) -> Result<Self, Error> {
        let of_session = |sql: &str| Query {
            sql: sql.into(),
            parameters: vec![Cell::Text(session_id.into())],
        };
        let [probed, schema] = tables(
            views,
            root,
            DATABASE,
            vec![
                of_session(SESSION),
                Query {
                    sql: "SELECT name FROM sqlite_schema".into(),
                    parameters: vec![],
                },
            ],
        )
        .await?;
        let present = Row::all(&schema)
            .map(|row| row.text("name"))
            .collect::<Result<HashSet<_>, _>>()?;
        let store =
            Header::of(session_row(&probed)?)?.store(present.contains(runtime_events::OPENINGS));
        let [session, rows, extra_rows, artifacts] = tables(
            views,
            root,
            DATABASE,
            vec![
                of_session(SESSION),
                of_session(store.select),
                of_session(if present.contains(store.extra_table) {
                    store.select_extra
                } else {
                    NO_ROWS
                }),
                of_session(attachments::ARTIFACTS),
            ],
        )
        .await?;
        let metadata = session_row(&session)?;
        let header = Header::of(metadata)?;
        if !header.is_listed() {
            return Err(Error::Unsupported("chat that Maka 0.2 never listed".into()));
        }
        let offloaded = if exists(directory, OFFLOADED).await? {
            let [offloaded] = tables(
                views,
                root,
                OFFLOADED,
                vec![of_session(attachments::OFFLOADED_FILES)],
            )
            .await?;
            offloaded
        } else {
            Table {
                columns: Vec::new(),
                rows: Vec::new(),
            }
        };
        Ok(Self {
            title: metadata
                .optional_text("name")?
                .filter(|name| !name.trim().is_empty())
                .unwrap_or(session_id)
                .into(),
            cwd: source_cwd(header.cwd),
            session,
            store,
            rows,
            extra_rows,
            artifacts,
            offloaded,
        })
    }
}

fn session_row(session: &Table) -> Result<Row<'_>, Error> {
    Row::all(session)
        .next()
        .ok_or(Error::Invalid("Maka 0.2 session is missing"))
}

pub(crate) async fn tables<const N: usize>(
    views: &(impl ReadSource + ?Sized),
    root: &str,
    database: &str,
    queries: Vec<Query>,
) -> Result<[Table; N], Error> {
    let path = Path::new(root)
        .join(database)
        .into_os_string()
        .into_string()
        .map_err(|_| Error::Invalid("source path is not UTF-8"))?;
    views
        .query_database(Read { path, queries })
        .await?
        .try_into()
        .map_err(|_| Error::Invalid("incomplete Maka 0.2 snapshot"))
}

async fn exists(directory: &ReadDirectory, name: &str) -> Result<bool, Error> {
    let file = OpenFile {
        path: name.into(),
        symlinks: Symlinks::Reject,
    };
    match directory.file_info(file).await {
        Ok(_) => Ok(true),
        Err(ReadError::Io(error)) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}
