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

//! Migration 60 companion data pass: rebuild Recall rows, external segment metadata,
//! and FTS5 postings using the v60 deduplicated indexing rules while preserving pre-v60
//! Memory-evidenced conversation rows verbatim and preserving fork/imported session heads.

use super::index::{self, MessageLayout, RebuildState, load_legacy_evidenced};
use maka_agent_facts::durable::RunOwner;
use maka_event_log::StoreError;
use rusqlite::Connection;

pub(crate) fn run(c: &Connection) -> Result<(), StoreError> {
    let has_work: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_recall_messages)
             OR EXISTS(SELECT 1 FROM agent_recall_heads)
             OR EXISTS(SELECT 1 FROM agent_recall_gaps)",
        [],
        |r| r.get(0),
    )?;
    if !has_work {
        return Ok(());
    }

    let legacy_evidenced = load_legacy_evidenced(c)?;
    let sessions: Vec<(String, String)> = c
        .prepare_cached(
            "SELECT owner, session FROM agent_recall_messages
             UNION
             SELECT owner, session FROM agent_recall_heads
             UNION
             SELECT owner, session FROM agent_recall_gaps
             ORDER BY 1, 2",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;

    c.execute_batch(
        "DELETE FROM agent_recall_terms;
         DELETE FROM agent_recall_messages;
         DELETE FROM agent_recall_heads;
         DELETE FROM agent_recall_gaps;
         DELETE FROM agent_recall_external_segments;",
    )?;

    let active_evidenced = index::load_active_evidenced(c)?;
    let mut state = RebuildState::new_deferred_fts(legacy_evidenced, active_evidenced);
    for (owner_json, session) in sessions {
        let owner: RunOwner = serde_json::from_str(&owner_json)?;
        state.reset_session();
        index::rebuild_session_rows(
            c,
            &owner,
            &owner_json,
            &session,
            MessageLayout::LegacyV58OwnerSession,
            Some(&mut state),
        )?;
    }

    index::populate_all_fts_terms(c)?;
    c.execute(
        "INSERT INTO agent_recall_terms(agent_recall_terms) VALUES('optimize')",
        [],
    )?;
    Ok(())
}
