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

const WORD_SCAN: &str = "SELECT m.id,m.ns_id,m.flags,m.block_id,m.block_slot,m.at,m.turn_seq
                  FROM agent_recall_word_terms f CROSS JOIN agent_recall_meta m ON m.id=f.rowid
                  WHERE agent_recall_word_terms MATCH ? AND f.rowid<? AND (m.flags&3)!=0 ORDER BY f.rowid DESC";
const WINDOW_SCAN: &str = "SELECT m.id,m.ns_id,m.flags,m.block_id,m.block_slot,m.at,m.turn_seq
                  FROM agent_recall_meta m
                  WHERE m.at BETWEEN ? AND ? AND m.id<? AND (m.flags&3)!=0 ORDER BY m.id DESC";
const CONVERSATION_SCAN: &str =
    "SELECT m.id,m.ns_id,m.flags,m.block_id,m.block_slot,m.at,m.turn_seq
                  FROM agent_recall_conv_grams f CROSS JOIN agent_recall_meta m ON m.id=f.rowid
                  WHERE agent_recall_conv_grams MATCH ? ORDER BY f.rowid DESC";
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
    fixed_through: Option<&HashMap<String, i64>>,
    stop: &CancellationToken,
    mut score: impl FnMut(
        &[Entry],
        &HashMap<i64, (&str, i64)>,
        &[Option<String>],
    ) -> Result<bool, StoreError>,
) -> Result<Option<u64>, StoreError> {
    let sessions = c.prepare_cached(
        "SELECT ns.id,ns.session,rh.sequence FROM agent_namespaces ns
         JOIN agent_recall_heads rh ON rh.owner=ns.owner AND rh.session=ns.session
         JOIN session_control s ON s.id=ns.session
         JOIN session_creations route ON route.session_id=s.id AND route.ready=1 AND route.visible=1
         WHERE ns.owner=?1 AND ns.session>=?2 AND ns.session<?3 AND substr(ns.session,1,length(?2))=?2
           AND (?4 IS NULL OR ns.session=?4)
           AND NOT EXISTS(SELECT 1 FROM session_retirements r WHERE r.session_id=s.id AND r.remove_session=1)")?
        .query_map(
            params![store.key()?, store.prefix, format!("{}\u{10ffff}",store.prefix), query.session_id],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let scope: HashMap<_, _> = sessions
        .iter()
        .filter_map(|(ns, session, head)| {
            let through = match fixed_through {
                Some(cuts) => *cuts.get(session.as_str())?,
                None => *head,
            };
            Some((*ns, (session.as_str(), through)))
        })
        .collect();
    let excluded = query
        .exclude
        .as_ref()
        .map(|tail| -> Result<_, StoreError> {
            Ok((
                tail.session_id.as_str(),
                tail.turn_id.as_str(),
                number(tail.covered_through)?,
            ))
        })
        .transpose()?;
    let excluded_ns = excluded.and_then(|(session, _, _)| {
        scope
            .iter()
            .find_map(|(ns, (key, _))| (*key == session).then_some(*ns))
    });
    let since = query.since.map(number).transpose()?;
    let until = query.until.map(number).transpose()?;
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
                    let Some(&(_, mut through)) = scope.get(&ns) else {
                        continue;
                    };
                    let id = row.get::<_, i64>(0)?;
                    if (query.tool_before.is_some() && (flags & 3 == 0 || id >= before))
                        || (query.transcript_only && flags & 4 != 0)
                        || since.is_some_and(|s| at < s)
                        || (flags & 3 != 0 && until.is_some_and(|u| at > u))
                    {
                        continue;
                    }
                    if fixed_through.is_none() && excluded_ns != Some(ns) {
                        if flags & stages::SUPERSEDED != 0 {
                            continue;
                        }
                    } else {
                        let (sequence, turn, body_ref): (i64, String, Option<i64>) = c
                            .prepare_cached("SELECT sequence,turn,body_ref_sequence FROM agent_recall_messages WHERE id=?")?
                            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
                        if excluded_ns == Some(ns)
                            && let Some((_, excluded_turn, covered)) = excluded
                            && turn == excluded_turn
                        {
                            through = through.min(covered);
                        }
                        if sequence > through || body_ref.is_some_and(|target| target <= through) {
                            continue;
                        }
                        if flags & stages::WINDOWED != 0 {
                            let interval = c.prepare_cached(
                                "SELECT superseded_from_sequence,superseded_until_sequence FROM agent_recall_tool_stages WHERE id=?",
                            )?.query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
                            if stages::superseded_at(interval.0, interval.1, through) {
                                continue;
                            }
                        }
                    }
                    page.push(Entry {
                        id,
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
            let stage_join = stages::JOIN;
            let sql = format!(
                r#"WITH hits AS MATERIALIZED (
                    SELECT rowid AS k FROM agent_recall_terms WHERE agent_recall_terms MATCH ?1
                    AND rowid>(SELECT block_cursor FROM agent_recall_backfill)
                    UNION ALL SELECT rowid FROM agent_recall_terms WHERE agent_recall_terms MATCH ?1 AND rowid<0
                 ), ids AS (
                    SELECT d.id FROM hits CROSS JOIN agent_recall_messages d ON d.block_id=hits.k WHERE hits.k>0
                    UNION ALL SELECT -k FROM hits WHERE k<0
                 )
                 SELECT d.id,d.namespace_id,
                        CASE d.role WHEN '"tool_call"' THEN 1 WHEN '"tool_result"' THEN 2 ELSE 0 END+4*(1-d.transcript_visible)
                        +32*(st.superseded_from_sequence IS NOT NULL)
                        +16*(st.superseded_from_sequence IS NOT NULL AND st.superseded_until_sequence IS NULL),
                        d.block_id,d.block_slot,d.at,NULL
                 FROM ids CROSS JOIN agent_recall_messages d ON d.id=ids.id {stage_join}
                 WHERE d.internal=0 AND d.body_bytes>0 AND d.body_ref_sequence IS NULL AND d.role<>'"compaction"'
                   AND NOT EXISTS (SELECT 1 FROM agent_recall_meta WHERE id=d.id)"#
            );
            scan(&sql, &[&grams], false)?;
        }
        if query.tool_before.is_none() {
            scan(CONVERSATION_SCAN, &[&grams], false)?;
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
            scan(WINDOW_SCAN, &[&query.since, &query.until, &before], true)?
        } else if words.is_empty() || (intersection && words.len() != query.terms.len()) {
            None
        } else {
            scan(WORD_SCAN, &[&words.join(join), &before], true)?
        };
        if !intersection || enough {
            return Ok(next);
        }
    }
    Ok(None)
}

#[cfg(test)]
#[test]
fn steady_state_scans_use_covering_recall_metadata() {
    let c = Connection::open_in_memory().unwrap();
    maka_event_log::content::register_sql_functions(&c).unwrap();
    for configure in crate::MIGRATIONS.iter().filter_map(|m| m.configure) {
        configure(&c).unwrap();
    }
    let catalog: Vec<_> = maka_event_log::ROOT_MIGRATIONS
        .iter()
        .chain(crate::MIGRATIONS)
        .copied()
        .collect();
    maka_event_log::migration::run(&c, &catalog).unwrap();
    for sql in [CONVERSATION_SCAN, WINDOW_SCAN, WORD_SCAN] {
        let mut plan = c.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let args = vec![rusqlite::types::Null; plan.parameter_count()];
        let steps = plan
            .query_map(rusqlite::params_from_iter(args), |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert!(
            steps
                .iter()
                .any(|op| op.starts_with("SEARCH m ") || op.starts_with("SCAN m ")),
            "{steps:?}"
        );
        assert!(
            steps.iter().all(|op| {
                !op.starts_with("SEARCH d ")
                    && !op.starts_with("SCAN d ")
                    && !op.contains("agent_recall_messages")
            }),
            "{steps:?}"
        );
    }
}
