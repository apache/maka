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
mod publish;
mod session_messages;
mod turn;
mod wire;

use crate::{
    Error, ExactSink, ExactTranscript, access::ReadSource, exact::rows::Row, transcript::source_cwd,
};
use maka_capabilities::filesystem::database::{Cell, Query, Read, Table};
use serde::Deserialize;
use std::path::Path;
use wire::decode;

pub(crate) const DATABASE: &str = "runtime.sqlite";
/// A query must use every parameter that comes with it.
const NO_ROWS: &str = "SELECT NULL WHERE ?1 IS NULL";

#[derive(Deserialize)]
struct Header {
    cwd: Option<String>,
}

struct Chat {
    title: String,
    cwd: Option<String>,
    session: Table,
    rows: Table,
    chunks: Table,
}

pub(crate) async fn read_exact(
    views: &(impl ReadSource + ?Sized),
    root: &str,
    session_id: &str,
    sink: &mut dyn ExactSink,
) -> Result<ExactTranscript, Error> {
    Chat::load(views, root, session_id)
        .await?
        .publish(session_id, sink)
        .await
}

impl Chat {
    /// The old app may be writing, so a chat and its rows come from one read.
    async fn load(
        views: &(impl ReadSource + ?Sized),
        root: &str,
        session_id: &str,
    ) -> Result<Self, Error> {
        let of_session = |sql: &str| Query {
            sql: sql.into(),
            parameters: vec![Cell::Text(session_id.into())],
        };
        let [probed] = tables(
            views,
            root,
            vec![Query {
                sql: "SELECT name FROM sqlite_schema WHERE name=?1".into(),
                parameters: vec![Cell::Text(session_messages::CHUNKS.into())],
            }],
        )
        .await?;
        let has_chunks = !probed.rows.is_empty();
        let [session, rows, chunks] = tables(
            views,
            root,
            vec![
                of_session("SELECT * FROM session_metadata WHERE session_id=?1"),
                of_session("SELECT * FROM session_messages WHERE session_id=?1 ORDER BY sequence"),
                of_session(if has_chunks {
                    "SELECT chunk.*,'sha256:'||payload.sha256 AS digest
                     FROM session_message_chunks AS chunk
                     JOIN session_message_payloads AS payload USING(session_id,sequence)
                     WHERE session_id=?1 ORDER BY sequence,chunk_index"
                } else {
                    NO_ROWS
                }),
            ],
        )
        .await?;
        let metadata = Row::all(&session)
            .next()
            .ok_or(Error::Invalid("Maka 0.2 session is missing"))?;
        let header: Header = decode(metadata.text("payload_json")?)?;
        Ok(Self {
            title: metadata
                .optional_text("name")?
                .filter(|name| !name.trim().is_empty())
                .unwrap_or(session_id)
                .into(),
            cwd: source_cwd(header.cwd),
            session,
            rows,
            chunks,
        })
    }
}

async fn tables<const N: usize>(
    views: &(impl ReadSource + ?Sized),
    root: &str,
    queries: Vec<Query>,
) -> Result<[Table; N], Error> {
    let path = Path::new(root)
        .join(DATABASE)
        .into_os_string()
        .into_string()
        .map_err(|_| Error::Invalid("source path is not UTF-8"))?;
    views
        .query_database(Read { path, queries })
        .await?
        .try_into()
        .map_err(|_| Error::Invalid("incomplete Maka 0.2 snapshot"))
}
