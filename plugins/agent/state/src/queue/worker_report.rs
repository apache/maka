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
use super::{EXECUTOR_REPLACED, RequestId, RunId, STEERING_INTERRUPT, sql::id};
use crate::store::invalid;
use maka_agent_facts::message::{finished_run_identity, worker_wake_identity};
use maka_event_log::StoreError;
use rusqlite::{Connection, Statement, params};
use std::collections::{BTreeMap, BTreeSet};

// SQLite STAT4 can recompile the recursive query on each binding of a bare
// indexed parameter. Cast the bound values, keeping the indexed columns bare.
const RECIPIENTS_SQL: &str = "WITH RECURSIVE recipients(wake, run, entry) AS (
    SELECT q.request IS ?3, q.accepted_run,
        CASE
            WHEN q.accepted_run IS NOT NULL THEN NULL
            WHEN q.state='pending' AND q.lane<>'held' THEN 'pending'
            WHEN q.state='cancelled' AND json_extract(q.entry_json,'$.placement.kind') IS 'completion'
             AND EXISTS(
                SELECT 1 FROM agent_runs caller
                JOIN agent_facts f ON f.id=caller.stop_request AND f.run=caller.run
                JOIN contents b ON b.id=f.body_content_id
                WHERE caller.run=json_extract(q.entry_json,'$.placement.caller')
                  AND json_extract(maka_content_text(b.payload,b.encoding),'$.fact.diagnostic')=?4
             ) THEN 'orphan'
            ELSE 'occupied'
        END
    FROM agent_queue_items q WHERE q.session=CAST(?1 AS TEXT) AND q.request IN (?2,?3)
    UNION
    SELECT r.wake, s.run, NULL FROM recipients r
    CROSS JOIN agent_continuation_successors s ON s.source_run=r.run
    UNION
    SELECT r.wake, h.accepted_run, NULL FROM recipients r
    CROSS JOIN agent_queue_items h
      ON h.session=CAST(?1 AS TEXT) AND h.interrupted_run=r.run AND h.accepted_run IS NOT NULL
)
SELECT r.wake, CASE
    WHEN r.entry IS NOT NULL THEN r.entry
    WHEN a.run IS NULL THEN 'occupied'
    WHEN a.terminal=json_quote('completed') AND s.run IS NULL THEN 'consumed'
    WHEN r.run IN (
        SELECT h.interrupted_run FROM agent_queue_items h
        WHERE h.session=CAST(?1 AS TEXT) AND h.state='pending' AND h.accepted_run IS NULL
          AND h.interrupted_run IS NOT NULL
    ) THEN 'occupied'
    WHEN s.run IS NOT NULL OR EXISTS(
        SELECT 1 FROM agent_queue_items h
        WHERE h.session=CAST(?1 AS TEXT) AND h.interrupted_run=r.run AND h.accepted_run IS NOT NULL
    ) THEN 'forwarded'
    WHEN a.terminal=json_quote('cancelled') AND a.stop_request IS NOT NULL AND EXISTS(
        SELECT 1 FROM agent_facts f
        JOIN contents b ON b.id=f.body_content_id
        WHERE f.id=a.stop_request AND f.run=a.run
          AND json_extract(maka_content_text(b.payload,b.encoding),'$.fact.requester.kind')='internal'
          AND json_extract(maka_content_text(b.payload,b.encoding),'$.fact.diagnostic')=?5
    ) THEN 'replaced'
    WHEN a.stop_request IS NOT NULL THEN 'occupied'
    WHEN a.terminal=json_quote('failed') THEN 'failed'
    WHEN a.terminal=json_quote('cancelled') THEN 'cancelled'
    ELSE 'occupied'
END, a.admission_sequence
FROM recipients r
LEFT JOIN agent_runs a ON a.run=r.run AND a.session=CAST(?1 AS TEXT)
LEFT JOIN agent_continuation_successors s ON s.source_run=r.run";

const SUPERSEDED_SQL: &str = "SELECT EXISTS(
    SELECT 1 FROM agent_runs later
    WHERE later.session=CAST(?1 AS TEXT) AND later.realtime=0 AND later.admission_sequence>CAST(?2 AS INTEGER)
      AND (?3 OR later.terminal=json_quote('completed'))
) AND (?3 OR NOT EXISTS(
    SELECT 1 FROM (
        SELECT terminal FROM agent_runs
        WHERE session=CAST(?1 AS TEXT) AND realtime=0
        ORDER BY admission_sequence DESC LIMIT 1
    ) WHERE terminal=json_quote('failed')
))";

#[derive(Clone, Copy)]
enum Purpose {
    Wake,
    OlderReview,
    Claim,
}

impl Purpose {
    fn wake(older_review: bool) -> Self {
        if older_review {
            Self::OlderReview
        } else {
            Self::Wake
        }
    }
}

#[derive(Clone, Copy)]
enum ReportEntry {
    Unused,
    Pending,
    SteeringOrphan,
    Forwarded,
    Replaced,
    Failed(i64),
    Cancelled,
    Occupied,
}

impl ReportEntry {
    fn combine(self, next: Self) -> Self {
        use ReportEntry::*;
        match (self, next) {
            (Unused | Forwarded, entry) => entry,
            (Occupied, _) | (_, Occupied) => Occupied,
            (Cancelled, _) | (_, Cancelled) => Cancelled,
            (Failed(left), Failed(right)) => Failed(left.max(right)),
            (Failed(sequence), _) | (_, Failed(sequence)) => Failed(sequence),
            (entry, _) => entry,
        }
    }

    fn disposition(
        self,
        c: &Connection,
        session: &str,
        purpose: Purpose,
    ) -> Result<Disposition, StoreError> {
        use Disposition::*;
        Ok(match self {
            Self::Unused => Unused,
            Self::Pending => Pending,
            Self::SteeringOrphan => SteeringOrphan,
            Self::Replaced => Recoverable,
            Self::Failed(_) | Self::Cancelled if matches!(purpose, Purpose::OlderReview) => {
                Recoverable
            }
            Self::Failed(sequence)
                if c.prepare_cached(SUPERSEDED_SQL)?.query_row(
                    params![session, sequence, matches!(purpose, Purpose::Claim)],
                    |row| row.get::<_, bool>(0),
                )? =>
            {
                Recoverable
            }
            Self::Forwarded | Self::Occupied | Self::Cancelled | Self::Failed(_) => Occupied,
        })
    }
}

enum Disposition {
    Unused,
    Pending,
    SteeringOrphan,
    Recoverable,
    Occupied,
}

enum WorkerReport {
    Consumed,
    Open {
        completion: ReportEntry,
        wake: ReportEntry,
    },
}

fn report(
    query: &mut Statement<'_>,
    session: &str,
    completion: &RequestId,
    wake: Option<&RequestId>,
) -> Result<WorkerReport, StoreError> {
    let mut rows = query.query(params![
        session,
        completion.0,
        wake.map(|id| id.0.as_str()),
        STEERING_INTERRUPT,
        EXECUTOR_REPLACED
    ])?;
    let mut completion = ReportEntry::Unused;
    let mut wake = ReportEntry::Unused;
    while let Some(row) = rows.next()? {
        let fact = match row.get_ref(1)?.as_str().map_err(rusqlite::Error::from)? {
            "consumed" => return Ok(WorkerReport::Consumed),
            "pending" => ReportEntry::Pending,
            "orphan" => ReportEntry::SteeringOrphan,
            "forwarded" => ReportEntry::Forwarded,
            "replaced" => ReportEntry::Replaced,
            "failed" => ReportEntry::Failed(row.get(2)?),
            "cancelled" => ReportEntry::Cancelled,
            "occupied" => ReportEntry::Occupied,
            _ => return Err(invalid("invalid worker report recipient")),
        };
        let entry = if row.get::<_, bool>(0)? {
            &mut wake
        } else {
            &mut completion
        };
        *entry = entry.combine(fact);
    }
    Ok(WorkerReport::Open { completion, wake })
}

fn single_entry(
    c: &Connection,
    session: &str,
    request: &RequestId,
    purpose: Purpose,
) -> Result<Disposition, StoreError> {
    let mut query = c.prepare_cached(RECIPIENTS_SQL)?;
    match report(&mut query, session, request, None)? {
        WorkerReport::Consumed => Ok(Disposition::Occupied),
        WorkerReport::Open { completion, .. } => completion.disposition(c, session, purpose),
    }
}

pub(super) fn can_claim(
    c: &Connection,
    session: &str,
    request: &RequestId,
) -> Result<bool, StoreError> {
    Ok(matches!(
        single_entry(c, session, request, Purpose::Claim)?,
        Disposition::Pending | Disposition::Recoverable
    ))
}

enum Decision {
    Consumed,
    New(RequestId),
    Recover {
        retry: RequestId,
        claim: Option<RequestId>,
    },
    Claim(RequestId),
    Wait,
}

impl WorkerReport {
    fn decide(
        self,
        c: &Connection,
        session: &str,
        completion: RequestId,
        wake: RequestId,
        purpose: Purpose,
    ) -> Result<Decision, StoreError> {
        use Disposition::*;
        let Self::Open {
            completion: finished,
            wake: woken,
        } = self
        else {
            return Ok(Decision::Consumed);
        };
        let finished = finished.disposition(c, session, purpose)?;
        if matches!(finished, Occupied) {
            return Ok(Decision::Wait);
        }
        let woken = woken.disposition(c, session, purpose)?;
        Ok(match (finished, woken) {
            (Unused, Unused) => Decision::New(wake),
            (SteeringOrphan, Unused) => Decision::Recover {
                retry: wake,
                claim: None,
            },
            (Recoverable, Unused) => Decision::Recover {
                retry: wake,
                claim: Some(completion),
            },
            (Unused, Recoverable) => Decision::Recover {
                retry: completion,
                claim: Some(wake),
            },
            (Pending, Unused | Recoverable) => Decision::Claim(completion),
            (Recoverable | SteeringOrphan, Pending | Recoverable) | (Unused, Pending) => {
                Decision::Claim(wake)
            }
            _ => Decision::Wait,
        })
    }
}

fn for_run(
    c: &Connection,
    query: &mut Statement<'_>,
    session: &str,
    worker: &str,
    run: RunId,
    older_review: bool,
) -> Result<Decision, StoreError> {
    let completion = RequestId(finished_run_identity(worker, run));
    let wake = RequestId(worker_wake_identity(worker, run));
    report(query, session, &completion, Some(&wake))?.decide(
        c,
        session,
        completion,
        wake,
        Purpose::wake(older_review),
    )
}

pub(super) fn worker_report_delivery(
    c: &Connection,
    session: &str,
    worker: &str,
    run: RunId,
    older_review: bool,
) -> Result<Option<RequestId>, StoreError> {
    let mut query = c.prepare_cached(RECIPIENTS_SQL)?;
    Ok(
        match for_run(c, &mut query, session, worker, run, older_review)? {
            Decision::New(id) | Decision::Recover { retry: id, .. } => Some(id),
            _ => None,
        },
    )
}

pub(super) fn claimable_completion(
    c: &Connection,
    session: &str,
    request: RequestId,
    wake: Option<RequestId>,
) -> Result<Option<RequestId>, StoreError> {
    let Some(wake) = wake else {
        return Ok(matches!(
            single_entry(c, session, &request, Purpose::Claim)?,
            Disposition::Pending
        )
        .then_some(request));
    };
    let mut query = c.prepare_cached(RECIPIENTS_SQL)?;
    Ok(
        match report(&mut query, session, &request, Some(&wake))?.decide(
            c,
            session,
            request,
            wake,
            Purpose::Claim,
        )? {
            Decision::Recover { claim, .. } => claim,
            Decision::Claim(id) => Some(id),
            _ => None,
        },
    )
}

pub(super) fn has_effective_entry(
    c: &Connection,
    session: &str,
    request: &RequestId,
    older_review: bool,
) -> Result<bool, StoreError> {
    id(session)?;
    id(&request.0)?;
    Ok(matches!(
        single_entry(c, session, request, Purpose::wake(older_review))?,
        Disposition::Pending | Disposition::Occupied
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerReportStatus {
    Consumed,
    Recoverable,
    Waiting,
}

pub(super) fn worker_reports(
    c: &Connection,
    session: &str,
    workers: Vec<(String, RunId)>,
    older_reviews: &BTreeSet<RunId>,
) -> Result<BTreeMap<RunId, WorkerReportStatus>, StoreError> {
    id(session)?;
    let mut query = c.prepare_cached(RECIPIENTS_SQL)?;
    let mut reports = BTreeMap::new();
    for (worker, run) in workers {
        let state = match for_run(
            c,
            &mut query,
            session,
            &worker,
            run,
            older_reviews.contains(&run),
        )? {
            Decision::Consumed => WorkerReportStatus::Consumed,
            Decision::Recover { .. } => WorkerReportStatus::Recoverable,
            Decision::New(_) | Decision::Claim(_) | Decision::Wait => WorkerReportStatus::Waiting,
        };
        reports.insert(run, state);
    }
    Ok(reports)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn database() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        maka_event_log::content::register_sql_functions(&db).unwrap();
        let migrations: Vec<_> = maka_event_log::ROOT_MIGRATIONS
            .iter()
            .chain(crate::MIGRATIONS)
            .copied()
            .collect();
        maka_event_log::migration::run(&db, &migrations).unwrap();
        db
    }

    #[test]
    fn report_queries_reuse_their_plans_across_bindings() {
        let db = database();
        let mut recipients = db.prepare_cached(RECIPIENTS_SQL).unwrap();
        let mut superseded = db.prepare_cached(SUPERSEDED_SQL).unwrap();
        for i in 1..=3 {
            let session = format!("baka-{i}");
            assert!(
                !recipients
                    .exists(params![
                        session,
                        format!("completion-{i}"),
                        format!("wake-{i}"),
                        STEERING_INTERRUPT,
                        EXECUTOR_REPLACED
                    ])
                    .unwrap()
            );
            assert!(
                !superseded
                    .query_row(params![session, i, false], |row| row.get::<_, bool>(0))
                    .unwrap()
            );
        }
        for query in [&recipients, &superseded] {
            assert_eq!(query.get_status(rusqlite::StatementStatus::RePrepare), 0);
        }
    }

    fn plan(wake: Option<&str>) -> (String, String) {
        let db = database();
        let explain = |sql: &str, values: &[&dyn rusqlite::ToSql]| {
            db.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap()
                .query_map(values, |row| row.get::<_, String>(3))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
                .join("\n")
        };
        let recipients = explain(
            RECIPIENTS_SQL,
            params![
                "baka",
                "completion",
                wake,
                STEERING_INTERRUPT,
                EXECUTOR_REPLACED
            ],
        );
        let superseded = explain(SUPERSEDED_SQL, params!["baka", 1, false]);
        for plan in [&recipients, &superseded] {
            for bad in ["SCAN agent_", "TEMP B-TREE", "AUTOMATIC"] {
                assert!(!plan.contains(bad), "unexpected {bad} in:\n{plan}");
            }
            for scan in plan.lines().filter(|line| line.starts_with("SCAN ")) {
                assert!(
                    matches!(scan, "SCAN r" | "SCAN CONSTANT ROW")
                        || scan.starts_with("SCAN (subquery-"),
                    "{plan}"
                );
            }
        }
        (recipients, superseded)
    }

    #[test]
    fn report_entry_uses_only_indexed_lookups() {
        let (plan, _) = plan(None);
        assert!(
            plan.contains("sqlite_autoindex_agent_queue_items_1"),
            "{plan}"
        );
    }

    #[test]
    fn consumed_worker_reports_plan_drives_from_recipients_without_session_scans() {
        let (plan, _) = plan(Some("wake"));
        assert!(plan.contains("USING COVERING INDEX agent_queue_items_interrupted_run (session=? AND interrupted_run=?"), "{plan}");
        assert!(
            plan.contains("SEARCH a USING INDEX sqlite_autoindex_agent_runs_1 (run=?)"),
            "{plan}"
        );
        assert!(!plan.contains("agent_runs_session"), "{plan}");
    }

    #[test]
    fn recoverable_recipient_graph_uses_only_indexed_lookups() {
        let (plan, superseded) = plan(Some("wake"));
        for expected in [
            "agent_queue_items_interrupted_run",
            "agent_queue_pending",
            "sqlite_autoindex_agent_runs_1",
            "sqlite_autoindex_agent_continuation_successors_1",
            "sqlite_autoindex_agent_facts_1",
            "SEARCH b USING INTEGER PRIMARY KEY",
        ] {
            assert!(plan.contains(expected), "missing {expected} in:\n{plan}");
        }
        assert!(superseded.contains("agent_runs_session"), "{superseded}");
    }
}
