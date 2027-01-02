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
use rusqlite::{OptionalExtension, params};
use std::cmp::Ordering;
use std::sync::LazyLock;
const ORIGINAL: &str = "CROSS JOIN agent_namespaces ns ON ns.id=d.namespace_id
 LEFT JOIN agent_session_history h ON h.sequence=d.sequence
 AND h.namespace_id=d.namespace_id AND h.run=d.run";
const COLUMNS: &str = "d.message,d.sequence,d.ordinal,d.run,d.turn,d.at,d.role,maka_content_text(d.body,d.body_encoding),d.attachments,maka_content_text(d.references_json,d.references_encoding),maka_content_text(d.fields_json,d.fields_encoding),d.origin_json,COALESCE(h.fact_id,d.fact_id),d.body_ref_sequence,d.body_ref_start,d.body_ref_end,d.namespace_id,d.block_id,d.block_slot";
const SEARCH_SESSION_SCOPE_SQL: &str = "FROM agent_namespaces ns
 JOIN session_control s ON s.id=ns.session
 JOIN session_creations route ON route.session_id=s.id AND route.ready=1 AND route.visible=1
 LEFT JOIN agent_recall_heads rh ON rh.owner=ns.owner AND rh.session=ns.session
 WHERE ns.owner=?1
   AND ns.session>=?2 AND ns.session<?3 AND substr(ns.session,1,length(?4))=?5
   AND (?6 IS NULL OR ns.session=?7)
   AND NOT EXISTS(SELECT 1 FROM session_retirements retired WHERE retired.session_id=s.id AND retired.remove_session=1)";
fn live_session_divergence_sql() -> String {
    format!(
        "(
           COALESCE(rh.sequence, 0) <> COALESCE(
             (SELECT MAX(h.sequence) FROM agent_session_history h WHERE h.namespace_id=ns.id),
             0
           )
           OR (
             rh.sequence IS NOT NULL
             AND rh.digest IS NOT COALESCE(
               (SELECT {HISTORY_PREFIX_DIGEST} FROM agent_session_history h
                WHERE h.namespace_id=ns.id AND h.sequence=rh.sequence),
               ''
             )
           )
           OR (
             NOT EXISTS(SELECT 1 FROM agent_session_history h WHERE h.namespace_id=ns.id)
             AND (
               rh.sequence IS NOT NULL
               OR EXISTS(SELECT 1 FROM agent_recall_messages m WHERE m.namespace_id=ns.id)
               OR EXISTS(SELECT 1 FROM agent_recall_gaps g WHERE g.owner=ns.owner AND g.session=ns.session)
               OR EXISTS(SELECT 1 FROM agent_recall_blocks b WHERE b.namespace_id=ns.id)
               OR EXISTS(SELECT 1 FROM agent_recall_external_segments e WHERE e.namespace_id=ns.id)
               OR EXISTS(
                 SELECT 1 FROM agent_run_specs sp JOIN agent_facts f ON f.run=sp.run
                 WHERE sp.owner=ns.owner AND sp.session=ns.session
               )
             )
           )
         )",
        HISTORY_PREFIX_DIGEST = super::HISTORY_PREFIX_DIGEST_SQL,
    )
}
static SEARCH_LAG_SQL: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT ns.session {SEARCH_SESSION_SCOPE_SQL}
           AND NOT EXISTS(SELECT 1 FROM agent_session_archives a WHERE a.namespace_id=ns.id)
           AND {}
         ORDER BY ns.session",
        live_session_divergence_sql()
    )
});
static ARCHIVED_GAP_SQL: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT ns.session
         FROM agent_session_archives a
         JOIN agent_namespaces ns ON ns.id=a.namespace_id
         JOIN session_control s ON s.id=ns.session
         JOIN session_creations route ON route.session_id=s.id AND route.ready=1 AND route.visible=1
         LEFT JOIN agent_recall_heads rh ON rh.owner=ns.owner AND rh.session=ns.session
         WHERE ns.owner=?1
           AND ns.session>=?2 AND ns.session<?3 AND substr(ns.session,1,length(?4))=?5
           AND (?6 IS NULL OR ns.session=?7)
           AND NOT EXISTS(SELECT 1 FROM session_retirements retired WHERE retired.session_id=s.id AND retired.remove_session=1)
           AND (
             (
               rh.sequence IS NULL
               AND (
                 EXISTS(SELECT 1 FROM agent_recall_messages m WHERE m.namespace_id=ns.id)
                 OR a.tail_sequence>0
                 OR EXISTS(SELECT 1 FROM agent_recall_blocks b WHERE b.namespace_id=ns.id)
                 OR EXISTS(SELECT 1 FROM agent_recall_external_segments e WHERE e.namespace_id=ns.id)
               )
             )
             OR (
               rh.sequence IS NOT NULL
               AND (
                 rh.sequence <> a.tail_sequence
                 OR rh.digest IS NOT COALESCE(
                   (SELECT {HISTORY_PREFIX_DIGEST} FROM agent_session_history h WHERE h.namespace_id=ns.id AND h.sequence=rh.sequence),
                   (SELECT 'sha256:' || lower(hex(a.tail_prefix_digest)) WHERE a.tail_sequence=rh.sequence),
                   ''
                 )
               )
             )
           )",
        HISTORY_PREFIX_DIGEST = super::HISTORY_PREFIX_DIGEST_SQL,
    )
});
fn read_message(
    c: &Connection,
    row: &rusqlite::Row<'_>,
    blocks: &mut blocks::BlockReader,
) -> Result<Message, StoreError> {
    let get = |i| -> Result<String, StoreError> { Ok(row.get(i)?) };
    let sequence = unsigned(row.get(1)?)?;
    let (mut body, references_json, fields_json) = if let (Some(block_id), Some(block_slot)) = (
        row.get::<_, Option<i64>>(17)?,
        row.get::<_, Option<i64>>(18)?,
    ) {
        let slot = blocks.slot(c, block_id, block_slot)?;
        (slot.body, slot.references_json, slot.fields_json)
    } else {
        (row.get(7)?, get(9)?, get(10)?)
    };
    let fields: Vec<FieldSpan> = serde_json::from_str(&fields_json)?;
    let attachments = serde_json::from_str(&get(8)?)?;
    if let Some(ref_seq) = row.get::<_, Option<i64>>(13)? {
        let ref_start: Option<i64> = row.get(14)?;
        let ref_end: Option<i64> = row.get(15)?;
        let ns_id: crate::namespace::NamespaceId = row.get(16)?;
        body = index::resolve_body_ref(c, ns_id, sequence, ref_seq, ref_start, ref_end, blocks)?;
    }
    Ok(Message {
        fact: serde_json::from_value(serde_json::Value::String(get(12)?))?,
        message_id: get(0)?,
        position: RowPosition {
            source_sequence: sequence,
            item_index: unsigned(row.get(2)?)?,
        },
        run: serde_json::from_value(serde_json::Value::String(get(3)?))?,
        turn_id: get(4)?,
        timestamp: unsigned(row.get(5)?)?,
        role: serde_json::from_str(&get(6)?)?,
        body,
        attachments,
        references: serde_json::from_str(&references_json)?,
        fields,
        origin: row
            .get::<_, Option<String>>(11)?
            .map(|s| serde_json::from_str(&s))
            .transpose()?,
    })
}

#[cfg(feature = "turso-amax")]
pub(crate) struct ExportedRecallRow {
    pub(crate) owner: String,
    pub(crate) session: String,
    pub(crate) internal: bool,
    pub(crate) transcript_visible: bool,
    pub(crate) message: Message,
}

#[cfg(feature = "turso-amax")]
pub(crate) fn export_all_messages(c: &Connection) -> Result<Vec<ExportedRecallRow>, StoreError> {
    let sql = format!(
        "SELECT {COLUMNS}, ns.owner, ns.session, d.internal, d.transcript_visible
         FROM agent_recall_messages d {ORIGINAL}
         ORDER BY ns.owner, ns.session, d.sequence, d.ordinal"
    );
    let mut stmt = c.prepare(&sql)?;
    let mut rows = stmt.query([])?;
    let mut blocks = blocks::BlockReader::default();
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let message = read_message(c, row, &mut blocks)?;
        let owner: String = row.get(19)?;
        let session: String = row.get(20)?;
        let internal: i64 = row.get(21)?;
        let transcript_visible: i64 = row.get(22)?;
        out.push(ExportedRecallRow {
            owner,
            session,
            internal: internal != 0,
            transcript_visible: transcript_visible != 0,
            message,
        });
    }
    Ok(out)
}

#[cfg(feature = "turso-amax")]
pub(crate) fn export_session_messages(
    c: &Connection,
    owner: &str,
    session: &str,
) -> Result<Vec<ExportedRecallRow>, StoreError> {
    let sql = format!(
        "SELECT {COLUMNS}, ns.owner, ns.session, d.internal, d.transcript_visible
         FROM agent_recall_messages d {ORIGINAL}
         WHERE ns.owner = ?1 AND ns.session = ?2
         ORDER BY d.sequence, d.ordinal"
    );
    let mut stmt = c.prepare(&sql)?;
    let mut rows = stmt.query(params![owner, session])?;
    let mut blocks = blocks::BlockReader::default();
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let message = read_message(c, row, &mut blocks)?;
        let row_owner: String = row.get(19)?;
        let row_session: String = row.get(20)?;
        let internal: i64 = row.get(21)?;
        let transcript_visible: i64 = row.get(22)?;
        out.push(ExportedRecallRow {
            owner: row_owner,
            session: row_session,
            internal: internal != 0,
            transcript_visible: transcript_visible != 0,
            message,
        });
    }
    Ok(out)
}

/// Prune heavy derived SQLite recall tables for a session migrated to Turso AMAX while
/// keeping `agent_recall_heads` synchronized with `agent_session_history` so legacy
/// cross-session search does not trigger spurious catch-up re-indexing.
#[cfg(feature = "turso-amax")]
pub(crate) fn prune_session_derived_recall(
    c: &Connection,
    owner: &str,
    session: &str,
) -> Result<usize, StoreError> {
    let ns_id: Option<i64> = c
        .prepare_cached("SELECT id FROM agent_namespaces WHERE owner = ?1 AND session = ?2")?
        .query_row(params![owner, session], |row| row.get(0))
        .optional()?;
    let Some(ns_id) = ns_id else {
        return Ok(0);
    };

    // Sync watermark with current `agent_session_history` tip before pruning rows.
    let head_sql = format!(
        "SELECT h.sequence, {HISTORY_PREFIX_DIGEST}
         FROM agent_session_history h
         WHERE h.namespace_id = ?1
         ORDER BY h.sequence DESC
         LIMIT 1",
        HISTORY_PREFIX_DIGEST = super::HISTORY_PREFIX_DIGEST_SQL,
    );
    let tip: Option<(i64, String)> = c
        .prepare_cached(&head_sql)?
        .query_row([ns_id], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    if let Some((sequence, digest)) = tip {
        c.prepare_cached(
            "INSERT INTO agent_recall_heads(owner, session, sequence, digest)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(owner, session) DO UPDATE
               SET sequence = excluded.sequence, digest = excluded.digest",
        )?
        .execute(params![owner, session, sequence, digest])?;
    }

    // Deleting `agent_recall_messages` fires Maka's delete triggers to clean FTS5/meta/stages.
    let deleted = c
        .prepare_cached("DELETE FROM agent_recall_messages WHERE namespace_id = ?1")?
        .execute([ns_id])?;
    c.prepare_cached("DELETE FROM agent_recall_blocks WHERE namespace_id = ?1")?
        .execute([ns_id])?;
    c.prepare_cached("DELETE FROM agent_recall_external_segments WHERE namespace_id = ?1")?
        .execute([ns_id])?;
    c.prepare_cached("DELETE FROM agent_recall_gaps WHERE owner = ?1 AND session = ?2")?
        .execute(params![owner, session])?;
    Ok(deleted)
}

/// Return sessions under `(owner, prefix)` that have authoritative history rows and either
/// are not yet registered in Turso AMAX or have appended history beyond their recall watermark.
#[cfg(feature = "turso-amax")]
pub(crate) fn sessions_needing_amax_sync(
    c: &Connection,
    owner: &str,
    prefix: &str,
    registered: &std::collections::BTreeSet<String>,
) -> Result<Vec<String>, StoreError> {
    let mut stmt = c.prepare_cached(
        "SELECT ns.session, MAX(h.sequence) AS tip_seq, COALESCE(rh.sequence, 0) AS head_seq
         FROM agent_namespaces ns
         JOIN agent_session_history h ON h.namespace_id = ns.id
         LEFT JOIN agent_recall_heads rh
           ON rh.owner = ns.owner AND rh.session = ns.session
         WHERE ns.owner = ?1
         GROUP BY ns.id, ns.session, rh.sequence
         ORDER BY ns.session",
    )?;
    let mut rows = stmt.query(params![owner])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let session: String = row.get(0)?;
        if !session.starts_with(prefix) {
            continue;
        }
        let tip_seq: i64 = row.get(1)?;
        let head_seq: i64 = row.get(2)?;
        if tip_seq > 0 && (!registered.contains(&session) || tip_seq > head_seq) {
            out.push(session);
        }
    }
    Ok(out)
}

fn unsealed_message_from_header(
    c: &Connection,
    ns_id: crate::namespace::NamespaceId,
    header: &index::ExternalSegmentHeader,
    since: Option<u64>,
    until: Option<u64>,
) -> Result<Option<Message>, StoreError> {
    if since.is_some_and(|s| header.tail_end_at < s)
        || until.is_some_and(|u| header.tail_start_at > u)
    {
        return Ok(None);
    }
    let fact_str = header.fact.to_string();
    let Some(delta) = index::hydrate_external_segment(c, ns_id, header, since, until)? else {
        return Ok(None);
    };
    let end = delta.body.len();
    Ok(Some(Message {
        fact: delta.fact,
        message_id: fact_str,
        position: RowPosition {
            source_sequence: delta.sequence,
            item_index: 0,
        },
        run: delta.run,
        turn_id: delta.turn_id,
        timestamp: delta.timestamp,
        role: Role::Assistant,
        body: delta.body,
        attachments: vec![],
        references: vec![delta.reference],
        fields: vec![FieldSpan {
            field: if delta.is_thinking {
                Field::Thinking
            } else {
                Field::Body
            },
            start: 0,
            end,
            internal: delta.is_thinking,
        }],
        origin: None,
    }))
}

fn visible_unsealed_segments(
    c: &Connection,
    ns_id: crate::namespace::NamespaceId,
    session: &str,
    through: u64,
    exclude: Option<&ExcludedTail>,
) -> Result<Vec<index::ExternalSegmentHeader>, StoreError> {
    let mut out: Vec<index::ExternalSegmentHeader> =
        index::unsealed_external_segment_headers(c, ns_id, through, 0)?
            .into_iter()
            .filter(|seg| !is_excluded(exclude, session, &seg.turn_id, seg.sequence))
            .collect();
    if let Some(excl) = exclude
        && excl.session_id == session
        && excl.covered_through < through
    {
        for seg in index::unsealed_external_segment_headers(c, ns_id, excl.covered_through, 0)? {
            if seg.turn_id == excl.turn_id
                && !out.iter().any(|existing| existing.sequence == seg.sequence)
            {
                out.push(seg);
            }
        }
    }
    Ok(out)
}

fn is_excluded(
    exclude: Option<&ExcludedTail>,
    session: &str,
    turn_id: &str,
    sequence: u64,
) -> bool {
    exclude.is_some_and(|excl| {
        excl.session_id == session && excl.turn_id == turn_id && sequence > excl.covered_through
    })
}
pub(super) fn checked_cut(
    c: &Connection,
    store: &RecallStore,
    cut: &HistoryCut,
) -> Result<(), StoreError> {
    checked_cut_head(c, store, cut).map(|_| ())
}
fn checked_cut_head(
    c: &Connection,
    store: &RecallStore,
    cut: &HistoryCut,
) -> Result<u64, StoreError> {
    store.session(&cut.session)?;
    checked_source_range(c, &store.owner, cut, 0, std::convert::identity)
}
pub(crate) fn checked_source_cut(
    c: &Connection,
    namespace: &RunOwner,
    cut: &HistoryCut,
) -> Result<(), StoreError> {
    checked_source_range(c, namespace, cut, 0, std::convert::identity).map(drop)
}
pub(crate) fn checked_source_range(
    c: &Connection,
    namespace: &RunOwner,
    cut: &HistoryCut,
    after: u64,
    source_error: impl Fn(StoreError) -> StoreError,
) -> Result<u64, StoreError> {
    let (owner, ns_id) =
        crate::session_history::validate_cut_resolved(c, namespace, &cut.session, cut)
            .map_err(&source_error)?;
    let mut head_seq = 0u64;
    if cut.through_sequence > 0 {
        let cut_seq = number(cut.through_sequence).expect("validated cut range");
        let indexed: Option<(i64, String)> = c
            .prepare_cached(
                "SELECT sequence,digest FROM agent_recall_heads WHERE owner=?1 AND session=?2",
            )?
            .query_row(params![&owner, &cut.session], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
        let (sequence, digest) = indexed
            .filter(|(sequence, _)| *sequence >= cut_seq)
            .ok_or_else(|| {
                invalid("Recall index is incomplete for this cut; explicit rebuild required")
            })?;
        let digest_matches = if sequence == cut_seq {
            digest == cut.digest
        } else {
            let expected: Option<String> = match ns_id {
                Some(ns_id) => c
                    .prepare_cached(
                        "SELECT COALESCE(
                            (SELECT prefix_digest FROM agent_session_history WHERE namespace_id=?1 AND sequence=?2),
                            (SELECT tail_prefix_digest FROM agent_session_archives WHERE namespace_id=?1 AND tail_sequence=?2)
                         )",
                    )?
                    .query_row(params![ns_id, sequence], |r| match r.get_ref(0)? {
                        rusqlite::types::ValueRef::Null => Ok(None),
                        other => crate::session_history::decode_prefix_digest(other).map(Some),
                    })?,
                None => None,
            };
            expected.as_ref() == Some(&digest)
        };
        if !digest_matches {
            return Err(StoreError::EventConflict);
        }
        head_seq = unsigned(sequence)?;
    }
    let gap: Option<(i64, String)> = c
        .prepare_cached(
            "SELECT sequence,reason FROM agent_recall_gaps WHERE owner=?1 AND session=?2 AND sequence>?3 AND sequence<=?4 ORDER BY sequence LIMIT 1",
        )?
        .query_row(
            params![&owner, &cut.session, number(after)?, number(cut.through_sequence)?],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((sequence, reason)) = gap {
        return Err(source_error(invalid(format!(
            "Recall source {sequence} unreadable: {reason}"
        ))));
    }
    Ok(head_seq)
}
fn record(
    c: &Connection,
    store: &RecallStore,
    session: &str,
) -> Result<Record, crate::session_history::snapshot::IndexedReadError> {
    crate::session_catalog::records_in_snapshot(c, &store.catalog()?, &[session.to_owned()])?
        .pop()
        .ok_or_else(|| StoreError::SessionNotFound.into())
}
fn effective_cut(through: u64, exclude: Option<&ExcludedTail>, session: &str, turn: &str) -> u64 {
    exclude
        .filter(|x| x.session_id == session && x.turn_id == turn)
        .map_or(through, |x| through.min(x.covered_through))
}

fn public_message(mut message: Message) -> Result<Message, StoreError> {
    if let Some((body, fields)) = document::public_fields(&message.body, &message.fields)? {
        message.body = body;
        message.fields = fields;
    }
    Ok(message)
}

pub(super) const STAGES: &str = stages::JOIN;

pub(super) fn row_visible_at(cut: &str) -> String {
    let stage_visible = stages::visible_at(cut);
    format!(
        "d.sequence<={cut} AND {stage_visible} AND (d.body_ref_sequence IS NULL OR d.body_ref_sequence>{cut})"
    )
}

pub(super) fn context(
    c: &Connection,
    input: ReadContext,
) -> Result<Context, crate::session_history::snapshot::IndexedReadError> {
    let ReadContext(store, session, anchor, before, after, cut, exclude, stop) = input;
    check(&stop)?;
    store.session(&session)?;
    let cut = match cut {
        Some(cut) => cut,
        None => crate::session_history::capture_at(c, &store.owner, &session, None)?,
    };
    if cut.session != session {
        return Err(StoreError::EventConflict.into());
    }
    checked_cut(c, &store, &cut)?;
    let owner = store.key()?;
    let Some(ns_id) = crate::namespace::find_id(c, &owner, &session)? else {
        return Err(invalid("Recall anchor not visible in this exact cut").into());
    };
    let excluded_turn = exclude.as_ref().filter(|x| x.session_id == session);
    let effective = "CASE WHEN d.turn=?4 THEN MIN(?3,?5) ELSE ?3 END";
    let visible = row_visible_at(effective);
    let mut statement = c.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM agent_recall_messages d {ORIGINAL} {STAGES}
         WHERE d.namespace_id=?1 AND d.message=?2 AND d.internal=0
           AND {visible}"
    ))?;
    let mut rows = statement.query(params![
        ns_id,
        anchor,
        number(cut.through_sequence)?,
        excluded_turn.map(|x| x.turn_id.as_str()),
        excluded_turn
            .map(|x| number(x.covered_through))
            .transpose()?,
    ])?;
    let mut blocks = blocks::BlockReader::default();
    let anchor = match rows.next()? {
        Some(row) => public_message(read_message(c, row, &mut blocks)?)?,
        None => {
            let found = visible_unsealed_segments(
                c,
                ns_id,
                &session,
                cut.through_sequence,
                exclude.as_ref(),
            )?
            .into_iter()
            .find(|seg| !seg.is_thinking && seg.fact.to_string() == anchor)
            .ok_or_else(|| invalid("Recall anchor not visible in this exact cut"))?;
            unsealed_message_from_header(c, ns_id, &found, None, None)?
                .ok_or_else(|| invalid("Recall anchor not visible in this exact cut"))?
        }
    };
    let (messages, has_more_before, has_more_after) = neighbors(
        c,
        &store,
        &cut,
        &anchor,
        ContextWindow { before, after },
        exclude.as_ref(),
        false,
        &stop,
    )?;
    Ok(Context {
        session: record(c, &store, &session)?,
        cut,
        anchor,
        messages,
        has_more_before,
        has_more_after,
    })
}
#[expect(
    clippy::too_many_arguments,
    reason = "context selection shares cut, visibility and window with its caller"
)]
fn neighbors(
    c: &Connection,
    store: &RecallStore,
    cut: &HistoryCut,
    anchor: &Message,
    window: ContextWindow,
    exclude: Option<&ExcludedTail>,
    include_internal: bool,
    stop: &CancellationToken,
) -> Result<(Vec<Message>, bool, bool), StoreError> {
    let owner = store.key()?;
    let Some(ns_id) = crate::namespace::find_id(c, &owner, &cut.session)? else {
        return Ok((vec![anchor.clone()], false, false));
    };
    let seq = number(anchor.position.source_sequence)?;
    let ordinal = number(anchor.position.item_index)?;
    let mut blocks = blocks::BlockReader::default();
    let mut sides = [vec![], vec![]];
    let mut more = [false, false];
    let unsealed_in_turn: Vec<index::ExternalSegmentHeader> =
        visible_unsealed_segments(c, ns_id, &cut.session, cut.through_sequence, exclude)?
            .into_iter()
            .filter(|seg| seg.turn_id == anchor.turn_id && (include_internal || !seg.is_thinking))
            .collect();
    let through = number(effective_cut(
        cut.through_sequence,
        exclude,
        &cut.session,
        &anchor.turn_id,
    ))?;
    let visible = row_visible_at("?3");
    for (side, size) in [window.before, window.after].into_iter().enumerate() {
        let (comparison, order) = if side == 0 {
            ("<", "DESC")
        } else {
            (">", "ASC")
        };
        let mut statement = c.prepare_cached(&format!(
            "SELECT {COLUMNS} FROM agent_recall_messages d {ORIGINAL} {STAGES}
             WHERE d.namespace_id=?1 AND d.turn=?2 AND {visible}
               AND (d.sequence,d.ordinal){comparison}(?4,?5) AND (d.internal=0 OR ?6)
             ORDER BY d.sequence {order},d.ordinal {order} LIMIT ?7"
        ))?;
        let cap = size
            .checked_add(1)
            .ok_or_else(|| invalid("Recall context limit overflow"))?;
        let cap =
            i64::try_from(cap).map_err(|_| invalid("Recall context size exceeds SQLite range"))?;
        let mut rows = statement.query(params![
            ns_id,
            anchor.turn_id,
            through,
            seq,
            ordinal,
            include_internal,
            cap
        ])?;
        while let Some(row) = rows.next()? {
            check(stop)?;
            if sides[side].len() == size {
                more[side] = true;
                break;
            }
            sides[side].push(read_message(c, row, &mut blocks)?);
        }
    }
    if !unsealed_in_turn.is_empty() {
        let anchor_key = (anchor.position.source_sequence, anchor.position.item_index);
        for seg in unsealed_in_turn {
            let key = (seg.sequence, 0);
            if key < anchor_key {
                if let Some(msg) = unsealed_message_from_header(c, ns_id, &seg, None, None)? {
                    sides[0].push(msg);
                }
            } else if key > anchor_key
                && let Some(msg) = unsealed_message_from_header(c, ns_id, &seg, None, None)?
            {
                sides[1].push(msg);
            }
        }
        sides[0].sort_by(|a, b| {
            (b.position.source_sequence, b.position.item_index)
                .cmp(&(a.position.source_sequence, a.position.item_index))
        });
        if sides[0].len() > window.before {
            more[0] = true;
            sides[0].truncate(window.before);
        }
        sides[1].sort_by(|a, b| {
            (a.position.source_sequence, a.position.item_index)
                .cmp(&(b.position.source_sequence, b.position.item_index))
        });
        if sides[1].len() > window.after {
            more[1] = true;
            sides[1].truncate(window.after);
        }
    }
    let [before, after] = sides;
    let messages = before
        .into_iter()
        .rev()
        .chain([anchor.clone()])
        .chain(after);
    let messages = if include_internal {
        messages.collect()
    } else {
        messages.map(public_message).collect::<Result<_, _>>()?
    };
    Ok((messages, more[0], more[1]))
}
struct Candidate {
    session: String,
    message: Message,
    matched: Vec<String>,
    first_match_folded_byte: usize,
    score: f64,
}
fn rank(a: &Candidate, b: &Candidate) -> Ordering {
    b.matched
        .len()
        .cmp(&a.matched.len())
        .then_with(|| b.score.total_cmp(&a.score))
        .then_with(|| b.message.timestamp.cmp(&a.message.timestamp))
        .then_with(|| a.message.message_id.cmp(&b.message.message_id))
        .then_with(|| a.session.cmp(&b.session))
        .then_with(|| a.message.turn_id.cmp(&b.message.turn_id))
}
const K1: f64 = 1.2;
struct Relevance {
    matched: Vec<String>,
    first: usize,
    score: f64,
}

fn relevance(
    body: &str,
    factor: f64,
    ascii_fold: bool,
    verify: impl Fn(usize, &str, usize) -> Result<bool, StoreError>,
    query: &SearchQuery,
    stop: &CancellationToken,
) -> Result<Relevance, StoreError> {
    const B: f64 = 0.75;
    const AVG_CHARS: f64 = 1000.0;
    let text = if ascii_fold {
        body.to_ascii_lowercase()
    } else {
        fold(body)
    };
    let mut matched = vec![];
    let mut first = text.len();
    let mut tf = 0;
    for (i, term) in query.terms.iter().enumerate() {
        check(stop)?;
        let mut occurrences = text.match_indices(term);
        if let Some((at, _)) = occurrences.next() {
            if !verify(i, &text, at)? {
                continue;
            }
            first = first.min(at);
            tf += 1 + occurrences.count();
            matched.push(term.clone());
        }
    }
    let tf = tf as f64;
    let length = text.chars().count() as f64;
    let score = factor * tf * (K1 + 1.0) / (tf + K1 * (1.0 - B + B * length / AVG_CHARS));
    Ok(Relevance {
        matched,
        first,
        score,
    })
}

fn session_visible(c: &Connection, session: &str) -> Result<bool, StoreError> {
    Ok(c.prepare_cached(
        "SELECT EXISTS(
           SELECT 1 FROM session_control s
           JOIN session_creations route ON route.session_id=s.id AND route.ready=1 AND route.visible=1
           WHERE s.id=?1
             AND NOT EXISTS(SELECT 1 FROM session_retirements retired WHERE retired.session_id=s.id AND retired.remove_session=1)
         )",
    )?
    .query_row([session], |r| r.get(0))?)
}

fn capture_cut_for_recall(
    c: &Connection,
    owner: &RunOwner,
    session: &str,
) -> Result<HistoryCut, StoreError> {
    let cut = crate::session_history::capture_at(c, owner, session, None)?;
    if cut.through_sequence > 0 {
        return Ok(cut);
    }
    let owner_json = serde_json::to_string(owner)?;
    let archived: Option<(i64, String)> = c
        .prepare_cached(
            "SELECT tail_sequence, tail_prefix_digest
             FROM agent_session_archives
             WHERE owner = ?1 AND session = ?2",
        )?
        .query_row(params![owner_json, session], |r| {
            let seq: i64 = r.get(0)?;
            let digest = crate::session_history::decode_prefix_digest(r.get_ref(1)?)?;
            Ok((seq, digest))
        })
        .optional()?;
    if let Some((tail_seq, digest)) = archived
        && tail_seq > 0
    {
        return Ok(HistoryCut {
            owner: owner.clone(),
            session: session.to_owned(),
            through_sequence: unsigned(tail_seq)?,
            digest,
        });
    }
    Ok(cut)
}

fn ensure_live_session_cut(
    c: &Connection,
    store: &RecallStore,
    session: &str,
    cuts: &mut BTreeMap<String, HistoryCut>,
    gaps: &mut BTreeMap<String, String>,
) -> Result<bool, StoreError> {
    if gaps.contains_key(session) {
        return Ok(false);
    }
    if !cuts.contains_key(session) {
        let cut = capture_cut_for_recall(c, &store.owner, session)?;
        match checked_cut(c, store, &cut) {
            Ok(()) => {
                cuts.insert(session.to_owned(), cut);
            }
            Err(error)
                if matches!(
                    error,
                    StoreError::InvalidTransition(_) | StoreError::EventConflict
                ) =>
            {
                gaps.insert(session.to_owned(), error.to_string());
                return Ok(false);
            }
            Err(error) => return Err(error),
        }
    }
    Ok(true)
}

fn capture_search_cuts(
    c: &Connection,
    store: &RecallStore,
    session_id: Option<&str>,
    lagging_sessions: &[String],
    stop: &CancellationToken,
) -> Result<SearchSnapshot, crate::session_history::snapshot::IndexedReadError> {
    check(stop)?;
    let owner = store.key()?;
    let lagging_set: BTreeSet<&str> = lagging_sessions.iter().map(String::as_str).collect();
    let mut cuts = BTreeMap::new();
    let mut lagging = Vec::new();
    if let Some(session) = session_id {
        let cut = capture_cut_for_recall(c, &store.owner, session)?;
        if lagging_set.contains(session) {
            lagging.push((session.to_owned(), cut.through_sequence));
        }
        cuts.insert(session.to_owned(), cut);
        return Ok(SearchSnapshot { cuts, lagging });
    }
    let mut stmt = c.prepare_cached(
        "SELECT ns.session
         FROM agent_namespaces ns
         JOIN session_control s ON s.id=ns.session
         JOIN session_creations route ON route.session_id=s.id AND route.ready=1 AND route.visible=1
         WHERE ns.owner=?1 AND ns.session>=?2 AND ns.session<?3 AND substr(ns.session,1,length(?4))=?5
           AND NOT EXISTS(SELECT 1 FROM session_retirements retired WHERE retired.session_id=s.id AND retired.remove_session=1)
           AND (
             EXISTS(SELECT 1 FROM agent_session_history h WHERE h.namespace_id=ns.id)
             OR EXISTS(SELECT 1 FROM agent_session_archives a WHERE a.namespace_id=ns.id)
           )
         ORDER BY ns.session",
    )?;
    let mut sessions: Vec<String> = stmt
        .query_map(
            params![
                owner,
                store.prefix,
                format!("{}\u{10ffff}", store.prefix),
                store.prefix,
                store.prefix,
            ],
            |r| r.get(0),
        )?
        .collect::<Result<_, _>>()?;
    let mut listed: BTreeSet<String> = sessions.iter().cloned().collect();
    for session in lagging_sessions {
        if listed.insert(session.clone()) {
            sessions.push(session.clone());
        }
    }
    for session in sessions {
        check(stop)?;
        let cut = capture_cut_for_recall(c, &store.owner, &session)?;
        if lagging_set.contains(session.as_str()) {
            lagging.push((session.clone(), cut.through_sequence));
        }
        cuts.insert(session, cut);
    }
    Ok(SearchSnapshot { cuts, lagging })
}

pub(super) fn try_search_or_capture(
    c: &Connection,
    input: TrySearch,
) -> Result<SearchAttempt, crate::session_history::snapshot::IndexedReadError> {
    let TrySearch(store, query, before, after, stop) = input;
    check(&stop)?;
    if let Some(session) = &query.session_id {
        store.session(session)?;
        record(c, &store, session)?;
    }
    let owner = store.key()?;
    let mut lag_stmt = c.prepare_cached(SEARCH_LAG_SQL.as_str())?;
    let lagging_sessions: Vec<String> = lag_stmt
        .query_map(
            params![
                owner,
                store.prefix,
                format!("{}\u{10ffff}", store.prefix),
                store.prefix,
                store.prefix,
                query.session_id,
                query.session_id,
            ],
            |r| r.get(0),
        )?
        .collect::<Result<_, _>>()?;
    if !lagging_sessions.is_empty() {
        let snapshot = capture_search_cuts(
            c,
            &store,
            query.session_id.as_deref(),
            &lagging_sessions,
            &stop,
        )?;
        return Ok(SearchAttempt::NeedsCatchUp(snapshot));
    }
    let batch = search_inner(c, store, query, None, before, after, stop)?;
    Ok(SearchAttempt::Ready(batch))
}

fn consider_candidate(
    session: String,
    message: Message,
    query: &SearchQuery,
    ranked: &mut BTreeMap<(String, String), Candidate>,
    stop: &CancellationToken,
) -> Result<(), StoreError> {
    let message = public_message(message)?;
    let factor = match message.role {
        Role::ToolCall => 0.5,
        Role::ToolResult => 0.25,
        _ => 1.0,
    };
    let result = relevance(
        &message.body,
        factor,
        false,
        |_, _, _| Ok(true),
        query,
        stop,
    )?;
    retain_candidate(session, message, result, query, ranked);
    Ok(())
}

fn retain_candidate(
    session: String,
    message: Message,
    result: Relevance,
    query: &SearchQuery,
    ranked: &mut BTreeMap<(String, String), Candidate>,
) {
    let Relevance {
        matched,
        first: first_match_folded_byte,
        score,
    } = result;
    if matched.is_empty() {
        return;
    }
    let key = (session.clone(), message.turn_id.clone());
    let candidate = Candidate {
        session,
        message,
        matched,
        first_match_folded_byte,
        score,
    };
    if ranked
        .get(&key)
        .is_none_or(|old| rank(&candidate, old).is_lt())
    {
        ranked.insert(key, candidate);
        if query.limit.is_some_and(|limit| ranked.len() > limit) {
            let worst = ranked
                .iter()
                .max_by(|(_, a), (_, b)| rank(a, b))
                .map(|(key, _)| key.clone())
                .expect("nonempty ranks");
            ranked.remove(&worst);
        }
    }
}

pub(super) fn search(
    c: &Connection,
    input: Search,
) -> Result<Batch, crate::session_history::snapshot::IndexedReadError> {
    let Search(store, query, fixed_cuts, before, after, stop) = input;
    search_inner(c, store, query, Some(fixed_cuts), before, after, stop)
}

fn search_inner(
    c: &Connection,
    store: RecallStore,
    query: SearchQuery,
    fixed_cuts: Option<BTreeMap<String, HistoryCut>>,
    before: usize,
    after: usize,
    stop: CancellationToken,
) -> Result<Batch, crate::session_history::snapshot::IndexedReadError> {
    check(&stop)?;
    if let Some(session) = &query.session_id {
        store.session(session)?;
        record(c, &store, session)?;
    }
    let owner = store.key()?;
    let mut ranked: BTreeMap<(String, String), Candidate> = BTreeMap::new();
    let mut cuts = BTreeMap::new();
    let mut gaps = BTreeMap::new();
    let mut advanced_sessions = Vec::new();
    let is_fixed = fixed_cuts.is_some();
    if let Some(fixed_cuts) = fixed_cuts {
        // Validate each fixed session cut captured before catch-up against current visibility;
        // sessions that began removal between capture and search are excluded up front.
        for (session, cut) in fixed_cuts {
            check(&stop)?;
            if !session_visible(c, &session)? {
                continue;
            }
            match checked_cut_head(c, &store, &cut) {
                Ok(head_seq) => {
                    if head_seq > cut.through_sequence {
                        advanced_sessions.push((session.clone(), cut.through_sequence));
                    }
                    cuts.insert(session, cut);
                }
                Err(error)
                    if matches!(
                        error,
                        StoreError::InvalidTransition(_) | StoreError::EventConflict
                    ) =>
                {
                    gaps.insert(session, error.to_string());
                }
                Err(error) => return Err(error.into()),
            }
        }
    } else {
        // Single-snapshot hot path: every visible session's sequence already matches latest;
        // detect same-sequence digest divergence and recorded Recall gaps in two set queries.
        let mut failed = c.prepare_cached(ARCHIVED_GAP_SQL.as_str())?;
        let mut rows = failed.query(params![
            owner,
            store.prefix,
            format!("{}\u{10ffff}", store.prefix),
            store.prefix,
            store.prefix,
            query.session_id,
            query.session_id
        ])?;
        while let Some(row) = rows.next()? {
            check(&stop)?;
            gaps.insert(
                row.get::<_, String>(0)?,
                "Recall index is incomplete; explicit rebuild required".into(),
            );
        }
        drop(rows);
        let mut unreadable = c.prepare_cached(
            "SELECT DISTINCT g.session,g.sequence,g.reason
             FROM agent_recall_gaps g
             JOIN session_control s ON s.id=g.session
             JOIN session_creations route ON route.session_id=s.id AND route.ready=1 AND route.visible=1
             WHERE g.owner=? AND g.session>=? AND g.session<? AND substr(g.session,1,length(?))=?
               AND (? IS NULL OR g.session=?)
               AND NOT EXISTS(SELECT 1 FROM session_retirements retired WHERE retired.session_id=s.id AND retired.remove_session=1)
             ORDER BY g.session,g.sequence",
        )?;
        let mut unread = unreadable.query(params![
            owner,
            store.prefix,
            format!("{}\u{10ffff}", store.prefix),
            store.prefix,
            store.prefix,
            query.session_id,
            query.session_id
        ])?;
        while let Some(row) = unread.next()? {
            check(&stop)?;
            gaps.entry(row.get::<_, String>(0)?).or_insert(format!(
                "Recall source {} unreadable: {}",
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?
            ));
        }
    }
    let transcript_filter = if query.transcript_only {
        " AND d.transcript_visible=1"
    } else {
        ""
    };
    let has_time_window = query.since.is_some() || query.until.is_some();
    let (seg_cols, seg_join, until_expr) = if has_time_window {
        (
            ",seg.task,seg.message_id,seg.is_thinking,seg.tail_start_sequence,seg.tail_end_sequence,seg.tail_start_at",
            " LEFT JOIN agent_recall_external_segments seg ON seg.namespace_id=d.namespace_id AND seg.tail_end_sequence=d.sequence AND seg.sealed=1",
            "COALESCE(seg.tail_start_at,d.at)",
        )
    } else {
        ("", "", "d.at")
    };
    let until = query.until.map(number).transpose()?;
    let mut hydrate = c.prepare_cached(&format!(
        "SELECT {COLUMNS},ns.session{seg_cols} FROM agent_recall_messages d {ORIGINAL} {seg_join}
         WHERE d.id=?1 AND (?2 IS NULL OR {until_expr}<=?2)"
    ))?;
    let mut blocks = blocks::BlockReader::default();
    let mut best_by_turn = std::collections::HashMap::new();
    let fixed_through = is_fixed
        .then(|| {
            cuts.iter()
                .map(|(session, cut)| Ok((session.clone(), number(cut.through_sequence)?)))
                .collect::<Result<std::collections::HashMap<_, _>, StoreError>>()
        })
        .transpose()?;
    let next_tool_before = scan::visit(
        c,
        &store,
        &query,
        fixed_through.as_ref(),
        &stop,
        |page, scope, words| {
            for entry in page {
                check(&stop)?;
                let session = scope[&entry.ns].0;
                let factor = match entry.flags & 3 {
                    1 => 0.5,
                    2 => 0.25,
                    _ => 1.0,
                };
                let turn = entry.turn_seq.map(|s| (entry.ns, s));
                let previous = turn.and_then(|key| best_by_turn.get(&key)).copied();
                if factor < 1.0
                    && (previous.is_some_and(|score| score >= factor * (K1 + 1.0))
                        || (query.limit == Some(ranked.len())
                            && ranked.values().all(|old| {
                                old.matched.len() == query.terms.len()
                                    && old.score >= factor * (K1 + 1.0)
                            })))
                {
                    continue;
                }
                let verify = |i: usize, text: &str, at: usize| -> Result<bool, StoreError> {
                    let Some(Some(expr)) = words.get(i) else {
                        return Ok(true);
                    };
                    if !terms::inside_identifier(text, at, &query.terms[i]) {
                        return Ok(true);
                    }
                    // FTS5 detail=none doesn't identify which branch of an OR matched.
                    Ok(c.prepare_cached(
                        "SELECT EXISTS(SELECT 1 FROM agent_recall_word_terms
                     WHERE rowid=? AND agent_recall_word_terms MATCH ?)",
                    )?
                    .query_row(params![entry.id, expr], |r| r.get(0))?)
                };
                let precomputed =
                    if !has_time_window && let (Some(id), Some(slot)) = (entry.block, entry.slot) {
                        let slot = blocks.get(c, id, slot)?;
                        let projected = if entry.flags & 3 != 0 {
                            document::public_fields(
                                &slot.body,
                                &serde_json::from_str::<Vec<FieldSpan>>(&slot.fields_json)?,
                            )?
                        } else {
                            None
                        };
                        let body = projected
                            .as_ref()
                            .map_or(slot.body.as_str(), |(body, _)| body);
                        let result =
                            relevance(body, factor, entry.flags & 8 != 0, verify, &query, &stop)?;
                        if previous.is_some_and(|score| score > result.score) {
                            continue;
                        }
                        if result.matched.is_empty() {
                            continue;
                        }
                        if query.limit == Some(ranked.len())
                            && ranked.values().all(|old| {
                                old.matched.len() > result.matched.len()
                                    || (old.matched.len() == result.matched.len()
                                        && old.score > result.score)
                            })
                        {
                            continue;
                        }
                        Some(result)
                    } else {
                        None
                    };
                if !is_fixed && !ensure_live_session_cut(c, &store, session, &mut cuts, &mut gaps)?
                {
                    continue;
                }
                let mut rows = hydrate.query(params![entry.id, until])?;
                let Some(row) = rows.next()? else { continue };
                let ns_id = row.get(16)?;
                let mut message = read_message(c, row, &mut blocks)?;
                if has_time_window && let Some(task_str) = row.get::<_, Option<String>>(20)? {
                    let start_at = unsigned(row.get::<_, i64>(25)?)?;
                    let straddles = query.since.is_some_and(|s| start_at < s)
                        || query.until.is_some_and(|u| message.timestamp > u);
                    if straddles {
                        let span = index::SealedSegmentSpan {
                            run: message.run,
                            task: crate::sql::identity(task_str)?,
                            message_id: row.get::<_, String>(21)?,
                            is_thinking: row.get::<_, bool>(22)?,
                            tail_start_sequence: unsigned(row.get::<_, i64>(23)?)?,
                            tail_end_sequence: unsigned(row.get::<_, i64>(24)?)?,
                        };
                        let Some((sliced_body, sliced_ts)) = index::slice_sealed_external_segment(
                            c,
                            ns_id,
                            &span,
                            query.since,
                            query.until,
                        )?
                        else {
                            continue;
                        };
                        let sliced_len = sliced_body.len();
                        message.body = sliced_body;
                        message.timestamp = sliced_ts;
                        if let Some(first) = message.fields.first_mut() {
                            first.start = 0;
                            first.end = sliced_len;
                        }
                    }
                }
                message = public_message(message)?;
                let result = match precomputed {
                    Some(result) => result,
                    None => relevance(&message.body, factor, false, verify, &query, &stop)?,
                };
                if let Some(key) = turn
                    && result.matched.len() == query.terms.len()
                {
                    best_by_turn.insert(key, result.score);
                }
                retain_candidate(session.to_owned(), message, result, &query, &mut ranked);
            }
            Ok(query.limit == Some(ranked.len())
                && ranked
                    .values()
                    .all(|v| v.matched.len() == query.terms.len()))
        },
    )?;
    // Supplement 1: when `exclude` cuts between a superseded row (`LocalToolReturned` or
    // `CellEvent::Completed`) and its explicit `body_ref_sequence` target, or strictly inside
    // a streaming external delta segment, hydrate the visible pre-cut rows for that turn.
    if query.tool_before.is_none()
        && let Some(excl) = &query.exclude
    {
        let in_scope = excl.session_id.starts_with(&store.prefix)
            && query
                .session_id
                .as_deref()
                .is_none_or(|target| target == excl.session_id);
        if in_scope && !gaps.contains_key(&excl.session_id) {
            let visible: bool = c.query_row(
                "SELECT EXISTS(
                   SELECT 1 FROM session_control s
                   JOIN session_creations route ON route.session_id=s.id AND route.ready=1 AND route.visible=1
                   WHERE s.id=?1
                     AND NOT EXISTS(SELECT 1 FROM session_retirements retired WHERE retired.session_id=s.id AND retired.remove_session=1)
                 )",
                [&excl.session_id],
                |r| r.get(0),
            )?;
            let has_cut = if is_fixed {
                cuts.contains_key(&excl.session_id)
            } else {
                ensure_live_session_cut(c, &store, &excl.session_id, &mut cuts, &mut gaps)?
            };
            if visible
                && has_cut
                && let Some(excl_ns_id) = crate::namespace::find_id(c, &owner, &excl.session_id)?
            {
                let since = query.since.map(number).transpose()?;
                let until = query.until.map(number).transpose()?;
                let through = cuts[&excl.session_id]
                    .through_sequence
                    .min(excl.covered_through);
                let covered_i64 = number(through)?;
                let stage_visible = stages::visible_at("?3");
                let mut stmt = c.prepare_cached(&format!(
                    "SELECT {COLUMNS}
                     FROM agent_recall_messages d {ORIGINAL} {STAGES}
                     WHERE d.namespace_id=?1 AND d.turn=?2
                       AND d.sequence<=?3 AND d.body_ref_sequence>?3 AND {stage_visible}
                       AND (?4 IS NULL OR d.at>=?5) AND (?6 IS NULL OR d.at<=?7)
                       AND d.internal=0{transcript_filter}"
                ))?;
                let mut rows = stmt.query(params![
                    excl_ns_id,
                    excl.turn_id,
                    covered_i64,
                    since,
                    since,
                    until,
                    until,
                ])?;
                while let Some(row) = rows.next()? {
                    check(&stop)?;
                    let message = read_message(c, row, &mut blocks)?;
                    consider_candidate(
                        excl.session_id.clone(),
                        message,
                        &query,
                        &mut ranked,
                        &stop,
                    )?;
                }
                for seg in index::unsealed_external_segment_headers(c, excl_ns_id, through, 0)? {
                    check(&stop)?;
                    if seg.turn_id != excl.turn_id || seg.is_thinking {
                        continue;
                    }
                    if let Some(message) =
                        unsealed_message_from_header(c, excl_ns_id, &seg, query.since, query.until)?
                    {
                        consider_candidate(
                            excl.session_id.clone(),
                            message,
                            &query,
                            &mut ranked,
                            &stop,
                        )?;
                    }
                }
            }
        }
    }
    // Supplement 1b: when another reader advanced a session's Recall head past this
    // query's fixed cut, recover rows superseded (body_ref_sequence > cut) or external
    // segments sealed past the fixed cut. Runs 0 queries in steady state.
    if query.tool_before.is_none() && !advanced_sessions.is_empty() {
        let since = query.since.map(number).transpose()?;
        let until = query.until.map(number).transpose()?;
        let effective = "CASE WHEN ns.session=?7 AND d.turn=?8 THEN MIN(?2,?9) ELSE ?2 END";
        let stage_visible = stages::visible_at(effective);
        let mut sup_stmt = c.prepare_cached(&format!(
            "SELECT {COLUMNS}
             FROM agent_recall_messages d {ORIGINAL} {STAGES}
             WHERE d.namespace_id=?1
               AND d.sequence<={effective} AND d.body_ref_sequence>{effective} AND {stage_visible}
               AND (?3 IS NULL OR d.at>=?4) AND (?5 IS NULL OR d.at<=?6)
               AND d.internal=0{transcript_filter}"
        ))?;
        for (session, through) in &advanced_sessions {
            check(&stop)?;
            let Some(ns_id) = crate::namespace::find_id(c, &owner, session)? else {
                continue;
            };
            let through_i64 = number(*through)?;
            let mut rows = sup_stmt.query(params![
                ns_id,
                through_i64,
                since,
                since,
                until,
                until,
                query.exclude.as_ref().map(|x| x.session_id.as_str()),
                query.exclude.as_ref().map(|x| x.turn_id.as_str()),
                query
                    .exclude
                    .as_ref()
                    .map(|x| number(x.covered_through))
                    .transpose()?,
            ])?;
            while let Some(row) = rows.next()? {
                check(&stop)?;
                let message = read_message(c, row, &mut blocks)?;
                consider_candidate(session.clone(), message, &query, &mut ranked, &stop)?;
            }
        }
    }
    // Supplement 2: unsealed external streaming delta tails (plus segments sealed past
    // this query's fixed cut for any advanced session).
    // Uses `agent_recall_external_segments_open` and returns 0 rows in steady state.
    if query.tool_before.is_none() {
        let mut active_stmt = c.prepare_cached(
            "SELECT DISTINCT seg.namespace_id, ns.session
             FROM agent_recall_external_segments seg
             JOIN agent_namespaces ns ON ns.id=seg.namespace_id
             JOIN session_control s ON s.id=ns.session
             JOIN session_creations route
               ON route.session_id=s.id AND route.ready=1 AND route.visible=1
             WHERE ns.owner=?1 AND ns.session>=?2 AND ns.session<?3
               AND substr(ns.session,1,length(?4))=?5
               AND (?6 IS NULL OR ns.session=?7)
               AND seg.sealed=0 AND seg.tail_start_sequence IS NOT NULL
               AND NOT EXISTS(
                 SELECT 1 FROM session_retirements retired
                 WHERE retired.session_id=s.id AND retired.remove_session=1
               )",
        )?;
        let mut active_sessions: Vec<(crate::namespace::NamespaceId, String)> = active_stmt
            .query_map(
                params![
                    owner,
                    store.prefix,
                    format!("{}\u{10ffff}", store.prefix),
                    store.prefix,
                    store.prefix,
                    query.session_id,
                    query.session_id
                ],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?
            .collect::<Result<_, _>>()?;
        for (session, _) in &advanced_sessions {
            if let Some(ns_id) = crate::namespace::find_id(c, &owner, session)?
                && !active_sessions.iter().any(|(_, s)| s == session)
            {
                active_sessions.push((ns_id, session.clone()));
            }
        }
        for (ns_id, session) in active_sessions {
            check(&stop)?;
            let through = if is_fixed {
                let Some(cut) = cuts.get(&session) else {
                    continue;
                };
                cut.through_sequence
            } else {
                if !ensure_live_session_cut(c, &store, &session, &mut cuts, &mut gaps)? {
                    continue;
                }
                cuts[&session].through_sequence
            };
            for seg in index::unsealed_external_segment_headers(c, ns_id, through, 0)? {
                check(&stop)?;
                if seg.is_thinking
                    || is_excluded(query.exclude.as_ref(), &session, &seg.turn_id, seg.sequence)
                {
                    continue;
                }
                if let Some(message) =
                    unsealed_message_from_header(c, ns_id, &seg, query.since, query.until)?
                {
                    consider_candidate(session.clone(), message, &query, &mut ranked, &stop)?;
                }
            }
        }
    }
    let mut candidates = ranked.into_values().collect::<Vec<_>>();
    candidates.sort_by(rank);
    if let Some(limit) = query.limit {
        candidates.truncate(limit);
    }
    // Metadata and title visibility share this single SQL snapshot with the texts.
    let mut title_ids = vec![];
    let mut last = String::new();
    while query.tool_before.is_none() {
        check(&stop)?;
        let rows:Vec<(String,String)>=c.prepare_cached("SELECT s.id,COALESCE(json_extract(s.configuration,'$.title'),'') FROM session_control s JOIN session_creations route ON route.session_id=s.id AND route.ready=1 AND route.visible=1 WHERE s.id>? AND s.id>=? AND s.id<? AND substr(s.id,1,length(?))=? AND (? IS NULL OR s.id=?) AND NOT EXISTS(SELECT 1 FROM session_retirements r WHERE r.session_id=s.id AND r.remove_session=1) AND (? IS NULL OR COALESCE((SELECT MAX(at) FROM agent_catalog_messages m WHERE m.owner=? AND m.session=s.id),s.created_at)>=?) AND (? IS NULL OR COALESCE((SELECT MAX(at) FROM agent_catalog_messages m WHERE m.owner=? AND m.session=s.id),s.created_at)<=?) ORDER BY s.id LIMIT 128")?.query_map(params![last,store.prefix,format!("{}\u{10ffff}",store.prefix),store.prefix,store.prefix,query.session_id,query.session_id,query.since.map(number).transpose()?,owner,query.since.map(number).transpose()?,query.until.map(number).transpose()?,owner,query.until.map(number).transpose()?],|r|Ok((r.get(0)?,r.get(1)?)))?.collect::<Result<_,_>>()?;
        if rows.is_empty() {
            break;
        }
        for (id, title) in rows {
            last = id.clone();
            let title = fold(&title);
            if query.terms.iter().any(|term| title.contains(term)) {
                title_ids.push(id);
            }
        }
    }
    let mut ids = title_ids.clone();
    ids.extend(candidates.iter().map(|x| x.session.clone()));
    ids.sort();
    ids.dedup();
    let metadata = crate::session_catalog::records_in_snapshot(c, &store.catalog()?, &ids)?
        .into_iter()
        .map(|r| (r.metadata.id.clone(), r))
        .collect::<BTreeMap<_, _>>();
    let mut titles = title_ids
        .into_iter()
        .map(|id| {
            metadata
                .get(&id)
                .cloned()
                .ok_or(StoreError::SessionNotFound)
        })
        .collect::<Result<Vec<_>, _>>()?;
    titles.sort_by(|a, b| {
        b.last_message
            .as_ref()
            .map(|m| m.recorded_at)
            .unwrap_or(b.metadata.created_at)
            .cmp(
                &a.last_message
                    .as_ref()
                    .map(|m| m.recorded_at)
                    .unwrap_or(a.metadata.created_at),
            )
            .then_with(|| a.metadata.id.cmp(&b.metadata.id))
    });
    if let Some(limit) = query.limit {
        titles.truncate(limit);
    }
    let mut hits = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        check(&stop)?;
        let cut = cuts
            .get(&candidate.session)
            .ok_or(StoreError::EventConflict)?
            .clone();
        let (messages, has_more_before, has_more_after) =
            if query.transcript_only && before == 0 && after == 0 {
                (Vec::new(), false, false)
            } else {
                neighbors(
                    c,
                    &store,
                    &cut,
                    &candidate.message,
                    ContextWindow { before, after },
                    query.exclude.as_ref(),
                    false,
                    &stop,
                )?
            };
        hits.push(Hit {
            session: metadata
                .get(&candidate.session)
                .cloned()
                .ok_or(StoreError::SessionNotFound)?,
            cut,
            anchor: candidate.message,
            messages,
            matched_terms: candidate.matched,
            first_match_folded_byte: candidate.first_match_folded_byte,
            score: candidate.score,
            has_more_before,
            has_more_after,
        });
    }
    check(&stop)?;
    Ok(Batch {
        next_tool_before,
        titles,
        hits,
        gaps: gaps
            .into_iter()
            .map(|(session, reason)| format!("Session {session} was not fully read: {reason}"))
            .collect(),
    })
}
pub(crate) const RECALL_EXCLUDED_TAIL_SQL: &str = "SELECT f.run,maka_content_bytes(x.payload,x.encoding) FROM agent_session_history h INDEXED BY agent_session_history_kind JOIN agent_facts f ON f.sequence=h.sequence JOIN contents x ON x.id=f.body_content_id WHERE h.namespace_id=? AND h.kind='context_compacted' AND h.kind NOT IN ('cell','external_task_observed','external_effect') ORDER BY h.sequence DESC LIMIT 1";

pub(super) fn exclusion(
    c: &Connection,
    store: &RecallStore,
    run: RunId,
) -> Result<ExcludedTail, StoreError> {
    let bytes:Vec<u8>=c.query_row("SELECT maka_content_bytes(x.payload,x.encoding) FROM agent_run_specs r JOIN contents x ON x.id=r.spec_content_id WHERE r.run=? AND r.owner=?",params![run.to_string(),store.key()?],|r|r.get(0))?;
    let spec: RunSpec = serde_json::from_slice(&bytes)?;
    store.session(&spec.session_id)?;
    let row: Option<(String, Vec<u8>)> =
        match crate::namespace::find_id(c, &store.key()?, &spec.session_id)? {
            Some(ns_id) => c
                .query_row(RECALL_EXCLUDED_TAIL_SQL, params![ns_id], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .optional()?,
            None => None,
        };
    let covered_through = if let Some((source, bytes)) = row {
        let fact: RecordedFact = serde_json::from_slice(&bytes)?;
        let Fact::ContextCompacted { baseline } = fact.fact else {
            return Err(StoreError::EventConflict);
        };
        let source: RunId = serde_json::from_value(serde_json::Value::String(source))?;
        let compact: maka_agent_facts::context::CompactedContext =
            serde_json::from_slice(&crate::sql::owned_content(c, source, &baseline)?)?;
        compact.validate().map_err(invalid)?;
        compact.checkpoint.covered_through
    } else {
        0
    };
    Ok(ExcludedTail {
        session_id: spec.session_id,
        turn_id: spec.turn_id,
        covered_through,
    })
}
