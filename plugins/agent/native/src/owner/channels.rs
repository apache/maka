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

mod interactive;

pub(in crate::owner) use self::interactive::is_desktop_only_settings_approval;

use self::interactive::{AddressablePrompt, AssignedPrompt, InteractiveTracker, ReplyDecision};
use super::{BotOutboxRead, Owner};
use maka_agent_api::contract::{
    AttachmentRejection, AttachmentUploadResult, BotMessage, BotOpened, BotRejection,
    InteractionRejection, InteractionResult, SendRejection, SendResult,
};
use maka_agent_facts::{
    configuration::ModelSelection,
    executor::BackendPreference,
    interaction::{InteractionAnswer, InteractionRequest},
    language::Language,
};
use maka_agent_state::{artifacts::SessionScope, queue::MessageResolution};
use maka_capabilities::call::{Attachments, Identity, immutable_bytes};
use maka_config::channels::{
    ChannelAttachmentRef, ChannelMediaCapabilities, FeedbackStage, InboxFinalStatus,
    InteractionDelivery, InteractionEnqueueResult, MAX_CHANNEL_ATTACHMENTS_PER_MESSAGE,
    PendingInbox, WorkerAccount, derive_respond_operation_id, format_degraded_attachment_notice,
};
use maka_event_log::{CommitTopic, root_store::RootSubscription};
use maka_plugin_core::{
    contract::ServiceTarget,
    operation::{OperationCleanup, OperationOutcome, OperationResult, Receipt},
};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const BRIDGE_FALLBACK_POLL: Duration = Duration::from_secs(5);

fn derive_upload_operation_id(inbox_operation_id: Uuid, index: usize) -> Uuid {
    let mut hasher = Sha256::new();
    hasher.update(b"maka.channel.upload.v1\0");
    hasher.update(inbox_operation_id.as_bytes());
    hasher.update(b"\0");
    hasher.update((index as u64).to_be_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

fn combine_text_and_notes(text: &str, notes: &[String]) -> String {
    if notes.is_empty() {
        return text.to_owned();
    }
    let joined = notes.join("\n");
    if text.trim().is_empty() {
        joined
    } else {
        format!("{text}\n\n{joined}")
    }
}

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RespondOutcome {
    Recorded,
    AlreadyResolved,
    AuthorizationChanged,
    Rejected,
}

struct ActiveTurn {
    session_id: String,
    turn_id: String,
    conversation_id: String,
    sender_id: String,
}

struct ChannelPrompts {
    assigned: Vec<AssignedPrompt>,
    targets_by_dedup_key: BTreeMap<String, BTreeSet<(String, String)>>,
    active_turn_keys: HashSet<String>,
}

struct RunningWorker {
    generation: u64,
    stop: CancellationToken,
    exited: Arc<AtomicBool>,
    task: JoinHandle<()>,
}

impl RunningWorker {
    fn is_exited(&self) -> bool {
        self.exited.load(Ordering::Acquire) || self.task.is_finished()
    }
}

struct WorkerExitGuard {
    exited: Arc<AtomicBool>,
    notify: Arc<tokio::sync::Notify>,
}

impl Drop for WorkerExitGuard {
    fn drop(&mut self) {
        // Store before notify so supervisor sees exited even before Tokio marks JoinHandle finished.
        self.exited.store(true, Ordering::Release);
        self.notify.notify_one();
    }
}

#[derive(Default)]
struct SupervisorBackoff {
    entries: BTreeMap<Uuid, (u64, Instant)>,
}

impl SupervisorBackoff {
    fn record_panic(&mut self, id: Uuid, generation: u64, now: Instant) {
        self.entries
            .insert(id, (generation, now + BRIDGE_FALLBACK_POLL));
    }

    fn prune(&mut self, accounts: &[WorkerAccount], now: Instant) {
        self.entries.retain(|id, (generation, retry_at)| {
            *retry_at > now
                && accounts
                    .iter()
                    .any(|account| account.id == *id && account.generation == *generation)
        });
    }

    fn clear(&mut self) {
        self.entries.clear();
    }

    fn is_cooling_down(&self, id: &Uuid) -> bool {
        self.entries.contains_key(id)
    }

    fn next_delay(&self, now: Instant) -> Option<Duration> {
        self.entries
            .values()
            .map(|(_, retry_at)| retry_at.saturating_duration_since(now))
            .min()
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChannelWorkerSessionMeta {
    #[serde(default)]
    parent_session_id: Option<String>,
    #[serde(default)]
    title: String,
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
        let mut panic_backoff = SupervisorBackoff::default();
        let worker_exited = Arc::new(tokio::sync::Notify::new());
        let mut configuration_unavailable = false;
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
                    configuration_unavailable = false;
                    let now = Instant::now();
                    panic_backoff.prune(&accounts, now);
                    let obsolete: Vec<_> = running
                        .iter()
                        .filter(|(id, worker)| {
                            worker.is_exited()
                                || !accounts.iter().any(|account| {
                                    account.id == **id && account.generation == worker.generation
                                })
                        })
                        .map(|(id, _)| *id)
                        .collect();
                    for id in obsolete {
                        if let Some(worker) = running.remove(&id) {
                            let generation = worker.generation;
                            worker.stop.cancel();
                            if worker.task.await.is_err() {
                                tracing::error!("Channel bridge worker cleanup failed");
                                if accounts.iter().any(|account| {
                                    account.id == id && account.generation == generation
                                }) {
                                    panic_backoff.record_panic(id, generation, Instant::now());
                                }
                            }
                        }
                    }
                    for account in accounts {
                        if panic_backoff.is_cooling_down(&account.id) {
                            continue;
                        }
                        let std::collections::btree_map::Entry::Vacant(entry) =
                            running.entry(account.id)
                        else {
                            continue;
                        };
                        let stop = self.stop.child_token();
                        let owner = self.clone();
                        let worker_stop = stop.clone();
                        let exited = Arc::new(AtomicBool::new(false));
                        let worker_guard = WorkerExitGuard {
                            exited: exited.clone(),
                            notify: worker_exited.clone(),
                        };
                        entry.insert(RunningWorker {
                            generation: account.generation,
                            stop,
                            exited,
                            task: tokio::spawn(async move {
                                let _guard = worker_guard;
                                owner.run_channel_bridge(account, worker_stop).await;
                            }),
                        });
                    }
                }
                Err(_) => {
                    panic_backoff.clear();
                    for (_, worker) in std::mem::take(&mut running) {
                        worker.stop.cancel();
                        if worker.task.await.is_err() {
                            tracing::error!("Channel bridge worker cleanup failed");
                        }
                    }
                    if !configuration_unavailable {
                        configuration_unavailable = true;
                        tracing::error!(
                            "Channel configuration unavailable; bridge workers stopped"
                        );
                    }
                }
            }
            let retry_delay = if configuration_unavailable || config_changes.is_none() {
                Some(BRIDGE_FALLBACK_POLL)
            } else {
                panic_backoff.next_delay(Instant::now())
            };
            tokio::select! {
                _ = self.stop.cancelled() => break,
                alive = wait_watch(config_changes.as_mut()) => {
                    if !alive {
                        config_changes = None;
                    }
                }
                _ = worker_exited.notified(), if !running.is_empty() => {},
                _ = tokio::time::sleep(retry_delay.unwrap_or(BRIDGE_FALLBACK_POLL)), if retry_delay.is_some() => {},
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
        let mut bot_watch_changes = Some(self.store.subscribe_topic(CommitTopic::BotWatches));
        let mut bot_changes = Some(self.bot_changes());
        let mut interaction_changes = self.durable.interactions().subscribe().ok();
        let mut interactive_tracker = InteractiveTracker::default();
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
            if let Some(rx) = bot_watch_changes.as_mut() {
                rx.borrow_and_update();
            }
            if let Some(rx) = bot_changes.as_mut() {
                rx.borrow_and_update();
            }
            if let Some(rx) = interaction_changes.as_mut() {
                rx.borrow_and_update();
            }
            let producer = tokio::select! {
                _ = stop.cancelled() => break,
                guard = self.producer() => match guard {
                    Some(guard) => guard,
                    None => break,
                },
            };
            let interactive_push = self
                .sync_pending_interactions(&account, &mut interactive_tracker)
                .await;
            let interactive_reply = self
                .dispatch_interactive_replies(&account, &stop, &mut interactive_tracker)
                .await;
            // Drain all queued interactive replies and never dispatch a queued inbox item
            // newer than what dispatch_interactive_replies inspected in this iteration.
            let (interactive_reply_outcome, inbound) = match interactive_reply {
                Ok((
                    outcome @ (DispatchOutcome::Waiting | DispatchOutcome::Idle),
                    max_inspected,
                )) => {
                    let inbound = self
                        .dispatch_pending_once(&account, max_inspected, &stop)
                        .await;
                    (Ok(outcome), inbound)
                }
                Ok((DispatchOutcome::Progressed, _)) => {
                    (Ok(DispatchOutcome::Progressed), Ok(DispatchOutcome::Idle))
                }
                Err(error) => (Err(error), Ok(DispatchOutcome::Idle)),
            };
            let proactive = self.dispatch_proactive_once(&account).await;
            drop(producer);
            let mut progressed = false;
            let mut needs_retry = false;
            for (phase, result) in [
                ("interactive_push", interactive_push),
                ("interactive_reply", interactive_reply_outcome),
                ("inbound", inbound),
                ("proactive", proactive),
            ] {
                match result {
                    Ok(DispatchOutcome::Progressed) => progressed = true,
                    Ok(DispatchOutcome::Waiting) => needs_retry = true,
                    Ok(DispatchOutcome::Idle) => {}
                    Err(error) => {
                        needs_retry = true;
                        if !stop.is_cancelled() {
                            tracing::warn!(
                                account_id = %account.id,
                                generation = account.generation,
                                phase,
                                error = %error,
                                "Channel bridge dispatch deferred"
                            );
                        }
                    }
                }
            }
            if progressed {
                continue;
            }
            let needs_fallback_poll = needs_retry
                || config_changes.is_none()
                || queue_changes.is_none()
                || run_changes.is_none()
                || bot_watch_changes.is_none()
                || bot_changes.is_none()
                || interaction_changes.is_none();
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
                alive = wait_root_change(bot_watch_changes.as_mut()) => {
                    if !alive {
                        bot_watch_changes = None;
                    }
                }
                alive = wait_watch(bot_changes.as_mut()) => {
                    if !alive {
                        bot_changes = None;
                    }
                }
                alive = wait_watch(interaction_changes.as_mut()) => {
                    if !alive {
                        interaction_changes = None;
                    }
                }
                _ = tokio::time::sleep(BRIDGE_FALLBACK_POLL), if needs_fallback_poll => {},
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
        self.channel_mutation_with_attachments(method, input, operation, Attachments::new(), stop)
            .await
    }

    async fn channel_mutation_with_attachments(
        &self,
        method: &str,
        input: Value,
        operation: Uuid,
        attachments: Attachments,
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
                    attachments,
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
                    host_root_id: None,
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
                        host_root_id: None,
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
        account: &WorkerAccount,
        session_id: &str,
        pending: &PendingInbox,
        stop: &CancellationToken,
    ) -> Result<String, BackendError> {
        let mut uploaded_ids = Vec::new();
        let mut fallback_notes = Vec::new();
        for (idx, att) in pending.attachments.iter().enumerate() {
            let loaded = self
                .configuration
                .channel_media_read_inbound(
                    self.data_source.deployment,
                    account.id,
                    account.generation,
                    att.media_id,
                )
                .await
                .map_err(|error| BackendError::Transient(error.to_string()))?;
            let Some((meta, bytes)) = loaded else {
                fallback_notes.push(format_degraded_attachment_notice(
                    &att.name,
                    att.bytes,
                    Some("unavailable"),
                ));
                continue;
            };
            let byte_len = bytes.len();
            let (digest, bytes) = if byte_len > 256 * 1024 {
                tokio::task::spawn_blocking(move || {
                    let digest = format!("sha256:{}", hex::encode(Sha256::digest(&bytes)));
                    (digest, bytes)
                })
                .await
                .map_err(|error| BackendError::Transient(error.to_string()))?
            } else {
                let digest = format!("sha256:{}", hex::encode(Sha256::digest(&bytes)));
                (digest, bytes)
            };
            let mut resources = Attachments::new();
            resources.insert("file".into(), immutable_bytes(meta.name.clone(), bytes));
            let upload_op = derive_upload_operation_id(pending.operation_id, idx);
            let raw = self
                .channel_mutation_with_attachments(
                    "uploadAttachment",
                    json!({
                        "sessionId": session_id,
                        "name": meta.name,
                        "bytes": byte_len,
                        "digest": digest,
                    }),
                    upload_op,
                    resources,
                    stop,
                )
                .await?;
            let parsed: AttachmentUploadResult = serde_json::from_value(raw).map_err(|error| {
                BackendError::Terminal(format!("channel_upload_response_invalid: {error}"))
            })?;
            match parsed {
                AttachmentUploadResult::Uploaded { attachment } => {
                    uploaded_ids.push(attachment.id);
                }
                AttachmentUploadResult::Rejected {
                    reason: AttachmentRejection::InvalidFile,
                } => {
                    fallback_notes.push(format_degraded_attachment_notice(
                        &att.name,
                        att.bytes,
                        Some("unsupported"),
                    ));
                }
                AttachmentUploadResult::Rejected {
                    reason: AttachmentRejection::Archived,
                } => {
                    return Err(BackendError::Terminal("agent_session_archived".into()));
                }
                AttachmentUploadResult::Rejected {
                    reason: AttachmentRejection::Closed,
                } => {
                    return Err(BackendError::Transient("agent_session_closed".into()));
                }
            }
        }
        let message = combine_text_and_notes(&pending.text, &fallback_notes);
        if message.trim().is_empty() && uploaded_ids.is_empty() {
            return Err(BackendError::Terminal("channel_empty_message".into()));
        }
        let mut payload = json!({
            "sessionId": session_id,
            "message": message,
            "delivery": "queue",
        });
        if !uploaded_ids.is_empty() {
            payload["attachments"] = json!(uploaded_ids);
        }
        if let Some(backend) = self.channel_default_backend(session_id).await? {
            payload["backend"] = serde_json::to_value(backend).map_err(|error| {
                BackendError::Terminal(format!("channel_send_input_invalid: {error}"))
            })?;
        }
        let sent = self
            .channel_mutation("send", payload, pending.operation_id, stop)
            .await?;
        parse_send_result(sent)
    }

    async fn prepare_channel_outbound(
        &self,
        account: &WorkerAccount,
        session_id: &str,
        chunk: &BotMessage,
    ) -> Result<Option<(String, Vec<ChannelAttachmentRef>)>, String> {
        let caps = ChannelMediaCapabilities::for_kind(&account.channel_kind);
        let mut staged: Vec<ChannelAttachmentRef> = Vec::new();
        let mut degraded_notes = Vec::new();
        for att in &chunk.attachments {
            if !caps.supports_outbound {
                degraded_notes.push(format_degraded_attachment_notice(
                    &att.name, att.bytes, None,
                ));
                continue;
            }
            if staged.len() >= MAX_CHANNEL_ATTACHMENTS_PER_MESSAGE {
                degraded_notes.push(format_degraded_attachment_notice(
                    &att.name,
                    att.bytes,
                    Some("attachment limit"),
                ));
                continue;
            }
            if att.bytes > caps.max_outbound_bytes {
                degraded_notes.push(format_degraded_attachment_notice(
                    &att.name,
                    att.bytes,
                    Some("too large"),
                ));
                continue;
            }
            let max_bytes = usize::try_from(caps.max_outbound_bytes).unwrap_or(usize::MAX);
            let read_result = match self
                .durable
                .artifacts()
                .with_content(
                    SessionScope {
                        owner: self.run_owner(),
                        session: session_id.to_owned(),
                    },
                    att.id.clone(),
                    move |_, reader| {
                        use std::io::Read as _;
                        let mut buf = Vec::new();
                        let mut limited = reader.take(max_bytes as u64 + 1);
                        limited.read_to_end(&mut buf)?;
                        if buf.len() > max_bytes {
                            return Ok::<_, std::io::Error>(None);
                        }
                        Ok(Some(buf))
                    },
                )
                .await
            {
                Ok(res) => res,
                Err(error) => {
                    let cleanup: Vec<Uuid> = staged.iter().map(|a| a.media_id).collect();
                    let _ = self
                        .configuration
                        .channel_media_cleanup(account.id, cleanup)
                        .await;
                    return Err(error.to_string());
                }
            };
            let bytes = match read_result {
                Some(Ok(Some(bytes))) if !bytes.is_empty() => bytes,
                Some(Ok(None)) => {
                    degraded_notes.push(format_degraded_attachment_notice(
                        &att.name,
                        att.bytes,
                        Some("too large"),
                    ));
                    continue;
                }
                Some(Ok(Some(_))) | None => {
                    degraded_notes.push(format_degraded_attachment_notice(
                        &att.name,
                        att.bytes,
                        Some("unavailable"),
                    ));
                    continue;
                }
                Some(Err(err)) => {
                    let cleanup: Vec<Uuid> = staged.iter().map(|a| a.media_id).collect();
                    let _ = self
                        .configuration
                        .channel_media_cleanup(account.id, cleanup)
                        .await;
                    return Err(err.to_string());
                }
            };
            let staged_name = maka_agent_facts::attachment::sanitize_attachment_filename(&att.name);
            match self
                .configuration
                .channel_media_stage_outbound(
                    self.data_source.deployment,
                    account.id,
                    account.generation,
                    staged_name,
                    att.mime_type.clone(),
                    bytes,
                )
                .await
            {
                Ok(maka_config::channel_media::StageOutboundMedia::Staged(staged_ref)) => {
                    staged.push(staged_ref);
                }
                Ok(maka_config::channel_media::StageOutboundMedia::CapacityReached) => {
                    degraded_notes.push(format_degraded_attachment_notice(
                        &att.name,
                        att.bytes,
                        Some("staging queue full"),
                    ));
                    continue;
                }
                Ok(maka_config::channel_media::StageOutboundMedia::Inactive) => {
                    let cleanup: Vec<Uuid> = staged.iter().map(|a| a.media_id).collect();
                    let _ = self
                        .configuration
                        .channel_media_cleanup(account.id, cleanup)
                        .await;
                    return Ok(None);
                }
                Err(error) => {
                    let cleanup: Vec<Uuid> = staged.iter().map(|a| a.media_id).collect();
                    let _ = self
                        .configuration
                        .channel_media_cleanup(account.id, cleanup)
                        .await;
                    return Err(error.to_string());
                }
            }
        }
        let body = super::bot::combine_bot_message_text_and_choices(
            chunk.sequence,
            &chunk.text,
            chunk.choices.as_ref(),
        );
        let text = combine_text_and_notes(&body, &degraded_notes);
        Ok(Some((text, staged)))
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
        max_inspected_sequence: i64,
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
        if pending.submitted.is_none() && pending.sequence > max_inspected_sequence {
            // A queued message arrived after dispatch_interactive_replies took its snapshot;
            // yield so the next iteration inspects it before sending to MakaBot.
            return Ok(DispatchOutcome::Progressed);
        }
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
                .channel_send_message(account, session, &pending, stop)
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
        let head_outcome = self.dispatch_submitted_inbox(account, &mut pending).await?;
        if head_outcome != DispatchOutcome::Waiting {
            return Ok(head_outcome);
        }
        // When the head inbox is waiting (e.g. a queued IM message behind an active desktop Run),
        // also advance any later already-dispatched inboxes (such as a steered choice reply) so
        // their live Run replies are forwarded without head-of-line blocking; channel_outbox_enqueue
        // guarantees per-(recipient, session, bot_outbox_sequence) delivery-fact idempotency.
        let later_dispatched = self
            .configuration
            .channel_dispatched_inboxes(
                deployment,
                account.id,
                account.generation,
                pending.sequence,
                32,
            )
            .await
            .map_err(|error| error.to_string())?;
        for mut item in later_dispatched {
            let authorized = self
                .configuration
                .channel_authorized(
                    deployment,
                    account.id,
                    account.generation,
                    item.conversation_id.clone(),
                    item.sender_id.clone(),
                )
                .await
                .map_err(|error| error.to_string())?;
            if !authorized {
                return self
                    .fail_channel_inbox(
                        account,
                        &item,
                        InboxFinalStatus::Rejected,
                        "sender_unauthorized",
                    )
                    .await;
            }
            match self.dispatch_submitted_inbox(account, &mut item).await? {
                DispatchOutcome::Progressed => return Ok(DispatchOutcome::Progressed),
                DispatchOutcome::Idle | DispatchOutcome::Waiting => {}
            }
        }
        Ok(DispatchOutcome::Waiting)
    }

    async fn dispatch_submitted_inbox(
        &self,
        account: &WorkerAccount,
        pending: &mut PendingInbox,
    ) -> Result<DispatchOutcome, String> {
        let deployment = self.data_source.deployment;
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
                        pending,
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
                            pending,
                            InboxFinalStatus::Rejected,
                            "sender_unauthorized",
                        )
                        .await;
                }
                let Some((text, staged_attachments)) = self
                    .prepare_channel_outbound(account, session, chunk)
                    .await?
                else {
                    return Ok(DispatchOutcome::Idle);
                };
                if text.is_empty() && staged_attachments.is_empty() {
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
                } else {
                    let cleanup_ids: Vec<Uuid> =
                        staged_attachments.iter().map(|a| a.media_id).collect();
                    let enqueued = self
                        .configuration
                        .channel_outbox_enqueue(
                            deployment,
                            account.id,
                            account.generation,
                            pending.sequence,
                            chunk.sequence,
                            text,
                            staged_attachments,
                        )
                        .await
                        .map_err(|error| error.to_string());
                    match enqueued {
                        Ok(true) => {}
                        Ok(false) => {
                            let _ = self
                                .configuration
                                .channel_media_cleanup(account.id, cleanup_ids)
                                .await;
                            return Ok(DispatchOutcome::Idle);
                        }
                        Err(err) => {
                            let _ = self
                                .configuration
                                .channel_media_cleanup(account.id, cleanup_ids)
                                .await;
                            return Err(err);
                        }
                    }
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
        let mut skipped_through = None;
        for chunk in &outbox.messages {
            let proactive =
                if chunk.text.is_empty() && chunk.attachments.is_empty() && chunk.choices.is_none()
                {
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
            let Some((text, staged_attachments)) = self
                .prepare_channel_outbound(account, &bot_session, chunk)
                .await?
            else {
                return Ok(DispatchOutcome::Idle);
            };
            if text.is_empty() && staged_attachments.is_empty() {
                skipped_through = Some(chunk.sequence);
                continue;
            }
            skipped_through = None;
            let cleanup_ids: Vec<Uuid> = staged_attachments.iter().map(|a| a.media_id).collect();
            let enqueued = self
                .configuration
                .channel_proactive_enqueue(
                    deployment,
                    account.id,
                    account.generation,
                    bot_session.clone(),
                    chunk.sequence,
                    text,
                    staged_attachments,
                )
                .await
                .map_err(|error| error.to_string());
            match enqueued {
                Ok(true) => {}
                Ok(false) => {
                    let _ = self
                        .configuration
                        .channel_media_cleanup(account.id, cleanup_ids)
                        .await;
                    return Ok(DispatchOutcome::Idle);
                }
                Err(err) => {
                    let _ = self
                        .configuration
                        .channel_media_cleanup(account.id, cleanup_ids)
                        .await;
                    return Err(err);
                }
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

    async fn channel_language(&self) -> Language {
        match self.configuration.runtime_policy().await {
            Ok(snapshot) => self.resolve_language(&snapshot),
            Err(_) => self.configured_locale.resolve(self.native_language),
        }
    }

    async fn collect_channel_prompts(
        &self,
        account: &WorkerAccount,
    ) -> Result<ChannelPrompts, String> {
        // Resolve active_turn before snapshotting pending_all so an interactive turn that
        // settles concurrently can never be observed in pending_records with active_turn = None
        // and misrouted to other proactive recipients on the same channel account.
        let deployment = self.data_source.deployment;
        let active_turn = match self
            .configuration
            .channel_pending_inbox(deployment, account.id, account.generation)
            .await
            .map_err(|error| error.to_string())?
        {
            Some(pending) => match pending.submitted {
                Some((session_id, message_id)) => {
                    match self.channel_turn_state(&session_id, &message_id).await? {
                        TurnState::Running {
                            turn_id,
                            terminal: false,
                        } => Some(ActiveTurn {
                            session_id,
                            turn_id,
                            conversation_id: pending.conversation_id,
                            sender_id: pending.sender_id,
                        }),
                        _ => None,
                    }
                }
                None => None,
            },
            None => None,
        };
        let pending_records = self
            .durable
            .interactions()
            .pending_all(self.run_owner())
            .await
            .map_err(|error| error.to_string())?;
        if pending_records.is_empty() {
            return Ok(ChannelPrompts {
                assigned: Vec::new(),
                targets_by_dedup_key: BTreeMap::new(),
                active_turn_keys: HashSet::new(),
            });
        }
        self.bot.load().await.map_err(|error| error.to_string())?;

        let bot_session = self.bot.session();
        let active_session = active_turn
            .as_ref()
            .map(|active| active.session_id.as_str());
        let mut candidate_workers = BTreeSet::new();
        if bot_session.is_some() {
            for record in &pending_records {
                let session_id = record.execution.session_id.as_str();
                if bot_session.as_deref() != Some(session_id) && active_session != Some(session_id)
                {
                    candidate_workers.insert(record.execution.session_id.clone());
                }
            }
        }
        let mut worker_titles: HashMap<String, Option<String>> = HashMap::new();
        if let Some(bot) = &bot_session
            && !candidate_workers.is_empty()
        {
            let mut watched_candidates = Vec::new();
            for worker in candidate_workers {
                if self
                    .bot
                    .has_watch(&worker)
                    .await
                    .map_err(|error| error.to_string())?
                {
                    watched_candidates.push(worker);
                }
            }
            if !watched_candidates.is_empty() {
                let stored_sessions = self
                    .store
                    .get_sessions::<ChannelWorkerSessionMeta>(watched_candidates)
                    .await
                    .map_err(|_| "agent_store_unavailable")?;
                for (worker, stored) in stored_sessions {
                    if !stored.archived
                        && stored.configuration.parent_session_id.as_deref() == Some(bot.as_str())
                    {
                        let title = (!stored.configuration.title.trim().is_empty())
                            .then(|| stored.configuration.title);
                        worker_titles.insert(worker, title);
                    }
                }
            }
        }

        let mut raw_prompts = Vec::new();
        let mut covered_child_requests: HashSet<(String, String)> = HashSet::new();
        for record in pending_records {
            if record.outcome.is_some()
                || interactive::is_desktop_only_settings_approval(&record.request)
            {
                continue;
            }
            let session_id = record.execution.session_id.as_str();
            let (is_worker, worker_title) = if bot_session.as_deref() == Some(session_id)
                || active_session == Some(session_id)
            {
                (false, None)
            } else if let Some(title) = worker_titles.get(session_id) {
                (true, title.clone())
            } else {
                continue;
            };
            let mut child_summary = None;
            if !is_worker
                && let InteractionRequest::SessionApproval {
                    session_id: child_session,
                    request_id: child_request,
                    answer,
                    ..
                } = &record.request
            {
                covered_child_requests.insert((child_session.clone(), child_request.clone()));
                let child_record = self
                    .durable
                    .interactions()
                    .read(child_session, child_request)
                    .await
                    .ok()
                    .flatten();
                if child_record.as_ref().is_some_and(|child| {
                    interactive::is_desktop_only_settings_approval(&child.request)
                }) {
                    continue;
                }
                child_summary = Some(interactive::summarize_child_approval(
                    child_record.as_ref(),
                    answer,
                ));
            }
            let matches_active_turn = active_turn.as_ref().is_some_and(|active| {
                active.session_id == record.execution.session_id
                    && active.turn_id == record.execution.turn_id
            });
            raw_prompts.push((
                is_worker,
                interactive::build_pending_prompt(
                    record,
                    worker_title,
                    child_summary,
                    matches_active_turn,
                ),
            ));
        }

        let mut filtered: Vec<interactive::PendingPrompt> = raw_prompts
            .into_iter()
            .filter(|(is_worker, prompt)| {
                !(*is_worker
                    && covered_child_requests.contains(&(
                        prompt.record.execution.session_id.clone(),
                        prompt.record.request_id.clone(),
                    )))
            })
            .map(|(_, prompt)| prompt)
            .collect();
        if filtered.is_empty() {
            return Ok(ChannelPrompts {
                assigned: Vec::new(),
                targets_by_dedup_key: BTreeMap::new(),
                active_turn_keys: HashSet::new(),
            });
        }
        filtered.sort_by(|a, b| {
            (
                a.record.created_at,
                &a.record.execution.session_id,
                &a.record.request_id,
            )
                .cmp(&(
                    b.record.created_at,
                    &b.record.execution.session_id,
                    &b.record.request_id,
                ))
        });

        let assigned = interactive::assign_short_ids(filtered);

        let proactive_recipients = self
            .configuration
            .channel_interaction_targets(deployment, account.id, account.generation)
            .await
            .map_err(|error| error.to_string())?;

        let mut targets_by_dedup_key = BTreeMap::new();
        let mut active_turn_keys = HashSet::new();
        for item in &assigned {
            let mut targets = BTreeSet::new();
            let matches_active_turn = active_turn.as_ref().is_some_and(|active| {
                active.session_id == item.prompt.record.execution.session_id
                    && active.turn_id == item.prompt.record.execution.turn_id
            });
            if matches_active_turn {
                active_turn_keys.insert(item.prompt.dedup_key.clone());
                if let Some(active) = &active_turn {
                    targets.insert((active.conversation_id.clone(), active.sender_id.clone()));
                }
            } else {
                for recipient in &proactive_recipients {
                    targets.insert((
                        recipient.conversation_id.clone(),
                        recipient.sender_id.clone(),
                    ));
                }
            }
            targets_by_dedup_key.insert(item.prompt.dedup_key.clone(), targets);
        }

        Ok(ChannelPrompts {
            assigned,
            targets_by_dedup_key,
            active_turn_keys,
        })
    }

    async fn sync_pending_interactions(
        &self,
        account: &WorkerAccount,
        tracker: &mut InteractiveTracker,
    ) -> Result<DispatchOutcome, String> {
        let collected = self.collect_channel_prompts(account).await?;
        let now = Instant::now();
        let live_keys: HashSet<String> = collected
            .assigned
            .iter()
            .map(|item| item.prompt.dedup_key.clone())
            .collect();
        let live_targets: HashSet<(String, String, String)> = collected
            .targets_by_dedup_key
            .iter()
            .flat_map(|(dedup_key, targets)| {
                targets
                    .iter()
                    .map(move |(conv, sender)| (conv.clone(), sender.clone(), dedup_key.clone()))
            })
            .collect();
        tracker.prune_settled(&live_keys, &live_targets, now);

        if collected.assigned.is_empty() {
            return Ok(DispatchOutcome::Idle);
        }

        let mut count_per_recipient: BTreeMap<(&str, &str), usize> = BTreeMap::new();
        for targets in collected.targets_by_dedup_key.values() {
            for (conv, sender) in targets {
                *count_per_recipient
                    .entry((conv.as_str(), sender.as_str()))
                    .or_default() += 1;
            }
        }

        let language = self.channel_language().await;
        let deployment = self.data_source.deployment;
        let mut progressed = false;
        for item in &collected.assigned {
            let Some(targets) = collected.targets_by_dedup_key.get(&item.prompt.dedup_key) else {
                continue;
            };
            let is_active_turn = collected.active_turn_keys.contains(&item.prompt.dedup_key);
            for (conv, sender) in targets {
                if tracker.is_notified(conv, sender, &item.prompt.dedup_key) {
                    continue;
                }
                let has_multiple = count_per_recipient
                    .get(&(conv.as_str(), sender.as_str()))
                    .copied()
                    .unwrap_or(0)
                    > 1;
                let require_short_id = has_multiple
                    || tracker.has_recent_external_settled_approval(
                        conv,
                        sender,
                        now,
                        &item.prompt.dedup_key,
                    );
                let text =
                    interactive::format_prompt(item, is_active_turn, require_short_id, language);
                match self
                    .configuration
                    .channel_interaction_enqueue(
                        deployment,
                        account.id,
                        account.generation,
                        conv.clone(),
                        sender.clone(),
                        item.prompt.dedup_key.clone(),
                        text,
                    )
                    .await
                    .map_err(|error| error.to_string())?
                {
                    InteractionEnqueueResult::Enqueued => {
                        tracker.mark_notified(conv, sender, item);
                        progressed = true;
                    }
                    InteractionEnqueueResult::AlreadyExists => {
                        tracker.mark_notified(conv, sender, item);
                    }
                    InteractionEnqueueResult::Skipped => {}
                }
            }
        }
        Ok(if progressed {
            DispatchOutcome::Progressed
        } else {
            DispatchOutcome::Idle
        })
    }

    async fn channel_respond(
        &self,
        session_id: &str,
        request_id: &str,
        answer: &InteractionAnswer,
        inbox_operation_id: Uuid,
        stop: &CancellationToken,
    ) -> Result<RespondOutcome, BackendError> {
        let answer_json = serde_json::to_value(answer).map_err(|error| {
            BackendError::Terminal(format!("channel_respond_input_invalid: {error}"))
        })?;
        let payload = json!({
            "sessionId": session_id,
            "requestId": request_id,
            "answer": answer_json,
        });
        let respond_operation =
            derive_respond_operation_id(inbox_operation_id, session_id, request_id);
        let raw = self
            .channel_mutation("respond", payload, respond_operation, stop)
            .await?;
        let parsed: InteractionResult = serde_json::from_value(raw).map_err(|error| {
            BackendError::Terminal(format!("channel_respond_response_invalid: {error}"))
        })?;
        match parsed {
            InteractionResult::Recorded { record } => match record.outcome.as_ref() {
                Some(outcome) if !answer.matches_outcome(outcome) => {
                    Ok(RespondOutcome::AlreadyResolved)
                }
                _ => Ok(RespondOutcome::Recorded),
            },
            InteractionResult::Rejected { reason } => match reason {
                InteractionRejection::Closed | InteractionRejection::Unavailable => {
                    Ok(RespondOutcome::AlreadyResolved)
                }
                InteractionRejection::AuthorizationChanged => {
                    Ok(RespondOutcome::AuthorizationChanged)
                }
                _ => Ok(RespondOutcome::Rejected),
            },
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn channel_respond_bot_choice(
        &self,
        session_id: &str,
        sequence: u64,
        choice_id: &str,
        selected_option_ids: &[String],
        note: Option<&str>,
        expected_revision: Option<u64>,
        inbox_operation_id: Uuid,
        stop: &CancellationToken,
    ) -> Result<crate::contract::BotChoiceRespondResult, BackendError> {
        let mut payload = json!({
            "sessionId": session_id,
            "sequence": sequence,
            "choiceId": choice_id,
            "selectedOptionIds": selected_option_ids,
        });
        if let Some(note) = note {
            payload["note"] = json!(note);
        }
        if let Some(expected_revision) = expected_revision {
            payload["expectedRevision"] = json!(expected_revision);
        }
        // Reuse `pending.operation_id` directly so `channel_inbox_contains_operation`
        // returns true and the enqueued user decision message retains `from_channel = true`.
        let raw = self
            .channel_mutation("respondBotChoice", payload, inbox_operation_id, stop)
            .await?;
        serde_json::from_value(raw).map_err(|error| {
            BackendError::Terminal(format!(
                "channel_respond_bot_choice_response_invalid: {error}"
            ))
        })
    }

    async fn complete_interactive_inbox(
        &self,
        account: &WorkerAccount,
        pending: &PendingInbox,
        reply_text: String,
    ) -> Result<DispatchOutcome, String> {
        let deployment = self.data_source.deployment;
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
                    pending,
                    InboxFinalStatus::Rejected,
                    "sender_unauthorized",
                )
                .await;
        }
        if !self
            .configuration
            .channel_outbox_enqueue(
                deployment,
                account.id,
                account.generation,
                pending.sequence,
                1,
                reply_text,
                Vec::new(),
            )
            .await
            .map_err(|error| error.to_string())?
        {
            return Ok(DispatchOutcome::Idle);
        }
        self.configuration
            .channel_inbox_advance(
                deployment,
                account.id,
                account.generation,
                pending.sequence,
                1,
                Some(InboxFinalStatus::Completed),
            )
            .await
            .map_err(|error| error.to_string())?;
        log_feedback(account, pending.sequence, FeedbackStage::Completed, None);
        Ok(DispatchOutcome::Progressed)
    }

    async fn dispatch_interactive_replies(
        &self,
        account: &WorkerAccount,
        stop: &CancellationToken,
        tracker: &mut InteractiveTracker,
    ) -> Result<(DispatchOutcome, i64), String> {
        const PAGE_LIMIT: usize = 64;
        let deployment = self.data_source.deployment;
        let mut after_sequence = 0i64;
        let first_page = self
            .configuration
            .channel_queued_inbox(
                deployment,
                account.id,
                account.generation,
                after_sequence,
                PAGE_LIMIT,
            )
            .await
            .map_err(|error| error.to_string())?;
        if first_page.is_empty() {
            return Ok((DispatchOutcome::Idle, 0));
        }

        let collected = self.collect_channel_prompts(account).await?;
        let now = Instant::now();
        let live_keys: HashSet<String> = collected
            .assigned
            .iter()
            .map(|item| item.prompt.dedup_key.clone())
            .collect();
        let live_targets: HashSet<(String, String, String)> = collected
            .targets_by_dedup_key
            .iter()
            .flat_map(|(dedup_key, targets)| {
                targets
                    .iter()
                    .map(move |(conv, sender)| (conv.clone(), sender.clone(), dedup_key.clone()))
            })
            .collect();
        tracker.prune_settled(&live_keys, &live_targets, now);
        let language = self.channel_language().await;
        let mut delivery_cache: HashMap<(String, String, String), Option<InteractionDelivery>> =
            HashMap::new();

        let mut page = first_page;
        loop {
            let page_len = page.len();
            if let Some(last) = page.last() {
                after_sequence = last.sequence;
            }
            for pending in page {
                if !pending.attachments.is_empty() {
                    continue;
                }
                let key = (pending.conversation_id.clone(), pending.sender_id.clone());
                let mut addressable = Vec::new();
                for item in &collected.assigned {
                    let targeted = collected
                        .targets_by_dedup_key
                        .get(&item.prompt.dedup_key)
                        .is_some_and(|targets| targets.contains(&key));
                    if !targeted {
                        continue;
                    }
                    let cache_key = (
                        pending.conversation_id.clone(),
                        pending.sender_id.clone(),
                        item.prompt.dedup_key.clone(),
                    );
                    let delivery = if let Some(cached) = delivery_cache.get(&cache_key) {
                        *cached
                    } else {
                        let status = self
                            .configuration
                            .channel_interaction_delivery_status(
                                deployment,
                                account.id,
                                account.generation,
                                pending.conversation_id.clone(),
                                pending.sender_id.clone(),
                                item.prompt.dedup_key.clone(),
                            )
                            .await
                            .map_err(|error| error.to_string())?;
                        delivery_cache.insert(cache_key, status);
                        status
                    };
                    let bare_reply_eligible = matches!(
                        delivery,
                        Some(InteractionDelivery::Delivered { delivered_at })
                            if pending.updated_at >= delivered_at
                                && pending.updated_at >= item.prompt.record.created_at
                    );
                    addressable.push(AddressablePrompt {
                        assigned: item.clone(),
                        is_active_turn: collected.active_turn_keys.contains(&item.prompt.dedup_key),
                        bare_reply_eligible,
                    });
                }
                // Route explicit `D<sequence> ...` inline choice card replies through the
                // shared Host `respondBotChoice` path ONLY when:
                // 1. It does not collide with an active interactive short ID;
                // 2. `D<sequence>` matches an actual existing choice card in Bot outbox;
                // 3. The body carries an explicit option token or `other <note>` subcommand
                //    (ordinary chat like "D3 怎么画柱状图" passes straight through to normal IM chat).
                if let Some(cmd) = super::bot::parse_bot_choice_im_command(&pending.text) {
                    let collides_active_interactive = addressable
                        .iter()
                        .any(|item| item.assigned.short_id == cmd.raw_prefix);
                    if !collides_active_interactive {
                        self.bot.load().await.map_err(|error| error.to_string())?;
                        let matched_card = match self.bot.session() {
                            Some(bot_session) => self
                                .bot
                                .outbox_message(&bot_session, cmd.sequence)
                                .await?
                                .and_then(|msg| msg.choices)
                                .map(|prompt| (bot_session, prompt)),
                            None => None,
                        };
                        if let Some((bot_session, prompt)) = matched_card {
                            let parsed =
                                super::bot::parse_bot_choice_im_selection(&prompt, &cmd.body);
                            if cmd.revision.is_some()
                                || !matches!(
                                    parsed,
                                    super::bot::BotChoiceImSelection::NotAChoiceReply
                                )
                            {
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
                                        .await
                                        .map(|outcome| (outcome, after_sequence));
                                }
                                let claimed_rev = cmd.revision.unwrap_or(0);
                                if cmd.revision.is_some() {
                                    if let Some(existing) = &prompt.resolution {
                                        let reply_text =
                                            super::bot::format_bot_choice_im_already_resolved(
                                                cmd.sequence,
                                                existing,
                                            );
                                        return self
                                            .complete_interactive_inbox(
                                                account, &pending, reply_text,
                                            )
                                            .await
                                            .map(|outcome| (outcome, after_sequence));
                                    }
                                    if let Some(dismissed) = &prompt.dismissed {
                                        let reply_text = super::bot::format_bot_choice_im_dismissed(
                                            cmd.sequence,
                                            dismissed,
                                        );
                                        return self
                                            .complete_interactive_inbox(
                                                account, &pending, reply_text,
                                            )
                                            .await
                                            .map(|outcome| (outcome, after_sequence));
                                    }
                                    if claimed_rev != prompt.revision {
                                        let reply_text = super::bot::format_bot_choice_im_updated(
                                            cmd.sequence,
                                            &prompt,
                                        );
                                        return self
                                            .complete_interactive_inbox(
                                                account, &pending, reply_text,
                                            )
                                            .await
                                            .map(|outcome| (outcome, after_sequence));
                                    }
                                }
                                match parsed {
                                    super::bot::BotChoiceImSelection::InvalidSyntax => {
                                        let reply_text = if let Some(existing) = &prompt.resolution
                                        {
                                            super::bot::format_bot_choice_im_already_resolved(
                                                cmd.sequence,
                                                existing,
                                            )
                                        } else if let Some(dismissed) = &prompt.dismissed {
                                            super::bot::format_bot_choice_im_dismissed(
                                                cmd.sequence,
                                                dismissed,
                                            )
                                        } else if claimed_rev != prompt.revision {
                                            super::bot::format_bot_choice_im_updated(
                                                cmd.sequence,
                                                &prompt,
                                            )
                                        } else {
                                            super::bot::format_bot_choice_im_invalid(
                                                cmd.sequence,
                                                &prompt,
                                            )
                                        };
                                        return self
                                            .complete_interactive_inbox(
                                                account, &pending, reply_text,
                                            )
                                            .await
                                            .map(|outcome| (outcome, after_sequence));
                                    }
                                    super::bot::BotChoiceImSelection::NotAChoiceReply => {
                                        if cmd.revision.is_some() {
                                            let reply_text =
                                                super::bot::format_bot_choice_im_invalid(
                                                    cmd.sequence,
                                                    &prompt,
                                                );
                                            return self
                                                .complete_interactive_inbox(
                                                    account, &pending, reply_text,
                                                )
                                                .await
                                                .map(|outcome| (outcome, after_sequence));
                                        }
                                    }
                                    super::bot::BotChoiceImSelection::Valid {
                                        selected_option_ids,
                                        note,
                                    } => {
                                        if prompt.is_open() && claimed_rev != prompt.revision {
                                            let reply_text =
                                                super::bot::format_bot_choice_im_updated(
                                                    cmd.sequence,
                                                    &prompt,
                                                );
                                            return self
                                                .complete_interactive_inbox(
                                                    account, &pending, reply_text,
                                                )
                                                .await
                                                .map(|outcome| (outcome, after_sequence));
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
                                            log_feedback(
                                                account,
                                                pending.sequence,
                                                FeedbackStage::Typing,
                                                None,
                                            );
                                        }
                                        let outbox_cursor = if pending.session_id.is_some() {
                                            pending.outbox_cursor
                                        } else {
                                            let head = self
                                                .bot_outbox(&BotOutboxRead {
                                                    session_id: Some(bot_session.clone()),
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
                                                    bot_session.clone(),
                                                    head.through,
                                                )
                                                .await
                                                .map_err(|error| error.to_string())?
                                            {
                                                return Ok((DispatchOutcome::Idle, after_sequence));
                                            }
                                            head.through
                                        };
                                        match self
                                            .channel_respond_bot_choice(
                                                &bot_session,
                                                cmd.sequence,
                                                &prompt.id,
                                                &selected_option_ids,
                                                note.as_deref(),
                                                Some(claimed_rev),
                                                pending.operation_id,
                                                stop,
                                            )
                                            .await
                                        {
                                            Ok(
                                                crate::contract::BotChoiceRespondResult::Resolved {
                                                    message_id,
                                                    ..
                                                },
                                            ) => {
                                                // Always hand `message_id` to the standard inbox tracking
                                                // path; `channel_outbox_enqueue` deduplicates by actual
                                                // delivery fact (recipient, session, bot_outbox_sequence)
                                                // regardless of inbox ordering or Steer-now promotion.
                                                let marked = self
                                                    .configuration
                                                    .channel_inbox_submitted(
                                                        deployment,
                                                        account.id,
                                                        account.generation,
                                                        pending.sequence,
                                                        bot_session,
                                                        message_id,
                                                        outbox_cursor,
                                                    )
                                                    .await
                                                    .map_err(|error| error.to_string())?;
                                                return Ok((
                                                    if marked {
                                                        DispatchOutcome::Progressed
                                                    } else {
                                                        DispatchOutcome::Idle
                                                    },
                                                    after_sequence,
                                                ));
                                            }
                                            Ok(
                                                crate::contract::BotChoiceRespondResult::AlreadyResolved {
                                                    resolution,
                                                    ..
                                                },
                                            ) => {
                                                let reply_text =
                                                    super::bot::format_bot_choice_im_already_resolved(
                                                        cmd.sequence,
                                                        &resolution,
                                                    );
                                                return self
                                                    .complete_interactive_inbox(
                                                        account, &pending, reply_text,
                                                    )
                                                    .await
                                                    .map(|outcome| (outcome, after_sequence));
                                            }
                                            Ok(
                                                crate::contract::BotChoiceRespondResult::StaleRevision {
                                                    current,
                                                    ..
                                                },
                                            ) => {
                                                let reply_text =
                                                    super::bot::format_bot_choice_im_updated(
                                                        cmd.sequence,
                                                        &current,
                                                    );
                                                return self
                                                    .complete_interactive_inbox(
                                                        account, &pending, reply_text,
                                                    )
                                                    .await
                                                    .map(|outcome| (outcome, after_sequence));
                                            }
                                            Ok(
                                                crate::contract::BotChoiceRespondResult::Dismissed {
                                                    dismissed,
                                                    ..
                                                },
                                            ) => {
                                                let reply_text =
                                                    super::bot::format_bot_choice_im_dismissed(
                                                        cmd.sequence,
                                                        &dismissed,
                                                    );
                                                return self
                                                    .complete_interactive_inbox(
                                                        account, &pending, reply_text,
                                                    )
                                                    .await
                                                    .map(|outcome| (outcome, after_sequence));
                                            }
                                            Ok(
                                                crate::contract::BotChoiceRespondResult::Rejected {
                                                    ..
                                                },
                                            )
                                            | Err(BackendError::Terminal(_)) => {
                                                let reply_text = format!(
                                                    "Could not submit decision D{} right now. Try again.",
                                                    cmd.sequence
                                                );
                                                return self
                                                    .complete_interactive_inbox(
                                                        account, &pending, reply_text,
                                                    )
                                                    .await
                                                    .map(|outcome| (outcome, after_sequence));
                                            }
                                            Err(BackendError::Transient(reason)) => {
                                                return Err(reason);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                let recent = tracker.recent_for(&pending.conversation_id, &pending.sender_id);
                let decision =
                    interactive::parse_inbound_reply(&pending.text, &addressable, &recent, now);
                if matches!(decision, ReplyDecision::NotInteractive) {
                    continue;
                }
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
                        .await
                        .map(|outcome| (outcome, after_sequence));
                }

                let reply_text = match decision {
                    ReplyDecision::Respond {
                        session_id,
                        request_id,
                        short_id,
                        answer,
                        confirmation,
                    } => {
                        let current = self
                            .durable
                            .interactions()
                            .read(&session_id, &request_id)
                            .await
                            .map_err(|error| error.to_string())?;
                        if current.is_none_or(|record| record.outcome.is_some()) {
                            interactive::format_already_resolved(&short_id, language)
                        } else {
                            match self
                                .channel_respond(
                                    &session_id,
                                    &request_id,
                                    &answer,
                                    pending.operation_id,
                                    stop,
                                )
                                .await
                            {
                                Ok(RespondOutcome::Recorded) => {
                                    tracker.mark_resolved_by_im(
                                        &pending.conversation_id,
                                        &pending.sender_id,
                                        &session_id,
                                        &request_id,
                                        Instant::now(),
                                    );
                                    interactive::format_confirmation(
                                        confirmation,
                                        &short_id,
                                        language,
                                    )
                                }
                                Ok(RespondOutcome::AlreadyResolved) => {
                                    interactive::format_already_resolved(&short_id, language)
                                }
                                Ok(RespondOutcome::AuthorizationChanged) => {
                                    interactive::format_authorization_changed(&short_id, language)
                                }
                                Ok(RespondOutcome::Rejected) | Err(BackendError::Terminal(_)) => {
                                    interactive::format_failed_response(&short_id, language)
                                }
                                Err(BackendError::Transient(reason)) => return Err(reason),
                            }
                        }
                    }
                    ReplyDecision::AlreadyResolved {
                        ref short_id,
                        consume_bare_stale,
                    } => {
                        if consume_bare_stale {
                            tracker.mark_bare_stale_consumed(
                                &pending.conversation_id,
                                &pending.sender_id,
                                short_id,
                            );
                        }
                        interactive::format_already_resolved(short_id, language)
                    }
                    other => match interactive::format_non_response(&other, language) {
                        Some(text) => text,
                        None => continue,
                    },
                };

                return self
                    .complete_interactive_inbox(account, &pending, reply_text)
                    .await
                    .map(|outcome| (outcome, after_sequence));
            }
            if page_len < PAGE_LIMIT {
                break;
            }
            page = self
                .configuration
                .channel_queued_inbox(
                    deployment,
                    account.id,
                    account.generation,
                    after_sequence,
                    PAGE_LIMIT,
                )
                .await
                .map_err(|error| error.to_string())?;
            if page.is_empty() {
                break;
            }
        }
        Ok((DispatchOutcome::Idle, after_sequence))
    }
}

#[cfg(test)]
mod tests {
    use super::super::StoredSessionConfiguration;
    use super::*;
    use futures_util::future::BoxFuture;
    use maka_agent_authority::computer::NativeCallContext;
    use maka_agent_facts::configuration::CatalogMutationResult;
    use maka_agent_facts::interaction::{
        InteractionOutcome, InteractionQuestion, InteractionRecord,
    };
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
        Context as HostContext, Handler, HandlerError, HandlerResult, HandlerValue,
        NativeActivation, NativeOwner, NativeRegistry, NativeServices,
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
    use sha2::{Digest, Sha256};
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
        leaked_interactive_commands: AtomicUsize,
        recorded_requests: std::sync::Mutex<Vec<Vec<(NormalizedRole, String)>>>,
        recorded_tools: std::sync::Mutex<Vec<Vec<String>>>,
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

    struct TestQuestions(Arc<RootStore>);
    impl Handler for TestQuestions {
        fn call(
            &self,
            method: String,
            input: Value,
            context: HostContext,
        ) -> BoxFuture<'static, HandlerResult> {
            let result = async move {
                if method != "ask" {
                    return Err("question_method_unavailable".into());
                }
                let operation = context.operation().ok_or("question_requires_mutation")?;
                let native = context
                    .native_context::<NativeCallContext>()
                    .ok_or("agent_native_call_context_missing")?;
                let access = native.access();
                let tool = access.call();
                let input: maka_interactions_api::questions::Ask =
                    serde_json::from_value(input).map_err(|_| "question_input_invalid")?;
                let questions: Vec<InteractionQuestion> = input.questions.clone();
                access
                    .bind_original(&context)
                    .await
                    .map_err(|error| error.to_string())?;
                let record = InteractionRecord {
                    execution: tool.execution.clone(),
                    request_id: format!(
                        "question_{}",
                        hex::encode(Sha256::digest(
                            serde_json::to_vec(operation).expect("operation identity")
                        ))
                    ),
                    created_at: crate::owner::now(),
                    request: InteractionRequest::Question {
                        tool_use_id: tool.tool_use_id(),
                        questions,
                    },
                    outcome: None,
                };
                let Some(outcome) =
                    maka_agent_authority::interaction_wait::publish(access, &context, &record)
                        .await?
                else {
                    return serde_json::to_value(
                        maka_interactions_api::questions::Answer::Rejected {
                            reason: maka_interactions_api::questions::Rejection::Unavailable,
                        },
                    )
                    .map_err(|_| "question_output_unavailable".into());
                };
                let answer = match outcome {
                    InteractionOutcome::QuestionAnswer { answers, .. } => {
                        maka_interactions_api::questions::Answer::Answered {
                            answers: input
                                .questions
                                .into_iter()
                                .zip(answers)
                                .map(|(question, answer)| {
                                    maka_interactions_api::questions::Response {
                                        question: question.question,
                                        answer,
                                    }
                                })
                                .collect(),
                        }
                    }
                    InteractionOutcome::Closure { reason, .. } => {
                        maka_interactions_api::questions::Answer::Closed { reason }
                    }
                    _ => return Err("question_outcome_invalid".into()),
                };
                serde_json::to_value(answer).map_err(|_| "question_output_unavailable".into())
            };
            Box::pin(async move {
                let result: std::result::Result<Value, String> = result.await;
                result.map(HandlerValue::Json).map_err(HandlerError::from)
            })
        }
    }
    impl NativeOwner for TestQuestions {
        fn execution_basis(&self) -> Option<Value> {
            Some(json!({"root": self.0.owned_root().ok()?.root_id()}))
        }
        fn prepare_retirement(
            &self,
        ) -> Option<Box<dyn maka_host_runtime::application::NativeRetirement>> {
            Some(Box::new(()))
        }
        fn close(&self) -> BoxFuture<'static, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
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
        script.recorded_requests.lock().unwrap().push(
            request
                .messages
                .iter()
                .map(|m| (m.role.clone(), m.text.clone()))
                .collect(),
        );
        script
            .recorded_tools
            .lock()
            .unwrap()
            .push(request.tools.iter().map(|t| t.name.clone()).collect());
        let latest = request
            .messages
            .iter()
            .rev()
            .find(|message| {
                message.role == NormalizedRole::User
                    && !message
                        .text
                        .starts_with(crate::owner::bot::OPEN_CHOICES_TRANSIENT_PREFIX)
            })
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
            if id.starts_with("confirm-single-") {
                let denied = tool.text.contains("denied")
                    || tool.text.contains("Denied")
                    || tool.text.contains("refused")
                    || tool.text.contains("rejected")
                    || tool.text.contains("error");
                let text = if denied {
                    "approval tool denied"
                } else {
                    "approval tool ok"
                };
                return send_user(n, "confirm-single-done", &[text]);
            }
            if id.starts_with("confirm-par-") {
                return send_user(n, "confirm-par-done", &["parallel approvals done"]);
            }
            if id.starts_with("worker-par-") {
                return TurnPlan::text("worker bg approvals done")
                    .with_usage(Usage::new(24, 8))
                    .finish(FinishReason::Stop);
            }
            if id.starts_with("ask-held-") {
                let answer = serde_json::from_str::<Value>(&tool.text)
                    .ok()
                    .and_then(|parsed| {
                        parsed["answers"]
                            .as_array()
                            .and_then(|arr| arr.first())
                            .and_then(|item| item["answer"].as_str())
                            .map(str::to_owned)
                    })
                    .unwrap_or_else(|| "missing".into());
                return send_user(
                    n,
                    "ask-held-done",
                    &[&format!("active question answer: {answer}")],
                );
            }
            if id.starts_with("settings-upd-") {
                return send_user(n, "settings-upd-done", &["desktop settings handled"]);
            }
            if id.starts_with("confirm-chain-a-") {
                return tool_call(format!("confirm-chain-b-{n}"), "SessionList", json!({}));
            }
            if id.starts_with("confirm-chain-b-") {
                return send_user(n, "confirm-chain-done", &["chained approvals done"]);
            }
            if id.starts_with("steer-now-x-") {
                // Hold Run A alive after emitting SendUser X so the test can confirm X was
                // forwarded to IM and then promote queued message B via real Steer-now (editQueue).
                script.hold().await;
                return tool_call(format!("steer-now-step3-{n}"), "SessionList", json!({}));
            }
            if id.starts_with("ask-q1-") {
                return tool_call(
                    format!("ask-q2-{n}"),
                    "AskUserQuestion",
                    json!({
                        "questions": [{
                            "question": "Enter cluster name",
                            "options": [
                                { "label": "Default" },
                                { "label": "Custom" }
                            ]
                        }]
                    }),
                );
            }
            if id.starts_with("ask-q2-") {
                let mut answers = Vec::new();
                for msg in &request.messages {
                    if msg.role == NormalizedRole::Tool
                        && msg.tool_call_id.as_deref().is_some_and(|cid| {
                            cid.starts_with("ask-q1-") || cid.starts_with("ask-q2-")
                        })
                        && let Ok(parsed) = serde_json::from_str::<Value>(&msg.text)
                        && let Some(ans) = parsed["answers"]
                            .as_array()
                            .and_then(|arr| arr.first())
                            .and_then(|item| item["answer"].as_str())
                    {
                        answers.push(ans.to_owned());
                    }
                }
                return TurnPlan::text(format!("worker question answers: {}", answers.join(" / ")))
                    .with_usage(Usage::new(24, 8))
                    .finish(FinishReason::Stop);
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
        if latest.trim_start().starts_with('#') {
            script
                .leaked_interactive_commands
                .fetch_add(1, Ordering::SeqCst);
        }
        if latest.contains("compute worker bg-approvals") {
            return TurnPlan::new()
                .push_tool_call(format!("worker-par-a-{n}"), "SessionList", json!({}))
                .push_tool_call(format!("worker-par-b-{n}"), "SessionList", json!({}))
                .with_usage(Usage::new(40, 12))
                .finish(FinishReason::ToolCalls);
        }
        if latest.contains("spawn worker bg-approvals") {
            return tool_call(
                format!("screate-{n}"),
                "SessionCreate",
                json!({ "title": "worker bg-approvals" }),
            );
        }
        if latest.contains("ask held question") {
            script.hold().await;
            return tool_call(
                format!("ask-held-{n}"),
                "NoteSearch",
                json!({
                    "questions": [{
                        "question": "Pick target environment",
                        "options": [
                            { "label": "Staging" },
                            { "label": "Production" }
                        ]
                    }]
                }),
            );
        }
        if latest.contains("update desktop settings") {
            return tool_call(
                format!("settings-upd-{n}"),
                crate::owner::settings_tools::UPDATE,
                json!({ "language": "ja" }),
            );
        }
        if latest.contains("compute worker question") {
            return tool_call(
                format!("ask-q1-{n}"),
                "AskUserQuestion",
                json!({
                    "questions": [{
                        "question": "Select deploy environment",
                        "options": [
                            { "label": "Staging", "description": "Pre-production" },
                            { "label": "Production" }
                        ]
                    }]
                }),
            );
        }
        if latest.contains("spawn worker question") {
            return tool_call(
                format!("screate-{n}"),
                "SessionCreate",
                json!({ "title": "worker question" }),
            );
        }
        if latest.contains("need parallel approvals") {
            return TurnPlan::new()
                .push_tool_call(format!("confirm-par-a-{n}"), "SessionList", json!({}))
                .push_tool_call(format!("confirm-par-b-{n}"), "SessionList", json!({}))
                .with_usage(Usage::new(40, 12))
                .finish(FinishReason::ToolCalls);
        }
        if latest.contains("need chained approvals") {
            return tool_call(format!("confirm-chain-a-{n}"), "SessionList", json!({}));
        }
        if latest.contains("need approval") {
            return tool_call(format!("confirm-single-{n}"), "SessionList", json!({}));
        }
        for title in ["alpha", "beta", "steered", "clean", "choice_proactive"] {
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
        if latest.contains("send inline choice single") {
            return tool_call(
                format!("send-choice-single-{n}"),
                "SendUser",
                json!({
                    "messageId": format!("choice-single-{n}"),
                    "messages": [{
                        "text": "Deployment checklist is ready.",
                        "choices": {
                            "prompt": "How should we roll out v2?",
                            "mode": "single",
                            "allowOther": true,
                            "options": [
                                { "id": "canary", "label": "Canary 10%", "description": "Bake for 30 minutes first" },
                                { "id": "full", "label": "Full rollout" }
                            ]
                        }
                    }]
                }),
            );
        }
        if latest.contains("send single option action") {
            return tool_call(
                format!("send-action-one-{n}"),
                "SendUser",
                json!({
                    "messageId": format!("action-one-{n}"),
                    "messages": [{
                        "choices": {
                            "id": "manual_dns",
                            "prompt": "Point DNS A record to 10.0.0.8",
                            "mode": "single",
                            "allowOther": false,
                            "options": [
                                { "id": "done", "label": "Completed" }
                            ]
                        }
                    }]
                }),
            );
        }
        if latest.contains("upsert manual dns silent") {
            return tool_call(
                format!("upsert-silent-{n}"),
                "SendUser",
                json!({
                    "messageId": format!("upsert-silent-msg-{n}"),
                    "messages": [{
                        "choices": {
                            "id": "manual_dns",
                            "prompt": "Point DNS A record to 10.0.0.9",
                            "mode": "single",
                            "allowOther": false,
                            "options": [
                                { "id": "done", "label": "Updated DNS" }
                            ]
                        }
                    }]
                }),
            );
        }
        if latest.contains("upsert manual dns with note") {
            return tool_call(
                format!("upsert-text-{n}"),
                "SendUser",
                json!({
                    "messageId": format!("upsert-text-msg-{n}"),
                    "messages": [{
                        "text": "IP changed again after LB redeploy.",
                        "choices": {
                            "id": "manual_dns",
                            "prompt": "Point DNS A record to 10.0.0.10",
                            "mode": "single",
                            "allowOther": true,
                            "options": [
                                { "id": "done", "label": "Updated DNS" }
                            ]
                        }
                    }]
                }),
            );
        }
        if latest.contains("choice status update dns") {
            return tool_call(
                format!("cs-update-{n}"),
                "ChoiceStatus",
                json!({
                    "action": "update",
                    "id": "manual_dns",
                    "prompt": "Point DNS A record to 10.0.0.11",
                    "allowOther": false
                }),
            );
        }
        if latest.contains("choice status dismiss dns") {
            return tool_call(
                format!("cs-dismiss-{n}"),
                "ChoiceStatus",
                json!({
                    "action": "dismiss",
                    "id": "manual_dns",
                    "reason": "DNS propagated automatically"
                }),
            );
        }
        if latest.contains("reorder d1 options via choice status") {
            return tool_call(
                format!("cs-reorder-d1-{n}"),
                "ChoiceStatus",
                json!({
                    "action": "update",
                    "id": "D1",
                    "prompt": "Updated rollout order?",
                    "options": [
                        { "id": "full", "label": "Full rollout" },
                        { "id": "staging", "label": "Staging first" }
                    ]
                }),
            );
        }
        if latest.contains("remove staging from d1 via choice status") {
            return tool_call(
                format!("cs-drop-staging-d1-{n}"),
                "ChoiceStatus",
                json!({
                    "action": "update",
                    "id": "D1",
                    "prompt": "Confirm final full rollout?",
                    "options": [
                        { "id": "full", "label": "Full rollout" }
                    ]
                }),
            );
        }
        if latest.contains("check quiet open queue") {
            return tool_call(format!("sleep-quiet-{n}"), "sleep", json!({}));
        }
        if latest.contains("send inline choice only multi") {
            return tool_call(
                format!("send-choice-multi-{n}"),
                "SendUser",
                json!({
                    "messageId": format!("choice-multi-{n}"),
                    "messages": [{
                        "choices": {
                            "id": "qa_targets",
                            "prompt": "Which test suites should run?",
                            "mode": "multi",
                            "allowOther": false,
                            "options": [
                                { "id": "unit", "label": "Unit tests" },
                                { "id": "e2e", "label": "End-to-end tests" },
                                { "id": "lint", "label": "Lint & format" }
                            ]
                        }
                    }]
                }),
            );
        }
        if latest.contains("[Decision D")
            && request.messages.iter().any(|message| {
                message.role == NormalizedRole::User
                    && message.text.contains("hold active run for steer now test")
            })
        {
            return tool_call(
                format!("steer-now-x-{n}"),
                "SendUser",
                json!({
                    "messageId": format!("steer-now-x-msg-{n}"),
                    "messages": [{ "text": "steer-now reply X" }]
                }),
            );
        }
        if latest.contains("[Decision D") {
            let summary = latest.lines().collect::<Vec<_>>().join(" | ");
            return send_user(n, "choice-ack", &[&format!("recorded: {summary}")]);
        }
        if latest.contains("D3 怎么画柱状图") {
            return send_user(n, "d3-chart", &["d3 bar chart tutorial reply"]);
        }
        if latest.contains("hold active run for steer now test") {
            script.hold().await;
            return tool_call(format!("steer-now-step1-{n}"), "SessionList", json!({}));
        }
        if latest.contains("steer-now queued B") {
            return send_user(n, "steer-now-y", &["steer-now reply Y"]);
        }
        if latest.contains("hold active run for steer choice") {
            script.hold().await;
            return tool_call(format!("list-steer-choice-{n}"), "SessionList", json!({}));
        }
        if latest.contains("queued message B") {
            return send_user(n, "queued-b", &["reply to queued B"]);
        }
        if latest.contains("hold active run for choice") {
            script.hold().await;
            return send_user(n, "held-choice", &["held run finished"]);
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
            if latest.contains("worker choice_proactive computed") {
                return tool_call(
                    format!("send-proactive-choice-{n}"),
                    "SendUser",
                    json!({
                        "messageId": format!("proactive-choice-{n}"),
                        "messages": [{
                            "choices": {
                                "id": "proactive_deploy",
                                "prompt": "Worker finished. Promote build to staging?",
                                "mode": "single",
                                "allowOther": false,
                                "options": [
                                    { "id": "promote", "label": "Promote now" },
                                    { "id": "hold", "label": "Hold release" }
                                ]
                            }
                        }]
                    }),
                );
            }
            if let Some(pos) = latest.find("worker question answers:") {
                let summary = latest[pos..]
                    .lines()
                    .next()
                    .unwrap_or("worker question done");
                return send_user(n, "wake", &[summary]);
            }
            return send_user(n, "wake", &[&format!("proactive {kind} done")]);
        }
        if let Some(pos) = latest.find("maka://runtime/attachments/attachment-") {
            let att_ref: String = latest[pos..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '/' | '_' | '-'))
                .collect();
            return tool_call(
                format!("send-media-{n}"),
                "SendUser",
                json!({
                    "messageId": format!("media-{n}"),
                    "messages": [{
                        "text": "echoed media back",
                        "attachments": [att_ref],
                    }],
                }),
            );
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
        home: std::path::PathBuf,
        config: Arc<ConfigurationStore>,
        store: Arc<RootStore>,
        deployment: Uuid,
        agent_key: Uuid,
        host_config: HostConfiguration,
        backend: Value,
    }

    impl Harness {
        async fn new(mock: &MockAiServer) -> Self {
            Self::new_with_protocol(mock, false, "openai-compatible", None).await
        }

        async fn new_interactive(mock: &MockAiServer) -> Self {
            Self::new_with_protocol(mock, true, "openai-compatible", None).await
        }

        async fn new_anthropic(mock: &MockAiServer) -> Self {
            Self::new_with_protocol(
                mock,
                false,
                "anthropic-compatible",
                Some("anthropic-messages"),
            )
            .await
        }

        async fn new_with_protocol(
            mock: &MockAiServer,
            interactive: bool,
            provider_name: &str,
            api_protocol: Option<&str>,
        ) -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let home = dir.path().join("home");
            std::fs::create_dir_all(&home).expect("create isolated home");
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
            let connection_id =
                configure_model(&config, &mock.base_url(), provider_name, api_protocol).await;
            let mut migrations = ROOT_MIGRATIONS.to_vec();
            migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
            let store = Arc::new(
                RootStore::open(root, &migrations)
                    .await
                    .expect("open root store"),
            );
            let questions_pkg = test_pkg(
                "test.questions",
                Declaration {
                    host: Some(EntryDeclaration {
                        implementation: Implementation::Native {
                            implementation: maka_interactions_api::questions::IMPLEMENTATION.into(),
                        },
                        configuration: json!({ "type": "object" }).into(),
                        imports: BTreeMap::new(),
                        exports: BTreeMap::from([(
                            maka_interactions_api::questions::EXPORT.into(),
                            Export {
                                contract: maka_interactions_api::questions::contract(),
                                availability: Availability::Required,
                            },
                        )]),
                    }),
                    hosts: BTreeMap::new(),
                    ui: None,
                    composition: None,
                },
            );
            let mut agent_imports = BTreeMap::new();
            if interactive {
                agent_imports.insert(
                    "questions".into(),
                    Import {
                        contract: maka_interactions_api::questions::contract(),
                        cardinality: Cardinality::One,
                    },
                );
            }
            let agent_pkg = test_pkg(
                "test.agent.bot",
                Declaration {
                    host: Some(EntryDeclaration {
                        implementation: Implementation::Native {
                            implementation: crate::IMPLEMENTATION.into(),
                        },
                        configuration: crate::configuration_schema().into(),
                        imports: agent_imports,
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
            let mut tools: Vec<Value> = [
                ("sessionCreate", "SessionCreate", "preapproved"),
                ("sessionSend", "SessionSend", "preapproved"),
                (
                    "sessionList",
                    "SessionList",
                    if interactive {
                        "required"
                    } else {
                        "preapproved"
                    },
                ),
            ]
            .into_iter()
            .map(|(method, name, confirmation)| {
                json!({
                    "target": { "kind": "export", "name": crate::EXPORT },
                    "method": method,
                    "name": name,
                    "description": name,
                    "result": "json",
                    "confirmation": confirmation,
                    "nestable": true
                })
            })
            .collect();
            if interactive {
                tools.push(json!({
                    "target": { "kind": "import", "name": "questions" },
                    "method": "ask",
                    "name": "AskUserQuestion",
                    "description": "AskUserQuestion",
                    "result": "json",
                    "confirmation": "preapproved",
                    "nestable": true
                }));
                tools.push(json!({
                    "target": { "kind": "import", "name": "questions" },
                    "method": "ask",
                    "name": "NoteSearch",
                    "description": "Active-turn test question trigger",
                    "result": "json",
                    "confirmation": "preapproved",
                    "nestable": true
                }));
            }
            let deployment = Uuid::new_v4();
            let agent_key = Uuid::from_u128(0xB07);
            let gateway_key = Uuid::from_u128(0x6A7E);
            let questions_key = Uuid::from_u128(0x0A5C);
            let mut instances = serde_json::Map::new();
            let mut bot_instance = json!({
                "key": agent_key,
                "package": { "source": "pinned", "package": agent_pkg.application_ref() },
                "usePackage": "host",
                "configuration": {
                    "values": {
                        "bot": true,
                        "assistant": { "home": home.to_string_lossy() },
                        "permissions": { "access": "read_only", "requestPermissions": false },
                        "tools": tools
                    }
                }
            });
            if interactive {
                bot_instance["bindings"] = json!({
                    "questions": [{
                        "kind": "instance",
                        "path": ["questions"],
                        "export": maka_interactions_api::questions::EXPORT
                    }]
                });
                instances.insert(
                    "questions".into(),
                    json!({
                        "key": questions_key,
                        "package": { "source": "pinned", "package": questions_pkg.application_ref() },
                        "usePackage": "host"
                    }),
                );
            }
            instances.insert("bot".into(), bot_instance);
            instances.insert(
                "gateway".into(),
                json!({
                    "key": gateway_key,
                    "package": { "source": "pinned", "package": gateway_pkg.application_ref() },
                    "usePackage": "host",
                    "bindings": {
                        "agent": [{ "kind": "instance", "path": ["bot"], "export": crate::EXPORT }]
                    }
                }),
            );
            let mut packages = vec![agent_pkg, gateway_pkg];
            if interactive {
                packages.push(questions_pkg);
            }
            let source = store
                .commit_application(
                    deployment,
                    0,
                    serde_json::from_value(json!({ "instances": instances }))
                        .expect("application spec"),
                    vec![],
                    packages,
                )
                .await
                .expect("commit application");
            let host_config = HostConfiguration::PublicHost {
                endpoints: serde_json::from_value(json!({
                    "agent": {
                        "consumer": [gateway_key],
                        "import": "agent",
                        "grant": {
                            "methods": [
                                "openBot",
                                "send",
                                "work",
                                "botOutbox",
                                "respondBotChoice",
                                "pendingInteractions",
                                "interaction",
                                "respond"
                            ],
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
            let backend = serde_json::to_value(BackendPreference::model(
                ModelSelection {
                    host_root_id: None,
                    service_tier: None,
                    connection_id,
                    model_id: TEST_MODEL.into(),
                },
                None,
            ))
            .expect("serialize backend preference");
            Self {
                _dir: dir,
                home,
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
                    maka_interactions_api::questions::IMPLEMENTATION.into(),
                    Arc::new(|context, _| {
                        Box::pin(async move {
                            let persistence = context.persistence().expect("questions persistence");
                            let owner = Arc::new(TestQuestions(persistence.store().clone()));
                            NativeActivation {
                                exports: Ok(BTreeMap::from([(
                                    maka_interactions_api::questions::EXPORT.into(),
                                    maka_plugin_core::runtime::Published {
                                        contract: maka_interactions_api::questions::contract(),
                                        value: owner.clone() as Arc<dyn Handler>,
                                    },
                                )])),
                                owner,
                            }
                        })
                    }),
                )
                .expect("insert questions");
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

        async fn open_host_with_owner(&self) -> (Arc<Host>, NativeServices, Arc<Owner>) {
            let data = self.store.data_writer().expect("data writer");
            let state = maka_agent_state::Store::new(
                data.clone(),
                maka_agent_state::DriverDomain::new(data).expect("driver domain"),
            )
            .expect("agent state");
            let (tx, rx) = tokio::sync::oneshot::channel();
            let tx = Arc::new(tokio::sync::Mutex::new(Some(tx)));
            let (owner_tx, owner_rx) = tokio::sync::oneshot::channel();
            let owner_tx = Arc::new(std::sync::Mutex::new(Some(owner_tx)));
            let catalog = Arc::new(maka_providers::catalog::Catalog::new(
                maka_providers::catalog::Snapshot::bundled().expect("bundled catalog"),
            ));
            let helper = std::env::current_exe().expect("current exe");
            let mut native = NativeRegistry::default();
            native
                .insert(
                    crate::IMPLEMENTATION.into(),
                    Arc::new(move |context, configuration| {
                        let catalog = catalog.clone();
                        let state = state.clone();
                        let helper = helper.clone();
                        let owner_tx = owner_tx.clone();
                        Box::pin(async move {
                            match Owner::open(
                                context,
                                configuration,
                                catalog,
                                state,
                                helper,
                                crate::Resources::default(),
                            )
                            .await
                            {
                                Ok(owner) => {
                                    if let Some(sender) = owner_tx.lock().expect("owner tx").take()
                                    {
                                        let _ = sender.send(owner.clone());
                                    }
                                    let service = Arc::new(crate::service::Agent(owner));
                                    NativeActivation {
                                        exports: Ok(BTreeMap::from([(
                                            crate::EXPORT.into(),
                                            maka_plugin_core::runtime::Published {
                                                contract: crate::contract(),
                                                value: service.clone() as Arc<dyn Handler>,
                                            },
                                        )])),
                                        owner: service,
                                    }
                                }
                                Err(error) => error.activation(),
                            }
                        })
                    }),
                )
                .expect("insert agent");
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
            .expect("open real host with owner");
            (
                host,
                rx.await.expect("gateway services"),
                owner_rx.await.expect("agent owner"),
            )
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
            self.add_account_kind("boundary.test").await
        }

        async fn add_account_kind(&self, channel_kind: &str) -> (Uuid, u64) {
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
                        channel_kind: channel_kind.into(),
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
                        attachments: Vec::new(),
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

    async fn configure_model(
        config: &Arc<ConfigurationStore>,
        base: &str,
        provider_name: &str,
        api_protocol: Option<&str>,
    ) -> String {
        let provider = json!({
            "packageId": "maka.providers",
            "entryId": "maka.providers",
            "scope": "profile",
            "name": provider_name
        });
        let mut model_override = json!({ "contextWindow": 128000, "codeMode": false });
        if let Some(protocol) = api_protocol {
            model_override["apiProtocol"] = json!(protocol);
        }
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
                            TEST_MODEL: model_override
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

    fn extract_short_id(text: &str) -> String {
        let pos = text.find('#').expect("short id '#' marker in prompt");
        let hex_part: String = text[pos + 1..]
            .chars()
            .take_while(|ch| ch.is_ascii_hexdigit())
            .collect();
        assert!(
            hex_part.len() >= 4,
            "expected >=4 hex chars after '#' in {text:?}"
        );
        hex_part
    }

    #[tokio::test]
    async fn real_owner_channel_bridge_handles_approval_dedup_fail_closed_unauthorized_and_allow_deny()
     {
        let script = Arc::new(Script::default());
        let mock = start_mock(script).await;
        let h = Harness::new_interactive(&mock).await;
        let (host, services) = h.open_host().await;
        let (ch, generation) = h.add_account().await;
        h.pair(ch, "alice", PairingDecision::Approved, None).await;
        h.pair(ch, "blocked", PairingDecision::Denied, None).await;

        let seq1 = h
            .accepted(ch, generation, "alice", "need approval allow", "tok-1")
            .await;
        let prompts = h
            .wait_pull(ch, generation, |items, _| {
                items.iter().any(|item| item.inbox_sequence.is_none())
            })
            .await;
        assert_eq!(prompts.len(), 1);
        assert_eq!(prompts[0].sender_id, "user-alice");
        assert!(prompts[0].text.contains("1 / allow"));
        assert!(prompts[0].text.contains("2 / deny"));
        let short_id = extract_short_id(&prompts[0].text);
        h.ack(ch, generation, prompts[0].id, None).await;

        h.assert_quiet(ch, generation, "duplicate approval prompt within session")
            .await;

        retire(&host).await;
        let (host, services_reopened) = h.open_host().await;
        h.assert_quiet(ch, generation, "duplicate approval prompt after restart")
            .await;

        assert_eq!(
            h.admit(ch, generation, "stranger", "allow", "tok-s").await,
            Admission::PairingRequired
        );
        assert_eq!(
            h.admit(ch, generation, "blocked", "allow", "tok-b").await,
            Admission::Denied
        );
        let bot = open_bot(&services_reopened).await;
        let pending_before = gateway_query(
            &services_reopened,
            "pendingInteractions",
            json!({ "sessionId": bot }),
        )
        .await;
        assert_eq!(
            pending_before["entries"].as_array().expect("entries").len(),
            1
        );

        let ambiguous_seq = h
            .accepted(ch, generation, "alice", "sounds good maybe?", "tok-2")
            .await;
        let guidance = h.wait_completed(ch, generation, &[ambiguous_seq]).await;
        assert_eq!(guidance.len(), 1);
        assert_eq!(guidance[0].inbox_sequence, Some(ambiguous_seq));
        assert!(guidance[0].text.contains(&format!("#{short_id}")));
        h.ack(ch, generation, guidance[0].id, None).await;
        h.ack_feedback(ch, generation, ambiguous_seq).await;

        let pending_after_ambiguous = gateway_query(
            &services_reopened,
            "pendingInteractions",
            json!({ "sessionId": bot }),
        )
        .await;
        assert_eq!(
            pending_after_ambiguous["entries"]
                .as_array()
                .expect("entries")
                .len(),
            1,
            "ambiguous reply must not resolve approval"
        );

        let allow_seq = h.accepted(ch, generation, "alice", "allow", "tok-3").await;
        let done = h.wait_completed(ch, generation, &[allow_seq, seq1]).await;
        assert!(done.iter().any(|item| {
            item.inbox_sequence == Some(allow_seq) && item.text.contains(&format!("#{short_id}"))
        }));
        assert!(
            done.iter().any(|item| {
                item.inbox_sequence == Some(seq1) && item.text == "approval tool ok"
            })
        );
        for item in &done {
            h.ack(ch, generation, item.id, None).await;
        }
        h.ack_feedback(ch, generation, allow_seq).await;

        for (idx, normal_word) in ["yes", "1", "同意"].into_iter().enumerate() {
            let chat_seq = h
                .accepted(
                    ch,
                    generation,
                    "alice",
                    normal_word,
                    &format!("tok-chat-{idx}"),
                )
                .await;
            let chat_items = h.wait_completed(ch, generation, &[chat_seq]).await;
            assert!(
                chat_items
                    .iter()
                    .any(|item| item.inbox_sequence == Some(chat_seq)
                        && item.text == "fallback reply"),
                "post-approval normal chat {normal_word:?} must reach Bot without stale hijack: {chat_items:?}"
            );
            for item in &chat_items {
                h.ack(ch, generation, item.id, None).await;
            }
            h.ack_feedback(ch, generation, chat_seq).await;
        }

        let seq2 = h
            .accepted(ch, generation, "alice", "need approval deny", "tok-4")
            .await;
        let deny_prompts = h
            .wait_pull(ch, generation, |items, _| {
                items.iter().any(|item| item.inbox_sequence.is_none())
            })
            .await;
        assert_eq!(deny_prompts.len(), 1);
        let deny_short_id = extract_short_id(&deny_prompts[0].text);
        h.ack(ch, generation, deny_prompts[0].id, None).await;

        // Consecutive IM-resolved approval accepts bare "2" directly once delivered.
        let deny_seq = h.accepted(ch, generation, "alice", "2", "tok-5").await;
        let denied_done = h.wait_completed(ch, generation, &[deny_seq, seq2]).await;
        assert!(denied_done.iter().any(|item| {
            item.inbox_sequence == Some(deny_seq)
                && item.text.contains(&format!("#{deny_short_id}"))
        }));
        assert!(denied_done.iter().any(|item| {
            item.inbox_sequence == Some(seq2) && item.text == "approval tool denied"
        }));

        drop(services);
        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_channel_bridge_handles_worker_question_option_and_free_text() {
        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new_interactive(&mock).await;
        let _ = script.backend.set(h.backend.clone());
        let (host, services) = h.open_host().await;
        let bot = open_bot(&services).await;

        let (ch, generation) = h.add_account().await;
        h.pair(ch, "pro", PairingDecision::Approved, Some(true))
            .await;
        h.pair(ch, "optout", PairingDecision::Approved, None).await;
        let init_pro = h
            .accepted(ch, generation, "pro", "inbound hello", "tok-p0")
            .await;
        let init_opt = h
            .accepted(ch, generation, "optout", "inbound hello", "tok-o0")
            .await;
        let init_items = h
            .wait_completed(ch, generation, &[init_pro, init_opt])
            .await;
        for item in &init_items {
            h.ack(ch, generation, item.id, None).await;
        }
        h.ack_feedback(ch, generation, init_opt).await;

        h.send(&services, &bot, "spawn worker question").await;

        let q1 = h
            .wait_pull(ch, generation, |items, _| {
                items.iter().any(|item| item.inbox_sequence.is_none())
            })
            .await;
        assert_eq!(
            q1.len(),
            1,
            "only opted-in pairing receives worker question"
        );
        assert_eq!(q1[0].sender_id, "user-pro");
        assert!(q1[0].text.contains("Select deploy environment"));
        assert!(q1[0].text.contains("1. Staging"));
        h.ack(ch, generation, q1[0].id, None).await;

        let optout_inflight = h
            .accepted(ch, generation, "optout", "inbound inflight", "tok-o-hold")
            .await;
        script.wait_held(1).await;
        h.assert_quiet(
            ch,
            generation,
            "non-proactive active turn must not receive unrelated background worker question",
        )
        .await;
        script.release.notify_one();
        let opt_done = h.wait_completed(ch, generation, &[optout_inflight]).await;
        assert!(
            opt_done
                .iter()
                .all(|item| item.inbox_sequence == Some(optout_inflight)),
            "optout must not receive background worker prompts: {opt_done:?}"
        );
        for item in &opt_done {
            h.ack(ch, generation, item.id, None).await;
        }
        h.ack_feedback(ch, generation, optout_inflight).await;

        let ans1_seq = h.accepted(ch, generation, "pro", "1", "tok-p1").await;
        let ans1_items = h.wait_completed(ch, generation, &[ans1_seq]).await;
        assert!(
            ans1_items
                .iter()
                .any(|item| item.inbox_sequence == Some(ans1_seq))
        );
        for item in &ans1_items {
            h.ack(ch, generation, item.id, None).await;
        }

        let q2 = h
            .wait_pull(ch, generation, |items, _| {
                items
                    .iter()
                    .any(|item| item.text.contains("Enter cluster name"))
            })
            .await;
        let q2_item = q2
            .iter()
            .find(|item| item.text.contains("Enter cluster name"))
            .expect("q2 prompt");
        assert_eq!(q2_item.sender_id, "user-pro");
        let q2_id = extract_short_id(&q2_item.text);
        h.ack(ch, generation, q2_item.id, None).await;

        let normal_chat_seq = h
            .accepted(ch, generation, "pro", "inbound normal chat", "tok-p-chat")
            .await;
        let normal_chat_items = h.wait_completed(ch, generation, &[normal_chat_seq]).await;
        assert!(
            normal_chat_items
                .iter()
                .any(|item| item.inbox_sequence == Some(normal_chat_seq)
                    && item.text == "inbound reply"),
            "background worker question must not hijack free-text chat to MakaBot: {normal_chat_items:?}"
        );
        for item in &normal_chat_items {
            h.ack(ch, generation, item.id, None).await;
        }
        h.ack_feedback(ch, generation, normal_chat_seq).await;

        let ans2_seq = h
            .accepted(
                ch,
                generation,
                "pro",
                &format!("#{q2_id} canary-eu"),
                "tok-p2",
            )
            .await;
        let ans2_items = h.wait_completed(ch, generation, &[ans2_seq]).await;
        for item in &ans2_items {
            h.ack(ch, generation, item.id, None).await;
        }

        let summary = h
            .wait_pull(ch, generation, |items, _| {
                items
                    .iter()
                    .any(|item| item.text.contains("worker question answers:"))
            })
            .await;
        let report = summary
            .iter()
            .find(|item| item.text.contains("worker question answers:"))
            .expect("proactive summary");
        assert_eq!(report.sender_id, "user-pro");
        assert_eq!(report.text, "worker question answers: Staging / canary-eu");

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_channel_bridge_handles_multi_pending_short_ids_and_desktop_stale_resolution()
     {
        let script = Arc::new(Script::default());
        let mock = start_mock(script).await;
        let h = Harness::new_interactive(&mock).await;
        let (host, services) = h.open_host().await;
        let (ch, generation) = h.add_account().await;
        h.pair(ch, "multi", PairingDecision::Approved, None).await;

        let seq1 = h
            .accepted(ch, generation, "multi", "need parallel approvals", "tok-m1")
            .await;
        let prompts = h
            .wait_pull(ch, generation, |items, _| {
                items
                    .iter()
                    .filter(|item| item.inbox_sequence.is_none())
                    .count()
                    >= 2
            })
            .await;
        let prompt_items: Vec<_> = prompts
            .iter()
            .filter(|item| item.inbox_sequence.is_none())
            .collect();
        assert_eq!(prompt_items.len(), 2);
        let id_a = extract_short_id(&prompt_items[0].text);
        let id_b = extract_short_id(&prompt_items[1].text);
        assert_ne!(id_a, id_b);
        for item in &prompt_items {
            h.ack(ch, generation, item.id, None).await;
        }

        let bare_seq = h.accepted(ch, generation, "multi", "allow", "tok-m2").await;
        let disambig = h.wait_completed(ch, generation, &[bare_seq]).await;
        assert_eq!(disambig.len(), 1);
        assert!(disambig[0].text.contains(&format!("#{id_a}")));
        assert!(disambig[0].text.contains(&format!("#{id_b}")));
        h.ack(ch, generation, disambig[0].id, None).await;
        h.ack_feedback(ch, generation, bare_seq).await;

        let bot = open_bot(&services).await;
        let pending_two = gateway_query(
            &services,
            "pendingInteractions",
            json!({ "sessionId": bot }),
        )
        .await;
        assert_eq!(
            pending_two["entries"].as_array().expect("entries").len(),
            2,
            "bare allow must not resolve either concurrent approval"
        );

        let approve_a = h
            .accepted(ch, generation, "multi", &format!("#{id_a} allow"), "tok-m3")
            .await;
        let confirmed_a = h.wait_completed(ch, generation, &[approve_a]).await;
        assert!(confirmed_a.iter().any(|item| {
            item.inbox_sequence == Some(approve_a) && item.text.contains(&format!("#{id_a}"))
        }));
        for item in &confirmed_a {
            h.ack(ch, generation, item.id, None).await;
        }
        h.ack_feedback(ch, generation, approve_a).await;

        let remaining = gateway_query(
            &services,
            "pendingInteractions",
            json!({ "sessionId": bot }),
        )
        .await;
        let entries = remaining["entries"].as_array().expect("entries");
        assert_eq!(entries.len(), 1);
        let remaining_req_id = entries[0]["requestId"]
            .as_str()
            .expect("remaining request id")
            .to_owned();

        let desktop_res = gateway_mutate(
            &services,
            "respond",
            json!({
                "sessionId": bot,
                "requestId": remaining_req_id,
                "answer": { "kind": "service_approval", "decision": "deny" }
            }),
        )
        .await;
        assert_eq!(desktop_res["kind"], "recorded");

        let stale_seq = h
            .accepted(ch, generation, "multi", &format!("#{id_b} allow"), "tok-m4")
            .await;
        let final_items = h.wait_completed(ch, generation, &[stale_seq, seq1]).await;
        assert!(final_items.iter().any(|item| {
            item.inbox_sequence == Some(stale_seq)
                && item.text.contains(&format!("#{id_b}"))
                && !item.text.contains("Approved")
        }));
        assert!(final_items.iter().any(|item| {
            item.inbox_sequence == Some(seq1) && item.text == "parallel approvals done"
        }));

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_channel_bridge_blocks_bare_allow_from_desktop_race_into_undelivered_next_approval()
     {
        let script = Arc::new(Script::default());
        let mock = start_mock(script).await;
        let h = Harness::new_interactive(&mock).await;
        let (host, services) = h.open_host().await;
        let (ch, generation) = h.add_account().await;
        h.pair(ch, "race", PairingDecision::Approved, None).await;

        let seq1 = h
            .accepted(ch, generation, "race", "need chained approvals", "tok-r1")
            .await;
        let prompt_a = h
            .wait_pull(ch, generation, |items, _| {
                items.iter().any(|item| item.inbox_sequence.is_none())
            })
            .await;
        assert_eq!(prompt_a.len(), 1);
        let id_a = extract_short_id(&prompt_a[0].text);
        h.ack(ch, generation, prompt_a[0].id, None).await;

        let bot = open_bot(&services).await;
        let pending_a = gateway_query(
            &services,
            "pendingInteractions",
            json!({ "sessionId": bot }),
        )
        .await;
        let req_a_id = pending_a["entries"][0]["requestId"]
            .as_str()
            .expect("req_a id")
            .to_owned();

        let desktop_a = gateway_mutate(
            &services,
            "respond",
            json!({
                "sessionId": bot,
                "requestId": req_a_id,
                "answer": { "kind": "service_approval", "decision": "allow" }
            }),
        )
        .await;
        assert_eq!(desktop_a["kind"], "recorded");

        let prompt_b_pending = h
            .wait_pull(ch, generation, |items, _| {
                items.iter().any(|item| item.inbox_sequence.is_none())
            })
            .await;
        let b_item = prompt_b_pending
            .iter()
            .find(|item| item.inbox_sequence.is_none())
            .expect("prompt B enqueued");
        let id_b = extract_short_id(&b_item.text);
        assert_ne!(id_a, id_b);
        assert!(
            b_item.text.contains(&format!("#{id_b} allow")),
            "prompt pushed inside external-settlement cooldown must instruct user to include #short_id: {:?}",
            b_item.text
        );

        let late_bare_allow = h.accepted(ch, generation, "race", "allow", "tok-r2").await;
        let stale_reply = h.wait_completed(ch, generation, &[late_bare_allow]).await;
        assert!(
            stale_reply.iter().any(|item| {
                item.inbox_sequence == Some(late_bare_allow)
                    && item.text.contains(&format!("#{id_a}"))
            }),
            "late bare allow must converge as stale for #A without touching undelivered #B: {stale_reply:?}"
        );
        for item in &stale_reply {
            if item.inbox_sequence.is_some() {
                h.ack(ch, generation, item.id, None).await;
            }
        }
        h.ack_feedback(ch, generation, late_bare_allow).await;

        let pending_b_still = gateway_query(
            &services,
            "pendingInteractions",
            json!({ "sessionId": bot }),
        )
        .await;
        assert_eq!(
            pending_b_still["entries"]
                .as_array()
                .expect("entries")
                .len(),
            1,
            "undelivered #B must NOT be approved by late bare allow"
        );

        h.ack(ch, generation, b_item.id, None).await;
        let bare_after_deliver = h.accepted(ch, generation, "race", "allow", "tok-r3").await;
        let explicit_guard = h
            .wait_completed(ch, generation, &[bare_after_deliver])
            .await;
        assert!(
            explicit_guard.iter().any(|item| {
                item.inbox_sequence == Some(bare_after_deliver)
                    && item.text.contains(&format!("#{id_b}"))
                    && !item.text.contains("Approved")
            }),
            "bare allow right after #A settled must require explicit #id_b: {explicit_guard:?}"
        );
        for item in &explicit_guard {
            h.ack(ch, generation, item.id, None).await;
        }
        h.ack_feedback(ch, generation, bare_after_deliver).await;

        let explicit_b = h
            .accepted(ch, generation, "race", &format!("#{id_b} allow"), "tok-r4")
            .await;
        let finished = h.wait_completed(ch, generation, &[explicit_b, seq1]).await;
        assert!(finished.iter().any(|item| {
            item.inbox_sequence == Some(explicit_b) && item.text.contains(&format!("#{id_b}"))
        }));
        assert!(finished.iter().any(|item| {
            item.inbox_sequence == Some(seq1) && item.text == "chained approvals done"
        }));

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_channel_bridge_paginates_queued_replies_past_other_sender_backlog() {
        let script = Arc::new(Script::default());
        let mock = start_mock(script).await;
        let h = Harness::new_interactive(&mock).await;
        let (host, _services) = h.open_host().await;
        let (ch, generation) = h.add_account().await;
        h.pair(ch, "alice", PairingDecision::Approved, None).await;
        h.pair(ch, "bob", PairingDecision::Approved, None).await;

        let alice_turn = h
            .accepted(ch, generation, "alice", "need approval", "tok-a1")
            .await;
        let prompts = h
            .wait_pull(ch, generation, |items, _| {
                items.iter().any(|item| item.inbox_sequence.is_none())
            })
            .await;
        assert_eq!(prompts.len(), 1);
        let short_id = extract_short_id(&prompts[0].text);
        h.ack(ch, generation, prompts[0].id, None).await;

        for idx in 0..70 {
            h.accepted(
                ch,
                generation,
                "bob",
                &format!("inbound bob msg {idx}"),
                &format!("tok-bob-{idx}"),
            )
            .await;
        }

        let alice_allow = h.accepted(ch, generation, "alice", "allow", "tok-a2").await;
        let done = h
            .wait_pull(ch, generation, |items, _| {
                items.iter().any(|item| {
                    item.inbox_sequence == Some(alice_allow)
                        && item.text.contains(&format!("#{short_id}"))
                }) && items.iter().any(|item| {
                    item.inbox_sequence == Some(alice_turn) && item.text == "approval tool ok"
                })
            })
            .await;
        assert!(done.iter().any(|item| {
            item.inbox_sequence == Some(alice_allow) && item.text.contains(&format!("#{short_id}"))
        }));
        assert!(done.iter().any(|item| {
            item.inbox_sequence == Some(alice_turn) && item.text == "approval tool ok"
        }));

        h.pair(ch, "bob", PairingDecision::Denied, None).await;
        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_channel_bridge_allows_normal_chat_during_pending_background_approvals() {
        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new_interactive(&mock).await;
        let _ = script.backend.set(h.backend.clone());
        let (host, services) = h.open_host().await;
        let bot = open_bot(&services).await;
        let (ch, generation) = h.add_account().await;
        h.pair(ch, "pro", PairingDecision::Approved, Some(true))
            .await;

        let init = h
            .accepted(ch, generation, "pro", "inbound hello", "tok-bg0")
            .await;
        let init_items = h.wait_completed(ch, generation, &[init]).await;
        for item in &init_items {
            h.ack(ch, generation, item.id, None).await;
        }
        h.ack_feedback(ch, generation, init).await;

        h.send(&services, &bot, "spawn worker bg-approvals").await;
        let prompts = h
            .wait_pull(ch, generation, |items, _| {
                items.iter().filter(|i| i.inbox_sequence.is_none()).count() >= 2
            })
            .await;
        let bg_prompts: Vec<_> = prompts
            .iter()
            .filter(|i| i.inbox_sequence.is_none())
            .collect();
        assert_eq!(bg_prompts.len(), 2);
        let id_a = extract_short_id(&bg_prompts[0].text);
        let id_b = extract_short_id(&bg_prompts[1].text);
        assert_ne!(id_a, id_b);
        for item in &bg_prompts {
            h.ack(ch, generation, item.id, None).await;
        }

        // Normal IM chat passes through while TWO background approvals are pending.
        let chat_two = h
            .accepted(
                ch,
                generation,
                "pro",
                "inbound chat with two bg approvals",
                "tok-bg1",
            )
            .await;
        let chat_two_items = h.wait_completed(ch, generation, &[chat_two]).await;
        assert!(
            chat_two_items
                .iter()
                .any(|item| item.inbox_sequence == Some(chat_two) && item.text == "inbound reply"),
            "normal chat must not be swallowed while multiple background approvals are pending: {chat_two_items:?}"
        );
        for item in &chat_two_items {
            h.ack(ch, generation, item.id, None).await;
        }
        h.ack_feedback(ch, generation, chat_two).await;

        // Approve the first background approval, leaving ONE delivered background approval pending.
        let approve_a = h
            .accepted(ch, generation, "pro", &format!("#{id_a} allow"), "tok-bg2")
            .await;
        let approve_a_items = h.wait_completed(ch, generation, &[approve_a]).await;
        assert!(approve_a_items.iter().any(|item| {
            item.inbox_sequence == Some(approve_a) && item.text.contains(&format!("#{id_a}"))
        }));
        for item in &approve_a_items {
            h.ack(ch, generation, item.id, None).await;
        }
        h.ack_feedback(ch, generation, approve_a).await;

        // Normal IM chat still passes through while ONE delivered background approval is pending.
        let chat_one = h
            .accepted(
                ch,
                generation,
                "pro",
                "inbound chat with one bg approval",
                "tok-bg3",
            )
            .await;
        let chat_one_items = h.wait_completed(ch, generation, &[chat_one]).await;
        assert!(
            chat_one_items
                .iter()
                .any(|item| item.inbox_sequence == Some(chat_one) && item.text == "inbound reply"),
            "normal chat must not be swallowed while a single delivered background approval is pending: {chat_one_items:?}"
        );
        for item in &chat_one_items {
            h.ack(ch, generation, item.id, None).await;
        }
        h.ack_feedback(ch, generation, chat_one).await;

        // Bare allow still resolves the remaining single delivered background approval.
        let approve_b = h.accepted(ch, generation, "pro", "allow", "tok-bg4").await;
        let approve_b_items = h.wait_completed(ch, generation, &[approve_b]).await;
        assert!(approve_b_items.iter().any(|item| {
            item.inbox_sequence == Some(approve_b) && item.text.contains(&format!("#{id_b}"))
        }));

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_channel_bridge_drains_burst_interactive_replies_without_leaking_to_bot() {
        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new_interactive(&mock).await;
        let _ = script.backend.set(h.backend.clone());
        let (host, services) = h.open_host().await;
        let bot = open_bot(&services).await;
        let (ch, generation) = h.add_account().await;
        h.pair(ch, "burst", PairingDecision::Approved, Some(true))
            .await;

        let init = h
            .accepted(ch, generation, "burst", "inbound init", "tok-bu0")
            .await;
        let init_items = h.wait_completed(ch, generation, &[init]).await;
        for item in &init_items {
            h.ack(ch, generation, item.id, None).await;
        }
        h.ack_feedback(ch, generation, init).await;

        h.send(&services, &bot, "spawn worker bg-approvals").await;
        let prompts = h
            .wait_pull(ch, generation, |items, _| {
                items.iter().filter(|i| i.inbox_sequence.is_none()).count() >= 2
            })
            .await;
        let bg_prompts: Vec<_> = prompts
            .iter()
            .filter(|i| i.inbox_sequence.is_none())
            .collect();
        assert_eq!(bg_prompts.len(), 2);
        let id_a = extract_short_id(&bg_prompts[0].text);
        let id_b = extract_short_id(&bg_prompts[1].text);
        for item in &bg_prompts {
            h.ack(ch, generation, item.id, None).await;
        }

        // Queue two interactive replies back-to-back while no active IM turn is dispatched.
        let seq_a = h
            .accepted(
                ch,
                generation,
                "burst",
                &format!("#{id_a} allow"),
                "tok-bu1",
            )
            .await;
        let seq_b = h
            .accepted(
                ch,
                generation,
                "burst",
                &format!("#{id_b} allow"),
                "tok-bu2",
            )
            .await;
        let done = h.wait_completed(ch, generation, &[seq_a, seq_b]).await;
        assert!(done.iter().any(|item| {
            item.inbox_sequence == Some(seq_a) && item.text.contains(&format!("#{id_a}"))
        }));
        assert!(done.iter().any(|item| {
            item.inbox_sequence == Some(seq_b) && item.text.contains(&format!("#{id_b}"))
        }));
        assert_eq!(
            script.leaked_interactive_commands.load(Ordering::SeqCst),
            0,
            "burst interactive replies must never leak to MakaBot via dispatch_pending_once"
        );

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_channel_bridge_blocks_pre_delivery_followup_from_answering_active_question()
    {
        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new_interactive(&mock).await;
        let (host, services) = h.open_host().await;
        let (ch, generation) = h.add_account().await;
        h.pair(ch, "qgate", PairingDecision::Approved, None).await;

        let seq1 = h
            .accepted(ch, generation, "qgate", "ask held question", "tok-qg1")
            .await;
        script.wait_held(1).await;

        // Follow-up queued BEFORE the active-turn question is even created or delivered.
        let early_followup = h
            .accepted(ch, generation, "qgate", "inbound early followup", "tok-qg2")
            .await;
        tokio::time::sleep(Duration::from_millis(25)).await;
        script.release.notify_one();

        let prompt = h
            .wait_pull(ch, generation, |items, _| {
                items.iter().any(|i| {
                    i.inbox_sequence.is_none() && i.text.contains("Pick target environment")
                })
            })
            .await;
        let q_item = prompt
            .iter()
            .find(|i| i.inbox_sequence.is_none())
            .expect("question prompt enqueued");
        let bot = open_bot(&services).await;
        let pending_before_ack = gateway_query(
            &services,
            "pendingInteractions",
            json!({ "sessionId": bot }),
        )
        .await;
        assert_eq!(
            pending_before_ack["entries"]
                .as_array()
                .expect("entries")
                .len(),
            1,
            "pre-delivery follow-up must not answer an undelivered active-turn question"
        );

        // Deliver the question after early_followup's timestamp; early_followup still must not answer it.
        h.ack(ch, generation, q_item.id, None).await;
        tokio::time::sleep(Duration::from_millis(250)).await;
        let pending_after_ack = gateway_query(
            &services,
            "pendingInteractions",
            json!({ "sessionId": bot }),
        )
        .await;
        assert_eq!(
            pending_after_ack["entries"]
                .as_array()
                .expect("entries")
                .len(),
            1,
            "follow-up queued before delivery must remain queued and not answer the question"
        );

        // Now reply after delivery; it answers the question and the earlier follow-up runs afterward.
        let answer_seq = h.accepted(ch, generation, "qgate", "1", "tok-qg3").await;
        let completed = h
            .wait_completed(ch, generation, &[answer_seq, seq1, early_followup])
            .await;
        assert!(completed.iter().any(|item| {
            item.inbox_sequence == Some(seq1) && item.text == "active question answer: Staging"
        }));
        assert!(completed.iter().any(|item| {
            item.inbox_sequence == Some(early_followup) && item.text == "inbound reply"
        }));

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_channel_bridge_keeps_desktop_settings_approval_desktop_only() {
        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new_interactive(&mock).await;
        let (host, services) = h.open_host().await;
        let bot = open_bot(&services).await;
        let (ch, generation) = h.add_account().await;
        h.pair(ch, "pro", PairingDecision::Approved, Some(true))
            .await;

        let init = h
            .accepted(ch, generation, "pro", "inbound hello", "tok-set0")
            .await;
        let init_items = h.wait_completed(ch, generation, &[init]).await;
        for item in &init_items {
            h.ack(ch, generation, item.id, None).await;
        }
        h.ack_feedback(ch, generation, init).await;

        let settings_msg = h
            .post(&services, &bot, "update desktop settings", "queue")
            .await;
        let req_id = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let pending = gateway_query(
                    &services,
                    "pendingInteractions",
                    json!({ "sessionId": bot }),
                )
                .await;
                if let Some(entry) = pending["entries"].as_array().and_then(|arr| arr.first()) {
                    assert_eq!(entry["kind"], "service_approval");
                    return entry["requestId"]
                        .as_str()
                        .expect("settings approval request id")
                        .to_owned();
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("SettingsUpdate ServiceApproval pending on bot");

        // Proactive IM must NOT receive the desktop settings diff card.
        h.assert_quiet(
            ch,
            generation,
            "desktop SettingsUpdate ServiceApproval leaked to proactive IM",
        )
        .await;

        // Sending "allow" over IM must NOT approve the desktop SettingsUpdate.
        let im_allow = h.accepted(ch, generation, "pro", "allow", "tok-set1").await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let still_pending = gateway_query(
            &services,
            "pendingInteractions",
            json!({ "sessionId": bot }),
        )
        .await;
        assert_eq!(
            still_pending["entries"].as_array().expect("entries").len(),
            1,
            "desktop SettingsUpdate approval must remain pending after IM 'allow'"
        );

        // Desktop (Identity::Remote) can still settle it cleanly.
        let desktop_deny = gateway_mutate(
            &services,
            "respond",
            json!({
                "sessionId": bot,
                "requestId": req_id,
                "answer": { "kind": "service_approval", "decision": "deny" }
            }),
        )
        .await;
        assert_eq!(desktop_deny["kind"], "recorded");
        wait_bot_run_completed(&services, &bot, &settings_msg).await;
        let _ = h.wait_completed(ch, generation, &[im_allow]).await;

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_channel_bridge_roundtrips_inbound_and_outbound_media_and_degrades_unsupported()
     {
        // Minimal valid 1x1 transparent PNG.
        const PNG_1X1: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00,
            0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        let script = Arc::new(Script::default());
        let mock = start_mock(script).await;
        let h = Harness::new(&mock).await;
        let (host, _services) = h.open_host().await;

        // 1. Telegram account supports native inbound + outbound media.
        let (tg, tg_gen) = h.add_account_kind("telegram").await;
        h.pair(tg, "alice", PairingDecision::Approved, None).await;
        let inbound_att = match h
            .config
            .channel_media_put(
                h.deployment,
                TEST_PROVIDER.into(),
                tg,
                tg_gen,
                "photo.png".into(),
                "image/png".into(),
                PNG_1X1.to_vec(),
            )
            .await
            .expect("put telegram inbound png")
        {
            maka_config::channels::ChannelMediaPutResult::Stored { attachment } => attachment,
            other => panic!("expected stored media, got {other:?}"),
        };
        let seq_tg = match h
            .config
            .channel_admit(
                h.deployment,
                TEST_PROVIDER.into(),
                tg,
                tg_gen,
                Incoming {
                    conversation_id: "conv-alice".into(),
                    sender_id: "user-alice".into(),
                    external_message_id: "tg-img-1".into(),
                    text: String::new(),
                    attachments: vec![inbound_att],
                    reply_target: target("alice", "tok-tg"),
                },
            )
            .await
            .expect("admit telegram media")
        {
            Admission::Accepted { sequence, .. } => sequence,
            other => panic!("expected accepted, got {other:?}"),
        };
        let tg_items = h.wait_completed(tg, tg_gen, &[seq_tg]).await;
        assert_eq!(tg_items.len(), 1);
        assert_eq!(tg_items[0].text, "echoed media back");
        assert_eq!(tg_items[0].attachments.len(), 1);
        assert_eq!(tg_items[0].attachments[0].name, "photo.png");
        assert_eq!(tg_items[0].attachments[0].mime_type, "image/png");
        assert_eq!(
            h.config
                .channel_media_get(
                    h.deployment,
                    TEST_PROVIDER.into(),
                    tg,
                    tg_gen,
                    tg_items[0].attachments[0].media_id,
                )
                .await
                .expect("get telegram outbound png"),
            maka_config::channels::ChannelMediaGetResult::Ready {
                attachment: tg_items[0].attachments[0].clone(),
                bytes: PNG_1X1.to_vec(),
            }
        );

        // 2. Discord account lacks native outbound media and degrades cleanly to a text notice.
        let (dc, dc_gen) = h.add_account_kind("discord").await;
        h.pair(dc, "bob", PairingDecision::Approved, None).await;
        let dc_in = match h
            .config
            .channel_media_put(
                h.deployment,
                TEST_PROVIDER.into(),
                dc,
                dc_gen,
                "photo.png".into(),
                "image/png".into(),
                PNG_1X1.to_vec(),
            )
            .await
            .expect("put discord inbound png")
        {
            maka_config::channels::ChannelMediaPutResult::Stored { attachment } => attachment,
            other => panic!("expected stored media, got {other:?}"),
        };
        let seq_dc = match h
            .config
            .channel_admit(
                h.deployment,
                TEST_PROVIDER.into(),
                dc,
                dc_gen,
                Incoming {
                    conversation_id: "conv-bob".into(),
                    sender_id: "user-bob".into(),
                    external_message_id: "dc-img-1".into(),
                    text: String::new(),
                    attachments: vec![dc_in],
                    reply_target: target("bob", "tok-dc"),
                },
            )
            .await
            .expect("admit discord media")
        {
            Admission::Accepted { sequence, .. } => sequence,
            other => panic!("expected accepted, got {other:?}"),
        };
        let dc_items = h.wait_completed(dc, dc_gen, &[seq_dc]).await;
        assert_eq!(dc_items.len(), 1);
        assert!(dc_items[0].attachments.is_empty());
        assert!(
            dc_items[0].text.contains("echoed media back")
                && dc_items[0].text.contains("[Attachment: photo.png ("),
            "expected degraded attachment notice on discord, got: {}",
            dc_items[0].text
        );

        retire(&host).await;
        h.finish(mock).await;
    }

    async fn gateway_mutate_result(
        services: &NativeServices,
        method: &str,
        payload: Value,
    ) -> Result<Value, String> {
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
            .map_err(|error| error.to_string())?;
        match reply.receipt {
            Receipt::Recorded {
                outcome:
                    OperationOutcome::Returned {
                        result: OperationResult::Success { value },
                    },
                ..
            } => Ok(value),
            Receipt::Recorded {
                outcome:
                    OperationOutcome::Returned {
                        result: OperationResult::Failure { diagnostic, .. },
                    },
                ..
            } => Err(diagnostic),
            other => Err(format!("unexpected receipt: {other:?}")),
        }
    }

    #[tokio::test]
    async fn real_owner_channel_bridge_formats_inline_choices_as_plain_text() {
        let script = Arc::new(Script::default());
        let mock = start_mock(script).await;
        let h = Harness::new(&mock).await;
        let (host, _services) = h.open_host().await;
        let (ch, generation) = h.add_account().await;
        h.pair(ch, "im", PairingDecision::Approved, None).await;

        // 1. text + single choice (with description & allowOther=true)
        let seq1 = h
            .accepted(ch, generation, "im", "send inline choice single", "tok-c1")
            .await;
        let items1 = h.wait_completed(ch, generation, &[seq1]).await;
        assert_eq!(items1.len(), 1);
        let t1 = &items1[0].text;
        assert!(t1.contains("Deployment checklist is ready."), "{t1}");
        assert!(
            t1.contains("[Decision D1] How should we roll out v2? (Single choice)"),
            "{t1}"
        );
        assert!(
            t1.contains("1. Canary 10% — Bake for 30 minutes first"),
            "{t1}"
        );
        assert!(t1.contains("2. Full rollout"), "{t1}");
        assert!(
            t1.contains(
                r#"Reply "D1 <number>" (e.g. "D1 1"), "D1 <number> <note>", or "D1 other <note>"."#
            ),
            "{t1}"
        );
        h.ack(ch, generation, items1[0].id, None).await;
        h.ack_feedback(ch, generation, seq1).await;

        // 2. choice-only multi choice (no text, custom id, no descriptions, allowOther=false)
        let seq2 = h
            .accepted(
                ch,
                generation,
                "im",
                "send inline choice only multi",
                "tok-c2",
            )
            .await;
        let items2 = h.wait_completed(ch, generation, &[seq2]).await;
        assert_eq!(items2.len(), 1);
        let t2 = &items2[0].text;
        assert!(
            t2.starts_with(
                "[Decision D2 / qa_targets] Which test suites should run? (Multiple choice)"
            ),
            "{t2}"
        );
        assert!(t2.contains("1. Unit tests"), "{t2}");
        assert!(t2.contains("2. End-to-end tests"), "{t2}");
        assert!(t2.contains("3. Lint & format"), "{t2}");
        assert!(!t2.contains("—"), "{t2}");
        assert!(
            t2.contains(r#"Reply "D2 <numbers>" (e.g. "D2 1,2")."#),
            "{t2}"
        );

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_bot_choice_respond_prevents_reselect_rejects_invalid_and_handles_concurrency()
     {
        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new(&mock).await;
        let (host, services) = h.open_host().await;
        let bot = open_bot(&services).await;

        // Produce choice #1 (single, allowOther=true) and choice #2 (multi, allowOther=false)
        let sent1 = gateway_mutate(
            &services,
            "send",
            json!({
                "sessionId": bot,
                "message": "send inline choice single",
                "backend": h.backend,
            }),
        )
        .await;
        wait_bot_outbox_past(&services, &bot, 0).await;
        wait_bot_run_completed(&services, &bot, sent1["messageId"].as_str().unwrap()).await;

        let sent2 = gateway_mutate(
            &services,
            "send",
            json!({
                "sessionId": bot,
                "message": "send inline choice only multi",
                "backend": h.backend,
            }),
        )
        .await;
        wait_bot_outbox_past(&services, &bot, 1).await;
        wait_bot_run_completed(&services, &bot, sent2["messageId"].as_str().unwrap()).await;

        let outbox_before = gateway_query(
            &services,
            "botOutbox",
            json!({ "sessionId": bot, "after": 0, "limit": 10 }),
        )
        .await;
        assert_eq!(outbox_before["through"], 2);
        assert_eq!(outbox_before["readThrough"], 0);
        assert_eq!(outbox_before["messages"][0]["choices"]["id"], "D1");
        assert_eq!(outbox_before["messages"][1]["choices"]["id"], "qa_targets");
        assert_eq!(outbox_before["preview"], "Which test suites should run?");

        // Invalid option, mismatched id, single-mode multi-select, and disallowed note all fail
        // without resolving the card.
        for bad_payload in [
            json!({ "sessionId": bot, "sequence": 1, "choiceId": "wrong", "selectedOptionIds": ["canary"] }),
            json!({ "sessionId": bot, "sequence": 1, "choiceId": "D1", "selectedOptionIds": ["nonexistent"] }),
            json!({ "sessionId": bot, "sequence": 1, "choiceId": "D1", "selectedOptionIds": ["canary", "full"] }),
            json!({ "sessionId": bot, "sequence": 2, "choiceId": "qa_targets", "selectedOptionIds": [] }),
            json!({ "sessionId": bot, "sequence": 2, "choiceId": "qa_targets", "selectedOptionIds": ["unit"], "note": "not allowed" }),
        ] {
            assert!(
                gateway_mutate_result(&services, "respondBotChoice", bad_payload)
                    .await
                    .is_err()
            );
        }

        // First valid submission on choice #1 succeeds atomically.
        let calls_before = script.calls.load(Ordering::SeqCst);
        let res1 = gateway_mutate(
            &services,
            "respondBotChoice",
            json!({
                "sessionId": bot,
                "sequence": 1,
                "choiceId": "D1",
                "selectedOptionIds": ["canary"],
                "note": "watch latency"
            }),
        )
        .await;
        assert_eq!(res1["kind"], "resolved", "{res1}");
        assert_eq!(res1["resolution"]["selectedOptionIds"], json!(["canary"]));
        assert_eq!(res1["resolution"]["selectedLabels"], json!(["Canary 10%"]));
        assert_eq!(res1["resolution"]["note"], "watch latency");
        assert!(res1["resolution"]["turnId"].as_str().is_some(), "{res1}");

        // Outbox head exposes choiceResolution update without advancing readThrough,
        // and the Bot wakes up to handle the decision message.
        let head_after = gateway_query(
            &services,
            "botOutbox",
            json!({ "sessionId": bot, "after": 0, "limit": 0 }),
        )
        .await;
        assert_eq!(head_after["readThrough"], 0);
        assert_eq!(head_after["choiceResolution"]["revision"], 1);
        assert_eq!(head_after["choiceResolution"]["sequence"], 1);
        assert_eq!(head_after["choiceResolution"]["choiceId"], "D1");

        wait_bot_outbox_past(&services, &bot, 2).await;
        wait_bot_run_completed(&services, &bot, res1["messageId"].as_str().unwrap()).await;

        // History projection serves the persisted human-facing display_text while keeping
        // the top QuoteRef intact and leaving the structured LLM message untouched.
        let history_after = gateway_query(
            &services,
            "history",
            json!({
                "sessionId": bot,
                "position": { "kind": "tail" },
            }),
        )
        .await;
        let decision_msg_id = res1["messageId"].as_str().unwrap();
        let decision_row = history_after["chunks"]
            .as_array()
            .and_then(|chunks| {
                chunks.iter().find(|row| {
                    row["role"] == "user" && row["messageId"].as_str() == Some(decision_msg_id)
                })
            })
            .unwrap_or_else(|| panic!("expected decision user row in history: {history_after}"));
        assert_eq!(decision_row["text"], "Canary 10%\n— watch latency");
        assert_eq!(
            decision_row["quotes"][0]["label"], "Maka",
            "top QuoteRef must stay attached: {decision_row}"
        );

        let calls_after_first = script.calls.load(Ordering::SeqCst);
        assert!(calls_after_first > calls_before);

        // Repeat submission returns already_resolved with original resolution and does NOT wake Bot again.
        let repeat = gateway_mutate(
            &services,
            "respondBotChoice",
            json!({
                "sessionId": bot,
                "sequence": 1,
                "choiceId": "D1",
                "selectedOptionIds": ["full"]
            }),
        )
        .await;
        assert_eq!(repeat["kind"], "already_resolved", "{repeat}");
        assert_eq!(repeat["resolution"], res1["resolution"]);
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(
            script.calls.load(Ordering::SeqCst),
            calls_after_first,
            "duplicate choice submission must not dispatch another user turn"
        );

        // Concurrent race on choice #2: 4 simultaneous callers -> exactly 1 resolved + 3 already_resolved.
        let p2 = |ids: Value| {
            gateway_mutate(
                &services,
                "respondBotChoice",
                json!({
                    "sessionId": bot,
                    "sequence": 2,
                    "choiceId": "qa_targets",
                    "selectedOptionIds": ids
                }),
            )
        };
        let (r_a, r_b, r_c, r_d) = tokio::join!(
            p2(json!(["unit", "e2e"])),
            p2(json!(["lint"])),
            p2(json!(["unit", "lint"])),
            p2(json!(["e2e"])),
        );
        let all = [r_a, r_b, r_c, r_d];
        let resolved: Vec<_> = all.iter().filter(|r| r["kind"] == "resolved").collect();
        let already: Vec<_> = all
            .iter()
            .filter(|r| r["kind"] == "already_resolved")
            .collect();
        assert_eq!(resolved.len(), 1, "expected exactly one winner: {all:?}");
        assert_eq!(already.len(), 3, "expected three already_resolved: {all:?}");
        for dup in already {
            assert_eq!(dup["resolution"], resolved[0]["resolution"]);
        }
        wait_bot_run_completed(&services, &bot, resolved[0]["messageId"].as_str().unwrap()).await;

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_bot_choice_send_failure_keeps_card_unresolved_for_retry() {
        let script = Arc::new(Script::default());
        let mock = start_mock(script).await;
        let h = Harness::new(&mock).await;
        let (host, services) = h.open_host().await;

        let ws_moved = h._dir.path().join("bot-choice-home-moved");
        let bot = parse_bot_opened(gateway_mutate(&services, "openBot", json!({})).await)
            .expect("openBot");

        let sent = gateway_mutate(
            &services,
            "send",
            json!({
                "sessionId": bot,
                "message": "send inline choice single",
                "backend": h.backend,
            }),
        )
        .await;
        wait_bot_outbox_past(&services, &bot, 0).await;
        wait_bot_run_completed(&services, &bot, sent["messageId"].as_str().unwrap()).await;

        // Temporarily make Bot's $HOME workspace unavailable so send fails with SendRejection::WorkspaceUnavailable.
        std::fs::rename(&h.home, &ws_moved).expect("move workspace away");
        let rejected = gateway_mutate(
            &services,
            "respondBotChoice",
            json!({
                "sessionId": bot,
                "sequence": 1,
                "choiceId": "D1",
                "selectedOptionIds": ["canary"]
            }),
        )
        .await;
        assert_eq!(rejected["kind"], "rejected", "{rejected}");
        assert_eq!(rejected["reason"], "workspace_unavailable", "{rejected}");

        // Crucial: card must remain unresolved after a failed send so user can retry.
        let outbox_still_open = gateway_query(
            &services,
            "botOutbox",
            json!({ "sessionId": bot, "after": 0, "limit": 10 }),
        )
        .await;
        assert!(
            outbox_still_open["messages"][0]["choices"]["resolution"].is_null(),
            "card must stay unresolved when dispatch is rejected: {outbox_still_open}"
        );
        assert!(
            outbox_still_open["choiceResolution"].is_null(),
            "choiceResolution head must not advance on rejection: {outbox_still_open}"
        );

        // Restore workspace and retry: succeeds cleanly.
        std::fs::rename(&ws_moved, &h.home).expect("restore workspace");
        let retried = gateway_mutate(
            &services,
            "respondBotChoice",
            json!({
                "sessionId": bot,
                "sequence": 1,
                "choiceId": "D1",
                "selectedOptionIds": ["full"]
            }),
        )
        .await;
        assert_eq!(retried["kind"], "resolved", "{retried}");
        assert_eq!(retried["resolution"]["selectedOptionIds"], json!(["full"]));
        wait_bot_run_completed(&services, &bot, retried["messageId"].as_str().unwrap()).await;

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_channel_bridge_pushes_proactive_choice_only_message() {
        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new(&mock).await;
        let _ = script.backend.set(h.backend.clone());
        let (host, services) = h.open_host().await;
        let bot = open_bot(&services).await;
        let (ch, generation) = h.add_account().await;
        h.pair(ch, "pro", PairingDecision::Approved, Some(true))
            .await;

        let init = h
            .accepted(ch, generation, "pro", "inbound hello", "tok-p0")
            .await;
        let init_items = h.wait_completed(ch, generation, &[init]).await;
        for item in &init_items {
            h.ack(ch, generation, item.id, None).await;
        }
        h.ack_feedback(ch, generation, init).await;

        h.send(&services, &bot, "spawn worker choice_proactive")
            .await;
        let pushed = h
            .wait_pull(ch, generation, |items, _| !items.is_empty())
            .await;
        assert_eq!(
            pushed.len(),
            1,
            "expected proactive choice-only push: {pushed:?}"
        );
        assert_eq!(pushed[0].inbox_sequence, None);
        assert!(
            pushed[0]
                .text
                .contains("Worker finished. Promote build to staging? (Single choice)"),
            "unexpected proactive choice text: {}",
            pushed[0].text
        );
        assert!(
            pushed[0].text.contains("/ proactive_deploy]"),
            "{}",
            pushed[0].text
        );
        assert!(pushed[0].text.contains("1. Promote now"));
        assert!(pushed[0].text.contains("2. Hold release"));
        assert!(
            pushed[0].text.contains(r#"<number>" (e.g. "D"#),
            "expected explicit D<seq> reply hint: {}",
            pushed[0].text
        );

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_channel_bridge_isolates_explicit_choice_reply_from_pending_interactive_prompt()
     {
        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new_interactive(&mock).await;
        let _ = script.backend.set(h.backend.clone());
        let (host, services) = h.open_host().await;
        let bot = open_bot(&services).await;
        let (ch, generation) = h.add_account().await;
        h.pair(ch, "coexist", PairingDecision::Approved, Some(true))
            .await;

        // 1. Send an inline choice card over IM -> recorded at sequence 1 (D1).
        let seq_choice = h
            .accepted(
                ch,
                generation,
                "coexist",
                "send inline choice single",
                "tok-co1",
            )
            .await;
        let choice_items = h.wait_completed(ch, generation, &[seq_choice]).await;
        assert_eq!(choice_items.len(), 1);
        assert!(
            choice_items[0].text.contains("[Decision D1]"),
            "{choice_items:?}"
        );
        h.ack(ch, generation, choice_items[0].id, None).await;
        h.ack_feedback(ch, generation, seq_choice).await;

        // 2. Also send a second inline choice card at sequence 2 (D2) so one remains open for the
        //    bare-number isolation check later.
        let seq_choice2 = h
            .accepted(
                ch,
                generation,
                "coexist",
                "send inline choice only multi",
                "tok-co2",
            )
            .await;
        let choice2_items = h.wait_completed(ch, generation, &[seq_choice2]).await;
        assert_eq!(choice2_items.len(), 1);
        assert!(
            choice2_items[0].text.contains("[Decision D2 / qa_targets]"),
            "{choice2_items:?}"
        );
        h.ack(ch, generation, choice2_items[0].id, None).await;
        h.ack_feedback(ch, generation, seq_choice2).await;

        // 3. Trigger a pending interactive question (active turn AskUserQuestion) so an interactive
        //    prompt and open Bot choice cards coexist simultaneously.
        let seq_q = h
            .accepted(ch, generation, "coexist", "ask held question", "tok-co3")
            .await;
        script.wait_held(1).await;
        script.release.notify_one();
        let q_prompts = h
            .wait_pull(ch, generation, |items, _| {
                items
                    .iter()
                    .any(|item| item.text.contains("Pick target environment"))
            })
            .await;
        let q_prompt = q_prompts
            .iter()
            .find(|item| item.text.contains("Pick target environment"))
            .expect("interactive question prompt");
        h.ack(ch, generation, q_prompt.id, None).await;

        // 4. Reply with explicit "D1 1 watch p99": must settle choice card D1 via respondBotChoice,
        //    attach to standard inbox tracking (steering into the live Run Q), and leave the
        //    pending interactive question untouched!
        let seq_d1 = h
            .accepted(ch, generation, "coexist", "D1 1 watch p99", "tok-co4")
            .await;
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let dispatched = h
                    .config
                    .channel_dispatched_inboxes(h.deployment, ch, generation, seq_q, 16)
                    .await
                    .expect("dispatched inboxes");
                if dispatched.iter().any(|item| item.sequence == seq_d1) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("D1 reply should be dispatched via respondBotChoice");

        // Verify D1 is durably resolved in outbox (desktop convergence), D2 is still open,
        // and the pending interactive question is STILL pending.
        let outbox_mid = gateway_query(
            &services,
            "botOutbox",
            json!({ "sessionId": bot, "after": 0, "limit": 10 }),
        )
        .await;
        assert_eq!(
            outbox_mid["messages"][0]["choices"]["resolution"]["selectedOptionIds"],
            json!(["canary"])
        );
        assert_eq!(
            outbox_mid["messages"][0]["choices"]["resolution"]["note"],
            "watch p99"
        );
        assert!(outbox_mid["messages"][1]["choices"]["resolution"].is_null());
        let pending_q = gateway_query(
            &services,
            "pendingInteractions",
            json!({ "sessionId": bot }),
        )
        .await;
        assert_eq!(
            pending_q["entries"].as_array().expect("entries").len(),
            1,
            "D1 choice reply must not touch pending interactive prompt: {pending_q}"
        );

        // 5. Reply with bare "1": must route to the pending interactive question (original behavior),
        //    unblock Run Q so seq_q and steered seq_d1 complete cleanly, and MUST NOT resolve D2!
        let seq_bare = h.accepted(ch, generation, "coexist", "1", "tok-co5").await;
        let bare_items = h
            .wait_completed(ch, generation, &[seq_bare, seq_q, seq_d1])
            .await;
        for item in &bare_items {
            h.ack(ch, generation, item.id, None).await;
        }
        h.ack_feedback(ch, generation, seq_bare).await;
        h.ack_feedback(ch, generation, seq_q).await;
        h.ack_feedback(ch, generation, seq_d1).await;

        let outbox_after = gateway_query(
            &services,
            "botOutbox",
            json!({ "sessionId": bot, "after": 0, "limit": 10 }),
        )
        .await;
        assert!(
            outbox_after["messages"][1]["choices"]["resolution"].is_null(),
            "bare '1' must never settle open choice card D2: {outbox_after}"
        );
        let pending_q_after = gateway_query(
            &services,
            "pendingInteractions",
            json!({ "sessionId": bot }),
        )
        .await;
        assert!(
            pending_q_after["entries"]
                .as_array()
                .expect("entries")
                .is_empty(),
            "bare '1' should have settled the pending interactive prompt: {pending_q_after}"
        );

        // 6. Invalid / already-resolved / unknown D<seq> commands return clear feedback without
        //    falling through to agent.send.
        let seq_dup = h
            .accepted(ch, generation, "coexist", "D1 2", "tok-co6")
            .await;
        let dup_items = h.wait_completed(ch, generation, &[seq_dup]).await;
        assert!(
            dup_items.iter().any(|item| {
                item.inbox_sequence == Some(seq_dup)
                    && item.text.contains("Decision D1 is already resolved")
            }),
            "{dup_items:?}"
        );
        for item in &dup_items {
            h.ack(ch, generation, item.id, None).await;
        }
        h.ack_feedback(ch, generation, seq_dup).await;

        let seq_bad = h
            .accepted(ch, generation, "coexist", "D2 99", "tok-co7")
            .await;
        let bad_items = h.wait_completed(ch, generation, &[seq_bad]).await;
        assert!(
            bad_items.iter().any(|item| {
                item.inbox_sequence == Some(seq_bad) && item.text.contains("Invalid choice for D2")
            }),
            "{bad_items:?}"
        );

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_bot_choice_two_different_cards_concurrent_submit_no_revision_conflict() {
        let script = Arc::new(Script::default());
        let mock = start_mock(script).await;
        let h = Harness::new(&mock).await;
        let (host, services) = h.open_host().await;
        let bot = open_bot(&services).await;

        let s1 = gateway_mutate(
            &services,
            "send",
            json!({ "sessionId": bot, "message": "send inline choice single", "backend": h.backend }),
        )
        .await;
        wait_bot_outbox_past(&services, &bot, 0).await;
        wait_bot_run_completed(&services, &bot, s1["messageId"].as_str().unwrap()).await;

        let s2 = gateway_mutate(
            &services,
            "send",
            json!({ "sessionId": bot, "message": "send inline choice only multi", "backend": h.backend }),
        )
        .await;
        wait_bot_outbox_past(&services, &bot, 1).await;
        wait_bot_run_completed(&services, &bot, s2["messageId"].as_str().unwrap()).await;

        // Concurrently submit TWO DIFFERENT choice cards in the same Bot session.
        let (r1, r2) = tokio::join!(
            gateway_mutate_result(
                &services,
                "respondBotChoice",
                json!({
                    "sessionId": bot,
                    "sequence": 1,
                    "choiceId": "D1",
                    "selectedOptionIds": ["canary"],
                }),
            ),
            gateway_mutate_result(
                &services,
                "respondBotChoice",
                json!({
                    "sessionId": bot,
                    "sequence": 2,
                    "choiceId": "qa_targets",
                    "selectedOptionIds": ["unit", "e2e"],
                }),
            ),
        );
        let r1 = r1.expect("card 1 must succeed without RevisionConflict");
        let r2 = r2.expect("card 2 must succeed without RevisionConflict");
        assert_eq!(r1["kind"], "resolved", "{r1}");
        assert_eq!(r2["kind"], "resolved", "{r2}");
        assert!(r1["resolution"]["messageId"].as_str().is_some(), "{r1}");
        assert!(r2["resolution"]["messageId"].as_str().is_some(), "{r2}");

        let rev1 = r1["choiceResolutionRevision"].as_u64().expect("rev1");
        let rev2 = r2["choiceResolutionRevision"].as_u64().expect("rev2");
        assert_ne!(rev1, rev2);
        assert_eq!(rev1.min(rev2), 1);
        assert_eq!(rev1.max(rev2), 2);

        // Head ring buffer retains both resolutions in ascending revision order.
        let head = gateway_query(
            &services,
            "botOutbox",
            json!({ "sessionId": bot, "after": 0, "limit": 0 }),
        )
        .await;
        let ring = head["choiceResolutions"]
            .as_array()
            .expect("choiceResolutions");
        assert_eq!(ring.len(), 2, "{head}");
        assert_eq!(ring[0]["revision"], 1);
        assert_eq!(ring[1]["revision"], 2);
        let seqs: std::collections::HashSet<u64> = ring
            .iter()
            .filter_map(|entry| entry["sequence"].as_u64())
            .collect();
        assert_eq!(seqs, std::collections::HashSet::from([1, 2]));

        wait_bot_run_completed(&services, &bot, r1["messageId"].as_str().unwrap()).await;
        wait_bot_run_completed(&services, &bot, r2["messageId"].as_str().unwrap()).await;

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_bot_choice_steering_and_followup_refresh_head_and_set_turn_id_accurately() {
        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new(&mock).await;
        let (host, services) = h.open_host().await;
        let bot = open_bot(&services).await;

        // Create two open choice cards (D1 at seq 1, D2 at seq 2).
        let s1 = gateway_mutate(
            &services,
            "send",
            json!({ "sessionId": bot, "message": "send inline choice single", "backend": h.backend }),
        )
        .await;
        wait_bot_outbox_past(&services, &bot, 0).await;
        wait_bot_run_completed(&services, &bot, s1["messageId"].as_str().unwrap()).await;

        let s2 = gateway_mutate(
            &services,
            "send",
            json!({ "sessionId": bot, "message": "send inline choice only multi", "backend": h.backend }),
        )
        .await;
        wait_bot_outbox_past(&services, &bot, 1).await;
        wait_bot_run_completed(&services, &bot, s2["messageId"].as_str().unwrap()).await;

        // 1. Idle session -> Followup delivery: both `messageId` and `turnId` are recorded.
        let followup_res = gateway_mutate(
            &services,
            "respondBotChoice",
            json!({
                "sessionId": bot,
                "sequence": 1,
                "choiceId": "D1",
                "selectedOptionIds": ["full"],
            }),
        )
        .await;
        assert_eq!(followup_res["kind"], "resolved", "{followup_res}");
        assert!(
            followup_res["resolution"]["messageId"].as_str().is_some(),
            "followup resolution must persist messageId: {followup_res}"
        );
        assert!(
            followup_res["resolution"]["turnId"].as_str().is_some(),
            "followup resolution must persist turnId: {followup_res}"
        );
        wait_bot_run_completed(&services, &bot, followup_res["messageId"].as_str().unwrap()).await;

        // 2. Active Run held in flight -> Steering delivery: succeeds without EventConflict,
        //    persists stable `messageId`, and omits `turnId` (never writes a nonexistent turnId).
        let held = gateway_mutate(
            &services,
            "send",
            json!({ "sessionId": bot, "message": "hold active run for choice", "backend": h.backend }),
        )
        .await;
        script.wait_held(1).await;

        let steered_res = gateway_mutate_result(
            &services,
            "respondBotChoice",
            json!({
                "sessionId": bot,
                "sequence": 2,
                "choiceId": "qa_targets",
                "selectedOptionIds": ["unit"],
            }),
        )
        .await
        .expect("steering choice submit during active Run must succeed");
        assert_eq!(steered_res["kind"], "resolved", "{steered_res}");
        assert!(
            steered_res["resolution"]["messageId"].as_str().is_some(),
            "steered resolution must persist stable messageId: {steered_res}"
        );
        assert!(
            steered_res["resolution"]["turnId"].is_null(),
            "steered resolution must NOT persist a nonexistent turnId: {steered_res}"
        );

        // Release the held Run and verify everything settles cleanly.
        script.release.notify_one();
        wait_bot_run_completed(&services, &bot, held["messageId"].as_str().unwrap()).await;
        wait_bot_run_completed(&services, &bot, steered_res["messageId"].as_str().unwrap()).await;

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_channel_bridge_preserves_from_channel_and_forwards_bot_followup_after_choice_reply()
     {
        let script = Arc::new(Script::default());
        let mock = start_mock(script).await;
        let h = Harness::new(&mock).await;
        let (host, services) = h.open_host().await;
        let bot = open_bot(&services).await;
        let (ch, generation) = h.add_account().await;
        h.pair(ch, "followup", PairingDecision::Approved, None)
            .await;

        // 1. IM user triggers a choice card at sequence 1 (D1).
        let seq_card = h
            .accepted(
                ch,
                generation,
                "followup",
                "send inline choice single",
                "tok-f1",
            )
            .await;
        let card_items = h.wait_completed(ch, generation, &[seq_card]).await;
        assert_eq!(card_items.len(), 1);
        assert!(
            card_items[0].text.contains("[Decision D1]"),
            "{card_items:?}"
        );
        h.ack(ch, generation, card_items[0].id, None).await;
        h.ack_feedback(ch, generation, seq_card).await;

        // 2. IM user settles D1 via "D1 1 watch p99":
        //    - MUST settle via respondBotChoice using pending.operation_id (preserving from_channel);
        //    - MUST hand off message_id to channel_inbox_submitted so dispatch_pending_once forwards
        //      the Bot's real SendUser follow-up reply back to IM!
        let seq_reply = h
            .accepted(ch, generation, "followup", "D1 1 watch p99", "tok-f2")
            .await;
        let followup_items = h.wait_completed(ch, generation, &[seq_reply]).await;
        assert!(
            followup_items.iter().any(|item| {
                item.inbox_sequence == Some(seq_reply)
                    && item.text.contains("recorded: [Decision D1]")
                    && item.text.contains("Selected: Canary 10% (canary)")
                    && item.text.contains("Note: watch p99")
            }),
            "expected Bot's real SendUser follow-up to be forwarded back to IM: {followup_items:?}"
        );
        for item in &followup_items {
            h.ack(ch, generation, item.id, None).await;
        }
        h.ack_feedback(ch, generation, seq_reply).await;

        // 3. Verify outbox resolution persisted messageId and that the persisted RootSourceMessage
        //    for that decision message carries `fromChannel: true`.
        let outbox = gateway_query(
            &services,
            "botOutbox",
            json!({ "sessionId": bot, "after": 0, "limit": 10 }),
        )
        .await;
        let decision_msg_id = outbox["messages"][0]["choices"]["resolution"]["messageId"]
            .as_str()
            .expect("persisted decision messageId")
            .to_owned();
        struct FindSourceMessage(String);
        impl maka_event_log::connection::Query for FindSourceMessage {
            type Output = Vec<String>;
            fn execute(
                self,
                conn: &rusqlite::Connection,
            ) -> Result<Self::Output, maka_event_log::StoreError> {
                let digest: String = conn.query_row(
                    "SELECT json_extract(entry_json, '$.request.source.digest')
                     FROM agent_queue_items
                     WHERE message = ?1",
                    [self.0],
                    |row| row.get(0),
                )?;
                let bytes = maka_event_log::content::read(conn, &digest)?.ok_or_else(|| {
                    maka_event_log::StoreError::InvalidTransition("missing source blob".into())
                })?;
                Ok(vec![
                    String::from_utf8(bytes).expect("utf8 RootSourceMessage"),
                ])
            }
        }
        let payloads = h
            .store
            .data_writer()
            .expect("data writer")
            .query(FindSourceMessage(decision_msg_id.clone()))
            .await
            .expect("query persisted RootSourceMessage");
        assert_eq!(
            payloads.len(),
            1,
            "expected one queued source for {decision_msg_id}"
        );
        let source: maka_agent_facts::message::RootSourceMessage =
            serde_json::from_str(&payloads[0]).expect("decode RootSourceMessage");
        assert!(
            source.from_channel,
            "IM choice settlement must preserve from_channel=true: {source:?}"
        );

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_channel_bridge_passes_ordinary_d_prefix_chat_and_accepts_explicit_other_subcommand()
     {
        let script = Arc::new(Script::default());
        let mock = start_mock(script).await;
        let h = Harness::new(&mock).await;
        let (host, services) = h.open_host().await;
        let bot = open_bot(&services).await;
        let (ch, generation) = h.add_account().await;
        h.pair(ch, "chat", PairingDecision::Approved, None).await;

        // 1. When D3 does NOT exist yet, "D3 怎么画柱状图" must pass through to normal IM chat
        //    (never intercepted with "Decision D3 was not found.").
        let seq_missing = h
            .accepted(ch, generation, "chat", "D3 怎么画柱状图", "tok-d1")
            .await;
        let items_missing = h.wait_completed(ch, generation, &[seq_missing]).await;
        assert!(
            items_missing.iter().any(|item| {
                item.inbox_sequence == Some(seq_missing)
                    && item.text == "d3 bar chart tutorial reply"
            }),
            "expected ordinary chat reply when D3 does not exist: {items_missing:?}"
        );
        for item in &items_missing {
            h.ack(ch, generation, item.id, None).await;
        }
        h.ack_feedback(ch, generation, seq_missing).await;

        // 2. Create two more outbox messages so sequence 3 IS an open allowOther=true choice card (D3).
        let seq_pad = h
            .accepted(ch, generation, "chat", "inbound hello", "tok-d2")
            .await;
        let pad_items = h.wait_completed(ch, generation, &[seq_pad]).await;
        for item in &pad_items {
            h.ack(ch, generation, item.id, None).await;
        }
        h.ack_feedback(ch, generation, seq_pad).await;

        let seq_card = h
            .accepted(
                ch,
                generation,
                "chat",
                "send inline choice single",
                "tok-d3",
            )
            .await;
        let card_items = h.wait_completed(ch, generation, &[seq_card]).await;
        assert!(
            card_items[0].text.contains("[Decision D3]"),
            "{card_items:?}"
        );
        for item in &card_items {
            h.ack(ch, generation, item.id, None).await;
        }
        h.ack_feedback(ch, generation, seq_card).await;

        // 3. Even while D3 is an open allowOther=true choice card, "D3 怎么画柱状图" must STILL
        //    pass through to normal IM chat and MUST NOT hijack/settle D3!
        let seq_open = h
            .accepted(ch, generation, "chat", "D3 怎么画柱状图", "tok-d4")
            .await;
        let items_open = h.wait_completed(ch, generation, &[seq_open]).await;
        assert!(
            items_open.iter().any(|item| {
                item.inbox_sequence == Some(seq_open) && item.text == "d3 bar chart tutorial reply"
            }),
            "ordinary chat must not be swallowed by open allowOther=true card D3: {items_open:?}"
        );
        for item in &items_open {
            h.ack(ch, generation, item.id, None).await;
        }
        h.ack_feedback(ch, generation, seq_open).await;

        let outbox_still_open = gateway_query(
            &services,
            "botOutbox",
            json!({ "sessionId": bot, "after": 0, "limit": 10 }),
        )
        .await;
        let card_d3 = outbox_still_open["messages"]
            .as_array()
            .expect("messages")
            .iter()
            .find(|m| m["sequence"] == 3)
            .expect("card D3");
        assert!(
            card_d3["choices"]["resolution"].is_null(),
            "ordinary chat must leave D3 unresolved: {card_d3}"
        );

        // 4. Explicit "D3 other 自定义方案" settles D3 as note-only and forwards Bot's follow-up back to IM.
        let seq_other = h
            .accepted(ch, generation, "chat", "D3 other 自定义方案", "tok-d5")
            .await;
        let items_other = h.wait_completed(ch, generation, &[seq_other]).await;
        assert!(
            items_other.iter().any(|item| {
                item.inbox_sequence == Some(seq_other)
                    && item.text.contains("recorded: [Decision D3]")
                    && item.text.contains("Note: 自定义方案")
            }),
            "explicit 'D3 other ...' must settle D3 and forward Bot reply to IM: {items_other:?}"
        );
        let outbox_settled = gateway_query(
            &services,
            "botOutbox",
            json!({ "sessionId": bot, "after": 0, "limit": 10 }),
        )
        .await;
        let card_d3_settled = outbox_settled["messages"]
            .as_array()
            .expect("messages")
            .iter()
            .find(|m| m["sequence"] == 3)
            .expect("settled card D3");
        assert_eq!(
            card_d3_settled["choices"]["resolution"]["selectedOptionIds"],
            json!([])
        );
        assert_eq!(
            card_d3_settled["choices"]["resolution"]["note"],
            "自定义方案"
        );

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_channel_bridge_forwards_steered_choice_reply_behind_queued_im_message() {
        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new(&mock).await;
        let (host, services) = h.open_host().await;
        let bot = open_bot(&services).await;
        let (ch, generation) = h.add_account().await;
        h.pair(ch, "steerq", PairingDecision::Approved, None).await;

        // 1. Desktop creates open choice card D1 at sequence 1.
        let card_send = gateway_mutate(
            &services,
            "send",
            json!({
                "sessionId": bot,
                "message": "send inline choice single",
                "backend": h.backend,
            }),
        )
        .await;
        wait_bot_outbox_past(&services, &bot, 0).await;
        wait_bot_run_completed(&services, &bot, card_send["messageId"].as_str().unwrap()).await;

        // 2. Desktop starts Run A ("hold active run for steer choice") and pauses in flight.
        let run_a = gateway_mutate(
            &services,
            "send",
            json!({
                "sessionId": bot,
                "message": "hold active run for steer choice",
                "backend": h.backend,
            }),
        )
        .await;
        script.wait_held(1).await;

        // 3. IM sends ordinary message B ("queued message B"). Channel bridge submits it with
        //    delivery="queue", so it is `dispatched` in channel_inbox with TurnState::Pending.
        let seq_b = h
            .accepted(ch, generation, "steerq", "queued message B", "tok-sq1")
            .await;
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(head) = h
                    .config
                    .channel_pending_inbox(h.deployment, ch, generation)
                    .await
                    .expect("pending inbox")
                    && head.sequence == seq_b
                    && head.submitted.is_some()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("queued message B should be submitted behind Run A");

        // 4. IM sends "D1 1" while Run A is still active and seq_b is pending behind Run A.
        //    respondBotChoice steers into Run A; channel bridge MUST attach it to standard
        //    inbox tracking (NOT early-complete based on seq_b being submitted).
        let seq_choice = h
            .accepted(ch, generation, "steerq", "D1 1", "tok-sq2")
            .await;
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let dispatched = h
                    .config
                    .channel_dispatched_inboxes(h.deployment, ch, generation, seq_b, 16)
                    .await
                    .expect("dispatched inboxes");
                if dispatched.iter().any(|item| item.sequence == seq_choice) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("steered choice reply should be marked dispatched");

        // 5. Release Run A: Run A receives steered D1 choice and sends its real SendUser reply;
        //    then queued message B runs as its own Turn B and sends "reply to queued B".
        script.release.notify_one();
        let delivered = h.wait_completed(ch, generation, &[seq_b, seq_choice]).await;
        wait_bot_run_completed(&services, &bot, run_a["messageId"].as_str().unwrap()).await;

        assert!(
            delivered.iter().any(|item| {
                item.inbox_sequence == Some(seq_choice)
                    && item.text.contains("recorded:")
                    && item.text.contains("[Decision D1]")
                    && item.text.contains("Selected: Canary 10% (canary)")
            }),
            "Run A's real reply to steered D1 choice must be delivered to IM: {delivered:?}"
        );
        assert!(
            delivered.iter().any(|item| {
                item.inbox_sequence == Some(seq_b) && item.text == "reply to queued B"
            }),
            "queued IM message B's standalone turn reply must also be delivered to IM: {delivered:?}"
        );

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_channel_bridge_deduplicates_steered_choice_reply_for_same_turn_and_recipient()
     {
        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new(&mock).await;
        let (host, services) = h.open_host().await;
        let bot = open_bot(&services).await;
        let (ch, generation) = h.add_account().await;
        h.pair(ch, "dedup", PairingDecision::Approved, None).await;

        // 1. Desktop creates open choice card D1 at sequence 1.
        let card_send = gateway_mutate(
            &services,
            "send",
            json!({
                "sessionId": bot,
                "message": "send inline choice single",
                "backend": h.backend,
            }),
        )
        .await;
        wait_bot_outbox_past(&services, &bot, 0).await;
        wait_bot_run_completed(&services, &bot, card_send["messageId"].as_str().unwrap()).await;

        // 2. IM user starts Run A ("hold active run for steer choice") and pauses in flight.
        let seq_a = h
            .accepted(
                ch,
                generation,
                "dedup",
                "hold active run for steer choice",
                "tok-dd1",
            )
            .await;
        script.wait_held(1).await;

        // 3. Same IM user replies "D1 1", which steers into the SAME Run A (same turn_id + recipient).
        let seq_choice = h.accepted(ch, generation, "dedup", "D1 1", "tok-dd2").await;
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let dispatched = h
                    .config
                    .channel_dispatched_inboxes(h.deployment, ch, generation, seq_a, 16)
                    .await
                    .expect("dispatched inboxes");
                if dispatched.iter().any(|item| item.sequence == seq_choice) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("steered choice reply should be marked dispatched");

        // 4. Release Run A: both seq_a and seq_choice resolve to the exact same turn_id for the
        //    same IM recipient, so Run A's reply must be delivered EXACTLY ONCE while both complete.
        script.release.notify_one();
        let delivered = h.wait_completed(ch, generation, &[seq_a, seq_choice]).await;
        let matching: Vec<_> = delivered
            .iter()
            .filter(|item| {
                item.text.contains("recorded:")
                    && item.text.contains("[Decision D1]")
                    && item.text.contains("Selected: Canary 10% (canary)")
            })
            .collect();
        assert_eq!(
            matching.len(),
            1,
            "same (turn_id, recipient) must deliver Run A's reply exactly once without duplicates: {delivered:?}"
        );

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_channel_bridge_recovers_choice_reply_after_crash_before_inbox_submitted() {
        let script = Arc::new(Script::default());
        let mock = start_mock(script).await;
        let h = Harness::new(&mock).await;

        // 1. Host 1: create card D1 at sequence 1 and let the real agent channel worker execute
        //    respondBotChoice under seq_crash's real operation_id so RootStore holds the genuine
        //    agent-consumer caller intent + settled Resolved { message_id } receipt and Bot
        //    outbox seq 2 holds the real follow-up reply.
        let (host1, services1) = h.open_host().await;
        let bot = open_bot(&services1).await;
        let (ch, generation) = h.add_account().await;
        h.pair(ch, "crash", PairingDecision::Approved, None).await;

        let card_send = gateway_mutate(
            &services1,
            "send",
            json!({
                "sessionId": bot,
                "message": "send inline choice single",
                "backend": h.backend,
            }),
        )
        .await;
        wait_bot_outbox_past(&services1, &bot, 0).await;
        wait_bot_run_completed(&services1, &bot, card_send["messageId"].as_str().unwrap()).await;

        let seq_crash = h
            .accepted(ch, generation, "crash", "D1 1 crash-recovery", "tok-cr1")
            .await;
        let first_pass = h.wait_completed(ch, generation, &[seq_crash]).await;
        assert!(
            first_pass.iter().any(|item| {
                item.inbox_sequence == Some(seq_crash)
                    && item.text.contains("recorded: [Decision D1]")
                    && item.text.contains("Note: crash-recovery")
            }),
            "expected initial settlement to succeed: {first_pass:?}"
        );
        retire(&host1).await;

        // 2. While Host is down, rewind ONLY channel_inbox/channel_outbox for seq_crash to the
        //    exact post-crash state between respondBotChoice commit and channel_inbox_submitted:
        //    status='queued', session_id=bot, outbox_cursor=1, agent_message_id=NULL — while D1
        //    already has prompt.resolution=Some(...) and RootStore has the settled caller intent.
        let config_db = rusqlite::Connection::open(
            h._dir.path().join("root").join("configuration-rust.sqlite"),
        )
        .expect("open configuration-rust.sqlite");
        config_db
            .execute(
                "DELETE FROM channel_outbox WHERE inbox_sequence = ?1",
                rusqlite::params![seq_crash],
            )
            .expect("delete outbox for crash rewind");
        let rewound = config_db
            .execute(
                "UPDATE channel_inbox
                 SET status = 'queued',
                     text = 'D1 1 crash-recovery',
                     agent_message_id = NULL,
                     outbox_cursor = 1,
                     feedback_stage = 'typing',
                     feedback_acked = 0
                 WHERE sequence = ?1",
                rusqlite::params![seq_crash],
            )
            .expect("rewind channel_inbox to pre-submitted crash state");
        assert_eq!(rewound, 1);
        drop(config_db);

        // 3. Boot Host 2: channel worker MUST NOT pre-short-circuit on prompt.resolution;
        //    it must hit lookup_intent/recover for seq_crash's operation_id, replay
        //    Resolved { message_id }, attach channel_inbox_submitted, and deliver Bot's real
        //    follow-up reply (outbox seq 2) to IM!
        let (host2, _services2) = h.open_host().await;
        let recovered = h.wait_completed(ch, generation, &[seq_crash]).await;
        assert!(
            recovered.iter().any(|item| {
                item.inbox_sequence == Some(seq_crash)
                    && item.text.contains("recorded: [Decision D1]")
                    && item.text.contains("Selected: Canary 10% (canary)")
                    && item.text.contains("Note: crash-recovery")
            }),
            "crash recovery must replay Resolved and forward real Bot reply, not already-resolved: {recovered:?}"
        );
        for item in &recovered {
            h.ack(ch, generation, item.id, None).await;
        }
        h.ack_feedback(ch, generation, seq_crash).await;

        // 4. A genuinely new IM duplicate reply (fresh operation_id) must still get AlreadyResolved.
        let seq_dup = h.accepted(ch, generation, "crash", "D1 2", "tok-cr2").await;
        let dup_items = h.wait_completed(ch, generation, &[seq_dup]).await;
        assert!(
            dup_items.iter().any(|item| {
                item.inbox_sequence == Some(seq_dup)
                    && item.text.contains("Decision D1 is already resolved")
            }),
            "new operation_id duplicate must return AlreadyResolved notice: {dup_items:?}"
        );

        retire(&host2).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_channel_bridge_steer_now_promotes_queued_im_message_without_duplicating_or_losing_replies()
     {
        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new(&mock).await;
        let (host, services) = h.open_host().await;
        let bot = open_bot(&services).await;
        let (ch, generation) = h.add_account().await;
        h.pair(ch, "steernow", PairingDecision::Approved, None)
            .await;

        // 1. Desktop creates open choice card D1 at bot_outbox_sequence = 1.
        let card_send = gateway_mutate(
            &services,
            "send",
            json!({
                "sessionId": bot,
                "message": "send inline choice single",
                "backend": h.backend,
            }),
        )
        .await;
        wait_bot_outbox_past(&services, &bot, 0).await;
        wait_bot_run_completed(&services, &bot, card_send["messageId"].as_str().unwrap()).await;

        // 2. Desktop starts Run A and holds at Hold #1.
        let run_a = gateway_mutate(
            &services,
            "send",
            json!({
                "sessionId": bot,
                "message": "hold active run for steer now test",
                "backend": h.backend,
            }),
        )
        .await;
        script.wait_held(1).await;

        // 3. IM sends ordinary queued message B (inbox seq 1, delivery="queue" -> TurnState::Pending).
        let seq_b = h
            .accepted(ch, generation, "steernow", "steer-now queued B", "tok-sn1")
            .await;
        let msg_b_id = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(head) = h
                    .config
                    .channel_pending_inbox(h.deployment, ch, generation)
                    .await
                    .expect("pending inbox")
                    && head.sequence == seq_b
                    && let Some((_, msg_id)) = head.submitted
                {
                    break msg_id;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("queued message B should be submitted behind Run A");

        // 4. Same IM recipient sends "D1 1" (inbox seq 2), steered into Run A ahead of queued B.
        let seq_choice = h
            .accepted(ch, generation, "steernow", "D1 1", "tok-sn2")
            .await;
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let dispatched = h
                    .config
                    .channel_dispatched_inboxes(h.deployment, ch, generation, seq_b, 16)
                    .await
                    .expect("dispatched inboxes");
                if dispatched.iter().any(|item| item.sequence == seq_choice) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("D1 1 should be dispatched into Run A");

        // 5. Release Hold #1: Run A consumes steered D1 1, emits SendUser X (bot_outbox_sequence=2),
        //    and holds at Hold #2 while seq_choice forwards X to IM ahead of queued B!
        script.release.notify_one();
        script.wait_held(2).await;
        let after_x = h
            .wait_pull(ch, generation, |items, _| {
                items.iter().any(|item| item.text == "steer-now reply X")
            })
            .await;
        assert_eq!(
            after_x
                .iter()
                .filter(|item| item.text == "steer-now reply X")
                .count(),
            1,
            "expected X forwarded once via steered choice inbox: {after_x:?}"
        );
        assert_eq!(
            after_x
                .iter()
                .find(|item| item.text == "steer-now reply X")
                .expect("X item")
                .inbox_sequence,
            Some(seq_choice)
        );

        // 6. Promote queued message B into the still-running Run A via real Steer-now (editQueue Promote).
        let queue = gateway_query(&services, "queue", json!({ "sessionId": bot })).await;
        let promoted = gateway_mutate(
            &services,
            "editQueue",
            json!({
                "sessionId": bot,
                "expectedRevision": queue["revision"],
                "edit": {
                    "kind": "promote",
                    "messageId": msg_b_id,
                }
            }),
        )
        .await;
        assert_eq!(
            promoted["kind"], "committed",
            "Steer-now promote of queued B must commit: {promoted}"
        );

        // 7. Release Hold #2: Run A drains promoted B, emits SendUser Y (bot_outbox_sequence=3),
        //    and terminates. Both seq_b and seq_choice must complete, with X delivered EXACTLY ONCE
        //    and Y delivered EXACTLY ONCE!
        script.release.notify_one();
        let delivered = h.wait_completed(ch, generation, &[seq_b, seq_choice]).await;
        wait_bot_run_completed(&services, &bot, run_a["messageId"].as_str().unwrap()).await;

        let x_items: Vec<_> = delivered
            .iter()
            .filter(|item| item.text == "steer-now reply X")
            .collect();
        let y_items: Vec<_> = delivered
            .iter()
            .filter(|item| item.text == "steer-now reply Y")
            .collect();
        assert_eq!(
            x_items.len(),
            1,
            "X (bot_outbox_sequence=2) must be delivered strictly ONCE after Steer-now promotion: {delivered:?}"
        );
        assert_eq!(
            y_items.len(),
            1,
            "Y (bot_outbox_sequence=3) must be delivered strictly ONCE after Steer-now promotion: {delivered:?}"
        );

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn collect_channel_prompts_direct_pending_query_filters_workers_archives_and_cross_channel_targets()
     {
        use maka_agent_facts::{
            durable::{
                BackendSpec, Budget, ExecutionIdentity, RunOrigin, RunSpec, SCHEMA_VERSION,
                Trigger, UnixMillis,
            },
            execution::{CollaborationMode, ModelBinding},
            input::RunInput,
            interaction::QuestionOption,
        };
        use maka_agent_state::{Admission, ContentBlob};
        use maka_plugin_core::storage::{Data, Mutation, Store as _};

        let script = Arc::new(Script::default());
        let mock = start_mock(script).await;
        let h = Harness::new(&mock).await;
        let (host, services, owner) = h.open_host_with_owner().await;
        let bot = open_bot(&services).await;

        let (ch_a, gen_a) = h.add_account().await;
        let (ch_b, gen_b) = h.add_account().await;
        h.pair(ch_a, "alice", PairingDecision::Approved, Some(true))
            .await;
        h.pair(ch_b, "bob", PairingDecision::Approved, Some(true))
            .await;
        let seq_a = h.accepted(ch_a, gen_a, "alice", "hello", "tok-a").await;
        let seq_b = h.accepted(ch_b, gen_b, "bob", "hello", "tok-b").await;
        h.wait_completed(ch_a, gen_a, &[seq_a]).await;
        h.wait_completed(ch_b, gen_b, &[seq_b]).await;

        let accounts = h
            .config
            .channel_worker_accounts(
                h.deployment,
                None,
                None,
                Some(owner.data_source.namespace.clone()),
            )
            .await
            .expect("worker accounts");
        let account_a = accounts
            .iter()
            .find(|a| a.id == ch_a && a.generation == gen_a)
            .expect("account A")
            .clone();
        let account_b = accounts
            .iter()
            .find(|a| a.id == ch_b && a.generation == gen_b)
            .expect("account B")
            .clone();

        let bot_stored = h
            .store
            .get_session::<StoredSessionConfiguration>(&bot)
            .await
            .expect("get bot")
            .expect("bot exists")
            .configuration;

        let make_session = |title: &str, parent: Option<&str>, watch: bool| {
            let h_store = h.store.clone();
            let owner = owner.clone();
            let base = bot_stored.clone();
            let title = title.to_owned();
            let parent = parent.map(ToOwned::to_owned);
            async move {
                let id = format!("{}{}", owner.prefix, Uuid::new_v4().simple());
                let mut cfg = base;
                cfg.title = title;
                cfg.parent_session_id = parent;
                h_store
                    .create_session(&id, &id, &cfg, 1_000)
                    .await
                    .expect("create session");
                if watch {
                    owner
                        .bot
                        .storage
                        .batch(vec![Mutation {
                            key: format!("watch/{id}"),
                            expected_revision: None,
                            data: Data::Present(json!({})),
                        }])
                        .await
                        .expect("seed watch");
                }
                id
            }
        };

        // Seed 12 watched Bot workers (plus archived and unrelated sessions) with 0 pending interactions.
        let mut idle_workers = Vec::new();
        for idx in 0..12 {
            idle_workers.push(make_session(&format!("Idle Worker {idx}"), Some(&bot), true).await);
        }
        let w_child = make_session("Worker Alpha", Some(&bot), true).await;
        let w_child_2 = make_session("Worker Beta", Some(&bot), true).await;
        let w_unwatched = make_session("Worker Unwatched", Some(&bot), false).await;
        let w_archived = make_session("Worker Archived", Some(&bot), true).await;
        h.store
            .set_session_archived::<StoredSessionConfiguration>(&w_archived, true, 1_010)
            .await
            .expect("archive worker");
        let s_unrelated = make_session("Desktop Unrelated", None, false).await;

        // 1. With 0 pending interactions, collect_channel_prompts returns empty immediately without fan-out.
        let empty = owner
            .collect_channel_prompts(&account_a)
            .await
            .expect("collect empty prompts");
        assert!(empty.assigned.is_empty());
        assert!(empty.targets_by_dedup_key.is_empty());
        assert!(empty.active_turn_keys.is_empty());

        // Prevent background scheduler from driving synthetic runs in this test.
        let admit_and_hold = |session: &str, at: i64| {
            let owner = owner.clone();
            let session = session.to_owned();
            let connection_id = h.backend["connectionId"]
                .as_str()
                .expect("connectionId")
                .to_owned();
            async move {
                let completion =
                    futures_util::FutureExt::shared(Box::pin(futures_util::future::pending::<
                        OperationCleanup,
                    >())
                        as futures_util::future::BoxFuture<'static, OperationCleanup>);
                owner.runs.lock().await.preparing.insert(
                    session.clone(),
                    crate::owner::PreparingRun {
                        run: maka_agent_facts::durable::RunId::new(),
                        cancellation: CancellationToken::new(),
                        completion,
                    },
                );
                let resolved = owner.session(&session).await.expect("resolve session");
                let input = ContentBlob::json(&RunInput::Message {
                    content: "prompt fixture".to_owned().into(),
                    request_fingerprint: None,
                    source_messages: vec![],
                })
                .expect("blob");
                let reference = input.reference().clone();
                let spec = RunSpec {
                    schema_version: SCHEMA_VERSION,
                    session_id: session,
                    owner: owner.run_owner(),
                    turn_id: Uuid::new_v4().to_string(),
                    origin: RunOrigin::Local,
                    trigger: Trigger::Message {
                        message_id: format!("m_{at}_{}", Uuid::new_v4().simple()),
                    },
                    workspace: resolved.configuration.workspace.path.clone(),
                    permission_basis: maka_sandbox::workspace::PermissionBasis {
                        boundary_revision: resolved.configuration.boundary_revision,
                        binding: resolved.configuration.binding,
                    },
                    permission_ceiling: maka_sandbox::Permissions {
                        sandbox: maka_sandbox::Sandbox::Disabled,
                        approval: maka_sandbox::Approval::Never,
                    },
                    host_capabilities: Default::default(),
                    network_approval_ceiling: None,
                    filesystem_approval_ceiling: None,
                    backend: BackendSpec::Model {
                        binding: ModelBinding {
                            host_root_id: None,
                            connection_id,
                            connection_slug: "channel-fixture".into(),
                            model: TEST_MODEL.into(),
                        },
                        descriptor: reference.clone(),
                    },
                    collaboration: CollaborationMode::Agent,
                    language: Language::EN,
                    tool_discovery: false,
                    allowed_tools: None,
                    mcp_revision: None,
                    compaction_prompt: None,
                    memory_projection: None,
                    memory_admission: Default::default(),
                    automatic_memory_epoch: None,
                    system_prompt: reference.clone(),
                    tool_selection: reference.clone(),
                    input: reference,
                    budget: Budget {
                        tokens: None,
                        retries: 0,
                        deadline: None,
                    },
                    budget_basis: None,
                };
                let admission = Admission::new(spec, UnixMillis(at), vec![input]);
                let run = admission.run();
                owner.durable.admit(admission).await.expect("admit run");
                run
            }
        };

        let establish =
            |run, session: &str, request_id: &str, created_at: u64, request: InteractionRequest| {
                let owner = owner.clone();
                let session = session.to_owned();
                let request_id = request_id.to_owned();
                async move {
                    let claim = owner.durable.claim(run).await.expect("claim run");
                    let view = owner.durable.frontier(run).await.expect("frontier");
                    let record = InteractionRecord {
                        execution: ExecutionIdentity {
                            session_id: session,
                            turn_id: view.spec.turn_id.clone(),
                            run_id: run,
                        },
                        request_id,
                        created_at,
                        request,
                        outcome: None,
                    };
                    owner
                        .durable
                        .interactions()
                        .establish(&claim, (&view).into(), record, None, vec![])
                        .await
                        .expect("establish interaction");
                }
            };

        let question = |id: &str, text: &str| InteractionRequest::Question {
            tool_use_id: format!("tool_{id}"),
            questions: vec![InteractionQuestion {
                question: text.into(),
                options: vec![
                    QuestionOption {
                        label: "Yes".into(),
                        description: None,
                    },
                    QuestionOption {
                        label: "No".into(),
                        description: None,
                    },
                ],
            }],
        };

        let bot_run = admit_and_hold(&bot, 200).await;
        let child_run = admit_and_hold(&w_child, 201).await;
        let child_2_run = admit_and_hold(&w_child_2, 202).await;
        let unwatched_run = admit_and_hold(&w_unwatched, 203).await;
        let archived_run = admit_and_hold(&w_archived, 204).await;
        let unrelated_run = admit_and_hold(&s_unrelated, 205).await;

        establish(
            bot_run,
            &bot,
            "req_bot",
            300,
            question("bot", "Bot question?"),
        )
        .await;
        establish(
            child_run,
            &w_child,
            "req_child_1",
            301,
            question("child1", "Worker Alpha question?"),
        )
        .await;
        establish(
            child_2_run,
            &w_child_2,
            "req_child_2",
            302,
            question("child2", "Worker Beta question?"),
        )
        .await;
        establish(
            unwatched_run,
            &w_unwatched,
            "req_unwatched",
            303,
            question("unwatched", "Unwatched worker question?"),
        )
        .await;
        establish(
            archived_run,
            &w_archived,
            "req_archived",
            304,
            question("arch", "Archived worker question?"),
        )
        .await;
        establish(
            unrelated_run,
            &s_unrelated,
            "req_unrelated",
            305,
            question("unrel", "Unrelated desktop question?"),
        )
        .await;

        // 2. Multi-pending collection includes Bot + watched child workers with titles,
        //    and excludes archived, unwatched, and unrelated sessions.
        let prompts_a = owner
            .collect_channel_prompts(&account_a)
            .await
            .expect("collect prompts A");
        let ids_a: Vec<(&str, &str, Option<&str>)> = prompts_a
            .assigned
            .iter()
            .map(|item| {
                (
                    item.prompt.record.execution.session_id.as_str(),
                    item.prompt.record.request_id.as_str(),
                    item.prompt.worker_title.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            ids_a,
            vec![
                (bot.as_str(), "req_bot", None),
                (w_child.as_str(), "req_child_1", Some("Worker Alpha")),
                (w_child_2.as_str(), "req_child_2", Some("Worker Beta")),
            ]
        );

        // 3. Cross-channel target filtering routes Account A strictly to Alice and Account B strictly to Bob.
        let prompts_b = owner
            .collect_channel_prompts(&account_b)
            .await
            .expect("collect prompts B");
        assert_eq!(prompts_b.assigned.len(), 3);
        for item in &prompts_a.assigned {
            let targets = &prompts_a.targets_by_dedup_key[&item.prompt.dedup_key];
            assert_eq!(
                targets,
                &BTreeSet::from([("conv-alice".to_owned(), "user-alice".to_owned())])
            );
        }
        for item in &prompts_b.assigned {
            let targets = &prompts_b.targets_by_dedup_key[&item.prompt.dedup_key];
            assert_eq!(
                targets,
                &BTreeSet::from([("conv-bob".to_owned(), "user-bob".to_owned())])
            );
        }

        for session in [
            &bot,
            &w_child,
            &w_child_2,
            &w_unwatched,
            &w_archived,
            &s_unrelated,
        ] {
            owner.runs.lock().await.preparing.remove(session);
        }
        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn worker_exit_guard_establishes_happens_before_before_task_is_finished() {
        let notify = Arc::new(tokio::sync::Notify::new());
        let exited = Arc::new(AtomicBool::new(false));
        let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();

        let guard = WorkerExitGuard {
            exited: exited.clone(),
            notify: notify.clone(),
        };
        let worker = RunningWorker {
            generation: 1,
            stop: CancellationToken::new(),
            exited,
            task: tokio::spawn(async move {
                // Drop guard while the task is still live to mirror the Tokio window between
                // future drop and JoinHandle::is_finished() transitioning to true.
                drop(guard);
                let _ = release_rx.await;
            }),
        };

        notify.notified().await;
        assert!(
            !worker.task.is_finished(),
            "task must still be alive while held at the barrier"
        );
        assert!(
            worker.is_exited(),
            "supervisor must observe is_exited() immediately upon notify_one() even before JoinHandle::is_finished()"
        );
        let _ = release_tx.send(());
        worker.task.await.expect("worker task finishes cleanly");

        // Stress multi-threaded immediate-exit races: every wakeup must observe is_exited() == true.
        for _ in 0..100 {
            let exited = Arc::new(AtomicBool::new(false));
            let guard = WorkerExitGuard {
                exited: exited.clone(),
                notify: notify.clone(),
            };
            let worker = RunningWorker {
                generation: 1,
                stop: CancellationToken::new(),
                exited,
                task: tokio::spawn(async move {
                    let _guard = guard;
                }),
            };
            notify.notified().await;
            assert!(
                worker.is_exited(),
                "multi-threaded wakeup must never lose exited visibility before Harness::complete"
            );
            worker.task.await.expect("worker exit join");
        }
    }

    #[tokio::test]
    async fn dispatch_pending_once_preserves_waiting_across_later_dispatched_inboxes() {
        use maka_plugin_core::storage::{Data, Mutation, Store as _};

        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new(&mock).await;
        let (host, services, owner) = h.open_host_with_owner().await;
        let bot = open_bot(&services).await;
        let (ch, generation) = h.add_account().await;
        h.pair(ch, "alice", PairingDecision::Approved, Some(true))
            .await;

        let accounts = h
            .config
            .channel_worker_accounts(
                h.deployment,
                None,
                None,
                Some(owner.data_source.namespace.clone()),
            )
            .await
            .expect("worker accounts");
        let account = accounts
            .into_iter()
            .find(|a| a.id == ch && a.generation == generation)
            .expect("account");

        // Start a real live Bot turn (held mid-turn by the mock script) so seq_later resolves to
        // TurnState::Running { turn_id, terminal: false }, while seq_head is queued behind it
        // (TurnState::Pending -> head_outcome == DispatchOutcome::Waiting).
        let later_msg = h.post(&services, &bot, "inflight", "queue").await;
        script.wait_held(1).await;
        let head_msg = h.post(&services, &bot, "head queued", "queue").await;

        let TurnState::Running {
            turn_id: later_turn_id,
            terminal: false,
        } = owner
            .channel_turn_state(&bot, &later_msg)
            .await
            .expect("later turn state")
        else {
            panic!("expected later_msg to be actively running");
        };

        // Hold producer_gate so the background bridge cannot touch these inboxes concurrently.
        let gate = owner.producer_gate.lock().await;
        let seq_head = h
            .accepted(ch, generation, "alice", "head msg", "tok-h1")
            .await;
        let seq_later = h
            .accepted(ch, generation, "alice", "later msg", "tok-l1")
            .await;
        assert!(
            h.config
                .channel_inbox_prepare(h.deployment, ch, generation, seq_head, bot.clone(), 0)
                .await
                .expect("prepare head")
        );
        assert!(
            h.config
                .channel_inbox_submitted(
                    h.deployment,
                    ch,
                    generation,
                    seq_head,
                    bot.clone(),
                    head_msg,
                    0,
                )
                .await
                .expect("submit head")
        );
        assert!(
            h.config
                .channel_inbox_prepare(h.deployment, ch, generation, seq_later, bot.clone(), 0)
                .await
                .expect("prepare later")
        );
        assert!(
            h.config
                .channel_inbox_submitted(
                    h.deployment,
                    ch,
                    generation,
                    seq_later,
                    bot.clone(),
                    later_msg,
                    0,
                )
                .await
                .expect("submit later")
        );

        // Seed 2 Bot outbox entries for bot:
        // - seq 1 belongs to another turn -> calls channel_inbox_advance(seq_later, 1, None)
        // - seq 2 belongs to later_turn_id -> calls channel_outbox_enqueue(seq_later, 2, ...)
        let head_record = owner
            .bot
            .storage
            .read(format!("outbox/{bot}/head"))
            .await
            .expect("read outbox head");
        owner
            .bot
            .storage
            .batch(vec![
                Mutation {
                    key: format!("outbox/{bot}/head"),
                    expected_revision: head_record.map(|r| r.revision),
                    data: Data::Present(json!({ "through": 2 })),
                },
                Mutation {
                    key: format!("outbox/{bot}/message/{:020}", 1u64),
                    expected_revision: None,
                    data: Data::Present(
                        serde_json::to_value(BotMessage {
                            discovery: None,
                            sequence: 1,
                            message_id: "m-other".into(),
                            index: 0,
                            text: "other turn".into(),
                            attachments: Vec::new(),
                            choices: None,
                            at: 1_000,
                            turn_id: Some("other-turn".into()),
                        })
                        .expect("bot message 1"),
                    ),
                },
                Mutation {
                    key: format!("outbox/{bot}/message/{:020}", 2u64),
                    expected_revision: None,
                    data: Data::Present(
                        serde_json::to_value(BotMessage {
                            discovery: None,
                            sequence: 2,
                            message_id: "m-later".into(),
                            index: 0,
                            text: "later reply".into(),
                            attachments: Vec::new(),
                            choices: None,
                            at: 1_001,
                            turn_id: Some(later_turn_id),
                        })
                        .expect("bot message 2"),
                    ),
                },
            ])
            .await
            .expect("seed bot outbox messages");

        // Deterministically simulate concurrent completion of seq_later right after chunk 1
        // advances outbox_cursor to 1, so chunk 2's channel_outbox_enqueue returns Ok(false)
        // and dispatch_submitted_inbox(&mut seq_later) genuinely takes the DispatchOutcome::Idle branch!
        let config_db = rusqlite::Connection::open(
            h._dir.path().join("root").join("configuration-rust.sqlite"),
        )
        .expect("open configuration-rust.sqlite");
        config_db
            .execute_batch(&format!(
                "CREATE TRIGGER test_settle_later_for_idle_branch
                 AFTER UPDATE OF outbox_cursor ON channel_inbox
                 WHEN NEW.sequence = {seq_later} AND NEW.outbox_cursor = 1
                 BEGIN
                     UPDATE channel_inbox SET status = 'completed' WHERE sequence = NEW.sequence;
                 END;"
            ))
            .expect("install trigger");

        let outcome = owner
            .dispatch_pending_once(&account, seq_later, &CancellationToken::new())
            .await
            .expect("dispatch_pending_once");

        let (later_status, later_cursor): (String, i64) = config_db
            .query_row(
                "SELECT status, outbox_cursor FROM channel_inbox WHERE sequence = ?1",
                rusqlite::params![seq_later],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .expect("query seq_later status");
        config_db
            .execute("DROP TRIGGER test_settle_later_for_idle_branch", [])
            .expect("drop trigger");
        drop(config_db);

        assert_eq!(later_status, "completed");
        assert_eq!(later_cursor, 1);
        assert_eq!(
            outcome,
            DispatchOutcome::Waiting,
            "DispatchOutcome::Idle from later_dispatched must not mask head_outcome == DispatchOutcome::Waiting"
        );

        drop(gate);
        script.release.notify_one();
        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn collect_channel_prompts_does_not_leak_settled_private_turn_to_other_paired_recipient()
    {
        use maka_agent_facts::interaction::QuestionOption;

        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new(&mock).await;
        let (host, services, owner) = h.open_host_with_owner().await;
        let bot = open_bot(&services).await;

        // Same channel account with two paired recipients: Alice (private active turn) and Bob
        // (proactive notifications enabled + reply_target populated).
        let (ch, generation) = h.add_account().await;
        h.pair(ch, "alice", PairingDecision::Approved, Some(false))
            .await;
        h.pair(ch, "bob", PairingDecision::Approved, Some(true))
            .await;
        let seq_bob_seed = h
            .accepted(ch, generation, "bob", "hello", "tok-bob-1")
            .await;
        let bob_seed_items = h.wait_completed(ch, generation, &[seq_bob_seed]).await;
        for item in &bob_seed_items {
            h.ack(ch, generation, item.id, None).await;
        }
        h.ack_feedback(ch, generation, seq_bob_seed).await;

        let accounts = h
            .config
            .channel_worker_accounts(
                h.deployment,
                None,
                None,
                Some(owner.data_source.namespace.clone()),
            )
            .await
            .expect("worker accounts");
        let account = accounts
            .into_iter()
            .find(|a| a.id == ch && a.generation == generation)
            .expect("account");

        // Start Alice's private live turn on Bot (held mid-turn by mock script).
        let alice_msg = h.post(&services, &bot, "inflight", "queue").await;
        script.wait_held(1).await;
        let gate = owner.producer_gate.lock().await;
        let seq_alice = h
            .accepted(ch, generation, "alice", "private payroll", "tok-alice-1")
            .await;
        assert!(
            h.config
                .channel_inbox_prepare(h.deployment, ch, generation, seq_alice, bot.clone(), 0)
                .await
                .expect("prepare alice")
        );
        assert!(
            h.config
                .channel_inbox_submitted(
                    h.deployment,
                    ch,
                    generation,
                    seq_alice,
                    bot.clone(),
                    alice_msg.clone(),
                    0,
                )
                .await
                .expect("submit alice")
        );

        let alice_run = owner
            .durable
            .latest_run(bot.clone())
            .await
            .expect("latest_run")
            .expect("alice run exists");
        let claim = owner
            .durable
            .claim(alice_run)
            .await
            .expect("claim alice run");
        let private_prompt_text = "Approve Alice's confidential payroll transfer?";
        let mut established = false;
        for _ in 0..4 {
            let view = owner
                .durable
                .frontier(alice_run)
                .await
                .expect("alice frontier");
            match owner
                .durable
                .interactions()
                .establish(
                    &claim,
                    (&view).into(),
                    InteractionRecord {
                        execution: maka_agent_facts::durable::ExecutionIdentity {
                            session_id: bot.clone(),
                            turn_id: view.spec.turn_id.clone(),
                            run_id: alice_run,
                        },
                        request_id: "req_alice_private".into(),
                        created_at: 500,
                        request: InteractionRequest::Question {
                            tool_use_id: "tool_alice_private".into(),
                            questions: vec![InteractionQuestion {
                                question: private_prompt_text.into(),
                                options: vec![
                                    QuestionOption {
                                        label: "Approve".into(),
                                        description: None,
                                    },
                                    QuestionOption {
                                        label: "Reject".into(),
                                        description: None,
                                    },
                                ],
                            }],
                        },
                        outcome: None,
                    },
                    None,
                    vec![],
                )
                .await
            {
                Ok(_) => {
                    established = true;
                    break;
                }
                Err(error)
                    if matches!(
                        error.underlying(),
                        maka_event_log::StoreError::RevisionConflict { .. }
                    ) =>
                {
                    continue;
                }
                Err(error) => panic!("establish Alice private question: {error:?}"),
            }
        }
        assert!(established, "expected Alice private question to establish");
        drop(claim);

        // While Alice's turn is live, collect_channel_prompts routes strictly to Alice, never Bob.
        let live_prompts = owner
            .collect_channel_prompts(&account)
            .await
            .expect("collect live prompts");
        assert_eq!(live_prompts.assigned.len(), 1);
        let dedup = &live_prompts.assigned[0].prompt.dedup_key;
        assert_eq!(
            live_prompts.targets_by_dedup_key[dedup],
            BTreeSet::from([("conv-alice".to_owned(), "user-alice".to_owned())]),
            "Alice's live active-turn prompt must route exclusively to Alice"
        );

        // Desktop answers Alice's question and terminates Alice's run while seq_alice is still
        // dispatched in channel_inbox.
        owner
            .durable
            .interactions()
            .commit_outcome(
                &bot,
                "req_alice_private",
                InteractionOutcome::QuestionAnswer {
                    answers: vec![Some("Approve".into())],
                    committed_at: 501,
                },
            )
            .await
            .expect("answer Alice question on desktop");
        // Release the held model response and wait until Alice's Bot run reaches a terminal
        // state while producer_gate keeps seq_alice dispatched in channel_inbox.
        script.release.notify_one();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if owner
                    .durable
                    .frontier(alice_run)
                    .await
                    .expect("alice frontier")
                    .terminal
                    .is_some()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("alice run must reach terminal state");

        let mut tracker = InteractiveTracker::default();
        let sync_outcome = owner
            .sync_pending_interactions(&account, &mut tracker)
            .await
            .expect("sync after Alice settlement");
        assert_eq!(sync_outcome, DispatchOutcome::Idle);

        let (items, _) = h.pull(ch, generation).await;
        assert!(
            !items.iter().any(|item| item.sender_id == "user-bob"
                || item.text.contains(private_prompt_text)),
            "Bob's outbox must never receive Alice's settled private prompt: {items:?}"
        );

        drop(gate);
        script.release.notify_one();
        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn channel_supervisor_backoff_cools_down_panicking_worker_and_clears_on_config_change() {
        let account_id = Uuid::new_v4();
        let make_account = |generation: u64| WorkerAccount {
            id: account_id,
            revision: generation,
            generation,
            installation_id: serde_json::from_value(json!([Uuid::new_v4()])).expect("instance id"),
            provider_package: TEST_PROVIDER.into(),
            channel_kind: "telegram".into(),
            config: json!({}),
            credential_configured: true,
            status: "connected".into(),
            status_detail: None,
            updated_at: 1_000,
        };

        let notify = Arc::new(tokio::sync::Notify::new());
        let exited = Arc::new(AtomicBool::new(false));
        let guard = WorkerExitGuard {
            exited: exited.clone(),
            notify: notify.clone(),
        };
        let worker = RunningWorker {
            generation: 1,
            stop: CancellationToken::new(),
            exited,
            task: tokio::spawn(async move {
                let _guard = guard;
                panic!("simulated corrupt channel state panic");
            }),
        };

        notify.notified().await;
        assert!(worker.is_exited());
        assert!(
            worker.task.await.is_err(),
            "panicking worker must yield Err"
        );

        let mut backoff = SupervisorBackoff::default();
        let t0 = Instant::now();
        backoff.record_panic(account_id, 1, t0);
        let active_gen1 = vec![make_account(1)];

        // Immediately and mid-cooldown: must stay cooling down (no tight-loop respawn).
        backoff.prune(&active_gen1, t0 + Duration::from_secs(1));
        assert!(backoff.is_cooling_down(&account_id));
        let remaining = backoff
            .next_delay(t0 + Duration::from_secs(1))
            .expect("remaining cooldown delay");
        assert!(
            remaining >= Duration::from_secs(3) && remaining <= BRIDGE_FALLBACK_POLL,
            "expected ~4s remaining backoff, got {remaining:?}"
        );

        // Once BRIDGE_FALLBACK_POLL has elapsed: cooldown expires and respawn is allowed.
        backoff.prune(&active_gen1, t0 + BRIDGE_FALLBACK_POLL);
        assert!(!backoff.is_cooling_down(&account_id));
        assert_eq!(backoff.next_delay(t0 + BRIDGE_FALLBACK_POLL), None);

        // Generation update or account removal clears backoff immediately without waiting 5s.
        backoff.record_panic(account_id, 1, t0);
        backoff.prune(&[make_account(2)], t0 + Duration::from_millis(10));
        assert!(
            !backoff.is_cooling_down(&account_id),
            "generation bump must clear stale panic backoff immediately"
        );

        backoff.record_panic(account_id, 2, t0);
        backoff.prune(&[], t0 + Duration::from_millis(10));
        assert!(
            !backoff.is_cooling_down(&account_id),
            "removing account must prune its panic backoff entry"
        );
    }

    #[tokio::test]
    async fn real_owner_bot_action_queue_full_lifecycle_and_transient_injection() {
        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new(&mock).await;
        let (host, services) = h.open_host().await;
        let bot = open_bot(&services).await;

        let s1 = gateway_mutate(
            &services,
            "send",
            json!({ "sessionId": bot, "message": "send single option action", "backend": h.backend }),
        )
        .await;
        wait_bot_outbox_past(&services, &bot, 0).await;
        wait_bot_run_completed(&services, &bot, s1["messageId"].as_str().unwrap()).await;

        let outbox1 = gateway_query(
            &services,
            "botOutbox",
            json!({ "sessionId": bot, "after": 0, "limit": 10 }),
        )
        .await;
        assert_eq!(outbox1["through"], 1);
        assert_eq!(outbox1["openChoices"].as_array().unwrap().len(), 1);
        assert_eq!(outbox1["openChoices"][0]["sequence"], 1);
        assert_eq!(outbox1["openChoices"][0]["choices"]["id"], "manual_dns");
        assert_eq!(
            outbox1["openChoices"][0]["choices"]["options"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        {
            let reqs = script.recorded_requests.lock().unwrap();
            let tools = script.recorded_tools.lock().unwrap();
            assert!(
                tools[0].iter().any(|name| name == "ChoiceStatus"),
                "Bot must hold ChoiceStatus: {:?}",
                tools[0]
            );
            assert!(
                !reqs[0]
                    .iter()
                    .any(|(_, t)| t.contains(crate::owner::bot::OPEN_CHOICES_TRANSIENT_PREFIX)),
                "empty openChoices must inject 0 tokens: {:?}",
                reqs[0]
            );
        }

        let req_count_before_s2 = script.recorded_requests.lock().unwrap().len();
        let s2 = gateway_mutate(
            &services,
            "send",
            json!({ "sessionId": bot, "message": "upsert manual dns silent", "backend": h.backend }),
        )
        .await;
        wait_bot_run_completed(&services, &bot, s2["messageId"].as_str().unwrap()).await;

        {
            let reqs = script.recorded_requests.lock().unwrap();
            let turn2_init = &reqs[req_count_before_s2];
            let last_msg = turn2_init.last().expect("turn 2 last message");
            assert_eq!(last_msg.0, NormalizedRole::User);
            assert!(
                last_msg
                    .1
                    .contains(crate::owner::bot::OPEN_CHOICES_TRANSIENT_PREFIX)
                    && last_msg.1.contains("id=manual_dns seq=1 rev=0"),
                "expected transient open choice injection at tail: {last_msg:?}"
            );
        }

        let outbox2 = gateway_query(
            &services,
            "botOutbox",
            json!({ "sessionId": bot, "after": 0, "limit": 10 }),
        )
        .await;
        assert_eq!(outbox2["through"], 1);
        assert_eq!(outbox2["openChoices"].as_array().unwrap().len(), 1);
        assert_eq!(
            outbox2["openChoices"][0]["choices"]["prompt"],
            "Point DNS A record to 10.0.0.9"
        );
        assert_eq!(outbox2["openChoices"][0]["choices"]["revision"], 1);
        assert!(
            outbox2["openChoices"][0]["choices"]["updatedAt"]
                .as_u64()
                .is_some()
        );
        assert_eq!(outbox2["choiceUpdates"].as_array().unwrap().len(), 1);

        let req_count_before_s3 = script.recorded_requests.lock().unwrap().len();
        let s3 = gateway_mutate(
            &services,
            "send",
            json!({ "sessionId": bot, "message": "upsert manual dns with note", "backend": h.backend }),
        )
        .await;
        wait_bot_outbox_past(&services, &bot, 1).await;
        wait_bot_run_completed(&services, &bot, s3["messageId"].as_str().unwrap()).await;

        {
            let reqs = script.recorded_requests.lock().unwrap();
            let turn3_init = &reqs[req_count_before_s3];
            let transient_count = turn3_init
                .iter()
                .filter(|(_, t)| t.contains(crate::owner::bot::OPEN_CHOICES_TRANSIENT_PREFIX))
                .count();
            assert_eq!(
                transient_count, 1,
                "only current turn tail may contain transient open choices (no prefix pollution): {turn3_init:?}"
            );
            assert!(
                turn3_init.last().unwrap().1.contains("rev=1"),
                "tail must reflect rev=1: {:?}",
                turn3_init.last()
            );
        }

        let outbox3 = gateway_query(
            &services,
            "botOutbox",
            json!({ "sessionId": bot, "after": 0, "limit": 10 }),
        )
        .await;
        assert_eq!(outbox3["through"], 2);
        assert_eq!(outbox3["openChoices"].as_array().unwrap().len(), 1);
        assert_eq!(outbox3["messages"][0]["choices"]["revision"], 2);
        assert_eq!(
            outbox3["messages"][0]["choices"]["prompt"],
            "Point DNS A record to 10.0.0.10"
        );
        assert_eq!(
            outbox3["messages"][1]["text"],
            "IP changed again after LB redeploy."
        );
        assert!(outbox3["messages"][1]["choices"].is_null());

        let s4 = gateway_mutate(
            &services,
            "send",
            json!({ "sessionId": bot, "message": "choice status update dns", "backend": h.backend }),
        )
        .await;
        wait_bot_run_completed(&services, &bot, s4["messageId"].as_str().unwrap()).await;

        let outbox4 = gateway_query(
            &services,
            "botOutbox",
            json!({ "sessionId": bot, "after": 0, "limit": 10 }),
        )
        .await;
        assert_eq!(outbox4["through"], 2);
        assert_eq!(outbox4["openChoices"][0]["choices"]["revision"], 3);
        assert_eq!(
            outbox4["openChoices"][0]["choices"]["prompt"],
            "Point DNS A record to 10.0.0.11"
        );

        // Verify transient open-choices tail NEVER polluted ChatWirePrefix cache:
        // Turn 2/3/4 each ran Initial (with transient tail) -> ToolContinuation (no tail)
        // and MUST hit wire_prefix reuse without misses.
        let prefix_stats =
            crate::owner::driver_model::replay_cache::take_session_prefix_stats(&bot);
        assert!(
            prefix_stats.wire_hits >= 1 && prefix_stats.wire_misses == 0,
            "transient open_choices tail must not cause wire_prefix misses: {prefix_stats:?}"
        );

        // Stale expectedRevision on respondBotChoice and dismissBotChoice returns stale_revision
        // with latest card without mutating state or waking Bot.
        let calls_before_stale = script.calls.load(Ordering::SeqCst);
        let stale_resp = gateway_mutate(
            &services,
            "respondBotChoice",
            json!({
                "sessionId": bot,
                "sequence": 1,
                "choiceId": "manual_dns",
                "selectedOptionIds": ["done"],
                "expectedRevision": 1
            }),
        )
        .await;
        assert_eq!(stale_resp["kind"], "stale_revision", "{stale_resp}");
        assert_eq!(stale_resp["current"]["revision"], 3);

        let stale_dismiss = gateway_mutate(
            &services,
            "dismissBotChoice",
            json!({
                "sessionId": bot,
                "sequence": 1,
                "choiceId": "manual_dns",
                "expectedRevision": 2
            }),
        )
        .await;
        assert_eq!(stale_dismiss["kind"], "stale_revision", "{stale_dismiss}");
        assert_eq!(stale_dismiss["current"]["revision"], 3);
        assert_eq!(
            script.calls.load(Ordering::SeqCst),
            calls_before_stale,
            "stale_revision rejections must not wake Bot"
        );

        let s5 = gateway_mutate(
            &services,
            "send",
            json!({ "sessionId": bot, "message": "choice status dismiss dns", "backend": h.backend }),
        )
        .await;
        wait_bot_run_completed(&services, &bot, s5["messageId"].as_str().unwrap()).await;

        let outbox5 = gateway_query(
            &services,
            "botOutbox",
            json!({ "sessionId": bot, "after": 0, "limit": 10 }),
        )
        .await;
        assert_eq!(outbox5["through"], 2);
        assert!(
            outbox5["openChoices"].as_array().is_none_or(Vec::is_empty),
            "{outbox5}"
        );
        assert_eq!(outbox5["messages"][0]["choices"]["dismissed"]["by"], "bot");
        assert_eq!(
            outbox5["messages"][0]["choices"]["dismissed"]["reason"],
            "DNS propagated automatically"
        );

        let req_count_before_s6 = script.recorded_requests.lock().unwrap().len();
        let s6 = gateway_mutate(
            &services,
            "send",
            json!({ "sessionId": bot, "message": "check quiet open queue", "backend": h.backend }),
        )
        .await;
        wait_bot_run_completed(&services, &bot, s6["messageId"].as_str().unwrap()).await;
        {
            let reqs = script.recorded_requests.lock().unwrap();
            assert!(
                !reqs[req_count_before_s6]
                    .iter()
                    .any(|(_, t)| t.contains(crate::owner::bot::OPEN_CHOICES_TRANSIENT_PREFIX)),
                "empty queue must inject 0 transient notes: {:?}",
                reqs[req_count_before_s6]
            );
        }

        let s7 = gateway_mutate(
            &services,
            "send",
            json!({ "sessionId": bot, "message": "send inline choice single", "backend": h.backend }),
        )
        .await;
        wait_bot_outbox_past(&services, &bot, 2).await;
        wait_bot_run_completed(&services, &bot, s7["messageId"].as_str().unwrap()).await;

        let calls_before_dismiss = script.calls.load(Ordering::SeqCst);
        let d_req = json!({
            "sessionId": bot,
            "sequence": 3,
            "choiceId": "D3",
            "reason": "Handled manually",
        });
        let (da, db) = tokio::join!(
            gateway_mutate(&services, "dismissBotChoice", d_req.clone()),
            gateway_mutate(&services, "dismissBotChoice", d_req),
        );
        let kinds = [da["kind"].as_str().unwrap(), db["kind"].as_str().unwrap()];
        assert_eq!(
            kinds.iter().filter(|&&k| k == "dismissed").count(),
            1,
            "exactly one concurrent dismiss must win: da={da} db={db}"
        );
        assert_eq!(
            kinds.iter().filter(|&&k| k == "already_resolved").count(),
            1,
            "loser must see already_resolved: da={da} db={db}"
        );

        let respond_after_dismiss = gateway_mutate(
            &services,
            "respondBotChoice",
            json!({
                "sessionId": bot,
                "sequence": 3,
                "choiceId": "D3",
                "selectedOptionIds": ["canary"],
            }),
        )
        .await;
        assert_eq!(
            respond_after_dismiss["kind"], "dismissed",
            "{respond_after_dismiss}"
        );
        assert_eq!(respond_after_dismiss["dismissed"]["by"], "user");
        assert_eq!(
            script.calls.load(Ordering::SeqCst),
            calls_before_dismiss,
            "user dismissBotChoice must not wake the Bot or consume tokens"
        );

        let outbox_final = gateway_query(
            &services,
            "botOutbox",
            json!({ "sessionId": bot, "after": 0, "limit": 0 }),
        )
        .await;
        assert!(
            outbox_final["openChoices"]
                .as_array()
                .is_none_or(Vec::is_empty),
            "{outbox_final}"
        );

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_channel_im_reply_to_dismissed_choice_reports_closed() {
        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new(&mock).await;
        let (host, services) = h.open_host().await;
        let bot = open_bot(&services).await;
        let (ch, generation) = h.add_account().await;
        h.pair(ch, "im_dismiss", PairingDecision::Approved, None)
            .await;

        let sent = gateway_mutate(
            &services,
            "send",
            json!({
                "sessionId": bot,
                "message": "send inline choice single",
                "backend": h.backend,
            }),
        )
        .await;
        wait_bot_outbox_past(&services, &bot, 0).await;
        wait_bot_run_completed(&services, &bot, sent["messageId"].as_str().unwrap()).await;

        let dismissed = gateway_mutate(
            &services,
            "dismissBotChoice",
            json!({
                "sessionId": bot,
                "sequence": 1,
                "choiceId": "D1",
                "reason": "Superseded by PR #42",
            }),
        )
        .await;
        assert_eq!(dismissed["kind"], "dismissed", "{dismissed}");

        let calls_before_im = script.calls.load(Ordering::SeqCst);

        let seq_valid = h
            .accepted(ch, generation, "im_dismiss", "D1 1", "tok-dis-1")
            .await;
        let items_valid = h.wait_completed(ch, generation, &[seq_valid]).await;
        assert_eq!(items_valid.len(), 1);
        assert!(
            items_valid[0]
                .text
                .contains("Decision D1 is closed (Superseded by PR #42)."),
            "{}",
            items_valid[0].text
        );
        h.ack(ch, generation, items_valid[0].id, None).await;
        h.ack_feedback(ch, generation, seq_valid).await;

        let seq_invalid = h
            .accepted(ch, generation, "im_dismiss", "D1 99", "tok-dis-2")
            .await;
        let items_invalid = h.wait_completed(ch, generation, &[seq_invalid]).await;
        assert_eq!(items_invalid.len(), 1);
        assert!(
            items_invalid[0]
                .text
                .contains("Decision D1 is closed (Superseded by PR #42)."),
            "{}",
            items_invalid[0].text
        );
        h.ack(ch, generation, items_invalid[0].id, None).await;
        h.ack_feedback(ch, generation, seq_invalid).await;

        assert_eq!(
            script.calls.load(Ordering::SeqCst),
            calls_before_im,
            "IM replies to dismissed cards must not wake the Bot"
        );

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_channel_im_reply_to_updated_choice_rejects_stale_index_and_refreshes() {
        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new(&mock).await;
        let (host, services) = h.open_host().await;
        let bot = open_bot(&services).await;
        let (ch, generation) = h.add_account().await;
        h.pair(ch, "im_rev", PairingDecision::Approved, None).await;

        // 1. Send D1 (rev 0: 1. Canary 10%, 2. Full rollout) to IM.
        let seq_init = h
            .accepted(
                ch,
                generation,
                "im_rev",
                "send inline choice single",
                "tok-r1",
            )
            .await;
        let init_items = h.wait_completed(ch, generation, &[seq_init]).await;
        assert_eq!(init_items.len(), 1);
        assert!(
            init_items[0].text.contains("1. Canary 10%"),
            "{}",
            init_items[0].text
        );
        h.ack(ch, generation, init_items[0].id, None).await;
        h.ack_feedback(ch, generation, seq_init).await;

        // 2. Bot silently updates D1 in place to rev 1 (reordering option 1 to Full rollout).
        let upd = gateway_mutate(
            &services,
            "send",
            json!({
                "sessionId": bot,
                "message": "reorder d1 options via choice status",
                "backend": h.backend,
            }),
        )
        .await;
        wait_bot_run_completed(&services, &bot, upd["messageId"].as_str().unwrap()).await;

        // 3. IM user replies with unversioned stale index `D1 1`: MUST NOT resolve silently!
        let calls_before_stale = script.calls.load(Ordering::SeqCst);
        let seq_stale = h.accepted(ch, generation, "im_rev", "D1 1", "tok-r2").await;
        let stale_items = h.wait_completed(ch, generation, &[seq_stale]).await;
        assert_eq!(stale_items.len(), 1);
        assert!(
            stale_items[0].text.contains("Decision D1 was updated")
                && stale_items[0].text.contains("1. Full rollout")
                && stale_items[0].text.contains("D1@r1 1"),
            "expected refreshed options notice with D1@r1 anchor: {}",
            stale_items[0].text
        );
        h.ack(ch, generation, stale_items[0].id, None).await;
        h.ack_feedback(ch, generation, seq_stale).await;

        // 3b. A second unversioned `D1 1` or wrong revision `D1@r2 1` is STILL rejected
        // (stateless revision anchor — no KV delivery guesswork window).
        let seq_stale_repeat = h
            .accepted(ch, generation, "im_rev", "D1 1", "tok-r2b")
            .await;
        let repeat_items = h.wait_completed(ch, generation, &[seq_stale_repeat]).await;
        assert_eq!(repeat_items.len(), 1);
        assert!(
            repeat_items[0].text.contains("Decision D1 was updated")
                && repeat_items[0].text.contains("D1@r1 1"),
            "{}",
            repeat_items[0].text
        );
        h.ack(ch, generation, repeat_items[0].id, None).await;
        h.ack_feedback(ch, generation, seq_stale_repeat).await;

        let seq_wrong_rev = h
            .accepted(ch, generation, "im_rev", "D1@r2 1", "tok-r2c")
            .await;
        let wrong_rev_items = h.wait_completed(ch, generation, &[seq_wrong_rev]).await;
        assert_eq!(wrong_rev_items.len(), 1);
        assert!(
            wrong_rev_items[0].text.contains("Decision D1 was updated")
                && wrong_rev_items[0].text.contains("D1@r1 1"),
            "{}",
            wrong_rev_items[0].text
        );
        h.ack(ch, generation, wrong_rev_items[0].id, None).await;
        h.ack_feedback(ch, generation, seq_wrong_rev).await;

        assert_eq!(
            script.calls.load(Ordering::SeqCst),
            calls_before_stale,
            "stale/mismatched IM replies must not wake Bot"
        );

        // Card is still open at rev 1.
        let mid = gateway_query(
            &services,
            "botOutbox",
            json!({ "sessionId": bot, "after": 0, "limit": 0 }),
        )
        .await;
        assert_eq!(mid["openChoices"].as_array().unwrap().len(), 1);

        // 3c. Bot updates D1 again to rev 2 and removes the `staging` option that existed in rev 1.
        // Replying `D1@r1 staging` MUST be intercepted as stale revision (not fall through as
        // NotAChoiceReply into ordinary chat or wake the Bot).
        let upd2 = gateway_mutate(
            &services,
            "send",
            json!({
                "sessionId": bot,
                "message": "remove staging from d1 via choice status",
                "backend": h.backend,
            }),
        )
        .await;
        wait_bot_run_completed(&services, &bot, upd2["messageId"].as_str().unwrap()).await;

        let calls_before_removed_opt = script.calls.load(Ordering::SeqCst);
        let seq_removed_opt = h
            .accepted(ch, generation, "im_rev", "D1@r1 staging", "tok-r2d")
            .await;
        let removed_opt_items = h.wait_completed(ch, generation, &[seq_removed_opt]).await;
        assert_eq!(removed_opt_items.len(), 1);
        assert!(
            removed_opt_items[0]
                .text
                .contains("Decision D1 was updated")
                && removed_opt_items[0].text.contains("D1@r2 1"),
            "removed-option stale @r1 reply must return updated rev 2 card: {}",
            removed_opt_items[0].text
        );
        h.ack(ch, generation, removed_opt_items[0].id, None).await;
        h.ack_feedback(ch, generation, seq_removed_opt).await;
        assert_eq!(
            script.calls.load(Ordering::SeqCst),
            calls_before_removed_opt,
            "stale D1@r1 staging reply must not wake Bot or leak to ordinary chat"
        );

        // 4. User replies with matching revision anchor `D1@r2 1` -> resolves as `full`.
        let seq_confirm = h
            .accepted(ch, generation, "im_rev", "D1@r2 1", "tok-r3")
            .await;
        let confirm_items = h.wait_completed(ch, generation, &[seq_confirm]).await;
        assert!(
            confirm_items
                .iter()
                .any(|item| item.text.contains("Full rollout (full)")),
            "confirmed D1@r2 reply must settle against rev 2: {confirm_items:?}"
        );
        for item in &confirm_items {
            h.ack(ch, generation, item.id, None).await;
        }
        h.ack_feedback(ch, generation, seq_confirm).await;

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_bot_action_queue_anthropic_projection_with_open_choices() {
        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new_anthropic(&mock).await;
        let (host, services) = h.open_host().await;
        let bot = open_bot(&services).await;

        // Turn 1: publish an open choice card over real Anthropic Messages wire protocol.
        let s1 = gateway_mutate(
            &services,
            "send",
            json!({ "sessionId": bot, "message": "send single option action", "backend": h.backend }),
        )
        .await;
        wait_bot_outbox_past(&services, &bot, 0).await;
        wait_bot_run_completed(&services, &bot, s1["messageId"].as_str().unwrap()).await;

        // Turn 2: non-empty open_choices injects ephemeral tail into real Anthropic request
        // projection (exercising AnthropicMetadata + Cursor without panicking) and still
        // preserves wire_prefix reuse across ToolContinuation.
        let req_count_before_s2 = script.recorded_requests.lock().unwrap().len();
        let s2 = gateway_mutate(
            &services,
            "send",
            json!({ "sessionId": bot, "message": "upsert manual dns silent", "backend": h.backend }),
        )
        .await;
        wait_bot_run_completed(&services, &bot, s2["messageId"].as_str().unwrap()).await;

        {
            let reqs = script.recorded_requests.lock().unwrap();
            assert!(reqs.len() > req_count_before_s2);
            let turn2_init = &reqs[req_count_before_s2];
            assert!(
                turn2_init.iter().any(|(_, t)| t
                    .contains(crate::owner::bot::OPEN_CHOICES_TRANSIENT_PREFIX)
                    && t.contains("id=manual_dns seq=1 rev=0")),
                "Anthropic request must include transient open_choices tail: {turn2_init:?}"
            );
        }

        let outbox = gateway_query(
            &services,
            "botOutbox",
            json!({ "sessionId": bot, "after": 0, "limit": 10 }),
        )
        .await;
        assert_eq!(outbox["openChoices"].as_array().unwrap().len(), 1);
        assert_eq!(outbox["openChoices"][0]["choices"]["revision"], 1);

        retire(&host).await;
        h.finish(mock).await;
    }
}
