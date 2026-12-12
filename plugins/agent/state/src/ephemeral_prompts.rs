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

//! Lifecycle reclamation for ephemeral step-preparation recovery blobs
//! (`RequestSpec.request_contents`).

use maka_agent_facts::durable::{ModelAttemptId, RunId, Terminal};
use maka_event_log::StoreError;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

fn collect_content_refs(value: &Value, out: &mut Vec<(String, i64)>) {
    match value {
        Value::Object(map) => {
            if let (Some(digest), Some(bytes)) = (
                map.get("digest").and_then(Value::as_str),
                map.get("bytes").and_then(Value::as_i64),
            ) && digest.starts_with("sha256:")
                && bytes >= 0
            {
                out.push((digest.to_owned(), bytes));
                return;
            }
            for child in map.values() {
                collect_content_refs(child, out);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_content_refs(item, out);
            }
        }
        _ => {}
    }
}

type ContentRefKey = (String, i64);

struct ParsedRequestSpec {
    is_main: bool,
    ephemeral: Vec<ContentRefKey>,
    durable: Vec<ContentRefKey>,
}

fn parse_request_spec_refs(raw: &[u8]) -> Option<ParsedRequestSpec> {
    let Value::Object(map) = serde_json::from_slice::<Value>(raw).ok()? else {
        return None;
    };
    let is_main = map
        .get("accounting")
        .and_then(|accounting| accounting.get("purpose"))
        .and_then(Value::as_str)
        == Some("main");
    let has_adjudications = map
        .get("adjudications")
        .and_then(Value::as_array)
        .is_some_and(|items| !items.is_empty());
    let mut ephemeral = Vec::new();
    let mut durable = Vec::new();
    for (key, value) in &map {
        if !has_adjudications && key == "requestContents" {
            collect_content_refs(value, &mut ephemeral);
        } else {
            collect_content_refs(value, &mut durable);
        }
    }
    Some(ParsedRequestSpec {
        is_main,
        ephemeral,
        durable,
    })
}

fn resolve_content_id(
    stmt: &mut rusqlite::CachedStatement<'_>,
    digest: &str,
    bytes: i64,
) -> Result<Option<i64>, StoreError> {
    Ok(stmt
        .query_row(params![digest, bytes], |r| r.get::<_, i64>(0))
        .optional()?)
}

pub(crate) fn reclaim_for_run(
    c: &Connection,
    run: &str,
    keep_step: Option<&str>,
    retain_last_main_step: bool,
) -> Result<usize, StoreError> {
    let specs: Vec<(String, i64, Vec<u8>)> = {
        let mut stmt = c.prepare_cached(
            "SELECT r.step, r.content_id, maka_content_bytes(c.payload, c.encoding)
             FROM agent_request_specs r
             JOIN contents c ON c.id = r.content_id
             WHERE r.run = ?1
             ORDER BY r.rowid ASC",
        )?;
        stmt.query_map([run], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?
    };
    if specs.is_empty() {
        return Ok(0);
    }

    let mut protected_cids = HashSet::new();
    let mut parsed_specs = Vec::with_capacity(specs.len());
    let mut last_main_idx = None;
    for (step, spec_cid, raw) in &specs {
        protected_cids.insert(*spec_cid);
        let Some(parsed) = parse_request_spec_refs(raw) else {
            continue;
        };
        if retain_last_main_step && parsed.is_main {
            last_main_idx = Some(parsed_specs.len());
        }
        parsed_specs.push((step.as_str(), parsed));
    }

    let mut candidate_refs = Vec::new();
    let mut protected_refs = Vec::new();
    for (idx, (step, parsed)) in parsed_specs.into_iter().enumerate() {
        protected_refs.extend(parsed.durable);
        if keep_step == Some(step) || last_main_idx == Some(idx) {
            protected_refs.extend(parsed.ephemeral);
        } else {
            candidate_refs.extend(parsed.ephemeral);
        }
    }
    if candidate_refs.is_empty() {
        return Ok(0);
    }

    let mut lookup = c.prepare_cached(
        "SELECT id FROM contents WHERE content_sha256=?1 AND COALESCE(logical_bytes, length(payload))=?2",
    )?;
    let mut candidate_cids = HashSet::with_capacity(candidate_refs.len());
    for (digest, bytes) in &candidate_refs {
        if let Some(cid) = resolve_content_id(&mut lookup, digest, *bytes)? {
            candidate_cids.insert(cid);
        }
    }
    if candidate_cids.is_empty() {
        return Ok(0);
    }
    for (digest, bytes) in &protected_refs {
        if let Some(cid) = resolve_content_id(&mut lookup, digest, *bytes)? {
            protected_cids.insert(cid);
        }
    }
    drop(lookup);

    candidate_cids.retain(|cid| !protected_cids.contains(cid));
    if candidate_cids.is_empty() {
        return Ok(0);
    }

    // Protect any content still owned by durable per-Run tables or non-prepared history facts.
    let mut check_protected = c.prepare_cached(
        "SELECT
            EXISTS(SELECT 1 FROM agent_run_specs WHERE run=?1 AND spec_content_id=?2)
            OR EXISTS(SELECT 1 FROM agent_facts WHERE run=?1 AND body_content_id=?2)
            OR EXISTS(SELECT 1 FROM agent_answer_parts WHERE run=?1 AND content_id=?2)
            OR EXISTS(
                SELECT 1 FROM agent_artifact_run_bindings b
                JOIN agent_artifacts a ON a.session=b.session AND a.artifact=b.artifact
                WHERE b.run=?1 AND a.content_id=?2
            )
            OR EXISTS(
                SELECT 1 FROM agent_history_content_refs r
                JOIN agent_session_history h ON h.sequence=r.first_sequence
                WHERE r.run=?1 AND r.content_id=?2
                  AND h.kind NOT IN ('step_prepared', 'proactive_summary_prepared')
            )",
    )?;
    let mut del_hist_ref =
        c.prepare_cached("DELETE FROM agent_history_content_refs WHERE run=?1 AND content_id=?2")?;
    let mut del_pin =
        c.prepare_cached("DELETE FROM agent_content_pins WHERE run=?1 AND content_id=?2")?;
    let mut enqueue_release =
        c.prepare_cached("INSERT OR IGNORE INTO pending_content_releases(content_id) VALUES(?1)")?;

    let mut reclaimed = 0usize;
    for cid in candidate_cids {
        let is_protected: bool = check_protected.query_row(params![run, cid], |r| r.get(0))?;
        if is_protected {
            continue;
        }
        let hist_removed = del_hist_ref.execute(params![run, cid])?;
        let pin_removed = del_pin.execute(params![run, cid])?;
        if hist_removed > 0 || pin_removed > 0 {
            enqueue_release.execute([cid])?;
            reclaimed += 1;
        }
    }
    Ok(reclaimed)
}

#[expect(
    clippy::too_many_arguments,
    reason = "Termination reclamation inspects the already-decoded RunSpec eligibility alongside termination facts"
)]
pub(crate) fn reclaim_on_termination(
    c: &Connection,
    run: RunId,
    owner_json: &str,
    session: &str,
    terminal: &Terminal,
    proactive_summary: Option<ModelAttemptId>,
    compacted_in_run: bool,
    retain_prediction_step: bool,
) -> Result<bool, StoreError> {
    let run_str = run.to_string();
    // Match sql_compaction::previous_proactive_summary exactly: only a local,
    // non-risk-cancelled completed/cancelled Run whose proactive summary attempt
    // closed with outcome='success' and cleanup.kind='confirmed' is consumable.
    let keep_step = match (terminal, proactive_summary) {
        (Terminal::Completed | Terminal::Cancelled, Some(attempt)) => c
            .prepare_cached(
                "SELECT aid.step
                 FROM agent_runs r
                 JOIN agent_attempts a ON a.run = r.run AND a.key = ?2
                 JOIN agent_attempt_ids aid ON aid.run = r.run AND aid.attempt = ?2
                 WHERE r.run = ?1
                   AND r.local = 1 AND r.cancelled_by_risk = 0
                   AND json_extract(maka_content_text(a.body, a.body_encoding), '$.closed.outcome') = 'success'
                   AND json_extract(maka_content_text(a.body, a.body_encoding), '$.cleanup.kind') = 'confirmed'",
            )?
            .query_row(params![&run_str, attempt.to_string()], |r| {
                r.get::<_, String>(0)
            })
            .optional()?,
        _ => None,
    };

    let mut total = reclaim_for_run(c, &run_str, keep_step.as_deref(), retain_prediction_step)?;

    // Reclaim the immediately preceding terminated Run's retained prediction step now
    // that a newer Run has become the session boundary, keeping its proactive summary
    // step intact unless this Run superseded it or compacted.
    let mut reclaimed_runs = HashSet::new();
    if let Some((prev_run, prev_proactive)) = c
        .prepare_cached(
            "SELECT r.run, aid.step
             FROM agent_runs r
             LEFT JOIN agent_attempt_ids aid ON aid.run = r.run AND aid.attempt = r.proactive_summary
             WHERE r.owner=?1 AND r.session=?2 AND r.run<>?3 AND r.terminal IS NOT NULL
             ORDER BY r.admission_sequence DESC
             LIMIT 1",
        )?
        .query_row(params![owner_json, session, &run_str], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })
        .optional()?
    {
        let prev_keep = if keep_step.is_some() || compacted_in_run {
            None
        } else {
            prev_proactive.as_deref()
        };
        total += reclaim_for_run(c, &prev_run, prev_keep, false)?;
        reclaimed_runs.insert(prev_run);
    }

    // Only reclaim older Runs' proactive summaries when this Run actually produced a
    // consumable replacement proactive summary or compacted the session.
    if keep_step.is_some() || compacted_in_run {
        let older_runs: Vec<String> = {
            let mut stmt = c.prepare_cached(
                "SELECT run FROM agent_runs
                 WHERE owner=?1 AND session=?2 AND run<>?3
                   AND terminal IS NOT NULL AND proactive_summary IS NOT NULL",
            )?;
            stmt.query_map(params![owner_json, session, &run_str], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?
        };
        for older in older_runs {
            if reclaimed_runs.insert(older.clone()) {
                total += reclaim_for_run(c, &older, None, false)?;
            }
        }
    }

    Ok(total > 0)
}

pub(crate) fn migrate_reclaim_all_terminated(c: &Connection) -> Result<(), StoreError> {
    // Preserve only the single latest consumable proactive_summary step per (owner, session),
    // matching `sql_compaction::previous_proactive_summary`.
    let mut keep_by_run: HashMap<String, String> = HashMap::new();
    {
        let mut stmt = c.prepare(
            "SELECT r.run, aid.step
             FROM agent_runs r
             JOIN agent_attempts a ON a.run = r.run AND a.key = r.proactive_summary
             JOIN agent_attempt_ids aid ON aid.run = r.run AND aid.attempt = r.proactive_summary
             WHERE r.local = 1 AND r.cancelled_by_risk = 0
               AND r.proactive_summary IS NOT NULL
               AND json_extract(r.terminal, '$') IN ('completed', 'cancelled')
               AND json_extract(a.body, '$.closed.outcome') = 'success'
               AND json_extract(a.body, '$.cleanup.kind') = 'confirmed'
               AND r.admission_sequence = (
                   SELECT MAX(r2.admission_sequence)
                   FROM agent_runs r2
                   JOIN agent_attempts a2 ON a2.run = r2.run AND a2.key = r2.proactive_summary
                   WHERE r2.owner = r.owner AND r2.session = r.session
                     AND r2.local = 1 AND r2.cancelled_by_risk = 0
                     AND r2.proactive_summary IS NOT NULL
                     AND json_extract(r2.terminal, '$') IN ('completed', 'cancelled')
                     AND json_extract(a2.body, '$.closed.outcome') = 'success'
                     AND json_extract(a2.body, '$.cleanup.kind') = 'confirmed'
               )",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for row in rows {
            let (run, step) = row?;
            keep_by_run.insert(run, step);
        }
    }

    let terminated_runs: Vec<String> = {
        let mut stmt = c.prepare(
            "SELECT DISTINCT r.run
             FROM agent_runs r
             JOIN agent_request_specs s ON s.run = r.run
             WHERE r.terminal IS NOT NULL",
        )?;
        stmt.query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?
    };

    for run in terminated_runs {
        reclaim_for_run(c, &run, keep_by_run.get(&run).map(String::as_str), false)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reclaim_for_run_selectively_retains_last_main_step_only_when_requested() {
        let dir = tempfile::tempdir().unwrap();
        let db = Connection::open(dir.path().join("agent.sqlite")).unwrap();
        maka_event_log::content::register_sql_functions(&db).unwrap();
        let migrations: Vec<_> = maka_event_log::ROOT_MIGRATIONS
            .iter()
            .chain(crate::MIGRATIONS)
            .copied()
            .collect();
        maka_event_log::migration::run(&db, &migrations).unwrap();
        db.execute_batch("PRAGMA foreign_keys=OFF").unwrap();

        let insert_content = |digest: &str, payload: &[u8]| -> i64 {
            db.query_row(
                "INSERT INTO contents(content_sha256, payload) VALUES(?1, ?2) RETURNING id",
                params![digest, payload],
                |row| row.get(0),
            )
            .unwrap()
        };
        let insert_step = |run: &str, step: &str, purpose: &str, eph_digest: &str| -> i64 {
            let eph_cid = insert_content(eph_digest, b"ephemeral-blob");
            db.execute(
                "INSERT INTO agent_content_pins(run, content_id) VALUES(?1, ?2)",
                params![run, eph_cid],
            )
            .unwrap();
            let spec_json = serde_json::json!({
                "accounting": { "purpose": purpose },
                "requestContents": [{ "digest": eph_digest, "bytes": 14 }]
            })
            .to_string();
            let spec_cid = insert_content(&format!("spec-{run}-{step}"), spec_json.as_bytes());
            db.execute(
                "INSERT INTO agent_request_specs(run, step, content_id) VALUES(?1, ?2, ?3)",
                params![run, step, spec_cid],
            )
            .unwrap();
            eph_cid
        };
        let is_pinned = |run: &str, cid: i64| -> bool {
            db.query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_content_pins WHERE run=?1 AND content_id=?2)",
                params![run, cid],
                |row| row.get(0),
            )
            .unwrap()
        };

        // Run A: retain_last_main_step = true keeps only step-2 (last Main), reclaiming step-1 (earlier Main) and step-3 (Summary).
        let run_a = "run-retain";
        let a1 = insert_step(
            run_a,
            "step-1",
            "main",
            &format!("sha256:{}", "a".repeat(64)),
        );
        let a2 = insert_step(
            run_a,
            "step-2",
            "main",
            &format!("sha256:{}", "b".repeat(64)),
        );
        let a3 = insert_step(
            run_a,
            "step-3",
            "summary",
            &format!("sha256:{}", "c".repeat(64)),
        );
        assert_eq!(reclaim_for_run(&db, run_a, None, true).unwrap(), 2);
        assert!(!is_pinned(run_a, a1));
        assert!(is_pinned(run_a, a2));
        assert!(!is_pinned(run_a, a3));

        // Run B: retain_last_main_step = false (e.g. memory_projection or Executor) reclaims all steps immediately.
        let run_b = "run-reclaim-all";
        let b1 = insert_step(
            run_b,
            "b-step-1",
            "main",
            &format!("sha256:{}", "d".repeat(64)),
        );
        let b2 = insert_step(
            run_b,
            "b-step-2",
            "main",
            &format!("sha256:{}", "e".repeat(64)),
        );
        assert_eq!(reclaim_for_run(&db, run_b, None, false).unwrap(), 2);
        assert!(!is_pinned(run_b, b1));
        assert!(!is_pinned(run_b, b2));
    }
}
