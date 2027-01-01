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
use maka_agent_facts::durable::RunId;
use maka_agent_state::{
    cross_root::{PendingAnswers, PublishWork, WorkRoute, WorkRoutes, WorkTarget},
    session_catalog::SessionProgress,
};

pub(super) fn validate_interactions(snapshot: &WorkSnapshot) -> Result<(), String> {
    let Some(interaction) = &snapshot.interaction else {
        return Ok(());
    };
    let mut seen = HashSet::new();
    if snapshot.run.is_none()
        || snapshot.terminal.is_some()
        || !snapshot.member.waiting
        || matches!(interaction, WorkInteraction::Parallel(ids) if ids.len() < 2)
        || interaction
            .requests()
            .iter()
            .any(|id| entity_id(id).is_err() || !seen.insert(id))
    {
        return Err("cross_root_invalid_work_interactions".into());
    }
    Ok(())
}

// Older Hosts reject this unit action in their JSON Schema validator before dispatch.
const UNKNOWN_INTERACTION_PROBE: &str = r#"{"kind":"work_interaction_support"} is not valid under any of the schemas listed in the 'oneOf' keyword"#;

fn parallel_interactions_supported(
    response: Result<bool, RootCallError>,
) -> Result<bool, RootCallError> {
    match response {
        Err(RootCallError::Rejected(reason)) if reason == UNKNOWN_INTERACTION_PROBE => Ok(false),
        other => other,
    }
}

impl Owner {
    async fn downgrade_interactions_if_needed(
        &self,
        root: &str,
        snapshot: &mut WorkSnapshot,
    ) -> Result<bool, RootCallError> {
        let Some(WorkInteraction::Parallel(requests)) = &mut snapshot.interaction else {
            return Ok(false);
        };
        let op_id = Uuid::new_v4();
        let probe = Operation {
            op_id,
            source_root: self.data_source.state_domain.clone(),
            target_root: root.to_owned(),
            hop_count: 0,
            action: Action::WorkInteractionSupport,
        };
        if parallel_interactions_supported(self.call_root(op_id, probe).await)? {
            return Ok(false);
        }
        snapshot.interaction = Some(WorkInteraction::One(requests.remove(0)));
        Ok(true)
    }

    pub(super) async fn work_update_payload(
        &self,
        root: &str,
        request: Value,
        mut update: WorkUpdate,
    ) -> Result<Value, RootCallError> {
        if !self
            .downgrade_interactions_if_needed(root, &mut update.snapshot)
            .await?
        {
            return Ok(request);
        }
        // A receipt can be lost across a peer upgrade. Different digests must never share an Inbox id.
        let original = update_id(update.binding_id, root, update.version);
        payload(Operation {
            op_id: related_id(original, &["single-interaction"]),
            source_root: self.data_source.state_domain.clone(),
            target_root: root.to_owned(),
            hop_count: 0,
            action: Action::WorkUpdate {
                update: Box::new(update),
            },
        })
        .map_err(RootCallError::Rejected)
    }

    fn work_operation(
        &self,
        member: &WorkMemberRef,
        manager: &str,
        op_id: Uuid,
        binding: WorkBinding,
    ) -> Result<Operation, String> {
        validate_id(&member.root_id)?;
        validate_id(&member.session_id)?;
        if member.root_id == self.data_source.state_domain || !self.owns(manager) {
            return Err("cross_root_invalid_work_target".into());
        }
        Ok(Operation {
            op_id,
            source_root: self.data_source.state_domain.clone(),
            target_root: member.root_id.clone(),
            hop_count: 0,
            action: Action::WorkBinding {
                manager_session_id: manager.to_owned(),
                worker_session_id: member.session_id.clone(),
                binding,
            },
        })
    }

    pub(super) async fn supports_worker_delivery(
        &self,
        member: &WorkMemberRef,
        manager: &str,
        dispatch: Uuid,
    ) -> Result<bool, String> {
        // Probe without submitting work. Retrying a timed-out Send with another policy is unsafe.
        let op = related_id(dispatch, &["delivery-support"]);
        let request = self.work_operation(member, manager, op, WorkBinding::DeliverySupport)?;
        match self.call_root::<bool>(op, request).await {
            Ok(flag) => Ok(flag),
            Err(RootCallError::Rejected(_)) => Ok(false),
            Err(error) => Err(error.to_string()),
        }
    }

    pub(in crate::owner) async fn bind_remote_worker(
        &self,
        member: &WorkMemberRef,
        manager: &str,
        binding_id: Uuid,
        request: Uuid,
    ) -> Result<WorkSnapshot, String> {
        // A retry owns a fresh Host request. Only the cross-root Inbox key
        // remains stable, so replay never needs the original caller's receipt.
        let bind = self.work_operation(member, manager, binding_id, WorkBinding::Bind)?;
        let snapshot: WorkSnapshot = match self.call_root(request, bind).await {
            Ok(snapshot) => snapshot,
            Err(error) => {
                if matches!(error, RootCallError::Rejected(_)) {
                    self.cancel_remote_binding(binding_id, Some(member)).await?;
                }
                return Err(error.to_string());
            }
        };
        if snapshot.member.root_id != member.root_id
            || snapshot.member.session_id != member.session_id
        {
            return Err("cross_root_wrong_worker".into());
        }
        validate_interactions(&snapshot)?;
        Ok(snapshot)
    }

    pub(in crate::owner) fn unbind_remote_worker(
        &self,
        member: &WorkMemberRef,
        manager: &str,
        binding_id: Uuid,
    ) -> Result<Outgoing, String> {
        outgoing(self.work_operation(
            member,
            manager,
            unbind_id(binding_id),
            WorkBinding::Unbind { binding_id },
        )?)
    }

    pub(in crate::owner) fn mark_remote_worker_read(
        &self,
        member: &WorkMemberRef,
        manager: &str,
        binding_id: Uuid,
        run: RunId,
    ) -> Result<Outgoing, String> {
        outgoing(self.work_operation(
            member,
            manager,
            mark_read_id(binding_id, run),
            WorkBinding::MarkRead { binding_id, run },
        )?)
    }

    pub(super) async fn receive_work_binding(
        self: &Arc<Self>,
        inbox: Inbox,
        manager: String,
        session: String,
        binding: WorkBinding,
    ) -> Result<NativeMutation<Value>, String> {
        validate_id(&manager)?;
        validate_id(&session)?;
        if !self.owns(&session) {
            return Err("agent_session_unavailable".into());
        }
        let writer = self.root_writer()?;
        let target = WorkTarget {
            owner: self.run_owner(),
            root: inbox.source_root.clone(),
            binding_id: match binding {
                WorkBinding::Bind | WorkBinding::DeliverySupport => inbox.op_id,
                WorkBinding::Unbind { binding_id } | WorkBinding::MarkRead { binding_id, .. } => {
                    binding_id
                }
            },
            manager,
            session,
        };
        if target.binding_id.is_nil() {
            return Err("cross_root_invalid_work_binding".into());
        }
        let baseline = match binding {
            WorkBinding::DeliverySupport => return Ok(NativeMutation::Returned(Value::Bool(true))),
            WorkBinding::Bind => {
                let progress = self
                    .worker_progress(&target.session)
                    .await?
                    .ok_or("agent_session_unavailable")?;
                if progress.record.is_room
                    || progress.record.metadata.archived
                    || self.has_baka_history(&target.session).await?
                {
                    return Err("baka_ordinary_session_required".into());
                }
                let queue_revision = progress.queue_revision;
                let mut snapshot = self.worker_snapshot(progress, true).await?;
                self.downgrade_interactions_if_needed(&target.root, &mut snapshot)
                    .await
                    .map_err(|error| error.to_string())?;
                Some((snapshot, queue_revision))
            }
            WorkBinding::Unbind { binding_id } => {
                if inbox.op_id != unbind_id(binding_id) {
                    return Err("cross_root_invalid_work_binding".into());
                }
                None
            }
            WorkBinding::MarkRead { binding_id, run } => {
                if inbox.op_id != mark_read_id(binding_id, run) {
                    return Err("cross_root_invalid_work_binding".into());
                }
                let change = writer
                    .prepare_result(|_| Ok(MarkRemoteWorkerRead { inbox, target, run }))
                    .map_err(|e| e.to_string())?;
                return Ok(NativeMutation::Computed { change });
            }
        };
        let change = writer
            .prepare_result(|writer| {
                Ok(ChangeBinding {
                    writer,
                    baka: self.baka.clone(),
                    inbox,
                    target,
                    baseline,
                })
            })
            .map_err(|e| e.to_string())?;
        Ok(NativeMutation::Computed { change })
    }
}

struct ChangeBinding {
    writer: DataWriter,
    baka: Arc<baka::Baka>,
    inbox: Inbox,
    target: WorkTarget,
    baseline: Option<(WorkSnapshot, u64)>,
}

impl Statement for ChangeBinding {
    type Value = Value;
    type Output = Value;

    fn execute(&self, db: &rusqlite::Connection) -> Result<Prepared<Value>, StoreError> {
        if let Some(receipt) = self.inbox.read(db)? {
            return Ok(unchanged(receipt));
        }
        let target = &self.target;
        let receipt = if let Some((snapshot, revision)) = &self.baseline {
            self.baka
                .ensure_no_local_watch(db, &self.writer, &target.session)?;
            baseline(&self.inbox, &target.manager, snapshot, *revision)?.bind(
                db,
                &target.owner,
                &target.session,
                unbind_id(target.binding_id),
            )?;
            serde_json::to_value(snapshot)?
        } else {
            target.unbind(db)?;
            Value::Null
        };
        self.inbox.record(db, &receipt, None)?;
        Ok(Prepared {
            value: receipt,
            changed: true,
            notification: Notification::METADATA.with_sessions([WORK_ROUTES.to_owned()]),
        })
    }

    fn committed(value: Value) -> Value {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        Inbox::is_conflict(error) || WorkTarget::is_rejection(error)
    }
}

fn baseline(
    inbox: &Inbox,
    manager: &str,
    snapshot: &WorkSnapshot,
    queue_revision: u64,
) -> Result<WorkRoute, StoreError> {
    Ok(WorkRoute {
        root: inbox.source_root.clone(),
        manager: manager.to_owned(),
        binding_id: inbox.op_id,
        adopted: snapshot.member.adopted,
        version: u64::from(!snapshot.member.adopted),
        queue_revision,
        snapshot_digest: content_digest(&serde_json::to_vec(snapshot)?),
        finished: snapshot.terminal.as_ref().and(snapshot.run),
    })
}

struct MarkRemoteWorkerRead {
    inbox: Inbox,
    target: WorkTarget,
    run: RunId,
}

impl Statement for MarkRemoteWorkerRead {
    type Value = Value;
    type Output = Value;

    fn execute(&self, db: &rusqlite::Connection) -> Result<Prepared<Value>, StoreError> {
        if let Some(receipt) = self.inbox.read(db)? {
            return Ok(unchanged(receipt));
        }
        let native = self.target.verify_native(db)?;
        let marked = if native {
            maka_agent_state::session_catalog::mark_worker_run_read_in_tx(
                db,
                &self.target.session,
                self.run,
            )?
        } else {
            false
        };
        self.inbox.record(db, &Value::Null, None)?;
        let notification = if marked {
            Notification::METADATA.with_sessions([self.target.session.clone()])
        } else {
            Notification::NONE
        };
        Ok(Prepared {
            value: Value::Null,
            changed: true,
            notification,
        })
    }

    fn committed(value: Value) -> Value {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        Inbox::is_conflict(error) || WorkTarget::is_rejection(error)
    }
}

fn unbind_id(binding: Uuid) -> Uuid {
    related_id(binding, &["unbind"])
}

fn mark_read_id(binding: Uuid, run: RunId) -> Uuid {
    related_id(binding, &["mark_read", &run.to_string()])
}

pub(super) fn update_id(binding: Uuid, root: &str, version: u64) -> Uuid {
    related_id(binding, &["update", root, &version.to_string()])
}

fn work_update(
    route: &WorkRoute,
    snapshot: WorkSnapshot,
    user_preview: Option<maka_agent_facts::message::WorkUserProgress>,
    answers: Vec<WorkerAnswer>,
) -> Result<Outgoing, String> {
    outgoing(Operation {
        op_id: update_id(route.binding_id, &route.root, route.version),
        source_root: snapshot.member.root_id.clone(),
        target_root: route.root.clone(),
        hop_count: 0,
        action: Action::WorkUpdate {
            update: Box::new(WorkUpdate {
                answers,
                manager_session_id: route.manager.clone(),
                binding_id: route.binding_id,
                version: route.version,
                snapshot,
                user_preview,
            }),
        },
    })
}

pub(in crate::owner) fn created_snapshot(session: &Session) -> WorkSnapshot {
    WorkSnapshot {
        member: WorkMember {
            root_id: session.data_source.state_domain.clone(),
            session_id: session.id.clone(),
            title: session.title.clone(),
            adopted: false,
            archived: false,
            working: false,
            waiting: false,
            failed: false,
            preview: None,
            updated_at: session.updated_at,
        },
        output_sequence: 0,
        run: None,
        terminal: None,
        summary: None,
        interaction: None,
    }
}

pub(in crate::owner) fn bind_created(
    db: &rusqlite::Connection,
    owner: &RunOwner,
    inbox: &Inbox,
    manager: &str,
    session: &Session,
) -> Result<(), StoreError> {
    let snapshot = created_snapshot(session);
    let route = baseline(inbox, manager, &snapshot, 0)?;
    route.bind(db, owner, &session.id, unbind_id(route.binding_id))?;
    work_update(&route, snapshot, None, Vec::new())
        .map_err(StoreError::InvalidTransition)?
        .insert(db, owner, None)
}

pub(in crate::owner) const WORK_ROUTES: &str = "\0agent/cross_root/work";

impl Owner {
    async fn worker_progress(&self, session: &str) -> Result<Option<SessionProgress>, String> {
        self.canonical_catalog()?
            .progress(vec![session.to_owned()])
            .await
            .map(|mut rows| rows.pop())
            .map_err(|e| e.to_string())
    }

    async fn worker_snapshot(
        &self,
        progress: SessionProgress,
        adopted: bool,
    ) -> Result<WorkSnapshot, String> {
        let mut record = progress.record;
        let run = record.status.latest.as_ref().map(|r| r.run);
        let terminal = record
            .status
            .latest
            .as_ref()
            .and_then(|r| r.terminal.clone());
        let waiting = record.status.blocked || record.status.pending_interaction_since.is_some();
        let interaction = if let Some(run) = run
            && terminal.is_none()
            && waiting
        {
            self.durable
                .pending_interaction_requests(self.run_owner(), BTreeSet::from([run]))
                .await
                .map_err(|e| e.to_string())?
                .remove(&run)
                .and_then(|mut requests| match requests.len() {
                    0 => None,
                    1 => requests.pop().map(WorkInteraction::One),
                    _ => Some(WorkInteraction::Parallel(requests)),
                })
        } else {
            None
        };
        let preview = record
            .last_message
            .as_mut()
            .and_then(|message| message.preview.take());
        let session = crate::service::summary(self, record)?;
        Ok(WorkSnapshot {
            member: WorkMember {
                root_id: self.data_source.state_domain.clone(),
                session_id: session.id,
                title: session.title,
                adopted,
                archived: session.archived,
                working: progress.queued || session.activity == SessionActivity::Working,
                waiting,
                failed: session.last_run_terminal == Some(Terminal::Failed),
                preview,
                updated_at: session.updated_at,
            },
            output_sequence: progress.output_sequence,
            run,
            terminal,
            interaction,
            summary: None,
        })
    }

    pub(super) fn start_work_publication(self: &Arc<Self>) {
        let owner = self.clone();
        self.background(move |stop| async move {
            loop {
                tokio::select! {
                    () = stop.cancelled() => return,
                    result = owner.publish_work_routes() => match result {
                        Ok(()) => return,
                        Err(error) => tracing::error!(%error, "Cross-Root worker publication failed"),
                    },
                }
                tokio::select! {
                    () = stop.cancelled() => return,
                    () = tokio::time::sleep(Duration::from_secs(2)) => {}
                }
            }
        });
    }

    async fn publish_work_routes(&self) -> Result<(), String> {
        let writer = self.root_writer()?;
        let mut changes = writer
            .subscribe_session(WORK_ROUTES)
            .map_err(|e| e.to_string())?;
        loop {
            changes.borrow_and_update();
            let routes = writer
                .query(WorkRoutes(self.run_owner()))
                .await
                .map_err(|e| e.to_string())?;
            let mut watchers = FuturesUnordered::new();
            for (session, route) in routes {
                watchers.push(self.publish_worker(&writer, session, route));
            }
            loop {
                tokio::select! {
                    result = changes.changed() => {
                        result.map_err(|e|e.to_string())?;
                        break;
                    }
                    Some(result) = watchers.next(), if !watchers.is_empty() => {
                        if result? == PublicationEnd::Stale {
                            break;
                        }
                    }
                }
            }
        }
    }

    async fn worker_answers(
        &self,
        writer: &DataWriter,
        session: &str,
        route: &WorkRoute,
        snapshot: &WorkSnapshot,
    ) -> Result<(Vec<Uuid>, Vec<WorkerAnswer>), String> {
        let pending = writer
            .query(PendingAnswers {
                owner: self.run_owner(),
                session: session.to_owned(),
                binding_id: route.binding_id,
                limit: super::MAX_WORKER_ANSWERS,
            })
            .await
            .map_err(|e| e.to_string())?;
        let mut settled = Vec::new();
        if pending.is_empty() {
            return Ok((settled, Vec::new()));
        }
        let mut dispatches = Vec::new();
        for (dispatch, resolution) in pending {
            match resolution {
                MessageResolution::Delivered { run, shared } => {
                    dispatches.push((run, shared, dispatch))
                }
                MessageResolution::Cancelled | MessageResolution::Missing => {
                    settled.push(dispatch.op_id)
                }
                MessageResolution::Pending => {}
            }
        }
        let runs = dispatches.iter().map(|(run, _, _)| *run).collect();
        let states = self
            .durable
            .notification_states(self.run_owner(), runs)
            .await
            .map_err(|e| e.to_string())?;
        let mut answers = Vec::new();
        for (run, shared, dispatch) in dispatches {
            let Some(end) = states.get(&run).and_then(|s| s.terminal.as_ref()) else {
                continue;
            };
            // The run can finish between the progress read and notification lookup.
            if snapshot.run == Some(run) && snapshot.terminal.is_none() {
                continue;
            }
            settled.push(dispatch.op_id);
            if snapshot.member.archived {
                continue;
            }
            let outcome = if *end == Terminal::Completed
                && !shared
                && let Some(answer) = self
                    .final_worker_answer(session, run, &dispatch.message)
                    .await?
            {
                WorkerOutcome::Deliver {
                    text: answer.text,
                    through: answer.through,
                    row: answer.row,
                }
            } else {
                WorkerOutcome::Review {
                    terminal: end.clone(),
                }
            };
            answers.push(WorkerAnswer {
                original_op_id: dispatch.op_id,
                run_id: run,
                outcome,
            });
        }
        Ok((settled, answers))
    }

    async fn publish_worker(
        &self,
        writer: &DataWriter,
        session: String,
        mut route: WorkRoute,
    ) -> Result<PublicationEnd, String> {
        let mut changes = self
            .store
            .subscribe_session(&session)
            .map_err(|e| e.to_string())?;
        loop {
            changes.borrow_and_update();
            let Some(progress) = self.worker_progress(&session).await? else {
                return Ok(PublicationEnd::Stopped);
            };
            let queue_revision = progress.queue_revision;
            let user_preview = if queue_revision > route.queue_revision {
                let mut updates = self
                    .canonical_catalog()?
                    .updates(BTreeMap::from([(session.clone(), route.queue_revision)]))
                    .await
                    .map_err(|e| e.to_string())?;
                let update = updates
                    .remove(&session)
                    .ok_or("agent_session_unavailable")?;
                if update.queue_revision != progress.queue_revision {
                    continue;
                }
                update.user_preview
            } else {
                None
            };
            let mut snapshot = self.worker_snapshot(progress, route.adopted).await?;
            let (settled, answers) = self
                .worker_answers(writer, &session, &route, &snapshot)
                .await?;
            if !answers.is_empty() && changes.has_changed().map_err(|e| e.to_string())? {
                continue;
            }
            route.queue_revision = queue_revision;
            let drain = settled.len() >= super::MAX_WORKER_ANSWERS;
            if drain && snapshot.terminal.is_some() {
                snapshot.run = None;
                snapshot.terminal = None;
                snapshot.member.working = true;
                snapshot.member.failed = false;
            }
            let digest = content_digest(&serde_json::to_vec(&snapshot).map_err(|e| e.to_string())?);
            if digest != route.snapshot_digest || user_preview.is_some() || !settled.is_empty() {
                if let (Some(run), Some(terminal)) = (snapshot.run, &snapshot.terminal)
                    && route.finished != Some(run)
                {
                    let result = self.run_result(&session, run, terminal).await?;
                    snapshot.summary = match (result.reply, result.failure) {
                        (Some(reply), Some(failure)) => Some(format!("{reply}\n{failure}")),
                        (reply, failure) => reply.or(failure),
                    };
                    route.finished = Some(run);
                }
                route.snapshot_digest = digest;
                route.version += 1;
                let publish = PublishWork {
                    settled,
                    owner: self.run_owner(),
                    session: session.clone(),
                    previous: update_id(route.binding_id, &route.root, route.version - 1),
                    outgoing: work_update(&route, snapshot, user_preview, answers)?,
                    route: route.clone(),
                };
                let Some(_producer) = self.producer().await else {
                    return Ok(PublicationEnd::Stopped);
                };
                if !writer.write(publish).await.map_err(|e| e.to_string())? {
                    return Ok(PublicationEnd::Stale);
                }
            }
            if drain {
                continue;
            }
            changes.changed().await.map_err(|e| e.to_string())?;
        }
    }
}

#[derive(PartialEq, Eq)]
enum PublicationEnd {
    Stopped,
    Stale,
}

#[test]
fn parallel_questions_preserve_peer_failures_except_the_legacy_probe_rejection() {
    use RootCallError::{Rejected, Unavailable};

    let support = parallel_interactions_supported;
    assert!(support(Ok(true)).unwrap());
    assert!(!support(Ok(false)).unwrap());
    assert!(!support(Err(Rejected(UNKNOWN_INTERACTION_PROBE.into()))).unwrap());
    for reason in [
        "cross_root_wrong_destination",
        "agent_input_invalid",
        "request aborted",
    ] {
        assert!(
            matches!(support(Err(Rejected(reason.into()))), Err(Rejected(message)) if message == reason)
        );
    }
    assert!(matches!(
        support(Err(Unavailable(UNKNOWN_INTERACTION_PROBE.into()))),
        Err(Unavailable(message)) if message == UNKNOWN_INTERACTION_PROBE
    ));
}

#[cfg(test)]
fn binding_change(
    owner: &Owner,
    session: &str,
    root: &str,
    manager: &str,
    binding_id: Uuid,
    baseline: Option<(WorkSnapshot, u64)>,
) -> ChangeBinding {
    let op_id = if baseline.is_some() {
        binding_id
    } else {
        unbind_id(binding_id)
    };
    ChangeBinding {
        writer: owner.root_writer().unwrap(),
        baka: owner.baka.clone(),
        inbox: Inbox {
            source_root: root.into(),
            op_id,
            digest: format!("{manager}/{op_id}"),
        },
        target: WorkTarget {
            owner: owner.run_owner(),
            session: session.into(),
            root: root.into(),
            manager: manager.into(),
            binding_id,
        },
        baseline,
    }
}

#[tokio::test]
async fn unbind_before_bind_retires_only_the_original_binding() {
    use crate::owner::settings_test_support::{Boundary, Script, mock_ai};

    let mock = mock_ai(Arc::new(Script::default()), |_, _, _| async { None }).await;
    let fx = Boundary::open(mock, false).await;
    let session = fx.create_session_with_tools("worker", &[]).await;
    let writer = fx.owner.root_writer().unwrap();
    let progress = fx.owner.worker_progress(&session).await.unwrap().unwrap();
    let revision = progress.queue_revision;
    let snapshot = fx.owner.worker_snapshot(progress, true).await.unwrap();
    let bind = |id| {
        binding_change(
            &fx.owner,
            &session,
            "root",
            "manager",
            id,
            Some((snapshot.clone(), revision)),
        )
    };
    let old = Uuid::new_v4();
    let pending = bind(old);
    let unbind = || binding_change(&fx.owner, &session, "root", "manager", old, None);
    assert_eq!(writer.write(unbind()).await.unwrap(), Value::Null);
    let error = writer.write(pending).await.unwrap_err();
    assert!(
        matches!(error.underlying(), StoreError::InvalidTransition(reason)
        if reason == "baka_work_binding_conflict")
    );

    let new = Uuid::new_v4();
    writer.write(bind(new)).await.unwrap();
    assert_eq!(writer.write(unbind()).await.unwrap(), Value::Null);
    let routes = writer
        .query(WorkRoutes(fx.owner.run_owner()))
        .await
        .unwrap();
    assert_eq!(routes.len(), 1);
    assert_eq!(routes[0].1.binding_id, new);
    fx.shutdown().await;
}

#[tokio::test]
async fn worker_binding_has_one_winner_and_replays_the_original_receipt() {
    use crate::owner::settings_test_support::{Boundary, Script, mock_ai};

    let mock = mock_ai(Arc::new(Script::default()), |_, _, _| async { None }).await;
    let fx = Boundary::open(mock, false).await;
    let session = fx.create_session_with_tools("original", &[]).await;
    let writer = fx.owner.root_writer().unwrap();
    let progress = fx.owner.worker_progress(&session).await.unwrap().unwrap();
    let revision = progress.queue_revision;
    let snapshot = fx.owner.worker_snapshot(progress, true).await.unwrap();
    let bind = |root, manager, id| {
        binding_change(
            &fx.owner,
            &session,
            root,
            manager,
            id,
            Some((snapshot.clone(), revision)),
        )
    };
    let unbind = |root, manager, id| binding_change(&fx.owner, &session, root, manager, id, None);
    let routes = async || {
        writer
            .query(WorkRoutes(fx.owner.run_owner()))
            .await
            .unwrap()
    };

    let id = Uuid::new_v4();
    let (a, b) = tokio::join!(
        writer.write(bind("a", "manager", id)),
        writer.write(bind("b", "manager", id)),
    );
    let (root, other, receipt, conflict) = match (a, b) {
        (Ok(receipt), Err(error)) => ("a", "b", receipt, error),
        (Err(error), Ok(receipt)) => ("b", "a", receipt, error),
        results => panic!("expected one successful bind, got {results:?}"),
    };
    assert!(
        matches!(conflict.underlying(), StoreError::InvalidTransition(reason)
        if reason == "baka_work_binding_conflict")
    );
    assert_eq!(receipt, serde_json::to_value(&snapshot).unwrap());

    let mut replay = bind(root, "manager", id);
    let (later, cursor) = replay.baseline.as_mut().unwrap();
    later.member.title = "renamed".into();
    *cursor += 1;
    assert_eq!(writer.write(replay).await.unwrap(), receipt);
    let next = Uuid::new_v4();
    for request in [bind(root, "manager", next), bind(root, "other", next)] {
        let error = writer.write(request).await.unwrap_err();
        assert!(
            matches!(error.underlying(), StoreError::InvalidTransition(reason)
            if reason == "baka_work_binding_conflict")
        );
    }
    for request in [
        unbind(other, "manager", id),
        unbind(root, "other", id),
        unbind(root, "manager", next),
    ] {
        let error = writer.write(request).await.unwrap_err();
        assert!(
            matches!(error.underlying(), StoreError::InvalidTransition(reason)
            if reason == "cross_root_worker_not_bound")
        );
    }
    let active = routes().await;
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].1.root, root);
    assert_eq!(active[0].1.binding_id, id);
    assert_eq!(active[0].1.queue_revision, revision);

    writer.write(unbind(root, "manager", id)).await.unwrap();
    assert!(routes().await.is_empty());
    let (first, duplicate) = tokio::join!(
        writer.write(bind(root, "manager", next)),
        writer.write(bind(root, "manager", next)),
    );
    assert_eq!(first.unwrap(), duplicate.unwrap());
    writer.write(unbind(root, "manager", id)).await.unwrap();
    assert_eq!(
        writer.write(bind(root, "manager", id)).await.unwrap(),
        receipt
    );
    let active = routes().await;
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].1.binding_id, next);
    fx.shutdown().await;
}
