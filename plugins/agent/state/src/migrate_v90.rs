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

use maka_event_log::{StoreError, content};
use rusqlite::{Connection, params};

pub(crate) fn migrate_normalize_runtime_storage(c: &Connection) -> Result<(), StoreError> {
    c.execute_batch(
        "CREATE TABLE agent_tools_v90 (
             run TEXT NOT NULL REFERENCES agent_run_specs(run),
             key TEXT NOT NULL,
             pending INTEGER NOT NULL,
             body BLOB NOT NULL,
             body_encoding INTEGER NOT NULL DEFAULT 0 CHECK(body_encoding IN (0, 1, 2, 3)),
             CHECK(body_encoding != 0 OR json_valid(CAST(body AS TEXT))),
             PRIMARY KEY(run, key)
         );",
    )?;
    {
        let mut select = c.prepare("SELECT run, key, pending, body FROM agent_tools")?;
        let mut insert = c.prepare(
            "INSERT INTO agent_tools_v90(run, key, pending, body, body_encoding)
             VALUES(?1, ?2, ?3, ?4, ?5)",
        )?;
        let mut rows = select.query([])?;
        while let Some(row) = rows.next()? {
            let run: String = row.get(0)?;
            let key: String = row.get(1)?;
            let pending: i64 = row.get(2)?;
            let raw: String = row.get(3)?;
            let encoded = content::encode(raw.as_bytes())?;
            insert.execute(params![
                run,
                key,
                pending,
                encoded.payload.as_ref(),
                encoded.encoding,
            ])?;
        }
    }
    c.execute_batch(
        "DROP TABLE agent_tools;
         ALTER TABLE agent_tools_v90 RENAME TO agent_tools;
         CREATE INDEX agent_tools_pending ON agent_tools(run, pending, key);",
    )?;

    c.execute_batch(
        "CREATE TABLE agent_attempts_v90 (
             run TEXT NOT NULL REFERENCES agent_run_specs(run),
             key TEXT NOT NULL,
             pending INTEGER NOT NULL,
             cleanup_pending INTEGER NOT NULL DEFAULT 0,
             body BLOB NOT NULL,
             body_encoding INTEGER NOT NULL DEFAULT 0 CHECK(body_encoding IN (0, 1, 2, 3)),
             CHECK(body_encoding != 0 OR json_valid(CAST(body AS TEXT))),
             PRIMARY KEY(run, key)
         );",
    )?;
    {
        let mut select = c.prepare(
            "SELECT run, key, pending,
                    (json_extract(body, '$.admission') IS NOT NULL
                     AND json_extract(body, '$.cleanup.kind') IS NOT 'confirmed'),
                    body
             FROM agent_attempts",
        )?;
        let mut insert = c.prepare(
            "INSERT INTO agent_attempts_v90(run, key, pending, cleanup_pending, body, body_encoding)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        let mut rows = select.query([])?;
        while let Some(row) = rows.next()? {
            let run: String = row.get(0)?;
            let key: String = row.get(1)?;
            let pending: i64 = row.get(2)?;
            let cleanup_pending: i64 = row.get(3)?;
            let raw: String = row.get(4)?;
            let encoded = content::encode(raw.as_bytes())?;
            insert.execute(params![
                run,
                key,
                pending,
                cleanup_pending,
                encoded.payload.as_ref(),
                encoded.encoding,
            ])?;
        }
    }
    c.execute_batch(
        "DROP TABLE agent_attempts;
         ALTER TABLE agent_attempts_v90 RENAME TO agent_attempts;
         CREATE INDEX agent_attempts_pending ON agent_attempts(run, pending, key);
         CREATE INDEX agent_model_cleanup_pending ON agent_attempts(run, key) WHERE cleanup_pending = 1;",
    )?;

    Ok(())
}
