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
        sql::validate_cut(c, &self.0.owner, &self.0.session, &self.1)?;
        let Some(namespace_id) =
            crate::namespace::find_owner_id(c, &self.0.owner, &self.0.session)?
        else {
            return Ok(None);
        };
        let run:Option<String>=c.query_row("SELECT h.run FROM agent_session_history h INDEXED BY agent_session_history_historical WHERE h.namespace_id=? AND h.historical=1 AND h.sequence<=? ORDER BY h.sequence DESC LIMIT 1",params![namespace_id,sql::bind_u64(self.1.through_sequence)?],|r|r.get(0)).optional()?;
        let Some(run) = run else { return Ok(None) };
        let source = sql::run_source(c, &self.0, sql::identity(run)?)?;
        if !sql::historical_backend(&source.spec)? || source.spec.origin == RunOrigin::Local {
            return Err(invalid("historical source marker is executable local data"));
        }
        Ok(Some(source))
    }
}
/// SQL predicate restricting `h.kind = 'cell'` rows to transcript-visible Cell child events.
pub(crate) const TRANSCRIPT_CELL_SQL: &str = " AND (h.kind <> 'cell' OR (h.tool_use_id IS NOT NULL AND
            (h.tool_start OR (SELECT json_extract(maka_content_text(b.payload,b.encoding),'$.fact.event.kind') FROM agent_facts f
            JOIN contents b ON b.id=f.body_content_id WHERE f.sequence=h.sequence)
            IN ('child_rejected','child_result_recorded','local_child_returned','child_observed'))))";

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
        let cell_steps = if matches!(self.7, PositionFilter::Transcript(_)) {
            TRANSCRIPT_CELL_SQL
        } else {
            ""
        };
        let (constraint, run, attempt) = match self.7.run() {
            None => ("?7 IS NULL AND ?8 IS NULL", None, None),
            Some(RunRows::Only { run, .. }) => ("d.run=?7 AND ?8 IS NULL", Some(run), None),
            Some(RunRows::Folded { run, attempt }) => (
                r#"(d.run<>?7 OR (
                    d.role='"compaction"'
                    OR (d.role='"user"' AND coalesce(json_extract(d.origin_json,'$.kind'),'')
                        NOT IN ('session','session_completion','automation','bot_worker','discovery_report'))
                    OR (d.role='"assistant"' AND d.internal=0 AND h.attempt=?8)
                ))"#,
                Some(run),
                Some(attempt),
            ),
        };
        let mut statement = c.prepare_cached(&format!(
            "SELECT d.run,d.sequence,h.admission_sequence,h.fact_id,d.ordinal,d.internal
             FROM agent_recall_messages d
             JOIN agent_session_history h ON h.namespace_id=d.namespace_id AND h.sequence=d.sequence
             WHERE d.namespace_id=?1 AND d.sequence<=?2 AND h.admission_sequence>?3
               AND (d.sequence,d.ordinal){comparison}(?4,?5){visible}{cell_steps} AND {constraint}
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
    pub(super) String,
    pub(super) Option<(u64, u64)>,
    pub(super) u64,
    pub(super) u32,
);
impl Query for LiveToolPositions {
    type Output = Vec<SnapshotPosition>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        crate::recall::checked_source_cut(c, &self.0.owner, &self.1)?;
        let Some(namespace_id) =
            crate::namespace::find_owner_id(c, &self.0.owner, &self.0.session)?
        else {
            return Ok(Vec::new());
        };
        let bound = self.3.unwrap_or((0, 0));
        let rows:Vec<(String,u64,u64,String,u64,bool)>=c.prepare_cached("SELECT d.run,d.sequence,h.admission_sequence,h.fact_id,d.ordinal,d.internal FROM agent_session_history h INDEXED BY agent_session_history_tool CROSS JOIN agent_recall_messages d ON d.namespace_id=h.namespace_id AND d.sequence=h.sequence WHERE h.namespace_id=?1 AND h.tool_use_id=?2 AND h.sequence<=?3 AND h.admission_sequence>?4 AND (d.sequence,d.ordinal)>(?5,?6) ORDER BY d.sequence,d.ordinal LIMIT ?7")?.query_map(params![namespace_id,self.2,sql::bind_u64(self.1.through_sequence)?,sql::bind_u64(self.4)?,sql::bind_u64(bound.0)?,sql::bind_u64(bound.1)?,i64::from(self.5)],|r|Ok((r.get(0)?,sql::read_u64(r,1)?,sql::read_u64(r,2)?,r.get(3)?,sql::read_u64(r,4)?,r.get(5)?)))?.collect::<Result<_,_>>()?;
        rows.into_iter()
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
            .collect()
    }
}

pub(super) struct LiveToolPositionsBatch(
    pub(super) HistoryNamespace,
    pub(super) HistoryCut,
    pub(super) Vec<String>,
    pub(super) u64,
);
impl Query for LiveToolPositionsBatch {
    type Output = std::collections::BTreeMap<String, Vec<SnapshotPosition>>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        crate::recall::checked_source_cut(c, &self.0.owner, &self.1)?;
        let mut ids = self.2;
        ids.sort();
        ids.dedup();
        if ids.is_empty() {
            return Ok(Default::default());
        }
        let Some(namespace_id) =
            crate::namespace::find_owner_id(c, &self.0.owner, &self.0.session)?
        else {
            return Ok(Default::default());
        };
        let encoded = serde_json::to_string(&ids)?;
        let rows: Vec<(String, String, u64, u64, String, u64, bool)> = c
            .prepare_cached(
                "SELECT h.tool_use_id,d.run,d.sequence,h.admission_sequence,h.fact_id,d.ordinal,d.internal FROM json_each(?2) ids CROSS JOIN agent_session_history h INDEXED BY agent_session_history_tool ON h.namespace_id=?1 AND h.tool_use_id=ids.value CROSS JOIN agent_recall_messages d ON d.namespace_id=h.namespace_id AND d.sequence=h.sequence WHERE h.sequence<=?3 AND h.admission_sequence>?4",
            )?
            .query_map(
                params![
                    namespace_id,
                    encoded,
                    sql::bind_u64(self.1.through_sequence)?,
                    sql::bind_u64(self.3)?
                ],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        sql::read_u64(r, 2)?,
                        sql::read_u64(r, 3)?,
                        r.get(4)?,
                        sql::read_u64(r, 5)?,
                        r.get(6)?,
                    ))
                },
            )?
            .collect::<Result<_, _>>()?;
        super::super::group_canonical_tool_positions(rows)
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
        sql::validate_cut(c, &self.0.owner, &self.0.session, &self.1)?;
        let Some(namespace_id) =
            crate::namespace::find_owner_id(c, &self.0.owner, &self.0.session)?
        else {
            return Ok(false);
        };
        Ok(c.query_row("SELECT EXISTS(SELECT 1 FROM agent_session_history WHERE namespace_id=? AND sequence=? AND sequence<=?)",params![namespace_id,sql::bind_u64(self.2)?,sql::bind_u64(self.1.through_sequence)?],|r|r.get(0))?)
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
        sql::validate_cut(c, &self.0.owner, &self.0.session, &self.1)?;
        let Some(namespace_id) =
            crate::namespace::find_owner_id(c, &self.0.owner, &self.0.session)?
        else {
            return Ok(None);
        };
        let row: Option<(u32, Vec<u8>, String)> = c
            .query_row(
                TERMINATED_AT_SQL,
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
        let Some(namespace_id) =
            crate::namespace::find_owner_id(c, &self.0.owner, &self.0.session)?
        else {
            return Ok(None);
        };
        let attempt: Option<String> = c
            .query_row(
                FINAL_ATTEMPT_AT_SQL,
                params![
                    self.2.to_string(),
                    serde_json::to_string(&self.0.owner)?,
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
}

impl Query for CompletedWorkAt {
    type Output = Option<CompletedWork>;

    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::validate_cut(c, &self.namespace.owner, &self.namespace.session, &self.cut)?;
        let Some(namespace_id) =
            crate::namespace::find_owner_id(c, &self.namespace.owner, &self.namespace.session)?
        else {
            return Ok(None);
        };
        let run = self.run.to_string();
        let through = sql::bind_u64(self.cut.through_sequence)?;
        let Some(attempt) =
            FinalAttemptAt(self.namespace.clone(), self.cut.clone(), self.run).execute(c)?
        else {
            return Ok(None);
        };
        let (thoughts, messages, tools, earlier_output): (u64, u64, u64, u64) =
            c.query_row(
                r#"WITH visible AS (
                     SELECT d.sequence, d.role, d.internal, d.body,
                            coalesce(json_extract(d.origin_json,'$.kind'),'') IN
                              ('session','session_completion','automation','bot_worker','discovery_report') AS activity,
                            h.tool_use_id, h.tool_start, h.attempt
                     FROM agent_recall_messages d INDEXED BY agent_recall_turn
                     JOIN agent_session_history h
                       ON h.namespace_id=d.namespace_id AND h.sequence=d.sequence
                     WHERE d.namespace_id=?1 AND d.turn=?2 AND d.sequence<=?3 AND d.run=?4
                   )
                   SELECT count(CASE WHEN internal AND trim(body)<>'' THEN 1 END),
                          count(CASE WHEN role='"user"' AND activity THEN 1 END),
                          count(DISTINCT CASE WHEN tool_start THEN tool_use_id END),
                          count(CASE WHEN role='"assistant"' AND NOT internal AND attempt<>?5 THEN 1 END)
                   FROM visible
                   HAVING count(CASE WHEN role='"assistant"' AND NOT internal AND attempt=?5 THEN 1 END)>0"#,
                params![namespace_id,self.turn,through,run,attempt.to_string()],
                |row| Ok((sql::read_u64(row, 0)?, sql::read_u64(row, 1)?, sql::read_u64(row, 2)?, sql::read_u64(row, 3)?)),
            ).optional()?.unwrap_or_default();
        if earlier_output + thoughts + tools + messages == 0 {
            return Ok(None);
        }
        let bindings = params![namespace_id, self.namespace.session, run, through];
        let image_count = c.query_row(
            &format!("SELECT count(DISTINCT b.artifact) {TOOL_IMAGE_BINDINGS}"),
            bindings,
            |row| sql::read_u64(row, 0),
        )?;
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
        sql::validate_cut(c, &self.0.owner, &self.0.session, &self.1)?;
        let Some(namespace_id) =
            crate::namespace::find_owner_id(c, &self.0.owner, &self.0.session)?
        else {
            return Ok(None);
        };
        let row: Option<(u32, Vec<u8>, String)> = c
            .query_row(
                "SELECT f.schema_version,maka_content_bytes(b.payload,b.encoding),b.content_sha256
             FROM agent_session_history h INDEXED BY agent_session_history_run
             JOIN agent_facts f ON f.sequence=h.sequence
             JOIN contents b ON b.id=f.body_content_id
             WHERE h.namespace_id=?1 AND h.run=?2 AND h.step=?3
               AND h.kind='model_closed' AND h.kind NOT IN ('cell','external_task_observed','external_effect') AND h.attempt=?4 AND h.sequence<=?5",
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

pub(super) struct ProjectedToolAt(
    pub(super) HistoryNamespace,
    pub(super) HistoryCut,
    pub(super) RunId,
    pub(super) ToolKey,
);
impl Query for ProjectedToolAt {
    type Output = Option<crate::fold::Tool>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let row: Option<String> = c
            .query_row(
                "SELECT maka_content_text(t.body,t.body_encoding) FROM agent_tools t JOIN agent_runs r ON r.run=t.run
             JOIN agent_facts f ON f.run=r.run AND f.revision=r.revision
             WHERE t.run=?1 AND t.key=?2 AND r.owner=?3 AND r.session=?4 AND f.sequence<=?5",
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
            .query_row(
                "SELECT maka_content_text(t.body,t.body_encoding) FROM agent_cells t JOIN agent_runs r ON r.run=t.run
             JOIN agent_facts f ON f.run=r.run AND f.revision=r.revision
             WHERE t.run=?1 AND t.cell=?2 AND r.owner=?3 AND r.session=?4 AND f.sequence<=?5",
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
