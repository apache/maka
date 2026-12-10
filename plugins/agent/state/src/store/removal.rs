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
//! A removed Session's agent history is released after its retirement drains.
//! Each Run is its own transaction so a crash resumes from the remaining Runs;
//! released content goes through the Root's pending content collector.
use super::*;
use rusqlite::{OptionalExtension, params};

#[derive(Clone, Copy)]
enum Step {
    Run(&'static str),
    RunOwnerSession(&'static str),
    Session(&'static str),
    OwnerSession(&'static str),
}

// Children before parents so PRAGMA foreign_keys = ON holds throughout.
// Shared run-history cleanup executed for every removed Run, including Runs
// that retain a minimal stub for profile-scoped computer grants/revocations.
const RUN_HISTORY_RELEASES: &[Step] = &[
    Step::Run(
        "INSERT OR IGNORE INTO pending_content_releases(content_id)
         SELECT body_content_id FROM agent_facts WHERE run=?1
         UNION SELECT content_id FROM agent_request_specs WHERE run=?1
         UNION SELECT content_id FROM agent_answer_parts WHERE run=?1
         UNION SELECT descriptor_content_id FROM agent_external_steering WHERE run=?1
         UNION SELECT content_id FROM agent_history_content_refs WHERE run=?1",
    ),
    Step::RunOwnerSession(
        "DELETE FROM agent_recall_terms WHERE rowid IN(SELECT -id FROM agent_recall_messages
         WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?2 AND session=?3)
           AND block_id IS NULL
           AND sequence IN(SELECT sequence FROM agent_facts WHERE run=?1))",
    ),
    Step::RunOwnerSession(
        "DELETE FROM agent_recall_terms WHERE rowid IN(SELECT id FROM agent_recall_blocks
         WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?2 AND session=?3)
           AND run=?1)",
    ),
    Step::RunOwnerSession(
        "DELETE FROM agent_recall_messages
         WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?2 AND session=?3)
           AND sequence IN(SELECT sequence FROM agent_facts WHERE run=?1)",
    ),
    Step::RunOwnerSession(
        "DELETE FROM agent_recall_blocks
         WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?2 AND session=?3)
           AND run=?1",
    ),
    Step::RunOwnerSession(
        "DELETE FROM agent_recall_external_segments
         WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?2 AND session=?3)
           AND run=?1",
    ),
    Step::Run(
        "DELETE FROM agent_session_history WHERE sequence IN(SELECT sequence FROM agent_facts WHERE run=?1)",
    ),
    Step::Run("DELETE FROM agent_history_content_refs WHERE run=?1"),
    Step::RunOwnerSession(
        "DELETE FROM agent_catalog_messages WHERE owner=?2 AND session=?3
         AND sequence IN(SELECT sequence FROM agent_facts WHERE run=?1)",
    ),
    Step::Run("DELETE FROM agent_catalog_runs WHERE run=?1"),
    Step::Run("DELETE FROM agent_cells WHERE run=?1"),
    Step::Run("DELETE FROM agent_diagnostic_coverage WHERE run=?1"),
    Step::Run("DELETE FROM agent_diagnostics WHERE run=?1"),
    Step::Run("DELETE FROM agent_external_publication_items WHERE run=?1"),
    Step::Run("DELETE FROM agent_external_publications WHERE run=?1"),
    Step::Run("DELETE FROM agent_external_effects WHERE run=?1"),
    Step::Run("DELETE FROM agent_external_steering WHERE run=?1"),
    Step::Run("DELETE FROM agent_continuation_successors WHERE run=?1 OR source_run=?1"),
    Step::Run("DELETE FROM agent_history_snapshot_adoptions WHERE run=?1"),
    Step::Run("DELETE FROM agent_artifact_run_bindings WHERE run=?1"),
    Step::Run("DELETE FROM agent_model_items WHERE run=?1"),
    Step::Run("DELETE FROM agent_computer_native_turn_fences WHERE run=?1"),
    Step::Run("DELETE FROM agent_computer_native_bindings WHERE run=?1"),
    Step::Run("DELETE FROM agent_computer_activities WHERE run=?1"),
    Step::Run("DELETE FROM agent_computer_stops WHERE run=?1"),
    Step::Run("DELETE FROM agent_computer_authorizations WHERE run=?1"),
    Step::Run("DELETE FROM agent_attempt_ids WHERE run=?1"),
    Step::Run("DELETE FROM agent_request_specs WHERE run=?1"),
    Step::Run("DELETE FROM agent_attempts WHERE run=?1"),
    Step::Run("DELETE FROM agent_steps WHERE run=?1"),
    Step::Run("DELETE FROM agent_tools WHERE run=?1"),
    Step::Run("DELETE FROM agent_approvals WHERE run=?1"),
    Step::Run("DELETE FROM agent_blockers WHERE run=?1"),
    Step::Run("DELETE FROM agent_waits WHERE run=?1"),
    Step::Run("DELETE FROM agent_operation_pins WHERE run=?1"),
    Step::Run("DELETE FROM agent_answer_parts WHERE run=?1"),
    Step::Run("DELETE FROM agent_facts WHERE run=?1"),
];

// Full Run release when no profile-scoped computer grant or revocation depends
// on this Run's canonical computer facts, interactions, or run metadata.
const RUN_FULL_TAIL: &[Step] = &[
    Step::Run(
        "INSERT OR IGNORE INTO pending_content_releases(content_id)
         SELECT content_id FROM agent_content_pins WHERE run=?1
         UNION SELECT spec_content_id FROM agent_run_specs WHERE run=?1",
    ),
    Step::Run("DELETE FROM agent_computer_subjects WHERE run=?1"),
    Step::Run("DELETE FROM agent_computer_facts WHERE run=?1"),
    Step::Run(
        "DELETE FROM agent_computer_grants
         WHERE request IN(SELECT request FROM agent_interaction_requests WHERE run=?1)",
    ),
    Step::Run(
        "DELETE FROM agent_interaction_grants
         WHERE request IN(SELECT request FROM agent_interaction_requests WHERE run=?1)",
    ),
    Step::Run(
        "DELETE FROM agent_interaction_outcomes
         WHERE request IN(SELECT request FROM agent_interaction_requests WHERE run=?1)",
    ),
    Step::Run(
        "DELETE FROM agent_interaction_pending
         WHERE request IN(SELECT request FROM agent_interaction_requests WHERE run=?1)",
    ),
    Step::Run("DELETE FROM agent_interaction_requests WHERE run=?1"),
    Step::Run("DELETE FROM agent_content_pins WHERE run=?1"),
    Step::Run("DELETE FROM agent_runs WHERE run=?1"),
    Step::Run("DELETE FROM agent_run_specs WHERE run=?1"),
];

// Profile-scoped computer grants and revocations outlive the Session that
// created them, and computer::rebuild / interactions::rebuild replay their
// canonical backing facts, outcomes, subjects, pins, and run metadata.
const RUN_PROFILE_COMPUTER_TAIL: &[Step] = &[
    Step::Run("UPDATE agent_run_specs SET original_user_run=NULL WHERE run=?1"),
    Step::Run(
        "DELETE FROM agent_computer_grants WHERE scope<>'profile'
         AND request IN(SELECT request FROM agent_interaction_requests WHERE run=?1)",
    ),
    Step::Run(
        "DELETE FROM agent_interaction_grants
         WHERE request IN(SELECT request FROM agent_interaction_requests WHERE run=?1)",
    ),
    Step::Run(
        "DELETE FROM agent_interaction_pending
         WHERE request IN(SELECT request FROM agent_interaction_requests WHERE run=?1)",
    ),
    Step::Run(
        "DELETE FROM agent_interaction_outcomes
         WHERE request IN(SELECT request FROM agent_interaction_requests WHERE run=?1)
         AND NOT EXISTS(SELECT 1 FROM agent_computer_grants g WHERE g.request=agent_interaction_outcomes.request)",
    ),
    Step::Run(
        "DELETE FROM agent_interaction_requests WHERE run=?1
         AND NOT EXISTS(SELECT 1 FROM agent_computer_grants g WHERE g.request=agent_interaction_requests.request)",
    ),
];

const SESSION_RELEASES: &[Step] = &[
    Step::Session(
        "INSERT OR IGNORE INTO pending_content_releases(content_id)
         SELECT body_content_id FROM agent_queue_events WHERE session=?1
         UNION SELECT content_id FROM agent_queue_content_pins WHERE session=?1
         UNION SELECT content_id FROM agent_cell_notifications WHERE session=?1
         UNION SELECT value_content_id FROM agent_session_values WHERE session=?1",
    ),
    Step::Session("DELETE FROM agent_history_queue_requests WHERE session=?1"),
    Step::Session("DELETE FROM agent_message_submissions WHERE session=?1"),
    Step::Session("DELETE FROM agent_queue_events WHERE session=?1"),
    Step::Session("DELETE FROM agent_queue_content_pins WHERE session=?1"),
    Step::Session("DELETE FROM agent_queue_items WHERE session=?1"),
    Step::Session("DELETE FROM agent_queue_heads WHERE session=?1"),
    Step::Session("DELETE FROM agent_cell_notifications WHERE session=?1"),
    Step::Session("DELETE FROM agent_session_values WHERE session=?1"),
    Step::Session("DELETE FROM agent_session_loaded_tools WHERE session=?1"),
    Step::Session("DELETE FROM agent_interaction_capabilities WHERE session=?1"),
    Step::Session(
        "DELETE FROM agent_interaction_heads WHERE session=?1
         AND NOT EXISTS(SELECT 1 FROM agent_interaction_requests r WHERE r.session=?1)",
    ),
    // Retirement retains session_control; automatic memory follows this owner-specific release.
    Step::OwnerSession("DELETE FROM agent_memory_automatic_sessions WHERE owner=?1 AND session=?2"),
    Step::OwnerSession("DELETE FROM agent_recall_heads WHERE owner=?1 AND session=?2"),
    Step::OwnerSession("DELETE FROM agent_recall_gaps WHERE owner=?1 AND session=?2"),
    Step::OwnerSession(
        "DELETE FROM agent_recall_external_segments
         WHERE namespace_id=(SELECT id FROM agent_namespaces WHERE owner=?1 AND session=?2)",
    ),
    Step::OwnerSession("DELETE FROM agent_session_archives WHERE owner=?1 AND session=?2"),
    Step::OwnerSession("DELETE FROM agent_catalog_sessions WHERE owner=?1 AND session=?2"),
    Step::OwnerSession("DELETE FROM agent_catalog_controls WHERE owner=?1 AND session=?2"),
    Step::OwnerSession("DELETE FROM agent_session_group_members WHERE owner=?1 AND session=?2"),
    Step::OwnerSession(
        "DELETE FROM agent_namespaces WHERE owner=?1 AND session=?2
         AND NOT EXISTS(SELECT 1 FROM agent_session_history h WHERE h.namespace_id=agent_namespaces.id)
         AND NOT EXISTS(SELECT 1 FROM agent_recall_messages m WHERE m.namespace_id=agent_namespaces.id)
         AND NOT EXISTS(SELECT 1 FROM agent_recall_external_segments s WHERE s.namespace_id=agent_namespaces.id)
         AND NOT EXISTS(SELECT 1 FROM agent_usage_calls u WHERE u.namespace_id=agent_namespaces.id AND u.namespace_id IS NOT NULL)",
    ),
];

impl Store {
    /// Release the agent history of a Session whose removal fence is durable
    /// and whose live owners have drained. Repeating it after a crash resumes.
    pub async fn release_removed_session(
        &self,
        owner: RunOwner,
        session: String,
    ) -> Result<(), StoreError> {
        let owner = serde_json::to_string(&owner)?;
        let mut after = String::new();
        loop {
            let next = self
                .data
                .query(NextRun(owner.clone(), session.clone(), after))
                .await?;
            let Some(run) = next else { break };
            self.data
                .write(Release {
                    owner: owner.clone(),
                    session: session.clone(),
                    run: Some(run.clone()),
                })
                .await?;
            after = run;
        }
        self.data
            .write(Release {
                owner,
                session,
                run: None,
            })
            .await
    }
}

struct NextRun(String, String, String);
impl Query for NextRun {
    type Output = Option<String>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        Ok(c.prepare_cached(
            "SELECT run FROM agent_run_specs WHERE owner=?1 AND session=?2 AND run>?3 ORDER BY run LIMIT 1",
        )?
        .query_row(params![self.0, self.1, self.2], |row| row.get(0))
        .optional()?)
    }
}

fn execute_steps(
    c: &Connection,
    steps: &[Step],
    run: Option<&str>,
    owner: &str,
    session: &str,
) -> Result<usize, StoreError> {
    let mut changed = 0;
    for &step in steps {
        changed += match step {
            Step::Run(sql) => {
                let run = run.expect("run step requires run id");
                c.prepare_cached(sql)?.execute([run])?
            }
            Step::RunOwnerSession(sql) => {
                let run = run.expect("run step requires run id");
                c.prepare_cached(sql)?
                    .execute(params![run, owner, session])?
            }
            Step::Session(sql) => c.prepare_cached(sql)?.execute([session])?,
            Step::OwnerSession(sql) => c.prepare_cached(sql)?.execute(params![owner, session])?,
        };
    }
    Ok(changed)
}

struct Release {
    owner: String,
    session: String,
    run: Option<String>,
}
impl Statement for Release {
    type Value = ();
    type Output = ();
    fn execute(&self, c: &Connection) -> Result<Prepared<()>, StoreError> {
        let fenced: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM session_retirements WHERE session_id=? AND remove_session=1)",
            [&self.session],
            |row| row.get(0),
        )?;
        if !fenced {
            return Err(invalid("only a removed Session releases its history"));
        }
        let changed = match self.run.as_deref() {
            Some(run) => {
                let preserve_profile_computer: bool = c
                    .prepare_cached(
                        "SELECT EXISTS(SELECT 1 FROM agent_computer_grants WHERE run=?1 AND scope='profile')
                         OR EXISTS(
                           SELECT 1 FROM agent_computer_facts
                           WHERE run=?1 AND json_extract(fact_json,'$.kind')='profile_grant_revoked'
                         )",
                    )?
                    .query_row([run], |row| row.get(0))?;
                let tail = if preserve_profile_computer {
                    RUN_PROFILE_COMPUTER_TAIL
                } else {
                    RUN_FULL_TAIL
                };
                execute_steps(
                    c,
                    RUN_HISTORY_RELEASES,
                    Some(run),
                    &self.owner,
                    &self.session,
                )? + execute_steps(c, tail, Some(run), &self.owner, &self.session)?
            }
            None => execute_steps(c, SESSION_RELEASES, None, &self.owner, &self.session)?,
        };
        Ok(Prepared {
            value: (),
            changed: changed != 0,
            notification: if changed != 0 {
                Notification::MATERIAL_RELEASED
                    .combine(Notification::METADATA.with_sessions([self.session.clone()]))
            } else {
                Notification::NONE
            },
        })
    }
    fn committed(_: ()) {}
    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}
