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
use std::collections::BTreeSet;

macro_rules! candidate_predicate {
    () => {
        " FROM agent_run_specs s INDEXED BY agent_run_specs_diagnostics_cover
          LEFT JOIN agent_runs r ON r.run = s.run
          LEFT JOIN agent_diagnostic_coverage v INDEXED BY agent_diagnostic_coverage_run_revision ON v.run = s.run
          WHERE s.owner = ?1
            AND NOT EXISTS(
                SELECT 1 FROM agent_session_archives a
                WHERE a.owner = s.owner AND a.session = s.session
            )
            AND (
                s.schema_version <> ?2
                OR r.run IS NULL
                OR r.schema_version <> ?3
                OR r.owner <> s.owner
                OR r.session <> s.session
                OR r.revision <= 0
                OR v.run IS NULL
                OR v.revision <> r.revision
            )"
    };
}

const NEEDS_ENSURE_SQL: &str = concat!("SELECT EXISTS(SELECT 1", candidate_predicate!(), ")");
// Omit v.sequence from the outer projection so SQLite can evaluate the coverage
// join via agent_diagnostic_coverage_run_revision without touching table pages
// or agent_facts for already-covered runs.
const CANDIDATE_RUNS_SQL: &str = concat!(
    "SELECT s.run, s.session, s.schema_version, r.run, r.schema_version, r.owner, r.session, r.revision",
    candidate_predicate!()
);

pub(crate) async fn ensure_owner(data: &DataWriter, owner: RunOwner) -> Result<(), StoreError> {
    if owner.deployment.is_nil() {
        return Err(invalid("nil diagnostics deployment"));
    }
    owner
        .namespace
        .validate()
        .map_err(|error| invalid(error.to_string()))?;
    if !data.query(NeedsEnsureOwner(owner.clone())).await? {
        return Ok(());
    }
    data.write(EnsureOwner(owner)).await
}

struct NeedsEnsureOwner(RunOwner);
impl Query for NeedsEnsureOwner {
    type Output = bool;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let owner_json = serde_json::to_string(&self.0)?;
        let needed: bool = c.prepare_cached(NEEDS_ENSURE_SQL)?.query_row(
            params![
                owner_json,
                SCHEMA_VERSION,
                crate::sql::HEADER_SCHEMA_VERSION
            ],
            |row| row.get(0),
        )?;
        Ok(needed)
    }
}

struct PendingCatchUp {
    session: String,
    run: String,
    after_rev: i64,
    prev_seq: Option<i64>,
    tail_rev: i64,
    tail_seq: i64,
}

struct EnsureOwner(RunOwner);
impl Statement for EnsureOwner {
    type Value = ();
    type Output = ();
    fn execute(&self, c: &Connection) -> Result<Prepared<()>, StoreError> {
        let headers_changed = crate::sql::ensure_headers(c, &self.0)?;
        let owner_json = serde_json::to_string(&self.0)?;
        let mut pending = Vec::new();
        let mut statement = c.prepare_cached(CANDIDATE_RUNS_SQL)?;
        let mut rows = statement.query(params![
            &owner_json,
            SCHEMA_VERSION,
            crate::sql::HEADER_SCHEMA_VERSION
        ])?;
        while let Some(row) = rows.next()? {
            let run: String = row.get(0)?;
            let _: RunId = identity(run.clone())?;
            let session: String = row.get(1)?;
            maka_agent_facts::interaction::entity_id(&session).map_err(invalid)?;
            let header_run: Option<String> = row.get(3)?;
            let header_schema: Option<u32> = row.get(4)?;
            let header_owner: Option<String> = row.get(5)?;
            let header_session: Option<String> = row.get(6)?;
            let header_revision: Option<i64> = row.get(7)?;
            if header_run.as_ref() != Some(&run)
                || header_schema != Some(crate::sql::HEADER_SCHEMA_VERSION)
                || header_owner.as_deref() != Some(owner_json.as_str())
                || header_session.as_deref() != Some(session.as_str())
            {
                return Err(invalid(
                    "diagnostic bootstrap has an invalid canonical run header",
                ));
            }
            let (revision, sequence, schema) = read::tail(c, &run)?
                .ok_or_else(|| invalid("diagnostic bootstrap has no canonical source head"))?;
            if row.get::<_, u32>(2)? != SCHEMA_VERSION
                || schema != SCHEMA_VERSION
                || revision <= 0
                || sequence <= 0
            {
                return Err(invalid(
                    "diagnostic bootstrap has an invalid canonical source head/schema",
                ));
            }
            if header_revision != Some(revision) {
                return Err(invalid(
                    "diagnostic bootstrap has an invalid canonical run header",
                ));
            }
            let coverage: Option<(String, i64, i64)> = c
                .prepare_cached(
                    "SELECT run, revision, sequence FROM agent_diagnostic_coverage WHERE run = ?",
                )?
                .query_row([&run], |cov| Ok((cov.get(0)?, cov.get(1)?, cov.get(2)?)))
                .optional()?;
            let Some((covered_run, covered_revision, covered_sequence)) = coverage else {
                pending.push(PendingCatchUp {
                    session,
                    run,
                    after_rev: 0,
                    prev_seq: None,
                    tail_rev: revision,
                    tail_seq: sequence,
                });
                continue;
            };
            if covered_run != run
                || covered_revision <= 0
                || covered_revision > revision
                || covered_sequence <= 0
                || covered_sequence > sequence
                || (covered_revision == revision) != (covered_sequence == sequence)
            {
                return Err(invalid(
                    "diagnostic bootstrap coverage is not a valid canonical prefix",
                ));
            }
            if covered_revision != revision {
                let member: bool = c
                    .prepare_cached(
                        "SELECT EXISTS(SELECT 1 FROM agent_facts WHERE sequence=? AND run=? AND revision=? AND schema_version=?)",
                    )?
                    .query_row(
                        params![covered_sequence, &run, covered_revision, SCHEMA_VERSION],
                        |row| row.get(0),
                    )?;
                if !member {
                    return Err(invalid(
                        "diagnostic bootstrap coverage is not a valid canonical prefix",
                    ));
                }
                pending.push(PendingCatchUp {
                    session,
                    run,
                    after_rev: covered_revision,
                    prev_seq: Some(covered_sequence),
                    tail_rev: revision,
                    tail_seq: sequence,
                });
            }
        }
        drop(rows);
        drop(statement);
        let mut sessions = BTreeSet::new();
        for item in &pending {
            index::catch_up_run(
                c,
                &self.0,
                &item.session,
                &item.run,
                item.after_rev,
                item.prev_seq,
                item.tail_rev,
                item.tail_seq,
            )?;
            sessions.insert(item.session.clone());
        }
        let changed = headers_changed || !sessions.is_empty();
        Ok(Prepared {
            value: (),
            changed,
            notification: if changed {
                Notification::METADATA.with_sessions(sessions)
            } else {
                Notification::NONE
            },
        })
    }
    fn committed(_: ()) {}
    fn isolated_rejection(error: &StoreError) -> bool {
        matches!(
            error,
            StoreError::InvalidTransition(_) | StoreError::EventConflict
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn incremental_bootstrap_queries_use_covering_indexes_without_agent_facts() {
        let dir = tempfile::tempdir().unwrap();
        let db = Connection::open(dir.path().join("bootstrap_plan.sqlite")).unwrap();
        maka_event_log::content::register_sql_functions(&db).unwrap();
        let migrations: Vec<_> = maka_event_log::ROOT_MIGRATIONS
            .iter()
            .chain(crate::MIGRATIONS)
            .copied()
            .collect();
        maka_event_log::migration::run(&db, &migrations).unwrap();

        let owner: RunOwner = serde_json::from_value(serde_json::json!({
            "deployment": Uuid::new_v4(),
            "namespace": [Uuid::new_v4()]
        }))
        .unwrap();
        let owner_json = serde_json::to_string(&owner).unwrap();

        for (label, sql) in [
            ("needs_ensure", NEEDS_ENSURE_SQL),
            ("candidate_runs", CANDIDATE_RUNS_SQL),
        ] {
            let plan: Vec<String> = db
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap()
                .query_map(
                    params![
                        &owner_json,
                        SCHEMA_VERSION,
                        crate::sql::HEADER_SCHEMA_VERSION
                    ],
                    |row| row.get::<_, String>(3),
                )
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            let joined_plan = plan.join("\n");
            assert!(
                joined_plan.contains("agent_run_specs_diagnostics_cover"),
                "{label} must scan agent_run_specs via covering index:\n{joined_plan}"
            );
            assert!(
                joined_plan.contains("agent_diagnostic_coverage_run_revision"),
                "{label} must join agent_diagnostic_coverage via covering index:\n{joined_plan}"
            );
            assert!(
                !joined_plan.contains("agent_facts"),
                "{label} must not touch agent_facts:\n{joined_plan}"
            );
        }

        assert!(!NeedsEnsureOwner(owner.clone()).execute(&db).unwrap());
        let prepared = EnsureOwner(owner).execute(&db).unwrap();
        assert!(!prepared.changed);
    }
}
