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
        if let Some((session, message_id)) = pending.submitted.as_ref()
            && let Err(error) = self.bot.forget_channel_message(session, message_id).await
        {
            tracing::debug!(%error, session, message_id, "failed to prune channel message marker");
        }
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
            if let Err(error) = self.bot.forget_channel_message(session, message_id).await {
                tracing::debug!(%error, session, message_id, "failed to prune channel message marker");
            }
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
        let mut skipped_through = None;
        for chunk in &outbox.messages {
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
            if !proactive {
                skipped_through = Some(chunk.sequence);
                continue;
            }
            skipped_through = None;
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
        }
        if let Some(through) = skipped_through
            && !self
                .configuration
                .channel_proactive_advance(
                    deployment,
                    account.id,
                    account.generation,
                    bot_session,
                    through,
                )
                .await
                .map_err(|error| error.to_string())?
        {
            return Ok(DispatchOutcome::Idle);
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
            Admission, CredentialAction, FeedbackSnapshot, FenceResult, Incoming, OutboxAckOutcome,
            OutboxAckResult, OutboxItem, OutboxPullResult, Pair, PairingDecision, Remove, Save,
            Updated,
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
        ControlPlaneConfig, FinishReason, MockAiBuilder, MockAiServer, ModelEntry,
        NormalizedRequest, NormalizedRole, TurnPlan, Usage,
    };
    use maka_packages::Package;
    use maka_plugin_core::{
        composition::InstanceId,
        contract::{Availability, Cardinality, Export, Import},
        package::{Declaration, EntryDeclaration, Implementation},
    };
    use std::sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::sync::Notify;

    const TEST_PROVIDER: &str = "community.channel.boundary";
    const TEST_MODEL: &str = "channel-fixture";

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

    #[derive(Default)]
    struct Script {
        calls: AtomicUsize,
        backend: OnceLock<Value>,
        held: Notify,
        release: Notify,
        held_count: AtomicUsize,
        steered_wakes: AtomicUsize,
        steering_seen: AtomicUsize,
        steered_reply: AtomicUsize,
    }

    impl Script {
        async fn hold(&self) {
            self.held_count.fetch_add(1, Ordering::SeqCst);
            self.held.notify_one();
            self.release.notified().await;
        }

        async fn wait_held(&self, count: usize) {
            tokio::time::timeout(Duration::from_secs(20), async {
                while self.held_count.load(Ordering::SeqCst) < count {
                    self.held.notified().await;
                }
            })
            .await
            .expect("timed out waiting for a held model call");
        }
    }

    fn tool_call(id: String, name: &str, args: Value) -> TurnPlan {
        TurnPlan::new()
            .push_tool_call(id, name, args)
            .with_usage(Usage::new(40, 12))
            .finish(FinishReason::ToolCalls)
    }

    fn send_user(n: usize, message_id: &str, texts: &[&str]) -> TurnPlan {
        let messages: Vec<Value> = texts.iter().map(|text| json!({ "text": text })).collect();
        tool_call(
            format!("send-{n}"),
            "SendUser",
            json!({ "messageId": format!("{message_id}-{n}"), "messages": messages }),
        )
    }

    fn created_session(value: &Value) -> Option<(String, String)> {
        match value {
            Value::Object(map) => {
                if let Some(Value::Object(session)) = map.get("session")
                    && let Some(Value::String(id)) = session.get("id")
                {
                    let title = session.get("title").and_then(Value::as_str).unwrap_or("");
                    return Some((id.clone(), title.to_owned()));
                }
                map.values().find_map(created_session)
            }
            Value::Array(items) => items.iter().find_map(created_session),
            _ => None,
        }
    }

    async fn respond(script: &Script, request: &NormalizedRequest) -> TurnPlan {
        let n = script.calls.fetch_add(1, Ordering::SeqCst);
        let latest = request
            .messages
            .iter()
            .rev()
            .find(|message| message.role == NormalizedRole::User)
            .map_or("", |message| message.text.as_str());
        let last = request.messages.last();
        if latest.contains("desktop steering")
            && last.is_some_and(|message| message.role == NormalizedRole::User)
        {
            script.steering_seen.fetch_add(1, Ordering::SeqCst);
            return tool_call(format!("list-step2-{n}"), "SessionList", json!({}));
        }
        if let Some(tool) = last.filter(|message| message.role == NormalizedRole::Tool) {
            let id = tool.tool_call_id.as_deref().unwrap_or_default();
            if id.starts_with("list-step2-") {
                script.steered_reply.fetch_add(1, Ordering::SeqCst);
                return send_user(n, "steered", &["private reply to desktop steering"]);
            }
            if id.starts_with("screate-")
                && let Some((worker, title)) = serde_json::from_str::<Value>(&tool.text)
                    .ok()
                    .as_ref()
                    .and_then(created_session)
            {
                let on_complete = if title == "worker beta" {
                    "notify_caller"
                } else {
                    "none"
                };
                let mut args = json!({
                    "sessionId": worker,
                    "message": format!("compute {title}"),
                    "onComplete": on_complete,
                });
                if let Some(backend) = script.backend.get() {
                    args["backend"] = backend.clone();
                }
                return tool_call(format!("ssend-{n}"), "SessionSend", args);
            }
            return tool_call(format!("sleep-{n}"), "sleep", json!({}));
        }
        for title in ["alpha", "beta", "steered", "clean"] {
            if latest.contains(&format!("compute worker {title}")) {
                return TurnPlan::text(format!("worker {title} computed"))
                    .with_usage(Usage::new(24, 8))
                    .finish(FinishReason::Stop);
            }
            if latest.contains(&format!("spawn worker {title}")) {
                return tool_call(
                    format!("screate-{n}"),
                    "SessionCreate",
                    json!({ "title": format!("worker {title}") }),
                );
            }
        }
        if latest.contains("inflight") {
            script.hold().await;
            return send_user(n, "inflight", &["private in-flight reply"]);
        }
        for kind in ["bot_worker", "session_completion"] {
            if !latest.contains(&format!(r#""kind":"{kind}""#)) {
                continue;
            }
            let steered = request.messages.iter().any(|message| {
                message.role == NormalizedRole::User
                    && message.text.contains("worker steered computed")
            });
            if steered && script.steered_wakes.fetch_add(1, Ordering::SeqCst) == 0 {
                script.hold().await;
                return tool_call(format!("list-step1-{n}"), "SessionList", json!({}));
            }
            return send_user(n, "wake", &[&format!("proactive {kind} done")]);
        }
        if latest.contains("hello real owner") {
            return send_user(
                n,
                "bot-msg",
                &["part 1 from real owner", "part 2 from real owner"],
            );
        }
        if latest.contains("second turn") {
            return send_user(n, "bot-msg", &["reply two from real owner"]);
        }
        if latest.contains("desktop") {
            return send_user(n, "desktop", &["desktop reply stays off IM"]);
        }
        if latest.contains("inbound") {
            return send_user(n, "inbound", &["inbound reply"]);
        }
        send_user(n, "fallback", &["fallback reply"])
    }

    async fn start_mock(script: Arc<Script>) -> MockAiServer {
        MockAiBuilder::new()
            .control(ControlPlaneConfig {
                models: vec![ModelEntry::simple(TEST_MODEL)],
                ..Default::default()
            })
            .handler_async(move |request, _| {
                let script = script.clone();
                async move { Some(respond(&script, &request).await) }
            })
            .start()
            .await
            .expect("start mock ai")
    }

    fn target(who: &str, token: &str) -> Value {
        json!({ "chat": format!("conv-{who}"), "token": token })
    }

    struct Harness {
        _dir: tempfile::TempDir,
        config: Arc<ConfigurationStore>,
        store: Arc<RootStore>,
        deployment: Uuid,
        agent_key: Uuid,
        host_config: HostConfiguration,
        backend: Value,
    }

    impl Harness {
        async fn new(mock: &MockAiServer) -> Self {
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
            let connection_id = configure_model(&config, &mock.base_url()).await;
            let mut migrations = ROOT_MIGRATIONS.to_vec();
            migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
            let store = Arc::new(
                RootStore::open(root, &migrations)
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
            let tools: Vec<Value> = [
                ("sessionCreate", "SessionCreate"),
                ("sessionSend", "SessionSend"),
                ("sessionList", "SessionList"),
            ]
            .into_iter()
            .map(|(method, name)| {
                json!({
                    "target": { "kind": "export", "name": crate::EXPORT },
                    "method": method,
                    "name": name,
                    "description": name,
                    "result": "json",
                    "confirmation": "preapproved",
                    "nestable": true
                })
            })
            .collect();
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
                                        "permissions": { "access": "read_only", "requestPermissions": false },
                                        "tools": tools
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
                        "grant": { "methods": ["openBot", "send", "work", "botOutbox"], "recovery": false }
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
            let backend = serde_json::to_value(BackendPreference::model(
                ModelSelection {
                    service_tier: None,
                    connection_id,
                    model_id: TEST_MODEL.into(),
                },
                None,
            ))
            .expect("serialize backend preference");
            Self {
                _dir: dir,
                config,
                store,
                deployment,
                agent_key,
                host_config,
                backend,
            }
        }

        async fn open_host(&self) -> (Arc<Host>, NativeServices) {
            let data = self.store.data_writer().expect("data writer");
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
                self.store.clone(),
                self.deployment,
                native,
                None,
                self.host_config.clone(),
                Options {
                    lifecycle_mode: LifecycleMode::Ephemeral,
                    ..Default::default()
                },
            )
            .await
            .expect("open real host");
            (host, rx.await.expect("gateway services"))
        }

        async fn send(&self, services: &NativeServices, bot: &str, message: &str) {
            let id = self.post(services, bot, message, "queue").await;
            wait_bot_run_completed(services, bot, &id).await;
        }

        async fn post(
            &self,
            services: &NativeServices,
            bot: &str,
            message: &str,
            delivery: &str,
        ) -> String {
            let sent = gateway_mutate(
                services,
                "send",
                json!({
                    "sessionId": bot,
                    "message": message,
                    "delivery": delivery,
                    "backend": self.backend,
                }),
            )
            .await;
            parse_send_result(sent).expect("send to bot")
        }

        async fn revision(&self, id: Uuid) -> u64 {
            self.config
                .channels(self.deployment, None)
                .await
                .expect("channels")
                .into_iter()
                .find(|channel| channel.id == id)
                .expect("channel")
                .revision
        }

        async fn add_account(&self) -> (Uuid, u64) {
            let id = Uuid::new_v4();
            let Updated::Applied { generation, .. } = self
                .config
                .save_channel(
                    self.deployment,
                    Save {
                        id,
                        expected_revision: 0,
                        installation_id: InstanceId(vec![self.agent_key]),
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
            (id, generation)
        }

        async fn pair(
            &self,
            id: Uuid,
            who: &str,
            decision: PairingDecision,
            proactive: Option<bool>,
        ) {
            let pair = Pair {
                id,
                expected_revision: self.revision(id).await,
                conversation_id: format!("conv-{who}"),
                sender_id: format!("user-{who}"),
                decision,
                proactive_enabled: proactive,
            };
            assert!(matches!(
                self.config
                    .pair_channel(self.deployment, pair)
                    .await
                    .expect("pair sender"),
                Updated::Applied { .. }
            ));
        }

        async fn remove(&self, id: Uuid) {
            let remove = Remove {
                id,
                expected_revision: self.revision(id).await,
            };
            assert!(matches!(
                self.config
                    .remove_channel(self.deployment, remove)
                    .await
                    .expect("remove channel"),
                Updated::Applied { .. }
            ));
        }

        async fn admit(
            &self,
            id: Uuid,
            generation: u64,
            who: &str,
            text: &str,
            token: &str,
        ) -> Admission {
            self.config
                .channel_admit(
                    self.deployment,
                    TEST_PROVIDER.into(),
                    id,
                    generation,
                    Incoming {
                        conversation_id: format!("conv-{who}"),
                        sender_id: format!("user-{who}"),
                        external_message_id: format!("{who}-{token}"),
                        text: text.into(),
                        reply_target: target(who, token),
                    },
                )
                .await
                .expect("admit inbound")
        }

        async fn accepted(
            &self,
            id: Uuid,
            generation: u64,
            who: &str,
            text: &str,
            token: &str,
        ) -> i64 {
            match self.admit(id, generation, who, text, token).await {
                Admission::Accepted { sequence, .. } => sequence,
                other => panic!("expected accepted inbound for {who}, got {other:?}"),
            }
        }

        async fn pull(
            &self,
            id: Uuid,
            generation: u64,
        ) -> (Vec<OutboxItem>, Vec<FeedbackSnapshot>) {
            let OutboxPullResult::Ready { items, feedback } = self
                .config
                .channel_outbox_pull(self.deployment, TEST_PROVIDER.into(), id, generation, 20)
                .await
                .expect("pull outbox")
            else {
                panic!("expected ready pull");
            };
            (items, feedback)
        }

        async fn wait_pull(
            &self,
            id: Uuid,
            generation: u64,
            ready: impl Fn(&[OutboxItem], &[FeedbackSnapshot]) -> bool,
        ) -> Vec<OutboxItem> {
            let mut watch = self.config.subscribe_changes().expect("config watch");
            tokio::time::timeout(Duration::from_secs(25), async {
                loop {
                    watch.borrow_and_update();
                    let (items, feedback) = self.pull(id, generation).await;
                    if ready(&items, &feedback) {
                        break items;
                    }
                    tokio::select! {
                        _ = watch.changed() => {}
                        _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                    }
                }
            })
            .await
            .expect("timed out waiting for channel outbox")
        }

        async fn wait_completed(
            &self,
            id: Uuid,
            generation: u64,
            sequences: &[i64],
        ) -> Vec<OutboxItem> {
            self.wait_pull(id, generation, |_, feedback| {
                sequences.iter().all(|sequence| {
                    feedback
                        .iter()
                        .any(|f| f.sequence == *sequence && f.stage == FeedbackStage::Completed)
                })
            })
            .await
        }

        async fn assert_quiet(&self, id: Uuid, generation: u64, context: &str) {
            tokio::time::sleep(Duration::from_millis(250)).await;
            let (items, _) = self.pull(id, generation).await;
            assert!(items.is_empty(), "{context}: {items:?}");
        }

        async fn ack(&self, id: Uuid, generation: u64, outbox: i64, next: Option<Value>) {
            assert!(matches!(
                self.config
                    .channel_outbox_ack(
                        self.deployment,
                        TEST_PROVIDER.into(),
                        id,
                        generation,
                        outbox,
                        OutboxAckOutcome::Delivered,
                        None,
                        next,
                    )
                    .await
                    .expect("ack outbox"),
                OutboxAckResult::Updated { status, .. } if status == "delivered"
            ));
        }

        async fn ack_feedback(&self, id: Uuid, generation: u64, through: i64) {
            assert_eq!(
                self.config
                    .channel_feedback_ack(
                        self.deployment,
                        TEST_PROVIDER.into(),
                        id,
                        generation,
                        through
                    )
                    .await
                    .expect("ack feedback"),
                FenceResult::Applied
            );
        }

        async fn finish(self, mock: MockAiServer) {
            self.config.shutdown().await.expect("close config");
            let panics = mock.shutdown_taking_panics().await;
            assert!(panics.is_empty(), "mock ai panicked: {panics:?}");
        }
    }

    async fn configure_model(config: &Arc<ConfigurationStore>, base: &str) -> String {
        let provider = json!({
            "packageId": "maka.providers",
            "entryId": "maka.providers",
            "scope": "profile",
            "name": "openai-compatible"
        });
        let CatalogMutationResult::Committed {
            connection: Some(connection),
            ..
        } = config
            .create_connection(
                serde_json::from_value(json!({
                    "expectedCatalogRevision": 0,
                    "connection": {
                        "slug": "channel-fixture",
                        "name": "Channel Fixture",
                        "provider": provider,
                        "configuration": { "baseUrl": base },
                        "enabled": true,
                        "enabledModelIds": [TEST_MODEL],
                        "modelOverrides": {
                            TEST_MODEL: { "contextWindow": 128000, "codeMode": false }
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
                            "slug": "channel-fixture",
                            "configuration": { "baseUrl": base }
                        },
                        "configuration": { "baseUrl": base }
                    },
                    "authentication": { "method": "api-key", "input": { "apiKey": "channel-test-key" } }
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
                        "target": { "connectionId": connection.connection_id, "modelId": TEST_MODEL }
                    }))
                    .expect("default target input"),
                )
                .await
                .expect("set default target"),
            CatalogMutationResult::Committed { .. }
        ));
        connection.connection_id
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

    async fn open_bot(services: &NativeServices) -> String {
        parse_bot_opened(gateway_mutate(services, "openBot", json!({})).await).expect("openBot")
    }

    async fn bot_through(services: &NativeServices, bot: &str) -> u64 {
        gateway_query(
            services,
            "botOutbox",
            json!({ "sessionId": bot, "after": 0, "limit": 0 }),
        )
        .await["through"]
            .as_u64()
            .expect("bot outbox head")
    }

    async fn wait_bot_outbox_past(services: &NativeServices, bot: &str, through: u64) {
        tokio::time::timeout(Duration::from_secs(20), async {
            while bot_through(services, bot).await <= through {
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .expect("timed out waiting for a new bot outbox entry");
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

    async fn retire(host: &Host) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !host.retire(false, true, false).await.expect("retire host") {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("timed out retiring host");
    }

    #[tokio::test]
    async fn real_owner_channel_bridge_dispatches_open_bot_send_bot_outbox_to_channel_outbox() {
        let script = Arc::new(Script::default());
        let mock = start_mock(script).await;
        let h = Harness::new(&mock).await;
        let (host, _services) = h.open_host().await;
        let (ch, generation) = h.add_account().await;
        h.pair(ch, "real", PairingDecision::Approved, None).await;

        let seq1 = h
            .accepted(ch, generation, "real", "hello real owner", "tok-1")
            .await;
        let items = h.wait_completed(ch, generation, &[seq1]).await;
        let texts: Vec<_> = items.iter().map(|item| item.text.as_str()).collect();
        assert_eq!(texts, ["part 1 from real owner", "part 2 from real owner"]);
        assert_eq!(items[0].inbox_sequence, Some(seq1));
        assert_eq!(items[0].reply_target, target("real", "tok-1"));

        h.ack(ch, generation, items[0].id, Some(target("real", "tok-2")))
            .await;
        let (remaining, _) = h.pull(ch, generation).await;
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].reply_target, target("real", "tok-2"));
        h.ack(ch, generation, remaining[0].id, None).await;
        h.ack_feedback(ch, generation, seq1).await;

        let seq2 = h
            .accepted(ch, generation, "real", "second turn please", "tok-3")
            .await;
        let items = h.wait_completed(ch, generation, &[seq2]).await;
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].text, "reply two from real owner");
        assert_eq!(items[0].reply_target, target("real", "tok-3"));

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_channel_bridge_routes_proactive_send_user_only_to_opted_in_pairings() {
        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new(&mock).await;
        let _ = script.backend.set(h.backend.clone());
        let (host, services) = h.open_host().await;
        let bot = open_bot(&services).await;

        h.send(&services, &bot, "historical desktop prompt").await;
        assert_eq!(bot_through(&services, &bot).await, 1);

        let (ch, generation) = h.add_account().await;
        for (who, proactive) in [
            ("approved", Some(true)),
            ("optout", None),
            ("silent", Some(true)),
            ("denied", Some(true)),
        ] {
            h.pair(ch, who, PairingDecision::Approved, proactive).await;
        }
        assert_eq!(
            h.admit(ch, generation, "stranger", "hello", "tok-0").await,
            Admission::PairingRequired
        );
        let (removed, removed_generation) = h.add_account().await;
        h.pair(removed, "removed", PairingDecision::Approved, Some(true))
            .await;

        let approved = h
            .accepted(ch, generation, "approved", "inbound approved", "tok-1")
            .await;
        let optout = h
            .accepted(ch, generation, "optout", "inbound optout", "tok-o")
            .await;
        let replies = h.wait_completed(ch, generation, &[approved, optout]).await;
        let routed: Vec<_> = replies
            .iter()
            .map(|item| (item.sender_id.as_str(), item.inbox_sequence))
            .collect();
        assert_eq!(
            routed,
            [
                ("user-approved", Some(approved)),
                ("user-optout", Some(optout))
            ]
        );
        assert_eq!(replies[0].reply_target, target("approved", "tok-1"));
        h.ack(
            ch,
            generation,
            replies[0].id,
            Some(target("approved", "tok-rot-1")),
        )
        .await;
        h.ack(ch, generation, replies[1].id, None).await;
        h.ack_feedback(ch, generation, optout).await;

        h.send(&services, &bot, "desktop private conversation")
            .await;
        h.assert_quiet(ch, generation, "interactive Desktop SendUser reached IM")
            .await;

        let through = bot_through(&services, &bot).await;
        h.accepted(ch, generation, "denied", "inbound denied-inflight", "tok-d")
            .await;
        script.wait_held(1).await;
        h.pair(ch, "denied", PairingDecision::Denied, None).await;
        script.release.notify_one();
        wait_bot_outbox_past(&services, &bot, through).await;

        let through = bot_through(&services, &bot).await;
        h.accepted(
            removed,
            removed_generation,
            "removed",
            "inbound removed-inflight",
            "tok-r",
        )
        .await;
        script.wait_held(2).await;
        h.remove(removed).await;
        script.release.notify_one();
        wait_bot_outbox_past(&services, &bot, through).await;
        h.assert_quiet(ch, generation, "in-flight denied/removed reply leaked")
            .await;

        h.send(&services, &bot, "spawn worker alpha").await;
        let alpha = h
            .wait_pull(ch, generation, |items, _| !items.is_empty())
            .await;
        assert_eq!(
            alpha.len(),
            1,
            "only the opted-in pairing receives: {alpha:?}"
        );
        assert_eq!(alpha[0].sender_id, "user-approved");
        assert_eq!(alpha[0].inbox_sequence, None);
        assert_eq!(alpha[0].text, "proactive bot_worker done");
        assert_eq!(alpha[0].reply_target, target("approved", "tok-rot-1"));
        h.ack(
            ch,
            generation,
            alpha[0].id,
            Some(target("approved", "tok-rot-2")),
        )
        .await;

        retire(&host).await;
        let (host, services) = h.open_host().await;
        h.send(&services, &bot, "desktop after restart").await;
        h.assert_quiet(ch, generation, "restart redelivered or leaked a turn")
            .await;

        h.send(&services, &bot, "spawn worker beta").await;
        let beta = h
            .wait_pull(ch, generation, |items, _| !items.is_empty())
            .await;
        assert_eq!(
            beta.len(),
            1,
            "only the opted-in pairing receives: {beta:?}"
        );
        assert_eq!(beta[0].sender_id, "user-approved");
        assert_eq!(beta[0].inbox_sequence, None);
        assert_eq!(beta[0].text, "proactive session_completion done");
        assert_eq!(beta[0].reply_target, target("approved", "tok-rot-2"));

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_channel_bridge_blocks_proactive_routing_after_historical_step_human_steering()
     {
        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new(&mock).await;
        let _ = script.backend.set(h.backend.clone());
        let (host, services) = h.open_host().await;
        let bot = open_bot(&services).await;

        let (ch, generation) = h.add_account().await;
        h.pair(ch, "steer", PairingDecision::Approved, Some(true))
            .await;
        let first = h
            .accepted(ch, generation, "steer", "hello channel", "tok-s1")
            .await;
        let init = h.wait_completed(ch, generation, &[first]).await;
        h.ack(ch, generation, init[0].id, None).await;

        h.send(&services, &bot, "spawn worker steered").await;
        script.wait_held(1).await;
        let steer = h
            .post(&services, &bot, "desktop steering on step 2", "steer")
            .await;
        script.release.notify_one();
        wait_bot_run_completed(&services, &bot, &steer).await;
        assert_eq!(script.steering_seen.load(Ordering::SeqCst), 1);
        assert_eq!(script.steered_reply.load(Ordering::SeqCst), 1);
        let outbox = gateway_query(
            &services,
            "botOutbox",
            json!({ "sessionId": bot, "after": 0, "limit": 20 }),
        )
        .await;
        assert!(
            outbox["messages"]
                .as_array()
                .expect("messages array")
                .iter()
                .any(|m| m["text"] == "private reply to desktop steering"),
            "expected the steered SendUser in bot_outbox: {outbox}"
        );
        h.assert_quiet(
            ch,
            generation,
            "SendUser after closed-step Desktop steering reached IM",
        )
        .await;

        h.send(&services, &bot, "spawn worker clean").await;
        let clean = h
            .wait_pull(ch, generation, |items, _| !items.is_empty())
            .await;
        assert_eq!(clean.len(), 1);
        assert_eq!(clean[0].inbox_sequence, None);
        assert_eq!(clean[0].text, "proactive bot_worker done");

        retire(&host).await;
        h.finish(mock).await;
    }
}
