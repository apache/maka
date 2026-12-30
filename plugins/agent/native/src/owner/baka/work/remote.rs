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
use maka_agent_api::contract::cross_root::{WorkerAnswer, WorkerOutcome};

pub(super) const CREATIONS: &str = "work_create/";
pub(super) const ADOPTIONS: &str = "work_adopt/";

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct BindingIntent {
    pub(super) binding: Uuid,
    manager: String,
    root: String,
    mode: WorkMode,
}

// An update can contain several finished runs. Stop suppresses publication,
// but each verified answer still owes a separate, holdable review.
fn direct_candidate<'a>(
    answer: &'a WorkerAnswer,
    current: Option<RunId>,
    status: Option<&Terminal>,
    holding: bool,
    reviews: &mut Vec<(RunId, Terminal)>,
) -> Option<&'a WorkerOutcome> {
    let run = answer.run_id;
    let terminal = match &answer.outcome {
        WorkerOutcome::Review { terminal } => terminal.clone(),
        WorkerOutcome::Deliver { .. } => Terminal::Completed,
    };
    if current == Some(run) && status != Some(&terminal) {
        return None;
    }
    if !holding && matches!(answer.outcome, WorkerOutcome::Deliver { .. }) {
        return Some(&answer.outcome);
    }
    reviews.push((run, terminal));
    None
}

fn intent_key(binding: Uuid, member: Option<&WorkMemberRef>) -> String {
    match member {
        Some(member) => format!("{ADOPTIONS}{}", member.qualified_id()),
        None => format!("{CREATIONS}{binding}"),
    }
}

// A remote mutation is only prepared until the peer confirms it. Commit the
// receipt, outbox messages and worker version together, then notify subscribers.
struct ReceiveUpdate {
    inbox: Inbox,
    write: WorkWrite,
    answers: Vec<AppendBakaOutbox>,
}

impl Statement for ReceiveUpdate {
    type Value = Option<tokio::sync::watch::Sender<()>>;
    type Output = ();
    fn execute(&self, db: &rusqlite::Connection) -> Result<Prepared<Self::Value>, RootError> {
        if self.inbox.read(db)?.is_some() {
            return Ok(Prepared {
                value: None,
                changed: false,
                notification: Notification::NONE,
            });
        }
        let mut notification = Notification::NONE;
        let mut changed = None;
        for answer in &self.answers {
            let out = answer.execute(db)?;
            notification = notification.combine(out.notification);
            changed = out.value.1.or(changed);
        }
        let write = self.write.execute(db)?;
        self.inbox.record(db, &Value::Null, None)?;
        Ok(Prepared {
            value: changed,
            changed: true,
            notification: notification.combine(write.notification),
        })
    }
    fn committed(changed: Self::Value) {
        if let Some(sender) = changed {
            sender.send_replace(());
        }
    }
    fn isolated_rejection(error: &RootError) -> bool {
        Inbox::is_conflict(error)
            || WorkWrite::isolated_rejection(error)
            || AppendBakaOutbox::isolated_rejection(error)
    }
}

impl Owner {
    pub(super) async fn stage_watch(
        &self,
        write: &mut WorkWrite,
        member: &WorkMemberRef,
        revision: Option<u64>,
        watch: Watch,
        mut cursor: Cursor,
    ) -> Result<(), String> {
        let key = format!("{CURSORS}{}", member.qualified_id());
        let (rev, prior) = self
            .baka
            .read::<Cursor>(&key)
            .await
            .map_err(|e| e.to_string())?;
        if let Some(previous) = prior {
            cursor.pending = previous.pending;
        }
        write.put(key, rev, &cursor)?;
        write.put(watch_key(&self.member_key(member)), revision, &watch)
    }

    pub(super) fn stage_unbind(
        &self,
        write: &mut WorkWrite,
        manager: &str,
        member: &WorkMemberRef,
        watch: &Watch,
    ) -> Result<(), String> {
        let Some(remote) = &watch.remote else {
            return Ok(());
        };
        if remote.manager_session_id != manager {
            return Err("baka_work_manager_changed".into());
        }
        self.retire_binding(write, manager, member, remote.binding_id)
    }

    pub(super) fn retire_binding(
        &self,
        write: &mut WorkWrite,
        manager: &str,
        member: &WorkMemberRef,
        binding: Uuid,
    ) -> Result<(), String> {
        write
            .outgoing
            .push(self.unbind_remote_worker(member, manager, binding)?);
        write.put(format!("retired_binding/{binding}"), None, &true)
    }

    pub(in crate::owner) async fn manages_remote_worker(
        &self,
        manager: &str,
        member: &WorkMemberRef,
    ) -> Result<bool, String> {
        let (_, watch) = self
            .baka
            .read::<Watch>(&watch_key(&self.member_key(member)))
            .await
            .map_err(|e| e.to_string())?;
        Ok(watch
            .and_then(|w| w.remote)
            .is_some_and(|r| r.manager_session_id == manager))
    }

    pub(in crate::owner) async fn begin_remote_creation(
        &self,
        manager: &str,
        root: &str,
        binding: Uuid,
        mode: WorkMode,
    ) -> Result<(), String> {
        self.begin_binding(manager, root, binding, mode, None)
            .await
            .map(|_| ())
    }

    pub(super) async fn begin_remote_adoption(
        &self,
        manager: &str,
        member: &WorkMemberRef,
        operation: Uuid,
        mode: WorkMode,
    ) -> Result<Uuid, String> {
        self.begin_binding(manager, &member.root_id, operation, mode, Some(member))
            .await
    }

    async fn begin_binding(
        &self,
        manager: &str,
        root: &str,
        binding: Uuid,
        mode: WorkMode,
        member: Option<&WorkMemberRef>,
    ) -> Result<Uuid, String> {
        // Create learns the worker id from the receipt. Adopt already knows
        // the worker, so another user operation can resume its original Bind.
        let key = intent_key(binding, member);
        let intent = BindingIntent {
            binding,
            manager: manager.into(),
            root: root.into(),
            mode,
        };
        let (revision, current) = self
            .baka
            .read::<BindingIntent>(&key)
            .await
            .map_err(|e| e.to_string())?;
        if let Some(existing) = current {
            if existing.manager != manager || existing.root != root || existing.mode != mode {
                return Err("baka_work_binding_conflict".into());
            }
            return Ok(existing.binding);
        }
        // A consumed Create cannot be reopened. A detached worker can be adopted again.
        if member.is_none() && revision.is_some() {
            return Ok(binding);
        }
        // The archive transaction removes all outstanding intents. Check the
        // registration here so a late caller cannot reserve one after reset.
        let mut write = self.work_write()?;
        write.manager = Some(manager.into());
        write.put(key, revision, &intent)?;
        write
            .writer
            .clone()
            .write(write)
            .await
            .map_err(|e| e.to_string())?;
        Ok(binding)
    }

    pub(in crate::owner) async fn cancel_remote_binding(
        &self,
        binding: Uuid,
        member: Option<&WorkMemberRef>,
    ) -> Result<(), String> {
        let key = intent_key(binding, member);
        let (rev, intent) = self
            .baka
            .read::<BindingIntent>(&key)
            .await
            .map_err(|e| e.to_string())?;
        if intent.is_some_and(|intent| intent.binding == binding) {
            self.baka
                .storage
                .batch(vec![Mutation {
                    key,
                    expected_revision: rev,
                    data: Data::Deleted,
                }])
                .await
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    // Create publishes version one. Bind starts at version zero, before
    // the first real progress update.
    pub(in crate::owner) async fn register_remote_creation(
        &self,
        manager: &str,
        binding: Uuid,
        snapshot: WorkSnapshot,
    ) -> Result<(), String> {
        let member = WorkMemberRef {
            root_id: snapshot.member.root_id.clone(),
            session_id: snapshot.member.session_id.clone(),
        };
        let mut write = self.work_write()?;
        self.stage_creation(&mut write, &member, manager, binding, snapshot)
            .await?;
        if write.mutations.is_empty() {
            return Ok(());
        }
        match write.writer.clone().write(write).await {
            Ok(()) => Ok(()),
            Err(error) if matches!(error.underlying(), RootError::RevisionConflict { .. }) => {
                self.check_created_binding(manager, &member, binding).await
            }
            Err(error) => Err(error.to_string()),
        }
    }

    async fn stage_creation(
        &self,
        write: &mut WorkWrite,
        member: &WorkMemberRef,
        manager: &str,
        binding: Uuid,
        snapshot: WorkSnapshot,
    ) -> Result<(), String> {
        let adopted = snapshot.member.adopted;
        let key = intent_key(binding, adopted.then_some(member));
        let (rev, intent) = self
            .baka
            .read::<BindingIntent>(&key)
            .await
            .map_err(|e| e.to_string())?;
        let Some(intent) = intent else {
            return self.check_created_binding(manager, member, binding).await;
        };
        if intent.binding != binding || intent.manager != manager || intent.root != member.root_id {
            return Err("baka_work_binding_conflict".into());
        }
        let mode = intent.mode;
        let version = u64::from(!adopted);
        let finished = snapshot.terminal.as_ref().and(snapshot.run);
        let watch = Watch {
            mode,
            adopted,
            notified: finished,
            created_at: now(),
            remote: Some(RemoteWork {
                manager_session_id: intent.manager,
                binding_id: binding,
                version,
                snapshot,
            }),
            ..Default::default()
        };
        let (revision, existing) = self
            .baka
            .read::<Watch>(&watch_key(&member.qualified_id()))
            .await
            .map_err(|e| e.to_string())?;
        if existing.is_some() {
            return self.check_created_binding(manager, member, binding).await;
        }
        write.delete(key, rev);
        self.stage_watch(
            write,
            member,
            revision,
            watch,
            Cursor {
                mode: (!adopted).then_some(mode),
                queue_revision: version,
                finished,
                ..Default::default()
            },
        )
        .await
    }

    async fn check_created_binding(
        &self,
        manager: &str,
        member: &WorkMemberRef,
        binding: Uuid,
    ) -> Result<(), String> {
        let (_, watch) = self
            .baka
            .read::<Watch>(&watch_key(&member.qualified_id()))
            .await
            .map_err(|e| e.to_string())?;
        if watch
            .and_then(|w| w.remote)
            .is_some_and(|r| r.binding_id == binding && r.manager_session_id == manager)
            || self.binding_retired(binding).await?
        {
            return Ok(());
        }
        Err("baka_work_binding_conflict".into())
    }

    async fn binding_retired(&self, id: Uuid) -> Result<bool, String> {
        Ok(self
            .baka
            .read::<bool>(&format!("retired_binding/{id}"))
            .await
            .map_err(|e| e.to_string())?
            .1
            .is_some())
    }

    async fn receive_worker_answers(
        &self,
        update: &WorkUpdate,
        worker: &WorkMemberRef,
        revision: u64,
        answers: &mut Vec<AppendBakaOutbox>,
        reviews: &mut Vec<(RunId, Terminal)>,
    ) -> Result<bool, String> {
        use maka_agent_api::contract::cross_root::{Action, DeliveryRequest};
        use maka_agent_state::cross_root::OriginalDirectDispatch;
        let manager = &update.manager_session_id;
        let id = worker.qualified_id();
        self.baka.load().await.map_err(|e| e.to_string())?;
        if update.snapshot.member.archived || !self.baka.is(manager) {
            return Ok(false);
        }
        let holding = self
            .durable
            .queue()
            .is_holding(manager.clone())
            .await
            .map_err(|e| e.to_string())?;
        let mut reported = false;
        let mut runs = BTreeSet::new();
        let mut dispatches = BTreeSet::new();
        for result in &update.answers {
            if !dispatches.insert(result.original_op_id) || !runs.insert(result.run_id) {
                continue;
            }
            let run = result.run_id;
            let current = update.snapshot.run == Some(run);
            let dispatch_id = result.original_op_id.to_string();
            let receipt = delivery::remote_receipt(manager, &dispatch_id);
            if let (_, Some(previous)) = self
                .baka
                .read::<RunId>(&receipt)
                .await
                .map_err(|e| e.to_string())?
            {
                reported |= current && previous == run;
                continue;
            }
            let Some(value) = self
                .store
                .data_writer()
                .map_err(|e| e.to_string())?
                .query(OriginalDirectDispatch {
                    owner: self.run_owner(),
                    op_id: result.original_op_id,
                    target_root: worker.root_id.clone(),
                    worker_session: worker.session_id.clone(),
                    caller_session: manager.clone(),
                })
                .await
                .map_err(|e| e.to_string())?
            else {
                continue;
            };
            let original =
                serde_json::from_value::<DeliveryRequest>(value).map_err(|e| e.to_string())?;
            let Action::Send {
                caller: Some(caller),
                worker_delivery: Some(permit),
                ..
            } = original.operation.action
            else {
                continue;
            };
            if permit.binding_id != update.binding_id
                || original.operation.source_root != self.data_source.state_domain
                || original.operation.op_id != result.original_op_id
            {
                continue;
            }
            if self
                .baka
                .has_message(manager, &delivery::delivery_id(&id, run))
                .await?
            {
                reported |= current;
                continue;
            }
            let Some(WorkerOutcome::Deliver { text, row, through }) = direct_candidate(
                result,
                update.snapshot.run,
                update.snapshot.terminal.as_ref(),
                holding,
                reviews,
            ) else {
                continue;
            };
            let target = self.current_delivery_target(&caller, &id).await?;
            let Some(target) = target else {
                reviews.push((run, Terminal::Completed));
                continue;
            };
            if !delivery::suitable_text(text)
                || !matches!(row,
                    maka_agent_facts::history::HistoryRowAddress::Live { sequence, .. }
                        if *sequence > 0 && sequence <= through
                )
                || target.remote_binding != Some(update.binding_id)
                || permit.authorization != target.authorization()?
                || !self
                    .delivery_authorized(&id, &caller, &target, revision)
                    .await?
            {
                reviews.push((run, Terminal::Completed));
                continue;
            }
            answers.push(self.prepare_worker_answer(
                &caller,
                &target,
                revision,
                BakaWorkerResult {
                    root_id: worker.root_id.clone(),
                    session_id: worker.session_id.clone(),
                    run_id: run,
                    title: update.snapshot.member.title.clone(),
                    dispatch_id,
                    through: *through,
                    row: row.clone(),
                },
                text.clone(),
            )?);
            reported |= current;
        }
        Ok(reported)
    }

    pub(in crate::owner) async fn receive_work_update(
        &self,
        inbox: Inbox,
        mut update: WorkUpdate,
        request: Uuid,
    ) -> Result<NativeMutation<Value>, String> {
        let member = WorkMemberRef {
            root_id: inbox.source_root.clone(),
            session_id: update.snapshot.member.session_id.clone(),
        };
        let id = member.qualified_id();
        let key = watch_key(&id);
        let (mut revision, mut watch) = self
            .baka
            .read::<Watch>(&key)
            .await
            .map_err(|e| e.to_string())?;
        if watch.is_none() && update.version == 1 && update.snapshot.member.adopted {
            let (_, pending) = self
                .baka
                .read::<BindingIntent>(&intent_key(update.binding_id, Some(&member)))
                .await
                .map_err(|e| e.to_string())?;
            if let Some(intent) = pending
                && intent.binding == update.binding_id
                && intent.manager == update.manager_session_id
            {
                // Restore the original Bind baseline before applying the first
                // real user input or terminal transition.
                let baseline = self
                    .bind_remote_worker(&member, &intent.manager, intent.binding, request)
                    .await?;
                self.register_remote_creation(&intent.manager, intent.binding, baseline)
                    .await?;
                (revision, watch) = self
                    .baka
                    .read::<Watch>(&key)
                    .await
                    .map_err(|e| e.to_string())?;
            }
        }
        let mut write = self.work_write()?;
        let mut answers = Vec::new();
        if let Some(mut watch) = watch {
            let remote = watch.remote.as_mut().ok_or("baka_remote_watch_missing")?;
            if remote.binding_id != update.binding_id
                || remote.manager_session_id != update.manager_session_id
            {
                if !self.binding_retired(update.binding_id).await? {
                    return Err("baka_work_binding_conflict".into());
                }
            } else if update.version > remote.version {
                // Leave the next version in the sender's durable outbox until every
                // review in this batch has its own queue entry.
                if update.version != remote.version + 1 || !watch.reviews.is_empty() {
                    return Ok(NativeMutation::Returned(json!({"retry":true})));
                }
                let published = watch.mode == WorkMode::Delegated
                    && !update.answers.is_empty()
                    && self
                        .receive_worker_answers(
                            &update,
                            &member,
                            revision.ok_or("baka_remote_watch_missing")?,
                            &mut answers,
                            &mut watch.reviews,
                        )
                        .await?;
                watch.reviews.reverse();
                let mut next = update.snapshot;
                next.member.adopted = watch.adopted;
                let finished = next.terminal.is_some()
                    && (next.run != remote.snapshot.run || remote.snapshot.terminal.is_none());
                if let Some(run) = next.run
                    && watch.mode == WorkMode::Delegated
                    && (published
                        || watch.reviewing.contains_key(&run)
                        || (finished
                            && self
                                .baka
                                .has_message(
                                    &update.manager_session_id,
                                    &delivery::delivery_id(&id, run),
                                )
                                .await?))
                {
                    watch.notified = Some(run);
                    watch.report = Report::Pending;
                    next.summary = None;
                }
                if finished || update.user_preview.is_some() {
                    let cursor_key = format!("{CURSORS}{id}");
                    let (rev, cursor) = self
                        .baka
                        .read::<Cursor>(&cursor_key)
                        .await
                        .map_err(|e| e.to_string())?;
                    let mut cursor = cursor.ok_or("baka_remote_cursor_missing")?;
                    cursor.pending.get_or_insert_default().record(
                        update.user_preview.as_ref(),
                        next.terminal.as_ref().filter(|_| finished),
                        next.summary.as_deref(),
                    );
                    write.put(cursor_key, rev, &cursor)?;
                }
                remote.version = update.version;
                remote.snapshot = next;
                write.put(key, revision, &watch)?;
            }
        } else if !self.binding_retired(update.binding_id).await? {
            // A reset may have retired the intent before the worker id was known.
            // Its first update now gives us the address for the unbind outbox.
            self.baka.load().await.map_err(|e| e.to_string())?;
            if !self.baka.is(&update.manager_session_id)
                || self
                    .active_baka_session(Some(&update.manager_session_id))
                    .await?
                    .is_none()
            {
                self.retire_binding(
                    &mut write,
                    &update.manager_session_id,
                    &member,
                    update.binding_id,
                )?;
            } else if update.version == 1 && !update.snapshot.member.adopted {
                self.stage_creation(
                    &mut write,
                    &member,
                    &update.manager_session_id,
                    update.binding_id,
                    update.snapshot,
                )
                .await?;
            } else {
                return Ok(NativeMutation::Returned(json!({"retry":true})));
            }
        }
        Ok(NativeMutation::Commit {
            value: Value::Null,
            change: write.writer.clone().prepare(ReceiveUpdate {
                inbox,
                write,
                answers,
            }),
        })
    }
}

#[test]
fn holding_preserves_each_remote_worker_delivery_for_review() {
    let missed = WorkerAnswer {
        original_op_id: Uuid::new_v4(),
        run_id: RunId::new(),
        outcome: WorkerOutcome::Review {
            terminal: Terminal::Failed,
        },
    };
    let latest = WorkerAnswer {
        original_op_id: Uuid::new_v4(),
        run_id: RunId::new(),
        outcome: WorkerOutcome::Deliver {
            text: "done".into(),
            through: 1,
            row: maka_agent_facts::history::HistoryRowAddress::Live {
                sequence: 1,
                fact: FactId::new(),
                item_index: 0,
            },
        },
    };
    let mut reviews = vec![];
    for answer in [&missed, &latest] {
        assert!(
            direct_candidate(
                answer,
                Some(latest.run_id),
                Some(&Terminal::Completed),
                true,
                &mut reviews
            )
            .is_none()
        );
    }
    assert_eq!(
        reviews,
        [
            (missed.run_id, Terminal::Failed),
            (latest.run_id, Terminal::Completed)
        ]
    );
    reviews.clear();
    assert!(
        direct_candidate(
            &latest,
            Some(latest.run_id),
            Some(&Terminal::Completed),
            false,
            &mut reviews
        )
        .is_some()
    );
    assert!(reviews.is_empty());
}
