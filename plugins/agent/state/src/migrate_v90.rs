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

    // Compress agent_usage_calls.origin_json while preserving agent_usage_results FK rows.
    let results_create: String = c.query_row(
        "SELECT sql FROM sqlite_master WHERE type='table' AND name='agent_usage_results'",
        [],
        |r| r.get(0),
    )?;
    let results_indexes: Vec<String> = c
        .prepare(
            "SELECT sql FROM sqlite_master WHERE type='index' AND tbl_name='agent_usage_results' AND sql IS NOT NULL ORDER BY rowid",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    c.execute_batch(
        "CREATE TEMP TABLE _v90_agent_usage_results AS SELECT * FROM agent_usage_results;
         DROP TABLE agent_usage_results;
         CREATE TABLE agent_usage_calls_v90 (
             request TEXT PRIMARY KEY,
             source TEXT NOT NULL CHECK(source IN ('fact', 'auxiliary', 'cell')),
             kind TEXT NOT NULL CHECK(kind IN ('model', 'tool')),
             namespace_id INTEGER REFERENCES agent_namespaces(id),
             standalone_session TEXT,
             run TEXT,
             admission_sequence INTEGER NOT NULL CHECK(admission_sequence > 0),
             started_at INTEGER NOT NULL CHECK(started_at >= 0),
             model_id TEXT,
             provider_id TEXT,
             name TEXT,
             purpose TEXT,
             binding_id INTEGER REFERENCES agent_usage_json_blobs(id),
             quote_id INTEGER REFERENCES agent_usage_json_blobs(id),
             origin_json BLOB NOT NULL,
             origin_encoding INTEGER NOT NULL DEFAULT 0 CHECK(origin_encoding IN (0, 1, 2, 3)),
             CHECK((namespace_id IS NOT NULL) != (standalone_session IS NOT NULL)),
             CHECK(origin_encoding != 0 OR json_valid(CAST(origin_json AS TEXT)))
         );",
    )?;
    {
        let mut select = c.prepare(
            "SELECT request, source, kind, namespace_id, standalone_session, run,
                    admission_sequence, started_at, model_id, provider_id, name, purpose,
                    binding_id, quote_id, origin_json
             FROM agent_usage_calls",
        )?;
        let mut insert = c.prepare(
            "INSERT INTO agent_usage_calls_v90(
                 request, source, kind, namespace_id, standalone_session, run,
                 admission_sequence, started_at, model_id, provider_id, name, purpose,
                 binding_id, quote_id, origin_json, origin_encoding
             ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)",
        )?;
        let mut rows = select.query([])?;
        while let Some(row) = rows.next()? {
            let origin_raw: String = row.get(14)?;
            let encoded = content::encode(origin_raw.as_bytes())?;
            insert.execute(params![
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<i64>>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, i64>(6)?,
                row.get::<_, i64>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, Option<String>>(9)?,
                row.get::<_, Option<String>>(10)?,
                row.get::<_, Option<String>>(11)?,
                row.get::<_, Option<i64>>(12)?,
                row.get::<_, Option<i64>>(13)?,
                encoded.payload.as_ref(),
                encoded.encoding,
            ])?;
        }
    }
    c.execute_batch(
        "DROP TABLE agent_usage_calls;
         ALTER TABLE agent_usage_calls_v90 RENAME TO agent_usage_calls;
         CREATE INDEX agent_usage_call_scope ON agent_usage_calls(namespace_id, admission_sequence, request) WHERE namespace_id IS NOT NULL;
         CREATE INDEX agent_usage_call_time ON agent_usage_calls(started_at, request);
         CREATE INDEX agent_usage_call_owner_time ON agent_usage_calls(namespace_id, started_at, request) WHERE namespace_id IS NOT NULL;
         CREATE INDEX agent_usage_call_standalone_time ON agent_usage_calls(standalone_session, started_at, request) WHERE standalone_session IS NOT NULL;",
    )?;
    c.execute_batch(&results_create)?;
    c.execute_batch(
        "INSERT INTO agent_usage_results SELECT * FROM _v90_agent_usage_results;
         DROP TABLE _v90_agent_usage_results;",
    )?;
    for sql in &results_indexes {
        c.execute_batch(sql)?;
    }

    Ok(())
}
