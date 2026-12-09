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
            let proactive = match &inbound {
                Ok(_) => self.dispatch_proactive_once(&account).await,
                Err(_) => Ok(DispatchOutcome::Idle),
            };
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
        if pending.turn_id.as_deref() != Some(turn_id.as_str()) {
            if !self
                .configuration
                .channel_inbox_bind_turn(
                    deployment,
                    account.id,
                    account.generation,
                    pending.sequence,
                    turn_id.clone(),
                )
                .await
                .map_err(|error| error.to_string())?
            {
                return Ok(DispatchOutcome::Idle);
            }
            pending.turn_id = Some(turn_id.clone());
        }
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
        let candidate_turns: Vec<String> = outbox
            .messages
            .iter()
            .filter_map(|chunk| chunk.turn_id.clone())
            .collect();
        // Must be queried after reading bot_outbox so any message still Pending here
        // could not have already started a Run and written to outbox.messages.
        let inbound_state = self
            .configuration
            .channel_installation_inbound_state(
                deployment,
                self.data_source.namespace.clone(),
                bot_session.clone(),
                candidate_turns,
            )
            .await
            .map_err(|error| error.to_string())?;
        if inbound_state.has_unsubmitted {
            // Another inbound message on this Bot installation is mid-submission; defer until
            // its agent_message_id is recorded so its turn cannot be routed proactively.
            return Ok(DispatchOutcome::Waiting);
        }
        let mut inbound_turns = inbound_state.known_inbound_turns;
        for (session, message_id) in inbound_state.unresolved_dispatched {
            if let TurnState::Running { turn_id, .. } =
                self.channel_turn_state(&session, &message_id).await?
            {
                inbound_turns.insert(turn_id);
            }
        }
        for chunk in &outbox.messages {
            let is_inbound_turn = chunk
                .turn_id
                .as_deref()
                .is_some_and(|turn| inbound_turns.contains(turn));
            if is_inbound_turn || chunk.text.is_empty() {
                if !self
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
            } else if !self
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
            OutboxPullResult, Pair, PairingDecision, Save, Updated,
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

    #[tokio::test]
    async fn real_owner_channel_bridge_routes_proactive_send_user_with_rotation_fencing_and_restart()
     {
        let model_calls = Arc::new(AtomicUsize::new(0));
        let calls_for_mock = model_calls.clone();
        let mock = MockAiBuilder::new()
            .control(ControlPlaneConfig {
                models: vec![ModelEntry::simple("channel-proactive-fixture")],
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
                let (msg_id, reply) = if user_text.contains("historical desktop") {
                    ("hist-1", "old desktop history before pairing")
                } else if user_text.contains("inbound approved") {
                    ("in-approved", "inbound reply once")
                } else if user_text.contains("inbound denied-soon") {
                    ("in-denied", "reply before deny")
                } else if user_text.contains("inbound disabled-soon") {
                    ("in-disabled", "reply on second account")
                } else if user_text.contains("proactive worker 1") {
                    ("pro-1", "proactive update alpha")
                } else if user_text.contains("proactive worker 2") {
                    ("pro-2", "proactive after restart")
                } else {
                    ("fallback", "unexpected prompt")
                };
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
                    .finish(FinishReason::ToolCalls)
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

        // Phase 2: Configure two channel accounts on this Bot installation.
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
        // Unpaired sender attempts inbound -> PairingRequired.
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

        // Phase 3: Inbound turns on both accounts (also tests cross-account inbound turn isolation
        // and proves historical desktop msg 1 is NOT flooded).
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
            sequence: seq_denied,
            ..
        } = config
            .channel_admit(
                deployment,
                TEST_PROVIDER.into(),
                ch_enabled,
                ch1_gen,
                Incoming {
                    conversation_id: "conv-denied".into(),
                    sender_id: "user-denied".into(),
                    external_message_id: "in-2".into(),
                    text: "inbound denied-soon".into(),
                    reply_target: json!({ "chat": "conv-denied", "token": "tok-denied" }),
                },
            )
            .await
            .expect("admit denied-soon")
        else {
            panic!("expected accepted denied-soon");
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
                    external_message_id: "in-3".into(),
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
                if items.len() >= 2
                    && feedback
                        .iter()
                        .any(|f| f.sequence == seq_approved && f.stage == FeedbackStage::Completed)
                    && feedback
                        .iter()
                        .any(|f| f.sequence == seq_denied && f.stage == FeedbackStage::Completed)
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
        .expect("timed out waiting for ch_enabled inbound turns");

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

        // Each inbound reply was delivered exactly once to its own originator, with zero history
        // flood and zero cross-account or proactive duplication.
        assert_eq!(ch1_inbound_items.len(), 2);
        assert_eq!(ch1_inbound_items[0].inbox_sequence, seq_approved);
        assert_eq!(ch1_inbound_items[0].sender_id, "user-approved");
        assert_eq!(ch1_inbound_items[0].text, "inbound reply once");
        assert_eq!(
            ch1_inbound_items[0].reply_target,
            json!({ "chat": "conv-approved", "token": "tok-1" })
        );
        assert_eq!(ch1_inbound_items[1].inbox_sequence, seq_denied);
        assert_eq!(ch1_inbound_items[1].sender_id, "user-denied");
        assert_eq!(ch1_inbound_items[1].text, "reply before deny");
        assert_eq!(ch2_inbound_items.len(), 1);
        assert_eq!(ch2_inbound_items[0].inbox_sequence, seq_disabled);
        assert_eq!(ch2_inbound_items[0].text, "reply on second account");

        // Ack user-approved with rotated next_reply_target, then ack feedback (which wipes
        // channel_inbox.reply_target to '{}').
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
        assert!(matches!(
            config
                .channel_outbox_ack(
                    deployment,
                    TEST_PROVIDER.into(),
                    ch_enabled,
                    ch1_gen,
                    ch1_inbound_items[1].id,
                    OutboxAckOutcome::Delivered,
                    None,
                    None,
                )
                .await
                .expect("ack denied-soon inbound"),
            OutboxAckResult::Updated { status, .. } if status == "delivered"
        ));
        assert_eq!(
            config
                .channel_feedback_ack(
                    deployment,
                    TEST_PROVIDER.into(),
                    ch_enabled,
                    ch1_gen,
                    seq_denied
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

        // Phase 4: Deny user-denied and disable ch_disabled before proactive SendUser.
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
                .expect("deny user-denied"),
            Updated::Applied { .. }
        ));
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

        // Phase 5: New non-inbound turn writes proactive SendUser -> routed ONLY to user-approved
        // using rotated tok-rot-1.
        let pro1_msg = parse_send_result(
            gateway_mutate(
                &services1,
                "send",
                json!({
                    "sessionId": bot_session,
                    "message": "proactive worker 1 finished",
                    "delivery": "queue",
                    "backend": default_backend,
                }),
            )
            .await,
        )
        .expect("send proactive 1");
        wait_bot_run_completed(&services1, &bot_session, &pro1_msg).await;

        let pro1_items = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                watch.borrow_and_update();
                let OutboxPullResult::Ready { items, .. } = config
                    .channel_outbox_pull(deployment, TEST_PROVIDER.into(), ch_enabled, ch1_gen, 20)
                    .await
                    .expect("pull proactive 1")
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
        .expect("timed out waiting for proactive 1 delivery");

        assert_eq!(pro1_items.len(), 1);
        assert_eq!(pro1_items[0].inbox_sequence, 0);
        assert_eq!(pro1_items[0].conversation_id, "conv-approved");
        assert_eq!(pro1_items[0].sender_id, "user-approved");
        assert_eq!(pro1_items[0].text, "proactive update alpha");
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

        // Verify disabled account received zero pending proactive rows in SQLite.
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

        // Phase 6: Simulate Host restart — retire host1 cleanly and open host2 on the same stores.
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

        // Wait briefly for host2's bridge startup pass and verify zero duplicate re-delivery.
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
            "host restart must not re-deliver already routed proactive messages: {after_restart_idle:?}"
        );

        // New proactive SendUser after restart must route immediately with tok-rot-2.
        let pro2_msg = parse_send_result(
            gateway_mutate(
                &services2,
                "send",
                json!({
                    "sessionId": bot_session,
                    "message": "proactive worker 2 finished",
                    "delivery": "queue",
                    "backend": default_backend,
                }),
            )
            .await,
        )
        .expect("send proactive 2");
        wait_bot_run_completed(&services2, &bot_session, &pro2_msg).await;

        let pro2_items = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                watch.borrow_and_update();
                let OutboxPullResult::Ready { items, .. } = config
                    .channel_outbox_pull(deployment, TEST_PROVIDER.into(), ch_enabled, ch1_gen, 20)
                    .await
                    .expect("pull proactive 2")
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
        .expect("timed out waiting for proactive 2 delivery after restart");

        assert_eq!(pro2_items.len(), 1);
        assert_eq!(pro2_items[0].inbox_sequence, 0);
        assert_eq!(pro2_items[0].sender_id, "user-approved");
        assert_eq!(pro2_items[0].text, "proactive after restart");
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
}
