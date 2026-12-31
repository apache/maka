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
use super::{query::STAGES, *};
use regex::{Regex, RegexBuilder};
use rusqlite::params;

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
    pub fields: Option<Vec<Field>>,
    pub transcript_filter: crate::session_history::source_tree::TranscriptFilter,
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
    use crate::session_history::source_tree::{
        ROOM_ONLY_RUN_SQL, ROOM_ONLY_TURN_SQL, ROOM_USER_SQL, TRANSCRIPT_CELL_SQL, TranscriptFilter,
    };
    let through_seq = number(cut.through_sequence)?;
    let filter_transcript = !matches!(input.transcript_filter, TranscriptFilter::All);
    let has_room = filter_transcript
        && c.prepare_cached(ROOM_USER_SQL)?
            .exists(params![ns_id, through_seq])?;
    let headers = {
        let visible = if input.include_internal {
            ""
        } else {
            " AND d.internal=0"
        };
        let cell_steps = if filter_transcript {
            TRANSCRIPT_CELL_SQL
        } else {
            ""
        };
        let cut_visible = query::row_visible_at("?2");
        let mut statement = c.prepare_cached(&format!(
            r#"SELECT d.sequence,d.ordinal,COALESCE(d.body_ref_end-COALESCE(d.body_ref_start,0),d.body_bytes),d.turn FROM agent_recall_messages d {STAGES}
             CROSS JOIN agent_session_history h ON h.namespace_id=d.namespace_id AND h.sequence=d.sequence
             WHERE d.namespace_id=?1 AND {cut_visible} AND (d.sequence,d.ordinal)>(?3,?4)
               AND h.admission_sequence>?5{visible}{cell_steps} AND d.role<>'"compaction"'
             ORDER BY d.sequence,d.ordinal LIMIT ?6"#
        ))?;
        let bounds = params![
            ns_id,
            through_seq,
            number(after.source_sequence)?,
            number(after.item_index)?,
            number(min_admission)?,
            FIND_BATCH + 1
        ];
        statement
            .query_map(bounds, |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?
    };

    enum FindEntry {
        Indexed {
            sequence: i64,
            ordinal: i64,
            size: i64,
            turn: String,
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
    for (sequence, ordinal, size, turn) in headers {
        entries.push(FindEntry::Indexed {
            sequence,
            ordinal,
            size,
            turn,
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
    let mut turn_room_only: std::collections::HashMap<String, bool> =
        std::collections::HashMap::new();
    let mut run_room_only: std::collections::HashMap<maka_agent_facts::durable::RunId, bool> =
        std::collections::HashMap::new();
    let mut blocks = blocks::BlockReader::default();
    for entry in entries {
        check(stop)?;
        match entry {
            FindEntry::Indexed {
                sequence,
                ordinal,
                size,
                turn,
            } => {
                if has_room
                    && !input
                        .transcript_filter
                        .contains_send_user_turn(turn.as_str())
                {
                    let hidden = if let Some(&cached) = turn_room_only.get(&turn) {
                        cached
                    } else {
                        let is_room_only: bool = c
                            .prepare_cached(ROOM_ONLY_TURN_SQL)?
                            .query_row(params![ns_id, &turn, through_seq], |r| r.get(0))?;
                        turn_room_only.insert(turn, is_room_only);
                        is_room_only
                    };
                    if hidden {
                        if matches.len() == 16 || !work.admit(0) {
                            next_after = position;
                            break;
                        }
                        position = Some(RowPosition {
                            source_sequence: unsigned(sequence)?,
                            item_index: unsigned(ordinal)?,
                        });
                        continue;
                    }
                }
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
                    let slot = blocks.slot(c, block_id, block_slot)?;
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
                    body = index::resolve_body_ref(
                        c,
                        ns_id,
                        seq,
                        ref_seq,
                        ref_start,
                        ref_end,
                        &mut blocks,
                    )?;
                }
                for span in fields {
                    if !input.include_internal && !span.is_public() {
                        continue;
                    }
                    if input
                        .fields
                        .as_ref()
                        .is_some_and(|allowed| !allowed.contains(&span.field))
                    {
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
                if has_room
                    && !input
                        .transcript_filter
                        .contains_send_user_turn(seg.turn_id.as_str())
                {
                    let hidden = if let Some(&cached) = run_room_only.get(&seg.run) {
                        cached
                    } else {
                        let is_room_only: bool = c
                            .prepare_cached(ROOM_ONLY_RUN_SQL)?
                            .query_row(params![seg.run.to_string(), ns_id, through_seq], |r| {
                                r.get(0)
                            })?;
                        run_room_only.insert(seg.run, is_room_only);
                        is_room_only
                    };
                    if hidden {
                        if matches.len() == 16 || !work.admit(0) {
                            next_after = position;
                            break;
                        }
                        position = Some(RowPosition {
                            source_sequence: seg.sequence,
                            item_index: 0,
                        });
                        continue;
                    }
                }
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
                if input
                    .fields
                    .as_ref()
                    .is_some_and(|allowed| !allowed.contains(&field))
                {
                    continue;
                }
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
    landmarks_selected_index(c, owner_key, cut, limit, stop, min_admission, None, None)
}

pub(crate) fn landmark_prompts_sql() -> String {
    let visible = query::row_visible_at("?2");
    format!(
        r#"SELECT d.turn,
                  COALESCE(MIN(CASE WHEN d.origin_json IS NULL THEN d.sequence END), MIN(d.sequence)) AS first
           FROM agent_recall_messages d INDEXED BY agent_recall_user_origin {STAGES}
           JOIN agent_session_history h ON h.namespace_id=d.namespace_id AND h.sequence=d.sequence
           LEFT JOIN agent_room_reply_landmarks l ON l.session=?5 AND l.turn=d.turn
           WHERE d.namespace_id=?1 AND {visible} AND d.internal=0 AND d.role='"user"'
             AND h.admission_sequence>?3
             AND (d.origin_json IS NULL OR l.turn IS NOT NULL OR d.turn IN (SELECT value FROM json_each(?4)))
           GROUP BY d.turn"#
    )
}

pub(crate) fn landmark_tail_sql() -> String {
    let visible = query::row_visible_at("?2");
    format!(
        "SELECT d.sequence,d.ordinal FROM agent_recall_messages d INDEXED BY agent_recall_turn {STAGES}
         JOIN agent_session_history h ON h.namespace_id=d.namespace_id AND h.sequence=d.sequence
         WHERE d.namespace_id=?1 AND {visible} AND d.internal=0 AND h.admission_sequence>?3 AND d.turn=?4
         ORDER BY d.sequence DESC,d.ordinal DESC LIMIT 1"
    )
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
    extra_turns_json: Option<&str>,
) -> Result<Vec<Landmark>, StoreError> {
    check(stop)?;
    if !(1..=64).contains(&limit) {
        return Err(invalid("landmark limit must be 1..=64"));
    }
    let Some(ns_id) = crate::namespace::find_id(c, owner_key, &cut.session)? else {
        return Ok(vec![]);
    };
    let prompts = landmark_prompts_sql();
    let sql = format!(
        "WITH prompts AS ({prompts}), ranked AS (
            SELECT *, row_number() OVER(ORDER BY first,turn)-1 AS ordinal, count(*) OVER() AS total
            FROM prompts
        )
        SELECT turn,first FROM ranked
        WHERE (?7 IS NULL AND (total<=?6 OR ordinal=0 OR ordinal=total-1
               OR (ordinal*(?6-1)/(total-1))<>((ordinal-1)*(?6-1)/(total-1))))
           OR ordinal IN(SELECT value FROM json_each(?7))
        ORDER BY first,turn LIMIT ?6"
    );
    let mut statement = c.prepare_cached(&sql)?;
    let mut tail = c.prepare_cached(&landmark_tail_sql())?;
    let ranks_json = ranks.map(serde_json::to_string).transpose()?;
    let through = number(cut.through_sequence)?;
    let floor = number(min_admission)?;
    let mut rows = statement.query(params![
        ns_id,
        through,
        floor,
        extra_turns_json,
        cut.session,
        i64::from(limit),
        ranks_json,
    ])?;
    let unsealed =
        index::unsealed_external_segment_headers(c, ns_id, cut.through_sequence, min_admission)?;
    let mut out = vec![];
    while let Some(row) = rows.next()? {
        check(stop)?;
        let turn: String = row.get(0)?;
        let first: i64 = row.get(1)?;
        let detail_sql = r#"SELECT ordinal,substr(maka_content_text(body,body_encoding),1,96),origin_json,block_id,block_slot FROM agent_recall_messages WHERE namespace_id=?1 AND turn=?2 AND sequence=?3 AND internal=0 AND role='"user"' ORDER BY (origin_json IS NULL) DESC, ordinal LIMIT 1"#;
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
            // Baka callers populate sanitized SendUser previews for these turns.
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
        let (last, last_ordinal) = tail.query_row(params![ns_id, through, floor, turn], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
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
        let cut_visible = query::row_visible_at("?2");
        let mut statement = c.prepare_cached(&format!(
            "SELECT d.sequence,d.ordinal FROM agent_recall_messages d {STAGES}
             WHERE d.namespace_id=?1 AND {cut_visible}
               AND (d.sequence,d.ordinal){comparison}(?3,?4) {visible}
             ORDER BY d.sequence {order},d.ordinal {order} LIMIT ?5"
        ))?;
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
    extra_turns_json: Option<&str>,
) -> Result<u64, StoreError> {
    let Some(ns_id) = crate::namespace::find_id(c, owner_key, &cut.session)? else {
        return Ok(0);
    };
    let count: i64 = c.query_row(
        &format!("SELECT COUNT(*) FROM ({})", landmark_prompts_sql()),
        params![
            ns_id,
            number(cut.through_sequence)?,
            number(min_admission)?,
            extra_turns_json,
            cut.session,
        ],
        |r| r.get(0),
    )?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_history::source_tree::{ROOM_ONLY_TURN_SQL, TranscriptFilter};

    fn migrated_memory_db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        maka_event_log::content::register_sql_functions(&db).unwrap();
        let migrations: Vec<_> = maka_event_log::ROOT_MIGRATIONS
            .iter()
            .chain(crate::MIGRATIONS)
            .copied()
            .collect();
        maka_event_log::migration::run(&db, &migrations).unwrap();
        db.execute_batch("PRAGMA foreign_keys=OFF;").unwrap();
        db
    }

    fn insert_row(
        db: &Connection,
        ns_id: i64,
        seq: i64,
        ordinal: i64,
        turn: &str,
        role: &str,
        body: &str,
        origin_json: Option<&str>,
        kind: &str,
        tool_use_id: Option<&str>,
        transcript_visible: i64,
    ) {
        let fields_json = format!(
            r#"[{{"field":"body","start":0,"end":{},"internal":false}}]"#,
            body.len()
        );
        let msg = format!("m_{seq}_{ordinal}");
        db.execute(
            "INSERT INTO agent_recall_messages(namespace_id,sequence,ordinal,run,turn,message,at,role,body,body_encoding,fields_json,fields_encoding,origin_json,internal,attachments,references_json,body_bytes,transcript_visible)
             VALUES(?1,?2,?3,?4,?5,?6,?2,?7,?8,0,?9,0,?10,0,'[]','[]',?11,?12)",
            params![
                ns_id,
                seq,
                ordinal,
                format!("run_{turn}"),
                turn,
                msg,
                role,
                body.as_bytes(),
                fields_json.as_bytes(),
                origin_json,
                body.len() as i64,
                transcript_visible,
            ],
        )
        .unwrap();
        db.execute(
            "INSERT OR IGNORE INTO agent_session_history(namespace_id,sequence,run,admission_sequence,kind,prefix_digest,tool_start,opening_message,fact_id,result_source,tool_use_id)
             VALUES(?1,?2,?3,1,?4,'',0,0,?5,0,?6)",
            params![ns_id, seq, format!("run_{turn}"), kind, msg, tool_use_id],
        )
        .unwrap();
    }

    #[test]
    fn transcript_filter_handles_skipped_ordinal_zero_hidden_cells_and_room_turns() {
        let db = migrated_memory_db();
        db.execute(
            "INSERT INTO agent_namespaces(id,owner,session) VALUES(1,'owner','sess')",
            [],
        )
        .unwrap();

        // Turn 1: visible turn where a hidden cell row matches BEFORE a visible assistant row.
        insert_row(
            &db,
            1,
            1,
            0,
            "turn_visible_with_cell",
            r#""user""#,
            "hello world",
            None,
            "model_observed",
            None,
            1,
        );
        insert_row(
            &db,
            1,
            2,
            0,
            "turn_visible_with_cell",
            r#""assistant""#,
            "needle in hidden cell",
            None,
            "cell",
            None,
            0,
        );
        insert_row(
            &db,
            1,
            3,
            0,
            "turn_visible_with_cell",
            r#""assistant""#,
            "needle in visible reply",
            None,
            "model_observed",
            None,
            1,
        );

        // Turn 2: multi-message admission where ordinal 0 was skipped and only ordinal 1 exists.
        insert_row(
            &db,
            1,
            4,
            1,
            "turn_ordinal_one",
            r#""user""#,
            "needle at ordinal one",
            None,
            "model_observed",
            None,
            1,
        );

        // Turn 3: room-only turn (room user + work_facts_delta + assistant reply).
        insert_row(
            &db,
            1,
            5,
            0,
            "turn_room_only",
            r#""user""#,
            "needle in room user",
            Some(r#"{"kind":"room"}"#),
            "model_observed",
            None,
            1,
        );
        insert_row(
            &db,
            1,
            6,
            0,
            "turn_room_only",
            r#""user""#,
            "delta",
            Some(r#"{"kind":"work_facts_delta"}"#),
            "model_observed",
            None,
            1,
        );
        insert_row(
            &db,
            1,
            7,
            0,
            "turn_room_only",
            r#""assistant""#,
            "needle in room reply",
            None,
            "model_observed",
            None,
            1,
        );

        // Turn 4: mixed turn (room user + ordinary user) remains visible in chat.
        insert_row(
            &db,
            1,
            8,
            0,
            "turn_mixed",
            r#""user""#,
            "room ping",
            Some(r#"{"kind":"room"}"#),
            "model_observed",
            None,
            1,
        );
        insert_row(
            &db,
            1,
            9,
            0,
            "turn_mixed",
            r#""user""#,
            "ordinary follow-up",
            None,
            "model_observed",
            None,
            1,
        );
        insert_row(
            &db,
            1,
            10,
            0,
            "turn_mixed",
            r#""assistant""#,
            "needle in mixed reply",
            None,
            "model_observed",
            None,
            1,
        );

        let cut = HistoryCut {
            owner: maka_agent_facts::durable::RunOwner {
                deployment: uuid::Uuid::nil(),
                namespace: maka_plugin_core::composition::InstanceId(vec![uuid::Uuid::nil()]),
            },
            session: "sess".into(),
            through_sequence: 10,
            digest: String::new(),
        };
        let stop = CancellationToken::new();

        let run_find = |filter: TranscriptFilter| {
            let mut work = FindWork::default();
            let (page, _) = find_index(
                &db,
                "owner",
                &cut,
                Find {
                    after: None,
                    query: "needle".into(),
                    case_sensitive: false,
                    whole_word: false,
                    include_internal: true,
                    fields: None,
                    transcript_filter: filter,
                },
                &stop,
                0,
                &mut work,
            )
            .unwrap();
            page.matches
                .into_iter()
                .map(|m| (m.position.source_sequence, m.position.item_index))
                .collect::<Vec<_>>()
        };

        // TranscriptFilter::All returns every matching row including hidden cell and room-only turn.
        assert_eq!(
            run_find(TranscriptFilter::All),
            vec![(2, 0), (3, 0), (4, 1), (5, 0), (7, 0), (10, 0)]
        );

        // TranscriptFilter::Chat skips only the hidden cell row (2,0) and room-only turn (5,0)/(7,0),
        // keeping the sibling visible row (3,0), skipped-ordinal-zero row (4,1), and mixed turn (10,0).
        assert_eq!(
            run_find(TranscriptFilter::Chat),
            vec![(3, 0), (4, 1), (10, 0)]
        );

        // TranscriptFilter::BakaChat re-includes send_user_turns while still hiding cell row (2,0).
        assert_eq!(
            run_find(TranscriptFilter::baka_chat(vec![
                "turn_room_only".to_owned(),
            ])),
            vec![(3, 0), (4, 1), (5, 0), (7, 0), (10, 0)]
        );
    }

    #[test]
    fn baka_chat_multi_batch_paging_filters_with_sorted_send_user_turns() {
        let db = migrated_memory_db();
        db.execute(
            "INSERT INTO agent_namespaces(id,owner,session) VALUES(1,'owner','sess')",
            [],
        )
        .unwrap();

        // Populate 80 turns (160 rows, > 2x FIND_BATCH=64) of Room-only turns so find_index
        // must advance across multiple 64-doc batches before reaching late hits.
        let mut seq = 1i64;
        for t in 0..80 {
            let turn = format!("turn_{t:03}");
            let body = if t == 10 || t == 75 || t == 78 {
                "target needle"
            } else {
                "filler"
            };
            insert_row(
                &db,
                1,
                seq,
                0,
                &turn,
                r#""user""#,
                "room wake",
                Some(r#"{"kind":"room"}"#),
                "model_observed",
                None,
                1,
            );
            seq += 1;
            insert_row(
                &db,
                1,
                seq,
                0,
                &turn,
                r#""assistant""#,
                body,
                None,
                "model_observed",
                None,
                1,
            );
            seq += 1;
        }
        let through = (seq - 1) as u64;
        // Pass unsorted + duplicate turns to confirm SortedTurnIds enforces binary-search order.
        let filter = TranscriptFilter::baka_chat(vec![
            "turn_078".to_owned(),
            "turn_010".to_owned(),
            "turn_078".to_owned(),
        ]);
        let cut = HistoryCut {
            owner: maka_agent_facts::durable::RunOwner {
                deployment: uuid::Uuid::nil(),
                namespace: maka_plugin_core::composition::InstanceId(vec![uuid::Uuid::nil()]),
            },
            session: "sess".into(),
            through_sequence: through,
            digest: String::new(),
        };
        let stop = CancellationToken::new();
        let mut after = None;
        let mut found = Vec::new();
        let mut batches = 0usize;
        loop {
            batches += 1;
            let mut work = FindWork::default();
            let (page, _) = find_index(
                &db,
                "owner",
                &cut,
                Find {
                    after,
                    query: "needle".to_owned(),
                    case_sensitive: false,
                    whole_word: false,
                    include_internal: false,
                    fields: Some(vec![Field::Body]),
                    transcript_filter: filter.clone(),
                },
                &stop,
                0,
                &mut work,
            )
            .unwrap();
            for m in page.matches {
                found.push(m.position.source_sequence);
            }
            match page.next_after {
                Some(cursor) => after = Some(cursor),
                None => break,
            }
        }
        assert!(batches >= 3, "expected at least 3 batches, got {batches}");
        // turn_010 assistant is seq 22; turn_075 is hidden; turn_078 assistant is seq 158.
        assert_eq!(found, vec![22, 158]);
    }

    #[test]
    fn room_only_turn_sql_scales_linearly_across_turns() {
        let measure_steps = |turn_count: i64| {
            let db = migrated_memory_db();
            db.execute(
                "INSERT INTO agent_namespaces(id,owner,session) VALUES(1,'owner','sess')",
                [],
            )
            .unwrap();
            let mut seq = 1i64;
            for t in 0..turn_count {
                let turn = format!("t_{t}");
                let origin = if t % 2 == 0 {
                    Some(r#"{"kind":"room"}"#)
                } else {
                    None
                };
                insert_row(
                    &db,
                    1,
                    seq,
                    0,
                    &turn,
                    r#""user""#,
                    "prompt",
                    origin,
                    "model_observed",
                    None,
                    1,
                );
                seq += 1;
                insert_row(
                    &db,
                    1,
                    seq,
                    0,
                    &turn,
                    r#""assistant""#,
                    "needle",
                    None,
                    "model_observed",
                    None,
                    1,
                );
                seq += 1;
            }
            let through = seq - 1;
            let mut stmt = db.prepare(ROOM_ONLY_TURN_SQL).unwrap();
            let mut total_steps = 0i64;
            let mut hidden_count = 0i64;
            for t in 0..turn_count {
                let turn = format!("t_{t}");
                let hidden: bool = stmt
                    .query_row(params![1, &turn, through], |r| r.get(0))
                    .unwrap();
                if hidden {
                    hidden_count += 1;
                }
                total_steps += i64::from(stmt.reset_status(rusqlite::StatementStatus::VmStep));
            }
            assert_eq!(hidden_count, turn_count / 2);
            total_steps
        };

        let steps_128 = measure_steps(128);
        let steps_256 = measure_steps(256);
        let steps_512 = measure_steps(512);
        assert!(
            steps_256 < steps_128 * 3,
            "expected linear scaling 128->256 turns, got {steps_128} -> {steps_256} VM steps"
        );
        assert!(
            steps_512 < steps_256 * 3,
            "expected linear scaling 256->512 turns, got {steps_256} -> {steps_512} VM steps"
        );
    }
}
