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

use maka_agent_facts::language::Language;
use maka_agent_ports::execution::Submit;
use maka_capabilities::authorization::Id;
use maka_plugin_core::storage::Data;
use maka_plugin_core::storage::Mutation;
use maka_plugin_core::storage::Record;
use maka_plugin_core::storage::Store;
use maka_plugin_core::storage::StoreError;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Storage(#[from] StoreError),
}
pub fn invalid(e: impl std::fmt::Display) -> Error {
    Error::Invalid(e.to_string())
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Arm<A = Id> {
    #[serde(default, skip_serializing_if = "Language::is_english")]
    pub language: Language,
    pub operation_id: Uuid,
    pub objective: String,
    pub grant: A,
    pub token_budget: Option<u64>,
    #[serde(default)]
    pub start: bool,
}
impl<A> Arm<A> {
    pub fn validate(&self) -> Result<(), Error> {
        if self.objective.trim().is_empty() || self.token_budget.is_some_and(|n| n == 0) {
            return Err(invalid(
                "Provide a nonempty objective and a positive optional token budget",
            ));
        }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "GoalStatus")]
pub enum Status {
    Armed,
    Active,
    Paused,
    Achieved,
    Cancelled,
    BudgetLimited,
    Blocked,
}
impl Status {
    pub fn terminal(self) -> bool {
        matches!(self, Self::Achieved | Self::Cancelled)
    }
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "GoalControl")]
pub enum Control {
    Pause,
    Resume,
    Cancel,
    Complete,
    SetBudget,
    Dismiss,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, Default, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "GoalMeter")]
pub struct Meter {
    pub known: u64,
    pub missing: u64,
}
#[derive(Clone, Debug, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "GoalReportKind")]
pub enum ReportKind {
    Progress,
    Achieved,
    Blocked,
    Paused,
}
#[derive(Clone, Debug, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "GoalReport")]
pub struct Report {
    pub status: ReportKind,
    pub note: String,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[expect(
    clippy::large_enum_variant,
    reason = "Admission consumes one pending request at a time; keep the owned dispatch payload inline"
)]
pub enum Pending {
    Existing {
        run: maka_agent_facts::durable::RunId,
        managed: bool,
    },
    Dispatch {
        request: Submit,
    },
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleIndex {
    pub sessions: std::collections::BTreeMap<String, Scheduled>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Scheduled {
    Ready,
    Due {
        at: u64,
    },
    Waiting {
        run: maka_agent_facts::durable::RunId,
        stop: bool,
    },
}
impl ScheduleIndex {
    fn update<A>(&mut self, goal: &Goal<A>) {
        let entry = match &goal.pending {
            Some(Pending::Existing { run, managed }) => Some(Scheduled::Waiting {
                run: *run,
                stop: *managed && matches!(goal.status, Status::Paused | Status::Cancelled),
            }),
            Some(Pending::Dispatch { .. }) => Some(Scheduled::Ready),
            None if goal.status == Status::Active && !goal.authority_blocked => {
                Some(match goal.retry_at {
                    Some(at) => Scheduled::Due { at },
                    None => Scheduled::Ready,
                })
            }
            None => None,
        };
        if let Some(entry) = entry {
            self.sessions.insert(goal.session_id.clone(), entry);
        } else {
            self.sessions.remove(&goal.session_id);
        }
    }

    /// Deadlines strictly after `loaded_at`. Together with the `at <= loaded_at`
    /// ready check this covers every `Due`, so a deadline crossed during a tick
    /// schedules an immediate next tick instead of being lost between the two.
    pub fn next_deadline(&self, loaded_at: u64) -> Option<u64> {
        self.sessions
            .values()
            .filter_map(|entry| match entry {
                Scheduled::Due { at } if *at > loaded_at => Some(*at),
                _ => None,
            })
            .min()
    }
}
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system time follows Unix epoch")
        .as_millis()
        .try_into()
        .expect("timestamp fits u64")
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Goal<A = Id> {
    pub id: Uuid,
    pub session_id: String,
    pub arm: Arm<A>,
    pub status: Status,
    pub iterations: u64,
    pub baseline: Meter,
    pub consumed: Meter,
    pub pending: Option<Pending>,
    pub created_at: u64,
    pub updated_at: u64,
    pub active_since: Option<u64>,
    pub elapsed_ms: u64,
    pub retry_at: Option<u64>,
    pub report: Option<Report>,
    pub note: String,
    pub authority_blocked: bool,
    #[serde(default)]
    pub dismissed: bool,
    /// Consecutive failed iterations since the last completed one or a resume.
    #[serde(default)]
    pub failures: u32,
    /// User-facing pause diagnostic kept separate from the model's checkpoint note.
    pub pause_reason: Option<String>,
}

/// Consecutive failed iterations without provider retry guidance before pausing.
pub const FAILURE_LIMIT: u32 = 2;
/// Consecutive rate-limited iterations with a provider retry deadline before pausing.
pub const RATE_LIMIT_FAILURE_LIMIT: u32 = 6;

pub struct IterationFailure {
    pub diagnostic: Option<String>,
    pub retry_at: Option<u64>,
    /// Waiting cannot fix it, for example rejected credentials or an exhausted quota.
    pub needs_user: bool,
}

pub enum BudgetLimit {
    Inexact,
    Exhausted,
}

impl<A> Goal<A> {
    pub fn keeps_host_awake(&self) -> bool {
        !self.authority_blocked
            && (self.status == Status::Active
                || (matches!(self.status, Status::Cancelled | Status::Achieved)
                    && self.pending.is_some()))
    }

    pub fn control(&mut self, action: Control) -> Result<(), Error> {
        match action {
            Control::Pause if !self.status.terminal() => self.status = Status::Paused,
            Control::Resume
                if matches!(
                    self.status,
                    Status::Armed | Status::Paused | Status::Blocked | Status::BudgetLimited
                ) =>
            {
                self.status = Status::Active;
                self.report = None;
                self.failures = 0;
                self.pause_reason = None;
            }
            Control::Cancel if !self.status.terminal() || self.status == Status::Cancelled => {
                self.status = Status::Cancelled;
                self.report = None;
                self.pause_reason = None;
            }
            Control::Complete if !self.status.terminal() => {
                self.status = Status::Achieved;
                self.pause_reason = None;
            }
            Control::SetBudget if !self.status.terminal() => {}
            Control::Dismiss if self.status.terminal() && self.pending.is_none() => {
                self.dismissed = true;
            }
            _ => return Err(invalid("Control is not valid in the current Goal state")),
        }
        Ok(())
    }
    pub fn pause_for_settings(&mut self) {
        self.status = Status::Paused;
        self.authority_blocked = true;
        self.pause_reason =
            Some(maka_agent_facts::i18n::goal::pause_for_settings(self.arm.language).into());
    }
    pub fn settled(
        &mut self,
        outcome: maka_agent_facts::durable::Terminal,
        usage: Result<Meter, String>,
    ) -> Result<(), String> {
        let total = usage?;
        self.pending = None;
        match outcome {
            // Stop is a persistent user fence, not an invitation to schedule another Run.
            maka_agent_facts::durable::Terminal::Cancelled if self.status == Status::Active => {
                self.status = Status::Paused;
                self.failures = 0;
            }
            maka_agent_facts::durable::Terminal::Completed => {
                self.failures = 0;
                self.pause_reason = None;
            }
            _ => {}
        }
        self.meter(total)
    }
    pub fn display_note(&self) -> &str {
        self.pause_reason.as_deref().unwrap_or(&self.note)
    }
    pub fn failed(&mut self, failure: IterationFailure) {
        if self.status != Status::Active {
            return;
        }
        self.failures = self.failures.saturating_add(1);
        let limit = if failure.retry_at.is_some() {
            RATE_LIMIT_FAILURE_LIMIT
        } else {
            FAILURE_LIMIT
        };
        if failure.needs_user || self.failures >= limit {
            let reason = failure.diagnostic.unwrap_or_else(|| {
                maka_agent_facts::i18n::goal::no_reason_recorded(self.arm.language).into()
            });
            self.status = Status::Paused;
            self.retry_at = None;
            self.pause_reason = Some(maka_agent_facts::i18n::goal::paused_after_failures(
                self.arm.language,
                i64::from(self.failures),
                &reason,
            ));
        } else if failure.retry_at.is_some() {
            self.retry_at = failure.retry_at;
        }
    }
    pub fn report(&mut self, report: Report) {
        self.note = report.note.clone();
        self.pause_reason = None;
        self.status = match report.status {
            ReportKind::Progress => Status::Active,
            ReportKind::Achieved => Status::Achieved,
            ReportKind::Blocked => Status::Blocked,
            ReportKind::Paused => Status::Paused,
        };
        self.report = Some(report);
    }
    pub fn reserve(&mut self) -> Result<bool, Error> {
        self.limit_budget();
        if self.status != Status::Active || self.pending.is_some() {
            return Err(invalid("Goal is not ready to continue"));
        }
        if self.retry_at.is_some_and(|deadline| deadline > now_ms()) {
            return Ok(false);
        }
        self.retry_at = None;
        self.iterations += 1;
        self.report = None;
        let iteration = self.iterations.to_string();
        let content = maka_agent_facts::i18n::goal::continuation_prompt(
            self.arm.language,
            &iteration,
            &self.note,
            &self.arm.objective,
        );
        self.pending = Some(Pending::Dispatch {
            request: Submit {
                operation_id: format!("goal-{}-{}", self.id, self.iterations),
                session_id: self.session_id.clone(),
                orchestration_mode: None,
                content: content.into(),
            },
        });
        Ok(true)
    }
    pub fn observed_usage(&self, total: Meter) -> Meter {
        Meter {
            known: total.known.saturating_sub(self.baseline.known),
            missing: total.missing.saturating_sub(self.baseline.missing),
        }
    }
    pub fn meter(&mut self, total: Meter) -> Result<(), String> {
        if self.arm.token_budget.is_some() && total.known < self.baseline.known {
            return Err("goal_meter_regressed".into());
        }
        let mut consumed = self.observed_usage(total);
        consumed.known = consumed.known.max(self.consumed.known);
        self.consumed = consumed;
        self.limit_budget();
        Ok(())
    }
    pub fn token_allowance(&self) -> Result<Option<u64>, BudgetLimit> {
        let Some(limit) = self.arm.token_budget else {
            return Ok(None);
        };
        if self.consumed.missing > 0 {
            return Err(BudgetLimit::Inexact);
        }
        limit
            .checked_sub(self.consumed.known)
            .filter(|remaining| *remaining > 0)
            .map(Some)
            .ok_or(BudgetLimit::Exhausted)
    }
    fn budget_limited(&mut self, limit: BudgetLimit) {
        self.status = Status::BudgetLimited;
        self.note = match limit {
            BudgetLimit::Inexact => {
                maka_agent_facts::i18n::goal::budget_incomplete_usage(self.arm.language)
            }
            BudgetLimit::Exhausted => {
                maka_agent_facts::i18n::goal::budget_reached(self.arm.language)
            }
        }
        .into();
    }
    fn limit_budget(&mut self) {
        if self.status == Status::Active
            && let Err(limit) = self.token_allowance()
        {
            self.budget_limited(limit);
        }
    }
}

#[derive(Clone)]
pub struct Saved<A = Id> {
    pub revision: u64,
    pub goal: Goal<A>,
}
#[derive(Clone)]
pub struct Repository<A = Id> {
    store: Arc<dyn Store>,
    authority: std::marker::PhantomData<A>,
}
pub fn record_key(session: &str) -> String {
    use sha2::{Digest, Sha256};
    format!(
        "session/{}",
        hex::encode(Sha256::digest(session.as_bytes()))
    )
}
fn decode<A: serde::de::DeserializeOwned>(record: Record) -> Result<Saved<A>, Error> {
    let goal = serde_json::from_value(
        record
            .data
            .value()
            .ok_or_else(|| invalid("Goal was removed"))?
            .clone(),
    )
    .map_err(invalid)?;
    Ok(Saved {
        revision: record.revision,
        goal,
    })
}
impl<A: Clone + Serialize + serde::de::DeserializeOwned> Repository<A> {
    pub fn new(store: Arc<dyn Store>) -> Self {
        Self {
            store,
            authority: std::marker::PhantomData,
        }
    }
    pub async fn read(&self, session: &str) -> Result<Option<Saved<A>>, Error> {
        self.store
            .read(record_key(session))
            .await?
            .map(decode)
            .transpose()
    }
    pub async fn arm(&self, session: &str, arm: Arm<A>, baseline: Meter) -> Result<Goal<A>, Error> {
        self.arm_with(session, arm, baseline, None, vec![]).await
    }
    /// Commit caller receipts in the same transaction as the original arming.
    pub async fn arm_with(
        &self,
        session: &str,
        arm: Arm<A>,
        baseline: Meter,
        pending: Option<Pending>,
        mut receipts: Vec<Mutation>,
    ) -> Result<Goal<A>, Error> {
        arm.validate()?;
        let receipt_key = format!("arm/{}", arm.operation_id);
        if let Some(receipt) = self.store.read(receipt_key.clone()).await? {
            let expected = serde_json::json!({"session":session,"arm":arm});
            if receipt.data.value() != Some(&expected) {
                return Err(invalid("Operation ID belongs to another Goal request"));
            }
            let saved = self
                .read(session)
                .await?
                .ok_or_else(|| invalid("Goal is unavailable"))?;
            if saved.goal.id != arm.operation_id {
                return Err(invalid("This Goal was superseded; read the current Goal"));
            }
            return Ok(saved.goal);
        }
        let old = self.read(session).await?;
        if old
            .as_ref()
            .is_some_and(|s| !s.goal.status.terminal() || s.goal.pending.is_some())
        {
            return Err(invalid(
                "Finish or cancel the current Goal and await its execution before replacing it",
            ));
        }
        let (index_revision, index, _) = self.schedule_record().await?;
        let (goal, mutations) =
            Self::prepare_arm(session, arm, baseline, pending, old, index_revision, index)?;
        receipts.extend(mutations);
        self.store.batch(receipts).await?;
        Ok(goal)
    }
    pub fn prepare_arm(
        session: &str,
        arm: Arm<A>,
        baseline: Meter,
        pending: Option<Pending>,
        old: Option<Saved<A>>,
        index_revision: Option<u64>,
        mut index: ScheduleIndex,
    ) -> Result<(Goal<A>, Vec<Mutation>), Error> {
        arm.validate()?;
        if old
            .as_ref()
            .is_some_and(|saved| !saved.goal.status.terminal() || saved.goal.pending.is_some())
        {
            return Err(invalid("goal_current_unfinished"));
        }
        let receipt_key = format!("arm/{}", arm.operation_id);
        let goal = Goal {
            id: arm.operation_id,
            session_id: session.into(),
            status: if arm.start {
                Status::Active
            } else {
                Status::Armed
            },
            arm: arm.clone(),
            iterations: u64::from(pending.is_some()),
            baseline,
            consumed: Meter::default(),
            pending,
            created_at: now_ms(),
            updated_at: now_ms(),
            active_since: arm.start.then(now_ms),
            elapsed_ms: 0,
            retry_at: None,
            report: None,
            note: String::new(),
            authority_blocked: false,
            dismissed: false,
            failures: 0,
            pause_reason: None,
        };
        index.update(&goal);
        let mutations = vec![
            Mutation {
                key: "schedule".into(),
                expected_revision: index_revision,
                data: Data::Present(serde_json::to_value(index).map_err(invalid)?),
            },
            Mutation {
                key: record_key(session),
                expected_revision: old.map(|v| v.revision),
                data: Data::Present(serde_json::to_value(&goal).map_err(invalid)?),
            },
            Mutation {
                key: receipt_key,
                expected_revision: None,
                data: Data::Present(serde_json::json!({"session":session,"arm":arm})),
            },
        ];
        Ok((goal, mutations))
    }
    pub async fn save(&self, saved: Saved<A>) -> Result<(), Error> {
        self.save_with(saved, vec![]).await
    }
    /// State transitions and their caller receipts share the original CAS.
    pub async fn save_with(
        &self,
        saved: Saved<A>,
        mut receipts: Vec<Mutation>,
    ) -> Result<(), Error> {
        let (revision, index, _) = self.schedule_record().await?;
        receipts.extend(Self::prepare_save(saved, revision, index)?);
        self.store.batch(receipts).await?;
        Ok(())
    }
    pub fn prepare_save(
        mut saved: Saved<A>,
        index_revision: Option<u64>,
        mut index: ScheduleIndex,
    ) -> Result<Vec<Mutation>, Error> {
        saved.goal.updated_at = now_ms();
        if saved.goal.status == Status::Active {
            if saved.goal.active_since.is_none() {
                saved.goal.active_since = Some(saved.goal.updated_at);
            }
        } else if let Some(start) = saved.goal.active_since.take() {
            saved.goal.elapsed_ms = saved
                .goal
                .elapsed_ms
                .saturating_add(saved.goal.updated_at.saturating_sub(start));
        }
        index.update(&saved.goal);
        Ok(vec![
            Mutation {
                key: "schedule".into(),
                expected_revision: index_revision,
                data: Data::Present(serde_json::to_value(index).map_err(invalid)?),
            },
            Mutation {
                key: record_key(&saved.goal.session_id),
                expected_revision: Some(saved.revision),
                data: Data::Present(serde_json::to_value(saved.goal).map_err(invalid)?),
            },
        ])
    }
    async fn schedule_record(&self) -> Result<(Option<u64>, ScheduleIndex, bool), Error> {
        let record = self.store.read("schedule".into()).await?;
        let revision = record.as_ref().map(|record| record.revision);
        if let Some(value) = record.as_ref().and_then(|record| record.data.value()) {
            let index = serde_json::from_value(value.clone()).map_err(invalid)?;
            return Ok((revision, index, false));
        }
        // Rebuild a missing derived index once from original Goal records. This
        // is not a notification fallback or a replacement authority.
        let mut index = ScheduleIndex::default();
        let mut after = None;
        loop {
            let page = self
                .store
                .scan(maka_plugin_core::storage::Scan {
                    prefix: "session/".into(),
                    after,
                })
                .await?;
            for entry in page.entries {
                let Some(value) = entry.record.data.value() else {
                    continue;
                };
                match Goal::<serde::de::IgnoredAny>::deserialize(value) {
                    Ok(goal) => index.update(&goal),
                    Err(_) => {
                        // The scan key is `session/{sha256(session)}`; the index is
                        // keyed by the Goal's session id, which dispatch later uses
                        // to read the source record.
                        let Some(session) =
                            value.get("sessionId").and_then(serde_json::Value::as_str)
                        else {
                            continue;
                        };
                        if record_key(session) != entry.key {
                            continue;
                        }
                        index.sessions.insert(session.to_owned(), Scheduled::Ready);
                    }
                }
            }
            after = page.next_after;
            if after.is_none() {
                break;
            }
        }
        Ok((revision, index, true))
    }
    pub async fn schedule_snapshot(&self) -> Result<(Option<u64>, ScheduleIndex), Error> {
        let (revision, index, _) = self.schedule_record().await?;
        Ok((revision, index))
    }
    pub async fn schedule(&self) -> Result<ScheduleIndex, Error> {
        let (revision, index, rebuild) = self.schedule_record().await?;
        if rebuild {
            self.store
                .batch(vec![Mutation {
                    key: "schedule".into(),
                    expected_revision: revision,
                    data: Data::Present(serde_json::to_value(&index).map_err(invalid)?),
                }])
                .await?;
        }
        Ok(index)
    }
    pub async fn sessions(&self) -> Result<Vec<Result<Saved<A>, Error>>, Error> {
        let mut result = Vec::new();
        for session in self.schedule().await?.sessions.keys() {
            result.push(match self.read(session).await {
                Ok(Some(saved)) => Ok(saved),
                Ok(None) => Err(invalid("Goal schedule points to missing source")),
                Err(error) => Err(error),
            });
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_arm(id: Uuid, start: bool) -> Arm<String> {
        Arm {
            language: Language::EN,
            operation_id: id,
            objective: "Ship composer lifecycle".into(),
            grant: "grant".into(),
            token_budget: Some(10_000),
            start,
        }
    }

    #[test]
    fn dismiss_requires_settled_terminal_goal_and_resets_on_replacement() {
        let pending_run = Pending::Existing {
            run: maka_agent_facts::durable::RunId::new(),
            managed: true,
        };
        let (mut goal, _) = Repository::prepare_arm(
            "s1",
            sample_arm(Uuid::from_u128(10), true),
            Meter::default(),
            Some(pending_run),
            None,
            None,
            ScheduleIndex::default(),
        )
        .unwrap();

        for non_terminal in [
            Status::Armed,
            Status::Active,
            Status::Paused,
            Status::Blocked,
            Status::BudgetLimited,
        ] {
            goal.status = non_terminal;
            goal.pending = None;
            assert!(goal.control(Control::Dismiss).is_err());
            assert!(!goal.dismissed);
        }

        // Terminal but still awaiting run settlement cannot be dismissed yet.
        goal.status = Status::Achieved;
        goal.pending = Some(Pending::Existing {
            run: maka_agent_facts::durable::RunId::new(),
            managed: true,
        });
        assert!(goal.control(Control::Dismiss).is_err());
        assert!(!goal.dismissed);

        // Once terminal and settled, Dismiss succeeds and round-trips through JSON.
        goal.pending = None;
        goal.control(Control::Dismiss).unwrap();
        assert!(goal.dismissed);
        let decoded: Goal<String> =
            serde_json::from_value(serde_json::to_value(&goal).unwrap()).unwrap();
        assert!(decoded.dismissed);

        // Replacing a dismissed terminal Goal starts fresh with dismissed = false.
        let (replacement, _) = Repository::prepare_arm(
            "s1",
            sample_arm(Uuid::from_u128(11), true),
            Meter::default(),
            None,
            Some(Saved {
                revision: 1,
                goal: decoded,
            }),
            Some(1),
            ScheduleIndex::default(),
        )
        .unwrap();
        assert!(!replacement.dismissed);
    }

    #[test]
    fn goal_without_failure_fields_still_decodes() {
        let (goal, _) = Repository::prepare_arm(
            "s1",
            sample_arm(Uuid::from_u128(12), true),
            Meter::default(),
            None,
            None,
            None,
            ScheduleIndex::default(),
        )
        .unwrap();
        let mut value = serde_json::to_value(&goal).unwrap();
        let object = value.as_object_mut().unwrap();
        // Goals persisted before #7047 predate both fields.
        object.remove("failures");
        object.remove("pauseReason");

        let decoded: Goal<String> = serde_json::from_value(value).unwrap();
        assert_eq!(decoded.failures, 0);
        assert_eq!(decoded.pause_reason, None);
        assert_eq!(decoded.session_id, goal.session_id);
    }

    #[test]
    fn repeated_failures_pause_without_overwriting_checkpoint_and_resume_cleanly() {
        let (mut goal, _) = Repository::prepare_arm(
            "s-fail",
            sample_arm(Uuid::from_u128(20), true),
            Meter::default(),
            None,
            None,
            None,
            ScheduleIndex::default(),
        )
        .unwrap();
        goal.report(Report {
            status: ReportKind::Progress,
            note: "step 1 done, step 2 remaining".into(),
        });

        // 1st ordinary failure keeps Goal active without changing checkpoint note.
        goal.failed(IterationFailure {
            diagnostic: Some("HTTP 400 bad request".into()),
            retry_at: None,
            needs_user: false,
        });
        assert_eq!(goal.status, Status::Active);
        assert_eq!(goal.failures, 1);
        assert_eq!(goal.note, "step 1 done, step 2 remaining");
        assert_eq!(goal.display_note(), "step 1 done, step 2 remaining");

        // 2nd consecutive failure pauses and exposes pause reason via display_note()
        // while keeping the model's checkpoint intact in goal.note.
        goal.failed(IterationFailure {
            diagnostic: Some("HTTP 400 bad request".into()),
            retry_at: None,
            needs_user: false,
        });
        assert_eq!(goal.status, Status::Paused);
        assert_eq!(goal.failures, 2);
        assert_eq!(goal.note, "step 1 done, step 2 remaining");
        assert!(goal.display_note().contains("HTTP 400 bad request"));

        // Late failures on non-Active Goals must not mutate failures or pause_reason.
        goal.failed(IterationFailure {
            diagnostic: Some("late stale failure".into()),
            retry_at: Some(999_999),
            needs_user: false,
        });
        assert_eq!(goal.failures, 2);
        assert!(goal.retry_at.is_none());
        assert!(!goal.display_note().contains("late stale failure"));

        // Resuming clears failures and pause_reason, and reserve() replays the preserved checkpoint.
        goal.control(Control::Resume).unwrap();
        assert_eq!(goal.status, Status::Active);
        assert_eq!(goal.failures, 0);
        assert_eq!(goal.pause_reason, None);
        assert!(goal.reserve().unwrap());
        let Some(Pending::Dispatch { request }) = &goal.pending else {
            panic!("expected dispatched continuation");
        };
        assert!(
            request
                .content
                .text
                .contains("Previous checkpoint: step 1 done, step 2 remaining"),
            "{}",
            request.content.text
        );
        assert!(
            !request.content.text.contains("HTTP 400 bad request"),
            "Goal continuation prompt must not duplicate prior turn failure: {}",
            request.content.text
        );
    }

    #[test]
    fn rate_limit_retry_at_honors_higher_cap_and_needs_user_pauses_immediately() {
        let (mut goal, _) = Repository::prepare_arm(
            "s-rl",
            sample_arm(Uuid::from_u128(21), true),
            Meter::default(),
            None,
            None,
            None,
            ScheduleIndex::default(),
        )
        .unwrap();
        for attempt in 1..RATE_LIMIT_FAILURE_LIMIT {
            goal.failed(IterationFailure {
                diagnostic: Some("429 rate limited".into()),
                retry_at: Some(10_000 + u64::from(attempt)),
                needs_user: false,
            });
            assert_eq!(goal.status, Status::Active);
            assert_eq!(goal.retry_at, Some(10_000 + u64::from(attempt)));
        }
        // A completed iteration resets consecutive failures.
        goal.settled(
            maka_agent_facts::durable::Terminal::Completed,
            Ok(Meter::default()),
        )
        .unwrap();
        assert_eq!(goal.failures, 0);

        // Exhausting RATE_LIMIT_FAILURE_LIMIT pauses the Goal.
        for _ in 0..RATE_LIMIT_FAILURE_LIMIT {
            goal.failed(IterationFailure {
                diagnostic: Some("429 persistent".into()),
                retry_at: Some(20_000),
                needs_user: false,
            });
        }
        assert_eq!(goal.status, Status::Paused);
        assert!(goal.retry_at.is_none());
        assert!(goal.display_note().contains("429 persistent"));

        // needs_user pauses on the very first failure.
        goal.control(Control::Resume).unwrap();
        goal.failed(IterationFailure {
            diagnostic: Some("401 invalid API key".into()),
            retry_at: None,
            needs_user: true,
        });
        assert_eq!(goal.status, Status::Paused);
        assert_eq!(goal.failures, 1);
        assert!(goal.display_note().contains("401 invalid API key"));
    }

    #[test]
    fn next_deadline_is_strictly_after_loaded_at() {
        let mut index = ScheduleIndex::default();
        index
            .sessions
            .insert("at_10".into(), Scheduled::Due { at: 10 });
        index
            .sessions
            .insert("at_20".into(), Scheduled::Due { at: 20 });
        index
            .sessions
            .insert("at_30".into(), Scheduled::Due { at: 30 });
        index.sessions.insert(
            "waiting".into(),
            Scheduled::Waiting {
                run: maka_agent_facts::durable::RunId::new(),
                stop: false,
            },
        );
        index.sessions.insert("ready".into(), Scheduled::Ready);

        assert_eq!(index.next_deadline(9), Some(10));
        assert_eq!(index.next_deadline(19), Some(20));
        // A deadline at `loaded_at` is handled as ready by this tick, so it must
        // not also be scheduled as the next timer.
        assert_eq!(index.next_deadline(20), Some(30));
        assert_eq!(index.next_deadline(30), None);
    }

    #[test]
    fn pause_for_settings_preserves_checkpoint_note_across_resume() {
        let (mut goal, _) = Repository::prepare_arm(
            "s1",
            sample_arm(Uuid::from_u128(13), true),
            Meter::default(),
            None,
            None,
            None,
            ScheduleIndex::default(),
        )
        .unwrap();
        goal.report(Report {
            status: ReportKind::Progress,
            note: "verified schema migration, pending integration check".into(),
        });

        goal.pause_for_settings();
        assert_eq!(goal.status, Status::Paused);
        assert!(goal.authority_blocked);
        assert_eq!(
            goal.note,
            "verified schema migration, pending integration check"
        );
        assert_eq!(
            goal.display_note(),
            maka_agent_facts::i18n::goal::pause_for_settings(Language::EN)
        );

        goal.control(Control::Resume).unwrap();
        assert_eq!(goal.status, Status::Active);
        assert_eq!(
            goal.display_note(),
            "verified schema migration, pending integration check"
        );
    }

    #[derive(Default)]
    struct MemoryStore(std::sync::Mutex<std::collections::BTreeMap<String, Record>>);

    impl Store for MemoryStore {
        fn scan(
            &self,
            query: maka_plugin_core::storage::Scan,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<maka_plugin_core::storage::Page, StoreError>,
                    > + Send
                    + '_,
            >,
        > {
            let entries = self
                .0
                .lock()
                .unwrap()
                .iter()
                .filter(|(key, _)| {
                    key.starts_with(&query.prefix)
                        && query
                            .after
                            .as_deref()
                            .is_none_or(|after| key.as_str() > after)
                })
                .map(|(key, record)| maka_plugin_core::storage::Entry {
                    key: key.clone(),
                    record: record.clone(),
                })
                .collect();
            Box::pin(std::future::ready(Ok(maka_plugin_core::storage::Page {
                entries,
                next_after: None,
            })))
        }

        fn read(
            &self,
            key: String,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<Option<Record>, StoreError>> + Send + '_>,
        > {
            let record = self.0.lock().unwrap().get(&key).cloned();
            Box::pin(std::future::ready(Ok(record)))
        }

        fn batch(
            &self,
            mutations: Vec<Mutation>,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<Vec<Record>, StoreError>> + Send + '_>,
        > {
            let mut records = self.0.lock().unwrap();
            let mut written = Vec::with_capacity(mutations.len());
            for mutation in mutations {
                let next_rev = records
                    .get(&mutation.key)
                    .map_or(1, |record| record.revision + 1);
                let record = Record {
                    revision: next_rev,
                    data: mutation.data,
                };
                records.insert(mutation.key, record.clone());
                written.push(record);
            }
            Box::pin(std::future::ready(Ok(written)))
        }
    }

    fn poll_ready<T>(future: impl std::future::Future<Output = T>) -> T {
        let mut future = std::pin::pin!(future);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        match future.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(value) => value,
            std::task::Poll::Pending => panic!("MemoryStore futures resolve immediately"),
        }
    }

    #[test]
    fn schedule_rebuild_keys_undecodable_records_by_session_id() {
        let store = Arc::new(MemoryStore::default());
        let repo = Repository::<String>::new(store.clone());

        let valid_session = "session-undecodable";
        let valid_key = record_key(valid_session);
        let valid_hash = valid_key.strip_prefix("session/").unwrap();
        let unnamed_key = record_key("session-unnamed");
        let mismatched_owner = "session-key-owner";
        let mismatched_payload = "session-other-owner";

        {
            let mut map = store.0.lock().unwrap();
            map.insert(
                valid_key.clone(),
                Record {
                    revision: 1,
                    data: Data::Present(serde_json::json!({ "sessionId": valid_session })),
                },
            );
            map.insert(
                unnamed_key.clone(),
                Record {
                    revision: 1,
                    data: Data::Present(serde_json::json!({ "unrelated": true })),
                },
            );
            map.insert(
                record_key(mismatched_owner),
                Record {
                    revision: 1,
                    data: Data::Present(serde_json::json!({ "sessionId": mismatched_payload })),
                },
            );
        }

        let index = poll_ready(repo.schedule()).unwrap();
        assert_eq!(index.sessions.len(), 1);
        assert!(matches!(
            index.sessions.get(valid_session),
            Some(Scheduled::Ready)
        ));
        assert!(!index.sessions.contains_key(valid_hash));
        assert!(!index.sessions.contains_key(mismatched_owner));
        assert!(!index.sessions.contains_key(mismatched_payload));

        let persisted: ScheduleIndex = serde_json::from_value(
            store
                .0
                .lock()
                .unwrap()
                .get("schedule")
                .and_then(|record| record.data.value())
                .cloned()
                .expect("rebuilt schedule persisted"),
        )
        .unwrap();
        assert_eq!(persisted.sessions.len(), 1);
        assert!(matches!(
            persisted.sessions.get(valid_session),
            Some(Scheduled::Ready)
        ));
    }
}
