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

//! Bounded canonical inspection through an already-owned physical Root writer.
use super::{HistoryItem, HistoryNamespace, HistoryScope, sql};
use crate::store::invalid;
use maka_agent_facts::durable::{ContentRef, RecordedFact, RunId, RunOwner, SCHEMA_VERSION};
use maka_event_log::{StoreError, connection::Query, root_store::DataWriter};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::{collections::BTreeMap, io::Write};

const MAX_FACTS: usize = 10_000;
const MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Inspection {
    pub session: String,
    /// Canonical session tail in this read snapshot, not the last included fact.
    pub through: Option<u64>,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_after: Option<u64>,
    pub facts: Vec<InspectedFact>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectedFact {
    pub owner: RunOwner,
    pub item: HistoryItem,
}

/// The caller resolves the existing Root session. This does not create one,
/// acquire execution authority, or expand imported history and payload refs.
pub async fn read(data: &DataWriter, session: &str) -> Result<Inspection, StoreError> {
    read_page(data, session, None, None).await
}

/// Fixed-cut cursor-paginated inspection. Pass `through` and `next_after` from the
/// previous page to read the entire session without hitting a whole-session cap.
pub async fn read_page(
    data: &DataWriter,
    session: &str,
    through: Option<u64>,
    after: Option<u64>,
) -> Result<Inspection, StoreError> {
    maka_agent_facts::interaction::entity_id(session).map_err(invalid)?;
    data.query_barrier(Read {
        session: session.to_owned(),
        through,
        after,
    })
    .await
}

struct Read {
    session: String,
    through: Option<u64>,
    after: Option<u64>,
}

impl Query for Read {
    type Output = Inspection;

    fn execute(self, c: &Connection) -> Result<Inspection, StoreError> {
        let (tail, missing_admission): (Option<i64>, bool) = c.query_row(
            "SELECT MAX((SELECT f.sequence FROM agent_facts f INDEXED BY agent_facts_diagnostics_tail WHERE f.run=s.run ORDER BY f.revision DESC LIMIT 1)),COALESCE(MAX(NOT EXISTS(SELECT 1 FROM agent_facts a WHERE a.run=s.run AND a.revision=1)),0) FROM agent_run_specs s INDEXED BY agent_run_specs_session WHERE s.session=?",
            [&self.session],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if missing_admission {
            return Err(invalid("inspection Run is missing its canonical admission"));
        }
        let tail = tail
            .map(|value| {
                u64::try_from(value)
                    .ok()
                    .filter(|value| *value > 0)
                    .ok_or_else(|| invalid("invalid canonical inspection tail"))
            })
            .transpose()?;
        let through = match (self.through, tail) {
            (Some(requested), Some(actual)) if requested > 0 && requested <= actual => {
                Some(requested)
            }
            (Some(_), _) => {
                return Err(invalid("inspection through exceeds canonical tail"));
            }
            (None, actual) => actual,
        };
        let after = self.after.unwrap_or(0);
        let mut output = Inspection {
            session: self.session,
            through,
            truncated: false,
            next_after: None,
            facts: Vec::new(),
        };
        // Reserve envelope budget including worst-case `nextAfter` field.
        let mut bytes = json_bytes(&output)? + 32;
        if bytes > MAX_BYTES {
            return Err(invalid("inspection envelope exceeds its JSON budget"));
        }
        let Some(through) = through else {
            return Ok(output);
        };
        if after >= through {
            return Ok(output);
        }
        let mut runs = BTreeMap::<String, RunOwner>::new();
        let mut prefixes = BTreeMap::<String, String>::new();
        let session_runs: Vec<(String, String)> = c
            .prepare_cached(
                "SELECT run,owner FROM agent_run_specs INDEXED BY agent_run_specs_session WHERE session=?",
            )?
            .query_map([&output.session], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?;
        // Seek at most one page per run directly on canonical agent_facts(run, sequence)
        // with no temp B-tree sort, tightening the upper bound once a full page is collected.
        let page_limit = MAX_FACTS + 1;
        let mut candidates = BTreeMap::<u64, (String, String)>::new();
        let mut upper = through;
        {
            let mut seek = c.prepare_cached(
                "SELECT f.sequence FROM agent_facts f INDEXED BY agent_facts_run_sequence WHERE f.run=? AND f.sequence>? AND f.sequence<=? ORDER BY f.sequence LIMIT ?",
            )?;
            let after_i64 = sql::bind_u64(after)?;
            for (run_key, owner_json) in session_runs {
                if after >= upper {
                    break;
                }
                let mut rows = seek.query(params![
                    &run_key,
                    after_i64,
                    sql::bind_u64(upper)?,
                    page_limit as i64
                ])?;
                while let Some(row) = rows.next()? {
                    let seq = sql::read_u64(row, 0)?;
                    candidates.insert(seq, (run_key.clone(), owner_json.clone()));
                    if candidates.len() > page_limit {
                        candidates.pop_last();
                    }
                    if candidates.len() == page_limit
                        && let Some((&last_seq, _)) = candidates.last_key_value()
                    {
                        upper = upper.min(last_seq.saturating_sub(1));
                    }
                }
            }
        }
        let mut fetch = c.prepare_cached(
            "SELECT f.id,f.revision,f.schema_version,b.id,b.content_sha256,COALESCE(b.logical_bytes,length(b.payload)),h.run,h.fact_id,h.admission_sequence,h.step,h.attempt,h.prefix_digest FROM agent_facts f LEFT JOIN contents b ON b.id=f.body_content_id LEFT JOIN agent_session_history h ON h.sequence=f.sequence WHERE f.sequence=?",
        )?;
        for (sequence, (run_key, owner_json)) in candidates {
            if output.facts.len() == MAX_FACTS {
                output.truncated = true;
                output.next_after = output.facts.last().map(|fact| fact.item.sequence);
                break;
            }
            struct InspectedRow {
                fact_id: String,
                revision: u64,
                version: u32,
                body_content_id: i64,
                content_sha256: String,
                length: u64,
                cached_run: Option<String>,
                cached_fact: Option<String>,
                admission: Option<i64>,
                step: Option<String>,
                attempt: Option<String>,
                expected: Option<String>,
            }
            let InspectedRow {
                fact_id: fact_id_str,
                revision,
                version,
                body_content_id,
                content_sha256,
                length,
                cached_run,
                cached_fact,
                admission,
                step,
                attempt,
                expected,
            } = fetch.query_row([sql::bind_u64(sequence)?], |row| {
                Ok(InspectedRow {
                    fact_id: row.get(0)?,
                    revision: sql::read_u64(row, 1)?,
                    version: row.get(2)?,
                    body_content_id: row.get(3)?,
                    content_sha256: row.get(4)?,
                    length: sql::read_u64(row, 5)?,
                    cached_run: row.get(6)?,
                    cached_fact: row.get(7)?,
                    admission: row.get(8)?,
                    step: row.get(9)?,
                    attempt: row.get(10)?,
                    expected: row.get(11)?,
                })
            })?;
            if length > MAX_BYTES as u64 && !output.facts.is_empty() {
                output.truncated = true;
                output.next_after = output.facts.last().map(|fact| fact.item.sequence);
                break;
            }
            let run: RunId = sql::identity(run_key.clone())?;
            if !runs.contains_key(&run_key) {
                let (spec_bytes, admission_bytes): (u64, u64) = c.query_row(
                    "SELECT COALESCE(b.logical_bytes,length(b.payload)),COALESCE(ab.logical_bytes,length(ab.payload)) FROM agent_run_specs s LEFT JOIN contents b ON b.id=s.spec_content_id LEFT JOIN agent_facts a ON a.run=s.run AND a.revision=1 LEFT JOIN contents ab ON ab.id=a.body_content_id WHERE s.run=?",
                    [&run_key],
                    |row| Ok((sql::read_u64(row,0)?, sql::read_u64(row,1)?)),
                )?;
                // Oversized unobserved metadata is not loaded or claimed valid.
                if spec_bytes > MAX_BYTES as u64 || admission_bytes > MAX_BYTES as u64 {
                    output.truncated = true;
                    break;
                }
                let namespace = HistoryNamespace {
                    owner: serde_json::from_str(&owner_json)?,
                    session: output.session.clone(),
                };
                let source = sql::run_source(c, &namespace, run)?;
                runs.insert(run_key.clone(), source.spec.owner);
            }
            let owner = &runs[&run_key];
            if version != SCHEMA_VERSION {
                return Err(invalid("unsupported inspection fact schema"));
            }
            let reference = ContentRef {
                digest: content_sha256,
                bytes: length,
            };
            let recorded: RecordedFact = sql::decode_original(c, body_content_id, &reference)?;
            if recorded.run != run
                || recorded.id.to_string() != fact_id_str
                || recorded.revision != revision
            {
                return Err(invalid(
                    "inspection canonical fact identity differs from its original bytes",
                ));
            }
            let (Some(cached_run), Some(cached_fact), Some(admission), Some(expected)) =
                (cached_run, cached_fact, admission, expected)
            else {
                return Err(invalid(
                    "inspection history cache missing; explicit rebuild required",
                ));
            };
            let admission = u64::try_from(admission)
                .map_err(|_| invalid("invalid inspection admission sequence"))?;
            let scope = HistoryScope {
                step: step.map(sql::identity).transpose()?,
                attempt: attempt.map(sql::identity).transpose()?,
            };
            sql::validate_source_record(
                c,
                sql::identity(cached_run)?,
                sql::identity(cached_fact)?,
                admission,
                &scope,
                &recorded,
            )?;
            let owner_key = serde_json::to_string(owner)?;
            let prior = match prefixes.get(&owner_key) {
                Some(prefix) => prefix.clone(),
                None if after > 0 => {
                    let previous: Option<String> = c
                        .prepare_cached(
                            "SELECT h.prefix_digest FROM agent_session_history h JOIN agent_namespaces ns ON ns.id=h.namespace_id WHERE ns.owner=? AND ns.session=? AND h.sequence<=? ORDER BY h.sequence DESC LIMIT 1",
                        )?
                        .query_row(
                            params![&owner_key, &output.session, sql::bind_u64(after)?],
                            |row| row.get(0),
                        )
                        .optional()?;
                    match previous {
                        Some(prefix) => prefix,
                        None => sql::seed(owner, &output.session)?,
                    }
                }
                None => sql::seed(owner, &output.session)?,
            };
            let prefix = sql::chain(&prior, sequence, &reference.digest)?;
            if prefix != expected {
                return Err(invalid(
                    "inspection history prefix differs; explicit rebuild required",
                ));
            }
            prefixes.insert(owner_key, prefix);
            let fact = InspectedFact {
                owner: owner.clone(),
                item: HistoryItem {
                    sequence,
                    admission_sequence: admission,
                    scope,
                    recorded,
                },
            };
            let addition = json_bytes(&fact)? + usize::from(!output.facts.is_empty());
            if addition > MAX_BYTES.saturating_sub(bytes) && !output.facts.is_empty() {
                output.truncated = true;
                output.next_after = output.facts.last().map(|fact| fact.item.sequence);
                break;
            }
            bytes = bytes.saturating_add(addition);
            output.facts.push(fact);
        }
        Ok(output)
    }
}

fn json_bytes(value: &impl Serialize) -> Result<usize, StoreError> {
    struct Counter(usize);
    impl Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter(0);
    serde_json::to_writer(&mut counter, value)?;
    Ok(counter.0)
}

#[cfg(test)]
mod tests {
    use super::Query;
    use maka_event_log::{RootStore, StoreError};
    use maka_event_log::root::{RootNamespaces, RootOwner};
    use rusqlite::{Connection, params};
    use std::sync::Arc;

    struct ExplainInspectionPlan;
    impl Query for ExplainInspectionPlan {
        type Output = Vec<String>;
        fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
            let mut stmt = c.prepare(
                "EXPLAIN QUERY PLAN SELECT f.sequence FROM agent_facts f INDEXED BY agent_facts_run_sequence WHERE f.run=? AND f.sequence>? AND f.sequence<=? ORDER BY f.sequence LIMIT ?",
            )?;
            let plan = stmt
                .query_map(params!["r1", 100i64, 200i64, 513i64], |r| {
                    r.get::<_, String>(3)
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(plan)
        }
    }

    #[tokio::test]
    async fn inspection_cursor_query_seeks_agent_facts_run_sequence_index() {
        let dir = tempfile::tempdir().unwrap();
        let ns = RootNamespaces {
            ownership: dir.path().join("owners"),
            control: dir.path().join("control"),
        };
        let owner = Arc::new(RootOwner::create(&dir.path().join("root"), &ns).unwrap());
        let migrations: Vec<_> = maka_event_log::ROOT_MIGRATIONS
            .iter()
            .chain(crate::MIGRATIONS)
            .copied()
            .collect();
        let root = RootStore::open(owner, &migrations).await.unwrap();
        let plan = root
            .data_writer()
            .unwrap()
            .query(ExplainInspectionPlan)
            .await
            .unwrap();
        assert!(
            plan.iter().any(|line| {
                line.contains("COVERING INDEX agent_facts_run_sequence")
                    && line.contains("run=?")
                    && line.contains("sequence>?")
                    && line.contains("sequence<?")
            }),
            "expected covering index range seek on agent_facts_run_sequence, got plan: {plan:?}"
        );
        assert!(
            !plan.iter().any(|line| line.contains("TEMP B-TREE")),
            "cursor seek must not require a temp B-tree sort, got plan: {plan:?}"
        );
    }
}
