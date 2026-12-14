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
use regex::{Regex, RegexBuilder};
use rusqlite::{ToSql, params, params_from_iter};

const FIND_BATCH: u32 = 64;
/// Request-local verification work, shared across historical tree sections.
#[derive(Clone, Copy, Default)]
pub(crate) struct FindWork {
    documents: u32,
    bytes: u64,
    stopped: bool,
}
impl FindWork {
    pub(crate) fn admit(&mut self, bytes: u64) -> bool {
        // One oversized first document still makes forward progress, as before.
        if self.documents == FIND_BATCH
            || (self.documents > 0 && self.bytes.saturating_add(bytes) > 16 * 1024 * 1024)
        {
            self.stopped = true;
            return false;
        }
        self.documents += 1;
        self.bytes = self.bytes.saturating_add(bytes);
        true
    }
    pub(crate) fn stopped(self) -> bool {
        self.stopped
    }
}
pub struct Find {
    pub after: Option<RowPosition>,
    pub query: String,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub include_internal: bool,
}
pub struct Found {
    pub position: RowPosition,
    pub field: Field,
    pub preview: String,
}
pub struct FindPage {
    pub matches: Vec<Found>,
    pub next_after: Option<RowPosition>,
}
pub struct Landmark {
    pub turn_id: String,
    pub position: RowPosition,
    pub last_position: RowPosition,
    pub label: String,
    pub origin: Option<maka_agent_facts::message::MessageOrigin>,
}
pub(super) struct ReadFind(
    pub RecallStore,
    pub HistoryCut,
    pub Find,
    pub CancellationToken,
);
impl Query for ReadFind {
    type Output = FindPage;
    fn execute(self, c: &Connection) -> Result<FindPage, StoreError> {
        let Self(store, cut, input, stop) = self;
        check(&stop)?;
        query::checked_cut(c, &store, &cut)?;
        let mut work = FindWork::default();
        find_index(c, &store.key()?, &cut, input, &stop, 0, &mut work).map(|(page, _)| page)
    }
}
/// Callers validate their own real scoped cut before entering this shared index.
pub(crate) fn find_index(
    c: &Connection,
    owner_key: &str,
    cut: &HistoryCut,
    input: Find,
    stop: &CancellationToken,
    min_admission: u64,
    work: &mut FindWork,
) -> Result<(FindPage, Option<RowPosition>), StoreError> {
    if input.query.is_empty()
        || input
            .after
            .is_some_and(|p| p.source_sequence > cut.through_sequence)
    {
        return Err(invalid("invalid history search"));
    }
    let escaped = regex::escape(&input.query);
    let pattern = if input.whole_word {
        format!(r"\b{{start-half}}{escaped}\b{{end-half}}")
    } else {
        escaped
    };
    let matcher = RegexBuilder::new(&pattern)
        .case_insensitive(!input.case_sensitive)
        .build()
        .map_err(|e| invalid(e.to_string()))?;
    let ns_id = crate::namespace::find_id(c, owner_key, &cut.session)?;
    let all_unsealed = match ns_id {
        Some(ns_id) => {
            index::unsealed_external_segment_headers(c, ns_id, cut.through_sequence, min_admission)?
        }
        None => Vec::new(),
    };
    if let Some(after) = input.after {
        let exists: bool = match ns_id {
            Some(ns_id) => c.query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_recall_messages WHERE namespace_id=? AND sequence=? AND ordinal=?)",
                params![ns_id, number(after.source_sequence)?, number(after.item_index)?],
                |r| r.get(0),
            )?,
            None => false,
        };
        let in_unsealed = after.item_index == 0
            && all_unsealed
                .iter()
                .any(|seg| seg.sequence == after.source_sequence);
        if !exists && !in_unsealed {
            return Err(invalid(
                "history search cursor is not an indexed source row",
            ));
        }
    }
    let Some(ns_id) = ns_id else {
        check(stop)?;
        return Ok((
            FindPage {
                matches: Vec::new(),
                next_after: None,
            },
            input.after,
        ));
    };
    let after = input.after.unwrap_or(RowPosition {
        source_sequence: 0,
        item_index: 0,
    });
    let unsealed: Vec<index::ExternalSegmentHeader> = all_unsealed
        .into_iter()
        .filter(|seg| {
            (seg.sequence, 0) > (after.source_sequence, after.item_index)
                && (input.include_internal || !seg.is_thinking)
        })
        .collect();
    // Wide global postings cost more than walking a session's ordered rows.
    let (skip_indexed, candidate_ids) = if input.after.is_none()
        && let Some(expression) = terms::find_expression(&input.query, input.case_sensitive)
    {
        let mut statement = c.prepare_cached(
            "SELECT rowid FROM agent_recall_terms WHERE agent_recall_terms MATCH ? LIMIT ?",
        )?;
        let raw_rowids = statement
            .query_map(params![expression, FIND_BATCH + 1], |row| {
                row.get::<_, i64>(0)
            })?
            .collect::<Result<Vec<_>, _>>()?;
        if raw_rowids.is_empty() {
            if unsealed.is_empty() {
                check(stop)?;
                return Ok((
                    FindPage {
                        matches: Vec::new(),
                        next_after: None,
                    },
                    None,
                ));
            }
            (true, None)
        } else if raw_rowids.len() <= FIND_BATCH as usize {
            let mut ids = Vec::new();
            let mut block_ids = Vec::new();
            for rowid in raw_rowids {
                if rowid < 0 {
                    ids.push(-rowid);
                } else {
                    block_ids.push(rowid);
                }
            }
            if !block_ids.is_empty() {
                let mut expand = c.prepare_cached(
                    "SELECT id FROM agent_recall_messages INDEXED BY agent_recall_messages_block
                     WHERE block_id IN (SELECT value FROM json_each(?1)) AND namespace_id = ?2",
                )?;
                let expanded = expand
                    .query_map(params![serde_json::to_string(&block_ids)?, ns_id], |r| {
                        r.get::<_, i64>(0)
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                ids.extend(expanded);
            }
            if ids.is_empty() {
                if unsealed.is_empty() {
                    check(stop)?;
                    return Ok((
                        FindPage {
                            matches: Vec::new(),
                            next_after: None,
                        },
                        None,
                    ));
                }
                (true, None)
            } else {
                let extra =
                    index::superseded_rows_for_targets(c, ns_id, &ids, cut.through_sequence)?;
                ids.extend(extra);
                ids.sort_unstable();
                ids.dedup();
                (false, Some(ids))
            }
        } else {
            (false, None)
        }
    } else {
        (false, None)
    };
    // Fetch headers before bodies, keeping one oversized source from multiplying
    // memory with the next 64 sources. The first row may itself exceed the budget.
    let headers = if skip_indexed {
        Vec::new()
    } else {
        let visible = if input.include_internal {
            ""
        } else {
            " AND d.internal=0"
        };
        let source = if candidate_ids.is_some() {
            "json_each(?7) candidate CROSS JOIN agent_recall_messages d ON d.id=candidate.value"
        } else {
            "agent_recall_messages d"
        };
        let mut statement = c.prepare_cached(&format!(
            r#"SELECT d.sequence,d.ordinal,COALESCE(d.body_ref_end-COALESCE(d.body_ref_start,0),d.body_bytes) FROM {source}
             CROSS JOIN agent_session_history h ON h.namespace_id=d.namespace_id AND h.sequence=d.sequence
             WHERE d.namespace_id=?1 AND d.sequence<=?2 AND (d.sequence,d.ordinal)>(?3,?4)
               AND h.admission_sequence>?5 AND (d.body_ref_sequence IS NULL OR d.body_ref_sequence>?2){visible} AND d.role<>'"compaction"'
             ORDER BY d.sequence,d.ordinal LIMIT ?6"#
        ))?;
        let encoded = candidate_ids
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let bounds = params![
            ns_id,
            number(cut.through_sequence)?,
            number(after.source_sequence)?,
            number(after.item_index)?,
            number(min_admission)?,
            FIND_BATCH + 1
        ];
        statement
            .query_map(
                params_from_iter(
                    bounds
                        .iter()
                        .copied()
                        .chain(encoded.as_ref().map(|ids| ids as &dyn ToSql)),
                ),
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                },
            )?
            .collect::<Result<Vec<_>, _>>()?
    };

    enum FindEntry {
        Indexed {
            sequence: i64,
            ordinal: i64,
            size: i64,
        },
        Unsealed(index::ExternalSegmentHeader),
    }
    impl FindEntry {
        fn sort_key(&self) -> Result<(u64, u64), StoreError> {
            match self {
                Self::Indexed {
                    sequence, ordinal, ..
                } => Ok((unsigned(*sequence)?, unsigned(*ordinal)?)),
                Self::Unsealed(seg) => Ok((seg.sequence, 0)),
            }
        }
    }
    let mut entries = Vec::with_capacity(headers.len() + unsealed.len());
    for (sequence, ordinal, size) in headers {
        entries.push(FindEntry::Indexed {
            sequence,
            ordinal,
            size,
        });
    }
    for seg in unsealed {
        entries.push(FindEntry::Unsealed(seg));
    }
    entries.sort_by_key(|entry| match entry {
        FindEntry::Indexed {
            sequence, ordinal, ..
        } => (*sequence as u64, *ordinal as u64),
        FindEntry::Unsealed(seg) => (seg.sequence, 0),
    });
    for entry in &entries {
        let _ = entry.sort_key()?;
    }
    let mut matches = vec![];
    let mut next_after = None;
    let mut position = input.after;
    let mut statement = c.prepare_cached(
        "SELECT maka_content_text(body,body_encoding),maka_content_text(fields_json,fields_encoding),body_ref_sequence,body_ref_start,body_ref_end,block_id,block_slot FROM agent_recall_messages WHERE namespace_id=? AND sequence=? AND ordinal=?"
    )?;
    for entry in entries {
        check(stop)?;
        match entry {
            FindEntry::Indexed {
                sequence,
                ordinal,
                size,
                ..
            } => {
                let size = unsigned(size)?;
                if matches.len() == 16 || !work.admit(size) {
                    next_after = position;
                    break;
                }
                let seq = unsigned(sequence)?;
                let locator = RowPosition {
                    source_sequence: seq,
                    item_index: unsigned(ordinal)?,
                };
                let mut rows = statement.query(params![ns_id, sequence, ordinal])?;
                let row = rows.next()?.ok_or(StoreError::EventConflict)?;
                let (mut body, fields_json) = if let (Some(block_id), Some(block_slot)) =
                    (row.get::<_, Option<i64>>(5)?, row.get::<_, Option<i64>>(6)?)
                {
                    let slot = blocks::load_slot(c, block_id, block_slot)?;
                    (slot.body, slot.fields_json)
                } else {
                    (row.get::<_, String>(0)?, row.get::<_, String>(1)?)
                };
                let fields: Vec<FieldSpan> = serde_json::from_str(&fields_json)?;
                let ref_seq: Option<i64> = row.get(2)?;
                let ref_start: Option<i64> = row.get(3)?;
                let ref_end: Option<i64> = row.get(4)?;
                position = Some(locator);
                if let Some(ref_seq) = ref_seq {
                    if unsigned(ref_seq)? <= cut.through_sequence {
                        continue;
                    }
                    body = index::resolve_body_ref(c, ns_id, seq, ref_seq, ref_start, ref_end)?;
                }
                for span in fields {
                    if span.internal && !input.include_internal {
                        continue;
                    }
                    let text = body.get(span.start..span.end).ok_or_else(|| {
                        invalid("Recall source field span corrupt; explicit rebuild required")
                    })?;
                    if let Some(preview) = preview(text, &matcher) {
                        matches.push(Found {
                            position: locator,
                            field: span.field,
                            preview,
                        });
                        break;
                    }
                }
            }
            FindEntry::Unsealed(seg) => {
                if matches.len() == 16 || !work.admit(seg.tail_bytes) {
                    next_after = position;
                    break;
                }
                let locator = RowPosition {
                    source_sequence: seg.sequence,
                    item_index: 0,
                };
                position = Some(locator);

                let Some(delta) = index::hydrate_external_segment(c, ns_id, &seg, None, None)?
                else {
                    continue;
                };
                let body = delta.body;
                let field = if delta.is_thinking {
                    Field::Thinking
                } else {
                    Field::Body
                };
                if let Some(preview) = preview(&body, &matcher) {
                    matches.push(Found {
                        position: locator,
                        field,
                        preview,
                    });
                }
            }
        }
    }
    check(stop)?;
    Ok((
        FindPage {
            matches,
            next_after,
        },
        position,
    ))
}

fn preview(value: &str, matcher: &Regex) -> Option<String> {
    let found = matcher.find(value)?.start();
    let start = value.floor_char_boundary(found.saturating_sub(64));
    let end = value.floor_char_boundary(start.saturating_add(378).min(value.len()));
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    out.extend(
        value[start..end]
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c }),
    );
    if end < value.len() {
        out.push('…');
    }
    Some(out)
}
pub(super) struct ReadLandmarks(
    pub RecallStore,
    pub HistoryCut,
    pub u32,
    pub CancellationToken,
);
impl Query for ReadLandmarks {
    type Output = Vec<Landmark>;
    fn execute(self, c: &Connection) -> Result<Vec<Landmark>, StoreError> {
        let Self(store, cut, limit, stop) = self;
        check(&stop)?;
        if !(1..=64).contains(&limit) {
            return Err(invalid("landmark limit must be 1..=64"));
        }
        query::checked_cut(c, &store, &cut)?;
        landmarks_index(c, &store.key()?, &cut, limit, &stop, 0)
    }
}
pub(crate) fn landmarks_index(
    c: &Connection,
    owner_key: &str,
    cut: &HistoryCut,
    limit: u32,
    stop: &CancellationToken,
    min_admission: u64,
) -> Result<Vec<Landmark>, StoreError> {
    landmarks_selected_index(c, owner_key, cut, limit, stop, min_admission, None, &[])
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn landmarks_selected_index(
    c: &Connection,
    owner_key: &str,
    cut: &HistoryCut,
    limit: u32,
    stop: &CancellationToken,
    min_admission: u64,
    ranks: Option<&[u64]>,
    extra_turns: &[String],
) -> Result<Vec<Landmark>, StoreError> {
    check(stop)?;
    if !(1..=64).contains(&limit) {
        return Err(invalid("landmark limit must be 1..=64"));
    }
    let Some(ns_id) = crate::namespace::find_id(c, owner_key, &cut.session)? else {
        return Ok(vec![]);
    };
    let has_extra = !extra_turns.is_empty();
    let extra_json = has_extra
        .then(|| serde_json::to_string(extra_turns))
        .transpose()?;
    let sql = if has_extra {
        "WITH prompts AS (
        SELECT d.turn,
               COALESCE(
                   MIN(CASE WHEN d.origin_json IS NULL THEN d.sequence END),
                   MIN(d.sequence)
               ) AS first
        FROM agent_recall_messages d
        WHERE d.namespace_id=?1 AND d.sequence<=?2 AND d.internal=0
          AND d.role='\"user\"'
          AND (d.origin_json IS NULL OR d.turn IN (SELECT value FROM json_each(?6)))
          AND EXISTS(SELECT 1 FROM agent_session_history h
                     WHERE h.namespace_id=d.namespace_id AND h.sequence=d.sequence
                       AND h.admission_sequence>?4)
        GROUP BY d.turn
    ), ranked AS (
        SELECT *, row_number() OVER(ORDER BY first,turn)-1 AS ordinal, count(*) OVER() AS total
        FROM prompts
    ), sampled AS (
        SELECT * FROM ranked
        WHERE (?5 IS NULL AND (total<=?3 OR ordinal=0 OR ordinal=total-1
               OR (ordinal*(?3-1)/(total-1))<>((ordinal-1)*(?3-1)/(total-1))))
           OR ordinal IN(SELECT value FROM json_each(?5))
        ORDER BY first,turn LIMIT ?3
    )
    SELECT s.turn, s.first, (
        SELECT d.sequence FROM agent_recall_messages d INDEXED BY agent_recall_turn
        WHERE d.namespace_id=?1 AND d.turn=s.turn AND d.sequence<=?2 AND d.internal=0
          AND EXISTS(SELECT 1 FROM agent_session_history h
                     WHERE h.namespace_id=d.namespace_id AND h.sequence=d.sequence
                       AND h.admission_sequence>?4)
        ORDER BY d.sequence DESC LIMIT 1
    )
    FROM sampled s ORDER BY s.first,s.turn"
    } else {
        "WITH prompts AS (
        SELECT d.turn, MIN(d.sequence) AS first
        FROM agent_recall_messages d
        WHERE d.namespace_id=?1 AND d.sequence<=?2 AND d.internal=0
          AND d.role='\"user\"' AND d.origin_json IS NULL
          AND EXISTS(SELECT 1 FROM agent_session_history h
                     WHERE h.namespace_id=d.namespace_id AND h.sequence=d.sequence
                       AND h.admission_sequence>?4)
        GROUP BY d.turn
    ), ranked AS (
        SELECT *, row_number() OVER(ORDER BY first,turn)-1 AS ordinal, count(*) OVER() AS total
        FROM prompts
    ), sampled AS (
        SELECT * FROM ranked
        WHERE (?5 IS NULL AND (total<=?3 OR ordinal=0 OR ordinal=total-1
               OR (ordinal*(?3-1)/(total-1))<>((ordinal-1)*(?3-1)/(total-1))))
           OR ordinal IN(SELECT value FROM json_each(?5))
        ORDER BY first,turn LIMIT ?3
    )
    SELECT s.turn, s.first, (
        SELECT d.sequence FROM agent_recall_messages d INDEXED BY agent_recall_turn
        WHERE d.namespace_id=?1 AND d.turn=s.turn AND d.sequence<=?2 AND d.internal=0
          AND EXISTS(SELECT 1 FROM agent_session_history h
                     WHERE h.namespace_id=d.namespace_id AND h.sequence=d.sequence
                       AND h.admission_sequence>?4)
        ORDER BY d.sequence DESC LIMIT 1
    )
    FROM sampled s ORDER BY s.first,s.turn"
    };
    let mut statement = c.prepare_cached(sql)?;
    let ranks_json = ranks.map(serde_json::to_string).transpose()?;
    let mut rows = if has_extra {
        statement.query(params![
            ns_id,
            number(cut.through_sequence)?,
            i64::from(limit),
            number(min_admission)?,
            ranks_json,
            extra_json,
        ])?
    } else {
        statement.query(params![
            ns_id,
            number(cut.through_sequence)?,
            i64::from(limit),
            number(min_admission)?,
            ranks_json,
        ])?
    };
    let unsealed =
        index::unsealed_external_segment_headers(c, ns_id, cut.through_sequence, min_admission)?;
    let mut out = vec![];
    while let Some(row) = rows.next()? {
        check(stop)?;
        let turn: String = row.get(0)?;
        let first: i64 = row.get(1)?;
        let last: i64 = row.get(2)?;
        let detail_sql = if has_extra {
            r#"SELECT ordinal,substr(maka_content_text(body,body_encoding),1,96),origin_json,block_id,block_slot FROM agent_recall_messages WHERE namespace_id=? AND turn=? AND sequence=? AND internal=0 AND role='"user"' ORDER BY (origin_json IS NULL) DESC, ordinal LIMIT 1"#
        } else {
            r#"SELECT ordinal,substr(maka_content_text(body,body_encoding),1,96),origin_json,block_id,block_slot FROM agent_recall_messages WHERE namespace_id=? AND turn=? AND sequence=? AND internal=0 AND role='"user"' AND origin_json IS NULL ORDER BY ordinal LIMIT 1"#
        };
        let (ordinal, inline_body, origin_raw, block_id, block_slot): (
            i64,
            String,
            Option<String>,
            Option<i64>,
            Option<i64>,
        ) = c.query_row(detail_sql, params![ns_id, turn, first], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?;
        let origin: Option<maka_agent_facts::message::MessageOrigin> =
            origin_raw.map(|s| serde_json::from_str(&s)).transpose()?;
        let label = if origin.is_some() {
            // Never expose internal host-authored wake-up prompt text in landmark labels;
            // Bot callers populate sanitized SendUser previews for these turns.
            String::new()
        } else {
            let body = if let (Some(bid), Some(bslot)) = (block_id, block_slot) {
                blocks::load_slot(c, bid, bslot)?
                    .body
                    .chars()
                    .take(96)
                    .collect::<String>()
            } else {
                inline_body
            };
            landmark_label(&body)
        };
        let last_ordinal:i64=c.query_row("SELECT MAX(ordinal) FROM agent_recall_messages WHERE namespace_id=? AND turn=? AND sequence=? AND internal=0",params![ns_id,turn,last],|r|r.get(0))?;
        let mut last_position = RowPosition {
            source_sequence: unsigned(last)?,
            item_index: unsigned(last_ordinal)?,
        };
        for seg in &unsealed {
            if !seg.is_thinking
                && seg.turn_id == turn
                && seg.sequence > last_position.source_sequence
            {
                last_position = RowPosition {
                    source_sequence: seg.sequence,
                    item_index: 0,
                };
            }
        }
        out.push(Landmark {
            turn_id: turn,
            position: RowPosition {
                source_sequence: unsigned(first)?,
                item_index: unsigned(ordinal)?,
            },
            last_position,
            label,
            origin,
        });
    }
    check(stop)?;
    Ok(out)
}

pub(super) struct ReadPositions(
    pub RecallStore,
    pub HistoryCut,
    pub Option<RowPosition>,
    pub bool,
    pub bool,
    pub u32,
    pub CancellationToken,
);
impl Query for ReadPositions {
    type Output = Vec<RowPosition>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let Self(store, cut, anchor, reverse, include_internal, limit, stop) = self;
        check(&stop)?;
        query::checked_cut(c, &store, &cut)?;
        if !(1..=256).contains(&limit)
            || anchor.is_some_and(|p| p.source_sequence > cut.through_sequence)
        {
            return Err(invalid("invalid indexed history window"));
        }
        let ns_id = crate::namespace::find_id(c, &store.key()?, &cut.session)?;
        let unsealed = match ns_id {
            Some(ns_id) => {
                index::unsealed_external_segment_headers(c, ns_id, cut.through_sequence, 0)?
            }
            None => Vec::new(),
        };
        if let Some(anchor) = anchor {
            let exists: bool = match ns_id {
                Some(ns_id) => c.query_row(
                    "SELECT EXISTS(SELECT 1 FROM agent_recall_messages WHERE namespace_id=? AND sequence=? AND ordinal=?)",
                    params![ns_id, number(anchor.source_sequence)?, number(anchor.item_index)?],
                    |r| r.get(0),
                )?,
                None => false,
            };
            let in_unsealed = anchor.item_index == 0
                && unsealed
                    .iter()
                    .any(|seg| seg.sequence == anchor.source_sequence);
            if !exists && !in_unsealed {
                return Err(invalid("history window anchor is not a source row"));
            }
        }
        let Some(ns_id) = ns_id else {
            return Ok(vec![]);
        };
        let (comparison, order) = if reverse {
            ("<=", "DESC")
        } else {
            (">=", "ASC")
        };
        let bound = anchor.unwrap_or(if reverse {
            RowPosition {
                source_sequence: cut.through_sequence,
                item_index: u64::try_from(i64::MAX).expect("positive maximum"),
            }
        } else {
            RowPosition {
                source_sequence: 0,
                item_index: 0,
            }
        });
        let visible = if include_internal {
            ""
        } else {
            "AND d.internal=0"
        };
        let mut statement=c.prepare_cached(&format!("SELECT d.sequence,d.ordinal FROM agent_recall_messages d WHERE d.namespace_id=? AND d.sequence<=? AND (d.sequence,d.ordinal){comparison}(?,?) {visible} ORDER BY d.sequence {order},d.ordinal {order} LIMIT ?"))?;
        let mut rows = statement.query(params![
            ns_id,
            number(cut.through_sequence)?,
            number(bound.source_sequence)?,
            number(bound.item_index)?,
            i64::from(limit)
        ])?;
        let mut positions = vec![];
        while let Some(row) = rows.next()? {
            check(&stop)?;
            positions.push(RowPosition {
                source_sequence: unsigned(row.get(0)?)?,
                item_index: unsigned(row.get(1)?)?,
            });
        }
        if !unsealed.is_empty() {
            let bound_key = (bound.source_sequence, bound.item_index);
            for seg in unsealed {
                if !include_internal && seg.is_thinking {
                    continue;
                }
                let pos = RowPosition {
                    source_sequence: seg.sequence,
                    item_index: 0,
                };
                let key = (pos.source_sequence, pos.item_index);
                let in_range = if reverse {
                    key <= bound_key
                } else {
                    key >= bound_key
                };
                if in_range && !positions.contains(&pos) {
                    positions.push(pos);
                }
            }
            if reverse {
                positions.sort_by(|a, b| {
                    (b.source_sequence, b.item_index).cmp(&(a.source_sequence, a.item_index))
                });
            } else {
                positions.sort_by(|a, b| {
                    (a.source_sequence, a.item_index).cmp(&(b.source_sequence, b.item_index))
                });
            }
            positions.truncate(limit as usize);
        }
        Ok(positions)
    }
}

pub(crate) fn landmarks_count_index(
    c: &Connection,
    owner_key: &str,
    cut: &HistoryCut,
    min_admission: u64,
    extra_turns: &[String],
) -> Result<u64, StoreError> {
    let Some(ns_id) = crate::namespace::find_id(c, owner_key, &cut.session)? else {
        return Ok(0);
    };
    let count: i64 = if extra_turns.is_empty() {
        c.query_row(
            "SELECT COUNT(*) FROM(SELECT d.turn FROM agent_recall_messages d JOIN agent_session_history h ON h.namespace_id=d.namespace_id AND h.sequence=d.sequence WHERE d.namespace_id=? AND d.sequence<=? AND h.admission_sequence>? AND d.internal=0 AND d.role='\"user\"' AND d.origin_json IS NULL GROUP BY d.turn)",
            params![ns_id, number(cut.through_sequence)?, number(min_admission)?],
            |r| r.get(0),
        )?
    } else {
        let extra_json = serde_json::to_string(extra_turns)?;
        c.query_row(
            "SELECT COUNT(*) FROM(SELECT d.turn FROM agent_recall_messages d JOIN agent_session_history h ON h.namespace_id=d.namespace_id AND h.sequence=d.sequence WHERE d.namespace_id=?1 AND d.sequence<=?2 AND h.admission_sequence>?3 AND d.internal=0 AND d.role='\"user\"' AND (d.origin_json IS NULL OR d.turn IN (SELECT value FROM json_each(?4))) GROUP BY d.turn)",
            params![
                ns_id,
                number(cut.through_sequence)?,
                number(min_admission)?,
                extra_json,
            ],
            |r| r.get(0),
        )?
    };
    unsigned(count)
}
pub(crate) fn landmark_ranks(total: u64, limit: u32) -> Vec<u64> {
    if total <= u64::from(limit) {
        return (0..total).collect();
    }
    if limit == 1 {
        return vec![0];
    }
    (0..u64::from(limit))
        .map(|i| {
            ((u128::from(i) * u128::from(total - 1) + u128::from(limit - 2))
                / u128::from(limit - 1)) as u64
        })
        .collect()
}
