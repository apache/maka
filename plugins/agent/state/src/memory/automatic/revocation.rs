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
use rusqlite::{Connection, OptionalExtension, params};

pub(crate) fn implicit_backend(
    c: &Connection,
    owner: &str,
    session: &str,
) -> Result<(), StoreError> {
    let implicit: bool = c.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM agent_memory_automatic_sessions a JOIN session_control s ON s.id=a.session
         WHERE a.owner=? AND a.session=? AND a.enabled=1 AND s.configuration->>'$.backend.kind' IS NULL)",
    )?.query_row(params![owner, session], |r| r.get(0))?;
    if implicit {
        disable(c, owner, session)?;
    }
    Ok(())
}

pub(super) fn history_tail(c: &Connection, owner: &str, session: &str) -> Result<i64, StoreError> {
    Ok(c.prepare_cached(
        "SELECT h.sequence FROM agent_namespaces n JOIN agent_session_history h ON h.namespace_id=n.id
         WHERE n.owner=? AND n.session=? ORDER BY h.sequence DESC LIMIT 1",
    )?.query_row(params![owner, session], |r| r.get(0)).optional()?.unwrap_or(0))
}

pub(crate) fn disable(c: &Connection, owner: &str, session: &str) -> Result<bool, StoreError> {
    let enabled = c.prepare_cached("SELECT EXISTS(SELECT 1 FROM agent_memory_automatic_sessions WHERE owner=? AND session=? AND enabled=1)")?.query_row(params![owner,session], |r| r.get::<_,bool>(0))?;
    if !enabled {
        return Ok(false);
    }
    let tail = history_tail(c, owner, session)?;
    super::skip_through(c, owner, session, tail, "automatic memory disabled")?;
    // Enabling global memory always advances the Settings revision above zero.
    // Only an explicit opt-out should block inheritance for that revision.
    c.prepare_cached("UPDATE agent_memory_automatic_sessions SET enabled=0,master_epoch=0,epoch=epoch+1 WHERE owner=? AND session=?")?.execute(params![owner,session])?;
    c.prepare_cached("DELETE FROM agent_memory_automatic_marks WHERE owner=? AND session=?")?
        .execute(params![owner, session])?;
    Ok(true)
}
