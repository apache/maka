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

use super::{BotOutboxRead, Owner};
use maka_agent_api::contract::{BotOpened, BotRejection, SendRejection, SendResult};
use maka_agent_facts::{configuration::ModelSelection, executor::BackendPreference};
use maka_agent_state::queue::MessageResolution;
use maka_capabilities::call::{Attachments, Identity};
use maka_config::channels::{FeedbackStage, InboxFinalStatus, PendingInbox, WorkerAccount};
use maka_event_log::{CommitTopic, root_store::RootSubscription};
use maka_plugin_core::{
    contract::ServiceTarget,
    operation::{OperationCleanup, OperationOutcome, OperationResult, Receipt},
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const BRIDGE_FALLBACK_POLL: Duration = Duration::from_secs(5);

enum TurnState {
    Pending,
    Running { turn_id: String, terminal: bool },
    Aborted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DispatchOutcome {
    Progressed,
    Waiting,
    Idle,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum BackendError {
    Transient(String),
    Terminal(String),
}

struct RunningWorker {
    generation: u64,
    stop: CancellationToken,
    task: JoinHandle<()>,
}

fn log_feedback(
    account: &WorkerAccount,
    inbox_sequence: i64,
    stage: FeedbackStage,
    detail: Option<&str>,
) {
    tracing::debug!(
        account_id = %account.id,
        generation = account.generation,
        inbox_sequence,
        stage = stage.as_str(),
        detail = ?detail,
        "Channel inbox feedback transition"
    );
}

fn bot_rejection_label(reason: BotRejection) -> &'static str {
    match reason {
        BotRejection::Disabled => "disabled",
        BotRejection::CreationRejected => "creation_rejected",
        BotRejection::NoWorkspace => "no_workspace",
    }
}

fn send_rejection_label(reason: SendRejection) -> &'static str {
    match reason {
        SendRejection::ModelUnavailable => "model_unavailable",
        SendRejection::WorkspaceUnavailable => "workspace_unavailable",
        SendRejection::SkillsUnavailable => "skills_unavailable",
        SendRejection::TurnStopped => "turn_stopped",
        SendRejection::OriginalOperationUnsettled => "original_operation_unsettled",
    }
}

fn parse_bot_opened(value: Value) -> Result<String, BackendError> {
    match serde_json::from_value::<BotOpened>(value) {
        Ok(BotOpened::Opened { session_id, .. }) => Ok(session_id),
        Ok(BotOpened::Rejected { reason }) => Err(BackendError::Terminal(format!(
            "channel_bot_rejected: {}",
            bot_rejection_label(reason)
        ))),
        Err(error) => Err(BackendError::Terminal(format!(
            "channel_bot_response_invalid: {error}"
        ))),
    }
}

fn parse_send_result(value: Value) -> Result<String, BackendError> {
    match serde_json::from_value::<SendResult>(value) {
        Ok(
            SendResult::Started { message_id, .. }
            | SendResult::Queued { message_id, .. }
            | SendResult::Posted { message_id, .. },
        ) => Ok(message_id),
        Ok(SendResult::Rejected {
            reason: SendRejection::OriginalOperationUnsettled,
            ..
        }) => Err(BackendError::Transient(
            "channel_send_rejected: original_operation_unsettled".into(),
        )),
        Ok(SendResult::Rejected { reason, .. }) => Err(BackendError::Terminal(format!(
            "channel_send_rejected: {}",
            send_rejection_label(reason)
        ))),
        Err(error) => Err(BackendError::Terminal(format!(
            "channel_send_response_invalid: {error}"
        ))),
    }
}

fn classify_settled_outcome(
    outcome: OperationOutcome,
    cleanup: OperationCleanup,
) -> Result<Value, BackendError> {
    match (outcome, cleanup) {
        (
            OperationOutcome::Returned {
                result: OperationResult::Success { value },
            },
            OperationCleanup::Confirmed,
        ) => Ok(value),
        (
            OperationOutcome::Returned {
                result: OperationResult::Failure { diagnostic },
            },
            OperationCleanup::Confirmed,
        ) => Err(BackendError::Terminal(format!(
            "channel_agent_operation_failed: {diagnostic}"
        ))),
        (OperationOutcome::NotExecuted { .. }, OperationCleanup::Confirmed) => Err(
            BackendError::Terminal("channel_agent_operation_not_executed".into()),
        ),
        (OperationOutcome::Unknown { diagnostic }, OperationCleanup::Confirmed) => Err(
            BackendError::Terminal(format!("channel_agent_operation_unknown: {diagnostic}")),
        ),
        _ => Err(BackendError::Transient(
            "channel_agent_operation_unsettled".into(),
        )),
    }
}

async fn wait_watch(rx: Option<&mut tokio::sync::watch::Receiver<()>>) -> bool {
    match rx {
        Some(rx) => rx.changed().await.is_ok(),
        None => std::future::pending().await,
    }
}

async fn wait_root_change(rx: Option<&mut RootSubscription>) -> bool {
    match rx {
        Some(rx) => rx.changed().await.is_ok(),
        None => std::future::pending().await,
    }
}

impl Owner {
    pub(super) fn start_channels(self: &Arc<Self>) {
        if !self.settings.bot {
            return;
        }
        let owner = self.clone();
        self.producers
            .spawn(async move { owner.channel_supervisor().await });
    }

    async fn channel_supervisor(self: Arc<Self>) {
        let mut config_changes = self.configuration.subscribe_changes();
        let mut running: BTreeMap<Uuid, RunningWorker> = BTreeMap::new();
        loop {
            if let Some(rx) = config_changes.as_mut() {
                rx.borrow_and_update();
            }
            if self.stop.is_cancelled() {
                break;
            }
            match self
                .configuration
                .channel_worker_accounts(
                    self.data_source.deployment,
                    None,
                    None,
                    Some(self.data_source.namespace.clone()),
                )
                .await
            {
                Ok(accounts) => {
                    let obsolete: Vec<_> = running
                        .iter()
                        .filter(|(id, worker)| {
                            worker.task.is_finished()
                                || !accounts.iter().any(|account| {
                                    account.id == **id && account.generation == worker.generation
                                })
                        })
                        .map(|(id, _)| *id)
                        .collect();
                    for id in obsolete {
                        if let Some(worker) = running.remove(&id) {
                            worker.stop.cancel();
                            if worker.task.await.is_err() {
                                tracing::error!("Channel bridge worker cleanup failed");
                            }
                        }
                    }
                    for account in accounts {
                        let std::collections::btree_map::Entry::Vacant(entry) =
                            running.entry(account.id)
                        else {
                            continue;
                        };
                        let stop = self.stop.child_token();
                        let owner = self.clone();
                        let worker_stop = stop.clone();
                        entry.insert(RunningWorker {
                            generation: account.generation,
                            stop,
                            task: tokio::spawn(async move {
                                owner.run_channel_bridge(account, worker_stop).await;
                            }),
                        });
                    }
                }
                Err(_) => {
                    for (_, worker) in std::mem::take(&mut running) {
                        worker.stop.cancel();
                        if worker.task.await.is_err() {
                            tracing::error!("Channel bridge worker cleanup failed");
                        }
                    }
                    tracing::error!("Channel configuration unavailable; bridge workers stopped");
                }
            }
            tokio::select! {
                _ = self.stop.cancelled() => break,
                alive = wait_watch(config_changes.as_mut()) => {
                    if !alive {
                        config_changes = None;
                    }
                }
                _ = tokio::time::sleep(BRIDGE_FALLBACK_POLL) => {},
            }
        }
        for (_, worker) in running {
            worker.stop.cancel();
            if worker.task.await.is_err() {
                tracing::error!("Channel bridge worker cleanup failed");
            }
        }
    }

    async fn run_channel_bridge(self: Arc<Self>, account: WorkerAccount, stop: CancellationToken) {
        let mut config_changes = self.configuration.subscribe_changes();
        let mut queue_changes = Some(self.store.subscribe_topic(CommitTopic::Queue));
        let mut run_changes = Some(self.store.subscribe_topic(CommitTopic::RunFinished));
        let mut bot_changes = Some(self.bot_changes());
        while !stop.is_cancelled() {
            if let Some(rx) = config_changes.as_mut() {
                rx.borrow_and_update();
            }
            if let Some(rx) = queue_changes.as_mut() {
                rx.borrow_and_update();
            }
            if let Some(rx) = run_changes.as_mut() {
                rx.borrow_and_update();
            }
            if let Some(rx) = bot_changes.as_mut() {
                rx.borrow_and_update();
            }
            let producer = tokio::select! {
                _ = stop.cancelled() => break,
                guard = self.producer() => match guard {
                    Some(guard) => guard,
                    None => break,
                },
            };
            let inbound = self.dispatch_pending_once(&account, &stop).await;
            let proactive = self.dispatch_proactive_once(&account).await;
            drop(producer);
            let mut progressed = false;
            match inbound {
                Ok(DispatchOutcome::Progressed) => progressed = true,
                Ok(DispatchOutcome::Waiting | DispatchOutcome::Idle) => {}
                Err(error) => {
                    if !stop.is_cancelled() {
                        tracing::warn!(
                            account_id = %account.id,
                            generation = account.generation,
                            error = %error,
                            "Channel bridge dispatch deferred"
                        );
                    }
                }
            }
            match proactive {
                Ok(DispatchOutcome::Progressed) => progressed = true,
                Ok(DispatchOutcome::Waiting | DispatchOutcome::Idle) => {}
                Err(error) => {
                    if !stop.is_cancelled() {
                        tracing::warn!(
                            account_id = %account.id,
                            generation = account.generation,
                            error = %error,
                            "Channel bridge proactive dispatch deferred"
                        );
                    }
                }
            }
            if progressed {
                continue;
            }
            tokio::select! {
                _ = stop.cancelled() => break,
                alive = wait_watch(config_changes.as_mut()) => {
                    if !alive {
                        config_changes = None;
                    }
                }
                alive = wait_root_change(queue_changes.as_mut()) => {
                    if !alive {
                        queue_changes = None;
                    }
                }
                alive = wait_root_change(run_changes.as_mut()) => {
                    if !alive {
                        run_changes = None;
                    }
                }
                alive = wait_watch(bot_changes.as_mut()) => {
                    if !alive {
                        bot_changes = None;
                    }
                }
                _ = tokio::time::sleep(BRIDGE_FALLBACK_POLL) => {},
            }
        }
    }

    async fn channel_mutation(
        &self,
        method: &str,
        input: Value,
        operation: Uuid,
        stop: &CancellationToken,
    ) -> Result<Value, BackendError> {
        let target = ServiceTarget::Export {
            name: maka_agent_api::EXPORT.into(),
        };
        let services = self
            .services
            .select_method(&target, method)
            .map_err(BackendError::Transient)?;
        let request = services
            .request(Identity::Native, stop.child_token())
            .map_err(BackendError::Transient)?;
        let result = async {
            if let Some(intent) = request
                .lookup_intent(operation)
                .map_err(BackendError::Transient)?
                .await
                .map_err(BackendError::Transient)?
            {
                let observed = request
                    .recover(intent.reference)
                    .map_err(BackendError::Transient)?
                    .await
                    .map_err(BackendError::Transient)?
                    .ok_or_else(|| {
                        BackendError::Transient("channel_agent_operation_unsettled".into())
                    })?;
                return classify_settled_outcome(observed.outcome, observed.cleanup);
            }
            let completed = request
                .begin_mutation_target(
                    &target,
                    method.into(),
                    input,
                    operation,
                    json!({ "channel": true }),
                    Attachments::new(),
                )
                .map_err(BackendError::Transient)?
                .await
                .map_err(BackendError::Transient)?
                .completion()
                .await;
            completed.cleanup.map_err(BackendError::Transient)?;
            match completed.reply.receipt {
                Receipt::Recorded { outcome, cleanup } => {
                    classify_settled_outcome(outcome, cleanup)
                }
                _ => Err(BackendError::Transient(
                    "channel_agent_operation_unsettled".into(),
                )),
            }
        }
        .await;
        request.finish().await.map_err(BackendError::Transient)?;
        result
    }

    async fn channel_open_bot(
        &self,
        operation: Uuid,
        stop: &CancellationToken,
    ) -> Result<String, BackendError> {
        let opened = self
            .channel_mutation("openBot", json!({}), operation, stop)
            .await?;
        parse_bot_opened(opened)
    }

    async fn channel_default_backend(
        &self,
        session_id: &str,
    ) -> Result<Option<BackendPreference>, BackendError> {
        let session = self.session(session_id).await.map_err(|error| {
            if error == "agent_session_unavailable" {
                BackendError::Terminal(error)
            } else {
                BackendError::Transient(format!("channel_session_read_failed: {error}"))
            }
        })?;
        if session.configuration.backend.is_some()
            || self
                .remembered_backend(session_id)
                .await
                .map_err(|error| {
                    BackendError::Transient(format!(
                        "channel_remembered_backend_read_failed: {error}"
                    ))
                })?
                .is_some()
        {
            return Ok(None);
        }
        let snapshot = self
            .catalog
            .snapshot
            .read()
            .await
            .as_ref()
            .map_err(|_| BackendError::Transient("channel_catalog_unavailable".into()))?
            .clone();
        let catalog = self
            .configuration
            .catalog()
            .await
            .map_err(|_| BackendError::Transient("channel_configuration_unavailable".into()))?;
        let is_usable = |connection_id: &str, model_id: &str| {
            catalog.connections.iter().any(|row| {
                row.connection_id == connection_id
                    && row.enabled
                    && row.enabled_model_ids.iter().any(|id| id == model_id)
                    && maka_providers::definition(&row.provider, snapshot.clone()).is_ok()
            })
        };
        if let Some(target) = &catalog.default_target
            && is_usable(&target.connection_id, &target.model_id)
        {
            return Ok(Some(BackendPreference::model(
                ModelSelection {
                    service_tier: None,
                    connection_id: target.connection_id.clone(),
                    model_id: target.model_id.clone(),
                },
                None,
            )));
        }
        for row in catalog.connections.iter().filter(|row| row.enabled) {
            if maka_providers::definition(&row.provider, snapshot.clone()).is_err() {
                continue;
            }
            if let Some(model_id) = row.enabled_model_ids.first() {
                return Ok(Some(BackendPreference::model(
                    ModelSelection {
                        service_tier: None,
                        connection_id: row.connection_id.clone(),
                        model_id: model_id.clone(),
                    },
                    None,
                )));
            }
        }
        Ok(None)
    }

    async fn channel_send_message(
        &self,
        session_id: &str,
        text: &str,
        operation: Uuid,
        stop: &CancellationToken,
    ) -> Result<String, BackendError> {
        let mut payload = json!({
            "sessionId": session_id,
            "message": text,
            "delivery": "queue",
        });
        if let Some(backend) = self.channel_default_backend(session_id).await? {
            payload["backend"] = serde_json::to_value(backend).map_err(|error| {
                BackendError::Terminal(format!("channel_send_input_invalid: {error}"))
            })?;
        }
        let sent = self
            .channel_mutation("send", payload, operation, stop)
            .await?;
        parse_send_result(sent)
    }

    async fn channel_turn_state(
        &self,
        session_id: &str,
        message_id: &str,
    ) -> Result<TurnState, String> {
        let resolution = self
            .durable
            .queue()
            .resolve_message(session_id.to_owned(), message_id.to_owned())
            .await
            .map_err(|error| error.to_string())?;
        match resolution {
            MessageResolution::Delivered { run, .. } => {
                let Some(view) = self
                    .durable
                    .find_run(run)
                    .await
                    .map_err(|error| error.to_string())?
                else {
                    return Ok(TurnState::Aborted);
                };
                Ok(TurnState::Running {
                    turn_id: view.spec.turn_id,
                    terminal: view.terminal.is_some(),
                })
            }
            MessageResolution::Pending => Ok(TurnState::Pending),
            MessageResolution::Cancelled | MessageResolution::Missing => Ok(TurnState::Aborted),
        }
    }

    async fn fail_channel_inbox(
        &self,
        account: &WorkerAccount,
        pending: &PendingInbox,
        status: InboxFinalStatus,
        detail: &str,
    ) -> Result<DispatchOutcome, String> {
        self.configuration
            .channel_inbox_advance(
                self.data_source.deployment,
                account.id,
                account.generation,
                pending.sequence,
                pending.outbox_cursor,
                Some(status),
            )
            .await
            .map_err(|error| error.to_string())?;
        log_feedback(
            account,
            pending.sequence,
            FeedbackStage::Failed,
            Some(detail),
        );
        Ok(DispatchOutcome::Progressed)
    }

    async fn dispatch_pending_once(
        &self,
        account: &WorkerAccount,
        stop: &CancellationToken,
    ) -> Result<DispatchOutcome, String> {
        let deployment = self.data_source.deployment;
        let Some(mut pending) = self
            .configuration
            .channel_pending_inbox(deployment, account.id, account.generation)
            .await
            .map_err(|error| error.to_string())?
        else {
            return Ok(DispatchOutcome::Idle);
        };
        let authorized = self
            .configuration
            .channel_authorized(
                deployment,
                account.id,
                account.generation,
                pending.conversation_id.clone(),
                pending.sender_id.clone(),
            )
            .await
            .map_err(|error| error.to_string())?;
        if !authorized {
            return self
                .fail_channel_inbox(
                    account,
                    &pending,
                    InboxFinalStatus::Rejected,
                    "sender_unauthorized",
                )
                .await;
        }
        if pending.feedback_stage == FeedbackStage::Accepted
            && self
                .configuration
                .channel_inbox_feedback(
                    deployment,
                    account.id,
                    account.generation,
                    pending.sequence,
                    FeedbackStage::Typing,
                )
                .await
                .map_err(|error| error.to_string())?
        {
            pending.feedback_stage = FeedbackStage::Typing;
            log_feedback(account, pending.sequence, FeedbackStage::Typing, None);
        }
        if pending.session_id.is_none() {
            let mut open_op = *pending.operation_id.as_bytes();
            open_op[0] ^= 0x80;
            let session = match self.channel_open_bot(Uuid::from_bytes(open_op), stop).await {
                Ok(session) => session,
                Err(BackendError::Terminal(reason)) => {
                    return self
                        .fail_channel_inbox(account, &pending, InboxFinalStatus::Failed, &reason)
                        .await;
                }
                Err(BackendError::Transient(reason)) => return Err(reason),
            };
            let head = self
                .bot_outbox(&BotOutboxRead {
                    session_id: Some(session.clone()),
                    after: 0,
                    limit: 0,
                })
                .await?;
            if !self
                .configuration
                .channel_inbox_prepare(
                    deployment,
                    account.id,
                    account.generation,
                    pending.sequence,
                    session.clone(),
                    head.through,
                )
                .await
                .map_err(|error| error.to_string())?
            {
                return Ok(DispatchOutcome::Idle);
            }
            pending.session_id = Some(session);
            pending.outbox_cursor = head.through;
        }
        if pending.submitted.is_none() {
            let session = pending
                .session_id
                .as_ref()
                .ok_or("channel_session_missing")?;
            let message_id = match self
                .channel_send_message(session, &pending.text, pending.operation_id, stop)
                .await
            {
                Ok(message_id) => message_id,
                Err(BackendError::Terminal(reason)) => {
                    return self
                        .fail_channel_inbox(account, &pending, InboxFinalStatus::Failed, &reason)
                        .await;
                }
                Err(BackendError::Transient(reason)) => return Err(reason),
            };
            if !self
                .configuration
                .channel_inbox_submitted(
                    deployment,
                    account.id,
                    account.generation,
                    pending.sequence,
                    session.clone(),
                    message_id.clone(),
                    pending.outbox_cursor,
                )
                .await
                .map_err(|error| error.to_string())?
            {
                return Ok(DispatchOutcome::Idle);
            }
            pending.submitted = Some((session.clone(), message_id));
        }
        let (session, message_id) = pending
            .submitted
            .as_ref()
            .ok_or("channel_submission_missing")?;
        let (turn_id, terminal) = match self.channel_turn_state(session, message_id).await? {
            TurnState::Pending => return Ok(DispatchOutcome::Waiting),
            TurnState::Running { turn_id, terminal } => (turn_id, terminal),
            TurnState::Aborted => {
                return self
                    .fail_channel_inbox(
                        account,
                        &pending,
                        InboxFinalStatus::Failed,
                        "bot_turn_aborted",
                    )
                    .await;
            }
        };
        let outbox = self
            .bot_outbox(&BotOutboxRead {
                session_id: Some(session.clone()),
                after: pending.outbox_cursor,
                limit: 100,
            })
            .await?;
        for chunk in &outbox.messages {
            if chunk.turn_id.as_deref() == Some(turn_id.as_str()) {
                let allowed = self
                    .configuration
                    .channel_authorized(
                        deployment,
                        account.id,
                        account.generation,
                        pending.conversation_id.clone(),
                        pending.sender_id.clone(),
                    )
                    .await
                    .map_err(|error| error.to_string())?;
                if !allowed {
                    return self
                        .fail_channel_inbox(
                            account,
                            &pending,
                            InboxFinalStatus::Rejected,
                            "sender_unauthorized",
                        )
                        .await;
                }
                if chunk.text.is_empty() {
                    self.configuration
                        .channel_inbox_advance(
                            deployment,
                            account.id,
                            account.generation,
                            pending.sequence,
                            chunk.sequence,
                            None,
                        )
                        .await
                        .map_err(|error| error.to_string())?;
                } else if !self
                    .configuration
                    .channel_outbox_enqueue(
                        deployment,
                        account.id,
                        account.generation,
                        pending.sequence,
                        chunk.sequence,
                        chunk.text.clone(),
                    )
                    .await
                    .map_err(|error| error.to_string())?
                {
                    return Ok(DispatchOutcome::Idle);
                }
            } else {
                self.configuration
                    .channel_inbox_advance(
                        deployment,
                        account.id,
                        account.generation,
                        pending.sequence,
                        chunk.sequence,
                        None,
                    )
                    .await
                    .map_err(|error| error.to_string())?;
            }
            pending.outbox_cursor = chunk.sequence;
        }
        if terminal && outbox.next_after.is_none() {
            self.configuration
                .channel_inbox_advance(
                    deployment,
                    account.id,
                    account.generation,
                    pending.sequence,
                    pending.outbox_cursor,
                    Some(InboxFinalStatus::Completed),
                )
                .await
                .map_err(|error| error.to_string())?;
            log_feedback(account, pending.sequence, FeedbackStage::Completed, None);
            return Ok(DispatchOutcome::Progressed);
        }
        if outbox.next_after.is_some() {
            Ok(DispatchOutcome::Progressed)
        } else {
            Ok(DispatchOutcome::Waiting)
        }
    }

    async fn dispatch_proactive_once(
        &self,
        account: &WorkerAccount,
    ) -> Result<DispatchOutcome, String> {
        self.bot.load().await.map_err(|error| error.to_string())?;
        let Some(bot_session) = self.bot.session() else {
            return Ok(DispatchOutcome::Idle);
        };
        let deployment = self.data_source.deployment;
        let Some(targets) = self
            .configuration
            .channel_proactive_targets(
                deployment,
                account.id,
                account.generation,
                bot_session.clone(),
            )
            .await
            .map_err(|error| error.to_string())?
        else {
            return Ok(DispatchOutcome::Idle);
        };
        let min_cursor = if targets.unanchored > 0 {
            let head = self
                .bot_outbox(&BotOutboxRead {
                    session_id: Some(bot_session.clone()),
                    after: 0,
                    limit: 0,
                })
                .await?;
            let Some(cursor) = self
                .configuration
                .channel_proactive_anchor(
                    deployment,
                    account.id,
                    account.generation,
                    bot_session.clone(),
                    head.through,
                )
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(DispatchOutcome::Idle);
            };
            cursor
        } else {
            let Some(cursor) = targets.min_cursor else {
                return Ok(DispatchOutcome::Idle);
            };
            cursor
        };
        let outbox = self
            .bot_outbox(&BotOutboxRead {
                session_id: Some(bot_session.clone()),
                after: min_cursor,
                limit: 100,
            })
            .await?;
        if outbox.messages.is_empty() {
            return Ok(DispatchOutcome::Idle);
        }
        let mut last_call: Option<(&str, bool)> = None;
        for chunk in &outbox.messages {
            // Only pure background proactive wakes (recorded immutably on the SendUser call)
            // are routed here; interactive Desktop and inbound channel replies are never fanned out.
            let proactive = if chunk.text.is_empty() {
                false
            } else if let Some((prev_id, prev_proactive)) = last_call
                && prev_id == chunk.message_id
            {
                prev_proactive
            } else {
                let flag = self
                    .bot
                    .is_proactive_call(&bot_session, &chunk.message_id)
                    .await?;
                last_call = Some((chunk.message_id.as_str(), flag));
                flag
            };
            if proactive {
                if !self
                    .configuration
                    .channel_proactive_enqueue(
                        deployment,
                        account.id,
                        account.generation,
                        bot_session.clone(),
                        chunk.sequence,
                        chunk.text.clone(),
                    )
                    .await
                    .map_err(|error| error.to_string())?
                {
                    return Ok(DispatchOutcome::Idle);
                }
            } else if !self
                .configuration
                .channel_proactive_advance(
                    deployment,
                    account.id,
                    account.generation,
                    bot_session.clone(),
                    chunk.sequence,
                )
                .await
                .map_err(|error| error.to_string())?
            {
                return Ok(DispatchOutcome::Idle);
            }
        }
        if outbox.next_after.is_some() {
            Ok(DispatchOutcome::Progressed)
        } else {
            Ok(DispatchOutcome::Idle)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::configuration::CatalogMutationResult;
    use maka_agent_facts::provider::Credential;
    use maka_config::{
        ConfigurationStore,
        channels::{
            Admission, CredentialAction, FenceResult, Incoming, OutboxAckOutcome, OutboxAckResult,
            OutboxPullResult, Pair, PairingDecision, Remove, Save, Updated,
        },
        oauth::enrollment::{LoginCompletion, LoginPreparation},
    };
    use maka_event_log::{
        ROOT_MIGRATIONS,
        root::{RootNamespaces, RootOwner},
        root_store::RootStore,
    };
    use maka_host_runtime::application::{
        NativeActivation, NativeRegistry, NativeServices,
        host::{Configuration as HostConfiguration, Host, LifecycleMode, Options},
    };
    use maka_mock_ai::{
        ControlPlaneConfig, FinishReason, MockAiBuilder, ModelEntry, NormalizedRole, TurnPlan,
        Usage,
    };
    use maka_packages::Package;
    use maka_plugin_core::{
        composition::InstanceId,
        contract::{Availability, Cardinality, Export, Import},
        package::{Declaration, EntryDeclaration, Implementation},
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    const TEST_PROVIDER: &str = "community.channel.boundary";

    fn test_pkg(id: &str, declaration: Declaration) -> Package {
        let manifest = json!({
            "schemaVersion": 1,
            "id": id,
            "displayName": id,
            "description": "channel boundary test",
            "application": declaration,
        });
        let files = BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&manifest).expect("manifest json"),
        )]);
        Package::new(files).expect("test package")
    }

    #[test]
    fn classify_settled_outcome_distinguishes_terminal_from_transient() {
        assert_eq!(
            classify_settled_outcome(
                OperationOutcome::Returned {
                    result: OperationResult::Success {
                        value: json!({ "ok": true }),
                    },
                },
                OperationCleanup::Confirmed,
            ),
            Ok(json!({ "ok": true }))
        );
        assert!(matches!(
            classify_settled_outcome(
                OperationOutcome::Returned {
                    result: OperationResult::Failure {
                        diagnostic: "bad".into(),
                    },
                },
                OperationCleanup::Confirmed,
            ),
            Err(BackendError::Terminal(_))
        ));
        assert!(matches!(
            classify_settled_outcome(
                OperationOutcome::NotExecuted {
                    proof:
                        maka_plugin_core::operation::NotExecutedProof::ProviderPreventedBeforeStart,
                },
                OperationCleanup::Confirmed,
            ),
            Err(BackendError::Terminal(_))
        ));
        assert!(matches!(
            classify_settled_outcome(OperationOutcome::Unresolved, OperationCleanup::Unconfirmed),
            Err(BackendError::Transient(_))
        ));
    }

    #[test]
    fn parse_bot_opened_and_send_result_classify_typed_contracts() {
        assert_eq!(
            parse_bot_opened(
                serde_json::to_value(BotOpened::Opened {
                    session_id: "s-bot-1".into(),
                    created: true,
                })
                .expect("serialize BotOpened")
            ),
            Ok("s-bot-1".into())
        );
        assert_eq!(
            parse_bot_opened(
                serde_json::to_value(BotOpened::Rejected {
                    reason: BotRejection::NoWorkspace,
                })
                .expect("serialize BotOpened::Rejected")
            ),
            Err(BackendError::Terminal(
                "channel_bot_rejected: no_workspace".into()
            ))
        );
        assert!(matches!(
            parse_bot_opened(json!({ "session": { "id": "wrong-shape" } })),
            Err(BackendError::Terminal(_))
        ));

        assert_eq!(
            parse_send_result(
                serde_json::to_value(SendResult::Queued {
                    session_id: "s-bot-1".into(),
                    message_id: "m-1".into(),
                    revision: 1,
                    completion: None,
                })
                .expect("serialize SendResult::Queued")
            ),
            Ok("m-1".into())
        );
        assert_eq!(
            parse_send_result(
                serde_json::to_value(SendResult::Rejected {
                    session_id: "s-bot-1".into(),
                    reason: SendRejection::OriginalOperationUnsettled,
                    skills: None,
                })
                .expect("serialize SendResult::Rejected transient")
            ),
            Err(BackendError::Transient(
                "channel_send_rejected: original_operation_unsettled".into()
            ))
        );
        assert_eq!(
            parse_send_result(
                serde_json::to_value(SendResult::Rejected {
                    session_id: "s-bot-1".into(),
                    reason: SendRejection::ModelUnavailable,
                    skills: None,
                })
                .expect("serialize SendResult::Rejected terminal")
            ),
            Err(BackendError::Terminal(
                "channel_send_rejected: model_unavailable".into()
            ))
        );
    }

    #[tokio::test]
    async fn real_owner_channel_bridge_dispatches_open_bot_send_bot_outbox_to_channel_outbox() {
        let model_calls = Arc::new(AtomicUsize::new(0));
        let calls_for_mock = model_calls.clone();
        let mock = MockAiBuilder::new()
            .control(ControlPlaneConfig {
                models: vec![ModelEntry::simple("channel-fixture")],
                ..Default::default()
            })
            .handler_fn(move |request, _ctx| {
                let n = calls_for_mock.fetch_add(1, Ordering::SeqCst);
                let has_tool_result = request
                    .messages
                    .last()
                    .is_some_and(|msg| msg.role == NormalizedRole::Tool);
                if has_tool_result {
                    return TurnPlan::new()
                        .push_tool_call(format!("sleep-{n}"), "sleep", json!({}))
                        .with_usage(Usage::new(32, 8))
                        .finish(FinishReason::ToolCalls);
                }
                let user_text = request
                    .messages
                    .iter()
                    .rev()
                    .find(|msg| msg.role == NormalizedRole::User)
                    .map(|msg| msg.text.as_str())
                    .unwrap_or("");
                if user_text.contains("second turn") {
                    TurnPlan::new()
                        .push_tool_call(
                            format!("send-{n}"),
                            "SendUser",
                            json!({
                                "messageId": format!("bot-msg-{n}"),
                                "messages": [{ "text": "reply two from real owner" }]
                            }),
                        )
                        .with_usage(Usage::new(40, 12))
                        .finish(FinishReason::ToolCalls)
                } else {
                    TurnPlan::new()
                        .push_tool_call(
                            format!("send-{n}"),
                            "SendUser",
                            json!({
                                "messageId": format!("bot-msg-{n}"),
                                "messages": [
                                    { "text": "part 1 from real owner" },
                                    { "text": "part 2 from real owner" }
                                ]
                            }),
                        )
                        .with_usage(Usage::new(48, 16))
                        .finish(FinishReason::ToolCalls)
                }
            })
            .start()
            .await
            .expect("start mock ai");

        let dir = tempfile::tempdir().expect("tempdir");
        let root = Arc::new(
            RootOwner::create(
                &dir.path().join("root"),
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .expect("create root"),
        );

        let config = Arc::new(
            ConfigurationStore::for_root(root.clone())
                .await
                .expect("open config store"),
        );
        let provider = json!({
            "packageId": "maka.providers",
            "entryId": "maka.providers",
            "scope": "profile",
            "name": "openai-compatible"
        });
        let base = mock.base_url();
        let CatalogMutationResult::Committed {
            connection: Some(connection),
            ..
        } = config
            .create_connection(
                serde_json::from_value(json!({
                    "expectedCatalogRevision": 0,
                    "connection": {
                        "slug": "channel-boundary-fixture",
                        "name": "Channel Boundary Fixture",
                        "provider": provider,
                        "configuration": { "baseUrl": base },
                        "enabled": true,
                        "enabledModelIds": ["channel-fixture"],
                        "modelOverrides": {
                            "channel-fixture": { "contextWindow": 128000, "codeMode": false }
                        }
                    }
                }))
                .expect("connection input"),
            )
            .await
            .expect("create connection")
        else {
            panic!("expected committed connection");
        };
        let LoginPreparation::Ready(login) = config
            .prepare_oauth_login(
                serde_json::from_value(json!({
                    "expectedCredential": null,
                    "attemptId": Uuid::new_v4(),
                    "target": {
                        "kind": "existing",
                        "expected": {
                            "connectionId": connection.connection_id,
                            "revision": connection.revision,
                            "provider": provider,
                            "slug": "channel-boundary-fixture",
                            "configuration": { "baseUrl": base }
                        },
                        "configuration": { "baseUrl": base }
                    },
                    "authentication": {
                        "method": "api-key",
                        "input": { "apiKey": "channel-test-key" }
                    }
                }))
                .expect("login input"),
            )
            .await
            .expect("prepare credential")
        else {
            panic!("expected ready login");
        };
        assert!(login.claim().await.expect("claim login"));
        assert!(matches!(
            login
                .complete(
                    Credential {
                        secret: "channel-test-key".into(),
                        refresh_at: None,
                    },
                    1,
                )
                .await
                .expect("complete login"),
            LoginCompletion::Committed(_)
        ));
        let catalog_rev = config.catalog().await.expect("catalog").revision;
        assert!(matches!(
            config
                .set_default_target(
                    serde_json::from_value(json!({
                        "expectedCatalogRevision": catalog_rev,
                        "target": {
                            "connectionId": connection.connection_id,
                            "modelId": "channel-fixture"
                        }
                    }))
                    .expect("default target input"),
                )
                .await
                .expect("set default target"),
            CatalogMutationResult::Committed { .. }
        ));

        let mut migrations = ROOT_MIGRATIONS.to_vec();
        migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
        let store = Arc::new(
            RootStore::open(root.clone(), &migrations)
                .await
                .expect("open root store"),
        );
        let data = store.data_writer().expect("data writer");
        let state = maka_agent_state::Store::new(
            data.clone(),
            maka_agent_state::DriverDomain::new(data).expect("driver domain"),
        )
        .expect("agent state");

        let mut native = NativeRegistry::default();
        crate::provide(
            &mut native,
            Arc::new(maka_providers::catalog::Catalog::new(
                maka_providers::catalog::Snapshot::bundled().expect("bundled catalog"),
            )),
            state,
            std::env::current_exe().expect("current exe"),
        )
        .expect("provide agent");
        native
            .insert(
                "test.noop".into(),
                Arc::new(|_, _| {
                    Box::pin(async {
                        NativeActivation {
                            exports: Ok(BTreeMap::new()),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .expect("insert noop");

        let agent_pkg = test_pkg(
            "test.agent.bot",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: crate::IMPLEMENTATION.into(),
                    },
                    configuration: crate::configuration_schema().into(),
                    imports: BTreeMap::new(),
                    exports: BTreeMap::from([(
                        crate::EXPORT.into(),
                        Export {
                            contract: crate::contract(),
                            availability: Availability::Required,
                        },
                    )]),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        );
        let gateway_pkg = test_pkg(
            "test.gateway",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.noop".into(),
                    },
                    configuration: json!({ "type": "object" }).into(),
                    imports: BTreeMap::from([(
                        "agent".into(),
                        Import {
                            contract: crate::contract(),
                            cardinality: Cardinality::One,
                        },
                    )]),
                    exports: BTreeMap::new(),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        );
        let deployment = Uuid::new_v4();
        let agent_key = Uuid::from_u128(0xB07);
        let gateway_key = Uuid::from_u128(0x6A7E);
        let source = store
            .commit_application(
                deployment,
                0,
                serde_json::from_value(json!({
                    "instances": {
                        "bot": {
                            "key": agent_key,
                            "package": { "source": "pinned", "package": agent_pkg.application_ref() },
                            "usePackage": "host",
                            "configuration": {
                                "values": {
                                    "bot": true,
                                    "permissions": {
                                        "access": "read_only",
                                        "requestPermissions": false
                                    },
                                    "tools": []
                                }
                            }
                        },
                        "gateway": {
                            "key": gateway_key,
                            "package": { "source": "pinned", "package": gateway_pkg.application_ref() },
                            "usePackage": "host",
                            "bindings": {
                                "agent": [{ "kind": "instance", "path": ["bot"], "export": crate::EXPORT }]
                            }
                        }
                    }
                }))
                .expect("application spec"),
                vec![],
                vec![agent_pkg, gateway_pkg],
            )
            .await
            .expect("commit application");

        let host_config = HostConfiguration::PublicHost {
            endpoints: serde_json::from_value(json!({
                "agent": {
                    "consumer": [gateway_key],
                    "import": "agent",
                    "grant": {
                        "methods": ["botOutbox"],
                        "recovery": false
                    }
                }
            }))
            .expect("endpoints"),
            product_methods: Default::default(),
        };
        store
            .select_committed_application_launch(
                source,
                serde_json::to_value(&host_config).expect("host config json"),
            )
            .await
            .expect("select launch");

        let host = Host::open_with_options(
            store.clone(),
            deployment,
            native,
            None,
            host_config,
            Options {
                lifecycle_mode: LifecycleMode::Ephemeral,
                ..Default::default()
            },
        )
        .await
        .expect("open real host with bot Owner");

        // Configure channel pointing at the real Bot Owner instance and approve sender.
        let channel_id = Uuid::new_v4();
        let Updated::Applied {
            revision: rev1,
            generation,
        } = config
            .save_channel(
                deployment,
                Save {
                    id: channel_id,
                    expected_revision: 0,
                    installation_id: InstanceId(vec![agent_key]),
                    provider_package: TEST_PROVIDER.into(),
                    channel_kind: "boundary.test".into(),
                    enabled: true,
                    config: json!({}),
                    credential: CredentialAction::Keep,
                    reset_generation: false,
                    reset_pairings: false,
                },
                None,
            )
            .await
            .expect("save channel")
        else {
            panic!("expected applied save");
        };
        assert!(matches!(
            config
                .pair_channel(
                    deployment,
                    Pair {
                        id: channel_id,
                        expected_revision: rev1,
                        conversation_id: "conv-real".into(),
                        sender_id: "user-real".into(),
                        decision: PairingDecision::Approved,
                    },
                )
                .await
                .expect("approve sender"),
            Updated::Applied { .. }
        ));

        // Turn 1: real Owner executes openBot -> send -> SendUser (2 parts) -> bot_outbox -> channel_outbox.
        let Admission::Accepted { sequence: seq1, .. } = config
            .channel_admit(
                deployment,
                TEST_PROVIDER.into(),
                channel_id,
                generation,
                Incoming {
                    conversation_id: "conv-real".into(),
                    sender_id: "user-real".into(),
                    external_message_id: "real-msg-1".into(),
                    text: "hello real owner".into(),
                    reply_target: json!({ "chat": "conv-real", "token": "tok-1" }),
                },
            )
            .await
            .expect("admit msg 1")
        else {
            panic!("expected accepted msg 1");
        };

        let mut watch = config.subscribe_changes().expect("config watch");
        let (items1, feedback1) = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                watch.borrow_and_update();
                let OutboxPullResult::Ready { items, feedback } = config
                    .channel_outbox_pull(deployment, TEST_PROVIDER.into(), channel_id, generation, 20)
                    .await
                    .expect("pull outbox")
                else {
                    panic!("expected ready pull");
                };
                if items.len() == 2
                    && feedback
                        .iter()
                        .any(|f| f.sequence == seq1 && f.stage == FeedbackStage::Completed)
                {
                    break (items, feedback);
                }
                tokio::select! {
                    _ = watch.changed() => {}
                    _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                }
            }
        })
        .await
        .unwrap_or_else(|_| {
            let conn = rusqlite::Connection::open(dir.path().join("root/configuration-rust.sqlite"))
                .expect("open config db");
            let mut stmt = conn
                .prepare("SELECT sequence, status, session_id, agent_message_id, feedback_stage, outbox_cursor FROM channel_inbox")
                .unwrap();
            let rows: Vec<_> = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, i64>(5)?,
                    ))
                })
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            panic!(
                "timed out waiting for turn 1; model_calls={}, inbox_rows={rows:?}",
                model_calls.load(Ordering::SeqCst)
            );
        });

        assert_eq!(items1[0].text, "part 1 from real owner");
        assert_eq!(items1[1].text, "part 2 from real owner");
        assert_eq!(
            items1[0].reply_target,
            json!({ "chat": "conv-real", "token": "tok-1" })
        );
        assert!(
            feedback1
                .iter()
                .any(|f| f.sequence == seq1 && f.stage == FeedbackStage::Completed)
        );

        // Ack first chunk with rotated token and confirm second pending chunk received it.
        assert!(matches!(
            config
                .channel_outbox_ack(
                    deployment,
                    TEST_PROVIDER.into(),
                    channel_id,
                    generation,
                    items1[0].id,
                    OutboxAckOutcome::Delivered,
                    None,
                    Some(json!({ "chat": "conv-real", "token": "tok-2" })),
                )
                .await
                .expect("ack chunk 1"),
            OutboxAckResult::Updated { status, .. } if status == "delivered"
        ));
        let OutboxPullResult::Ready { items: rem1, .. } = config
            .channel_outbox_pull(deployment, TEST_PROVIDER.into(), channel_id, generation, 20)
            .await
            .expect("pull remaining chunk 1")
        else {
            panic!("expected ready pull");
        };
        assert_eq!(rem1.len(), 1);
        assert_eq!(
            rem1[0].reply_target,
            json!({ "chat": "conv-real", "token": "tok-2" })
        );
        assert!(matches!(
            config
                .channel_outbox_ack(
                    deployment,
                    TEST_PROVIDER.into(),
                    channel_id,
                    generation,
                    rem1[0].id,
                    OutboxAckOutcome::Delivered,
                    None,
                    None,
                )
                .await
                .expect("ack chunk 2"),
            OutboxAckResult::Updated { status, .. } if status == "delivered"
        ));
        assert_eq!(
            config
                .channel_feedback_ack(
                    deployment,
                    TEST_PROVIDER.into(),
                    channel_id,
                    generation,
                    seq1
                )
                .await
                .expect("ack feedback 1"),
            FenceResult::Applied
        );

        // Turn 2: reuses the opened Bot session without replaying Turn 1 messages.
        let Admission::Accepted { sequence: seq2, .. } = config
            .channel_admit(
                deployment,
                TEST_PROVIDER.into(),
                channel_id,
                generation,
                Incoming {
                    conversation_id: "conv-real".into(),
                    sender_id: "user-real".into(),
                    external_message_id: "real-msg-2".into(),
                    text: "second turn please".into(),
                    reply_target: json!({ "chat": "conv-real", "token": "tok-3" }),
                },
            )
            .await
            .expect("admit msg 2")
        else {
            panic!("expected accepted msg 2");
        };

        let items2 = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                watch.borrow_and_update();
                let OutboxPullResult::Ready { items, feedback } = config
                    .channel_outbox_pull(
                        deployment,
                        TEST_PROVIDER.into(),
                        channel_id,
                        generation,
                        20,
                    )
                    .await
                    .expect("pull outbox turn 2")
                else {
                    panic!("expected ready pull");
                };
                if items.len() == 1
                    && feedback
                        .iter()
                        .any(|f| f.sequence == seq2 && f.stage == FeedbackStage::Completed)
                {
                    break items;
                }
                tokio::select! {
                    _ = watch.changed() => {}
                    _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                }
            }
        })
        .await
        .expect("timed out waiting for real Owner channel bridge turn 2");

        assert_eq!(items2[0].text, "reply two from real owner");
        assert_eq!(
            items2[0].reply_target,
            json!({ "chat": "conv-real", "token": "tok-3" })
        );

        // Clean non-interrupt retirement exercises Owner::prepare_retirement (producer_gate)
        // once the bridge settles into Idle after Turn 2 completes.
        tokio::time::timeout(Duration::from_secs(5), async {
            while !host.retire(false, true, false).await.expect("retire host") {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("timed out waiting for clean Host retirement");
        config.shutdown().await.expect("close config");
        let panics = mock.shutdown_taking_panics().await;
        assert!(panics.is_empty(), "mock ai panicked: {panics:?}");
    }

    async fn gateway_mutate(services: &NativeServices, method: &str, payload: Value) -> Value {
        let req = services
            .request(
                Identity::Remote {
                    request_id: Uuid::new_v4(),
                },
                CancellationToken::new(),
            )
            .expect("gateway request");
        let reply = req
            .mutate(
                "agent",
                0,
                method.into(),
                payload,
                Uuid::new_v4(),
                json!({}),
                Attachments::new(),
            )
            .expect("gateway mutate")
            .await
            .expect("gateway reply");
        match reply.receipt {
            Receipt::Recorded {
                outcome:
                    OperationOutcome::Returned {
                        result: OperationResult::Success { value },
                    },
                ..
            } => value,
            other => panic!("unexpected gateway mutate receipt for {method}: {other:?}"),
        }
    }

    async fn gateway_query(services: &NativeServices, method: &str, payload: Value) -> Value {
        let req = services
            .request(
                Identity::Remote {
                    request_id: Uuid::new_v4(),
                },
                CancellationToken::new(),
            )
            .expect("gateway request");
        req.call("agent", 0, method.into(), payload, Attachments::new())
            .expect("gateway query")
            .await
            .expect("gateway reply")
    }

    async fn wait_bot_run_completed(services: &NativeServices, session_id: &str, message_id: &str) {
        let target = json!({ "kind": "message", "messageId": message_id });
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let work = gateway_query(
                    services,
                    "work",
                    json!({ "sessionId": session_id, "target": target }),
                )
                .await;
                if work["kind"] == "delivered" {
                    let state = work["execution"]["state"]["kind"].as_str().unwrap_or("");
                    if state == "completed" {
                        break;
                    }
                    assert!(
                        matches!(state, "admitted" | "running" | "waiting"),
                        "unexpected bot run state: {work}"
                    );
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("timed out waiting for bot run completion");
    }

    async fn open_proactive_test_host(
        store: Arc<RootStore>,
        deployment: Uuid,
        host_config: HostConfiguration,
    ) -> (Arc<Host>, NativeServices) {
        let data = store.data_writer().expect("data writer");
        let state = maka_agent_state::Store::new(
            data.clone(),
            maka_agent_state::DriverDomain::new(data).expect("driver domain"),
        )
        .expect("agent state");
        let (tx, rx) = tokio::sync::oneshot::channel();
        let tx = Arc::new(tokio::sync::Mutex::new(Some(tx)));
        let mut native = NativeRegistry::default();
        crate::provide(
            &mut native,
            Arc::new(maka_providers::catalog::Catalog::new(
                maka_providers::catalog::Snapshot::bundled().expect("bundled catalog"),
            )),
            state,
            std::env::current_exe().expect("current exe"),
        )
        .expect("provide agent");
        native
            .insert(
                "test.gateway".into(),
                Arc::new(move |ctx, _| {
                    let tx = tx.clone();
                    Box::pin(async move {
                        if let Some(sender) = tx.lock().await.take() {
                            let _ = sender.send(ctx.services());
                        }
                        NativeActivation {
                            exports: Ok(BTreeMap::new()),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .expect("insert gateway");
        let host = Host::open_with_options(
            store,
            deployment,
            native,
            None,
            host_config,
            Options {
                lifecycle_mode: LifecycleMode::Ephemeral,
                ..Default::default()
            },
        )
        .await
        .expect("open real host");
        let services = rx.await.expect("gateway services");
        (host, services)
    }

    #[test]
    fn proactive_message_origin_allowlist_covers_all_variants() {
        use super::super::bot::is_proactive_message_origin;
        use maka_agent_facts::{
            durable::{ExecutionIdentity, RunId},
            message::MessageOrigin,
            room::RoomAuthor,
        };

        assert!(!is_proactive_message_origin(None));
        assert!(!is_proactive_message_origin(Some(&MessageOrigin::Room {
            root_id: None,
            session_id: "room-1".into(),
            message_id: "m-1".into(),
            author: RoomAuthor::Human,
            reply_to: None,
            mentions: vec![],
            hop_count: None,
        })));
        assert!(!is_proactive_message_origin(Some(
            &MessageOrigin::Session {
                execution: ExecutionIdentity {
                    session_id: "s-peer".into(),
                    turn_id: "t-peer".into(),
                    run_id: RunId::new(),
                },
                hop_count: None,
            }
        )));
        assert!(!is_proactive_message_origin(Some(
            &MessageOrigin::CrossRoot {
                root_id: "remote-root".into(),
                session_id: Some("s-remote".into()),
                hop_count: 1,
            }
        )));

        assert!(is_proactive_message_origin(Some(
            &MessageOrigin::BotWorker {
                session_id: "w-1".into(),
            }
        )));
        assert!(is_proactive_message_origin(Some(
            &MessageOrigin::SessionCompletion {
                session_id: "w-2".into(),
                message_id: "m-2".into(),
            }
        )));
        assert!(is_proactive_message_origin(Some(
            &MessageOrigin::Automation {
                automation_id: "auto-1".into(),
                title: "Daily".into(),
            }
        )));
        assert!(is_proactive_message_origin(Some(&MessageOrigin::Goal {
            goal_id: "goal-1".into(),
            objective: "Ship".into(),
        })));
        assert!(is_proactive_message_origin(Some(
            &MessageOrigin::DiscoveryReport {
                session_id: "disc-1".into(),
            }
        )));
    }

    #[tokio::test]
    async fn real_owner_channel_bridge_routes_proactive_send_user_with_rotation_fencing_and_restart()
     {
        let model_calls = Arc::new(AtomicUsize::new(0));
        let calls_for_mock = model_calls.clone();
        let inflight_started = Arc::new(tokio::sync::Notify::new());
        let inflight_release = Arc::new(tokio::sync::Notify::new());
        let inflight_count = Arc::new(AtomicUsize::new(0));
        let started_for_mock = inflight_started.clone();
        let release_for_mock = inflight_release.clone();
        let count_for_mock = inflight_count.clone();
        let worker_backend: Arc<std::sync::OnceLock<Value>> = Arc::new(std::sync::OnceLock::new());
        let backend_for_mock = worker_backend.clone();

        fn extract_created_session(value: &Value) -> Option<(String, String)> {
            match value {
                Value::Object(map) => {
                    if let Some(Value::Object(session)) = map.get("session")
                        && let Some(Value::String(id)) = session.get("id")
                    {
                        let title = session
                            .get("title")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        return Some((id.clone(), title));
                    }
                    map.values().find_map(extract_created_session)
                }
                Value::Array(items) => items.iter().find_map(extract_created_session),
                _ => None,
            }
        }

        let mock = MockAiBuilder::new()
            .control(ControlPlaneConfig {
                models: vec![ModelEntry::simple("channel-proactive-fixture")],
                ..Default::default()
            })
            .handler_async(move |request, _ctx| {
                let calls_for_mock = calls_for_mock.clone();
                let started_for_mock = started_for_mock.clone();
                let release_for_mock = release_for_mock.clone();
                let count_for_mock = count_for_mock.clone();
                let backend_for_mock = backend_for_mock.clone();
                async move {
                    let n = calls_for_mock.fetch_add(1, Ordering::SeqCst);
                    let user_text = request
                        .messages
                        .iter()
                        .rev()
                        .find(|msg| msg.role == NormalizedRole::User)
                        .map(|msg| msg.text.as_str())
                        .unwrap_or("");

                    let last_msg = request.messages.last();
                    if let Some(tool_msg) = last_msg.filter(|m| m.role == NormalizedRole::Tool) {
                        if tool_msg
                            .tool_call_id
                            .as_deref()
                            .is_some_and(|id| id.starts_with("tsearch-"))
                        {
                            let title = if user_text.contains("spawn worker alpha") {
                                "worker-alpha"
                            } else {
                                "worker-beta"
                            };
                            return Some(
                                TurnPlan::new()
                                    .push_tool_call(
                                        format!("screate-{n}"),
                                        "SessionCreate",
                                        json!({ "title": title }),
                                    )
                                    .with_usage(Usage::new(40, 16))
                                    .finish(FinishReason::ToolCalls),
                            );
                        }
                        if tool_msg
                            .tool_call_id
                            .as_deref()
                            .is_some_and(|id| id.starts_with("screate-"))
                            && let Ok(parsed) = serde_json::from_str::<Value>(&tool_msg.text)
                            && let Some((worker_id, title)) = extract_created_session(&parsed)
                        {
                            let mut send_args = if title.contains("alpha") {
                                json!({
                                    "sessionId": worker_id,
                                    "message": "compute alpha worker task",
                                    "onComplete": "none"
                                })
                            } else {
                                json!({
                                    "sessionId": worker_id,
                                    "message": "compute beta worker task",
                                    "onComplete": "notify_caller"
                                })
                            };
                            if let Some(backend) = backend_for_mock.get() {
                                send_args["backend"] = backend.clone();
                            }
                            return Some(
                                TurnPlan::new()
                                    .push_tool_call(format!("ssend-{n}"), "SessionSend", send_args)
                                    .with_usage(Usage::new(40, 16))
                                    .finish(FinishReason::ToolCalls),
                            );
                        }
                        return Some(
                            TurnPlan::new()
                                .push_tool_call(format!("sleep-{n}"), "sleep", json!({}))
                                .with_usage(Usage::new(32, 8))
                                .finish(FinishReason::ToolCalls),
                        );
                    }

                    // Ordinary child worker turns finish with plain assistant text.
                    if user_text.contains("compute alpha worker task") {
                        return Some(
                            TurnPlan::text("alpha computed")
                                .with_usage(Usage::new(32, 12))
                                .finish(FinishReason::Stop),
                        );
                    }
                    if user_text.contains("compute beta worker task") {
                        return Some(
                            TurnPlan::text("beta computed")
                                .with_usage(Usage::new(32, 12))
                                .finish(FinishReason::Stop),
                        );
                    }

                    // Bot spawning background workers (no SendUser in the spawning turn).
                    if user_text.contains("spawn worker alpha")
                        || user_text.contains("spawn worker beta")
                    {
                        if request
                            .tools
                            .iter()
                            .any(|tool| tool.name == "SessionCreate")
                        {
                            let title = if user_text.contains("spawn worker alpha") {
                                "worker-alpha"
                            } else {
                                "worker-beta"
                            };
                            return Some(
                                TurnPlan::new()
                                    .push_tool_call(
                                        format!("screate-{n}"),
                                        "SessionCreate",
                                        json!({ "title": title }),
                                    )
                                    .with_usage(Usage::new(40, 16))
                                    .finish(FinishReason::ToolCalls),
                            );
                        }
                        return Some(
                            TurnPlan::new()
                                .push_tool_call(
                                    format!("tsearch-{n}"),
                                    "tool_search",
                                    json!({ "query": "SessionCreate SessionSend", "limit": 2 }),
                                )
                                .with_usage(Usage::new(40, 16))
                                .finish(FinishReason::ToolCalls),
                        );
                    }

                    // P0-1 barrier: pause in-flight inbound turns until test denies/removes them.
                    if user_text.contains("inbound denied-inflight")
                        || user_text.contains("inbound removed-inflight")
                    {
                        count_for_mock.fetch_add(1, Ordering::SeqCst);
                        started_for_mock.notify_waiters();
                        release_for_mock.notified().await;
                        let tag = if user_text.contains("denied-inflight") {
                            "denied-inflight"
                        } else {
                            "removed-inflight"
                        };
                        return Some(
                            TurnPlan::new()
                                .push_tool_call(
                                    format!("send-{n}"),
                                    "SendUser",
                                    json!({
                                        "messageId": format!("{tag}-{n}"),
                                        "messages": [{ "text": format!("private reply for {tag}") }]
                                    }),
                                )
                                .with_usage(Usage::new(64, 24))
                                .finish(FinishReason::ToolCalls),
                        );
                    }

                    let (msg_id, reply) = if user_text.contains("\"kind\":\"bot_worker\"") {
                        ("wake-alpha", "proactive worker alpha done")
                    } else if user_text.contains("\"kind\":\"session_completion\"") {
                        ("wake-beta", "proactive worker beta after restart")
                    } else if user_text.contains("historical desktop") {
                        ("hist-1", "old desktop history before pairing")
                    } else if user_text.contains("desktop private")
                        || user_text.contains("desktop after restart")
                    {
                        ("desk-priv", "desktop private reply must stay off im")
                    } else if user_text.contains("inbound approved") {
                        ("in-approved", "inbound reply once")
                    } else if user_text.contains("inbound disabled-soon") {
                        ("in-disabled", "reply on disabled account")
                    } else {
                        ("fallback", "unexpected prompt")
                    };
                    Some(
                        TurnPlan::new()
                            .push_tool_call(
                                format!("send-{n}"),
                                "SendUser",
                                json!({
                                    "messageId": format!("{msg_id}-{n}"),
                                    "messages": [{ "text": reply }]
                                }),
                            )
                            .with_usage(Usage::new(64, 24))
                            .finish(FinishReason::ToolCalls),
                    )
                }
            })
            .start()
            .await
            .expect("start mock ai");

        let dir = tempfile::tempdir().expect("tempdir");
        let root_dir = dir.path().join("root");
        let root = Arc::new(
            RootOwner::create(
                &root_dir,
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .expect("create root"),
        );
        let config = Arc::new(
            ConfigurationStore::for_root(root.clone())
                .await
                .expect("open config store"),
        );

        let provider = json!({
            "packageId": "maka.providers",
            "entryId": "maka.providers",
            "scope": "profile",
            "name": "openai-compatible"
        });
        let base = mock.base_url();
        let CatalogMutationResult::Committed {
            connection: Some(connection),
            ..
        } = config
            .create_connection(
                serde_json::from_value(json!({
                    "expectedCatalogRevision": 0,
                    "connection": {
                        "slug": "channel-proactive-fixture",
                        "name": "Channel Proactive Fixture",
                        "provider": provider,
                        "configuration": { "baseUrl": base },
                        "enabled": true,
                        "enabledModelIds": ["channel-proactive-fixture"],
                        "modelOverrides": {
                            "channel-proactive-fixture": { "contextWindow": 128000, "codeMode": false }
                        }
                    }
                }))
                .expect("create connection input"),
            )
            .await
            .expect("create connection")
        else {
            panic!("expected committed connection");
        };
        let LoginPreparation::Ready(login) = config
            .prepare_oauth_login(
                serde_json::from_value(json!({
                    "expectedCredential": null,
                    "attemptId": Uuid::new_v4(),
                    "target": {
                        "kind": "existing",
                        "expected": {
                            "connectionId": connection.connection_id,
                            "revision": connection.revision,
                            "provider": provider,
                            "slug": "channel-proactive-fixture",
                            "configuration": { "baseUrl": base }
                        },
                        "configuration": { "baseUrl": base }
                    },
                    "authentication": {
                        "method": "api-key",
                        "input": { "apiKey": "channel-test-key" }
                    }
                }))
                .expect("login input"),
            )
            .await
            .expect("prepare credential")
        else {
            panic!("expected ready login");
        };
        assert!(login.claim().await.expect("claim login"));
        assert!(matches!(
            login
                .complete(
                    Credential {
                        secret: "channel-test-key".into(),
                        refresh_at: None,
                    },
                    1,
                )
                .await
                .expect("complete login"),
            LoginCompletion::Committed(_)
        ));
        let catalog_rev = config.catalog().await.expect("catalog").revision;
        assert!(matches!(
            config
                .set_default_target(
                    serde_json::from_value(json!({
                        "expectedCatalogRevision": catalog_rev,
                        "target": {
                            "connectionId": connection.connection_id,
                            "modelId": "channel-proactive-fixture"
                        }
                    }))
                    .expect("default target input"),
                )
                .await
                .expect("set default target"),
            CatalogMutationResult::Committed { .. }
        ));

        let mut migrations = ROOT_MIGRATIONS.to_vec();
        migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
        let store = Arc::new(
            RootStore::open(root.clone(), &migrations)
                .await
                .expect("open root store"),
        );

        let agent_pkg = test_pkg(
            "test.agent.bot",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: crate::IMPLEMENTATION.into(),
                    },
                    configuration: crate::configuration_schema().into(),
                    imports: BTreeMap::new(),
                    exports: BTreeMap::from([(
                        crate::EXPORT.into(),
                        Export {
                            contract: crate::contract(),
                            availability: Availability::Required,
                        },
                    )]),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        );
        let gateway_pkg = test_pkg(
            "test.gateway",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.gateway".into(),
                    },
                    configuration: json!({ "type": "object" }).into(),
                    imports: BTreeMap::from([(
                        "agent".into(),
                        Import {
                            contract: crate::contract(),
                            cardinality: Cardinality::One,
                        },
                    )]),
                    exports: BTreeMap::new(),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        );
        let deployment = Uuid::new_v4();
        let agent_key = Uuid::from_u128(0xB071);
        let gateway_key = Uuid::from_u128(0x6A7F);
        let source = store
            .commit_application(
                deployment,
                0,
                serde_json::from_value(json!({
                    "instances": {
                        "bot": {
                            "key": agent_key,
                            "package": { "source": "pinned", "package": agent_pkg.application_ref() },
                            "usePackage": "host",
                            "configuration": {
                                "values": {
                                    "bot": true,
                                    "permissions": {
                                        "access": "read_only",
                                        "requestPermissions": false
                                    },
                                    "tools": [
                                        {
                                            "target": { "kind": "export", "name": crate::EXPORT },
                                            "method": "sessionCreate",
                                            "name": "SessionCreate",
                                            "description": "Create worker session",
                                            "result": "json",
                                            "confirmation": "preapproved",
                                            "nestable": true
                                        },
                                        {
                                            "target": { "kind": "export", "name": crate::EXPORT },
                                            "method": "sessionSend",
                                            "name": "SessionSend",
                                            "description": "Send message to worker session",
                                            "result": "json",
                                            "confirmation": "preapproved",
                                            "nestable": true
                                        }
                                    ]
                                }
                            }
                        },
                        "gateway": {
                            "key": gateway_key,
                            "package": { "source": "pinned", "package": gateway_pkg.application_ref() },
                            "usePackage": "host",
                            "bindings": {
                                "agent": [{ "kind": "instance", "path": ["bot"], "export": crate::EXPORT }]
                            }
                        }
                    }
                }))
                .expect("application spec"),
                vec![],
                vec![agent_pkg, gateway_pkg],
            )
            .await
            .expect("commit application");

        let host_config = HostConfiguration::PublicHost {
            endpoints: serde_json::from_value(json!({
                "agent": {
                    "consumer": [gateway_key],
                    "import": "agent",
                    "grant": {
                        "methods": ["openBot", "send", "work", "botOutbox"],
                        "recovery": false
                    }
                }
            }))
            .expect("endpoints"),
            product_methods: Default::default(),
        };
        store
            .select_committed_application_launch(
                source,
                serde_json::to_value(&host_config).expect("host config json"),
            )
            .await
            .expect("select launch");

        let (host1, services1) =
            open_proactive_test_host(store.clone(), deployment, host_config.clone()).await;

        // Phase 1: Produce historical Bot SendUser BEFORE any channel is configured/paired.
        let bot_session = parse_bot_opened(gateway_mutate(&services1, "openBot", json!({})).await)
            .expect("openBot");
        let default_backend = serde_json::to_value(BackendPreference::model(
            ModelSelection {
                service_tier: None,
                connection_id: connection.connection_id.clone(),
                model_id: "channel-proactive-fixture".into(),
            },
            None,
        ))
        .expect("serialize backend preference");
        let _ = worker_backend.set(default_backend.clone());
        let hist_msg = parse_send_result(
            gateway_mutate(
                &services1,
                "send",
                json!({
                    "sessionId": bot_session,
                    "message": "historical desktop prompt",
                    "delivery": "queue",
                    "backend": default_backend,
                }),
            )
            .await,
        )
        .expect("send historical");
        wait_bot_run_completed(&services1, &bot_session, &hist_msg).await;
        let pre_outbox = gateway_query(
            &services1,
            "botOutbox",
            json!({ "sessionId": bot_session, "after": 0, "limit": 10 }),
        )
        .await;
        assert_eq!(pre_outbox["through"].as_u64(), Some(1));

        // Phase 2: Configure three channel accounts bound to the same Bot installation.
        let ch_enabled = Uuid::new_v4();
        let Updated::Applied {
            revision: mut ch1_rev,
            generation: ch1_gen,
        } = config
            .save_channel(
                deployment,
                Save {
                    id: ch_enabled,
                    expected_revision: 0,
                    installation_id: InstanceId(vec![agent_key]),
                    provider_package: TEST_PROVIDER.into(),
                    channel_kind: "boundary.test".into(),
                    enabled: true,
                    config: json!({}),
                    credential: CredentialAction::Keep,
                    reset_generation: false,
                    reset_pairings: false,
                },
                None,
            )
            .await
            .expect("save ch_enabled")
        else {
            panic!("expected applied save ch_enabled");
        };
        for (conv, sender) in [
            ("conv-approved", "user-approved"),
            ("conv-never-spoke", "user-never-spoke"),
            ("conv-denied", "user-denied"),
        ] {
            let Updated::Applied { revision, .. } = config
                .pair_channel(
                    deployment,
                    Pair {
                        id: ch_enabled,
                        expected_revision: ch1_rev,
                        conversation_id: conv.into(),
                        sender_id: sender.into(),
                        decision: PairingDecision::Approved,
                    },
                )
                .await
                .expect("approve sender")
            else {
                panic!("expected approved {sender}");
            };
            ch1_rev = revision;
        }
        assert_eq!(
            config
                .channel_admit(
                    deployment,
                    TEST_PROVIDER.into(),
                    ch_enabled,
                    ch1_gen,
                    Incoming {
                        conversation_id: "conv-unpaired".into(),
                        sender_id: "user-unpaired".into(),
                        external_message_id: "unpaired-1".into(),
                        text: "stranger".into(),
                        reply_target: json!({ "chat": "conv-unpaired" }),
                    },
                )
                .await
                .expect("admit unpaired"),
            Admission::PairingRequired
        );

        let ch_disabled = Uuid::new_v4();
        let Updated::Applied {
            revision: ch2_rev1,
            generation: ch2_gen,
        } = config
            .save_channel(
                deployment,
                Save {
                    id: ch_disabled,
                    expected_revision: 0,
                    installation_id: InstanceId(vec![agent_key]),
                    provider_package: TEST_PROVIDER.into(),
                    channel_kind: "boundary.test".into(),
                    enabled: true,
                    config: json!({}),
                    credential: CredentialAction::Keep,
                    reset_generation: false,
                    reset_pairings: false,
                },
                None,
            )
            .await
            .expect("save ch_disabled")
        else {
            panic!("expected applied save ch_disabled");
        };
        let Updated::Applied {
            revision: ch2_rev2, ..
        } = config
            .pair_channel(
                deployment,
                Pair {
                    id: ch_disabled,
                    expected_revision: ch2_rev1,
                    conversation_id: "conv-disabled".into(),
                    sender_id: "user-disabled".into(),
                    decision: PairingDecision::Approved,
                },
            )
            .await
            .expect("approve user-disabled")
        else {
            panic!("expected approved user-disabled");
        };

        let ch_removed = Uuid::new_v4();
        let Updated::Applied {
            revision: ch3_rev1,
            generation: ch3_gen,
        } = config
            .save_channel(
                deployment,
                Save {
                    id: ch_removed,
                    expected_revision: 0,
                    installation_id: InstanceId(vec![agent_key]),
                    provider_package: TEST_PROVIDER.into(),
                    channel_kind: "boundary.test".into(),
                    enabled: true,
                    config: json!({}),
                    credential: CredentialAction::Keep,
                    reset_generation: false,
                    reset_pairings: false,
                },
                None,
            )
            .await
            .expect("save ch_removed")
        else {
            panic!("expected applied save ch_removed");
        };
        let Updated::Applied {
            revision: ch3_rev2, ..
        } = config
            .pair_channel(
                deployment,
                Pair {
                    id: ch_removed,
                    expected_revision: ch3_rev1,
                    conversation_id: "conv-removed".into(),
                    sender_id: "user-removed".into(),
                    decision: PairingDecision::Approved,
                },
            )
            .await
            .expect("approve user-removed")
        else {
            panic!("expected approved user-removed");
        };

        // Phase 3: Inbound turns on ch_enabled & ch_disabled (verifies no history flood,
        // single delivery, cross-account isolation, and next_reply_target rotation).
        let Admission::Accepted {
            sequence: seq_approved,
            ..
        } = config
            .channel_admit(
                deployment,
                TEST_PROVIDER.into(),
                ch_enabled,
                ch1_gen,
                Incoming {
                    conversation_id: "conv-approved".into(),
                    sender_id: "user-approved".into(),
                    external_message_id: "in-1".into(),
                    text: "inbound approved".into(),
                    reply_target: json!({ "chat": "conv-approved", "token": "tok-1" }),
                },
            )
            .await
            .expect("admit approved")
        else {
            panic!("expected accepted approved");
        };
        let Admission::Accepted {
            sequence: seq_disabled,
            ..
        } = config
            .channel_admit(
                deployment,
                TEST_PROVIDER.into(),
                ch_disabled,
                ch2_gen,
                Incoming {
                    conversation_id: "conv-disabled".into(),
                    sender_id: "user-disabled".into(),
                    external_message_id: "in-2".into(),
                    text: "inbound disabled-soon".into(),
                    reply_target: json!({ "chat": "conv-disabled", "token": "tok-disabled" }),
                },
            )
            .await
            .expect("admit disabled-soon")
        else {
            panic!("expected accepted disabled-soon");
        };

        let mut watch = config.subscribe_changes().expect("config watch");
        let ch1_inbound_items = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                watch.borrow_and_update();
                let OutboxPullResult::Ready { items, feedback } = config
                    .channel_outbox_pull(deployment, TEST_PROVIDER.into(), ch_enabled, ch1_gen, 20)
                    .await
                    .expect("pull ch_enabled inbound")
                else {
                    panic!("expected ready ch_enabled");
                };
                if !items.is_empty()
                    && feedback
                        .iter()
                        .any(|f| f.sequence == seq_approved && f.stage == FeedbackStage::Completed)
                {
                    break items;
                }
                tokio::select! {
                    _ = watch.changed() => {}
                    _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                }
            }
        })
        .await
        .expect("timed out waiting for ch_enabled inbound turn");

        let ch2_inbound_items = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                watch.borrow_and_update();
                let OutboxPullResult::Ready { items, feedback } = config
                    .channel_outbox_pull(deployment, TEST_PROVIDER.into(), ch_disabled, ch2_gen, 20)
                    .await
                    .expect("pull ch_disabled inbound")
                else {
                    panic!("expected ready ch_disabled");
                };
                if !items.is_empty()
                    && feedback
                        .iter()
                        .any(|f| f.sequence == seq_disabled && f.stage == FeedbackStage::Completed)
                {
                    break items;
                }
                tokio::select! {
                    _ = watch.changed() => {}
                    _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                }
            }
        })
        .await
        .expect("timed out waiting for ch_disabled inbound turn");

        assert_eq!(ch1_inbound_items.len(), 1);
        assert_eq!(ch1_inbound_items[0].inbox_sequence, seq_approved);
        assert_eq!(ch1_inbound_items[0].sender_id, "user-approved");
        assert_eq!(ch1_inbound_items[0].text, "inbound reply once");
        assert_eq!(
            ch1_inbound_items[0].reply_target,
            json!({ "chat": "conv-approved", "token": "tok-1" })
        );
        assert_eq!(ch2_inbound_items.len(), 1);
        assert_eq!(ch2_inbound_items[0].inbox_sequence, seq_disabled);

        // Ack user-approved with rotated next_reply_target and ack feedback (wiping channel_inbox.reply_target).
        assert!(matches!(
            config
                .channel_outbox_ack(
                    deployment,
                    TEST_PROVIDER.into(),
                    ch_enabled,
                    ch1_gen,
                    ch1_inbound_items[0].id,
                    OutboxAckOutcome::Delivered,
                    None,
                    Some(json!({ "chat": "conv-approved", "token": "tok-rot-1" })),
                )
                .await
                .expect("ack approved inbound"),
            OutboxAckResult::Updated { status, .. } if status == "delivered"
        ));
        assert_eq!(
            config
                .channel_feedback_ack(
                    deployment,
                    TEST_PROVIDER.into(),
                    ch_enabled,
                    ch1_gen,
                    seq_approved,
                )
                .await
                .expect("ack ch_enabled feedback"),
            FenceResult::Applied
        );
        assert!(matches!(
            config
                .channel_outbox_ack(
                    deployment,
                    TEST_PROVIDER.into(),
                    ch_disabled,
                    ch2_gen,
                    ch2_inbound_items[0].id,
                    OutboxAckOutcome::Delivered,
                    None,
                    None,
                )
                .await
                .expect("ack ch_disabled inbound"),
            OutboxAckResult::Updated { status, .. } if status == "delivered"
        ));
        // Disable ch_disabled before any proactive wakes occur.
        assert!(matches!(
            config
                .save_channel(
                    deployment,
                    Save {
                        id: ch_disabled,
                        expected_revision: ch2_rev2,
                        installation_id: InstanceId(vec![agent_key]),
                        provider_package: TEST_PROVIDER.into(),
                        channel_kind: "boundary.test".into(),
                        enabled: false,
                        config: json!({}),
                        credential: CredentialAction::Keep,
                        reset_generation: false,
                        reset_pairings: false,
                    },
                    None,
                )
                .await
                .expect("disable ch_disabled"),
            Updated::Applied { .. }
        ));

        // Phase 4 (P1-1): Desktop UI interactive conversation (origin: None) MUST NOT broadcast to IM.
        let desk_msg = parse_send_result(
            gateway_mutate(
                &services1,
                "send",
                json!({
                    "sessionId": bot_session,
                    "message": "desktop private conversation",
                    "delivery": "queue",
                    "backend": default_backend,
                }),
            )
            .await,
        )
        .expect("send desktop private");
        wait_bot_run_completed(&services1, &bot_session, &desk_msg).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let OutboxPullResult::Ready {
            items: after_desktop,
            ..
        } = config
            .channel_outbox_pull(deployment, TEST_PROVIDER.into(), ch_enabled, ch1_gen, 20)
            .await
            .expect("pull after desktop")
        else {
            panic!("expected ready after desktop");
        };
        assert!(
            after_desktop.is_empty(),
            "Desktop UI interactive SendUser must never broadcast to paired IM channels: {after_desktop:?}"
        );

        // Phase 5 (P0-1): Deny user-denied AND remove sibling account ch_removed while their
        // inbound Bot turns are in-flight; their private SendUser replies must NEVER leak to user-approved.
        assert!(matches!(
            config
                .channel_admit(
                    deployment,
                    TEST_PROVIDER.into(),
                    ch_enabled,
                    ch1_gen,
                    Incoming {
                        conversation_id: "conv-denied".into(),
                        sender_id: "user-denied".into(),
                        external_message_id: "in-deny-inflight".into(),
                        text: "inbound denied-inflight".into(),
                        reply_target: json!({ "chat": "conv-denied", "token": "tok-deny" }),
                    },
                )
                .await
                .expect("admit denied-inflight"),
            Admission::Accepted { .. }
        ));
        // Wait for the denied-inflight turn to reach the model, then immediately Deny user-denied.
        tokio::time::timeout(Duration::from_secs(15), async {
            while inflight_count.load(Ordering::SeqCst) < 1 {
                inflight_started.notified().await;
            }
        })
        .await
        .expect("timed out waiting for denied-inflight model call");
        assert!(matches!(
            config
                .pair_channel(
                    deployment,
                    Pair {
                        id: ch_enabled,
                        expected_revision: ch1_rev,
                        conversation_id: "conv-denied".into(),
                        sender_id: "user-denied".into(),
                        decision: PairingDecision::Denied,
                    },
                )
                .await
                .expect("deny user-denied in-flight"),
            Updated::Applied { .. }
        ));
        inflight_release.notify_waiters();

        // Wait until the denied turn's SendUser is recorded in bot_outbox.
        let through_before_removed = tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let outbox = gateway_query(
                    &services1,
                    "botOutbox",
                    json!({ "sessionId": bot_session, "after": 0, "limit": 0 }),
                )
                .await;
                let through = outbox["through"].as_u64().unwrap_or(0);
                if through >= 5 {
                    break through;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .expect("timed out waiting for denied turn SendUser in bot_outbox");

        // Now trigger inbound on sibling account ch_removed, remove ch_removed (wiping its
        // channel_inbox rows) while its turn is in-flight, and let it write SendUser.
        assert!(matches!(
            config
                .channel_admit(
                    deployment,
                    TEST_PROVIDER.into(),
                    ch_removed,
                    ch3_gen,
                    Incoming {
                        conversation_id: "conv-removed".into(),
                        sender_id: "user-removed".into(),
                        external_message_id: "in-remove-inflight".into(),
                        text: "inbound removed-inflight".into(),
                        reply_target: json!({ "chat": "conv-removed", "token": "tok-rem" }),
                    },
                )
                .await
                .expect("admit removed-inflight"),
            Admission::Accepted { .. }
        ));
        tokio::time::timeout(Duration::from_secs(15), async {
            while inflight_count.load(Ordering::SeqCst) < 2 {
                inflight_started.notified().await;
            }
        })
        .await
        .expect("timed out waiting for removed-inflight model call");
        assert!(matches!(
            config
                .remove_channel(
                    deployment,
                    Remove {
                        id: ch_removed,
                        expected_revision: ch3_rev2,
                    },
                )
                .await
                .expect("remove ch_removed in-flight"),
            Updated::Applied { .. }
        ));
        inflight_release.notify_waiters();

        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let outbox = gateway_query(
                    &services1,
                    "botOutbox",
                    json!({ "sessionId": bot_session, "after": 0, "limit": 0 }),
                )
                .await;
                if outbox["through"].as_u64().unwrap_or(0) > through_before_removed {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .expect("timed out waiting for removed account turn SendUser in bot_outbox");
        tokio::time::sleep(Duration::from_millis(200)).await;

        let OutboxPullResult::Ready {
            items: after_revocations,
            ..
        } = config
            .channel_outbox_pull(deployment, TEST_PROVIDER.into(), ch_enabled, ch1_gen, 20)
            .await
            .expect("pull after deny/remove")
        else {
            panic!("expected ready after deny/remove");
        };
        assert!(
            after_revocations.is_empty(),
            "In-flight denied/removed inbound replies must never leak to other pairings: {after_revocations:?}"
        );

        // Phase 6: Real background worker wake (SessionCreate -> SessionSend(onComplete: none) -> sleep
        // -> worker finishes -> bot/wake.rs MessageOrigin::BotWorker -> SendUser) MUST route ONLY to
        // user-approved with rotated tok-rot-1.
        let spawn_alpha = parse_send_result(
            gateway_mutate(
                &services1,
                "send",
                json!({
                    "sessionId": bot_session,
                    "message": "spawn worker alpha",
                    "delivery": "queue",
                    "backend": default_backend,
                }),
            )
            .await,
        )
        .expect("send spawn worker alpha");
        wait_bot_run_completed(&services1, &bot_session, &spawn_alpha).await;

        let pro1_items = tokio::time::timeout(Duration::from_secs(25), async {
            loop {
                watch.borrow_and_update();
                let OutboxPullResult::Ready { items, .. } = config
                    .channel_outbox_pull(deployment, TEST_PROVIDER.into(), ch_enabled, ch1_gen, 20)
                    .await
                    .expect("pull proactive worker alpha")
                else {
                    panic!("expected ready pull proactive 1");
                };
                if !items.is_empty() {
                    break items;
                }
                tokio::select! {
                    _ = watch.changed() => {}
                    _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                }
            }
        })
        .await
        .expect("timed out waiting for real BotWorker proactive delivery");

        assert_eq!(pro1_items.len(), 1);
        assert_eq!(pro1_items[0].inbox_sequence, 0);
        assert_eq!(pro1_items[0].conversation_id, "conv-approved");
        assert_eq!(pro1_items[0].sender_id, "user-approved");
        assert_eq!(pro1_items[0].text, "proactive worker alpha done");
        assert_eq!(
            pro1_items[0].reply_target,
            json!({ "chat": "conv-approved", "token": "tok-rot-1" })
        );

        // Rotate reply_target a second time on proactive delivery ack.
        assert!(matches!(
            config
                .channel_outbox_ack(
                    deployment,
                    TEST_PROVIDER.into(),
                    ch_enabled,
                    ch1_gen,
                    pro1_items[0].id,
                    OutboxAckOutcome::Delivered,
                    None,
                    Some(json!({ "chat": "conv-approved", "token": "tok-rot-2" })),
                )
                .await
                .expect("ack proactive 1"),
            OutboxAckResult::Updated { status, .. } if status == "delivered"
        ));

        {
            let conn = rusqlite::Connection::open(root_dir.join("configuration-rust.sqlite"))
                .expect("open config sqlite");
            let disabled_proactive: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM channel_outbox WHERE account_id = ? AND inbox_sequence IS NULL",
                    [ch_disabled.to_string()],
                    |r| r.get(0),
                )
                .expect("count disabled proactive");
            assert_eq!(disabled_proactive, 0);
        }

        // Phase 7: Simulate Host restart — retire host1 cleanly and open host2 on the same stores.
        tokio::time::timeout(Duration::from_secs(5), async {
            while !host1
                .retire(false, true, false)
                .await
                .expect("retire host1")
            {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("timed out retiring host1");

        let (host2, services2) =
            open_proactive_test_host(store.clone(), deployment, host_config).await;

        // Verify zero duplicate re-delivery after restart AND Desktop interactive still stays off IM.
        let desk_after = parse_send_result(
            gateway_mutate(
                &services2,
                "send",
                json!({
                    "sessionId": bot_session,
                    "message": "desktop after restart",
                    "delivery": "queue",
                    "backend": default_backend,
                }),
            )
            .await,
        )
        .expect("send desktop after restart");
        wait_bot_run_completed(&services2, &bot_session, &desk_after).await;
        tokio::time::sleep(Duration::from_millis(250)).await;
        let OutboxPullResult::Ready {
            items: after_restart_idle,
            ..
        } = config
            .channel_outbox_pull(deployment, TEST_PROVIDER.into(), ch_enabled, ch1_gen, 20)
            .await
            .expect("pull after restart")
        else {
            panic!("expected ready after restart");
        };
        assert!(
            after_restart_idle.is_empty(),
            "Host restart + Desktop turn must not produce IM deliveries: {after_restart_idle:?}"
        );

        // New real SessionCompletion wake after restart routes immediately with tok-rot-2.
        let spawn_beta = parse_send_result(
            gateway_mutate(
                &services2,
                "send",
                json!({
                    "sessionId": bot_session,
                    "message": "spawn worker beta",
                    "delivery": "queue",
                    "backend": default_backend,
                }),
            )
            .await,
        )
        .expect("send spawn worker beta");
        wait_bot_run_completed(&services2, &bot_session, &spawn_beta).await;

        let pro2_items = tokio::time::timeout(Duration::from_secs(25), async {
            loop {
                watch.borrow_and_update();
                let OutboxPullResult::Ready { items, .. } = config
                    .channel_outbox_pull(deployment, TEST_PROVIDER.into(), ch_enabled, ch1_gen, 20)
                    .await
                    .expect("pull proactive worker beta")
                else {
                    panic!("expected ready pull proactive 2");
                };
                if !items.is_empty() {
                    break items;
                }
                tokio::select! {
                    _ = watch.changed() => {}
                    _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                }
            }
        })
        .await
        .expect("timed out waiting for real SessionCompletion proactive delivery after restart");

        assert_eq!(pro2_items.len(), 1);
        assert_eq!(pro2_items[0].inbox_sequence, 0);
        assert_eq!(pro2_items[0].sender_id, "user-approved");
        assert_eq!(pro2_items[0].text, "proactive worker beta after restart");
        assert_eq!(
            pro2_items[0].reply_target,
            json!({ "chat": "conv-approved", "token": "tok-rot-2" })
        );

        tokio::time::timeout(Duration::from_secs(5), async {
            while !host2
                .retire(false, true, false)
                .await
                .expect("retire host2")
            {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("timed out retiring host2");
        config.shutdown().await.expect("close config");
        let panics = mock.shutdown_taking_panics().await;
        assert!(panics.is_empty(), "mock ai panicked: {panics:?}");
    }

    #[tokio::test]
    async fn real_owner_channel_bridge_blocks_proactive_routing_after_historical_step_human_steering()
     {
        let model_calls = Arc::new(AtomicUsize::new(0));
        let calls_for_mock = model_calls.clone();
        let step1_started = Arc::new(tokio::sync::Notify::new());
        let step1_release = Arc::new(tokio::sync::Notify::new());
        let step1_hit = Arc::new(AtomicUsize::new(0));
        let step2_saw_steering = Arc::new(AtomicUsize::new(0));
        let step3_sent_user = Arc::new(AtomicUsize::new(0));
        let worker_backend: Arc<std::sync::OnceLock<Value>> = Arc::new(std::sync::OnceLock::new());

        let started_for_mock = step1_started.clone();
        let release_for_mock = step1_release.clone();
        let hit_for_mock = step1_hit.clone();
        let step2_for_mock = step2_saw_steering.clone();
        let step3_for_mock = step3_sent_user.clone();
        let backend_for_mock = worker_backend.clone();

        fn extract_session(value: &Value) -> Option<(String, String)> {
            match value {
                Value::Object(map) => {
                    if let Some(Value::Object(session)) = map.get("session")
                        && let Some(Value::String(id)) = session.get("id")
                    {
                        let title = session
                            .get("title")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        return Some((id.clone(), title));
                    }
                    map.values().find_map(extract_session)
                }
                Value::Array(items) => items.iter().find_map(extract_session),
                _ => None,
            }
        }

        let mock = MockAiBuilder::new()
            .control(ControlPlaneConfig {
                models: vec![ModelEntry::simple("channel-multistep-steer")],
                ..Default::default()
            })
            .handler_async(move |request, _ctx| {
                let calls_for_mock = calls_for_mock.clone();
                let started_for_mock = started_for_mock.clone();
                let release_for_mock = release_for_mock.clone();
                let hit_for_mock = hit_for_mock.clone();
                let step2_for_mock = step2_for_mock.clone();
                let step3_for_mock = step3_for_mock.clone();
                let backend_for_mock = backend_for_mock.clone();
                async move {
                    let n = calls_for_mock.fetch_add(1, Ordering::SeqCst);
                    let last_msg = request.messages.last();
                    let all_user_text = request
                        .messages
                        .iter()
                        .filter(|m| m.role == NormalizedRole::User)
                        .map(|m| m.text.as_str())
                        .collect::<Vec<_>>()
                        .join("
");
                    let latest_user = request
                        .messages
                        .iter()
                        .rev()
                        .find(|m| m.role == NormalizedRole::User)
                        .map(|m| m.text.as_str())
                        .unwrap_or("");

                    // Step 2 of the steered BotWorker run: receives the Desktop UI steering message
                    // and invokes a second SessionList (closing Step 2 without calling SendUser).
                    if latest_user.contains("desktop private steering on step 2")
                        && last_msg.is_some_and(|m| m.role == NormalizedRole::User)
                    {
                        step2_for_mock.fetch_add(1, Ordering::SeqCst);
                        return Some(
                            TurnPlan::new()
                                .push_tool_call(
                                    format!("list-step2-{n}"),
                                    "SessionList",
                                    json!({}),
                                )
                                .with_usage(Usage::new(40, 12))
                                .finish(FinishReason::ToolCalls),
                        );
                    }

                    if let Some(tool_msg) = last_msg.filter(|m| m.role == NormalizedRole::Tool) {
                        // Step 3 of the steered BotWorker run: Step 2 is now closed (absent from
                        // sparse find_run), and Step 3 calls SendUser with no steering of its own.
                        if tool_msg
                            .tool_call_id
                            .as_deref()
                            .is_some_and(|id| id.starts_with("list-step2-"))
                        {
                            step3_for_mock.fetch_add(1, Ordering::SeqCst);
                            return Some(
                                TurnPlan::new()
                                    .push_tool_call(
                                        format!("send-step3-{n}"),
                                        "SendUser",
                                        json!({
                                            "messageId": format!("steered-step3-{n}"),
                                            "messages": [{ "text": "private reply to step-2 desktop steering" }]
                                        }),
                                    )
                                    .with_usage(Usage::new(48, 16))
                                    .finish(FinishReason::ToolCalls),
                            );
                        }
                        if tool_msg
                            .tool_call_id
                            .as_deref()
                            .is_some_and(|id| id.starts_with("screate-"))
                            && let Ok(parsed) = serde_json::from_str::<Value>(&tool_msg.text)
                            && let Some((worker_id, title)) = extract_session(&parsed)
                        {
                            let task = if title.contains("steered") {
                                "compute steered worker"
                            } else {
                                "compute clean worker"
                            };
                            let mut args = json!({
                                "sessionId": worker_id,
                                "message": task,
                                "onComplete": "none"
                            });
                            if let Some(backend) = backend_for_mock.get() {
                                args["backend"] = backend.clone();
                            }
                            return Some(
                                TurnPlan::new()
                                    .push_tool_call(format!("ssend-{n}"), "SessionSend", args)
                                    .with_usage(Usage::new(40, 12))
                                    .finish(FinishReason::ToolCalls),
                            );
                        }
                        return Some(
                            TurnPlan::new()
                                .push_tool_call(format!("sleep-{n}"), "sleep", json!({}))
                                .with_usage(Usage::new(24, 8))
                                .finish(FinishReason::ToolCalls),
                        );
                    }

                    if latest_user.contains("compute steered worker") {
                        return Some(
                            TurnPlan::text("steered worker finished")
                                .with_usage(Usage::new(24, 8))
                                .finish(FinishReason::Stop),
                        );
                    }
                    if latest_user.contains("compute clean worker") {
                        return Some(
                            TurnPlan::text("clean worker finished")
                                .with_usage(Usage::new(24, 8))
                                .finish(FinishReason::Stop),
                        );
                    }

                    if latest_user.contains("spawn steered worker") {
                        return Some(
                            TurnPlan::new()
                                .push_tool_call(
                                    format!("screate-{n}"),
                                    "SessionCreate",
                                    json!({ "title": "worker-steered" }),
                                )
                                .with_usage(Usage::new(32, 12))
                                .finish(FinishReason::ToolCalls),
                        );
                    }
                    if latest_user.contains("spawn clean worker") {
                        return Some(
                            TurnPlan::new()
                                .push_tool_call(
                                    format!("screate-{n}"),
                                    "SessionCreate",
                                    json!({ "title": "worker-clean" }),
                                )
                                .with_usage(Usage::new(32, 12))
                                .finish(FinishReason::ToolCalls),
                        );
                    }

                    if latest_user.contains(r#""kind":"bot_worker""#) {
                        if all_user_text.contains("steered worker finished")
                            && hit_for_mock.load(Ordering::SeqCst) == 0
                        {
                            // Step 1: hold until test submits Desktop steering message, then call
                            // SessionList so steering lands in Step 2.
                            hit_for_mock.fetch_add(1, Ordering::SeqCst);
                            started_for_mock.notify_waiters();
                            release_for_mock.notified().await;
                            return Some(
                                TurnPlan::new()
                                    .push_tool_call(
                                        format!("list-step1-{n}"),
                                        "SessionList",
                                        json!({}),
                                    )
                                    .with_usage(Usage::new(40, 12))
                                    .finish(FinishReason::ToolCalls),
                            );
                        }
                        return Some(
                            TurnPlan::new()
                                .push_tool_call(
                                    format!("send-clean-{n}"),
                                    "SendUser",
                                    json!({
                                        "messageId": format!("clean-wake-{n}"),
                                        "messages": [{ "text": "clean proactive after steered run" }]
                                    }),
                                )
                                .with_usage(Usage::new(48, 16))
                                .finish(FinishReason::ToolCalls),
                        );
                    }

                    Some(
                        TurnPlan::new()
                            .push_tool_call(
                                format!("send-init-{n}"),
                                "SendUser",
                                json!({
                                    "messageId": format!("init-{n}"),
                                    "messages": [{ "text": "initial channel reply" }]
                                }),
                            )
                            .with_usage(Usage::new(40, 12))
                            .finish(FinishReason::ToolCalls),
                    )
                }
            })
            .start()
            .await
            .expect("start mock ai");

        let dir = tempfile::tempdir().expect("tempdir");
        let root_dir = dir.path().join("root");
        let root = Arc::new(
            RootOwner::create(
                &root_dir,
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .expect("create root"),
        );
        let config = Arc::new(
            ConfigurationStore::for_root(root.clone())
                .await
                .expect("open config store"),
        );
        let provider = json!({
            "packageId": "maka.providers",
            "entryId": "maka.providers",
            "scope": "profile",
            "name": "openai-compatible"
        });
        let base = mock.base_url();
        let CatalogMutationResult::Committed {
            connection: Some(connection),
            ..
        } = config
            .create_connection(
                serde_json::from_value(json!({
                    "expectedCatalogRevision": 0,
                    "connection": {
                        "slug": "channel-multistep-steer",
                        "name": "Channel Multistep Steer",
                        "provider": provider,
                        "configuration": { "baseUrl": base },
                        "enabled": true,
                        "enabledModelIds": ["channel-multistep-steer"],
                        "modelOverrides": {
                            "channel-multistep-steer": { "contextWindow": 128000, "codeMode": false }
                        }
                    }
                }))
                .expect("connection input"),
            )
            .await
            .expect("create connection")
        else {
            panic!("expected committed connection");
        };
        let LoginPreparation::Ready(login) = config
            .prepare_oauth_login(
                serde_json::from_value(json!({
                    "expectedCredential": null,
                    "attemptId": Uuid::new_v4(),
                    "target": {
                        "kind": "existing",
                        "expected": {
                            "connectionId": connection.connection_id,
                            "revision": connection.revision,
                            "provider": provider,
                            "slug": "channel-multistep-steer",
                            "configuration": { "baseUrl": base }
                        },
                        "configuration": { "baseUrl": base }
                    },
                    "authentication": {
                        "method": "api-key",
                        "input": { "apiKey": "channel-test-key" }
                    }
                }))
                .expect("login input"),
            )
            .await
            .expect("prepare login")
        else {
            panic!("expected ready login");
        };
        assert!(login.claim().await.expect("claim login"));
        assert!(matches!(
            login
                .complete(
                    Credential {
                        secret: "channel-test-key".into(),
                        refresh_at: None,
                    },
                    1,
                )
                .await
                .expect("complete login"),
            LoginCompletion::Committed(_)
        ));
        let catalog_rev = config.catalog().await.expect("catalog").revision;
        assert!(matches!(
            config
                .set_default_target(
                    serde_json::from_value(json!({
                        "expectedCatalogRevision": catalog_rev,
                        "target": {
                            "connectionId": connection.connection_id,
                            "modelId": "channel-multistep-steer"
                        }
                    }))
                    .expect("default target input"),
                )
                .await
                .expect("set default target"),
            CatalogMutationResult::Committed { .. }
        ));

        let mut migrations = ROOT_MIGRATIONS.to_vec();
        migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
        let store = Arc::new(
            RootStore::open(root.clone(), &migrations)
                .await
                .expect("open root store"),
        );

        let agent_pkg = test_pkg(
            "test.agent.bot.steer",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: crate::IMPLEMENTATION.into(),
                    },
                    configuration: crate::configuration_schema().into(),
                    imports: BTreeMap::new(),
                    exports: BTreeMap::from([(
                        crate::EXPORT.into(),
                        Export {
                            contract: crate::contract(),
                            availability: Availability::Required,
                        },
                    )]),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        );
        let gateway_pkg = test_pkg(
            "test.gateway.steer",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.gateway".into(),
                    },
                    configuration: json!({ "type": "object" }).into(),
                    imports: BTreeMap::from([(
                        "agent".into(),
                        Import {
                            contract: crate::contract(),
                            cardinality: Cardinality::One,
                        },
                    )]),
                    exports: BTreeMap::new(),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        );
        let deployment = Uuid::new_v4();
        let agent_key = Uuid::from_u128(0xB072);
        let gateway_key = Uuid::from_u128(0x6A80);
        let source = store
            .commit_application(
                deployment,
                0,
                serde_json::from_value(json!({
                    "instances": {
                        "bot": {
                            "key": agent_key,
                            "package": { "source": "pinned", "package": agent_pkg.application_ref() },
                            "usePackage": "host",
                            "configuration": {
                                "values": {
                                    "bot": true,
                                    "permissions": {
                                        "access": "read_only",
                                        "requestPermissions": false
                                    },
                                    "tools": [
                                        {
                                            "target": { "kind": "export", "name": crate::EXPORT },
                                            "method": "sessionCreate",
                                            "name": "SessionCreate",
                                            "description": "Create worker session",
                                            "result": "json",
                                            "confirmation": "preapproved",
                                            "nestable": true
                                        },
                                        {
                                            "target": { "kind": "export", "name": crate::EXPORT },
                                            "method": "sessionSend",
                                            "name": "SessionSend",
                                            "description": "Send message to worker session",
                                            "result": "json",
                                            "confirmation": "preapproved",
                                            "nestable": true
                                        },
                                        {
                                            "target": { "kind": "export", "name": crate::EXPORT },
                                            "method": "sessionList",
                                            "name": "SessionList",
                                            "description": "List sessions",
                                            "result": "json",
                                            "confirmation": "preapproved",
                                            "nestable": true
                                        }
                                    ]
                                }
                            }
                        },
                        "gateway": {
                            "key": gateway_key,
                            "package": { "source": "pinned", "package": gateway_pkg.application_ref() },
                            "usePackage": "host",
                            "bindings": {
                                "agent": [{ "kind": "instance", "path": ["bot"], "export": crate::EXPORT }]
                            }
                        }
                    }
                }))
                .expect("application spec"),
                vec![],
                vec![agent_pkg, gateway_pkg],
            )
            .await
            .expect("commit application");

        let host_config = HostConfiguration::PublicHost {
            endpoints: serde_json::from_value(json!({
                "agent": {
                    "consumer": [gateway_key],
                    "import": "agent",
                    "grant": {
                        "methods": ["openBot", "send", "work", "botOutbox"],
                        "recovery": false
                    }
                }
            }))
            .expect("endpoints"),
            product_methods: Default::default(),
        };
        store
            .select_committed_application_launch(
                source,
                serde_json::to_value(&host_config).expect("host config json"),
            )
            .await
            .expect("select launch");

        let (host, services) =
            open_proactive_test_host(store.clone(), deployment, host_config).await;
        let bot_session = parse_bot_opened(gateway_mutate(&services, "openBot", json!({})).await)
            .expect("openBot");
        let default_backend = serde_json::to_value(BackendPreference::model(
            ModelSelection {
                service_tier: None,
                connection_id: connection.connection_id.clone(),
                model_id: "channel-multistep-steer".into(),
            },
            None,
        ))
        .expect("serialize backend");
        let _ = worker_backend.set(default_backend.clone());

        // Pair and establish reply_target via one normal inbound turn.
        let ch = Uuid::new_v4();
        let Updated::Applied {
            revision: rev1,
            generation,
        } = config
            .save_channel(
                deployment,
                Save {
                    id: ch,
                    expected_revision: 0,
                    installation_id: InstanceId(vec![agent_key]),
                    provider_package: TEST_PROVIDER.into(),
                    channel_kind: "boundary.test".into(),
                    enabled: true,
                    config: json!({}),
                    credential: CredentialAction::Keep,
                    reset_generation: false,
                    reset_pairings: false,
                },
                None,
            )
            .await
            .expect("save ch")
        else {
            panic!("expected applied save");
        };
        assert!(matches!(
            config
                .pair_channel(
                    deployment,
                    Pair {
                        id: ch,
                        expected_revision: rev1,
                        conversation_id: "conv-steer".into(),
                        sender_id: "user-steer".into(),
                        decision: PairingDecision::Approved,
                    },
                )
                .await
                .expect("approve sender"),
            Updated::Applied { .. }
        ));
        let Admission::Accepted { sequence: seq1, .. } = config
            .channel_admit(
                deployment,
                TEST_PROVIDER.into(),
                ch,
                generation,
                Incoming {
                    conversation_id: "conv-steer".into(),
                    sender_id: "user-steer".into(),
                    external_message_id: "steer-init".into(),
                    text: "hello channel".into(),
                    reply_target: json!({ "chat": "conv-steer", "token": "tok-s1" }),
                },
            )
            .await
            .expect("admit init")
        else {
            panic!("expected accepted");
        };
        let mut watch = config.subscribe_changes().expect("watch");
        let init_items = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                watch.borrow_and_update();
                let OutboxPullResult::Ready { items, feedback } = config
                    .channel_outbox_pull(deployment, TEST_PROVIDER.into(), ch, generation, 10)
                    .await
                    .expect("pull init")
                else {
                    panic!("expected ready");
                };
                if !items.is_empty()
                    && feedback
                        .iter()
                        .any(|f| f.sequence == seq1 && f.stage == FeedbackStage::Completed)
                {
                    break items;
                }
                tokio::select! {
                    _ = watch.changed() => {}
                    _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                }
            }
        })
        .await
        .expect("timed out waiting for init turn");
        assert!(matches!(
            config
                .channel_outbox_ack(
                    deployment,
                    TEST_PROVIDER.into(),
                    ch,
                    generation,
                    init_items[0].id,
                    OutboxAckOutcome::Delivered,
                    None,
                    None,
                )
                .await
                .expect("ack init"),
            OutboxAckResult::Updated { status, .. } if status == "delivered"
        ));

        // Spawn a worker whose BotWorker wake will be steered on Step 2 and call SendUser on Step 3.
        let spawn_steered = parse_send_result(
            gateway_mutate(
                &services,
                "send",
                json!({
                    "sessionId": bot_session,
                    "message": "spawn steered worker",
                    "delivery": "queue",
                    "backend": default_backend,
                }),
            )
            .await,
        )
        .expect("send spawn steered worker");
        wait_bot_run_completed(&services, &bot_session, &spawn_steered).await;

        // Wait until Step 1 of the BotWorker wake run is in-flight, then steer it with Desktop UI input.
        tokio::time::timeout(Duration::from_secs(20), async {
            while step1_hit.load(Ordering::SeqCst) == 0 {
                step1_started.notified().await;
            }
        })
        .await
        .expect("timed out waiting for BotWorker Step 1");

        let steer_msg = parse_send_result(
            gateway_mutate(
                &services,
                "send",
                json!({
                    "sessionId": bot_session,
                    "message": "desktop private steering on step 2",
                    "delivery": "steer",
                    "backend": default_backend,
                }),
            )
            .await,
        )
        .expect("send desktop steer");
        step1_release.notify_waiters();
        wait_bot_run_completed(&services, &bot_session, &steer_msg).await;

        assert_eq!(
            step2_saw_steering.load(Ordering::SeqCst),
            1,
            "Step 2 must have received the Desktop steering message"
        );
        assert_eq!(
            step3_sent_user.load(Ordering::SeqCst),
            1,
            "Step 3 must have executed SendUser after Step 2 closed"
        );

        // Confirm Step 3's SendUser is present in bot_outbox, yet NEVER routed to IM.
        let outbox_after_steer = gateway_query(
            &services,
            "botOutbox",
            json!({ "sessionId": bot_session, "after": 0, "limit": 20 }),
        )
        .await;
        assert!(
            outbox_after_steer["messages"]
                .as_array()
                .expect("messages array")
                .iter()
                .any(|m| m["text"] == "private reply to step-2 desktop steering"),
            "expected Step 3 SendUser in bot_outbox: {outbox_after_steer}"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
        let OutboxPullResult::Ready {
            items: after_steered,
            ..
        } = config
            .channel_outbox_pull(deployment, TEST_PROVIDER.into(), ch, generation, 20)
            .await
            .expect("pull after steered run")
        else {
            panic!("expected ready");
        };
        assert!(
            after_steered.is_empty(),
            "SendUser on Step 3 after closed Step 2 Desktop steering must NEVER route to IM: {after_steered:?}"
        );

        // Follow up with a clean un-steered BotWorker wake to confirm proactive routing remains live.
        let spawn_clean = parse_send_result(
            gateway_mutate(
                &services,
                "send",
                json!({
                    "sessionId": bot_session,
                    "message": "spawn clean worker",
                    "delivery": "queue",
                    "backend": default_backend,
                }),
            )
            .await,
        )
        .expect("send spawn clean worker");
        wait_bot_run_completed(&services, &bot_session, &spawn_clean).await;

        let clean_items = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                watch.borrow_and_update();
                let OutboxPullResult::Ready { items, .. } = config
                    .channel_outbox_pull(deployment, TEST_PROVIDER.into(), ch, generation, 20)
                    .await
                    .expect("pull clean proactive")
                else {
                    panic!("expected ready");
                };
                if !items.is_empty() {
                    break items;
                }
                tokio::select! {
                    _ = watch.changed() => {}
                    _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                }
            }
        })
        .await
        .expect("timed out waiting for clean BotWorker proactive delivery");
        assert_eq!(clean_items.len(), 1);
        assert_eq!(clean_items[0].inbox_sequence, 0);
        assert_eq!(clean_items[0].text, "clean proactive after steered run");

        tokio::time::timeout(Duration::from_secs(5), async {
            while !host.retire(false, true, false).await.expect("retire host") {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("timed out retiring host");
        config.shutdown().await.expect("close config");
        let panics = mock.shutdown_taking_panics().await;
        assert!(panics.is_empty(), "mock ai panicked: {panics:?}");
    }
}
