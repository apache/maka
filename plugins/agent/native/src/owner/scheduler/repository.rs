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
#[derive(Clone)]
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
        self.apply_commit_records(catalog, id, plan, written, ids, ready, delta);
        Ok(())
    }

    pub(super) async fn commit_delete_with_retract(
        self: &Arc<Self>,
        store: &Arc<RootStore>,
        prefix: &str,
        catalog: &mut Catalog,
        id: &str,
        fire: maka_scheduler::plan::Fire<ScheduledEffect, Approval>,
        receipt: Option<Mutation>,
    ) -> Result<(), String> {
        let delta = CountDelta {
            old: PlanCountContribution::of(catalog.plans.get(id).map(|saved| &saved.plan)),
            new: None,
        };
        let (mut mutations, ids, ready) = prepare_commit(catalog, id, None)?;
        if let Some(receipt) = receipt {
            mutations.push(receipt);
        }
        let writer = store.data_writer().map_err(reason)?;
        let statement = AgentDeleteStatement {
            scheduler: self.clone(),
            writer: writer.clone(),
            prefix: prefix.to_owned(),
            fire,
            mutations,
        };
        let written = writer.write(statement).await.map_err(reason)?;
        self.apply_commit_records(catalog, id, None, written, ids, ready, delta);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_commit_records(
        &self,
        catalog: &mut Catalog,
        id: &str,
        plan: Option<Plan>,
        written: Vec<maka_plugin_core::storage::Record>,
        ids: Vec<String>,
        ready: ReadyIndex,
        delta: CountDelta,
    ) {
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

struct AgentDeleteStatement {
    scheduler: Arc<Scheduler>,
    writer: DataWriter,
    prefix: String,
    fire: maka_scheduler::plan::Fire<ScheduledEffect, Approval>,
    mutations: Vec<Mutation>,
}

struct AgentDeleteCompletion {
    scheduler: Arc<Scheduler>,
    written: Vec<maka_plugin_core::storage::Record>,
    wake_queue: bool,
}

impl Statement for AgentDeleteStatement {
    type Value = AgentDeleteCompletion;
    type Output = Vec<maka_plugin_core::storage::Record>;

    fn execute(
        &self,
        connection: &rusqlite::Connection,
    ) -> Result<Prepared<AgentDeleteCompletion>, StoreError> {
        let (session_id, identity, message_id) =
            dispatch::fire_delivery_target(&self.prefix, &self.fire);
        let retracted = maka_agent_state::queue::retract_pending_in_transaction(
            connection,
            &session_id,
            &message_id,
            maka_agent_state::queue::RequestId(identity),
            maka_agent_facts::durable::UnixMillis(now() as i64),
        )?;
        let prepared = self
            .scheduler
            .storage
            .prepare_statement(self.mutations.clone(), &self.writer)?
            .execute(connection)?;
        let (changed, notification) = if retracted {
            (
                true,
                prepared
                    .notification
                    .with_topic(maka_event_log::CommitTopic::Queue)
                    .with_sessions([session_id]),
            )
        } else {
            (prepared.changed, prepared.notification)
        };
        Ok(Prepared {
            value: AgentDeleteCompletion {
                scheduler: self.scheduler.clone(),
                written: prepared.value,
                wake_queue: retracted,
            },
            changed,
            notification,
        })
    }

    fn committed(value: AgentDeleteCompletion) -> Vec<maka_plugin_core::storage::Record> {
        if value.wake_queue
            && let Some(owner) = value.scheduler.link.get().and_then(Weak::upgrade)
        {
            owner.wake_notify.notify_one();
        }
        value.written
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        ScheduleMutation::isolated_rejection(error)
    }
}

pub(super) struct ScheduleMutation {
    pub(super) scheduler: Arc<Scheduler>,
    pub(super) prefix: String,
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
    ) -> Result<(ScheduleResult, Vec<Mutation>, CountDelta, Option<String>), StoreError> {
        let actual = saved.as_ref().map(|saved| saved.plan.edit_revision);
        if expected_revision(&self.input) != actual {
            return Ok((
                ScheduleResult::Conflict { actual },
                vec![],
                CountDelta::default(),
                None,
            ));
        }
        let rejected = |reason: String| {
            (
                ScheduleResult::Rejected { reason },
                vec![],
                CountDelta::default(),
                None,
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
        let mut retracted_session = None;
        if matches!(self.input, ScheduleChange::Delete { .. })
            && let Some(fire) = saved.as_ref().and_then(|saved| saved.plan.pending.as_ref())
        {
            let (session_id, identity, message_id) =
                dispatch::fire_delivery_target(&self.prefix, fire);
            if maka_agent_state::queue::retract_pending_in_transaction(
                connection,
                &session_id,
                &message_id,
                maka_agent_state::queue::RequestId(identity),
                maka_agent_facts::durable::UnixMillis(now() as i64),
            )? {
                retracted_session = Some(session_id);
            }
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
            retracted_session,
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
            let matches_session = match session_id {
                Some(target) => saved.plan.task.effect.session_id() == Some(target),
                None => !saved.plan.task.effect.is_room_message(),
            };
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
                    wake_queue: false,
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
                wake_queue: false,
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
    #[serde(skip)]
    wake_queue: bool,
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
        let (result, mutations, delta, retracted_session) = self.apply(connection, saved)?;
        let (mut changed, mut notification, index_revision) = if mutations.is_empty() {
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
        let wake_queue = if let Some(session_id) = retracted_session {
            changed = true;
            notification = notification
                .with_topic(maka_event_log::CommitTopic::Queue)
                .with_sessions([session_id]);
            true
        } else {
            false
        };
        Ok(Prepared {
            value: ScheduleCompletion {
                result,
                scheduler: self.scheduler.clone(),
                index_revision,
                delta,
                wake_queue,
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
        if value.wake_queue
            && let Some(owner) = value.scheduler.link.get().and_then(Weak::upgrade)
        {
            owner.wake_notify.notify_one();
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
pub(in crate::owner) struct RoomLifecycleSync {
    scheduler: Arc<Scheduler>,
    revision: u64,
    deltas: Vec<CountDelta>,
}
impl RoomLifecycleSync {
    pub(in crate::owner) fn commit(self) {
        for delta in self.deltas {
            self.scheduler
                .update_session_counts_delta(self.revision, delta);
        }
        self.scheduler.changed.send_replace(self.revision);
        self.scheduler.wake.notify_one();
    }
}
pub(in crate::owner) fn room_lifecycle_sync(
    scheduler: &Arc<Scheduler>,
    writer: &DataWriter,
    connection: &rusqlite::Connection,
    room_id: &str,
    lifecycle: super::RoomScheduleLifecycle,
) -> Result<Option<Prepared<RoomLifecycleSync>>, StoreError> {
    let index_record = scheduler
        .storage
        .read_in_transaction(connection, "index", writer)?;
    let index_revision = index_record.as_ref().map(|record| record.revision);
    let index: Index = index_record
        .and_then(|record| record.data.value().cloned())
        .map(serde_json::from_value)
        .transpose()?
        .unwrap_or(Index { ids: vec![] });
    let ready_record = scheduler
        .storage
        .read_in_transaction(connection, "ready", writer)?;
    let ready_revision = ready_record.as_ref().map(|record| record.revision);
    let mut ready =
        if let Some(value) = ready_record.as_ref().and_then(|record| record.data.value()) {
            serde_json::from_value::<ReadyIndex>(value.clone())?
        } else {
            ReadyIndex::default()
        };
    let mut remaining = Vec::with_capacity(index.ids.len());
    let mut mutations = Vec::new();
    let mut deltas = Vec::new();
    for id in &index.ids {
        let Some(record) =
            scheduler
                .storage
                .read_in_transaction(connection, &task_key(id), writer)?
        else {
            remaining.push(id.clone());
            continue;
        };
        let Some(saved) = decode_saved(record, id)? else {
            remaining.push(id.clone());
            continue;
        };
        if !matches!(
            &saved.plan.task.effect,
            ScheduledEffect::RoomMessage { room_id: target, .. } if target == room_id
        ) {
            remaining.push(id.clone());
            continue;
        }
        let next = match lifecycle {
            super::RoomScheduleLifecycle::Removed => None,
            super::RoomScheduleLifecycle::Archived if saved.plan.task.status == Status::Active => {
                let mut paused = saved.plan.pause(now() as i64);
                paused.pause_source = Some(PauseSource::Archived);
                Some(paused)
            }
            super::RoomScheduleLifecycle::Archived => {
                remaining.push(id.clone());
                continue;
            }
        };
        if next.is_some() {
            remaining.push(id.clone());
        }
        ready.update(id, Some(&saved.plan), next.as_ref());
        deltas.push(CountDelta {
            old: PlanCountContribution::of(Some(&saved.plan)),
            new: PlanCountContribution::of(next.as_ref()),
        });
        let data = next
            .as_ref()
            .map(value)
            .transpose()
            .map_err(StoreError::InvalidTransition)?
            .unwrap_or(Data::Deleted);
        mutations.push(Mutation {
            key: task_key(id),
            expected_revision: Some(saved.revision),
            data,
        });
    }
    if mutations.is_empty() {
        return Ok(None);
    }
    mutations.insert(
        0,
        Mutation {
            key: "index".into(),
            expected_revision: index_revision,
            data: value(&Index { ids: remaining }).map_err(StoreError::InvalidTransition)?,
        },
    );
    mutations.push(Mutation {
        key: "ready".into(),
        expected_revision: ready_revision,
        data: value(&ready).map_err(StoreError::InvalidTransition)?,
    });
    let prepared = scheduler
        .storage
        .prepare_statement(mutations, writer)?
        .execute(connection)?;
    let revision = prepared.value[0].revision;
    Ok(Some(Prepared {
        value: RoomLifecycleSync {
            scheduler: scheduler.clone(),
            revision,
            deltas,
        },
        changed: prepared.changed,
        notification: prepared.notification,
    }))
}

impl Saved {
    pub fn summary(&self) -> ScheduledSummary {
        let room = self.plan.task.effect.is_room_message();
        let session_id = self
            .plan
            .task
            .effect
            .session_id()
            .expect("scheduled effect has a session or room id")
            .to_owned();
        let workspace_path = self
            .plan
            .task
            .effect
            .target()
            .map(|target| target.workspace.path.clone())
            .unwrap_or_default();
        ScheduledSummary {
            id: self.plan.task.id.clone(),
            revision: self.plan.edit_revision,
            title: self.plan.task.title.clone(),
            session_id,
            room,
            session_title: None,
            home_room_title: None,
            home_room_session_id: None,
            workspace_path,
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
            script_state: self
                .plan
                .script_state()
                .and_then(|raw| serde_json::from_str(raw).ok()),
            last_dedupe_key: self.plan.last_dedupe_key().map(str::to_owned),
            consecutive_errors: self.plan.consecutive_errors(),
        }
    }
}
