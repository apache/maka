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
pub(super) struct Latest(pub(super) HistoryNamespace, pub(super) HistoryCut);
impl Query for Latest {
    type Output = Option<RunSource>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let (_, Some(namespace_id)) =
            sql::validate_cut_resolved(c, &self.0.owner, &self.0.session, &self.1)?
        else {
            return Ok(None);
        };
        let run: Option<String> = c
            .prepare_cached("SELECT h.run FROM agent_session_history h INDEXED BY agent_session_history_historical WHERE h.namespace_id=?1 AND h.historical=1 AND h.sequence<=?2 ORDER BY h.sequence DESC LIMIT 1")?
            .query_row(params![namespace_id, sql::bind_u64(self.1.through_sequence)?], |r| r.get(0))
            .optional()?;
        let Some(run) = run else { return Ok(None) };
        let source = sql::run_source(c, &self.0, sql::identity(run)?)?;
        if !sql::historical_backend(&source.spec)? || source.spec.origin == RunOrigin::Local {
            return Err(invalid("historical source marker is executable local data"));
        }
        Ok(Some(source))
    }
}
/// SQL predicate restricting `h.kind = 'cell'` rows to transcript-visible Cell child events.
pub(crate) const TRANSCRIPT_CELL_SQL: &str =
    " AND (h.kind <> 'cell' OR (h.tool_use_id IS NOT NULL AND d.transcript_visible=1))";

pub(crate) const LIVE_POSITIONS_CHAT_SQL: &str = r#" AND ?11 IS NULL AND (
                    d.role='"compaction"'
                    OR NOT EXISTS (
                        SELECT 1 FROM agent_recall_messages rm INDEXED BY agent_recall_turn
                        WHERE rm.namespace_id=d.namespace_id
                          AND rm.turn=d.turn
                          AND rm.sequence<=?2
                          AND rm.role='"user"'
                          AND json_extract(rm.origin_json,'$.kind')='room'
                    )
                    OR EXISTS (
                        SELECT 1 FROM agent_recall_messages nu INDEXED BY agent_recall_turn
                        WHERE nu.namespace_id=d.namespace_id
                          AND nu.turn=d.turn
                          AND nu.sequence<=?2
                          AND nu.role='"user"'
                          AND (nu.origin_json IS NULL OR json_extract(nu.origin_json,'$.kind')<>'room')
                    )
                )"#;

pub(crate) const LIVE_POSITIONS_BOT_CHAT_WITH_TURNS_SQL: &str = r#" AND (
                    d.role='"compaction"'
                    OR NOT EXISTS (
                        SELECT 1 FROM agent_recall_messages rm INDEXED BY agent_recall_turn
                        WHERE rm.namespace_id=d.namespace_id
                          AND rm.turn=d.turn
                          AND rm.sequence<=?2
                          AND rm.role='"user"'
                          AND json_extract(rm.origin_json,'$.kind')='room'
                    )
                    OR EXISTS (
                        SELECT 1 FROM agent_recall_messages nu INDEXED BY agent_recall_turn
                        WHERE nu.namespace_id=d.namespace_id
                          AND nu.turn=d.turn
                          AND nu.sequence<=?2
                          AND nu.role='"user"'
                          AND (nu.origin_json IS NULL OR json_extract(nu.origin_json,'$.kind')<>'room')
                    )
                    OR d.turn IN (SELECT value FROM json_each(?11))
                )"#;

pub(super) struct LivePositions(
    pub(super) HistoryNamespace,
    pub(super) HistoryCut,
    pub(super) Option<(u64, u64)>,
    pub(super) bool,
    pub(super) bool,
    pub(super) u64,
    pub(super) u32,
    pub(super) PositionFilter,
);
impl Query for LivePositions {
    type Output = Vec<SnapshotPosition>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        crate::recall::checked_source_cut(c, &self.0.owner, &self.1)?;
        let Some(namespace_id) =
            crate::namespace::find_owner_id(c, &self.0.owner, &self.0.session)?
        else {
            return Ok(Vec::new());
        };
        let bound = self.2.unwrap_or(if self.3 {
            (self.1.through_sequence, i64::MAX as u64)
        } else {
            (0, 0)
        });
        let (comparison, order) = if self.3 {
            ("<=", "DESC")
        } else {
            (">=", "ASC")
        };
        let visible = if self.4 { "" } else { " AND d.internal=0" };
        // Internal Cell bookkeeping is addressable by Recall but has no transcript row.
        let cell_steps = if matches!(self.7, PositionFilter::Transcript { .. }) {
            TRANSCRIPT_CELL_SQL
        } else {
            ""
        };
        let transcript = self.7.transcript();
        let (transcript_sql, send_user_turns_json) = match transcript {
            TranscriptFilter::All => (" AND ?11 IS NULL", None),
            TranscriptFilter::Chat => (LIVE_POSITIONS_CHAT_SQL, None),
            TranscriptFilter::BotChat { send_user_turns } if send_user_turns.is_empty() => {
                (LIVE_POSITIONS_CHAT_SQL, None)
            }
            TranscriptFilter::BotChat { send_user_turns } => (
                LIVE_POSITIONS_BOT_CHAT_WITH_TURNS_SQL,
                Some(
                    serde_json::to_string(send_user_turns.as_ref())
                        .map_err(|error| invalid(error.to_string()))?,
                ),
            ),
        };
        let (constraint, run, attempt, anchor_seq, anchor_ord) = match self.7.run() {
            None => (
                "?7 IS NULL AND ?8 IS NULL AND ?9 IS NULL AND ?10 IS NULL",
                None,
                None,
                None,
                None,
            ),
            Some(RunRows::Only { run, .. }) => (
                "d.run=?7 AND ?8 IS NULL AND ?9 IS NULL AND ?10 IS NULL",
                Some(run),
                None,
                None,
                None,
            ),
            Some(RunRows::Folded {
                run,
                attempt,
                anchor_step,
            }) => (
                r#"(d.run<>?7 OR (
                    d.role='"compaction"'
                    OR (d.role='"user"' AND coalesce(json_extract(d.origin_json,'$.kind'),'')
                        NOT IN ('session','session_completion','automation','bot_worker','discovery_report','discovery','room'))
                    OR (?8 IS NOT NULL AND d.role='"assistant"' AND d.internal=0 AND h.attempt=?8)
                    OR (?9 IS NOT NULL AND d.sequence=?9 AND d.ordinal=?10)
                ))"#,
                Some(run),
                attempt,
                anchor_step.map(|(seq, _)| seq),
                anchor_step.map(|(_, ord)| ord),
            ),
        };
        let mut statement = c.prepare_cached(&format!(
            "SELECT d.run,d.sequence,h.admission_sequence,h.fact_id,d.ordinal,d.internal
             FROM agent_recall_messages d
             JOIN agent_session_history h ON h.namespace_id=d.namespace_id AND h.sequence=d.sequence
             WHERE d.namespace_id=?1 AND d.sequence<=?2 AND h.admission_sequence>?3
               AND (d.sequence,d.ordinal){comparison}(?4,?5){visible}{cell_steps}{transcript_sql} AND {constraint}
             ORDER BY d.sequence {order},d.ordinal {order} LIMIT ?6"
        ))?;
        let rows = statement
            .query_map(
                params![
                    namespace_id,
                    sql::bind_u64(self.1.through_sequence)?,
                    sql::bind_u64(self.5)?,
                    sql::bind_u64(bound.0)?,
                    sql::bind_u64(bound.1)?,
                    i64::from(self.6),
                    run.map(|run| run.to_string()),
                    attempt.map(|attempt| attempt.to_string()),
                    anchor_seq.map(sql::bind_u64).transpose()?,
                    anchor_ord.map(sql::bind_u64).transpose()?,
                    send_user_turns_json,
                ],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        sql::read_u64(r, 1)?,
                        sql::read_u64(r, 2)?,
                        r.get::<_, String>(3)?,
                        sql::read_u64(r, 4)?,
                        r.get::<_, bool>(5)?,
                    ))
                },
            )?
            .collect::<Result<Vec<_>, _>>()?;
        let mut out: Vec<SnapshotPosition> = rows
            .into_iter()
            .map(
                |(run, sequence, admission_sequence, fact, item_index, internal)| {
                    Ok(SnapshotPosition::Canonical {
                        run: sql::identity(run)?,
                        sequence,
                        admission_sequence,
                        fact: sql::identity(fact)?,
                        item_index,
                        internal,
                    })
                },
            )
            .collect::<Result<_, StoreError>>()?;
        let unsealed = crate::recall::index::unsealed_external_segment_headers(
            c,
            namespace_id,
            self.1.through_sequence,
            self.5,
        )?;
        if !unsealed.is_empty() {
            let mut keep_runs = std::collections::HashMap::<RunId, bool>::new();
            for delta in unsealed {
                if !self.4 && delta.is_thinking {
                    continue;
                }
                let in_bound = if self.3 {
                    (delta.sequence, 0) <= bound
                } else {
                    (delta.sequence, 0) >= bound
                };
                if !in_bound {
                    continue;
                }
                let matches_run = match self.7.run() {
                    None => true,
                    Some(RunRows::Only { run, .. }) => delta.run == run,
                    Some(RunRows::Folded { run, .. }) => delta.run != run,
                };
                if !matches_run {
                    continue;
                }
                if !matches!(transcript, TranscriptFilter::All) {
                    let keep_run = if let Some(&cached) = keep_runs.get(&delta.run) {
                        cached
                    } else {
                        let allowed: bool = match transcript {
                            TranscriptFilter::All => true,
                            TranscriptFilter::Chat => c
                                .prepare_cached(
                                    r#"SELECT NOT EXISTS (
                                           SELECT 1 FROM agent_recall_messages rm
                                           WHERE rm.namespace_id=?1 AND rm.run=?2 AND rm.sequence<=?3
                                             AND rm.role='"user"'
                                             AND json_extract(rm.origin_json,'$.kind')='room'
                                       ) OR EXISTS (
                                           SELECT 1 FROM agent_recall_messages nu
                                           WHERE nu.namespace_id=?1 AND nu.run=?2 AND nu.sequence<=?3
                                             AND nu.role='"user"'
                                             AND (nu.origin_json IS NULL OR json_extract(nu.origin_json,'$.kind')<>'room')
                                       )"#,
                                )?
                                .query_row(
                                    params![
                                        namespace_id,
                                        delta.run.to_string(),
                                        sql::bind_u64(self.1.through_sequence)?
                                    ],
                                    |r| r.get(0),
                                )?,
                            TranscriptFilter::BotChat { send_user_turns } => {
                                let not_room_only: bool = c
                                    .prepare_cached(
                                        r#"SELECT NOT EXISTS (
                                               SELECT 1 FROM agent_recall_messages rm
                                               WHERE rm.namespace_id=?1 AND rm.run=?2 AND rm.sequence<=?3
                                                 AND rm.role='"user"'
                                                 AND json_extract(rm.origin_json,'$.kind')='room'
                                           ) OR EXISTS (
                                               SELECT 1 FROM agent_recall_messages nu
                                               WHERE nu.namespace_id=?1 AND nu.run=?2 AND nu.sequence<=?3
                                                 AND nu.role='"user"'
                                                 AND (nu.origin_json IS NULL OR json_extract(nu.origin_json,'$.kind')<>'room')
                                           )"#,
                                    )?
                                    .query_row(
                                        params![
                                            namespace_id,
                                            delta.run.to_string(),
                                            sql::bind_u64(self.1.through_sequence)?
                                        ],
                                        |r| r.get(0),
                                    )?;
                                if not_room_only || send_user_turns.is_empty() {
                                    not_room_only
                                } else {
                                    let run_turn: Option<String> = c
                                        .prepare_cached(
                                            "SELECT turn FROM agent_recall_messages
                                             WHERE namespace_id=?1 AND run=?2 AND sequence<=?3
                                             LIMIT 1",
                                        )?
                                        .query_row(
                                            params![
                                                namespace_id,
                                                delta.run.to_string(),
                                                sql::bind_u64(self.1.through_sequence)?
                                            ],
                                            |r| r.get(0),
                                        )
                                        .optional()?;
                                    run_turn
                                        .as_deref()
                                        .is_some_and(|turn| send_user_turns.iter().any(|t| t == turn))
                                }
                            }
                        };
                        keep_runs.insert(delta.run, allowed);
                        allowed
                    };
                    if !keep_run {
                        continue;
                    }
                }
                out.push(SnapshotPosition::Canonical {
                    run: delta.run,
                    sequence: delta.sequence,
                    admission_sequence: delta.admission_sequence,
                    fact: delta.fact,
                    item_index: 0,
                    internal: delta.is_thinking,
                });
            }
            out.sort_by(|a, b| {
                let key = |p: &SnapshotPosition| match p {
                    SnapshotPosition::Canonical {
                        sequence,
                        item_index,
                        ..
                    } => (*sequence, *item_index),
                    SnapshotPosition::Imported {
                        message_ordinal,
                        part_ordinal,
                        ..
                    } => (*message_ordinal, *part_ordinal),
                };
                if self.3 {
                    key(b).cmp(&key(a))
                } else {
                    key(a).cmp(&key(b))
                }
            });
            out.truncate(self.6 as usize);
        }
        Ok(out)
    }
}

pub(super) struct RequestAt(
    pub(super) HistoryNamespace,
    pub(super) HistoryCut,
    pub(super) RunId,
    pub(super) StepId,
);
impl Query for RequestAt {
    type Output = RequestSpec;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::request_preparation(c, &self.0, &self.1, self.2, self.3).map(|(request, _)| request)
    }
}

pub(super) struct LiveToolPositions(
    pub(super) HistoryNamespace,
    pub(super) HistoryCut,
    pub(super) sql::ToolPositionWindow,
);
impl Query for LiveToolPositions {
    type Output = Vec<SnapshotPosition>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        crate::recall::checked_source_cut(c, &self.0.owner, &self.1)?;
        let Some(source) = crate::namespace::find_owner_id(c, &self.0.owner, &self.0.session)?
        else {
            return Ok(Vec::new());
        };
        self.2.query(
            c,
            "SELECT d.run,h.sequence,h.admission_sequence,h.fact_id,d.ordinal,d.internal
             FROM agent_session_history h INDEXED BY agent_session_history_tool
             CROSS JOIN agent_recall_messages d ON d.namespace_id=h.namespace_id AND d.sequence=h.sequence
             WHERE h.namespace_id=?1 AND h.tool_use_id=?2 AND h.sequence<=?3 AND h.admission_sequence>?4",
            ("h.sequence", "d.ordinal"),
            &source,
            self.1.through_sequence,
        )
    }
}

pub(super) struct LiveToolStages(
    pub(super) SessionHistory,
    pub(super) HistoryCut,
    pub(super) tool_stages::Request,
);
impl Query for LiveToolStages {
    type Output = tool_stages::Output;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::resolve_tool_stages(c, &self.0, &self.1, self.2)
    }
}

pub(super) struct EventExists(
    pub(super) HistoryNamespace,
    pub(super) HistoryCut,
    pub(super) u64,
);
impl Query for EventExists {
    type Output = bool;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let (_, Some(namespace_id)) =
            sql::validate_cut_resolved(c, &self.0.owner, &self.0.session, &self.1)?
        else {
            return Ok(false);
        };
        Ok(c.prepare_cached("SELECT EXISTS(SELECT 1 FROM agent_session_history WHERE namespace_id=?1 AND sequence=?2 AND sequence<=?3)")?
            .query_row(params![namespace_id, sql::bind_u64(self.2)?, sql::bind_u64(self.1.through_sequence)?], |r| r.get(0))?)
    }
}

pub(crate) const TERMINATED_AT_SQL: &str = "SELECT f.schema_version,maka_content_bytes(b.payload,b.encoding),b.content_sha256 FROM agent_session_history h INDEXED BY agent_session_history_run JOIN agent_facts f ON f.sequence=h.sequence JOIN contents b ON b.id=f.body_content_id WHERE h.namespace_id=? AND h.run=? AND h.step IS NULL AND h.kind='run_terminated' AND h.kind NOT IN ('cell','external_task_observed','external_effect') AND h.sequence<=?";

pub(super) struct TerminatedAt(
    pub(super) HistoryNamespace,
    pub(super) HistoryCut,
    pub(super) RunId,
);
impl Query for TerminatedAt {
    type Output = Option<(UnixMillis, Terminal)>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let (_, Some(namespace_id)) =
            sql::validate_cut_resolved(c, &self.0.owner, &self.0.session, &self.1)?
        else {
            return Ok(None);
        };
        let row: Option<(u32, Vec<u8>, String)> = c
            .prepare_cached(TERMINATED_AT_SQL)?
            .query_row(
                params![
                    namespace_id,
                    self.2.to_string(),
                    sql::bind_u64(self.1.through_sequence)?
                ],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((version, bytes, digest)) = row else {
            return Ok(None);
        };
        sql::check_bytes(&bytes, &digest)?;
        let record = sql::decode_record(version, &bytes)?;
        match record.fact {
            Fact::RunTerminated { terminal, .. } if record.run == self.2 => {
                Ok(Some((record.at, terminal)))
            }
            _ => Err(invalid("Run termination index names another fact")),
        }
    }
}

pub(super) struct RecoveryFailureAt(
    pub(super) HistoryNamespace,
    pub(super) HistoryCut,
    pub(super) RunId,
    pub(super) u64,
    pub(super) u64,
);
impl Query for RecoveryFailureAt {
    type Output = Option<String>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::recovery_failure_at(c, &self.0, &self.1, self.2, self.3, self.4)
    }
}

pub(super) struct RunAt(
    pub(super) HistoryNamespace,
    pub(super) HistoryCut,
    pub(super) RunId,
);
impl Query for RunAt {
    type Output = RunSource;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::validate_cut(c, &self.0.owner, &self.0.session, &self.1)?;
        let source = sql::run_source(c, &self.0, self.2)?;
        if source.admission_sequence > self.1.through_sequence {
            return Err(invalid("Run source is outside this fixed cut"));
        }
        Ok(source)
    }
}

pub(crate) const FINAL_ATTEMPT_AT_SQL: &str = r#"SELECT r.current_attempt
               FROM agent_runs r
               JOIN agent_session_history h INDEXED BY agent_session_history_run
                 ON h.namespace_id=?5 AND h.run=r.run
                 AND h.step IS NULL AND h.kind='run_terminated'
                 AND h.kind NOT IN ('cell','external_task_observed','external_effect')
               WHERE r.run=?1 AND r.owner=?2 AND r.session=?3 AND h.sequence<=?4
                 AND r.terminal='"completed"' AND r.current_attempt IS NOT NULL"#;

pub(super) struct FinalAttemptAt(
    pub(super) HistoryNamespace,
    pub(super) HistoryCut,
    pub(super) RunId,
);
impl Query for FinalAttemptAt {
    type Output = Option<ModelAttemptId>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let owner = serde_json::to_string(&self.0.owner)?;
        let Some(namespace_id) = crate::namespace::find_id(c, &owner, &self.0.session)? else {
            return Ok(None);
        };
        let attempt: Option<String> = c
            .prepare_cached(FINAL_ATTEMPT_AT_SQL)?
            .query_row(
                params![
                    self.2.to_string(),
                    owner,
                    self.0.session,
                    sql::bind_u64(self.1.through_sequence)?,
                    namespace_id,
                ],
                |row| row.get(0),
            )
            .optional()?;
        attempt.map(sql::identity).transpose()
    }
}

// Drive this join from one Run, not the whole session in sequence order.
// Cell completion can bind an image without being a transcript tool result.
const TOOL_IMAGE_BINDINGS: &str = "
    FROM agent_artifact_run_bindings b INDEXED BY agent_artifact_bindings_fact
    CROSS JOIN agent_session_history h
      ON h.fact_id=b.fact AND h.namespace_id=?1
    CROSS JOIN agent_artifacts a ON a.session=b.session AND a.artifact=b.artifact
    WHERE b.session=?2 AND b.run=?3 AND h.sequence<=?4 AND h.result_source=1
      AND b.origin IN ('tool','cell')
      AND json_extract(a.record_json,'$.artifact.mimeType') LIKE 'image/%'";

/// Read a settled turn's summary from its indexed history coordinates, without
/// decoding the tool results, receipts, or the Run's accumulated execution state.
pub(super) struct CompletedWorkAt {
    pub(super) namespace: HistoryNamespace,
    pub(super) cut: HistoryCut,
    pub(super) run: RunId,
    pub(super) turn: String,
    pub(super) include_bot_metadata: bool,
    pub(super) include_thinking: bool,
}

pub fn extract_attachment_ids(text: &str) -> Vec<String> {
    const PREFIXES: [&str; 2] = ["maka://runtime/attachments/", "attachment:"];
    let bytes = text.as_bytes();
    let mut ids = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if !matches!(bytes[i], b'm' | b'a') {
            i += 1;
            continue;
        }
        let Some(rest) = text.get(i..) else {
            i += 1;
            continue;
        };
        let matched = PREFIXES
            .iter()
            .find_map(|prefix| rest.starts_with(prefix).then_some(prefix.len()));
        let Some(prefix_len) = matched else {
            i += 1;
            continue;
        };
        let start = i + prefix_len;
        let mut end = start;
        while end < bytes.len()
            && matches!(bytes[end], b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-')
        {
            end += 1;
        }
        if end > start {
            ids.push(text[start..end].to_owned());
            i = end;
        } else {
            i = start;
        }
    }
    ids
}

pub(crate) const BOT_RUN_SLEPT_INDEXED_SQL: &str = "SELECT EXISTS(
                SELECT 1
                FROM agent_session_history h INDEXED BY agent_session_history_run_fk
                WHERE h.run=?1 AND h.sequence<=?2 AND h.namespace_id=?3
                  AND h.tool_start=1 AND h.tool_name='sleep'
             )";

pub(crate) const BOT_RUN_SLEPT_LEGACY_SQL: &str = r#"SELECT h.tool_name,
                      CASE WHEN h.tool_name IS NULL AND h.kind='model_observed'
                           THEN json_extract(maka_content_text(b.payload,b.encoding),'$.fact.part.call.name')
                           ELSE NULL END
               FROM agent_session_history h INDEXED BY agent_session_history_run_fk
               LEFT JOIN agent_facts f
                 ON h.tool_name IS NULL AND h.kind='model_observed' AND f.sequence=h.sequence
               LEFT JOIN contents b ON f.body_content_id=b.id
               WHERE h.run=?1 AND h.sequence<=?2 AND h.namespace_id=?3 AND h.tool_start=1
               ORDER BY h.sequence DESC LIMIT 1"#;

fn bot_run_slept(
    c: &Connection,
    namespace_id: crate::namespace::NamespaceId,
    run: &str,
    through: i64,
) -> Result<bool, StoreError> {
    let indexed: bool = c
        .prepare_cached(BOT_RUN_SLEPT_INDEXED_SQL)?
        .query_row(params![run, through, namespace_id], |row| row.get(0))?;
    if indexed {
        return Ok(true);
    }
    // Legacy rows written before tool_name population: sleep is DirectOnly + FinishTurn,
    // so it can only appear as the run's last tool_start; inspect at most that 1 record.
    let last_tool: Option<(Option<String>, Option<String>)> = c
        .prepare_cached(BOT_RUN_SLEPT_LEGACY_SQL)?
        .query_row(params![run, through, namespace_id], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .optional()?;
    Ok(matches!(
        last_tool,
        Some((Some(ref name), _)) | Some((None, Some(ref name))) if name == "sleep"
    ))
}

fn bot_turn_worker_metadata(
    c: &Connection,
    namespace_id: crate::namespace::NamespaceId,
    turn: &str,
    run: &str,
    through: i64,
) -> Result<(Option<String>, Vec<(String, String)>), StoreError> {
    let mut stmt = c.prepare_cached(
        r#"SELECT d.origin_json,
                  maka_content_text(d.body,d.body_encoding),
                  d.block_id, d.block_slot
           FROM agent_recall_messages d INDEXED BY agent_recall_turn
           WHERE d.namespace_id=?1 AND d.turn=?2 AND d.sequence<=?3 AND d.run=?4
             AND d.role='"user"' AND d.internal=0 AND d.origin_json IS NOT NULL
           ORDER BY d.sequence ASC, d.ordinal ASC"#,
    )?;
    let rows = stmt
        .query_map(params![namespace_id, turn, through, run], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<i64>>(2)?,
                row.get::<_, Option<i64>>(3)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut blocks = crate::recall::blocks::BlockReader::default();
    let mut reported_worker: Option<String> = None;
    let mut reported_attachments: Vec<(String, String)> = Vec::new();
    let mut seen = std::collections::BTreeSet::<(String, String)>::new();
    for (origin_json, inline_body, block_id, block_slot) in rows {
        let Ok(origin) =
            serde_json::from_str::<maka_agent_facts::message::MessageOrigin>(&origin_json)
        else {
            continue;
        };
        let sender = match &origin {
            maka_agent_facts::message::MessageOrigin::BotWorker { session_id }
            | maka_agent_facts::message::MessageOrigin::DiscoveryReport { session_id }
            | maka_agent_facts::message::MessageOrigin::SessionCompletion { session_id, .. } => {
                if reported_worker.is_none() {
                    reported_worker = Some(session_id.clone());
                }
                session_id.as_str()
            }
            maka_agent_facts::message::MessageOrigin::Session { execution, .. } => {
                execution.session_id.as_str()
            }
            _ => continue,
        };
        let body = if let (Some(bid), Some(slot)) = (block_id, block_slot) {
            blocks.slot(c, bid, slot)?.body
        } else {
            inline_body
        };
        for attachment_id in extract_attachment_ids(&body) {
            let pair = (attachment_id, sender.to_owned());
            if seen.insert(pair.clone()) {
                reported_attachments.push(pair);
            }
        }
    }
    Ok((reported_worker, reported_attachments))
}

fn load_completed_work_group(
    c: &Connection,
    namespace_id: crate::namespace::NamespaceId,
    turn: &str,
    run: &str,
    through: i64,
    include_thinking: bool,
) -> Result<Option<CompletedWorkGroup>, StoreError> {
    let visible_thinking = if include_thinking {
        ""
    } else {
        " AND d.internal=0"
    };
    let step_filter = format!(
        r#"FROM agent_recall_messages d INDEXED BY agent_recall_turn
           JOIN agent_session_history h
             ON h.namespace_id=d.namespace_id AND h.sequence=d.sequence
           WHERE d.namespace_id=?1 AND d.turn=?2 AND d.sequence<=?3 AND d.run=?4
             AND d.transcript_visible=1{visible_thinking}{TRANSCRIPT_CELL_SQL}
             AND NOT (d.role='"user"' AND coalesce(json_extract(d.origin_json,'$.kind'),'')
                      NOT IN ('session','session_completion','automation','bot_worker','discovery_report','discovery'))
             AND d.role NOT IN ('"failure"','"compaction"')
             AND NOT (d.role='"assistant"' AND d.internal=0)
             AND NOT (d.internal=1 AND d.block_id IS NULL AND trim(d.body)='')
             AND NOT (d.internal=1 AND d.block_id IS NOT NULL AND d.body_bytes=0)"#
    );
    let select_cols = "SELECT d.sequence,d.ordinal,h.fact_id,d.role,d.internal,d.at,h.tool_use_id";
    let first_sql =
        format!("{select_cols} {step_filter} ORDER BY d.sequence ASC, d.ordinal ASC LIMIT 1");
    let first = c
        .prepare_cached(&first_sql)?
        .query_row(params![namespace_id, turn, through, run], |row| {
            Ok((
                sql::read_u64(row, 0)?,
                sql::read_u64(row, 1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, bool>(4)?,
                sql::read_u64(row, 5)?,
                row.get::<_, Option<String>>(6)?,
            ))
        })
        .optional()?;
    let Some((
        first_sequence,
        first_ordinal,
        first_fact,
        first_role,
        first_internal,
        first_at,
        first_tool_use_id,
    )) = first
    else {
        return Ok(None);
    };
    let last_sql =
        format!("{select_cols} {step_filter} ORDER BY d.sequence DESC, d.ordinal DESC LIMIT 1");
    let (last_sequence, last_ordinal, last_fact, last_role, last_internal, _, last_tool_use_id) = c
        .prepare_cached(&last_sql)?
        .query_row(params![namespace_id, turn, through, run], |row| {
            Ok((
                sql::read_u64(row, 0)?,
                sql::read_u64(row, 1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, bool>(4)?,
                sql::read_u64(row, 5)?,
                row.get::<_, Option<String>>(6)?,
            ))
        })?;
    let order_sql = format!(
        r#"SELECT
              min(CASE WHEN d.internal=1 THEN d.sequence * 65536 + d.ordinal END),
              min(CASE WHEN h.tool_use_id IS NOT NULL THEN d.sequence * 65536 + d.ordinal END),
              min(CASE WHEN d.role='"user"' THEN d.sequence * 65536 + d.ordinal END)
           {step_filter}"#
    );
    let (t_key, tool_key, m_key): (Option<i64>, Option<i64>, Option<i64>) = c
        .prepare_cached(&order_sql)?
        .query_row(params![namespace_id, turn, through, run], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;
    let unpack = |key: Option<i64>| -> Result<Option<(u64, u64)>, StoreError> {
        match key {
            Some(v) => {
                let raw = u64::try_from(v).map_err(|_| invalid("negative order key"))?;
                Ok(Some((raw / 65536, raw % 65536)))
            }
            None => Ok(None),
        }
    };
    Ok(Some(CompletedWorkGroup {
        first_sequence,
        first_ordinal,
        first_fact: sql::identity(first_fact)?,
        first_role,
        first_internal,
        first_at,
        first_tool_use_id,
        last_sequence,
        last_ordinal,
        last_fact: sql::identity(last_fact)?,
        last_role,
        last_internal,
        last_tool_use_id,
        first_thought_order: unpack(t_key)?,
        first_tool_order: unpack(tool_key)?,
        first_message_order: unpack(m_key)?,
    }))
}

pub(crate) const COMPLETED_WORK_AGGREGATE_SQL: &str = r#"WITH visible AS (
                     SELECT d.sequence, d.role, d.internal, d.body, d.block_id, d.body_bytes,
                            coalesce(json_extract(d.origin_json,'$.kind'),'') IN
                              ('session','session_completion','automation','bot_worker','discovery_report','discovery') AS activity,
                            h.tool_use_id, h.tool_start, h.attempt
                     FROM agent_recall_messages d INDEXED BY agent_recall_turn
                     JOIN agent_session_history h
                       ON h.namespace_id=d.namespace_id AND h.sequence=d.sequence
                     WHERE d.namespace_id=?1 AND d.turn=?2 AND d.sequence<=?3 AND d.run=?4
                       AND d.transcript_visible=1
                   )
                   SELECT count(CASE WHEN internal AND ((block_id IS NULL AND trim(body)<>'') OR (block_id IS NOT NULL AND body_bytes>0)) THEN 1 END),
                          count(CASE WHEN role='"user"' AND activity THEN 1 END),
                          count(DISTINCT CASE WHEN tool_start THEN tool_use_id END),
                          count(CASE WHEN role='"assistant"' AND NOT internal AND attempt<>?5 THEN 1 END),
                          count(CASE WHEN role='"assistant"' AND NOT internal AND attempt=?5 THEN 1 END),
                          count(CASE WHEN role IN ('"failure"','"compaction"') THEN 1 END),
                          coalesce(max(CASE WHEN role='"user"' AND NOT activity THEN sequence END), 0),
                          min(CASE WHEN tool_use_id IS NOT NULL
                                     OR (role='"user"' AND activity)
                                     OR (internal AND ((block_id IS NULL AND trim(body)<>'') OR (block_id IS NOT NULL AND body_bytes>0)))
                                   THEN sequence END)
                   FROM visible"#;

pub(crate) const BOT_TURN_ASSISTANT_PHASE_SQL: &str = r#"SELECT h.attempt=?5,
                      CASE WHEN h.kind='model_observed'
                           THEN coalesce(
                             json_extract(maka_content_text(b.payload,b.encoding),
                                          '$.fact.part.provider_options.openai.messagePhase')='commentary',
                             0
                           )
                           ELSE 0 END
               FROM agent_recall_messages d INDEXED BY agent_recall_turn
               JOIN agent_session_history h
                 ON h.namespace_id=d.namespace_id AND h.sequence=d.sequence
               LEFT JOIN agent_facts f
                 ON h.kind='model_observed' AND f.sequence=d.sequence
               LEFT JOIN contents b ON b.id=f.body_content_id
               WHERE d.namespace_id=?1 AND d.turn=?2 AND d.sequence<=?3 AND d.run=?4
                 AND d.transcript_visible=1 AND d.role='"assistant"' AND d.internal=0"#;

fn bot_turn_assistant_phase_counts(
    c: &Connection,
    namespace_id: crate::namespace::NamespaceId,
    turn: &str,
    run: &str,
    through: i64,
    attempt: &str,
) -> Result<(u64, u64, u64), StoreError> {
    let mut stmt = c.prepare_cached(BOT_TURN_ASSISTANT_PHASE_SQL)?;
    let mut rows = stmt.query(params![namespace_id, turn, through, run, attempt])?;
    let mut earlier_non_commentary = 0u64;
    let mut final_non_commentary = 0u64;
    let mut commentary = 0u64;
    while let Some(row) = rows.next()? {
        let in_final: bool = row.get(0)?;
        let is_commentary: bool = row.get(1)?;
        if is_commentary {
            commentary += 1;
        } else if in_final {
            final_non_commentary += 1;
        } else {
            earlier_non_commentary += 1;
        }
    }
    Ok((earlier_non_commentary, final_non_commentary, commentary))
}

impl Query for CompletedWorkAt {
    type Output = Option<CompletedWork>;

    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let (owner, Some(namespace_id)) = sql::validate_cut_resolved(
            c,
            &self.namespace.owner,
            &self.namespace.session,
            &self.cut,
        )?
        else {
            return Ok(None);
        };
        let run = self.run.to_string();
        let through = sql::bind_u64(self.cut.through_sequence)?;
        let attempt: Option<String> = c
            .prepare_cached(FINAL_ATTEMPT_AT_SQL)?
            .query_row(
                params![&run, &owner, &self.namespace.session, through, namespace_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(attempt): Option<ModelAttemptId> = attempt.map(sql::identity).transpose()? else {
            return Ok(None);
        };
        let attempt_str = attempt.to_string();
        let (
            thoughts,
            messages,
            tools,
            mut earlier_output,
            mut final_output,
            failure_or_compaction,
            max_human_seq,
            min_step_seq,
        ): (u64, u64, u64, u64, u64, u64, u64, Option<i64>) =
            c.prepare_cached(COMPLETED_WORK_AGGREGATE_SQL)?.query_row(
                params![namespace_id, self.turn, through, &run, &attempt_str],
                |row| {
                    Ok((
                        sql::read_u64(row, 0)?,
                        sql::read_u64(row, 1)?,
                        sql::read_u64(row, 2)?,
                        sql::read_u64(row, 3)?,
                        sql::read_u64(row, 4)?,
                        sql::read_u64(row, 5)?,
                        sql::read_u64(row, 6)?,
                        row.get(7)?,
                    ))
                },
            )?;
        // Ordinary sessions stay 100% metadata-only (zero BLOB decompression).
        // Bot turns with candidate non-internal assistant rows inspect each candidate once
        // so commentary + sleep turns keep a visible folded WorkGroup anchor.
        let mut non_step_other = failure_or_compaction + earlier_output + final_output;
        if self.include_bot_metadata && earlier_output + final_output > 0 {
            let (earlier_non_commentary, final_non_commentary, commentary) =
                bot_turn_assistant_phase_counts(
                    c,
                    namespace_id,
                    &self.turn,
                    &run,
                    through,
                    &attempt_str,
                )?;
            earlier_output = earlier_non_commentary + commentary;
            final_output = final_non_commentary;
            non_step_other = failure_or_compaction + earlier_non_commentary + final_non_commentary;
        }
        let group = if final_output > 0 {
            if earlier_output + thoughts + tools + messages == 0 {
                return Ok(None);
            }
            None
        } else if self.include_bot_metadata
            && non_step_other == 0
            && thoughts + tools + messages > 0
            && min_step_seq
                .and_then(|seq| u64::try_from(seq).ok())
                .is_some_and(|seq| seq > max_human_seq)
        {
            let Some(group) = load_completed_work_group(
                c,
                namespace_id,
                &self.turn,
                &run,
                through,
                self.include_thinking,
            )?
            else {
                return Ok(None);
            };
            Some(group)
        } else {
            return Ok(None);
        };
        let slept = if self.include_bot_metadata && tools > 0 {
            bot_run_slept(c, namespace_id, &run, through)?
        } else {
            false
        };
        let (reported_worker, reported_attachments) = if self.include_bot_metadata && messages > 0 {
            bot_turn_worker_metadata(c, namespace_id, &self.turn, &run, through)?
        } else {
            (None, Vec::new())
        };
        let bindings = params![namespace_id, self.namespace.session, run, through];
        let image_count = c
            .prepare_cached(&format!(
                "SELECT count(DISTINCT b.artifact) {TOOL_IMAGE_BINDINGS}"
            ))?
            .query_row(bindings, |row| sql::read_u64(row, 0))?;
        let mut images = c.prepare_cached(&format!(
            "SELECT DISTINCT h.sequence,h.fact_id {TOOL_IMAGE_BINDINGS} ORDER BY h.sequence DESC LIMIT 4"
        ))?;
        let image_sources = images
            .query_map(bindings, |row| {
                Ok((sql::read_u64(row, 0)?, row.get::<_, String>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .rev()
            .map(|(sequence, fact)| {
                Ok(HistoryRowAddress::Live {
                    sequence,
                    fact: sql::identity(fact)?,
                    item_index: 0,
                })
            })
            .collect::<Result<Vec<_>, StoreError>>()?;
        Ok(Some(CompletedWork {
            attempt,
            thoughts,
            messages,
            tools,
            image_sources,
            image_count,
            slept,
            reported_worker,
            reported_attachments,
            group,
        }))
    }
}

/// The tool results of one Run that produced images, oldest first, after a sequence.
pub(super) struct ImageSourcesAt {
    pub(super) namespace: HistoryNamespace,
    pub(super) cut: HistoryCut,
    pub(super) run: RunId,
    pub(super) after: u64,
    pub(super) limit: u32,
}

impl Query for ImageSourcesAt {
    type Output = Vec<HistoryRowAddress>;

    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::validate_cut(c, &self.namespace.owner, &self.namespace.session, &self.cut)?;
        let Some(namespace_id) =
            crate::namespace::find_owner_id(c, &self.namespace.owner, &self.namespace.session)?
        else {
            return Ok(Vec::new());
        };
        c.prepare_cached(&format!(
            "SELECT DISTINCT h.sequence,h.fact_id {TOOL_IMAGE_BINDINGS}
             AND h.sequence>?5 ORDER BY h.sequence LIMIT ?6"
        ))?
        .query_map(
            params![
                namespace_id,
                self.namespace.session,
                self.run.to_string(),
                sql::bind_u64(self.cut.through_sequence)?,
                sql::bind_u64(self.after)?,
                self.limit
            ],
            |row| Ok((sql::read_u64(row, 0)?, row.get::<_, String>(1)?)),
        )?
        .map(|row| {
            let (sequence, fact) = row?;
            Ok(HistoryRowAddress::Live {
                sequence,
                fact: sql::identity(fact)?,
                item_index: 0,
            })
        })
        .collect()
    }
}

pub(super) struct ReportedModelAt(
    pub(super) HistoryNamespace,
    pub(super) HistoryCut,
    pub(super) RunId,
    pub(super) StepId,
    pub(super) ModelAttemptId,
);
impl Query for ReportedModelAt {
    type Output = Option<String>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let (_, Some(namespace_id)) =
            sql::validate_cut_resolved(c, &self.0.owner, &self.0.session, &self.1)?
        else {
            return Ok(None);
        };
        let row: Option<(u32, Vec<u8>, String)> = c
            .prepare_cached(
                "SELECT f.schema_version,maka_content_bytes(b.payload,b.encoding),b.content_sha256
             FROM agent_session_history h INDEXED BY agent_session_history_run
             JOIN agent_facts f ON f.sequence=h.sequence
             JOIN contents b ON b.id=f.body_content_id
             WHERE h.namespace_id=?1 AND h.run=?2 AND h.step=?3
               AND h.kind='model_closed' AND h.kind NOT IN ('cell','external_task_observed','external_effect') AND h.attempt=?4 AND h.sequence<=?5",
            )?
            .query_row(
                params![
                    namespace_id,
                    self.2.to_string(),
                    self.3.to_string(),
                    self.4.to_string(),
                    sql::bind_u64(self.1.through_sequence)?
                ],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((version, bytes, digest)) = row else {
            return Ok(None);
        };
        sql::check_bytes(&bytes, &digest)?;
        let Fact::ModelClosed {
            outcome, protocol, ..
        } = sql::decode_record(version, &bytes)?.fact
        else {
            return Err(invalid("Model closure index names another fact"));
        };
        if outcome != maka_agent_facts::accounting::Outcome::Success {
            return Ok(None);
        }
        let protocol: maka_agent_facts::context::ModelClosureProtocol =
            serde::Deserialize::deserialize(&protocol)?;
        Ok(protocol.model)
    }
}

pub(super) struct HasRunToolUpdate(
    pub(super) HistoryNamespace,
    pub(super) RunId,
    pub(super) u64,
    pub(super) u64,
);
impl Query for HasRunToolUpdate {
    type Output = bool;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        if self.2 >= self.3 {
            return Ok(false);
        }
        let Some(ns_id) = crate::namespace::find_owner_id(c, &self.0.owner, &self.0.session)?
        else {
            return Ok(false);
        };
        let exists: Option<i64> = c
            .prepare_cached(
                "SELECT 1 FROM agent_session_history
                 WHERE namespace_id = ?1 AND run = ?2 AND sequence > ?3 AND sequence <= ?4
                   AND tool_use_id IS NOT NULL AND tool_start = 0
                   AND kind IN ('tool_decided', 'tool_admitted', 'cell')
                 LIMIT 1",
            )?
            .query_row(
                params![
                    ns_id,
                    self.1.to_string(),
                    sql::bind_u64(self.2)?,
                    sql::bind_u64(self.3)?,
                ],
                |row| row.get(0),
            )
            .optional()?;
        Ok(exists.is_some())
    }
}

pub(in crate::session_history) struct ProjectedToolAt(
    pub(in crate::session_history) HistoryNamespace,
    pub(in crate::session_history) HistoryCut,
    pub(in crate::session_history) RunId,
    pub(in crate::session_history) ToolKey,
);
impl Query for ProjectedToolAt {
    type Output = Option<crate::fold::Tool>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let row: Option<String> = c
            .prepare_cached(
                "SELECT maka_content_text(t.body,t.body_encoding) FROM agent_tools t JOIN agent_runs r ON r.run=t.run
             JOIN agent_facts f ON f.run=r.run AND f.revision=r.revision
             WHERE t.run=?1 AND t.key=?2 AND r.owner=?3 AND r.session=?4 AND f.sequence<=?5",
            )?
            .query_row(
                params![
                    self.2.to_string(),
                    crate::fold::tool_key(&self.3),
                    serde_json::to_string(&self.0.owner)?,
                    self.0.session,
                    sql::bind_u64(self.1.through_sequence)?
                ],
                |row| row.get(0),
            )
            .optional()?;
        row.map(|body| serde_json::from_str(&body).map_err(StoreError::from))
            .transpose()
    }
}

pub(super) struct ProjectedCellAt(
    pub(super) HistoryNamespace,
    pub(super) HistoryCut,
    pub(super) RunId,
    pub(super) maka_agent_facts::cells::CellId,
);
impl Query for ProjectedCellAt {
    type Output = Option<maka_agent_facts::cells::CellView>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let row: Option<String> = c
            .prepare_cached(
                "SELECT maka_content_text(t.body,t.body_encoding) FROM agent_cells t JOIN agent_runs r ON r.run=t.run
             JOIN agent_facts f ON f.run=r.run AND f.revision=r.revision
             WHERE t.run=?1 AND t.cell=?2 AND r.owner=?3 AND r.session=?4 AND f.sequence<=?5",
            )?
            .query_row(
                params![
                    self.2.to_string(),
                    self.3.to_string(),
                    serde_json::to_string(&self.0.owner)?,
                    self.0.session,
                    sql::bind_u64(self.1.through_sequence)?
                ],
                |row| row.get(0),
            )
            .optional()?;
        row.map(|body| serde_json::from_str(&body).map_err(StoreError::from))
            .transpose()
    }
}
