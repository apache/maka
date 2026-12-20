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
use super::*;
use rusqlite::params;
use std::collections::HashMap;

const EXACT: usize = 2048;
const TOOL_BLOCKS: usize = 180;

pub(super) struct Entry {
    pub id: i64,
    pub ns: i64,
    pub block: Option<i64>,
    pub slot: Option<i64>,
    pub flags: i64,
    pub turn_seq: Option<i64>,
}

pub(super) fn visit(
    c: &Connection,
    store: &RecallStore,
    query: &SearchQuery,
    stop: &CancellationToken,
    mut score: impl FnMut(
        &[Entry],
        &HashMap<i64, String>,
        &[Option<String>],
    ) -> Result<bool, StoreError>,
) -> Result<Option<u64>, StoreError> {
    let scope = c.prepare_cached(
        "SELECT ns.id,ns.session FROM agent_namespaces ns
         JOIN session_control s ON s.id=ns.session
         JOIN session_creations route ON route.session_id=s.id AND route.ready=1 AND route.visible=1
         WHERE ns.owner=?1 AND ns.session>=?2 AND ns.session<?3 AND substr(ns.session,1,length(?2))=?2
           AND (?4 IS NULL OR ns.session=?4)
           AND NOT EXISTS(SELECT 1 FROM session_retirements r WHERE r.session_id=s.id AND r.remove_session=1)")?
        .query_map(
            params![store.key()?, store.prefix, format!("{}\u{10ffff}",store.prefix), query.session_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?
        .collect::<rusqlite::Result<HashMap<i64,String>>>()?;
    let pending = backfill::pending(c)?;
    let before = query
        .tool_before
        .map(number)
        .transpose()?
        .unwrap_or(i64::MAX);
    let expressions: Vec<_> = query
        .terms
        .iter()
        .map(|term| terms::word_expression(term))
        .collect();
    let words: Vec<_> = expressions.iter().filter_map(Option::as_deref).collect();
    let fragment = words.len() < query.terms.len() || query.terms.iter().any(|t| t.contains('_'));
    let scoped_scan = fragment && query.session_id.is_some();
    let window = fragment && query.small_window();
    let mut budget = TOOL_BLOCKS;
    let mut enough = false;
    let mut page = Vec::with_capacity(EXACT + 1);
    for intersection in [true, false] {
        if intersection
            && (scoped_scan
                || window
                || query.terms.len() == 1
                || query.limit.is_none()
                || query.limit == Some(usize::MAX)
                || query.tool_before.is_some())
        {
            continue;
        }
        let join = if intersection { " AND " } else { " OR " };
        let grams = terms::expression(&query.terms, join);
        let mut scan = |sql: &str,
                        args: &[&dyn rusqlite::ToSql],
                        tools: bool|
         -> Result<Option<u64>, StoreError> {
            let verify = if tools && !intersection && !scoped_scan && !window && words.len() > 1 {
                expressions.as_slice()
            } else {
                &[]
            };
            let mut stmt = c.prepare_cached(sql)?;
            let mut rows = stmt.query(args)?;
            let mut bounded = false;
            let mut cursor = None;
            loop {
                page.clear();
                while page.len() <= EXACT {
                    let Some(row) = rows.next()? else { break };
                    check(stop)?;
                    let ns = row.get(1)?;
                    let flags: i64 = row.get(2)?;
                    let at: i64 = row.get(5)?;
                    if !scope.contains_key(&ns)
                        || (query.tool_before.is_some()
                            && (flags & 3 == 0 || row.get::<_, i64>(0)? >= before))
                        || (query.transcript_only && flags & 4 != 0)
                        || query.since.is_some_and(|s| at < s as i64)
                        || (flags & 3 != 0 && query.until.is_some_and(|u| at > u as i64))
                    {
                        continue;
                    }
                    page.push(Entry {
                        id: row.get(0)?,
                        ns,
                        flags,
                        turn_seq: row.get(6)?,
                        block: row.get(3)?,
                        slot: row.get(4)?,
                    });
                }
                if page.is_empty() {
                    break;
                }
                bounded |= tools
                    && !pending
                    && query.limit.is_some()
                    && (page.len() > EXACT || query.tool_before.is_some());
                let mut next = None;
                if bounded || (tools && intersection) {
                    let mut seen = BTreeSet::new();
                    for (i, entry) in page.iter().enumerate() {
                        if seen.insert(entry.block.unwrap_or(-entry.id)) {
                            if bounded && budget == 0 {
                                next = Some(cursor.unwrap_or(unsigned(entry.id)? + 1));
                                page.truncate(i);
                                break;
                            }
                            budget = budget.saturating_sub(1);
                        }
                        cursor = Some(unsigned(entry.id)?);
                    }
                }
                page.sort_unstable_by_key(|m| m.block);
                enough = score(&page, &scope, verify)?;
                if next.is_some() {
                    return Ok(next);
                }
            }
            Ok(None)
        };
        if pending {
            let sql = r#"WITH hits AS MATERIALIZED (
                    SELECT rowid AS k FROM agent_recall_terms WHERE agent_recall_terms MATCH ?1
                    AND rowid>(SELECT block_cursor FROM agent_recall_backfill)
                    UNION ALL SELECT rowid FROM agent_recall_terms WHERE agent_recall_terms MATCH ?1 AND rowid<0
                 ), ids AS (
                    SELECT d.id FROM hits CROSS JOIN agent_recall_messages d ON d.block_id=hits.k WHERE hits.k>0
                    UNION ALL SELECT -k FROM hits WHERE k<0
                 )
                 SELECT d.id,d.namespace_id,
                        CASE d.role WHEN '"tool_call"' THEN 1 WHEN '"tool_result"' THEN 2 ELSE 0 END+4*(1-d.transcript_visible),
                        d.block_id,d.block_slot,d.at,NULL
                 FROM ids CROSS JOIN agent_recall_messages d ON d.id=ids.id
                 WHERE d.internal=0 AND d.body_bytes>0 AND d.body_ref_sequence IS NULL AND d.role<>'"compaction"'
                   AND NOT EXISTS (SELECT 1 FROM agent_recall_meta WHERE id=d.id)"#;
            scan(sql, &[&grams], false)?;
        }
        if query.tool_before.is_none() {
            scan(
                "SELECT m.id,m.ns_id,m.flags,m.block_id,m.block_slot,m.at,m.turn_seq
                  FROM agent_recall_conv_grams f CROSS JOIN agent_recall_meta m ON m.id=f.rowid
                  WHERE agent_recall_conv_grams MATCH ? ORDER BY f.rowid DESC",
                &[&grams],
                false,
            )?;
        }
        let next = if scoped_scan {
            scan(
                "SELECT m.id,m.ns_id,m.flags,m.block_id,m.block_slot,m.at,m.turn_seq
                  FROM agent_recall_messages d CROSS JOIN agent_recall_meta m ON m.id=d.id
                  WHERE d.namespace_id=? AND d.id<? AND (m.flags&3)!=0 ORDER BY d.id DESC",
                &[&scope.keys().next(), &before],
                true,
            )?
        } else if window {
            scan(
                "SELECT m.id,m.ns_id,m.flags,m.block_id,m.block_slot,m.at,m.turn_seq
                  FROM agent_recall_meta m
                  WHERE m.at BETWEEN ? AND ? AND m.id<? AND (m.flags&3)!=0 ORDER BY m.id DESC",
                &[&query.since, &query.until, &before],
                true,
            )?
        } else if words.is_empty() || (intersection && words.len() != query.terms.len()) {
            None
        } else {
            scan(
                "SELECT m.id,m.ns_id,m.flags,m.block_id,m.block_slot,m.at,m.turn_seq
                  FROM agent_recall_word_terms f CROSS JOIN agent_recall_meta m ON m.id=f.rowid
                  WHERE agent_recall_word_terms MATCH ? AND f.rowid<? AND (m.flags&3)!=0 ORDER BY f.rowid DESC",
                &[&words.join(join), &before],
                true,
            )?
        };
        if !intersection || enough {
            return Ok(next);
        }
    }
    Ok(None)
}
