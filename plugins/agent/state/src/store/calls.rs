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
use maka_agent_facts::durable::{CallSpeaker, CallSummary, CallUtterance};
use rusqlite::{OptionalExtension, params};

struct PendingTool(RunId, String);

impl Query for PendingTool {
    type Output = Option<Fact>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        sql::pending_call_tool(c, self.0, &self.1)
    }
}

impl Store {
    pub async fn pending_call_tool(
        &self,
        run: RunId,
        operation_id: String,
    ) -> Result<Option<Fact>, StoreError> {
        self.data.query(PendingTool(run, operation_id)).await
    }

    pub async fn call_summaries(
        &self,
        owner: RunOwner,
        session: String,
    ) -> Result<Vec<CallSummary>, StoreError> {
        crate::cold_archive::query_session_or_thaw(
            &self.data,
            &owner,
            &session,
            false,
            Summaries(owner.clone(), session.clone()),
        )
        .await
    }
    pub async fn call_page(
        &self,
        owner: RunOwner,
        session: String,
        run: RunId,
        after: u64,
        limit: u32,
    ) -> Result<Vec<CallUtterance>, StoreError> {
        crate::cold_archive::query_session_or_thaw(
            &self.data,
            &owner,
            &session,
            false,
            Page(owner.clone(), session.clone(), run, after, limit),
        )
        .await
    }
    pub async fn call_delta(
        &self,
        owner: RunOwner,
        session: String,
        after: u64,
    ) -> Result<Option<(u64, String)>, StoreError> {
        self.data.query(Delta(owner, session, after)).await
    }

    pub fn check_voice_choice_in_tx(
        c: &Connection,
        owner: &RunOwner,
        session: &str,
        id: FactId,
        shown_at: i64,
    ) -> Result<(), StoreError> {
        Evidence(owner.clone(), session.to_owned(), id, shown_at).execute(c)
    }

    pub async fn interrupted_calls(&self, owner: RunOwner) -> Result<Vec<RunId>, StoreError> {
        let through = *self
            .domain
            .inner
            .host_start
            .get()
            .ok_or_else(|| invalid("host start missing"))?;
        self.data.query(Interrupted(owner, through)).await
    }

    pub async fn call_baseline(
        &self,
        owner: RunOwner,
        session: String,
    ) -> Result<Option<(u64, i64, String)>, StoreError> {
        self.data.query(Baseline(owner, session)).await
    }

    pub async fn recent_utterances(
        &self,
        owner: RunOwner,
        session: String,
        after: u64,
        limit: u32,
    ) -> Result<Vec<(u64, CallUtterance)>, StoreError> {
        self.data.query(Recent(owner, session, after, limit)).await
    }

    pub async fn utterances_after(
        &self,
        owner: RunOwner,
        session: String,
        after: u64,
        limit: u32,
    ) -> Result<Vec<(u64, CallUtterance)>, StoreError> {
        self.data.query(Forward(owner, session, after, limit)).await
    }

    pub async fn check_voice_choice(
        &self,
        owner: RunOwner,
        session: String,
        id: FactId,
        shown_at: i64,
    ) -> Result<(), StoreError> {
        self.data
            .query(Evidence(owner, session, id, shown_at))
            .await
    }
}

struct Evidence(RunOwner, String, FactId, i64);
impl Query for Evidence {
    type Output = ();
    fn execute(self, c: &Connection) -> Result<(), StoreError> {
        let run:Option<String>=c.prepare_cached("SELECT f.run FROM agent_facts f JOIN agent_runs r ON r.run=f.run WHERE f.id=?1 AND r.owner=?2 AND r.session=?3 AND r.local=1 AND r.realtime=1 AND r.terminal IS NULL AND r.stopped=0")?
           .query_row(params![self.2.to_string(),serde_json::to_string(&self.0)?,self.1],|r|r.get(0)).optional()?;
        if let Some(run) = run
            && let Some(record) = sql::fact(c, run_id(&run)?, self.2)?
            && let Fact::CallUtterance(line) = record.fact
            && line.speaker == CallSpeaker::User
            && line.occurred_at.0 > self.3
        {
            return Ok(());
        }
        Err(invalid("baka_choice_voice_evidence_invalid"))
    }
}

struct Recent(RunOwner, String, u64, u32);
impl Query for Recent {
    type Output = Vec<(u64, CallUtterance)>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let Some(namespace) = crate::namespace::find_owner_id(c, &self.0, &self.1)? else {
            return Ok(vec![]);
        };
        let mut statement=c.prepare_cached("SELECT h.sequence,maka_content_bytes(b.payload,b.encoding)
            FROM agent_session_history h INDEXED BY agent_session_history_kind
            JOIN agent_facts f ON f.sequence=h.sequence JOIN contents b ON b.id=f.body_content_id
            WHERE h.namespace_id=?1 AND h.kind='call_utterance' AND h.kind NOT IN ('cell','external_task_observed','external_effect')
            AND h.sequence>?2 ORDER BY h.sequence DESC LIMIT ?3")?;
        let mut rows = statement.query(params![namespace, self.2, self.3])?;
        let mut lines = Vec::new();
        while let Some(row) = rows.next()? {
            let record: RecordedFact = serde_json::from_slice(&row.get::<_, Vec<u8>>(1)?)?;
            let Fact::CallUtterance(line) = record.fact else {
                return Err(invalid("incorrect utterance index"));
            };
            lines.push((row.get(0)?, line));
        }
        lines.reverse();
        Ok(lines)
    }
}

struct Forward(RunOwner, String, u64, u32);
impl Query for Forward {
    type Output = Vec<(u64, CallUtterance)>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let Some(namespace) = crate::namespace::find_owner_id(c, &self.0, &self.1)? else {
            return Ok(vec![]);
        };
        let mut statement=c.prepare_cached("SELECT h.sequence,maka_content_bytes(b.payload,b.encoding)
            FROM agent_session_history h INDEXED BY agent_session_history_kind
            JOIN agent_facts f ON f.sequence=h.sequence JOIN contents b ON b.id=f.body_content_id
            WHERE h.namespace_id=?1 AND h.kind='call_utterance' AND h.kind NOT IN ('cell','external_task_observed','external_effect')
            AND h.sequence>?2 ORDER BY h.sequence ASC LIMIT ?3")?;
        let mut rows = statement.query(params![namespace, self.2, self.3])?;
        let mut lines = Vec::new();
        while let Some(row) = rows.next()? {
            let record: RecordedFact = serde_json::from_slice(&row.get::<_, Vec<u8>>(1)?)?;
            let Fact::CallUtterance(line) = record.fact else {
                return Err(invalid("incorrect utterance index"));
            };
            lines.push((row.get(0)?, line));
        }
        Ok(lines)
    }
}

struct Baseline(RunOwner, String);
impl Query for Baseline {
    type Output = Option<(u64, i64, String)>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let Some(namespace) = crate::namespace::find_owner_id(c, &self.0, &self.1)? else {
            return Ok(None);
        };
        let row:Option<(u64,Vec<u8>)>=c.prepare_cached("SELECT h.sequence,maka_content_bytes(b.payload,b.encoding) FROM agent_session_history h INDEXED BY agent_session_history_kind JOIN agent_facts f ON f.sequence=h.sequence JOIN contents b ON b.id=f.body_content_id WHERE h.namespace_id=? AND h.kind='context_compacted' AND h.kind NOT IN ('cell','external_task_observed','external_effect') ORDER BY h.sequence DESC LIMIT 1")?.query_row([namespace],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        let Some((seq, bytes)) = row else {
            return Ok(None);
        };
        let record: RecordedFact = serde_json::from_slice(&bytes)?;
        let Fact::ContextCompacted { baseline } = record.fact else {
            return Err(invalid("invalid compaction index"));
        };
        let summary: maka_agent_facts::context::CompactedContext =
            serde_json::from_slice(&sql::owned_content(c, record.run, &baseline)?)?;
        Ok(summary
            .checkpoint
            .summary
            .text_value()
            .map(|s| (seq, record.at.0, s.to_owned())))
    }
}

struct Interrupted(RunOwner, u64);
impl Query for Interrupted {
    type Output = Vec<RunId>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let mut stmt=c.prepare_cached("SELECT run FROM agent_runs WHERE owner=? AND realtime=1 AND local=1 AND terminal IS NULL AND admission_sequence<=?")?;
        let ids = stmt.query_map(params![serde_json::to_string(&self.0)?, self.1], |row| {
            row.get::<_, String>(0)
        })?;
        ids.map(|id| run_id(&id?)).collect()
    }
}

fn run_id(s: &str) -> Result<RunId, StoreError> {
    RunId::try_from(uuid::Uuid::parse_str(s).map_err(|e| invalid(e.to_string()))?).map_err(invalid)
}

struct Summaries(RunOwner, String);
impl Query for Summaries {
    type Output = Vec<CallSummary>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let mut stmt=c.prepare_cached(
            "SELECT r.run, first.at, last.at, r.utterance_count
             FROM agent_runs r JOIN agent_facts first ON first.sequence=r.admission_sequence
             LEFT JOIN agent_facts last ON last.run=r.run AND last.revision=r.revision AND r.terminal IS NOT NULL
             WHERE r.owner=? AND r.session=? AND r.realtime=1 AND r.utterance_count>0 ORDER BY r.admission_sequence")?;
        let mut rows = stmt.query(params![serde_json::to_string(&self.0)?, self.1])?;
        let mut calls = Vec::new();
        while let Some(row) = rows.next()? {
            calls.push(CallSummary {
                call_id: run_id(&row.get::<_, String>(0)?)?,
                started_at: UnixMillis(row.get(1)?),
                ended_at: row.get::<_, Option<i64>>(2)?.map(UnixMillis),
                count: row.get(3)?,
            });
        }
        Ok(calls)
    }
}

struct Page(RunOwner, String, RunId, u64, u32);
impl Query for Page {
    type Output = Vec<CallUtterance>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let mut stmt = c.prepare_cached(
            "SELECT maka_content_bytes(b.payload,b.encoding) FROM agent_runs r
             JOIN agent_facts f ON f.run=r.run JOIN agent_session_history h ON h.sequence=f.sequence
             JOIN contents b ON b.id=f.body_content_id
             WHERE r.owner=?1 AND r.session=?2 AND r.run=?3 AND r.realtime=1
             AND f.revision>?4 AND h.kind='call_utterance' ORDER BY f.revision LIMIT ?5",
        )?;
        let mut rows = stmt.query(params![
            serde_json::to_string(&self.0)?,
            self.1,
            self.2.to_string(),
            self.3,
            self.4.min(100)
        ])?;
        let mut lines = Vec::new();
        while let Some(row) = rows.next()? {
            let record: RecordedFact = serde_json::from_slice(&row.get::<_, Vec<u8>>(0)?)?;
            let Fact::CallUtterance(line) = record.fact else {
                return Err(invalid("incorrect utterance index"));
            };
            lines.push(line);
        }
        Ok(lines)
    }
}

struct Delta(RunOwner, String, u64);
impl Query for Delta {
    type Output = Option<(u64, String)>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let Some(ns) = crate::namespace::find_owner_id(c, &self.0, &self.1)? else {
            return Ok(None);
        };
        let mut stmt=c.prepare_cached(
            "SELECT h.sequence,maka_content_bytes(b.payload,b.encoding)
             FROM agent_session_history h JOIN agent_facts f ON f.sequence=h.sequence
             JOIN contents b ON b.id=f.body_content_id
             WHERE h.namespace_id=?1 AND h.sequence>?2 AND h.kind IN ('call_utterance','call_tool_settled')
             AND h.kind NOT IN ('cell','external_task_observed','external_effect')
             ORDER BY h.sequence ASC LIMIT 128")?;
        let mut rows = stmt.query(params![ns, self.2])?;
        let mut through = None;
        let mut delta = String::from("[");
        const BUDGET: usize = 32 * 1024;
        while let Some(row) = rows.next()? {
            let record: RecordedFact = serde_json::from_slice(&row.get::<_, Vec<u8>>(1)?)?;
            let mut item = match record.fact {
                Fact::CallUtterance(line) => serde_json::to_value(line)?,
                Fact::CallToolSettled {
                    operation,
                    settlement,
                    ..
                } => {
                    let Some(RecordedFact {
                        fact: Fact::CallToolAdmitted { name, .. },
                        ..
                    }) = sql::fact(c, record.run, operation)?
                    else {
                        return Err(invalid("missing call tool admission"));
                    };
                    serde_json::json!({"tool":name,"operation":operation,"settlement":settlement,"result":{"run":record.run,"fact":record.id}})
                }
                _ => return Err(invalid("invalid call delta index")),
            };
            let mut encoded = serde_json::to_string(&item)?.replace('<', r"\u003c");
            if delta.len() + encoded.len() + 2 > BUDGET {
                if through.is_some() {
                    break;
                }
                item = serde_json::json!({"run":record.run,"fact":record.id,"truncated":true,"preview":item["text"].as_str().map(|s|s.chars().take(512).collect::<String>())});
                encoded = serde_json::to_string(&item)?.replace('<', r"\u003c");
            }
            if through.is_some() {
                delta.push(',');
            }
            delta.push_str(&encoded);
            through = Some(row.get(0)?);
        }
        delta.push(']');
        Ok(through.map(|seq| (seq, delta)))
    }
}
