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

use crate::store::invalid;
use maka_agent_facts::memory::*;
use maka_event_log::{
    StoreError,
    connection::Query,
    writeback::{Notification, Prepared, Statement},
};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

pub mod automatic;
pub mod extraction;
mod matching;
pub(crate) mod migrate_pinned;
pub mod pending;
pub mod pinned;
pub mod reads;
pub mod recall;
pub mod resolution;

fn revision_value(value: i64) -> Result<MemoryRevision, StoreError> {
    Ok(MemoryRevision(
        u64::try_from(value).map_err(|_| invalid("negative memory revision"))?,
    ))
}

#[derive(Clone)]
pub struct Scope {
    pub namespace: String,
    pub location: String,
    pub binding: ScopeBinding,
}

#[derive(Clone)]
pub enum ScopeBinding {
    Personal,
    Session {
        id: String,
        basis: maka_sandbox::workspace::PermissionBasis,
    },
    RegisteredProject {
        id: String,
        identity: String,
        path: String,
    },
}

impl Scope {
    fn session_binding(&self) -> Option<(&str, maka_sandbox::workspace::PermissionBasis)> {
        match &self.binding {
            ScopeBinding::Session { id, basis } => Some((id, *basis)),
            _ => None,
        }
    }

    fn validate(&self, c: &Connection) -> Result<(), StoreError> {
        let valid = match &self.binding {
            ScopeBinding::Personal => true,
            ScopeBinding::Session { id, basis } => {
                crate::interactions::sql::current_basis(c, id)? == Some(*basis)
            }
            ScopeBinding::RegisteredProject { id, identity, path } => c
                .prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM projects p JOIN project_locations l ON l.project_id=p.id
                     WHERE p.id=? AND p.identity=? AND p.archived_at IS NULL AND l.path=?)",
                )?
                .query_row(params![id, identity, path], |row| row.get(0))?,
        };
        if !valid {
            return Err(invalid("memory scope binding changed"));
        }
        Ok(())
    }
}

fn record(
    c: &Connection,
    scope: &Scope,
    id: &MemoryId,
) -> Result<Option<MemoryRecord>, StoreError> {
    scope.validate(c)?;
    let row = c.query_row("SELECT m.revision,m.mode,m.state,v.body,m.created_at,m.modified_at,v.metadata,m.assertion FROM agent_memories m JOIN agent_memory_versions v ON v.namespace=m.namespace AND v.scope=m.scope AND v.id=m.id AND v.revision=m.assertion WHERE m.namespace=?1 AND m.scope=?2 AND m.id=?3 AND m.state='active'", params![scope.namespace,scope.location,id.0.to_string()], |r| Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get(4)?,r.get(5)?,r.get::<_,String>(6)?,r.get::<_,i64>(7)?))).optional()?;
    row.map(
        |(revision, mode, state, body, created_at, modified_at, metadata, assertion)| {
            Ok(MemoryRecord {
                assertion: revision_value(assertion)?,
                id: id.clone(),
                revision: revision_value(revision)?,
                mode: serde_json::from_value(serde_json::Value::String(mode))?,
                state: serde_json::from_value(serde_json::Value::String(state))?,
                body,
                metadata: serde_json::from_str(&metadata)?,
                created_at,
                modified_at,
            })
        },
    )
    .transpose()
}
pub struct Read {
    pub scope: Scope,
    pub id: MemoryId,
}
impl Query for Read {
    type Output = Option<MemoryRecord>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        record(c, &self.scope, &self.id)
    }
}
pub enum PageFilter {
    Active,
    Pending,
    Section(MemorySection),
}
pub struct Page {
    pub scope: Scope,
    pub filter: PageFilter,
    pub after: Option<MemoryId>,
    pub limit: u32,
}
impl Query for Page {
    type Output = Vec<MemoryRecord>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        self.scope.validate(c)?;
        if !(1..=101).contains(&self.limit) {
            return Err(invalid("memory page limit"));
        }
        let pending = matches!(self.filter, PageFilter::Pending);
        let (index, mode) = match self.filter {
            PageFilter::Active | PageFilter::Pending => ("agent_memories_active", ""),
            PageFilter::Section(MemorySection::Always) => {
                ("agent_memories_mode", "AND m.mode='user_always'")
            }
            PageFilter::Section(MemorySection::Automatic) => {
                ("agent_memories_active", "AND m.mode<>'user_always'")
            }
        };
        let mut statement = c.prepare_cached(&format!(
            "SELECT m.id,m.revision,m.mode,v.body,m.created_at,m.modified_at,v.metadata,m.assertion
             FROM agent_memories m INDEXED BY {index}
             CROSS JOIN agent_memory_versions v
               ON (v.namespace,v.scope,v.id,v.revision)=(m.namespace,m.scope,m.id,m.assertion)
             WHERE m.namespace=?1 AND m.scope=?2 AND m.state=?5 AND m.id>?3 {mode}
             ORDER BY m.id LIMIT ?4"
        ))?;
        let mut rows = statement.query(params![
            self.scope.namespace,
            self.scope.location,
            self.after.map(|id| id.0.to_string()).unwrap_or_default(),
            self.limit,
            if pending { "unresolved" } else { "active" }
        ])?;
        let state = if pending {
            MemoryState::Unresolved
        } else {
            MemoryState::Active
        };
        let mut records = Vec::new();
        while let Some(row) = rows.next()? {
            records.push(page_record(row, state)?);
        }
        Ok(records)
    }
}

fn page_record(row: &rusqlite::Row<'_>, state: MemoryState) -> Result<MemoryRecord, StoreError> {
    let id = row.get::<_, String>(0)?;
    Ok(MemoryRecord {
        id: MemoryId(uuid::Uuid::parse_str(&id).map_err(|e| invalid(e.to_string()))?),
        revision: revision_value(row.get(1)?)?,
        mode: serde_json::from_value(serde_json::Value::String(row.get(2)?))?,
        state,
        body: row.get(3)?,
        created_at: row.get(4)?,
        modified_at: row.get(5)?,
        metadata: serde_json::from_str(&row.get::<_, String>(6)?)?,
        assertion: revision_value(row.get(7)?)?,
    })
}
// Only the native user-management service constructs this statement. It is not a model tool.
pub(crate) struct UserChange {
    pub source_scope: Option<Scope>,
    pub scope: Scope,
    pub edit: MemoryEdit,
    pub operation: uuid::Uuid,
    pub at: i64,
}
impl Statement for UserChange {
    type Value = MemoryResult;
    type Output = MemoryResult;
    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let result = self.apply(c)?;
        let changed = matches!(
            result,
            MemoryResult::Saved { .. }
                | MemoryResult::Deleted { .. }
                | MemoryResult::EvidenceAdded { .. }
        );
        Ok(Prepared {
            value: result,
            changed,
            notification: Notification::NONE,
        })
    }
    fn committed(value: Self::Value) -> Self::Output {
        value
    }
    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}
impl UserChange {
    fn apply(&self, c: &Connection) -> Result<MemoryResult, StoreError> {
        self.scope.validate(c)?;
        if let Some(source) = &self.source_scope {
            source.validate(c)?;
        }
        if let MemoryEdit::AddEvidence {
            id,
            expected_revision,
            assertion,
            reference,
        } = &self.edit
        {
            return append_evidence(
                c,
                &self.scope,
                id,
                *expected_revision,
                *assertion,
                reference,
                self.operation,
            );
        }
        let (id, expected, body) = match &self.edit {
            MemoryEdit::AddEvidence { .. } => unreachable!(),
            MemoryEdit::CreateAlways { .. } => {
                return Err(invalid("pinned creation requires memory resolution"));
            }
            MemoryEdit::Create { body, .. } => (MemoryId(uuid::Uuid::new_v4()), None, Some(body)),
            MemoryEdit::Correct {
                id,
                expected_revision,
                body,
                ..
            }
            | MemoryEdit::Restore {
                id,
                expected_revision,
                body,
                ..
            } => (id.clone(), Some(*expected_revision), Some(body)),
            MemoryEdit::SetAlways {
                id,
                expected_revision,
                ..
            }
            | MemoryEdit::Delete {
                id,
                expected_revision,
            } => (id.clone(), Some(*expected_revision), None),
        };
        if body.is_some_and(|b| b.trim().is_empty() || b.len() > 16384) {
            return Err(invalid("memory body must contain 1..16384 UTF-8 bytes"));
        }
        let metadata = match &self.edit {
            MemoryEdit::Create { metadata, .. }
            | MemoryEdit::Correct { metadata, .. }
            | MemoryEdit::Restore { metadata, .. } => Some(metadata),
            _ => None,
        };
        if metadata.is_some_and(|m| matches!(m.temporal, MemoryTemporal::Interval { start, end: Some(end) } if end <= start)) {
            return Err(invalid("memory validity must be a nonempty interval"));
        }
        if let MemoryEdit::Create { body, metadata } = &self.edit
            && let Some(result) =
                matching::create(c, &self.scope, body, metadata, self.operation, self.at)?
        {
            return Ok(result);
        }
        let key = id.0.to_string();
        let current=c.query_row("SELECT revision,assertion,state,mode FROM agent_memories WHERE namespace=?1 AND scope=?2 AND id=?3",params![self.scope.namespace,self.scope.location,key],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?))).optional()?;
        let mut corrects = None;
        let revision = if let Some(expected) = expected {
            let Some((revision, assertion, state, _)) = &current else {
                return Ok(MemoryResult::NotFound);
            };
            if *revision as u64 != expected.0 {
                return Ok(MemoryResult::Conflict {
                    actual: revision_value(*revision)?,
                });
            }
            if matches!(self.edit, MemoryEdit::Restore { .. }) != (state == "suppressed") {
                return Ok(MemoryResult::InvalidState);
            }
            if body.is_some() {
                corrects = Some(*assertion);
            }
            revision
                .checked_add(1)
                .ok_or_else(|| invalid("memory revision exhausted"))?
        } else {
            1
        };
        let deleted = matches!(self.edit, MemoryEdit::Delete { .. });
        let mode = match self.edit {
            MemoryEdit::SetAlways { always: true, .. } => "user_always",
            MemoryEdit::Correct { .. }
                if current.as_ref().is_some_and(|row| row.3 == "user_always") =>
            {
                "user_always"
            }
            _ => "user_recall",
        };
        let assertion = if body.is_some() {
            revision
        } else {
            current
                .as_ref()
                .ok_or_else(|| invalid("memory assertion missing"))?
                .1
        };
        c.execute("INSERT INTO agent_memories(namespace,scope,id,revision,assertion,mode,state,created_at,modified_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?8) ON CONFLICT(namespace,scope,id) DO UPDATE SET revision=excluded.revision,assertion=excluded.assertion,mode=excluded.mode,state=excluded.state,modified_at=excluded.modified_at",params![self.scope.namespace,self.scope.location,key,revision,assertion,mode,if deleted{"suppressed"}else{"active"},self.at])?;
        if let Some(body) = body {
            c.execute("UPDATE agent_memory_versions SET disposition='corrected' WHERE namespace=?1 AND scope=?2 AND id=?3 AND disposition='current'",params![self.scope.namespace,self.scope.location,key])?;
            let source = MemorySource::UserOperation {
                operation_id: self.operation,
                observed_at: self.at,
            };
            let digest = matching::digest(body);
            c.execute("INSERT INTO agent_memory_versions(namespace,scope,id,revision,body,source,corrects,digest,disposition,metadata) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,'current',?9)",params![self.scope.namespace,self.scope.location,key,revision,body,serde_json::to_string(&source)?,corrects,digest,serde_json::to_string(metadata.ok_or_else(|| invalid("missing assertion metadata"))?)?])?;
        }
        if body.is_some() {
            c.execute("INSERT INTO agent_memory_evidence(namespace,scope,id,assertion,source,source_key) SELECT namespace,scope,id,revision,source,source FROM agent_memory_versions WHERE namespace=?1 AND scope=?2 AND id=?3 AND revision=?4", params![self.scope.namespace,self.scope.location,key,revision])?;
        }
        if mode == "user_always" {
            pinned::check_budget(c, &self.scope)?;
        }
        if deleted {
            c.execute("UPDATE agent_memory_versions SET disposition='suppressed' WHERE namespace=?1 AND scope=?2 AND id=?3",params![self.scope.namespace,self.scope.location,key])?;
        }
        c.execute("INSERT INTO agent_memory_scopes(namespace,scope,revision) VALUES(?1,?2,1) ON CONFLICT(namespace,scope) DO UPDATE SET revision=revision+1",params![self.scope.namespace,self.scope.location])?;
        Ok(if deleted {
            MemoryResult::Deleted {
                id,
                revision: revision_value(revision)?,
            }
        } else {
            MemoryResult::Saved {
                id,
                revision: revision_value(revision)?,
            }
        })
    }
}

pub struct History {
    pub scope: Scope,
    pub id: MemoryId,
    pub after: Option<MemoryRevision>,
    pub limit: u32,
}
impl Query for History {
    type Output = Vec<MemoryVersion>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        self.scope.validate(c)?;
        if !(1..=101).contains(&self.limit) {
            return Err(invalid("memory history limit"));
        }
        let mut statement=c.prepare("SELECT v.revision,v.body,v.source,v.corrects,v.metadata,v.method FROM agent_memory_versions v JOIN agent_memories m ON m.namespace=v.namespace AND m.scope=v.scope AND m.id=v.id WHERE v.namespace=?1 AND v.scope=?2 AND v.id=?3 AND m.state<>'suppressed' AND v.disposition<>'suppressed' AND v.revision>?4 ORDER BY v.revision LIMIT ?5")?;
        let rows = statement.query_map(
            params![
                self.scope.namespace,
                self.scope.location,
                self.id.0.to_string(),
                i64::try_from(self.after.map(|r| r.0).unwrap_or(0))
                    .map_err(|_| invalid("memory history cursor overflow"))?,
                self.limit
            ],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                ))
            },
        )?;
        rows.map(|r| {
            let (revision, body, source, corrects, metadata, generation) = r?;
            Ok(MemoryVersion {
                revision: revision_value(revision)?,
                body,
                source: serde_json::from_str(&source)?,
                metadata: serde_json::from_str(&metadata)?,
                generation: serde_json::from_value(serde_json::Value::String(generation))?,
                corrects: corrects.map(revision_value).transpose()?,
            })
        })
        .collect()
    }
}

fn append_evidence(
    c: &Connection,
    scope: &Scope,
    id: &MemoryId,
    expected: MemoryRevision,
    assertion: MemoryRevision,
    reference: &MemoryEvidenceReference,
    operation: uuid::Uuid,
) -> Result<MemoryResult, StoreError> {
    let key = id.0.to_string();
    let current: Option<(i64, i64, String)> = c.query_row("SELECT revision,assertion,state FROM agent_memories WHERE namespace=? AND scope=? AND id=?", params![scope.namespace,scope.location,key], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
    let Some((revision, current_assertion, state)) = current else {
        return Ok(MemoryResult::NotFound);
    };
    if revision as u64 != expected.0 {
        return Ok(MemoryResult::Conflict {
            actual: revision_value(revision)?,
        });
    }
    if state != "active" || current_assertion as u64 != assertion.0 {
        return Ok(MemoryResult::InvalidState);
    }
    if let Ok(expected_owner) =
        serde_json::from_str::<maka_agent_facts::durable::RunOwner>(&scope.namespace)
    {
        let _ = crate::recall::index::catch_up_session(
            c,
            &expected_owner,
            &scope.namespace,
            &reference.session_id,
        )?;
    }
    let (body, fact, observed_at) = evidence_source(
        c,
        &scope.namespace,
        &reference.session_id,
        reference.sequence,
        reference.item_index,
    )?;
    if fact != reference.fact_id.to_string()
        || hex::encode(Sha256::digest(body.as_bytes())) != reference.fingerprint
        || reference.quote.is_empty()
        || reference.quote.len() > 16384
        || body.get(reference.start as usize..reference.end as usize)
            != Some(reference.quote.as_str())
    {
        return Err(invalid("memory evidence does not match immutable source"));
    }
    let source_key = hex::encode(Sha256::digest(serde_json::to_vec(reference)?));
    let source = MemorySource::Conversation {
        reference: reference.clone(),
        observed_at,
        operation_id: operation,
    };
    let inserted = c.execute("INSERT INTO agent_memory_evidence(namespace,scope,id,assertion,source,source_key) VALUES(?,?,?,?,?,?) ON CONFLICT(namespace,scope,id,assertion,source_key) DO NOTHING", params![scope.namespace,scope.location,key,current_assertion,serde_json::to_string(&source)?,source_key])?;
    if inserted == 0 {
        return Ok(MemoryResult::Saved {
            id: id.clone(),
            revision: expected,
        });
    }
    let next = revision
        .checked_add(1)
        .ok_or_else(|| invalid("memory revision exhausted"))?;
    c.execute(
        "UPDATE agent_memories SET revision=? WHERE namespace=? AND scope=? AND id=?",
        params![next, scope.namespace, scope.location, key],
    )?;
    c.execute(
        "UPDATE agent_memory_scopes SET revision=revision+1 WHERE namespace=? AND scope=?",
        params![scope.namespace, scope.location],
    )?;
    Ok(MemoryResult::Saved {
        id: id.clone(),
        revision: revision_value(next)?,
    })
}
pub struct Evidence {
    pub scope: Scope,
    pub id: MemoryId,
    pub assertion: MemoryRevision,
    pub after: Option<u64>,
    pub limit: u32,
}
impl Query for Evidence {
    type Output = Vec<MemoryEvidence>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        self.scope.validate(c)?;
        if !(1..=101).contains(&self.limit) {
            return Err(invalid("memory evidence limit"));
        }
        let mut statement = c.prepare("SELECT e.sequence,e.source FROM agent_memory_evidence e JOIN agent_memories m ON m.namespace=e.namespace AND m.scope=e.scope AND m.id=e.id JOIN agent_memory_versions v ON v.namespace=e.namespace AND v.scope=e.scope AND v.id=e.id AND v.revision=e.assertion WHERE e.namespace=? AND e.scope=? AND e.id=? AND e.assertion=? AND e.sequence>? AND m.state<>'suppressed' AND v.disposition<>'suppressed' ORDER BY e.sequence LIMIT ?")?;
        let rows = statement.query_map(
            params![
                self.scope.namespace,
                self.scope.location,
                self.id.0.to_string(),
                i64::try_from(self.assertion.0).map_err(|_| invalid("assertion overflow"))?,
                i64::try_from(self.after.unwrap_or(0))
                    .map_err(|_| invalid("evidence cursor overflow"))?,
                self.limit
            ],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        )?;
        rows.map(|row| {
            let (id, source) = row?;
            Ok(MemoryEvidence {
                id: u64::try_from(id).map_err(|_| invalid("negative evidence cursor"))?,
                source: serde_json::from_str(&source)?,
            })
        })
        .collect()
    }
}

// A queued message can wait across a manual correction. Its last submitted
// version is the observation, even when it is delivered much later.
fn evidence_time(
    c: &Connection,
    session: &str,
    request: Option<&str>,
    fact_at: i64,
) -> Result<i64, StoreError> {
    let Some(request) = request else {
        return Ok(fact_at);
    };
    let mut statement = c.prepare_cached(
        "SELECT e.at,json_extract(maka_content_text(b.payload,b.encoding),
                '$.edit.kind','$.edit.request.source.digest','$.edit.request.spec.backend.descriptor.digest')
         FROM agent_history_queue_requests k
         JOIN agent_queue_events e ON e.session=k.session AND e.revision=k.revision AND e.id=k.event_id
         JOIN contents b ON b.id=e.body_content_id
         WHERE k.session=? AND k.request=? ORDER BY k.revision DESC",
    )?;
    let mut versions = statement.query(params![session, request])?;
    let mut later = None;
    while let Some(version) = versions.next()? {
        let at: i64 = version.get(0)?;
        let (edit, source, backend): (String, String, Option<String>) =
            serde_json::from_str(&version.get::<_, String>(1)?)?;
        // User edits retain the backend, even if the user resubmits identical text.
        // A dispatch-time descriptor refresh retains the source and changes the backend.
        if let Some((later_at, later_source, later_backend)) = later
            && (source != later_source || backend == later_backend)
        {
            return Ok(later_at);
        }
        if edit == "enqueue" {
            return Ok(at);
        }
        later = Some((at, source, backend));
    }
    Err(invalid("memory evidence queue source unavailable"))
}

fn evidence_source(
    c: &Connection,
    namespace: &str,
    session: &str,
    sequence: u64,
    item_index: u64,
) -> Result<(String, String, i64), StoreError> {
    let Some(ns_id) = crate::namespace::find_id(c, namespace, session)? else {
        return Err(invalid("memory evidence source unavailable"));
    };
    let seq_i64 = i64::try_from(sequence).map_err(|_| invalid("source sequence overflow"))?;
    let ord_i64 = i64::try_from(item_index).map_err(|_| invalid("source ordinal overflow"))?;
    type EvidenceSourceRow = (
        String,
        Option<i64>,
        Option<i64>,
        Option<i64>,
        Option<String>,
        i64,
        String,
        Option<String>,
        Option<i64>,
        Option<i64>,
    );
    let source: Option<EvidenceSourceRow> = c
        .query_row(
            "SELECT maka_content_text(d.body,d.body_encoding),d.body_ref_sequence,d.body_ref_start,d.body_ref_end,COALESCE(h.fact_id,d.fact_id),d.at,s.configuration,q.request,d.block_id,d.block_slot
             FROM agent_recall_messages d LEFT JOIN agent_session_history h ON h.namespace_id=d.namespace_id AND h.sequence=d.sequence
             JOIN session_control s ON s.id=?2
             LEFT JOIN agent_queue_items q ON q.session=?2 AND q.message=d.message AND q.owner=?5
                    AND q.accepted_run=d.run AND q.state='delivered' AND d.role='\"user\"'
             WHERE d.namespace_id=?1 AND d.sequence=?3 AND d.ordinal=?4 AND d.internal=0 AND s.archived=0
               AND NOT EXISTS(SELECT 1 FROM session_retirements WHERE session_id=?2 AND remove_session=1)",
            params![ns_id, session, seq_i64, ord_i64, namespace],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                    r.get(9)?,
                ))
            },
        )
        .optional()?;
    let Some((
        mut body,
        ref_seq,
        ref_start,
        ref_end,
        fact,
        fact_at,
        configuration,
        request,
        block_id,
        block_slot,
    )) = source
    else {
        return Err(invalid("memory evidence source unavailable"));
    };
    let Some(fact) = fact else {
        return Err(invalid("memory evidence source unavailable"));
    };
    if let (Some(bid), Some(bslot)) = (block_id, block_slot) {
        body = crate::recall::blocks::load_slot(c, bid, bslot)?.body;
    }
    if let Some(ref_seq) = ref_seq {
        body = crate::recall::index::resolve_body_ref(
            c, ns_id, sequence, ref_seq, ref_start, ref_end,
        )?;
    }
    let configuration: serde_json::Value = serde_json::from_str(&configuration)?;
    if configuration
        .get("incognito")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return Err(invalid("memory evidence source is incognito"));
    }
    Ok((
        body,
        fact,
        evidence_time(c, session, request.as_deref(), fact_at)?,
    ))
}
pub struct CaptureEvidence {
    pub scope: Scope,
    pub selection: MemorySourceSelection,
}
impl Query for CaptureEvidence {
    type Output = MemoryEvidenceReference;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        self.scope.validate(c)?;
        let selected = self.selection;
        let (body, fact, _) = evidence_source(
            c,
            &self.scope.namespace,
            &selected.session_id,
            selected.sequence,
            selected.item_index,
        )?;
        if selected.quote.is_empty()
            || selected.quote.len() > 16384
            || body.get(selected.start as usize..selected.end as usize)
                != Some(selected.quote.as_str())
        {
            return Err(invalid("memory evidence span does not match source"));
        }
        Ok(MemoryEvidenceReference {
            session_id: selected.session_id,
            sequence: selected.sequence,
            item_index: selected.item_index,
            fact_id: uuid::Uuid::parse_str(&fact).map_err(|e| invalid(e.to_string()))?,
            fingerprint: hex::encode(Sha256::digest(body.as_bytes())),
            start: selected.start,
            end: selected.end,
            quote: selected.quote,
        })
    }
}
