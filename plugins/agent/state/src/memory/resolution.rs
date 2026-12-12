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
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_BATCH: usize = 4;
const GROUP_LIMIT: usize = 8;
const GROUP_BYTES: usize = 8192;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Relation {
    Independent,
    Equivalent,
    Supplement,
    Replaces,
    Conflict,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Judgment {
    pub relation: Relation,
    pub replacement_quote: Option<String>,
}
pub type Decisions = Vec<Vec<Judgment>>;
#[derive(Clone, Debug, Serialize)]
pub struct Candidate {
    pub id: MemoryId,
    pub revision: MemoryRevision,
    pub assertion: MemoryRevision,
    pub body: String,
    pub metadata: MemoryMetadata,
    pub mode: MemoryMode,
    pub state: MemoryState,
    pub restricted: bool,
    pub source: MemorySource,
    pub latest_observed_at: i64,
}
#[derive(Clone, Debug, Serialize)]
pub struct Snapshot {
    pub revision: u64,
    pub candidates: Vec<Candidate>,
    #[serde(skip)]
    exact_matches: Vec<Vec<usize>>,
}
pub struct Inspect {
    pub scope: Scope,
    pub writes: Vec<MemoryWrite>,
}

fn mode_name(mode: MemoryMode) -> &'static str {
    match mode {
        MemoryMode::AutoRecall => "auto_recall",
        MemoryMode::UserRecall => "user_recall",
        MemoryMode::UserAlways => "user_always",
    }
}

pub fn body(edit: &MemoryEdit) -> Option<(&str, &MemoryMetadata)> {
    match edit {
        MemoryEdit::Create { body, metadata }
        | MemoryEdit::CreateAlways { body, metadata }
        | MemoryEdit::Correct { body, metadata, .. }
        | MemoryEdit::Restore { body, metadata, .. } => Some((body, metadata)),
        _ => None,
    }
}
fn target(edit: &MemoryEdit) -> Option<(&MemoryId, MemoryRevision)> {
    match edit {
        MemoryEdit::Create { .. } | MemoryEdit::CreateAlways { .. } => None,
        MemoryEdit::Correct {
            id,
            expected_revision,
            ..
        }
        | MemoryEdit::Restore {
            id,
            expected_revision,
            ..
        }
        | MemoryEdit::Delete {
            id,
            expected_revision,
        }
        | MemoryEdit::SetAlways {
            id,
            expected_revision,
            ..
        }
        | MemoryEdit::AddEvidence {
            id,
            expected_revision,
            ..
        } => Some((id, *expected_revision)),
    }
}
fn preflight(
    c: &Connection,
    scope: &Scope,
    edit: &MemoryEdit,
) -> Result<Option<MemoryResult>, StoreError> {
    let Some((id, expected)) = target(edit) else {
        return Ok(None);
    };
    let current: Option<(i64, String)> = c
        .query_row(
            "SELECT revision,state FROM agent_memories WHERE namespace=? AND scope=? AND id=?",
            params![scope.namespace, scope.location, id.0.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((revision, state)) = current else {
        return Ok(Some(MemoryResult::NotFound));
    };
    let actual = revision_value(revision)?;
    if actual != expected {
        return Ok(Some(MemoryResult::Conflict { actual }));
    }
    if (state == "unresolved" && !matches!(edit, MemoryEdit::Delete { .. }))
        || matches!(edit, MemoryEdit::Restore { .. }) != (state == "suppressed")
    {
        return Ok(Some(MemoryResult::InvalidState));
    }
    Ok(None)
}
fn scope_revision(c: &Connection, scope: &Scope) -> Result<u64, StoreError> {
    let value: Option<i64> = c
        .query_row(
            "SELECT revision FROM agent_memory_scopes WHERE namespace=? AND scope=?",
            params![scope.namespace, scope.location],
            |r| r.get(0),
        )
        .optional()?;
    Ok(value.map(revision_value).transpose()?.map_or(0, |r| r.0))
}
pub fn validate(writes: &[MemoryWrite]) -> Result<(), StoreError> {
    if writes.is_empty() || writes.len() > MAX_BATCH {
        return Err(invalid("memory batch must contain 1..4 writes"));
    }
    let mut targets = BTreeSet::new();
    for write in writes {
        if let Some((text, meta)) = body(&write.edit) {
            if text.trim().is_empty() || text.len() > 8192 {
                return Err(invalid("memory resolution body must contain 1..8192 bytes"));
            }
            if matches!(meta.temporal, MemoryTemporal::Interval { start, end: Some(end) } if end <= start)
            {
                return Err(invalid("invalid memory interval"));
            }
        }
        if write
            .evidence
            .as_ref()
            .is_some_and(|reference| reference.quote.is_empty() || reference.quote.len() > 16384)
        {
            return Err(invalid("memory evidence quote must contain 1..16384 bytes"));
        }
        if write.evidence.is_some() && !matches!(write.edit, MemoryEdit::Create { .. }) {
            return Err(invalid("automatic writes cannot authorize user edits"));
        }
        if let Some((id, _)) = target(&write.edit)
            && !targets.insert(id.0)
        {
            return Err(invalid("multiple edits of one memory in a batch"));
        }
    }
    Ok(())
}
fn expression(text: &str) -> String {
    let lower = text.to_lowercase();
    let chars: Vec<char> = lower.chars().collect();
    // A fixed query budget, preserving deterministic order across retries.
    let grams: BTreeSet<String> = chars
        .windows(3)
        .filter(|w| w.iter().all(|c| c.is_alphanumeric()))
        .map(|w| w.iter().collect())
        .collect();
    grams
        .into_iter()
        .take(48)
        .map(|v| format!("\"{}\"", v.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" OR ")
}
const COLUMNS: &str = "m.id,m.revision,v.revision,v.body,v.metadata,m.mode,m.state,v.disposition,v.source,COALESCE((SELECT json_extract(e.source,'$.observedAt') FROM agent_memory_evidence e WHERE e.namespace=v.namespace AND e.scope=v.scope AND e.id=v.id AND e.assertion=v.revision ORDER BY json_extract(e.source,'$.observedAt') DESC LIMIT 1),json_extract(v.source,'$.observedAt'))";
const CATEGORIES: [&str; 3] = [
    "v.disposition='current' AND m.state='active' AND m.mode='auto_recall'",
    "v.disposition='current' AND m.state<>'suppressed' AND (m.mode<>'auto_recall' OR m.state='unresolved')",
    "v.disposition<>'current' OR m.state='suppressed'",
];
fn candidate_sql(exact: bool, category: &str) -> String {
    let columns = COLUMNS.replace("v.body", "t.body");
    let restored = matching::RESTORED;
    let selection = if exact {
        "t.digest=?3 AND json(v.metadata)=json(?5)"
    } else {
        "t.rowid IN (SELECT rowid FROM agent_memory_matches WHERE namespace=?1 AND scope=?2 AND digest=?3 UNION SELECT rowid FROM agent_memory_search WHERE agent_memory_search MATCH ?4 UNION SELECT a.rowid FROM agent_memories pinned JOIN agent_memory_matches a ON a.namespace=pinned.namespace AND a.scope=pinned.scope AND a.id=pinned.id AND a.assertion=pinned.assertion WHERE pinned.namespace=?1 AND pinned.scope=?2 AND pinned.mode='user_always' AND pinned.state='active')"
    };
    let limit = if exact { 1 } else { 9 };
    // Drive joins from digest/rowid hits; scope or mode indexes otherwise scan unrelated history.
    let index = if exact { "" } else { "NOT INDEXED" };
    format!(
        "SELECT {columns} FROM agent_memory_matches t {index} CROSS JOIN agent_memory_versions v ON v.namespace=t.namespace AND v.scope=t.scope AND v.id=t.id AND v.revision=t.assertion CROSS JOIN agent_memories m ON m.namespace=v.namespace AND m.scope=v.scope AND m.id=v.id WHERE t.namespace=?1 AND t.scope=?2 AND ({category}) AND ({selection}) AND NOT ({restored}) ORDER BY (t.digest=?3 AND json(v.metadata)=json(?5)) DESC,m.id,v.revision DESC LIMIT {limit}"
    )
}
type CandidateRow = (
    String,
    i64,
    i64,
    String,
    String,
    String,
    String,
    String,
    String,
    i64,
);
fn candidate(r: &rusqlite::Row<'_>) -> rusqlite::Result<CandidateRow> {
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
}
impl Query for Inspect {
    type Output = Snapshot;
    fn execute(self, c: &Connection) -> Result<Snapshot, StoreError> {
        self.scope.validate(c)?;
        validate(&self.writes)?;
        if self.writes.len() == 1 && preflight(c, &self.scope, &self.writes[0].edit)?.is_some() {
            return Ok(Snapshot {
                revision: scope_revision(c, &self.scope)?,
                candidates: Vec::new(),
                exact_matches: vec![Vec::new(); self.writes.len()],
            });
        }
        let mut candidates = Vec::new();
        let mut seen = BTreeMap::new();
        let mut exact_matches = vec![Vec::new(); self.writes.len()];
        let mut sizes = [0usize; 3];
        let mut counts = [0usize; 3];
        for exact in [true, false] {
            for (input, write) in self.writes.iter().enumerate() {
                let Some((text, metadata)) = body(&write.edit) else {
                    continue;
                };
                let expr = expression(text);
                let location = format!("{}:{}", self.scope.namespace, self.scope.location)
                    .replace('"', "\"\"");
                let search = format!("location:\"{location}\" AND body:({expr})");
                for (group, category) in CATEGORIES.iter().enumerate() {
                    let sql = candidate_sql(exact, category);
                    // Empty MATCH expressions are invalid; an impossible phrase retains the indexed path.
                    let search = if expr.is_empty() {
                        "body:\"00000000000000000000000000000000\""
                    } else {
                        &search
                    };
                    let mut stmt = c.prepare(&sql)?;
                    let rows = stmt.query_map(
                        params![
                            self.scope.namespace,
                            self.scope.location,
                            matching::digest(text),
                            search,
                            serde_json::to_string(metadata)?
                        ],
                        candidate,
                    )?;
                    for row in rows {
                        let (
                            id,
                            revision,
                            assertion,
                            body,
                            metadata,
                            mode,
                            state,
                            disposition,
                            source,
                            latest_observed_at,
                        ) = row?;
                        if let Some(&index) = seen.get(&(id.clone(), assertion)) {
                            if exact {
                                exact_matches[input].push(index);
                            }
                            continue;
                        }
                        if counts[group] == GROUP_LIMIT {
                            break;
                        }
                        sizes[group] += body.len();
                        if sizes[group] > GROUP_BYTES {
                            return Err(invalid("memory candidate byte budget exceeded"));
                        }
                        counts[group] += 1;
                        let index = candidates.len();
                        seen.insert((id.clone(), assertion), index);
                        if exact {
                            exact_matches[input].push(index);
                        }
                        candidates.push(Candidate {
                            id: MemoryId(
                                uuid::Uuid::parse_str(&id).map_err(|e| invalid(e.to_string()))?,
                            ),
                            revision: revision_value(revision)?,
                            assertion: revision_value(assertion)?,
                            body,
                            metadata: serde_json::from_str(&metadata)?,
                            mode: serde_json::from_value(serde_json::Value::String(mode))?,
                            state: serde_json::from_value(serde_json::Value::String(
                                state.clone(),
                            ))?,
                            restricted: disposition != "current" || state == "suppressed",
                            source: serde_json::from_str(&source)?,
                            latest_observed_at,
                        });
                    }
                }
            }
        }
        Ok(Snapshot {
            revision: scope_revision(c, &self.scope)?,
            candidates,
            exact_matches,
        })
    }
}

impl Snapshot {
    pub fn deterministic(&self, writes: &[MemoryWrite]) -> Option<Decisions> {
        self.comparisons(writes).complete(Vec::new()).ok()
    }

    pub fn comparisons(&self, writes: &[MemoryWrite]) -> Comparisons {
        let mut result = Vec::new();
        for (i, write) in writes.iter().enumerate() {
            let mut row = Vec::new();
            let suppressed = target(&write.edit).is_none()
                && body(&write.edit).is_some_and(|(text, meta)| {
                    self.candidates.iter().enumerate().any(|(j, other)| {
                        other.restricted
                            && meta == &other.metadata
                            && (self.exact_matches[i].contains(&j)
                                || matching::digest(text) == matching::digest(&other.body))
                            && !self.candidates.iter().any(|active| {
                                active.id == other.id
                                    && !active.restricted
                                    && active.metadata == other.metadata
                                    && matching::digest(&active.body)
                                        == matching::digest(&other.body)
                            })
                    })
                });
            if suppressed {
                result.push(vec![
                    Some(Judgment {
                        relation: Relation::Independent,
                        replacement_quote: None
                    });
                    self.candidates.len() + i
                ]);
                continue;
            }
            for (j, other) in self
                .candidates
                .iter()
                .map(|c| Some((c.body.as_str(), &c.metadata)))
                .chain(writes[..i].iter().map(|w| body(&w.edit)))
                .enumerate()
            {
                if j < self.candidates.len()
                    && target(&write.edit).is_some_and(|(id, _)| id == &self.candidates[j].id)
                {
                    row.push(Some(Judgment {
                        relation: Relation::Independent,
                        replacement_quote: None,
                    }));
                    continue;
                }
                // Different confirmed aliases can share a deduplicated candidate assertion.
                let known_equivalent = if j < self.candidates.len() {
                    self.exact_matches[i].contains(&j)
                } else {
                    self.exact_matches[i]
                        .iter()
                        .any(|index| self.exact_matches[j - self.candidates.len()].contains(index))
                };
                let relation = match (body(&write.edit), other) {
                    (Some(_), Some(_)) if known_equivalent => Relation::Equivalent,
                    (Some((a, am)), Some((b, bm)))
                        if am == bm && matching::digest(a) == matching::digest(b) =>
                    {
                        Relation::Equivalent
                    }
                    (Some((_, am)), Some((_, bm))) if disjoint(&am.temporal, &bm.temporal) => {
                        Relation::Independent
                    }
                    (None, _) | (_, None) => Relation::Independent,
                    _ => {
                        row.push(None);
                        continue;
                    }
                };
                row.push(Some(Judgment {
                    relation,
                    replacement_quote: None,
                }));
            }
            result.push(row);
        }
        Comparisons(result)
    }
}

pub struct Comparisons(Vec<Vec<Option<Judgment>>>);

impl Comparisons {
    pub fn unresolved(&self) -> Vec<(usize, usize)> {
        self.0
            .iter()
            .enumerate()
            .flat_map(|(i, row)| {
                row.iter()
                    .enumerate()
                    .filter_map(move |(j, value)| value.is_none().then_some((i, j)))
            })
            .collect()
    }

    pub fn complete(self, judgments: Vec<Judgment>) -> Result<Decisions, StoreError> {
        let mut remaining = judgments.into_iter();
        let decisions = self
            .0
            .into_iter()
            .map(|row| {
                row.into_iter()
                    .map(|known| {
                        known
                            .or_else(|| remaining.next())
                            .ok_or_else(|| invalid("missing memory relation"))
                    })
                    .collect()
            })
            .collect::<Result<_, _>>()?;
        if remaining.next().is_some() {
            return Err(invalid("too many memory relations"));
        }
        Ok(decisions)
    }
}

pub struct Commit {
    pub scope: Scope,
    pub source_scopes: Vec<Scope>,
    pub writes: Vec<MemoryWrite>,
    pub snapshot: Snapshot,
    pub decisions: Decisions,
    pub operation: uuid::Uuid,
    pub at: i64,
}
fn verified_source(
    c: &Connection,
    scope: &Scope,
    reference: &MemoryEvidenceReference,
    operation: uuid::Uuid,
) -> Result<MemorySource, StoreError> {
    let (text, fact, observed_at) = evidence_source(
        c,
        &scope.namespace,
        &reference.session_id,
        reference.sequence,
        reference.item_index,
    )?;
    if fact != reference.fact_id.to_string()
        || hex::encode(Sha256::digest(text.as_bytes())) != reference.fingerprint
        || reference.quote.is_empty()
        || text.get(reference.start as usize..reference.end as usize)
            != Some(reference.quote.as_str())
    {
        return Err(invalid("memory evidence does not match immutable source"));
    }
    Ok(MemorySource::Conversation {
        reference: reference.clone(),
        observed_at,
        operation_id: operation,
    })
}
fn disjoint(a: &MemoryTemporal, b: &MemoryTemporal) -> bool {
    match (a, b) {
        (
            MemoryTemporal::Interval { start: a, end: ae },
            MemoryTemporal::Interval { start: b, end: be },
        ) => ae.is_some_and(|end| end <= *b) || be.is_some_and(|end| end <= *a),
        _ => false,
    }
}
fn replacement_is_newer(
    incoming: &MemoryMetadata,
    previous: &MemoryMetadata,
    source: &MemorySource,
    latest_observed_at: i64,
) -> bool {
    let temporal = match (&incoming.temporal, &previous.temporal) {
        (MemoryTemporal::Interval { start, .. }, MemoryTemporal::Interval { start: old, .. }) => {
            start > old
        }
        (MemoryTemporal::Timeless, MemoryTemporal::Timeless)
        | (MemoryTemporal::Unspecified, MemoryTemporal::Unspecified) => true,
        _ => false,
    };
    temporal && observed(source) > latest_observed_at
}
fn observed(source: &MemorySource) -> i64 {
    match source {
        MemorySource::Conversation { observed_at, .. }
        | MemorySource::UserOperation { observed_at, .. } => *observed_at,
    }
}
fn generation_method(source: &MemorySource) -> &'static str {
    match source {
        MemorySource::Conversation { .. } => "extraction",
        MemorySource::UserOperation { .. } => "user_input",
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExtractionGrant {
    Remember,
    Incidental,
}

#[derive(Clone)]
pub struct ExtractionGuard {
    pub history: super::extraction::Guard,
    pub source: Scope,
    pub destination: Scope,
    pub destination_revision: Option<u64>,
}

impl ExtractionGuard {
    fn check_scope(&self, c: &Connection) -> Result<(), StoreError> {
        self.history.check(c)?;
        self.source.validate(c)?;
        self.destination.validate(c)?;
        if self.source.session_binding().map(|(id, _)| id)
            != Some(self.history.cut.session.as_str())
            || self.source.namespace != serde_json::to_string(&self.history.cut.owner)?
            || self.destination.namespace != self.source.namespace
            || (self.destination.location != "personal"
                && self.destination.location != self.source.location)
        {
            return Err(invalid("memory extraction scope mismatch"));
        }
        Ok(())
    }
}

impl Query for ExtractionGuard {
    type Output = ();
    fn execute(self, c: &Connection) -> Result<(), StoreError> {
        self.check_scope(c)?;
        if let Some(revision) = self.destination_revision
            && scope_revision(c, &self.destination)? != revision
        {
            return Err(invalid("memory scope changed during extraction"));
        }
        Ok(())
    }
}

pub struct ExtractionCommit {
    pub verify_project: Box<dyn Fn() -> Result<(), StoreError> + Send>,
    pub plan: Option<Commit>,
    pub grants: Vec<ExtractionGrant>,
    pub guard: ExtractionGuard,
    pub cancellation: tokio_util::sync::CancellationToken,
}

impl ExtractionCommit {
    fn revoked(&self) -> bool {
        self.cancellation.is_cancelled()
    }
    fn retryable() -> Prepared<MemoryBatchResult> {
        Prepared {
            value: MemoryBatchResult::Retryable {
                reason: "memory extraction authorization changed".into(),
            },
            changed: false,
            notification: Notification::NONE,
        }
    }
}

impl Statement for ExtractionCommit {
    type Value = MemoryBatchResult;
    type Output = MemoryBatchResult;
    const PREPARE_OFF_THREAD: bool = true;
    fn prepare(self) -> Result<Self, StoreError> {
        (self.verify_project)()?;
        Ok(self)
    }
    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        self.guard.check_scope(c)?;
        if self.revoked() {
            return Ok(Self::retryable());
        }
        match &self.plan {
            Some(plan)
                if plan.writes.len() == self.grants.len()
                    && plan.scope.namespace == self.guard.destination.namespace
                    && plan.scope.location == self.guard.destination.location
                    && self.guard.destination_revision == Some(plan.snapshot.revision) =>
            {
                plan.execute_authorized(c, Some(self))
            }
            None if self.grants.is_empty() => Ok(Prepared {
                value: MemoryBatchResult::Committed {
                    results: Vec::new(),
                },
                changed: false,
                notification: Notification::NONE,
            }),
            _ => Err(invalid("memory extraction plan mismatch")),
        }
    }
    fn committed(value: Self::Value) -> Self::Output {
        value
    }
    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}

impl Statement for Commit {
    type Value = MemoryBatchResult;
    type Output = MemoryBatchResult;
    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        self.execute_authorized(c, None)
    }
    fn committed(value: Self::Value) -> Self::Output {
        value
    }
    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}
impl Commit {
    fn execute_authorized(
        &self,
        c: &Connection,
        extraction: Option<&ExtractionCommit>,
    ) -> Result<Prepared<MemoryBatchResult>, StoreError> {
        self.scope.validate(c)?;
        for scope in &self.source_scopes {
            scope.validate(c)?;
        }
        validate(&self.writes)?;
        if scope_revision(c, &self.scope)? != self.snapshot.revision {
            return Ok(Prepared {
                value: MemoryBatchResult::Retryable {
                    reason: "memory scope changed; resolve again".into(),
                },
                changed: false,
                notification: Notification::NONE,
            });
        }
        if self.decisions.len() != self.writes.len()
            || self
                .decisions
                .iter()
                .enumerate()
                .any(|(i, r)| r.len() != self.snapshot.candidates.len() + i)
        {
            return Err(invalid("invalid memory relation matrix"));
        }
        for candidate in &self.snapshot.candidates {
            let revision: i64 = c.query_row(
                "SELECT revision FROM agent_memories WHERE namespace=? AND scope=? AND id=?",
                params![
                    self.scope.namespace,
                    self.scope.location,
                    candidate.id.0.to_string()
                ],
                |r| r.get(0),
            )?;
            if revision_value(revision)? != candidate.revision {
                return Err(invalid("memory target changed"));
            }
        }
        let sources: Vec<_> = self
            .writes
            .iter()
            .map(|w| match (&w.evidence, extraction) {
                (Some(reference), Some(extraction)) => Ok(MemorySource::Conversation {
                    reference: reference.clone(),
                    observed_at: extraction.guard.history.verify_evidence(c, reference)?,
                    operation_id: self.operation,
                }),
                (None, Some(_)) => Err(invalid("missing extraction evidence")),
                (Some(reference), None) => {
                    verified_source(c, &self.scope, reference, self.operation)
                }
                (None, None) => Ok(MemorySource::UserOperation {
                    operation_id: self.operation,
                    observed_at: self.at,
                }),
            })
            .collect::<Result<_, _>>()?;
        // Validate every requested edit before writing any item in the batch.
        for write in &self.writes {
            if let Some(result) = preflight(c, &self.scope, &write.edit)? {
                return Ok(Prepared {
                    value: if self.writes.len() == 1 {
                        MemoryBatchResult::Committed {
                            results: vec![result],
                        }
                    } else {
                        MemoryBatchResult::Retryable {
                            reason: "memory target changed or is unavailable".into(),
                        }
                    },
                    changed: false,
                    notification: Notification::NONE,
                });
            }
        }
        c.execute_batch("SAVEPOINT memory_resolution")?;
        let result = self.apply(c, &sources, extraction.map(|e| e.grants.as_slice()));
        match result {
            Ok(_) if extraction.is_some_and(ExtractionCommit::revoked) => {
                c.execute_batch("ROLLBACK TO memory_resolution; RELEASE memory_resolution")?;
                Ok(ExtractionCommit::retryable())
            }
            Ok(results) => {
                c.execute_batch("RELEASE memory_resolution")?;
                Ok(Prepared {
                    value: MemoryBatchResult::Committed { results },
                    changed: true,
                    notification: Notification::NONE,
                })
            }
            Err(error) => {
                c.execute_batch("ROLLBACK TO memory_resolution; RELEASE memory_resolution")?;
                Err(error)
            }
        }
    }
    fn apply(
        &self,
        c: &Connection,
        sources: &[MemorySource],
        grants: Option<&[ExtractionGrant]>,
    ) -> Result<Vec<MemoryResult>, StoreError> {
        let mut results = Vec::new();
        let mut batch = Vec::<Option<Candidate>>::new();
        for (index, write) in self.writes.iter().enumerate() {
            let grant = grants.map(|grants| &grants[index]);
            let automatic = grant.map_or_else(
                || write.evidence.is_some(),
                |grant| matches!(grant, ExtractionGrant::Incidental),
            );
            let Some((text, meta)) = body(&write.edit) else {
                let mut edit = write.edit.clone();
                let (id, expected_revision) = match &mut edit {
                    MemoryEdit::Delete {
                        id,
                        expected_revision,
                    }
                    | MemoryEdit::SetAlways {
                        id,
                        expected_revision,
                        ..
                    }
                    | MemoryEdit::AddEvidence {
                        id,
                        expected_revision,
                        ..
                    } => (id, expected_revision),
                    _ => unreachable!(),
                };
                // External CAS was checked before the batch; only our earlier writes can advance it.
                *expected_revision = self.current(c, id)?.revision;
                let result = UserChange {
                    source_scope: None,
                    scope: self.scope.clone(),
                    edit,
                    operation: self.operation,
                    at: self.at,
                }
                .apply(c)?;
                if matches!(
                    result,
                    MemoryResult::Conflict { .. }
                        | MemoryResult::NotFound
                        | MemoryResult::InvalidState
                ) {
                    return Err(invalid("memory target invalidated within batch"));
                }
                if let MemoryEdit::Delete { id, .. } = &write.edit
                    && matches!(result, MemoryResult::Deleted { .. })
                {
                    // Follow assertion identities so an old relation cannot delete a newer user correction.
                    c.execute("WITH RECURSIVE related(id,assertion) AS (SELECT id,revision FROM agent_memory_versions WHERE namespace=?1 AND scope=?2 AND id=?3 UNION SELECT r.id,r.assertion FROM agent_memory_relations r JOIN related x ON r.target=x.id AND r.target_assertion=x.assertion WHERE r.namespace=?1 AND r.scope=?2) UPDATE agent_memory_versions SET disposition='suppressed' WHERE namespace=?1 AND scope=?2 AND (id,revision) IN (SELECT id,assertion FROM related)",params![self.scope.namespace,self.scope.location,id.0.to_string()])?;
                    c.execute("WITH RECURSIVE related(id,assertion) AS (SELECT id,revision FROM agent_memory_versions WHERE namespace=?1 AND scope=?2 AND id=?3 UNION SELECT r.id,r.assertion FROM agent_memory_relations r JOIN related x ON r.target=x.id AND r.target_assertion=x.assertion WHERE r.namespace=?1 AND r.scope=?2) UPDATE agent_memories SET state='suppressed',mode='user_recall',revision=revision+1 WHERE namespace=?1 AND scope=?2 AND (id,assertion) IN (SELECT id,assertion FROM related) AND state<>'suppressed'",params![self.scope.namespace,self.scope.location,id.0.to_string()])?;
                }
                results.push(result);
                batch.push(None);
                continue;
            };
            if target(&write.edit).is_none()
                && let Some((id, assertion)) = matching::restricted(c, &self.scope, text, meta)?
            {
                let mut other = self.assertion(c, &id, assertion)?;
                other.body = text.into();
                results.push(MemoryResult::Suppressed);
                batch.push(Some(other));
                continue;
            }
            let mut equivalent = None;
            let mut equivalent_targets = Vec::new();
            let mut replace = None;
            let mut conflicts = Vec::new();
            let mut suppressed = None;
            for (j, judgment) in self.decisions[index].iter().enumerate() {
                let other = if j < self.snapshot.candidates.len() {
                    Some(&self.snapshot.candidates[j])
                } else {
                    batch[j - self.snapshot.candidates.len()].as_ref()
                };
                let Some(other) = other else { continue };
                // Earlier writes can protect, correct or delete a snapshot assertion.
                let mut refreshed;
                let other = if index > 0 {
                    refreshed = self.assertion(c, &other.id, other.assertion)?;
                    refreshed.body = other.body.clone();
                    &refreshed
                } else {
                    other
                };
                if target(&write.edit).is_some_and(|(id, _)| id == &other.id) {
                    continue;
                }
                let identical = meta == &other.metadata && c.query_row(
                    "SELECT EXISTS(SELECT 1 FROM agent_memory_matches WHERE namespace=? AND scope=? AND id=? AND assertion=? AND digest=?)",
                    params![self.scope.namespace, self.scope.location, other.id.0.to_string(), other.assertion.0 as i64, matching::digest(text)],
                    |r| r.get::<_, bool>(0),
                )?;
                let relation = if identical {
                    &Relation::Equivalent
                } else {
                    &judgment.relation
                };
                if other.restricted {
                    if matching::restored(c, &self.scope, &other.id, other.assertion)?
                        || self.restores(c, &write.edit, other)?
                    {
                        continue;
                    }
                    let active = self.current(c, &other.id)?;
                    if !active.restricted
                        && active.state == MemoryState::Active
                        && active.metadata == other.metadata
                        && c.query_row(
                            "SELECT EXISTS(SELECT 1 FROM agent_memory_matches WHERE namespace=? AND scope=? AND id=? AND assertion=? AND digest=?)",
                            params![self.scope.namespace, self.scope.location, other.id.0.to_string(), other.assertion.0 as i64, matching::digest(&active.body)],
                            |r| r.get::<_, bool>(0),
                        )?
                    {
                        continue;
                    }
                }
                match relation {
                    Relation::Independent | Relation::Supplement => {}
                    Relation::Equivalent if meta != &other.metadata => {
                        return Err(invalid("equivalence crosses assertion metadata"));
                    }
                    Relation::Equivalent if other.restricted => {
                        if self.match_text(c, other, text)? != 0 {
                            self.bump(c)?;
                        }
                        let mut matched = other.clone();
                        matched.body = text.into();
                        suppressed = Some(matched);
                    }
                    Relation::Equivalent if other.state != MemoryState::Suppressed => {
                        equivalent_targets.push(other.clone());
                        // A target-bound edit cannot retire another protected identity or silently change its own ID.
                        if target(&write.edit).is_some() {
                            conflicts.push(other.clone());
                            continue;
                        }
                        if equivalent
                            .as_ref()
                            .is_some_and(|old: &Candidate| old.id != other.id)
                        {
                            conflicts.push(other.clone());
                        } else {
                            equivalent = Some(other.clone());
                        }
                    }
                    Relation::Replaces
                        if write.evidence.is_some()
                            && !other.restricted
                            && other.state == MemoryState::Active
                            && other.mode == MemoryMode::AutoRecall
                            && meta.kind == other.metadata.kind
                            && meta.statement == other.metadata.statement
                            && replacement_is_newer(
                                meta,
                                &other.metadata,
                                &sources[index],
                                other.latest_observed_at,
                            ) =>
                    {
                        let quote = judgment
                            .replacement_quote
                            .as_deref()
                            .filter(|q| !q.trim().is_empty())
                            .ok_or_else(|| invalid("replacement requires explicit source quote"))?;
                        if !write
                            .evidence
                            .as_ref()
                            .is_some_and(|r| r.quote.contains(quote))
                        {
                            return Err(invalid("replacement quote is not in verified evidence"));
                        }
                        if replace.as_ref().is_some_and(|old: &Candidate| {
                            old.id != other.id || old.assertion != other.assertion
                        }) {
                            return Err(invalid("ambiguous replacement targets"));
                        }
                        replace = Some(other.clone());
                    }
                    _ => conflicts.push(other.clone()),
                }
            }
            if let Some(other) = suppressed {
                results.push(MemoryResult::Suppressed);
                batch.push(Some(other));
                continue;
            }
            if equivalent.is_some() && replace.is_some() {
                return Err(invalid("incompatible memory actions"));
            }
            if let Some(current) = equivalent.as_ref().or(replace.as_ref()) {
                conflicts.retain(|other| other.id != current.id || !other.restricted);
            }
            if let Some(other) = self.active_restore_target(c, &write.edit)? {
                equivalent_targets.push(other.clone());
                conflicts.push(other);
            }
            let source = &sources[index];
            let recall_mode = if automatic {
                MemoryMode::AutoRecall
            } else {
                MemoryMode::UserRecall
            };
            let mode = if matches!(write.edit, MemoryEdit::CreateAlways { .. }) {
                MemoryMode::UserAlways
            } else {
                recall_mode
            };
            let pending_match = !automatic
                && equivalent
                    .as_ref()
                    .is_some_and(|item| item.state == MemoryState::Unresolved);
            let (result, current) = if !conflicts.is_empty() || pending_match {
                let record = if let Some(other) = equivalent
                    .as_ref()
                    .filter(|other| other.state == MemoryState::Unresolved)
                {
                    self.evidence(c, other, text, source, recall_mode)?;
                    self.current(c, &other.id)?
                } else {
                    self.insert(c, text, meta, source, MemoryState::Unresolved, recall_mode)?
                };
                for other in &conflicts {
                    self.relate(c, &record, other, "conflict")?;
                }
                for other in &equivalent_targets {
                    if other.id != record.id {
                        self.relate(c, &record, other, "equivalent")?;
                    }
                }
                if let Some((id, _)) = target(&write.edit) {
                    self.relate(c, &record, &self.current(c, id)?, "conflict")?;
                }
                (
                    MemoryResult::Unresolved {
                        id: record.id.clone(),
                        revision: record.revision,
                    },
                    record,
                )
            } else if let Some(other) = equivalent {
                self.evidence(c, &other, text, source, mode)?;
                let current = self.current(c, &other.id)?;
                (
                    MemoryResult::EvidenceAdded {
                        id: current.id.clone(),
                        revision: current.revision,
                    },
                    current,
                )
            } else if let Some(other) = replace {
                let current = self.revise(
                    c,
                    &other.id,
                    self.current(c, &other.id)?.revision,
                    text,
                    meta,
                    source,
                    automatic,
                    false,
                )?;
                (
                    MemoryResult::Revised {
                        id: current.id.clone(),
                        revision: current.revision,
                    },
                    current,
                )
            } else if let Some((id, _)) = target(&write.edit) {
                let current = self.revise(
                    c,
                    id,
                    self.current(c, id)?.revision,
                    text,
                    meta,
                    source,
                    false,
                    matches!(write.edit, MemoryEdit::Restore { .. }),
                )?;
                (
                    MemoryResult::Revised {
                        id: current.id.clone(),
                        revision: current.revision,
                    },
                    current,
                )
            } else {
                let current = self.insert(c, text, meta, source, MemoryState::Active, mode)?;
                (
                    MemoryResult::Created {
                        id: current.id.clone(),
                        revision: current.revision,
                    },
                    current,
                )
            };
            if mode == MemoryMode::UserAlways && current.state == MemoryState::Active {
                pinned::check_budget(c, &self.scope)?;
            }
            results.push(result);
            batch.push(Some(current));
        }
        Ok(results)
    }
    fn active_restore_target(
        &self,
        c: &Connection,
        edit: &MemoryEdit,
    ) -> Result<Option<Candidate>, StoreError> {
        let MemoryEdit::Restore {
            id, body, metadata, ..
        } = edit
        else {
            return Ok(None);
        };
        let sql = format!(
            "{} SELECT m.id FROM equivalent e JOIN agent_memories m ON m.namespace=?1 AND m.scope=?2 AND m.id=e.id JOIN agent_memory_versions current ON current.namespace=m.namespace AND current.scope=m.scope AND current.id=m.id AND current.revision=m.assertion JOIN agent_memory_matches known ON known.namespace=m.namespace AND known.scope=m.scope AND known.id=m.id AND known.assertion=e.assertion AND known.digest=current.digest WHERE m.id<>?3 AND m.state='active' AND json(current.metadata)=json(?5) LIMIT 1",
            matching::EQUIVALENT_HISTORY
        );
        let target: Option<String> = c
            .query_row(
                &sql,
                params![
                    self.scope.namespace,
                    self.scope.location,
                    id.0.to_string(),
                    matching::digest(body),
                    serde_json::to_string(metadata)?
                ],
                |r| r.get(0),
            )
            .optional()?;
        target
            .map(|id| {
                self.current(
                    c,
                    &MemoryId(uuid::Uuid::parse_str(&id).map_err(|e| invalid(e.to_string()))?),
                )
            })
            .transpose()
    }
    fn restores(
        &self,
        c: &Connection,
        edit: &MemoryEdit,
        other: &Candidate,
    ) -> Result<bool, StoreError> {
        let MemoryEdit::Restore {
            id, body, metadata, ..
        } = edit
        else {
            return Ok(false);
        };
        Ok(c.query_row(
            &format!(
                "{} SELECT EXISTS(SELECT 1 FROM equivalent WHERE id=?6 AND assertion=?7)",
                matching::EQUIVALENT_HISTORY
            ),
            params![
                self.scope.namespace,
                self.scope.location,
                id.0.to_string(),
                matching::digest(body),
                serde_json::to_string(metadata)?,
                other.id.0.to_string(),
                other.assertion.0 as i64
            ],
            |r| r.get(0),
        )?)
    }
    fn bump(&self, c: &Connection) -> Result<(), StoreError> {
        c.execute("INSERT INTO agent_memory_scopes(namespace,scope,revision) VALUES(?,?,1) ON CONFLICT(namespace,scope) DO UPDATE SET revision=revision+1",params![self.scope.namespace,self.scope.location])?;
        Ok(())
    }
    fn current(&self, c: &Connection, id: &MemoryId) -> Result<Candidate, StoreError> {
        self.load_assertion(c, id, None)
    }
    fn assertion(
        &self,
        c: &Connection,
        id: &MemoryId,
        assertion: MemoryRevision,
    ) -> Result<Candidate, StoreError> {
        self.load_assertion(c, id, Some(assertion))
    }
    fn load_assertion(
        &self,
        c: &Connection,
        id: &MemoryId,
        assertion: Option<MemoryRevision>,
    ) -> Result<Candidate, StoreError> {
        let sql = format!(
            "SELECT {COLUMNS} FROM agent_memories m JOIN agent_memory_versions v ON v.namespace=m.namespace AND v.scope=m.scope AND v.id=m.id AND v.revision=COALESCE(?4,m.assertion) WHERE m.namespace=?1 AND m.scope=?2 AND m.id=?3"
        );
        let (
            _,
            revision,
            assertion,
            body,
            metadata,
            mode,
            state,
            disposition,
            source,
            latest_observed_at,
        ) = c.query_row(
            &sql,
            params![
                self.scope.namespace,
                self.scope.location,
                id.0.to_string(),
                assertion.map(|r| r.0 as i64)
            ],
            candidate,
        )?;
        Ok(Candidate {
            id: id.clone(),
            revision: revision_value(revision)?,
            assertion: revision_value(assertion)?,
            body,
            metadata: serde_json::from_str(&metadata)?,
            mode: serde_json::from_value(serde_json::Value::String(mode))?,
            state: serde_json::from_value(serde_json::Value::String(state))?,
            restricted: disposition != "current",
            source: serde_json::from_str(&source)?,
            latest_observed_at,
        })
    }
    fn insert(
        &self,
        c: &Connection,
        text: &str,
        meta: &MemoryMetadata,
        source: &MemorySource,
        state: MemoryState,
        mode: MemoryMode,
    ) -> Result<Candidate, StoreError> {
        let id = MemoryId(uuid::Uuid::new_v4());
        let key = id.0.to_string();
        c.execute("INSERT INTO agent_memories(namespace,scope,id,revision,assertion,mode,state,created_at,modified_at) VALUES(?,?,?,1,1,?,?,?,?)",params![self.scope.namespace,self.scope.location,key,mode_name(mode),if state==MemoryState::Active {"active"}else{"unresolved"},self.at,self.at])?;
        c.execute("INSERT INTO agent_memory_versions(namespace,scope,id,revision,body,source,digest,disposition,metadata,method) VALUES(?,?,?,1,?,?,?,'current',?,?)",params![self.scope.namespace,self.scope.location,key,text,serde_json::to_string(source)?,matching::digest(text),serde_json::to_string(meta)?,generation_method(source)])?;
        self.initial_evidence(c, &id, MemoryRevision(1), source)?;
        self.bump(c)?;
        self.current(c, &id)
    }
    fn initial_evidence(
        &self,
        c: &Connection,
        id: &MemoryId,
        assertion: MemoryRevision,
        source: &MemorySource,
    ) -> Result<bool, StoreError> {
        let key = match source {
            MemorySource::Conversation { reference, .. } => {
                hex::encode(Sha256::digest(serde_json::to_vec(reference)?))
            }
            MemorySource::UserOperation { operation_id, .. } => format!("user:{operation_id}"),
        };
        let inserted=c.execute("INSERT INTO agent_memory_evidence(namespace,scope,id,assertion,source,source_key) VALUES(?,?,?,?,?,?) ON CONFLICT(namespace,scope,id,assertion,source_key) DO NOTHING",params![self.scope.namespace,self.scope.location,id.0.to_string(),assertion.0 as i64,serde_json::to_string(source)?,key])?;
        Ok(inserted != 0)
    }
    fn match_text(
        &self,
        c: &Connection,
        other: &Candidate,
        text: &str,
    ) -> Result<usize, StoreError> {
        Ok(c.execute("INSERT OR IGNORE INTO agent_memory_matches(namespace,scope,id,assertion,body,digest) VALUES(?,?,?,?,?,?)", params![self.scope.namespace, self.scope.location, other.id.0.to_string(), other.assertion.0 as i64, text, matching::digest(text)])?)
    }
    fn evidence(
        &self,
        c: &Connection,
        other: &Candidate,
        text: &str,
        source: &MemorySource,
        requested: MemoryMode,
    ) -> Result<(), StoreError> {
        let current = self.current(c, &other.id)?;
        if current.state == MemoryState::Suppressed || current.assertion != other.assertion {
            return Err(invalid("memory assertion no longer active"));
        }
        let alias = self.match_text(c, other, text)?;
        let inserted = self.initial_evidence(c, &other.id, other.assertion, source)?;
        let mode = match (current.mode, requested) {
            (MemoryMode::UserAlways, _) | (_, MemoryMode::AutoRecall) => current.mode,
            _ => requested,
        };
        if alias == 0 && !inserted && mode == current.mode {
            return Ok(());
        }
        c.execute(
            "UPDATE agent_memories SET revision=revision+1,mode=?1 WHERE namespace=?2 AND scope=?3 AND id=?4",
            params![mode_name(mode),self.scope.namespace,self.scope.location,other.id.0.to_string()],
        )?;
        self.bump(c)
    }
    #[expect(
        clippy::too_many_arguments,
        reason = "one assertion and its explicit write authority"
    )]
    fn revise(
        &self,
        c: &Connection,
        id: &MemoryId,
        revision: MemoryRevision,
        text: &str,
        meta: &MemoryMetadata,
        source: &MemorySource,
        automatic: bool,
        restore: bool,
    ) -> Result<Candidate, StoreError> {
        let edit = if restore {
            MemoryEdit::Restore {
                id: id.clone(),
                expected_revision: revision,
                body: text.into(),
                metadata: meta.clone(),
            }
        } else {
            MemoryEdit::Correct {
                id: id.clone(),
                expected_revision: revision,
                body: text.into(),
                metadata: meta.clone(),
            }
        };
        let result = UserChange {
            source_scope: None,
            scope: self.scope.clone(),
            edit,
            operation: self.operation,
            at: self.at,
        }
        .apply(c)?;
        let MemoryResult::Saved { revision, .. } = result else {
            return Err(invalid("memory revision rejected"));
        };
        c.execute("INSERT OR IGNORE INTO agent_memory_matches(namespace,scope,id,assertion,body,digest) SELECT aliases.namespace,aliases.scope,aliases.id,?4,aliases.body,aliases.digest FROM agent_memory_matches known JOIN agent_memory_versions v ON v.namespace=known.namespace AND v.scope=known.scope AND v.id=known.id AND v.revision=known.assertion JOIN agent_memory_matches aliases ON aliases.namespace=known.namespace AND aliases.scope=known.scope AND aliases.id=known.id AND aliases.assertion=known.assertion WHERE known.namespace=?1 AND known.scope=?2 AND known.id=?3 AND known.assertion<>?4 AND known.digest=?5 AND json(v.metadata)=json(?6)", params![self.scope.namespace,self.scope.location,id.0.to_string(),revision.0 as i64,matching::digest(text),serde_json::to_string(meta)?])?;
        if restore {
            let copy = format!(
                "{} INSERT OR IGNORE INTO agent_memory_matches(namespace,scope,id,assertion,body,digest) SELECT a.namespace,a.scope,?3,?6,a.body,a.digest FROM equivalent e JOIN agent_memory_matches a ON a.namespace=?1 AND a.scope=?2 AND a.id=e.id AND a.assertion=e.assertion",
                matching::EQUIVALENT_HISTORY
            );
            c.execute(
                &copy,
                params![
                    self.scope.namespace,
                    self.scope.location,
                    id.0.to_string(),
                    matching::digest(text),
                    serde_json::to_string(meta)?,
                    revision.0 as i64
                ],
            )?;
            let authorize = format!(
                "{} INSERT OR IGNORE INTO agent_memory_relations(namespace,scope,id,assertion,target,target_assertion,kind) SELECT ?1,?2,e.id,e.assertion,?3,?6,'restored' FROM equivalent e JOIN agent_memory_versions v ON v.namespace=?1 AND v.scope=?2 AND v.id=e.id AND v.revision=e.assertion WHERE v.disposition<>'current'",
                matching::EQUIVALENT_HISTORY
            );
            c.execute(
                &authorize,
                params![
                    self.scope.namespace,
                    self.scope.location,
                    id.0.to_string(),
                    matching::digest(text),
                    serde_json::to_string(meta)?,
                    revision.0 as i64
                ],
            )?;
        }
        c.execute("UPDATE agent_memory_versions SET source=?1,method=?2 WHERE namespace=?3 AND scope=?4 AND id=?5 AND revision=?6",params![serde_json::to_string(source)?,generation_method(source),self.scope.namespace,self.scope.location,id.0.to_string(),revision.0 as i64])?;
        c.execute("DELETE FROM agent_memory_evidence WHERE namespace=? AND scope=? AND id=? AND assertion=?",params![self.scope.namespace,self.scope.location,id.0.to_string(),revision.0 as i64])?;
        self.initial_evidence(c, id, revision, source)?;
        if automatic {
            c.execute("UPDATE agent_memories SET mode='auto_recall' WHERE namespace=? AND scope=? AND id=?",params![self.scope.namespace,self.scope.location,id.0.to_string()])?;
        }
        self.current(c, id)
    }
    fn relate(
        &self,
        c: &Connection,
        record: &Candidate,
        other: &Candidate,
        kind: &str,
    ) -> Result<(), StoreError> {
        c.execute("INSERT OR IGNORE INTO agent_memory_relations(namespace,scope,id,assertion,target,target_assertion,kind) VALUES(?,?,?,?,?,?,?)",params![self.scope.namespace,self.scope.location,record.id.0.to_string(),record.assertion.0 as i64,other.id.0.to_string(),other.assertion.0 as i64,kind])?;
        Ok(())
    }
}

pub struct SingleCommit(pub Commit);
impl Statement for SingleCommit {
    type Value = MemoryResult;
    type Output = MemoryResult;
    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let result = self.0.execute(c)?;
        let value = match result.value {
            MemoryBatchResult::Retryable { reason } => MemoryResult::Retryable { reason },
            MemoryBatchResult::Committed { mut results } => match results.remove(0) {
                MemoryResult::Created { id, revision } | MemoryResult::Revised { id, revision } => {
                    MemoryResult::Saved { id, revision }
                }
                result => result,
            },
        };
        Ok(Prepared {
            value,
            changed: result.changed,
            notification: result.notification,
        })
    }
    fn committed(value: Self::Value) -> Self::Output {
        value
    }
    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}
