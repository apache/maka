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
use rusqlite::{CachedStatement, Connection, params};
use std::collections::{BTreeMap, BTreeSet, HashSet};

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
END, a.admission_sequence, r.run
FROM recipients r
LEFT JOIN agent_runs a ON a.run=r.run AND a.session=CAST(?1 AS TEXT)
LEFT JOIN agent_continuation_successors s ON s.source_run=r.run";

const PENDING_HANDOFFS_SQL: &str = "SELECT interrupted_run FROM agent_queue_items
    WHERE session=CAST(?1 AS TEXT) AND state='pending' AND accepted_run IS NULL
      AND interrupted_run IS NOT NULL";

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

struct ReportReader<'a> {
    c: &'a Connection,
    session: &'a str,
    recipients: CachedStatement<'a>,
    pending_handoffs: Option<HashSet<String>>,
}

impl<'a> ReportReader<'a> {
    fn new(c: &'a Connection, session: &'a str) -> Result<Self, StoreError> {
        Ok(Self {
            c,
            session,
            recipients: c.prepare_cached(RECIPIENTS_SQL)?,
            pending_handoffs: None,
        })
    }

    fn report(
        &mut self,
        completion: &RequestId,
        wake: Option<&RequestId>,
    ) -> Result<WorkerReport, StoreError> {
        let mut rows = self.recipients.query(params![
            self.session,
            completion.0,
            wake.map(|id| id.0.as_str()),
            STEERING_INTERRUPT,
            EXECUTOR_REPLACED
        ])?;
        let mut completion = ReportEntry::Unused;
        let mut wake = ReportEntry::Unused;
        while let Some(row) = rows.next()? {
            let mut fact = match row.get_ref(1)?.as_str().map_err(rusqlite::Error::from)? {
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
            if matches!(
                fact,
                ReportEntry::Forwarded
                    | ReportEntry::Replaced
                    | ReportEntry::Failed(_)
                    | ReportEntry::Cancelled
            ) {
                let pending = match &mut self.pending_handoffs {
                    Some(runs) => runs,
                    None => self.pending_handoffs.insert(
                        self.c
                            .prepare_cached(PENDING_HANDOFFS_SQL)?
                            .query_map([self.session], |row| row.get(0))?
                            .collect::<Result<_, _>>()?,
                    ),
                };
                let run = row.get_ref(3)?.as_str().map_err(rusqlite::Error::from)?;
                if pending.contains(run) {
                    fact = ReportEntry::Occupied;
                }
            }
            let entry = if row.get::<_, bool>(0)? {
                &mut wake
            } else {
                &mut completion
            };
            *entry = entry.combine(fact);
        }
        Ok(WorkerReport::Open { completion, wake })
    }

    fn for_run(
        &mut self,
        worker: &str,
        run: RunId,
        older_review: bool,
    ) -> Result<Decision, StoreError> {
        let completion = RequestId(finished_run_identity(worker, run));
        let wake = RequestId(worker_wake_identity(worker, run));
        self.report(&completion, Some(&wake))?.decide(
            self.c,
            self.session,
            completion,
            wake,
            Purpose::wake(older_review),
        )
    }
}

fn single_entry(
    c: &Connection,
    session: &str,
    request: &RequestId,
    purpose: Purpose,
) -> Result<Disposition, StoreError> {
    match ReportReader::new(c, session)?.report(request, None)? {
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

pub(super) fn worker_report_delivery(
    c: &Connection,
    session: &str,
    worker: &str,
    run: RunId,
    older_review: bool,
) -> Result<Option<RequestId>, StoreError> {
    Ok(
        match ReportReader::new(c, session)?.for_run(worker, run, older_review)? {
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
    Ok(
        match ReportReader::new(c, session)?
            .report(&request, Some(&wake))?
            .decide(c, session, request, wake, Purpose::Claim)?
        {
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
    let mut reader = ReportReader::new(c, session)?;
    let mut reports = BTreeMap::new();
    for (worker, run) in workers {
        let state = match reader.for_run(&worker, run, older_reviews.contains(&run))? {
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
    fn checkpoint_settlement_scales_linearly_with_reports_and_pending_entries() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let mut db = database();
        db.execute_batch(
            "INSERT INTO contents(content_sha256,payload) VALUES('fixture',x'7B7D');
             INSERT INTO agent_run_specs(run,schema_version,owner,session,spec_content_id)
                SELECT 'source',1,'owner','baka',id FROM contents WHERE content_sha256='fixture'
                UNION ALL SELECT 'successor',1,'owner','baka',id FROM contents WHERE content_sha256='fixture';
             INSERT INTO agent_runs(run,schema_version,owner,session,admission_sequence,local,
                revision,control_version,stopped,terminal,tokens,retries,cancelled_by_risk,replans)
                SELECT run,1,owner,session,rowid,1,1,0,0,json_quote('completed'),0,0,0,'[]'
                FROM agent_run_specs WHERE session='baka';
             INSERT INTO agent_facts(id,run,revision,schema_version,at,body_content_id)
                SELECT 'admission',run,1,1,1,spec_content_id FROM agent_run_specs WHERE run='successor';
             INSERT INTO agent_continuation_successors(source_run,run,admission)
                VALUES('source','successor','admission');",
        )
        .unwrap();

        let mut workers = Vec::new();
        let mut measure = |size: usize| {
            for i in workers.len()..size {
                let worker = format!("worker-{i}");
                let run = RunId::new();
                db.execute(
                    "INSERT INTO agent_queue_items(session,request,message,owner,position,lane,state,accepted_run,entry_json)
                     VALUES('baka',?1,?1,'owner',?2,'followup','delivered','source','{}'),
                           ('baka',?3,?3,'owner',?2,'followup','pending',NULL,'{}')",
                    params![finished_run_identity(&worker, run), i, format!("pending-{i}")],
                ).unwrap();
                workers.push((worker, run));
            }
            let ticks = Arc::new(AtomicUsize::new(0));
            let counter = Arc::clone(&ticks);
            db.progress_handler(
                100,
                Some(move || {
                    counter.fetch_add(1, Ordering::Relaxed);
                    false
                }),
            )
            .unwrap();
            let reports = worker_reports(&db, "baka", workers.clone(), &BTreeSet::new()).unwrap();
            db.progress_handler(0, None::<fn() -> bool>).unwrap();
            assert_eq!(reports.len(), size);
            assert!(
                reports
                    .values()
                    .all(|status| *status == WorkerReportStatus::Consumed)
            );
            ticks.load(Ordering::Relaxed)
        };
        let small = measure(128);
        let large = measure(256);
        assert!(
            small > 0 && large < 3 * small,
            "doubling the batch took {small} -> {large} SQLite progress callbacks"
        );
    }

    #[test]
    fn report_queries_reuse_their_plans_across_bindings() {
        let db = database();
        let mut recipients = db.prepare_cached(RECIPIENTS_SQL).unwrap();
        let mut superseded = db.prepare_cached(SUPERSEDED_SQL).unwrap();
        let mut pending = db.prepare_cached(PENDING_HANDOFFS_SQL).unwrap();
        for i in 1..=3 {
            let session = format!("baka-{i}");
            assert!(!pending.exists([&session]).unwrap());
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
        for query in [&recipients, &superseded, &pending] {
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
        let pending = explain(PENDING_HANDOFFS_SQL, params!["baka"]);
        assert!(
            pending.contains("agent_queue_pending (session=? AND state=?"),
            "{pending}"
        );
        assert!(!recipients.contains("agent_queue_pending"), "{recipients}");
        for plan in [&recipients, &superseded, &pending] {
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
