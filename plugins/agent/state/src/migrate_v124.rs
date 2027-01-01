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

use maka_event_log::StoreError;
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

/// A check that failed before it queued left only its firing in the schedule's history. The
/// conversation id ends with the digest of the firing id.
pub(super) fn migrate(c: &Connection) -> Result<(), StoreError> {
    let mut unmarked: HashMap<String, String> = c
        .prepare(
            "SELECT substr(id, -32), id FROM session_control
             WHERE json_extract(configuration, '$.parentSessionId') IS NOT NULL
               AND json_extract(configuration, '$.scheduleId') IS NULL",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let mut mark = c.prepare(
        "UPDATE session_control
         SET configuration = json_set(configuration, '$.scheduleId', ?2), revision = revision + 1
         WHERE id = ?1",
    )?;
    let mut firings = c.prepare(
        "WITH plans(value) AS MATERIALIZED (
             SELECT value_json FROM plugin_data
             WHERE package_id = 'maka.agent.scheduler' AND scope_id = 'profile'
               AND (key GLOB 'task:*' OR key GLOB 'ma_*_task:*') AND value_json IS NOT NULL
         )
         SELECT p.value ->> '$.task.id', r.value ->> '$.id'
         FROM plans p, json_each(p.value, '$.task.runs') r
         UNION ALL
         SELECT value ->> '$.task.id', value ->> '$.pending.id'
         FROM plans WHERE json_type(value, '$.pending') = 'object'",
    )?;
    let mut rows = firings.query([])?;
    while let Some(row) = rows.next()? {
        let (schedule, firing): (String, String) = (row.get(0)?, row.get(1)?);
        let digest = hex::encode(Sha256::digest(firing.as_bytes()));
        if let Some(session) = unmarked.remove(&digest[..32]) {
            mark.execute(params![session, schedule])?;
        }
    }
    for catalog in ["session_catalog_revision", "agent_catalog_revision"] {
        c.execute(
            &format!(
                "UPDATE {catalog} SET revision = revision + 1
                 WHERE singleton = 1 AND EXISTS(
                     SELECT 1 FROM session_control
                     WHERE json_extract(configuration, '$.scheduleId') IS NOT NULL)"
            ),
            [],
        )?;
    }
    Ok(())
}
