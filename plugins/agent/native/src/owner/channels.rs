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
use futures_util::future::BoxFuture;
use maka_agent_state::queue::MessageResolution;
use maka_capabilities::call::{Attachments, Identity};
use maka_config::ConfigurationStore;
use maka_config::channels::{FeedbackStage, InboxFinalStatus, WorkerAccount};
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

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ChannelFeedbackEvent {
    pub account_id: Uuid,
    pub generation: u64,
    pub inbox_sequence: i64,
    pub conversation_id: String,
    pub sender_id: String,
    pub reply_target: Value,
    pub stage: FeedbackStage,
    pub detail: Option<String>,
}

pub(crate) trait ChannelFeedbackHook: Send + Sync {
    fn on_feedback(&self, event: ChannelFeedbackEvent);
}

struct TracingFeedbackHook;

impl ChannelFeedbackHook for TracingFeedbackHook {
    fn on_feedback(&self, event: ChannelFeedbackEvent) {
        tracing::debug!(
            account_id = %event.account_id,
            generation = event.generation,
            inbox_sequence = event.inbox_sequence,
            stage = event.stage.as_str(),
            detail = ?event.detail,
            "Channel inbox feedback transition"
        );
    }
}

pub(crate) struct BotReplyChunk {
    pub sequence: u64,
    pub turn_id: Option<String>,
    pub text: String,
}

pub(crate) struct BotOutboxPage {
    pub through: u64,
    pub messages: Vec<BotReplyChunk>,
    pub has_more: bool,
}

pub(crate) enum TurnState {
    Pending,
    Running { turn_id: String, terminal: bool },
    Aborted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BackendError {
    Transient(String),
    Terminal(String),
}

pub(crate) trait ChannelBotBackend: Send + Sync {
    fn open_bot<'a>(
        &'a self,
        operation: Uuid,
        stop: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<String, BackendError>>;

    fn send_message<'a>(
        &'a self,
        session_id: &'a str,
        text: &'a str,
        operation: Uuid,
        stop: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<String, BackendError>>;

    fn turn_state<'a>(
        &'a self,
        session_id: &'a str,
        message_id: &'a str,
    ) -> BoxFuture<'a, Result<TurnState, String>>;

    fn read_outbox<'a>(
        &'a self,
        session_id: &'a str,
        after: u64,
        limit: u32,
    ) -> BoxFuture<'a, Result<BotOutboxPage, String>>;
}

struct RunningWorker {
    generation: u64,
    stop: CancellationToken,
    task: JoinHandle<()>,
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
                _ = tokio::time::sleep(Duration::from_secs(5)) => {},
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
        let hook = TracingFeedbackHook;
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
            let result = dispatch_pending_once(
                self.data_source.deployment,
                &self.configuration,
                &*self,
                &account,
                &hook,
                &stop,
            )
            .await;
            let delay = match result {
                Ok(true) => Duration::from_millis(200),
                Ok(false) => Duration::from_secs(2),
                Err(error) => {
                    if !stop.is_cancelled() {
                        tracing::warn!(
                            account_id = %account.id,
                            generation = account.generation,
                            error = %error,
                            "Channel bridge dispatch deferred"
                        );
                    }
                    Duration::from_secs(5)
                }
            };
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
                _ = tokio::time::sleep(delay) => {},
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
}

impl ChannelBotBackend for Owner {
    fn open_bot<'a>(
        &'a self,
        operation: Uuid,
        stop: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<String, BackendError>> {
        Box::pin(async move {
            let opened = self
                .channel_mutation("openBot", json!({}), operation, stop)
                .await?;
            opened
                .get("session")
                .and_then(|session| session.get("id"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| BackendError::Terminal("channel_bot_unavailable".into()))
        })
    }

    fn send_message<'a>(
        &'a self,
        session_id: &'a str,
        text: &'a str,
        operation: Uuid,
        stop: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<String, BackendError>> {
        Box::pin(async move {
            let sent = self
                .channel_mutation(
                    "send",
                    json!({ "sessionId": session_id, "message": text, "delivery": "queue" }),
                    operation,
                    stop,
                )
                .await?;
            sent.get("messageId")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| BackendError::Terminal("channel_message_not_admitted".into()))
        })
    }

    fn turn_state<'a>(
        &'a self,
        session_id: &'a str,
        message_id: &'a str,
    ) -> BoxFuture<'a, Result<TurnState, String>> {
        Box::pin(async move {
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
        })
    }

    fn read_outbox<'a>(
        &'a self,
        session_id: &'a str,
        after: u64,
        limit: u32,
    ) -> BoxFuture<'a, Result<BotOutboxPage, String>> {
        Box::pin(async move {
            let outbox = self
                .bot_outbox(&BotOutboxRead {
                    session_id: Some(session_id.to_owned()),
                    after,
                    limit,
                })
                .await?;
            Ok(BotOutboxPage {
                through: outbox.through,
                messages: outbox
                    .messages
                    .into_iter()
                    .map(|msg| BotReplyChunk {
                        sequence: msg.sequence,
                        turn_id: msg.turn_id,
                        text: msg.text,
                    })
                    .collect(),
                has_more: outbox.next_after.is_some(),
            })
        })
    }
}

async fn fail_inbox(
    deployment: Uuid,
    store: &ConfigurationStore,
    account: &WorkerAccount,
    pending: &maka_config::channels::PendingInbox,
    hook: &dyn ChannelFeedbackHook,
    status: InboxFinalStatus,
    detail: String,
) -> Result<bool, String> {
    store
        .channel_inbox_advance(
            deployment,
            account.id,
            account.generation,
            pending.sequence,
            pending.outbox_cursor,
            Some(status),
        )
        .await
        .map_err(|error| error.to_string())?;
    hook.on_feedback(ChannelFeedbackEvent {
        account_id: account.id,
        generation: account.generation,
        inbox_sequence: pending.sequence,
        conversation_id: pending.conversation_id.clone(),
        sender_id: pending.sender_id.clone(),
        reply_target: pending.reply_target.clone(),
        stage: FeedbackStage::Failed,
        detail: Some(detail),
    });
    Ok(true)
}

pub(crate) async fn dispatch_pending_once(
    deployment: Uuid,
    store: &ConfigurationStore,
    backend: &dyn ChannelBotBackend,
    account: &WorkerAccount,
    hook: &dyn ChannelFeedbackHook,
    stop: &CancellationToken,
) -> Result<bool, String> {
    let Some(mut pending) = store
        .channel_pending_inbox(deployment, account.id, account.generation)
        .await
        .map_err(|error| error.to_string())?
    else {
        return Ok(false);
    };
    let authorized = store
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
        return fail_inbox(
            deployment,
            store,
            account,
            &pending,
            hook,
            InboxFinalStatus::Rejected,
            "sender_unauthorized".into(),
        )
        .await;
    }
    if pending.feedback_stage == FeedbackStage::Accepted
        && store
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
        hook.on_feedback(ChannelFeedbackEvent {
            account_id: account.id,
            generation: account.generation,
            inbox_sequence: pending.sequence,
            conversation_id: pending.conversation_id.clone(),
            sender_id: pending.sender_id.clone(),
            reply_target: pending.reply_target.clone(),
            stage: FeedbackStage::Typing,
            detail: None,
        });
    }
    if pending.session_id.is_none() {
        let mut open_op = *pending.operation_id.as_bytes();
        open_op[0] ^= 0x80;
        let session = match backend.open_bot(Uuid::from_bytes(open_op), stop).await {
            Ok(session) => session,
            Err(BackendError::Terminal(reason)) => {
                return fail_inbox(
                    deployment,
                    store,
                    account,
                    &pending,
                    hook,
                    InboxFinalStatus::Failed,
                    reason,
                )
                .await;
            }
            Err(BackendError::Transient(reason)) => return Err(reason),
        };
        let head = backend.read_outbox(&session, 0, 0).await?;
        if !store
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
            return Ok(false);
        }
        pending.session_id = Some(session);
        pending.outbox_cursor = head.through;
    }
    if pending.submitted.is_none() {
        let session = pending
            .session_id
            .as_ref()
            .ok_or("channel_session_missing")?;
        let message_id = match backend
            .send_message(session, &pending.text, pending.operation_id, stop)
            .await
        {
            Ok(message_id) => message_id,
            Err(BackendError::Terminal(reason)) => {
                return fail_inbox(
                    deployment,
                    store,
                    account,
                    &pending,
                    hook,
                    InboxFinalStatus::Failed,
                    reason,
                )
                .await;
            }
            Err(BackendError::Transient(reason)) => return Err(reason),
        };
        if !store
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
            return Ok(false);
        }
        pending.submitted = Some((session.clone(), message_id));
    }
    let (session, message_id) = pending
        .submitted
        .as_ref()
        .ok_or("channel_submission_missing")?;
    let (turn_id, terminal) = match backend.turn_state(session, message_id).await? {
        TurnState::Pending => return Ok(true),
        TurnState::Running { turn_id, terminal } => (turn_id, terminal),
        TurnState::Aborted => {
            return fail_inbox(
                deployment,
                store,
                account,
                &pending,
                hook,
                InboxFinalStatus::Failed,
                "bot_turn_aborted".into(),
            )
            .await;
        }
    };
    let page = backend
        .read_outbox(session, pending.outbox_cursor, 100)
        .await?;
    for chunk in &page.messages {
        if chunk.turn_id.as_deref() == Some(turn_id.as_str()) {
            let allowed = store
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
                return fail_inbox(
                    deployment,
                    store,
                    account,
                    &pending,
                    hook,
                    InboxFinalStatus::Rejected,
                    "sender_unauthorized".into(),
                )
                .await;
            }
            if chunk.text.is_empty() {
                store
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
            } else if !store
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
                return Ok(false);
            }
        } else {
            store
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
    if terminal && !page.has_more {
        store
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
        hook.on_feedback(ChannelFeedbackEvent {
            account_id: account.id,
            generation: account.generation,
            inbox_sequence: pending.sequence,
            conversation_id: pending.conversation_id,
            sender_id: pending.sender_id,
            reply_target: pending.reply_target,
            stage: FeedbackStage::Completed,
            detail: None,
        });
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_config::channels::{
        Admission, CredentialAction, FenceResult, Incoming, OutboxAckOutcome, OutboxPullResult,
        PAYLOAD_LIMIT_BYTES, Pair, PairingDecision, Save, Updated,
    };
    use maka_event_log::root::{RootNamespaces, RootOwner};
    use maka_plugin_core::composition::InstanceId;
    use std::sync::Mutex;

    const TEST_PROVIDER: &str = "community.channel.loopback";

    struct RecordingHook(Mutex<Vec<ChannelFeedbackEvent>>);

    impl ChannelFeedbackHook for RecordingHook {
        fn on_feedback(&self, event: ChannelFeedbackEvent) {
            self.0.lock().expect("hook lock").push(event);
        }
    }

    struct LoopbackBot {
        calls: Mutex<Vec<String>>,
        state: Mutex<TurnState>,
        replies: Mutex<Vec<BotReplyChunk>>,
        fail_send: Mutex<Option<BackendError>>,
    }

    impl LoopbackBot {
        fn new(state: TurnState) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                state: Mutex::new(state),
                replies: Mutex::new(Vec::new()),
                fail_send: Mutex::new(None),
            }
        }
    }

    impl ChannelBotBackend for LoopbackBot {
        fn open_bot<'a>(
            &'a self,
            _operation: Uuid,
            _stop: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<String, BackendError>> {
            Box::pin(async move {
                self.calls.lock().unwrap().push("open_bot".into());
                Ok("bot-session-1".into())
            })
        }

        fn send_message<'a>(
            &'a self,
            _session_id: &'a str,
            text: &'a str,
            _operation: Uuid,
            _stop: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<String, BackendError>> {
            let text = text.to_owned();
            Box::pin(async move {
                self.calls.lock().unwrap().push(format!("send:{text}"));
                if let Some(error) = self.fail_send.lock().unwrap().take() {
                    return Err(error);
                }
                Ok("msg-1".into())
            })
        }

        fn turn_state<'a>(
            &'a self,
            _session_id: &'a str,
            _message_id: &'a str,
        ) -> BoxFuture<'a, Result<TurnState, String>> {
            Box::pin(async move {
                let state = match &*self.state.lock().unwrap() {
                    TurnState::Pending => TurnState::Pending,
                    TurnState::Running { turn_id, terminal } => TurnState::Running {
                        turn_id: turn_id.clone(),
                        terminal: *terminal,
                    },
                    TurnState::Aborted => TurnState::Aborted,
                };
                Ok(state)
            })
        }

        fn read_outbox<'a>(
            &'a self,
            _session_id: &'a str,
            after: u64,
            limit: u32,
        ) -> BoxFuture<'a, Result<BotOutboxPage, String>> {
            Box::pin(async move {
                let guard = self.replies.lock().unwrap();
                let through = guard.last().map_or(0, |item| item.sequence);
                if limit == 0 {
                    return Ok(BotOutboxPage {
                        through,
                        messages: Vec::new(),
                        has_more: false,
                    });
                }
                let messages = guard
                    .iter()
                    .filter(|item| item.sequence > after)
                    .take(limit as usize)
                    .map(|item| BotReplyChunk {
                        sequence: item.sequence,
                        turn_id: item.turn_id.clone(),
                        text: item.text.clone(),
                    })
                    .collect();
                Ok(BotOutboxPage {
                    through,
                    messages,
                    has_more: false,
                })
            })
        }
    }

    async fn setup_store(dir: &std::path::Path) -> (ConfigurationStore, Uuid, WorkerAccount) {
        let owner = Arc::new(
            RootOwner::create(
                &dir.join("root"),
                &RootNamespaces {
                    ownership: dir.join("owners"),
                    control: dir.join("control"),
                },
            )
            .unwrap(),
        );
        let store = ConfigurationStore::for_root(owner).await.unwrap();
        let dep = Uuid::new_v4();
        let ch = Uuid::new_v4();
        let inst = InstanceId(vec![Uuid::new_v4()]);
        assert_eq!(
            store
                .save_channel(
                    dep,
                    Save {
                        id: ch,
                        expected_revision: 0,
                        installation_id: inst.clone(),
                        provider_package: TEST_PROVIDER.into(),
                        channel_kind: "loopback.test".into(),
                        enabled: true,
                        config: json!({}),
                        credential: CredentialAction::Keep,
                        reset_generation: false,
                        reset_pairings: false,
                    },
                    None,
                )
                .await
                .unwrap(),
            Updated::Applied {
                revision: 1,
                generation: 1
            }
        );
        let account = store
            .channel_worker_accounts(dep, None, None, Some(inst))
            .await
            .unwrap()
            .remove(0);
        (store, dep, account)
    }

    #[tokio::test]
    async fn loopback_bridge_enforces_pairing_feedback_and_durable_outbox() {
        let dir = tempfile::tempdir().unwrap();
        let (store, dep, account) = setup_store(dir.path()).await;
        let stop = CancellationToken::new();
        let hook = RecordingHook(Mutex::new(Vec::new()));
        let bot = LoopbackBot::new(TurnState::Pending);

        assert_eq!(
            store
                .channel_admit(
                    dep,
                    TEST_PROVIDER.into(),
                    account.id,
                    account.generation,
                    Incoming {
                        conversation_id: "c1".into(),
                        sender_id: "s1".into(),
                        external_message_id: "unpaired".into(),
                        text: "hello".into(),
                        reply_target: json!({ "chat": "c1" }),
                    },
                )
                .await
                .unwrap(),
            Admission::PairingRequired
        );
        assert!(
            !dispatch_pending_once(dep, &store, &bot, &account, &hook, &stop)
                .await
                .unwrap()
        );
        assert!(bot.calls.lock().unwrap().is_empty());

        assert_eq!(
            store
                .pair_channel(
                    dep,
                    Pair {
                        id: account.id,
                        expected_revision: 1,
                        conversation_id: "c1".into(),
                        sender_id: "s1".into(),
                        decision: PairingDecision::Approved,
                    },
                )
                .await
                .unwrap(),
            Updated::Applied {
                revision: 2,
                generation: 1
            }
        );

        let accepted_seq = match store
            .channel_admit(
                dep,
                TEST_PROVIDER.into(),
                account.id,
                account.generation,
                Incoming {
                    conversation_id: "c1".into(),
                    sender_id: "s1".into(),
                    external_message_id: "paired-1".into(),
                    text: "ping".into(),
                    reply_target: json!({ "chat": "c1" }),
                },
            )
            .await
            .unwrap()
        {
            Admission::Accepted {
                sequence,
                feedback_stage: FeedbackStage::Accepted,
            } => sequence,
            other => panic!("unexpected {other:?}"),
        };

        // P0-3 regression: approving another sender increments revision without invalidating
        // queued messages from already-approved senders or requiring worker restart.
        assert_eq!(
            store
                .pair_channel(
                    dep,
                    Pair {
                        id: account.id,
                        expected_revision: 2,
                        conversation_id: "c2".into(),
                        sender_id: "s2".into(),
                        decision: PairingDecision::Approved,
                    },
                )
                .await
                .unwrap(),
            Updated::Applied {
                revision: 3,
                generation: 1
            }
        );

        assert!(
            dispatch_pending_once(dep, &store, &bot, &account, &hook, &stop)
                .await
                .unwrap()
        );
        assert_eq!(
            hook.0
                .lock()
                .unwrap()
                .iter()
                .map(|e| e.stage)
                .collect::<Vec<_>>(),
            vec![FeedbackStage::Typing]
        );
        match store
            .channel_outbox_pull(
                dep,
                TEST_PROVIDER.into(),
                account.id,
                account.generation,
                10,
            )
            .await
            .unwrap()
        {
            OutboxPullResult::Ready { items, feedback } => {
                assert!(items.is_empty());
                assert_eq!(feedback.len(), 1);
                assert_eq!(feedback[0].stage, FeedbackStage::Typing);
                assert_eq!(feedback[0].reply_target, json!({ "chat": "c1" }));
            }
            other => panic!("unexpected {other:?}"),
        }

        *bot.state.lock().unwrap() = TurnState::Running {
            turn_id: "t1".into(),
            terminal: true,
        };
        bot.replies.lock().unwrap().push(BotReplyChunk {
            sequence: 1,
            turn_id: Some("t1".into()),
            text: "pong".into(),
        });
        assert!(
            dispatch_pending_once(dep, &store, &bot, &account, &hook, &stop)
                .await
                .unwrap()
        );
        assert_eq!(
            hook.0
                .lock()
                .unwrap()
                .iter()
                .map(|e| e.stage)
                .collect::<Vec<_>>(),
            vec![FeedbackStage::Typing, FeedbackStage::Completed]
        );

        // P1-3 regression: terminal Completed feedback remains visible with reply_target
        // until acknowledged via channel_feedback_ack.
        let outbox_id = match store
            .channel_outbox_pull(
                dep,
                TEST_PROVIDER.into(),
                account.id,
                account.generation,
                10,
            )
            .await
            .unwrap()
        {
            OutboxPullResult::Ready { items, feedback } => {
                assert_eq!(feedback.len(), 1);
                assert_eq!(feedback[0].sequence, accepted_seq);
                assert_eq!(feedback[0].stage, FeedbackStage::Completed);
                assert_eq!(feedback[0].reply_target, json!({ "chat": "c1" }));
                assert_eq!(items.len(), 1);
                assert_eq!(items[0].text, "pong");
                items[0].id
            }
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(
            store
                .channel_feedback_ack(
                    dep,
                    TEST_PROVIDER.into(),
                    account.id,
                    account.generation,
                    accepted_seq
                )
                .await
                .unwrap(),
            FenceResult::Applied
        );
        match store
            .channel_outbox_pull(
                dep,
                TEST_PROVIDER.into(),
                account.id,
                account.generation,
                10,
            )
            .await
            .unwrap()
        {
            OutboxPullResult::Ready { feedback, .. } => assert!(feedback.is_empty()),
            other => panic!("unexpected {other:?}"),
        }
        assert!(matches!(
            store
                .channel_outbox_ack(
                    dep,
                    TEST_PROVIDER.into(),
                    account.id,
                    account.generation,
                    outbox_id,
                    OutboxAckOutcome::Delivered,
                    None,
                    None
                )
                .await
                .unwrap(),
            maka_config::channels::OutboxAckResult::Updated { status, .. } if status == "delivered"
        ));
        store.close().await.unwrap();
    }

    #[tokio::test]
    async fn loopback_bridge_emits_failed_feedback_on_aborted_turn() {
        let dir = tempfile::tempdir().unwrap();
        let (store, dep, account) = setup_store(dir.path()).await;
        let stop = CancellationToken::new();
        let hook = RecordingHook(Mutex::new(Vec::new()));
        let bot = LoopbackBot::new(TurnState::Aborted);

        store
            .pair_channel(
                dep,
                Pair {
                    id: account.id,
                    expected_revision: 1,
                    conversation_id: "c1".into(),
                    sender_id: "s1".into(),
                    decision: PairingDecision::Approved,
                },
            )
            .await
            .unwrap();
        let seq = match store
            .channel_admit(
                dep,
                TEST_PROVIDER.into(),
                account.id,
                account.generation,
                Incoming {
                    conversation_id: "c1".into(),
                    sender_id: "s1".into(),
                    external_message_id: "abort-1".into(),
                    text: "cancel me".into(),
                    reply_target: json!({ "chat": "c1", "typingToken": "tk-1" }),
                },
            )
            .await
            .unwrap()
        {
            Admission::Accepted { sequence, .. } => sequence,
            other => panic!("unexpected {other:?}"),
        };

        assert!(
            dispatch_pending_once(dep, &store, &bot, &account, &hook, &stop)
                .await
                .unwrap()
        );
        assert_eq!(
            hook.0
                .lock()
                .unwrap()
                .iter()
                .map(|e| e.stage)
                .collect::<Vec<_>>(),
            vec![FeedbackStage::Typing, FeedbackStage::Failed]
        );
        assert!(
            store
                .channel_pending_inbox(dep, account.id, account.generation)
                .await
                .unwrap()
                .is_none()
        );
        match store
            .channel_outbox_pull(
                dep,
                TEST_PROVIDER.into(),
                account.id,
                account.generation,
                10,
            )
            .await
            .unwrap()
        {
            OutboxPullResult::Ready { items, feedback } => {
                assert!(items.is_empty());
                assert_eq!(feedback.len(), 1);
                assert_eq!(feedback[0].sequence, seq);
                assert_eq!(feedback[0].stage, FeedbackStage::Failed);
                assert_eq!(
                    feedback[0].reply_target,
                    json!({ "chat": "c1", "typingToken": "tk-1" })
                );
            }
            other => panic!("unexpected {other:?}"),
        }
        store.close().await.unwrap();
    }

    #[tokio::test]
    async fn poison_pills_never_block_channel_queue() {
        let dir = tempfile::tempdir().unwrap();
        let (store, dep, account) = setup_store(dir.path()).await;
        let stop = CancellationToken::new();
        let hook = RecordingHook(Mutex::new(Vec::new()));
        let bot = LoopbackBot::new(TurnState::Running {
            turn_id: "t-ok".into(),
            terminal: true,
        });

        store
            .pair_channel(
                dep,
                Pair {
                    id: account.id,
                    expected_revision: 1,
                    conversation_id: "c1".into(),
                    sender_id: "s1".into(),
                    decision: PairingDecision::Approved,
                },
            )
            .await
            .unwrap();

        // 1. Confirmed terminal backend failure fails msg-1 and lets msg-2 proceed.
        store
            .channel_admit(
                dep,
                TEST_PROVIDER.into(),
                account.id,
                account.generation,
                Incoming {
                    conversation_id: "c1".into(),
                    sender_id: "s1".into(),
                    external_message_id: "poison-terminal".into(),
                    text: "first".into(),
                    reply_target: json!({ "chat": "c1" }),
                },
            )
            .await
            .unwrap();
        store
            .channel_admit(
                dep,
                TEST_PROVIDER.into(),
                account.id,
                account.generation,
                Incoming {
                    conversation_id: "c1".into(),
                    sender_id: "s1".into(),
                    external_message_id: "oversized-reply".into(),
                    text: "second".into(),
                    reply_target: json!({ "chat": "c1" }),
                },
            )
            .await
            .unwrap();

        *bot.fail_send.lock().unwrap() = Some(BackendError::Terminal("session_rejected".into()));
        assert!(
            dispatch_pending_once(dep, &store, &bot, &account, &hook, &stop)
                .await
                .unwrap()
        );
        assert_eq!(
            hook.0.lock().unwrap().last().map(|e| e.stage),
            Some(FeedbackStage::Failed)
        );

        // 2. Empty reply chunk + >64KiB UTF-8 reply chunk both advance cleanly without error.
        *bot.state.lock().unwrap() = TurnState::Pending;
        assert!(
            dispatch_pending_once(dep, &store, &bot, &account, &hook, &stop)
                .await
                .unwrap()
        );
        let huge_utf8 = "你好世界🚀".repeat(8000);
        assert!(huge_utf8.len() > PAYLOAD_LIMIT_BYTES);
        bot.replies.lock().unwrap().push(BotReplyChunk {
            sequence: 1,
            turn_id: Some("t-ok".into()),
            text: String::new(),
        });
        bot.replies.lock().unwrap().push(BotReplyChunk {
            sequence: 2,
            turn_id: Some("t-ok".into()),
            text: huge_utf8.clone(),
        });
        *bot.state.lock().unwrap() = TurnState::Running {
            turn_id: "t-ok".into(),
            terminal: true,
        };
        assert!(
            dispatch_pending_once(dep, &store, &bot, &account, &hook, &stop)
                .await
                .unwrap()
        );
        assert!(
            store
                .channel_pending_inbox(dep, account.id, account.generation)
                .await
                .unwrap()
                .is_none()
        );
        match store
            .channel_outbox_pull(
                dep,
                TEST_PROVIDER.into(),
                account.id,
                account.generation,
                20,
            )
            .await
            .unwrap()
        {
            OutboxPullResult::Ready { items, .. } => {
                assert!(items.len() >= 2);
                let combined: String = items.iter().map(|i| i.text.as_str()).collect();
                assert_eq!(combined, huge_utf8);
                assert!(items.iter().all(|i| i.text.len() <= PAYLOAD_LIMIT_BYTES));
            }
            other => panic!("unexpected {other:?}"),
        }
        store.close().await.unwrap();
    }

    #[test]
    fn classify_settled_outcome_distinguishes_terminal_from_transient() {
        assert!(matches!(
            classify_settled_outcome(
                OperationOutcome::Returned {
                    result: OperationResult::Failure {
                        diagnostic: "boom".into(),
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
            classify_settled_outcome(OperationOutcome::Unresolved, OperationCleanup::Unconfirmed,),
            Err(BackendError::Transient(_))
        ));
    }
}
