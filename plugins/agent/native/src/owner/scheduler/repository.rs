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
use maka_event_log::{
    StoreError,
    root_store::DataWriter,
    writeback::{Notification, Prepared, Statement},
};
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    ids: Vec<String>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReadyIndex {
    pub pending: std::collections::BTreeSet<String>,
    pub due: BTreeMap<i64, std::collections::BTreeSet<String>>,
}
fn due_at(plan: &Plan) -> Option<i64> {
    if plan.pending.is_some() {
        return plan.task.expires_at;
    }
    if plan.task.status != Status::Active || plan.authorization.is_none() {
        return None;
    }
    plan.task
        .next_fire_at
        .into_iter()
        .chain(plan.task.expires_at)
        .min()
}
impl ReadyIndex {
    pub(super) fn ready_ids(&self, at: i64) -> impl Iterator<Item = &String> {
        // Reconcile pending deliveries first, then admit the oldest deadlines
        // so frequent checks cannot keep taking a newly available script slot.
        self.pending.iter().chain(
            self.due
                .range(..=at)
                .flat_map(|(_, ids)| ids)
                .filter(|id| !self.pending.contains(*id)),
        )
    }
    pub(super) fn next_after(&self, loaded_at: i64) -> Option<i64> {
        // A deadline crossed during loading still needs an immediate next tick.
        self.due
            .range((
                std::ops::Bound::Excluded(loaded_at),
                std::ops::Bound::Unbounded,
            ))
            .next()
            .map(|(at, _)| *at)
    }
    fn update(&mut self, id: &str, old: Option<&Plan>, new: Option<&Plan>) {
        self.pending.remove(id);
        if let Some(at) = old.and_then(due_at)
            && let Some(ids) = self.due.get_mut(&at)
        {
            ids.remove(id);
            if ids.is_empty() {
                self.due.remove(&at);
            }
        }
        if let Some(plan) = new {
            if plan.pending.is_some() {
                self.pending.insert(id.to_owned());
            }
            if let Some(at) = due_at(plan) {
                self.due.entry(at).or_default().insert(id.to_owned());
            }
        }
    }
}
pub(in crate::owner) struct Saved {
    pub revision: u64,
    pub plan: Plan,
}
pub(in crate::owner) struct Catalog {
    pub revision: Option<u64>,
    pub plans: BTreeMap<String, Saved>,
    ids: Vec<String>,
    ready_revision: Option<u64>,
    pub(super) ready: ReadyIndex,
}
fn task_key(id: &str) -> String {
    format!("task:{id}")
}
fn value<T: Serialize>(value: &T) -> Result<Data, String> {
    serde_json::to_value(value)
        .map(Data::Present)
        .map_err(reason)
}
fn schedule_budget(
    record: maka_plugin_core::storage::Record,
    id: &str,
    message_id: &str,
) -> Result<
    (
        super::super::capture_budget::ScheduleBudget,
        Option<FollowupGrant>,
    ),
    String,
> {
    let plan: Plan = serde_json::from_value(
        record
            .data
            .value()
            .cloned()
            .ok_or("scheduler_task_deleted")?,
    )
    .map_err(reason)?;
    plan.validate().map_err(reason)?;
    if plan.task.id != id
        || !matches!(plan.task.status, Status::Active | Status::Paused)
        || plan.task.expires_at.is_some_and(|at| now() as i64 >= at)
    {
        return Err("scheduler_authorization_changed".into());
    }
    let approval = match &plan.authorization {
        Some(Approval::Execution { approval }) => approval.clone(),
        Some(Approval::Discovery { approval, .. }) => BackgroundGrant::Model(approval.clone()),
        _ => return Err("scheduler_execution_unavailable".into()),
    };
    let fire = plan
        .pending
        .as_ref()
        .ok_or("scheduler_original_fire_missing")?;
    if matches!(
        fire.authorization,
        Some(Approval::CancelledDiscovery { .. })
    ) {
        return Err("discovery_cancelled".into());
    }
    let original_message = format!("m_{}", hex::encode(Sha256::digest(fire.id.as_bytes())));
    if original_message != message_id {
        return Err("scheduler_original_fire_changed".into());
    }
    Ok((
        super::super::capture_budget::ScheduleBudget {
            task_id: id.into(),
            message_id: message_id.into(),
            revision: record.revision,
            fire_id: fire.id.clone(),
            expires_at: plan
                .task
                .expires_at
                .map(maka_agent_facts::durable::UnixMillis),
            approval,
        },
        fire.authorization
            .as_ref()
            .and_then(Approval::followup_grant)
            .cloned(),
    ))
}
impl Scheduler {
    pub(in crate::owner) async fn capture_budget(
        &self,
        id: &str,
        message_id: &str,
    ) -> Result<super::super::capture_budget::ScheduleBudget, String> {
        let record = self
            .storage
            .read(task_key(id))
            .await
            .map_err(reason)?
            .ok_or("scheduler_task_missing")?;
        schedule_budget(record, id, message_id).map(|(budget, _)| budget)
    }
    pub(in crate::owner) fn budget_storage(&self) -> Arc<maka_host_runtime::storage::Storage> {
        self.storage.clone()
    }
    pub(in crate::owner) fn budget_in_transaction(
        storage: &maka_host_runtime::storage::Storage,
        connection: &rusqlite::Connection,
        id: &str,
        message_id: &str,
        writer: &maka_event_log::root_store::DataWriter,
    ) -> Result<super::super::capture_budget::ScheduleBudget, maka_event_log::StoreError> {
        let record = storage
            .read_in_transaction(connection, &task_key(id), writer)?
            .ok_or_else(|| {
                maka_event_log::StoreError::InvalidTransition("scheduler_task_missing".into())
            })?;
        let (budget, parent) =
            schedule_budget(record, id, message_id).map_err(StoreError::InvalidTransition)?;
        if let Some(parent) = parent {
            // Admission can race with pausing the parent after the worker was queued.
            let saved = storage
                .read_in_transaction(connection, &task_key(&parent.task_id), writer)?
                .map(|record| decode_saved(record, &parent.task_id))
                .transpose()?
                .flatten();
            if !saved.is_some_and(|saved| parent.is_current(&saved.plan, now() as i64)) {
                return Err(StoreError::InvalidTransition("discovery_cancelled".into()));
            }
        }
        Ok(budget)
    }
    pub(in crate::owner) async fn load(&self) -> Result<Catalog, String> {
        self.load_selected(None).await
    }
    pub(super) async fn load_ready(&self, at: i64) -> Result<Catalog, String> {
        self.load_selected(Some(at)).await
    }
    async fn load_selected(&self, at: Option<i64>) -> Result<Catalog, String> {
        let record = self.storage.read("index".into()).await.map_err(reason)?;
        let revision = record.as_ref().map(|record| record.revision);
        let index: Index = record
            .and_then(|record| record.data.value().cloned())
            .map(serde_json::from_value)
            .transpose()
            .map_err(reason)?
            .unwrap_or(Index { ids: vec![] });
        let saved_ready = self.storage.read("ready".into()).await.map_err(reason)?;
        let ready_revision = saved_ready.as_ref().map(|record| record.revision);
        let ready_value = saved_ready.as_ref().and_then(|record| record.data.value());
        let rebuild = ready_value.is_none();
        let mut ready: ReadyIndex = ready_value
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(reason)?
            .unwrap_or_default();
        let selected: Vec<String> = if let Some(at) = at.filter(|_| !rebuild) {
            ready.ready_ids(at).cloned().collect()
        } else {
            index.ids.clone()
        };
        let mut plans = BTreeMap::new();
        for id in selected {
            let record = self
                .storage
                .read(task_key(&id))
                .await
                .map_err(reason)?
                .ok_or("scheduler_task_missing")?;
            let plan: Plan = serde_json::from_value(
                record
                    .data
                    .value()
                    .cloned()
                    .ok_or("scheduler_task_deleted")?,
            )
            .map_err(reason)?;
            plan.validate().map_err(reason)?;
            if plan.task.id != id {
                return Err("scheduler_catalog_invalid".into());
            }
            if rebuild {
                ready.update(&id, None, Some(&plan));
            }
            plans.insert(
                id,
                Saved {
                    revision: record.revision,
                    plan,
                },
            );
        }
        let mut catalog = Catalog {
            revision,
            plans,
            ids: index.ids,
            ready_revision,
            ready,
        };
        if at.is_some() && rebuild {
            let written = self
                .storage
                .batch(vec![Mutation {
                    key: "ready".into(),
                    expected_revision: catalog.ready_revision,
                    data: value(&catalog.ready)?,
                }])
                .await
                .map_err(reason)?;
            catalog.ready_revision = Some(written[0].revision);
        }
        Ok(catalog)
    }
    pub(in crate::owner) async fn change_basis(&self, id: &str) -> Result<Option<Saved>, String> {
        let record = self.storage.read(task_key(id)).await.map_err(reason)?;
        record
            .map(|record| decode_saved(record, id))
            .transpose()
            .map(Option::flatten)
            .map_err(reason)
    }
    pub(in crate::owner) async fn commit(
        &self,
        catalog: &mut Catalog,
        id: &str,
        plan: Option<Plan>,
        receipt: Option<Mutation>,
    ) -> Result<(), String> {
        let delta = CountDelta {
            old: PlanCountContribution::of(catalog.plans.get(id).map(|saved| &saved.plan)),
            new: PlanCountContribution::of(plan.as_ref()),
        };
        let (mut mutations, ids, ready) = prepare_commit(catalog, id, plan.as_ref())?;
        if let Some(receipt) = receipt {
            mutations.push(receipt);
        }
        let written = self.storage.batch(mutations).await.map_err(reason)?;
        catalog.revision = Some(written[0].revision);
        catalog.ids = ids;
        catalog.ready_revision = Some(written[2].revision);
        catalog.ready = ready;
        self.update_session_counts_delta(written[0].revision, delta);
        self.changed.send_replace(written[0].revision);
        if let Some(plan) = plan {
            catalog.plans.insert(
                id.into(),
                Saved {
                    revision: written[1].revision,
                    plan,
                },
            );
        } else {
            catalog.plans.remove(id);
        }
        Ok(())
    }
}
fn prepare_commit(
    catalog: &Catalog,
    id: &str,
    plan: Option<&Plan>,
) -> Result<(Vec<Mutation>, Vec<String>, ReadyIndex), String> {
    if let Some(plan) = plan {
        plan.validate().map_err(reason)?;
    }
    let mut ids = catalog
        .ids
        .iter()
        .cloned()
        .collect::<std::collections::BTreeSet<_>>();
    if plan.is_some() {
        ids.insert(id.into());
    } else {
        ids.remove(id);
    }
    let expected = catalog.plans.get(id).map(|saved| saved.revision);
    let mut ready = catalog.ready.clone();
    ready.update(id, catalog.plans.get(id).map(|saved| &saved.plan), plan);
    let ids: Vec<_> = ids.into_iter().collect();
    let mut mutations = vec![
        Mutation {
            key: "index".into(),
            expected_revision: catalog.revision,
            data: value(&Index { ids: ids.clone() })?,
        },
        Mutation {
            key: task_key(id),
            expected_revision: expected,
            data: plan.map(value).transpose()?.unwrap_or(Data::Deleted),
        },
    ];
    mutations.push(Mutation {
        key: "ready".into(),
        expected_revision: catalog.ready_revision,
        data: value(&ready)?,
    });

    Ok((mutations, ids, ready))
}

fn decode_saved(
    record: maka_plugin_core::storage::Record,
    id: &str,
) -> Result<Option<Saved>, StoreError> {
    let Some(value) = record.data.value() else {
        return Ok(None);
    };
    let plan: Plan = serde_json::from_value(value.clone())?;
    plan.validate()
        .map_err(|error| StoreError::InvalidTransition(reason(error)))?;
    if plan.task.id != id {
        return Err(StoreError::InvalidTransition(
            "scheduler_catalog_invalid".into(),
        ));
    }
    Ok(Some(Saved {
        revision: record.revision,
        plan,
    }))
}

pub(super) struct ScheduleMutation {
    pub(super) scheduler: Arc<Scheduler>,
    pub(super) gate: Arc<tokio::sync::OwnedMutexGuard<()>>,
    pub(super) writer: DataWriter,
    pub(super) input: ScheduleChange,
    pub(super) id: String,
    pub(super) approval: Result<Option<PreparedBackgroundGrant>, String>,
}
impl ScheduleMutation {
    fn read(
        &self,
        connection: &rusqlite::Connection,
        id: &str,
    ) -> Result<Option<Saved>, StoreError> {
        self.scheduler
            .storage
            .read_in_transaction(connection, &task_key(id), &self.writer)?
            .map(|record| decode_saved(record, id))
            .transpose()
            .map(Option::flatten)
    }
    fn catalog(
        &self,
        connection: &rusqlite::Connection,
        saved: Option<Saved>,
    ) -> Result<Catalog, StoreError> {
        let record =
            self.scheduler
                .storage
                .read_in_transaction(connection, "index", &self.writer)?;
        let revision = record.as_ref().map(|record| record.revision);
        let index: Index = record
            .and_then(|record| record.data.value().cloned())
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or(Index { ids: vec![] });
        let record =
            self.scheduler
                .storage
                .read_in_transaction(connection, "ready", &self.writer)?;
        let ready_revision = record.as_ref().map(|record| record.revision);
        let mut plans = BTreeMap::new();
        if let Some(saved) = saved {
            plans.insert(self.id.clone(), saved);
        }
        let ready = if let Some(value) = record.as_ref().and_then(|record| record.data.value()) {
            serde_json::from_value(value.clone())?
        } else {
            let mut ready = ReadyIndex::default();
            for id in &index.ids {
                if !plans.contains_key(id) {
                    let saved = self.read(connection, id)?.ok_or_else(|| {
                        StoreError::InvalidTransition("scheduler_task_missing".into())
                    })?;
                    plans.insert(id.clone(), saved);
                }
                ready.update(id, None, plans.get(id).map(|saved| &saved.plan));
            }
            ready
        };
        Ok(Catalog {
            revision,
            plans,
            ids: index.ids,
            ready_revision,
            ready,
        })
    }
    fn apply(
        &self,
        connection: &rusqlite::Connection,
        saved: Option<Saved>,
    ) -> Result<(ScheduleResult, Vec<Mutation>, CountDelta), StoreError> {
        let actual = saved.as_ref().map(|saved| saved.plan.edit_revision);
        if expected_revision(&self.input) != actual {
            return Ok((
                ScheduleResult::Conflict { actual },
                vec![],
                CountDelta::default(),
            ));
        }
        let rejected = |reason: String| {
            (
                ScheduleResult::Rejected { reason },
                vec![],
                CountDelta::default(),
            )
        };
        let mut plan = match schedule_candidate(&self.id, &self.input, saved.as_ref(), now() as i64)
        {
            Ok(plan) => plan,
            Err(error) => return Ok(rejected(error)),
        };
        if needs_approval(&self.input) {
            let approval = match &self.approval {
                Ok(Some(approval)) => approval,
                Err(error) => return Ok(rejected(error.clone())),
                Ok(None) => return Ok(rejected("scheduler_authorization_changed".into())),
            };
            let Some(plan) = plan.as_mut() else {
                return Err(StoreError::InvalidTransition(
                    "scheduler_approval_missing".into(),
                ));
            };
            if plan.task.effect != approval.effect {
                return Ok(rejected("scheduler_authorization_changed".into()));
            }
            if let Some(metadata) = &approval.metadata {
                match metadata.validate(connection) {
                    Ok(()) => {}
                    Err(
                        StoreError::SessionRevisionConflict { .. }
                        | StoreError::SessionNotFound
                        | StoreError::SessionRetired,
                    ) => return Ok(rejected("scheduler_authorization_changed".into())),
                    Err(error) => return Err(error),
                }
            }
            plan.authorization = Some(approval.authorization.clone());
        }
        let revision = actual.unwrap_or(0) + 1;
        if let Some(plan) = &mut plan {
            plan.edit_revision = revision;
        }
        let delta = CountDelta {
            old: PlanCountContribution::of(saved.as_ref().map(|saved| &saved.plan)),
            new: PlanCountContribution::of(plan.as_ref()),
        };
        let catalog = self.catalog(connection, saved)?;
        let (mutations, _, _) = prepare_commit(&catalog, &self.id, plan.as_ref())
            .map_err(StoreError::InvalidTransition)?;
        Ok((
            ScheduleResult::Committed {
                task_id: self.id.clone(),
                revision,
            },
            mutations,
            delta,
        ))
    }
    fn execute_clear_finished(
        &self,
        connection: &rusqlite::Connection,
        session_id: Option<&str>,
    ) -> Result<Prepared<ScheduleCompletion>, StoreError> {
        let index_record =
            self.scheduler
                .storage
                .read_in_transaction(connection, "index", &self.writer)?;
        let index_revision = index_record.as_ref().map(|record| record.revision);
        let index: Index = index_record
            .and_then(|record| record.data.value().cloned())
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or(Index { ids: vec![] });
        let ready_record =
            self.scheduler
                .storage
                .read_in_transaction(connection, "ready", &self.writer)?;
        let ready_revision = ready_record.as_ref().map(|record| record.revision);
        let mut ready =
            if let Some(value) = ready_record.as_ref().and_then(|record| record.data.value()) {
                serde_json::from_value::<ReadyIndex>(value.clone())?
            } else {
                let mut rebuilt = ReadyIndex::default();
                for id in &index.ids {
                    if let Some(saved) = self.read(connection, id)? {
                        rebuilt.update(id, None, Some(&saved.plan));
                    }
                }
                rebuilt
            };

        let mut remaining = Vec::with_capacity(index.ids.len());
        let mut deleted = Vec::new();
        for id in &index.ids {
            let Some(saved) = self.read(connection, id)? else {
                continue;
            };
            let is_discovery = matches!(saved.plan.task.effect, ScheduledEffect::Discovery { .. });
            let is_finished = matches!(saved.plan.task.status, Status::Completed | Status::Expired);
            let matches_session = session_id
                .is_none_or(|target| saved.plan.task.effect.target().session_id == target);
            if !is_discovery && is_finished && saved.plan.pending.is_none() && matches_session {
                ready.update(id, Some(&saved.plan), None);
                deleted.push((id.clone(), saved.revision));
            } else {
                remaining.push(id.clone());
            }
        }

        if deleted.is_empty() {
            return Ok(Prepared {
                value: ScheduleCompletion {
                    result: ScheduleResult::Cleared {
                        count: 0,
                        revision: index_revision.unwrap_or(0),
                    },
                    scheduler: self.scheduler.clone(),
                    index_revision: None,
                    delta: CountDelta::default(),
                },
                changed: false,
                notification: Notification::NONE,
            });
        }

        let count = deleted.len() as u32;
        let mut mutations = Vec::with_capacity(deleted.len() + 2);
        mutations.push(Mutation {
            key: "index".into(),
            expected_revision: index_revision,
            data: value(&Index { ids: remaining }).map_err(StoreError::InvalidTransition)?,
        });
        for (id, revision) in deleted {
            mutations.push(Mutation {
                key: task_key(&id),
                expected_revision: Some(revision),
                data: Data::Deleted,
            });
        }
        mutations.push(Mutation {
            key: "ready".into(),
            expected_revision: ready_revision,
            data: value(&ready).map_err(StoreError::InvalidTransition)?,
        });

        let prepared = self
            .scheduler
            .storage
            .prepare_statement(mutations, &self.writer)?
            .execute(connection)?;
        let revision = prepared.value[0].revision;
        Ok(Prepared {
            value: ScheduleCompletion {
                result: ScheduleResult::Cleared { count, revision },
                scheduler: self.scheduler.clone(),
                index_revision: Some(revision),
                // ClearFinished only deletes Completed/Expired tasks, which contribute 0 to active/paused/errored.
                delta: CountDelta::default(),
            },
            changed: prepared.changed,
            notification: prepared.notification,
        })
    }
}
#[derive(Serialize)]
#[serde(transparent)]
pub(super) struct ScheduleCompletion {
    result: ScheduleResult,
    #[serde(skip)]
    scheduler: Arc<Scheduler>,
    #[serde(skip)]
    index_revision: Option<u64>,
    #[serde(skip)]
    delta: CountDelta,
}
impl Statement for ScheduleMutation {
    type Value = ScheduleCompletion;
    type Output = ScheduleResult;
    fn retain(&self) -> Vec<Arc<dyn std::marker::Send + Sync>> {
        vec![self.gate.clone()]
    }
    fn execute(
        &self,
        connection: &rusqlite::Connection,
    ) -> Result<Prepared<ScheduleCompletion>, StoreError> {
        if let ScheduleChange::ClearFinished { session_id } = &self.input {
            return self.execute_clear_finished(connection, session_id.as_deref());
        }
        let saved = self.read(connection, &self.id)?;
        let (result, mutations, delta) = self.apply(connection, saved)?;
        let (changed, notification, index_revision) = if mutations.is_empty() {
            (false, Notification::NONE, None)
        } else {
            let prepared = self
                .scheduler
                .storage
                .prepare_statement(mutations, &self.writer)?
                .execute(connection)?;
            (
                prepared.changed,
                prepared.notification,
                Some(prepared.value[0].revision),
            )
        };
        Ok(Prepared {
            value: ScheduleCompletion {
                result,
                scheduler: self.scheduler.clone(),
                index_revision,
                delta,
            },
            changed,
            notification,
        })
    }
    fn committed(value: ScheduleCompletion) -> ScheduleResult {
        if let Some(revision) = value.index_revision {
            value
                .scheduler
                .update_session_counts_delta(revision, value.delta);
            value.scheduler.changed.send_replace(revision);
            value.scheduler.wake.notify_one();
        }
        value.result
    }
    fn isolated_rejection(error: &StoreError) -> bool {
        matches!(
            error.underlying(),
            StoreError::StatementRejected { .. }
                | StoreError::RevisionConflict { .. }
                | StoreError::InvalidTransition(_)
                | StoreError::SessionNotFound
                | StoreError::EventConflict
        )
    }
}
impl Saved {
    pub fn summary(&self) -> ScheduledSummary {
        let target = self.plan.task.effect.target();
        ScheduledSummary {
            id: self.plan.task.id.clone(),
            revision: self.plan.edit_revision,
            title: self.plan.task.title.clone(),
            session_id: target.session_id.clone(),
            session_title: None,
            workspace_path: target.workspace.path.clone(),
            schedule: ScheduleSummary::from(&self.plan.task.schedule),
            timezone: self.plan.timezone.clone(),
            starts_new_session: matches!(self.plan.task.effect, ScheduledEffect::AgentRun { .. }),
            script: matches!(self.plan.task.schedule, TaskSchedule::Script { .. }),
            approved: self.plan.authorization.is_some(),
            status: self.plan.task.status,
            background_followup: matches!(self.plan.task.created_by, Creator::Agent { .. })
                && matches!(self.plan.task.schedule, TaskSchedule::Once { .. })
                && matches!(self.plan.task.effect, ScheduledEffect::Discovery { .. })
                && (self.plan.authorization.is_some()
                    || matches!(self.plan.task.status, Status::Completed | Status::Expired)),
            next_fire_at: self.plan.task.next_fire_at,
            last_fire_at: self.plan.task.last_fire_at,
            last_outcome: self.plan.task.runs.first().map(|run| run.outcome),
            fire_count: self.plan.task.fire_count,
            created_at: self.plan.task.created_at,
            updated_at: self.plan.task.updated_at,
            pending_fire: self.plan.pending.as_ref().map(|fire| fire.id.clone()),
            last_error: self.plan.task.last_error.clone(),
        }
    }
    pub fn detail(&self) -> ScheduledDetail {
        ScheduledDetail {
            investigation: None,
            revision: self.plan.edit_revision,
            task: self.plan.task.clone(),
            timezone: self.plan.timezone.clone(),
            misfire: self.plan.misfire,
            approved: self.plan.authorization.is_some(),
            pending_fire: self.plan.pending.as_ref().map(|fire| fire.id.clone()),
        }
    }
}

#[cfg(test)]
mod wake_tests {
    use super::*;

    #[test]
    fn a_waiting_deadline_precedes_a_faster_tasks_next_check() {
        let ready = ReadyIndex {
            pending: ["pending".into()].into(),
            due: BTreeMap::from([
                (1000, ["z-waiting".into()].into()),
                (1500, ["pending".into(), "a-rearmed".into()].into()),
                (2000, ["future".into()].into()),
            ]),
        };
        assert_eq!(
            ready
                .ready_ids(1500)
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["pending", "z-waiting", "a-rearmed"]
        );
    }

    #[test]
    fn deadline_crossed_during_loading_remains_the_next_wake() {
        let ready = ReadyIndex {
            due: BTreeMap::from([(1_001, std::collections::BTreeSet::from(["task".into()]))]),
            ..Default::default()
        };
        let loaded_at = 1_000;
        assert!(ready.due.range(..=loaded_at).next().is_none());
        let finished_at = 1_002;
        let wake = ready.next_after(loaded_at).unwrap();
        assert!(
            wake <= finished_at,
            "an unprocessed due task must wake immediately"
        );
        assert_eq!(
            ready.next_after(1_001),
            None,
            "do not spin on an already processed deadline"
        );
    }

    fn test_target(session_id: &str) -> ScheduledTarget {
        ScheduledTarget {
            session_id: session_id.into(),
            workspace: Workspace {
                worktree: None,
                project_id: None,
                path: "/tmp/maka-test".into(),
            },
            permissions: WorkspacePermissions {
                access: WorkspaceAccess::WorkspaceWrite,
                request_permissions: false,
            },
            boundary_revision: 1,
            binding: maka_sandbox::workspace::BindingStamp {
                id: uuid::Uuid::from_u128(1),
                permission_epoch: 1,
            },
        }
    }

    fn test_plan(id: &str, session_id: &str, discovery: bool, status: Status) -> Plan {
        let model = ModelSelection {
            connection_id: "default".into(),
            model_id: "test".into(),
            service_tier: None,
        };
        let effect = if discovery {
            ScheduledEffect::Discovery {
                target: test_target(session_id),
                model,
                thinking_level: None,
                worker_tools: DiscoveryWorkerTools::ReadOnly,
                selected_tools: None,
            }
        } else {
            ScheduledEffect::Session {
                delivery: AutomationDelivery::Steering,
                target: test_target(session_id),
                model,
                thinking_level: None,
            }
        };
        let mut plan = Plan::create(
            id.into(),
            maka_scheduler::task::Create {
                title: id.into(),
                intent_body: "check".into(),
                schedule: TaskSchedule::Once { run_at: 2_000 },
                effect,
                max_fires: None,
                expires_at: None,
            },
            Creator::User,
            "UTC".into(),
            1_000,
        )
        .unwrap();
        plan.task.status = status;
        if matches!(status, Status::Completed | Status::Expired) {
            plan.task.next_fire_at = None;
        }
        plan
    }

    #[tokio::test]
    async fn clear_finished_atomically_deletes_only_eligible_terminal_automations() {
        let temp = tempfile::tempdir().unwrap();
        let root = maka_event_log::root::RootOwner::create(
            &temp.path().join("root"),
            &maka_event_log::root::RootNamespaces {
                ownership: temp.path().join("owners"),
                control: temp.path().join("control"),
            },
        )
        .unwrap();
        let store = Arc::new(
            RootStore::open(Arc::new(root), maka_event_log::ROOT_MIGRATIONS)
                .await
                .unwrap(),
        );
        let scheduler = Arc::new(Scheduler::new(store.clone(), "clear-test/".into()));
        let mut catalog = scheduler.load().await.unwrap();

        let active = test_plan("active", "s1", false, Status::Active);
        let paused = test_plan("paused", "s1", false, Status::Paused);
        let completed_s1 = test_plan("completed-s1", "s1", false, Status::Completed);
        let expired_s1 = test_plan("expired-s1", "s1", false, Status::Expired);
        let completed_s2 = test_plan("completed-s2", "s2", false, Status::Completed);
        let completed_discovery = test_plan("discovery-done", "s1", true, Status::Completed);
        let mut pending_done = test_plan("pending-done", "s1", false, Status::Active);
        pending_done.claim(2_000).unwrap();
        pending_done.task.status = Status::Completed;

        for plan in [
            active,
            paused,
            completed_s1,
            expired_s1,
            completed_s2,
            completed_discovery,
            pending_done,
        ] {
            let id = plan.task.id.clone();
            scheduler
                .commit(&mut catalog, &id, Some(plan), None)
                .await
                .unwrap();
        }

        let run_clear = |session_id: Option<String>| {
            let store = store.clone();
            let scheduler = scheduler.clone();
            async move {
                let writer = store.data_writer().unwrap();
                let gate = Arc::new(scheduler.gate.clone().lock_owned().await);
                writer
                    .write(ScheduleMutation {
                        scheduler,
                        gate,
                        writer: writer.clone(),
                        input: ScheduleChange::ClearFinished { session_id },
                        id: String::new(),
                        approval: Ok(None),
                    })
                    .await
                    .unwrap()
            }
        };

        // Scoped clear for s1 removes only completed-s1 & expired-s1.
        let first = run_clear(Some("s1".into())).await;
        assert!(matches!(first, ScheduleResult::Cleared { count: 2, .. }));

        let after_s1 = scheduler.load().await.unwrap();
        assert!(!after_s1.plans.contains_key("completed-s1"));
        assert!(!after_s1.plans.contains_key("expired-s1"));
        assert!(after_s1.plans.contains_key("active"));
        assert!(after_s1.plans.contains_key("paused"));
        assert!(after_s1.plans.contains_key("pending-done"));
        assert!(after_s1.plans.contains_key("discovery-done"));
        assert!(after_s1.plans.contains_key("completed-s2"));

        // Global clear removes remaining completed-s2.
        let second = run_clear(None).await;
        assert!(matches!(second, ScheduleResult::Cleared { count: 1, .. }));

        // Repeating clear is a clean no-op with count 0.
        let third = run_clear(None).await;
        assert!(matches!(third, ScheduleResult::Cleared { count: 0, .. }));
    }

    #[test]
    fn list_ordering_places_urgent_then_active_then_paused_then_finished() {
        let mut errored = test_plan("errored", "s1", false, Status::Active);
        errored.task.last_error = Some("failed".into());
        errored.task.updated_at = 5_000;

        let mut active_later = test_plan("active-later", "s1", false, Status::Active);
        active_later.task.next_fire_at = Some(9_000);

        let mut active_sooner = test_plan("active-sooner", "s1", false, Status::Active);
        active_sooner.task.next_fire_at = Some(3_000);

        let mut paused = test_plan("paused", "s1", false, Status::Paused);
        paused.task.updated_at = 4_000;

        let mut finished_old = test_plan("finished-old", "s1", false, Status::Completed);
        finished_old.task.last_fire_at = Some(1_000);

        let mut finished_new = test_plan("finished-new", "s1", false, Status::Expired);
        finished_new.task.updated_at = 8_000;

        let mut items = [
            finished_old,
            paused,
            active_later,
            finished_new,
            active_sooner,
            errored,
        ]
        .map(|plan| Saved { revision: 1, plan });
        items.sort_by(compare_list_entries);
        let ordered: Vec<&str> = items.iter().map(|s| s.plan.task.id.as_str()).collect();
        assert_eq!(
            ordered,
            vec![
                "errored",
                "active-sooner",
                "active-later",
                "paused",
                "finished-new",
                "finished-old",
            ]
        );
    }

    #[tokio::test]
    async fn session_count_cache_tracks_more_than_50_tasks_and_updates_incrementally() {
        let temp = tempfile::tempdir().unwrap();
        let root = maka_event_log::root::RootOwner::create(
            &temp.path().join("root"),
            &maka_event_log::root::RootNamespaces {
                ownership: temp.path().join("owners"),
                control: temp.path().join("control"),
            },
        )
        .unwrap();
        let store = Arc::new(
            RootStore::open(Arc::new(root), maka_event_log::ROOT_MIGRATIONS)
                .await
                .unwrap(),
        );
        let scheduler = Arc::new(Scheduler::new(store.clone(), "sched-count/".into()));
        let mut catalog = scheduler.load().await.unwrap();

        for i in 0..50 {
            let mut plan = test_plan(&format!("act-{i:02}"), "s1", false, Status::Active);
            if i == 0 {
                plan.task.last_error = Some("boom".into());
            }
            let id = plan.task.id.clone();
            scheduler
                .commit(&mut catalog, &id, Some(plan), None)
                .await
                .unwrap();
        }
        for i in 0..2 {
            let plan = test_plan(&format!("pau-{i}"), "s1", false, Status::Paused);
            let id = plan.task.id.clone();
            scheduler
                .commit(&mut catalog, &id, Some(plan), None)
                .await
                .unwrap();
        }
        for i in 0..3 {
            let plan = test_plan(&format!("done-{i}"), "s1", false, Status::Completed);
            let id = plan.task.id.clone();
            scheduler
                .commit(&mut catalog, &id, Some(plan), None)
                .await
                .unwrap();
        }
        let disc = test_plan("disc-s1", "s1", true, Status::Active);
        scheduler
            .commit(&mut catalog, "disc-s1", Some(disc), None)
            .await
            .unwrap();

        let mut loaded = scheduler.load().await.unwrap();
        let (rev, by_session) = scheduler.store_session_counts(&loaded);
        assert!(rev > 0);
        let stats = by_session.get("s1").copied().unwrap();
        assert_eq!(stats.active, 50);
        assert_eq!(stats.paused, 2);
        assert_eq!(stats.errored, 1);
        assert!(stats.has_error());
        assert_eq!(scheduler.lookup_session_count("s1"), Some((rev, stats)));

        // Script condition check clearing last_error updates cache incrementally without invalidating.
        let mut fixed = loaded.plans.get("act-00").unwrap().plan.clone();
        fixed.task.last_error = None;
        scheduler
            .commit(&mut loaded, "act-00", Some(fixed), None)
            .await
            .unwrap();
        let (rev2, stats2) = scheduler
            .lookup_session_count("s1")
            .expect("cache must stay warm after incremental commit");
        assert!(rev2 > rev);
        assert_eq!(stats2.active, 50);
        assert_eq!(stats2.paused, 2);
        assert_eq!(stats2.errored, 0);
        assert!(!stats2.has_error());

        // ClearFinished only removes terminal tasks and keeps cache warm at the new revision.
        let writer = store.data_writer().unwrap();
        let gate = Arc::new(scheduler.gate.clone().lock_owned().await);
        let res = writer
            .write(ScheduleMutation {
                scheduler: scheduler.clone(),
                gate,
                writer: writer.clone(),
                input: ScheduleChange::ClearFinished {
                    session_id: Some("s1".into()),
                },
                id: String::new(),
                approval: Ok(None),
            })
            .await
            .unwrap();
        assert!(matches!(res, ScheduleResult::Cleared { count: 3, .. }));
        let (rev3, stats3) = scheduler
            .lookup_session_count("s1")
            .expect("cache must stay warm after ClearFinished");
        assert!(rev3 > rev2);
        assert_eq!(stats3, stats2);
    }
}
