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

mod continue_session;
mod interactive;
mod spec_fallback;

pub(in crate::owner) use self::continue_session::is_direct_message_target;
pub(in crate::owner) use self::interactive::is_desktop_only_settings_approval;

use self::continue_session::{
    ChannelRouteStore, execute_channel_command, extract_desktop_run_reply,
    format_bound_session_unavailable, load_continuable_session, parse_channel_command,
};
use self::interactive::{AddressablePrompt, AssignedPrompt, InteractiveTracker, ReplyDecision};
use super::{BakaOutboxRead, Owner};
use maka_agent_api::contract::{
    AttachmentRejection, AttachmentUploadResult, BakaMessage, BakaOpened, BakaRejection,
    InteractionRejection, InteractionResult, SendRejection, SendResult,
};
use maka_agent_facts::{
    configuration::ModelSelection,
    durable::{RunId, Terminal},
    executor::BackendPreference,
    interaction::{InteractionAnswer, InteractionRequest},
    language::{Language, LanguagePreference},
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

struct BakaChoiceReply<'a> {
    session_id: &'a str,
    sequence: u64,
    choice_id: &'a str,
    selected_option_ids: &'a [String],
    note: Option<&'a str>,
    inbox_operation_id: Uuid,
}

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
    Running {
        run: RunId,
        turn_id: String,
        terminal: Option<Terminal>,
    },
    Aborted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DispatchOutcome {
    Progressed,
    Waiting,
    Idle,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum BackendError {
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

fn baka_rejection_label(reason: BakaRejection) -> &'static str {
    match reason {
        BakaRejection::Disabled => "disabled",
        BakaRejection::CreationRejected => "creation_rejected",
        BakaRejection::NoWorkspace => "no_workspace",
    }
}

fn send_rejection_label(reason: SendRejection) -> &'static str {
    match reason {
        SendRejection::ModelUnavailable => "model_unavailable",
        SendRejection::WorkspaceUnavailable => "workspace_unavailable",
        SendRejection::McpTrustRequired => "mcp_trust_required",
        SendRejection::SkillsUnavailable => "skills_unavailable",
        SendRejection::TurnStopped => "turn_stopped",
        SendRejection::OriginalOperationUnsettled => "original_operation_unsettled",
    }
}

fn parse_baka_opened(value: Value) -> Result<String, BackendError> {
    match serde_json::from_value::<BakaOpened>(value) {
        Ok(BakaOpened::Opened { session_id, .. }) => Ok(session_id),
        Ok(BakaOpened::Rejected { reason }) => Err(BackendError::Terminal(format!(
            "channel_baka_rejected: {}",
            baka_rejection_label(reason)
        ))),
        Err(error) => Err(BackendError::Terminal(format!(
            "channel_baka_response_invalid: {error}"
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
        if !self.settings.baka {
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
        let mut baka_watch_changes = Some(self.store.subscribe_topic(CommitTopic::BakaWatches));
        let mut baka_changes = Some(self.baka_changes());
        let mut interaction_changes = self.durable.interactions().subscribe().ok();
        let mut interactive_tracker = InteractiveTracker::default();
        let route_store = ChannelRouteStore::new(self.store.clone(), self.prefix.clone());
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
            if let Some(rx) = baka_watch_changes.as_mut() {
                rx.borrow_and_update();
            }
            if let Some(rx) = baka_changes.as_mut() {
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
                .dispatch_interactive_replies(
                    &account,
                    &route_store,
                    &stop,
                    &mut interactive_tracker,
                )
                .await;
            // Drain all queued interactive replies and never dispatch a queued inbox item
            // newer than what dispatch_interactive_replies inspected in this iteration.
            let (interactive_reply_outcome, inbound) = match interactive_reply {
                Ok((
                    outcome @ (DispatchOutcome::Waiting | DispatchOutcome::Idle),
                    max_inspected,
                )) => {
                    let command_outcome = self
                        .dispatch_channel_commands(&account, &route_store, max_inspected, &stop)
                        .await;
                    let inbound = match command_outcome {
                        Ok(DispatchOutcome::Progressed) => Ok(DispatchOutcome::Progressed),
                        Ok(DispatchOutcome::Idle | DispatchOutcome::Waiting) => {
                            self.dispatch_pending_once(&account, &route_store, max_inspected, &stop)
                                .await
                        }
                        Err(error) => Err(error),
                    };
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
                || baka_watch_changes.is_none()
                || baka_changes.is_none()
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
                alive = wait_root_change(baka_watch_changes.as_mut()) => {
                    if !alive {
                        baka_watch_changes = None;
                    }
                }
                alive = wait_watch(baka_changes.as_mut()) => {
                    if !alive {
                        baka_changes = None;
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
        self.native_mutation(method, input, operation, Attachments::new(), stop, None)
            .await
    }

    pub(super) async fn native_mutation(
        &self,
        method: &str,
        input: Value,
        operation: Uuid,
        attachments: Attachments,
        stop: &CancellationToken,
        room: Option<super::joined_rooms::Ingress>,
    ) -> Result<Value, BackendError> {
        let target = ServiceTarget::Export {
            name: maka_agent_api::EXPORT.into(),
        };
        let services = self
            .services
            .select_method(&target, method)
            .map_err(BackendError::Transient)?;
        let recovery = if room.is_some() {
            json!({"room":true})
        } else {
            json!({"channel":true})
        };
        let request = match room {
            Some(room) => {
                services.request_with_context(Identity::Native, stop.child_token(), Arc::new(room))
            }
            None => services.request(Identity::Native, stop.child_token()),
        }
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
                    recovery,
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

    async fn channel_open_baka(
        &self,
        operation: Uuid,
        stop: &CancellationToken,
    ) -> Result<String, BackendError> {
        let opened = self
            .channel_mutation("openBaka", json!({}), operation, stop)
            .await?;
        parse_baka_opened(opened)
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
                .native_mutation(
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
                    None,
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
        chunk: &BakaMessage,
    ) -> Result<Option<(String, Vec<ChannelAttachmentRef>)>, String> {
        // These publications are authorized only for the original in-app Baka chat.
        if chunk.worker_result.is_some() {
            return Ok(Some((String::new(), vec![])));
        }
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
        let channel_text = spec_fallback::format_channel_text(&chunk.text);
        let explicit_language = if chunk.choices.is_some() {
            self.explicit_channel_language().await
        } else {
            None
        };
        let body = super::baka::combine_baka_message_text_and_choices(
            chunk.sequence,
            &channel_text,
            chunk.choices.as_ref(),
            explicit_language,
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
                    run,
                    turn_id: view.spec.turn_id,
                    terminal: view.terminal,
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

    async fn dispatch_channel_commands(
        &self,
        account: &WorkerAccount,
        route_store: &ChannelRouteStore,
        max_inspected_sequence: i64,
        stop: &CancellationToken,
    ) -> Result<DispatchOutcome, String> {
        let deployment = self.data_source.deployment;
        let queued = self
            .configuration
            .channel_queued_inbox(deployment, account.id, account.generation, 0, 64)
            .await
            .map_err(|error| error.to_string())?;
        let mut blocked_senders: HashSet<(String, String)> = HashSet::new();
        for pending in queued {
            if pending.sequence > max_inspected_sequence {
                break;
            }
            let sender_key = (pending.conversation_id.clone(), pending.sender_id.clone());
            if pending.session_id.is_some() {
                continue;
            }
            if !pending.attachments.is_empty() {
                blocked_senders.insert(sender_key);
                continue;
            }
            let Some(command) = parse_channel_command(&pending.text) else {
                blocked_senders.insert(sender_key);
                continue;
            };
            if blocked_senders.contains(&sender_key) {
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
                    .await;
            }
            let language = self.channel_language().await;
            let reply_text = execute_channel_command(
                self,
                route_store,
                account,
                &pending,
                command,
                language,
                stop,
            )
            .await?;
            return self
                .complete_interactive_inbox(account, &pending, reply_text)
                .await;
        }
        Ok(DispatchOutcome::Idle)
    }

    async fn dispatch_pending_once(
        &self,
        account: &WorkerAccount,
        route_store: &ChannelRouteStore,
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
            // yield so the next iteration inspects it before sending to MakaBaka.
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
            let routed_desktop = if is_direct_message_target(
                &account.channel_kind,
                &pending.conversation_id,
                &pending.sender_id,
                &pending.reply_target,
            ) {
                let (revision, mut state) = route_store
                    .load(account.id, &pending.conversation_id, &pending.sender_id)
                    .await?;
                if let Some(target_id) = state.target_session_id.clone() {
                    if load_continuable_session(self, &target_id).await?.is_some() {
                        Some(target_id)
                    } else {
                        state.target_session_id = None;
                        route_store
                            .save(
                                account.id,
                                &pending.conversation_id,
                                &pending.sender_id,
                                revision,
                                &state,
                            )
                            .await?;
                        let language = self.channel_language().await;
                        return self
                            .complete_interactive_inbox(
                                account,
                                &pending,
                                format_bound_session_unavailable(language),
                            )
                            .await;
                    }
                } else {
                    None
                }
            } else {
                None
            };

            let (session, initial_cursor) = if let Some(desktop_session) = routed_desktop {
                (desktop_session, 0u64)
            } else {
                let mut open_op = *pending.operation_id.as_bytes();
                open_op[0] ^= 0x80;
                let session = match self
                    .channel_open_baka(Uuid::from_bytes(open_op), stop)
                    .await
                {
                    Ok(session) => session,
                    Err(BackendError::Terminal(reason)) => {
                        return self
                            .fail_channel_inbox(
                                account,
                                &pending,
                                InboxFinalStatus::Failed,
                                &reason,
                            )
                            .await;
                    }
                    Err(BackendError::Transient(reason)) => return Err(reason),
                };
                let head = self
                    .baka_outbox(&BakaOutboxRead {
                        call_id: None,
                        session_id: Some(session.clone()),
                        after: 0,
                        before: None,
                        tail: false,
                        limit: 0,
                    })
                    .await?;
                (session, head.through)
            };

            if !self
                .configuration
                .channel_inbox_prepare(
                    deployment,
                    account.id,
                    account.generation,
                    pending.sequence,
                    session.clone(),
                    initial_cursor,
                )
                .await
                .map_err(|error| error.to_string())?
            {
                return Ok(DispatchOutcome::Idle);
            }
            pending.session_id = Some(session);
            pending.outbox_cursor = initial_cursor;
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
        // guarantees per-(recipient, session, baka_outbox_sequence) delivery-fact idempotency.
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
        let (run, turn_id, terminal_state) =
            match self.channel_turn_state(session, message_id).await? {
                TurnState::Pending => return Ok(DispatchOutcome::Waiting),
                TurnState::Running {
                    run,
                    turn_id,
                    terminal,
                } => (run, turn_id, terminal),
                TurnState::Aborted => {
                    return self
                        .fail_channel_inbox(
                            account,
                            pending,
                            InboxFinalStatus::Failed,
                            "baka_turn_aborted",
                        )
                        .await;
                }
            };
        let terminal = terminal_state.is_some();
        self.baka.load().await.map_err(|error| error.to_string())?;
        if !self.baka.is_or_was(session).await? {
            let Some(settled) = terminal_state else {
                return Ok(DispatchOutcome::Waiting);
            };
            // channel_outbox_enqueue deduplicates submitted turns by
            // (account, conversation, sender, session, baka_outbox_sequence); using the
            // monotonic inbox sequence keeps retries idempotent across turns on the same session.
            let reply_seq = u64::try_from(pending.sequence).unwrap_or(1).max(1);
            if pending.outbox_cursor < reply_seq {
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
                let language = self.channel_language().await;
                let reply_text =
                    extract_desktop_run_reply(self, session, run, settled, language).await?;
                let enqueued = self
                    .configuration
                    .channel_outbox_enqueue(
                        deployment,
                        account.id,
                        account.generation,
                        pending.sequence,
                        reply_seq,
                        reply_text,
                        Vec::new(),
                    )
                    .await
                    .map_err(|error| error.to_string())?;
                if !enqueued {
                    return Ok(DispatchOutcome::Idle);
                }
                pending.outbox_cursor = reply_seq;
            }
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
        let outbox = self
            .baka_outbox(&BakaOutboxRead {
                call_id: None,
                session_id: Some(session.clone()),
                after: pending.outbox_cursor,
                before: None,
                tail: false,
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
        self.baka.load().await.map_err(|error| error.to_string())?;
        let Some(baka_session) = self.baka.session() else {
            return Ok(DispatchOutcome::Idle);
        };
        let deployment = self.data_source.deployment;
        let Some(targets) = self
            .configuration
            .channel_proactive_targets(
                deployment,
                account.id,
                account.generation,
                baka_session.clone(),
            )
            .await
            .map_err(|error| error.to_string())?
        else {
            return Ok(DispatchOutcome::Idle);
        };
        let min_cursor = if targets.unanchored > 0 {
            let head = self
                .baka_outbox(&BakaOutboxRead {
                    call_id: None,
                    session_id: Some(baka_session.clone()),
                    after: 0,
                    before: None,
                    tail: false,
                    limit: 0,
                })
                .await?;
            let Some(cursor) = self
                .configuration
                .channel_proactive_anchor(
                    deployment,
                    account.id,
                    account.generation,
                    baka_session.clone(),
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
            .baka_outbox(&BakaOutboxRead {
                call_id: None,
                session_id: Some(baka_session.clone()),
                after: min_cursor,
                before: None,
                tail: false,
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
                        .baka
                        .is_proactive_call(&baka_session, &chunk.message_id)
                        .await?;
                    last_call = Some((chunk.message_id.as_str(), flag));
                    flag
                };
            if !proactive {
                skipped_through = Some(chunk.sequence);
                continue;
            }
            let Some((text, staged_attachments)) = self
                .prepare_channel_outbound(account, &baka_session, chunk)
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
                    baka_session.clone(),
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
                    baka_session,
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

    async fn explicit_channel_language(&self) -> Option<Language> {
        let preference = match self.configuration.runtime_policy().await {
            Ok(snapshot) => snapshot
                .policy
                .language
                .unwrap_or_else(|| self.configured_locale.clone()),
            Err(_) => self.configured_locale.clone(),
        };
        match preference {
            LanguagePreference::Tag(tag) => Some(Language::from(tag.to_builtin())),
            LanguagePreference::Auto => None,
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
                            terminal: None,
                            ..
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
        self.baka.load().await.map_err(|error| error.to_string())?;

        let baka_session = self.baka.session();
        let active_session = active_turn
            .as_ref()
            .map(|active| active.session_id.as_str());
        let mut candidate_workers = BTreeSet::new();
        if baka_session.is_some() {
            for record in &pending_records {
                let session_id = record.execution.session_id.as_str();
                if baka_session.as_deref() != Some(session_id) && active_session != Some(session_id)
                {
                    candidate_workers.insert(record.execution.session_id.clone());
                }
            }
        }
        let mut worker_titles: HashMap<String, Option<String>> = HashMap::new();
        if !candidate_workers.is_empty() {
            let mut watched_candidates = Vec::new();
            for worker in candidate_workers {
                if self
                    .baka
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
                    if !stored.archived {
                        let raw_title = stored.configuration.title;
                        let title = (!raw_title.trim().is_empty()).then_some(raw_title);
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
            let matches_active_turn = active_turn.as_ref().is_some_and(|active| {
                active.session_id == record.execution.session_id
                    && active.turn_id == record.execution.turn_id
            });
            let is_baka_session = baka_session.as_deref() == Some(session_id);
            let (is_worker, worker_title) = if is_baka_session || matches_active_turn {
                (false, None)
            } else if let Some(title) = worker_titles.get(session_id) {
                (true, title.clone())
            } else {
                continue;
            };
            if self.room_triggered(record.execution.run_id).await? {
                continue;
            }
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
                    .map_err(|error| error.to_string())?;
                if let Some(child) = &child_record
                    && (interactive::is_desktop_only_settings_approval(&child.request)
                        || self.room_triggered(child.execution.run_id).await?)
                {
                    continue;
                }
                child_summary = Some(interactive::summarize_child_approval(
                    child_record.as_ref(),
                    answer,
                ));
            }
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
            } else if baka_session.as_deref()
                == Some(item.prompt.record.execution.session_id.as_str())
                || worker_titles.contains_key(item.prompt.record.execution.session_id.as_str())
            {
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

    async fn channel_respond_baka_choice(
        &self,
        reply: BakaChoiceReply<'_>,
        stop: &CancellationToken,
    ) -> Result<crate::contract::BakaChoiceRespondResult, BackendError> {
        let BakaChoiceReply {
            session_id,
            sequence,
            choice_id,
            selected_option_ids,
            note,
            inbox_operation_id,
        } = reply;
        let mut payload = json!({
            "sessionId": session_id,
            "sequence": sequence,
            "choiceId": choice_id,
            "selectedOptionIds": selected_option_ids,
        });
        if let Some(note) = note {
            payload["note"] = json!(note);
        }
        // Reuse `pending.operation_id` directly so `channel_inbox_contains_operation`
        // returns true and the enqueued user decision message retains `from_channel = true`.
        let raw = self
            .channel_mutation("respondBakaChoice", payload, inbox_operation_id, stop)
            .await?;
        serde_json::from_value(raw).map_err(|error| {
            BackendError::Terminal(format!(
                "channel_respond_baka_choice_response_invalid: {error}"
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
        route_store: &ChannelRouteStore,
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
        let baka_session = if collected.assigned.is_empty() {
            None
        } else {
            self.baka.session()
        };
        let mut delivery_cache: HashMap<(String, String, String), Option<InteractionDelivery>> =
            HashMap::new();
        let mut route_target_cache: HashMap<(String, String), Option<String>> = HashMap::new();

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
                if pending.session_id.is_none() && parse_channel_command(&pending.text).is_some() {
                    continue;
                }
                let key = (pending.conversation_id.clone(), pending.sender_id.clone());
                let mut current_route_target: Option<&Option<String>> = None;
                let mut addressable = Vec::new();
                for item in &collected.assigned {
                    let targeted = collected
                        .targets_by_dedup_key
                        .get(&item.prompt.dedup_key)
                        .is_some_and(|targets| targets.contains(&key));
                    if !targeted {
                        continue;
                    }
                    let route_target = match current_route_target {
                        Some(target) => target,
                        None => {
                            if !route_target_cache.contains_key(&key) {
                                let loaded = if is_direct_message_target(
                                    &account.channel_kind,
                                    &pending.conversation_id,
                                    &pending.sender_id,
                                    &pending.reply_target,
                                ) {
                                    route_store
                                        .load(
                                            account.id,
                                            &pending.conversation_id,
                                            &pending.sender_id,
                                        )
                                        .await?
                                        .1
                                        .target_session_id
                                } else {
                                    None
                                };
                                route_target_cache.insert(key.clone(), loaded);
                            }
                            let target = route_target_cache
                                .get(&key)
                                .expect("route_target_cache inserted");
                            current_route_target = Some(target);
                            target
                        }
                    };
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
                    let matches_current_route = match route_target.as_deref() {
                        Some(bound_session) => {
                            item.prompt.record.execution.session_id == bound_session
                        }
                        None => {
                            baka_session.as_deref()
                                == Some(item.prompt.record.execution.session_id.as_str())
                                || item.prompt.worker_title.is_some()
                        }
                    };
                    let bare_reply_eligible = matches_current_route
                        && matches!(
                            delivery,
                            Some(InteractionDelivery::Delivered { delivered_at })
                                if pending.updated_at >= delivered_at
                                    && pending.updated_at >= item.prompt.record.created_at
                        );
                    addressable.push(AddressablePrompt {
                        assigned: item.clone(),
                        is_active_turn: matches_current_route
                            && collected.active_turn_keys.contains(&item.prompt.dedup_key),
                        bare_reply_eligible,
                    });
                }
                // Route explicit `D<sequence> ...` inline choice card replies through the
                // shared Host `respondBakaChoice` path ONLY when:
                // 1. It does not collide with an active interactive short ID;
                // 2. `D<sequence>` matches an actual existing choice card in Baka outbox;
                // 3. The body carries an explicit option token or `other <note>` subcommand
                //    (ordinary chat like "D3 怎么画柱状图" passes straight through to normal IM chat).
                if let Some(cmd) = super::baka::parse_baka_choice_im_command(&pending.text) {
                    let collides_active_interactive = addressable
                        .iter()
                        .any(|item| item.assigned.short_id == cmd.raw_prefix);
                    if !collides_active_interactive {
                        self.baka.load().await.map_err(|error| error.to_string())?;
                        let matched_card = match self.baka.session() {
                            Some(baka_session) => {
                                let _ = self
                                    .sweep_expired_baka_choices_for_session(&baka_session)
                                    .await?;
                                self.baka
                                    .outbox_message(&baka_session, cmd.sequence)
                                    .await?
                                    .and_then(|msg| msg.choices)
                                    .map(|prompt| (baka_session, prompt))
                            }
                            None => None,
                        };
                        if let Some((baka_session, prompt)) = matched_card {
                            let parsed =
                                super::baka::parse_baka_choice_im_selection(&prompt, &cmd.body);
                            if !matches!(
                                parsed,
                                super::baka::BakaChoiceImSelection::NotAChoiceReply
                            ) {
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
                                match parsed {
                                    super::baka::BakaChoiceImSelection::InvalidSyntax => {
                                        let explicit_language =
                                            self.explicit_channel_language().await;
                                        let reply_text = if let Some(existing) = &prompt.resolution
                                        {
                                            super::baka::format_baka_choice_im_already_resolved(
                                                cmd.sequence,
                                                &prompt,
                                                existing,
                                                explicit_language,
                                            )
                                        } else {
                                            super::baka::format_baka_choice_im_invalid(
                                                cmd.sequence,
                                                &prompt,
                                                explicit_language,
                                            )
                                        };
                                        return self
                                            .complete_interactive_inbox(
                                                account, &pending, reply_text,
                                            )
                                            .await
                                            .map(|outcome| (outcome, after_sequence));
                                    }
                                    super::baka::BakaChoiceImSelection::NotAChoiceReply => {}
                                    super::baka::BakaChoiceImSelection::Valid {
                                        selected_option_ids,
                                        note,
                                    } => {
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
                                                .baka_outbox(&BakaOutboxRead {
                                                    call_id: None,
                                                    session_id: Some(baka_session.clone()),
                                                    after: 0,
                                                    before: None,
                                                    tail: false,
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
                                                    baka_session.clone(),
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
                                            .channel_respond_baka_choice(
                                                BakaChoiceReply {
                                                    session_id: &baka_session,
                                                    sequence: cmd.sequence,
                                                    choice_id: &prompt.id,
                                                    selected_option_ids: &selected_option_ids,
                                                    note: note.as_deref(),
                                                    inbox_operation_id: pending.operation_id,
                                                },
                                                stop,
                                            )
                                            .await
                                        {
                                            Ok(
                                                crate::contract::BakaChoiceRespondResult::Resolved {
                                                    message_id,
                                                    ..
                                                },
                                            ) => {
                                                // Always hand `message_id` to the standard inbox tracking
                                                // path; `channel_outbox_enqueue` deduplicates by actual
                                                // delivery fact (recipient, session, baka_outbox_sequence)
                                                // regardless of inbox ordering or Steer-now promotion.
                                                let marked = self
                                                    .configuration
                                                    .channel_inbox_submitted(
                                                        deployment,
                                                        account.id,
                                                        account.generation,
                                                        pending.sequence,
                                                        baka_session,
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
                                                crate::contract::BakaChoiceRespondResult::AlreadyResolved {
                                                    resolution,
                                                    ..
                                                },
                                            ) => {
                                                let explicit_language =
                                                    self.explicit_channel_language().await;
                                                let reply_text =
                                                    super::baka::format_baka_choice_im_already_resolved(
                                                        cmd.sequence,
                                                        &prompt,
                                                        &resolution,
                                                        explicit_language,
                                                    );
                                                return self
                                                    .complete_interactive_inbox(
                                                        account, &pending, reply_text,
                                                    )
                                                    .await
                                                    .map(|outcome| (outcome, after_sequence));
                                            }
                                            Ok(
                                                crate::contract::BakaChoiceRespondResult::Rejected {
                                                    ..
                                                },
                                            )
                                            | Err(BackendError::Terminal(_)) => {
                                                let explicit_language =
                                                    self.explicit_channel_language().await;
                                                let reply_text =
                                                    super::baka::format_baka_choice_im_submit_failed(
                                                        cmd.sequence,
                                                        &prompt,
                                                        explicit_language,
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
    fn parse_baka_opened_and_send_result_classify_typed_contracts() {
        assert_eq!(
            parse_baka_opened(
                serde_json::to_value(BakaOpened::Opened {
                    session_id: "s-baka-1".into(),
                    created: true,
                })
                .expect("serialize BakaOpened")
            ),
            Ok("s-baka-1".into())
        );
        assert_eq!(
            parse_baka_opened(
                serde_json::to_value(BakaOpened::Rejected {
                    reason: BakaRejection::NoWorkspace,
                })
                .expect("serialize BakaOpened::Rejected")
            ),
            Err(BackendError::Terminal(
                "channel_baka_rejected: no_workspace".into()
            ))
        );
        assert!(matches!(
            parse_baka_opened(json!({ "session": { "id": "wrong-shape" } })),
            Err(BackendError::Terminal(_))
        ));

        assert_eq!(
            parse_send_result(
                serde_json::to_value(SendResult::Queued {
                    session_id: "s-baka-1".into(),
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
                    session_id: "s-baka-1".into(),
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
                    session_id: "s-baka-1".into(),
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
        use super::super::baka::is_proactive_message_origin;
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
            &MessageOrigin::BakaWorker {
                session_id: "w-1".into(),
                run_id: None,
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
        after_x: Notify,
        release_after_x: Notify,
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
        let latest = crate::owner::settings_test_support::last_baka_user(request);
        let last = request.messages.last();
        if latest.contains(r#""kind":"room_space""#) {
            return TurnPlan::text("Observed").finish(FinishReason::Stop);
        }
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
            if id.starts_with("dc-") {
                return tool_call(format!("sleep-dc-{n}"), "sleep", json!({}));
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
                // Steering can cancel the first request before its Notify permit is consumed.
                script.after_x.notify_one();
                script.release_after_x.notified().await;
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
        for title in [
            "alpha",
            "beta",
            "steered",
            "clean",
            "choice_proactive",
            "spec_proactive",
        ] {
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
        if latest.contains("send single action card") {
            return tool_call(
                format!("send-single-action-{n}"),
                "SendUser",
                json!({
                    "messageId": format!("single-action-{n}"),
                    "messages": [{
                        "choices": {
                            "id": "manual_dns",
                            "prompt": "Point DNS A record to 10.0.0.1",
                            "mode": "single",
                            "allowOther": false,
                            "options": [{ "id": "done", "label": "Done" }]
                        }
                    }]
                }),
            );
        }
        if latest.contains("dismiss dns via tool") {
            return tool_call(
                format!("dc-dismiss-dns-{n}"),
                "DismissChoice",
                json!({ "id": "manual_dns", "reason": "Handled automatically" }),
            );
        }
        if latest.contains("check choices") {
            return tool_call(format!("sleep-quiet-{n}"), "sleep", json!({}));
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
        if latest.contains("send inline choice zh single") {
            return tool_call(
                format!("send-choice-zh-single-{n}"),
                "SendUser",
                json!({
                    "messageId": format!("choice-zh-single-{n}"),
                    "messages": [{
                        "text": "我整理了明天午饭的备选方案，你看看选哪个：",
                        "choices": {
                            "id": "wechat_preview_1230",
                            "prompt": "明天中午想吃什么？",
                            "mode": "single",
                            "allowOther": true,
                            "options": [
                                { "id": "sichuan", "label": "川菜", "description": "辣度适中，离公司近" },
                                { "id": "japanese", "label": "日料" }
                            ]
                        }
                    }]
                }),
            );
        }
        if latest.contains("send inline choice zh multi") {
            return tool_call(
                format!("send-choice-zh-multi-{n}"),
                "SendUser",
                json!({
                    "messageId": format!("choice-zh-multi-{n}"),
                    "messages": [{
                        "choices": {
                            "id": "wechat_multi_slug",
                            "prompt": "需要跑哪些测试套件？",
                            "mode": "multi",
                            "allowOther": false,
                            "options": [
                                { "id": "unit", "label": "单元测试" },
                                { "id": "e2e", "label": "端到端测试" },
                                { "id": "lint", "label": "代码检查" }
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
            let body = crate::owner::settings_test_support::strip_user_message_id_header(latest);
            let summary = body.lines().collect::<Vec<_>>().join(" | ");
            return send_user(n, "choice-ack", &[&format!("recorded: {summary}")]);
        }
        if latest.contains("D3 怎么画柱状图") {
            return send_user(n, "d3-chart", &["d3 bar chart tutorial reply"]);
        }
        if latest.contains("hold for Room Space wakes") {
            script.hold().await;
            return TurnPlan::text("Ready").finish(FinishReason::Stop);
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
        for kind in ["baka_worker", "session_completion"] {
            if !latest.contains(&format!(r#""kind":"{kind}""#)) {
                continue;
            }
            if latest.contains(r#""view":"status_only""#) {
                return tool_call(format!("sleep-attention-{n}"), "sleep", json!({}));
            }
            let steered = request.messages.iter().any(|message| {
                message.role == NormalizedRole::User
                    && message.text.contains("worker steered computed")
            });
            if steered && script.steered_wakes.fetch_add(1, Ordering::SeqCst) == 0 {
                script.hold().await;
                return tool_call(format!("list-step1-{n}"), "SessionList", json!({}));
            }
            if latest.contains("worker spec_proactive computed") {
                let text = concat!(
                    "定时任务报告：\n\n",
                    "```spec\n",
                    "{\"op\":\"add\",\"path\":\"/root\",\"value\":\"tabs\"}\n",
                    "{\"op\":\"add\",\"path\":\"/elements/tabs\",\"value\":{\"type\":\"Tabs\",\"props\":{\"defaultValue\":\"summary\",\"tabs\":[{\"label\":\"摘要\",\"value\":\"summary\"},{\"label\":\"进度\",\"value\":\"progress\"}]},\"children\":[\"t_sum\",\"t_prog\"]}}\n",
                    "{\"op\":\"add\",\"path\":\"/elements/t_sum\",\"value\":{\"type\":\"TabContent\",\"props\":{\"value\":\"summary\"},\"children\":[\"sum_txt\"]}}\n",
                    "{\"op\":\"add\",\"path\":\"/elements/sum_txt\",\"value\":{\"type\":\"Text\",\"props\":{\"text\":\"全部批处理任务已完成\"}}}\n",
                    "{\"op\":\"add\",\"path\":\"/elements/t_prog\",\"value\":{\"type\":\"TabContent\",\"props\":{\"value\":\"progress\"},\"children\":[\"bar\"]}}\n",
                    "{\"op\":\"add\",\"path\":\"/elements/bar\",\"value\":{\"type\":\"ProgressBar\",\"props\":{\"label\":\"归档进度\",\"progress\":8,\"total\":10}}}\n",
                    "```"
                );
                return send_user(n, "proactive-spec", &[text]);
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
        if latest.contains("send spec dashboard") {
            let text = concat!(
                "集群巡检完成：\n\n",
                "```spec\n",
                "{\"op\":\"add\",\"path\":\"/root\",\"value\":\"dash\"}\n",
                "{\"op\":\"add\",\"path\":\"/elements/dash\",\"value\":{\"type\":\"Stack\",\"children\":[\"grid\",\"card\",\"tbl\"]}}\n",
                "{\"op\":\"add\",\"path\":\"/elements/grid\",\"value\":{\"type\":\"Grid\",\"props\":{\"columns\":2},\"children\":[\"m1\",\"m2\"]}}\n",
                "{\"op\":\"add\",\"path\":\"/elements/m1\",\"value\":{\"type\":\"Metric\",\"props\":{\"label\":\"活跃会话\",\"value\":{\"$state\":\"/sessions\"},\"change\":\"+12%\",\"trend\":\"up\"}}}\n",
                "{\"op\":\"add\",\"path\":\"/elements/m2\",\"value\":{\"type\":\"Metric\",\"props\":{\"label\":\"P95 延迟\",\"value\":\"42 ms\",\"trend\":\"down\"}}}\n",
                "{\"op\":\"add\",\"path\":\"/elements/card\",\"value\":{\"type\":\"Card\",\"props\":{\"title\":\"核心服务\"},\"children\":[\"st1\",\"st2\"]}}\n",
                "{\"op\":\"add\",\"path\":\"/elements/st1\",\"value\":{\"type\":\"StatusLine\",\"props\":{\"label\":\"Gateway\",\"status\":\"success\",\"detail\":\"OK\"}}}\n",
                "{\"op\":\"add\",\"path\":\"/elements/st2\",\"value\":{\"type\":\"StatusLine\",\"props\":{\"label\":\"Worker\",\"status\":\"warning\",\"detail\":\"42 queued\"}}}\n",
                "{\"op\":\"add\",\"path\":\"/elements/tbl\",\"value\":{\"type\":\"Table\",\"props\":{\"columns\":[\"Node\",\"State\"],\"rows\":[[\"us-1\",\"Ready\"],[\"ap-1\",\"Warm\"]]}}}\n",
                "{\"op\":\"add\",\"path\":\"/state/sessions\",\"value\":128}\n",
                "```\n\n",
                "```json\n",
                "{\"raw\": true}\n",
                "```"
            );
            return tool_call(
                format!("send-spec-dashboard-{n}"),
                "SendUser",
                json!({
                    "messageId": format!("spec-dash-{n}"),
                    "messages": [{
                        "text": text,
                        "choices": {
                            "id": "dash_action",
                            "prompt": "Scale worker pool?",
                            "mode": "single",
                            "allowOther": false,
                            "options": [
                                { "id": "scale", "label": "Scale to 4" },
                                { "id": "keep", "label": "Keep current" }
                            ]
                        }
                    }]
                }),
            );
        }
        if latest.contains("hello real owner") {
            return send_user(
                n,
                "baka-msg",
                &["part 1 from real owner", "part 2 from real owner"],
            );
        }
        if latest.contains("second turn") {
            return send_user(n, "baka-msg", &["reply two from real owner"]);
        }
        if latest.contains("desktop") {
            return send_user(n, "desktop", &["desktop reply stays off IM"]);
        }
        if latest.contains("inbound") {
            return send_user(n, "inbound", &["inbound reply"]);
        }
        if !request.tools.iter().any(|t| t.name == "SendUser") {
            if latest.contains("hold-private-session-turn") {
                script.hold().await;
            }
            return TurnPlan::text(format!("desktop-session-reply: {latest}"))
                .with_usage(Usage::new(16, 8))
                .finish(FinishReason::Stop);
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
            Self::new_with_options(mock, false).await
        }

        async fn new_interactive(mock: &MockAiServer) -> Self {
            Self::new_with_options(mock, true).await
        }

        async fn new_with_options(mock: &MockAiServer, interactive: bool) -> Self {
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
            let connection_id = configure_model(&config, &mock.base_url()).await;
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
                "test.agent.baka",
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
                ("roomSpaceObserve", "RoomSpaceObserve", "preapproved"),
                ("roomSpaceAct", "RoomSpaceAct", "preapproved"),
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
            let mut baka_instance = json!({
                "key": agent_key,
                "package": { "source": "pinned", "package": agent_pkg.application_ref() },
                "usePackage": "host",
                "configuration": {
                    "values": {
                        "baka": true,
                        "assistant": { "home": home.to_string_lossy() },
                        "permissions": { "access": "read_only", "requestPermissions": false },
                        "tools": tools
                    }
                }
            });
            if interactive {
                baka_instance["bindings"] = json!({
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
            instances.insert("baka".into(), baka_instance);
            instances.insert(
                "gateway".into(),
                json!({
                    "key": gateway_key,
                    "package": { "source": "pinned", "package": gateway_pkg.application_ref() },
                    "usePackage": "host",
                    "bindings": {
                        "agent": [{ "kind": "instance", "path": ["baka"], "export": crate::EXPORT }]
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
                                "openBaka",
                                "create",
                                "sessionList",
                                "send",
                                "work",
                                "bakaOutbox",
                                "respondBakaChoice",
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

        async fn send(&self, services: &NativeServices, baka: &str, message: &str) {
            let id = self.post(services, baka, message, "queue").await;
            wait_baka_run_completed(services, baka, &id).await;
        }

        async fn post(
            &self,
            services: &NativeServices,
            baka: &str,
            message: &str,
            delivery: &str,
        ) -> String {
            let sent = gateway_mutate(
                services,
                "send",
                json!({
                    "sessionId": baka,
                    "message": message,
                    "delivery": delivery,
                    "backend": self.backend,
                }),
            )
            .await;
            parse_send_result(sent).expect("send to baka")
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

        async fn accepted_dm(
            &self,
            id: Uuid,
            generation: u64,
            who: &str,
            text: &str,
            token: &str,
        ) -> i64 {
            let conversation_id = format!("conv-{who}");
            match self
                .config
                .channel_admit(
                    self.deployment,
                    TEST_PROVIDER.into(),
                    id,
                    generation,
                    Incoming {
                        conversation_id: conversation_id.clone(),
                        sender_id: format!("user-{who}"),
                        external_message_id: format!("{who}-{token}"),
                        text: text.into(),
                        attachments: Vec::new(),
                        reply_target: json!({
                            "kind": "telegram",
                            "chatId": conversation_id,
                            "chatType": "private",
                            "token": token,
                        }),
                    },
                )
                .await
                .expect("admit DM inbound")
            {
                Admission::Accepted { sequence, .. } => sequence,
                other => panic!("expected accepted DM inbound for {who}, got {other:?}"),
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

    async fn open_baka(services: &NativeServices) -> String {
        parse_baka_opened(gateway_mutate(services, "openBaka", json!({})).await).expect("openBaka")
    }

    async fn baka_through(services: &NativeServices, baka: &str) -> u64 {
        gateway_query(
            services,
            "bakaOutbox",
            json!({ "sessionId": baka, "after": 0, "limit": 0 }),
        )
        .await["through"]
            .as_u64()
            .expect("baka outbox head")
    }

    async fn wait_baka_outbox_past(services: &NativeServices, baka: &str, through: u64) {
        tokio::time::timeout(Duration::from_secs(20), async {
            while baka_through(services, baka).await <= through {
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .expect("timed out waiting for a new baka outbox entry");
    }

    async fn wait_baka_run_completed(
        services: &NativeServices,
        session_id: &str,
        message_id: &str,
    ) {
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
                        "unexpected baka run state: {work}"
                    );
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("timed out waiting for baka run completion");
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
    async fn room_space_wakes_only_addressed_agents_without_posting_chat() {
        use crate::room_space::SpaceSeatDescriptor;
        use maka_agent_facts::durable::UnixMillis;
        use maka_agent_state::room::core::{AgentTarget, agent_id};

        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new(&mock).await;
        let (host, services, owner) = h.open_host_with_owner().await;
        let baka = open_baka(&services).await;
        let workspace = json!({"kind":"session","sessionId":baka});
        let layout: maka_room_runtime::RoomLayout = serde_json::from_value(json!({
            "primary":"table", "bindings":[], "spaces":[
                {"id":"table","package":"test.table","entry":"play","config":{},"authority":"home"},
                {"id":"chat","package":"maka.room.chat","entry":"main","config":{},"authority":"home"}
            ]
        })).unwrap();
        let created = gateway_mutate(
            &services,
            "create",
            json!({
                "kind":"room","title":"Table","workspace":workspace,"labels":[],"layout":layout
            }),
        )
        .await;
        let room = created["session"]["id"].as_str().unwrap();
        let mut sessions = Vec::new();
        for title in ["Alice", "Bob", "Carol"] {
            let agent = gateway_mutate(
                &services,
                "create",
                json!({
                    "title":title,"workspace":workspace,"labels":[],"backend":h.backend
                }),
            )
            .await;
            sessions.push(agent["session"]["id"].as_str().unwrap().to_owned());
        }
        let rooms = owner.rooms().unwrap();
        let data = h.store.data_writer().unwrap();
        data.write(rooms.add_members_statement(room.into(), sessions.clone(), UnixMillis(1)))
            .await
            .unwrap();
        let js = r#"
            const ids = new Set();
            export default { __makaHostCall(op, arg) {
                if (op === 'init') return {wakeupOn: ['turn_changed']};
                if (op === 'join') { ids.add(arg.seat.seatId); return {}; }
                if (op === 'act') {
                    const reply = {ok:true};
                    const target = arg.params.target;
                    if (arg.action === 'explicit') return {reply, wake:[target, target, 'missing', arg.seatId]};
                    const wake = arg.action === 'broadcast' ? [...ids] : [target];
                    if (arg.action === 'burst') {
                        const batch = Array(65).fill({kind:'move', payload:42});
                        return {reply, events:Object.fromEntries([...ids].map(id => [id, batch]))};
                    }
                    const count = arg.action === 'direct' ? 65 : 1;
                    const events = Object.fromEntries(wake.map(id => [id, Array(count).fill({kind:'turn_changed', payload:42})]));
                    return {reply, events, wake};
                }
            }};
        "#;
        owner.room_spaces.register_package(Package::new(BTreeMap::from([
            ("maka.extension.json".into(), serde_json::to_vec(&json!({
                "id":"test.table","version":"1.0.0","roomSpaces":[{
                    "id":"play","displayName":"Table","hostEntry":"host.js","uiEntry":"ui.js","capabilities":["reliable"]
                }]
            })).unwrap()),
            ("host.js".into(), js.as_bytes().to_vec()),
            ("ui.js".into(), b"export default {};".to_vec()),
        ])).unwrap());
        let instance = owner
            .room_spaces
            .ensure_instance_monitored(room, &layout.spaces[0], Some(rooms.clone()))
            .await
            .unwrap();
        let mut seats = Vec::new();
        let mut joins = Vec::new();
        let join = async |seat: &SpaceSeatDescriptor, session: &str| {
            let target = AgentTarget::Local {
                session: session.to_owned(),
            };
            let removal = rooms
                .subscribe_agent_removal(room, "home", &target)
                .unwrap();
            instance.ensure_agent_joined(seat, target, removal).await
        };
        for session in &sessions {
            let actor_id = agent_id(room, session);
            let seat = SpaceSeatDescriptor {
                seat_id: format!("home:{actor_id}"),
                actor_id,
                member_id: "home".into(),
                display_name: session.clone(),
                kind: "agent".into(),
            };
            let joined = join(&seat, session).await.unwrap();
            seats.push(seat);
            joins.push(joined);
        }
        let act = |action: &str| {
            instance.act_raw(
                &seats[0],
                None,
                action.into(),
                json!({"target":seats[1].seat_id}),
                None,
            )
        };
        h.post(
            &services,
            &sessions[1],
            "hold for Room Space wakes",
            "queue",
        )
        .await;
        script.wait_held(1).await;
        let active = owner
            .latest_session_run(&sessions[1])
            .await
            .unwrap()
            .unwrap()
            .run;
        let queue = owner.durable.queue();
        let wakes = || async {
            let pending = queue.read(sessions[1].clone()).await.unwrap();
            for entry in &pending.entries {
                assert!(matches!(
                    entry.placement,
                    maka_agent_state::queue::Placement::Steering { run, .. } if run == active
                ));
                assert_eq!(
                    entry.request.spec.memory_admission,
                    maka_agent_facts::memory::MemoryAdmission::Disabled
                );
            }
            pending.entries
        };
        let revision = |i: usize| queue.revision(sessions[i].clone());
        let tail = rooms.capture(room).await.unwrap();
        let take = |i: usize| {
            instance
                .take_events(&seats[i].seat_id, joins[i])
                .unwrap()
                .into_parts()
        };
        assert_eq!(act("explicit").await.unwrap()["ok"], true);
        assert_eq!(take(1), (Default::default(), 0));
        assert_eq!(wakes().await.len(), 1);
        assert_eq!(revision(0).await.unwrap(), 0);
        assert_eq!(revision(2).await.unwrap(), 0);
        assert_eq!(act("direct").await.unwrap()["ok"], true);
        assert_eq!(wakes().await.len(), 2);
        assert_eq!(revision(2).await.unwrap(), 0);
        let (events, dropped) = take(1);
        assert_eq!((events.len(), dropped), (64, 1));
        assert!(events.iter().all(|event| event.payload == json!(42)));
        assert_eq!(take(2), (Default::default(), 0));
        assert_eq!(act("broadcast").await.unwrap()["ok"], true);
        assert_eq!(revision(0).await.unwrap(), 0);
        let queued = wakes().await;
        assert_eq!(queued.len(), 3);
        script.release.notify_one();
        assert!(revision(2).await.unwrap() > 0);
        for i in 0..3 {
            let (events, dropped) = take(i);
            assert_eq!((events.len(), dropped), (1, 0));
            assert_eq!(events[0].name, "turn_changed");
        }
        assert_eq!(rooms.capture(room).await.unwrap(), tail);
        assert_space_wake(&owner, &sessions[2], room, &seats[2].seat_id).await;
        for wake in queued {
            wait_baka_run_completed(&services, &sessions[1], &wake.request.message_id).await;
        }
        assert_eq!(act("burst").await.unwrap()["ok"], true);
        let bob = vec![sessions[1].clone()];
        assert_eq!(
            data.write(rooms.remove_members_statement(room.into(), bob.clone()))
                .await
                .unwrap(),
            bob
        );
        assert_eq!(
            data.write(rooms.add_members_statement(room.into(), bob.clone(), UnixMillis(1)))
                .await
                .unwrap(),
            bob
        );
        for i in 0..3 {
            let current = join(&seats[i], &sessions[i]).await.unwrap();
            if i == 1 {
                assert!(instance.take_events(&seats[i].seat_id, joins[i]).is_err());
            } else {
                assert_eq!(current, joins[i]);
            }
            let (events, dropped) = instance
                .take_events(&seats[i].seat_id, current)
                .unwrap()
                .into_parts();
            assert_eq!(
                (events.len(), dropped),
                if i == 1 { (0, 0) } else { (64, 1) }
            );
        }
        assert_eq!(rooms.capture(room).await.unwrap(), tail);
        retire(&host).await;
        h.finish(mock).await;
    }

    async fn assert_space_wake(owner: &Owner, session: &str, room: &str, seat: &str) -> String {
        use maka_agent_facts::input::RunInput;

        let mut changes = owner
            .store
            .data_writer()
            .unwrap()
            .subscribe_session(session)
            .unwrap();
        let run = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(run) = owner.latest_session_run(session).await.unwrap() {
                    break run;
                }
                changes.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
        let RunInput::Message {
            source_messages, ..
        } = owner.run_content(run.run, &run.spec.input).await.unwrap()
        else {
            panic!("expected a Space wake")
        };
        assert_eq!(source_messages.len(), 1);
        let msg = source_messages.into_iter().next().unwrap().message;
        assert_eq!(
            serde_json::to_value(&msg.origin).unwrap(),
            json!({
                "kind":"room_space","roomId":room,"spaceId":"table","seatId":seat
            })
        );
        assert!(msg.content.text.contains("RoomSpaceObserve"));
        assert!(msg.content.text.contains("RoomSpaceAct"));
        assert!(msg.content.text.contains("turn_changed"));
        msg.content.text
    }

    #[tokio::test]
    async fn room_space_guest_wake_requires_the_exact_attached_agent() {
        use crate::{RoomReceiver, room_space::SpaceWake};
        use maka_agent_state::room::guest::{BeginJoin, Change, Home, Update};

        let mock = start_mock(Arc::new(Script::default())).await;
        let h = Harness::new(&mock).await;
        let (host, services, owner) = h.open_host_with_owner().await;
        let baka = open_baka(&services).await;
        let session = baka.as_str();
        gateway_mutate(
            &services,
            "selectBackend",
            json!({"sessionId":session, "backend":h.backend}),
        )
        .await;
        let tools = owner.admitted_tools(session, &None).unwrap();
        assert!(tools.iter().any(|t| t == "RoomSpaceObserve"));
        assert!(tools.iter().any(|t| t == "RoomSpaceAct"));
        let data = h.store.data_writer().unwrap();
        let join = data
            .write(BeginJoin {
                home: Home {
                    peer_id: "peer".into(),
                    root_id: "other".into(),
                },
                invite_id: "invite".into(),
                room_id: "game".into(),
                room_title: "Table".into(),
                home_name: "Host".into(),
                mode: "collaborate".into(),
                routes_json: "{}".into(),
                local_session_id: None,
                human_display_name: "Player".into(),
                at: 1,
            })
            .await
            .unwrap();
        let update = |change| Update {
            membership_id: "member".into(),
            change,
            at: 2,
        };
        data.write(update(Change::Activate {
            new_agent: false,
            join_id: join.join_id,
            routes_json: None,
        }))
        .await
        .unwrap();
        let receiver = RoomReceiver(Arc::downgrade(&owner));
        let wake = SpaceWake {
            session: session.into(),
            space_id: "table".into(),
            seat_id: "member:actor".into(),
            event: Some("turn_changed".into()),
        };
        assert!(
            receiver
                .guest_space_wake("member", wake.clone())
                .await
                .is_err()
        );
        assert_eq!(
            owner
                .durable
                .queue()
                .revision(session.into())
                .await
                .unwrap(),
            0
        );
        data.write(update(Change::Attach(session.into())))
            .await
            .unwrap();
        receiver.guest_space_wake("member", wake).await.unwrap();
        let message = assert_space_wake(
            &owner,
            session,
            "maka://root/other/session/game",
            "member:actor",
        )
        .await;
        assert!(message.contains(r#"Seat "member:actor" (you)"#));
        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn room_wake_queues_behind_im_and_keeps_worker_questions_local() {
        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new_interactive(&mock).await;
        script.backend.set(h.backend.clone()).unwrap();
        let (host, services) = h.open_host().await;
        let baka = open_baka(&services).await;
        let room=gateway_mutate(&services,"create",json!({"kind":"room","title":"Private Room","labels":[],"workspace":{"kind":"session","sessionId":baka}})).await;
        let (ch, generation) = h.add_account().await;
        h.pair(ch, "pro", PairingDecision::Approved, Some(true))
            .await;
        let seq = h
            .accepted(ch, generation, "pro", "inbound inflight", "tok-im")
            .await;
        script.wait_held(1).await;
        let post=gateway_mutate(&services,"send",json!({"sessionId":room["session"]["id"],"message":"spawn worker question","mentions":[baka],"delivery":"steer"})).await;
        let message = post["deliveries"][0]["messageId"].as_str().unwrap();
        let work = gateway_query(
            &services,
            "work",
            json!({"sessionId":baka,"target":{"kind":"message","messageId":message}}),
        )
        .await;
        assert_eq!(work["kind"], "pending", "{work}");
        script.release.notify_one();
        let out = h.wait_completed(ch, generation, &[seq]).await;
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0].text, "private in-flight reply");
        h.ack(ch, generation, out[0].id, None).await;
        h.ack_feedback(ch, generation, seq).await;
        for answer in ["Staging", "Default"] {
            let (worker, request_id) = tokio::time::timeout(Duration::from_secs(20), async {
                loop {
                    let children = gateway_query(
                        &services,
                        "sessionList",
                        json!({"scope":"children","parentSessionId":baka}),
                    )
                    .await;
                    if let Some(worker) = children["sessions"][0]["id"].as_str() {
                        let pending = gateway_query(
                            &services,
                            "pendingInteractions",
                            json!({"sessionId":worker}),
                        )
                        .await;
                        if pending["entries"][0]["kind"] == "question" {
                            break (
                                worker.to_owned(),
                                pending["entries"][0]["requestId"].clone(),
                            );
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(40)).await;
                }
            })
            .await
            .expect("Room worker question available on desktop");
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    let woke = script
                        .recorded_requests
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|messages| {
                            messages.iter().any(|(role, text)| {
                                *role == NormalizedRole::User
                                    && text.contains(r#""kind":"baka_worker""#)
                                    && text.contains(r#""view":"status_only""#)
                            })
                        });
                    if woke {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            })
            .await
            .expect("Baka wake must observe the Room worker question");
            h.assert_quiet(ch, generation, "Room question leaked to IM")
                .await;
            let reply=gateway_mutate(&services,"respond",json!({"sessionId":worker,"requestId":request_id,"answer":{"kind":"question","answers":[answer]}})).await;
            assert_eq!(reply["kind"], "recorded");
        }
        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_channel_bridge_dispatches_open_baka_send_baka_outbox_to_channel_outbox() {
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
        let baka = open_baka(&services).await;

        h.send(&services, &baka, "historical desktop prompt").await;
        assert_eq!(baka_through(&services, &baka).await, 1);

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

        h.send(&services, &baka, "desktop private conversation")
            .await;
        h.assert_quiet(ch, generation, "interactive Desktop SendUser reached IM")
            .await;

        let through = baka_through(&services, &baka).await;
        h.accepted(ch, generation, "denied", "inbound denied-inflight", "tok-d")
            .await;
        script.wait_held(1).await;
        h.pair(ch, "denied", PairingDecision::Denied, None).await;
        script.release.notify_one();
        wait_baka_outbox_past(&services, &baka, through).await;

        let through = baka_through(&services, &baka).await;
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
        wait_baka_outbox_past(&services, &baka, through).await;
        h.assert_quiet(ch, generation, "in-flight denied/removed reply leaked")
            .await;

        h.send(&services, &baka, "spawn worker alpha").await;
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
        assert_eq!(alpha[0].text, "proactive baka_worker done");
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
        h.send(&services, &baka, "desktop after restart").await;
        h.assert_quiet(ch, generation, "restart redelivered or leaked a turn")
            .await;

        h.send(&services, &baka, "spawn worker beta").await;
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
        let baka = open_baka(&services).await;

        let (ch, generation) = h.add_account().await;
        h.pair(ch, "steer", PairingDecision::Approved, Some(true))
            .await;
        let first = h
            .accepted(ch, generation, "steer", "hello channel", "tok-s1")
            .await;
        let init = h.wait_completed(ch, generation, &[first]).await;
        h.ack(ch, generation, init[0].id, None).await;

        h.send(&services, &baka, "spawn worker steered").await;
        script.wait_held(1).await;
        let steer = h
            .post(&services, &baka, "desktop steering on step 2", "steer")
            .await;
        script.release.notify_one();
        wait_baka_run_completed(&services, &baka, &steer).await;
        assert_eq!(script.steering_seen.load(Ordering::SeqCst), 1);
        assert_eq!(script.steered_reply.load(Ordering::SeqCst), 1);
        let outbox = gateway_query(
            &services,
            "bakaOutbox",
            json!({ "sessionId": baka, "after": 0, "limit": 20 }),
        )
        .await;
        assert!(
            outbox["messages"]
                .as_array()
                .expect("messages array")
                .iter()
                .any(|m| m["text"] == "private reply to desktop steering"),
            "expected the steered SendUser in baka_outbox: {outbox}"
        );
        h.assert_quiet(
            ch,
            generation,
            "SendUser after closed-step Desktop steering reached IM",
        )
        .await;

        h.send(&services, &baka, "spawn worker clean").await;
        let clean = h
            .wait_pull(ch, generation, |items, _| !items.is_empty())
            .await;
        assert_eq!(clean.len(), 1);
        assert_eq!(clean[0].inbox_sequence, None);
        assert_eq!(clean[0].text, "proactive baka_worker done");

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
        let baka = open_baka(&services_reopened).await;
        let pending_before = gateway_query(
            &services_reopened,
            "pendingInteractions",
            json!({ "sessionId": baka }),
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
            json!({ "sessionId": baka }),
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
                "post-approval normal chat {normal_word:?} must reach Baka without stale hijack: {chat_items:?}"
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
        let baka = open_baka(&services).await;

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

        h.send(&services, &baka, "spawn worker question").await;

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
            "background worker question must not hijack free-text chat to MakaBaka: {normal_chat_items:?}"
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

        let baka = open_baka(&services).await;
        let pending_two = gateway_query(
            &services,
            "pendingInteractions",
            json!({ "sessionId": baka }),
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
            json!({ "sessionId": baka }),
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
                "sessionId": baka,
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

        let baka = open_baka(&services).await;
        let pending_a = gateway_query(
            &services,
            "pendingInteractions",
            json!({ "sessionId": baka }),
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
                "sessionId": baka,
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
            json!({ "sessionId": baka }),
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
        let baka = open_baka(&services).await;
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

        h.send(&services, &baka, "spawn worker bg-approvals").await;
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
    async fn real_owner_channel_bridge_drains_burst_interactive_replies_without_leaking_to_baka() {
        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new_interactive(&mock).await;
        let _ = script.backend.set(h.backend.clone());
        let (host, services) = h.open_host().await;
        let baka = open_baka(&services).await;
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

        h.send(&services, &baka, "spawn worker bg-approvals").await;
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
            "burst interactive replies must never leak to MakaBaka via dispatch_pending_once"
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
        let baka = open_baka(&services).await;
        let pending_before_ack = gateway_query(
            &services,
            "pendingInteractions",
            json!({ "sessionId": baka }),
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
            json!({ "sessionId": baka }),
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
        let baka = open_baka(&services).await;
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
            .post(&services, &baka, "update desktop settings", "queue")
            .await;
        let req_id = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let pending = gateway_query(
                    &services,
                    "pendingInteractions",
                    json!({ "sessionId": baka }),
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
        .expect("SettingsUpdate ServiceApproval pending on baka");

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
            json!({ "sessionId": baka }),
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
                "sessionId": baka,
                "requestId": req_id,
                "answer": { "kind": "service_approval", "decision": "deny" }
            }),
        )
        .await;
        assert_eq!(desktop_deny["kind"], "recorded");
        wait_baka_run_completed(&services, &baka, &settings_msg).await;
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
        assert!(
            t1.starts_with("Deployment checklist is ready.\n\n---\n\n[Choice · D1 · Single choice]\nHow should we roll out v2?"),
            "{t1}"
        );
        assert!(
            t1.contains("1. Canary 10% - Bake for 30 minutes first"),
            "{t1}"
        );
        assert!(!t1.contains('\u{2014}'), "{t1}");
        assert!(t1.contains("2. Full rollout"), "{t1}");
        assert!(
            t1.contains(
                r#"Reply "D1 1" to choose (add a note like "D1 1 note", or reply "D1 other your reply")."#
            ),
            "{t1}"
        );
        h.ack(ch, generation, items1[0].id, None).await;
        h.ack_feedback(ch, generation, seq1).await;

        // 2. choice-only multi choice (no text, custom id hidden, no descriptions, allowOther=false)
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
            t2.starts_with("[Choice · D2 · Multiple choice]\nWhich test suites should run?"),
            "{t2}"
        );
        assert!(
            !t2.contains("qa_targets"),
            "internal choice slug must stay hidden on IM channels: {t2}"
        );
        assert!(t2.contains("1. Unit tests"), "{t2}");
        assert!(t2.contains("2. End-to-end tests"), "{t2}");
        assert!(t2.contains("3. Lint & format"), "{t2}");
        assert!(!t2.contains(" - ") && !t2.contains('\u{2014}'), "{t2}");
        assert!(t2.contains(r#"Reply "D2 1,2" to choose."#), "{t2}");
        h.ack(ch, generation, items2[0].id, None).await;
        h.ack_feedback(ch, generation, seq2).await;

        // 3. Chinese WeChat-style single choice hides internal slug, renders natural Chinese copy,
        //    and accepts Chinese "D3 其他 <note>" replies end-to-end.
        let seq3 = h
            .accepted(
                ch,
                generation,
                "im",
                "send inline choice zh single",
                "tok-c3",
            )
            .await;
        let items3 = h.wait_completed(ch, generation, &[seq3]).await;
        assert_eq!(items3.len(), 1);
        let t3 = &items3[0].text;
        assert!(
            t3.starts_with(
                "我整理了明天午饭的备选方案，你看看选哪个：\n\n---\n\n【请选择 · D3 · 单选】\n明天中午想吃什么？"
            ),
            "{t3}"
        );
        assert!(!t3.contains("wechat_preview_1230"), "{t3}");
        assert!(t3.contains("1. 川菜：辣度适中，离公司近"), "{t3}");
        assert!(!t3.contains('\u{2014}'), "{t3}");
        assert!(t3.contains("2. 日料"), "{t3}");
        assert!(
            t3.contains(
                "直接回复「D3 1」即可（附备注回「D3 1 备注」；自定义回「D3 其他 内容」）。"
            ),
            "{t3}"
        );
        h.ack(ch, generation, items3[0].id, None).await;
        h.ack_feedback(ch, generation, seq3).await;

        let seq3_reply = h
            .accepted(ch, generation, "im", "D3 其他 我想吃火锅", "tok-c3-reply")
            .await;
        let items3_reply = h.wait_completed(ch, generation, &[seq3_reply]).await;
        assert!(
            items3_reply.iter().any(|item| {
                item.inbox_sequence == Some(seq3_reply)
                    && item
                        .text
                        .contains("recorded: [Decision D3 / wechat_preview_1230]")
                    && item.text.contains("Note: 我想吃火锅")
            }),
            "Chinese 'D3 其他 ...' reply must settle D3: {items3_reply:?}"
        );
        for item in &items3_reply {
            h.ack(ch, generation, item.id, None).await;
        }
        h.ack_feedback(ch, generation, seq3_reply).await;

        // 4. Duplicate reply to resolved Chinese card returns localized Chinese notice.
        let seq3_dup = h.accepted(ch, generation, "im", "D3 1", "tok-c3-dup").await;
        let items3_dup = h.wait_completed(ch, generation, &[seq3_dup]).await;
        assert!(
            items3_dup.iter().any(|item| {
                item.inbox_sequence == Some(seq3_dup)
                    && item.text.contains("选择项 D3 已完成（备注：我想吃火锅）。")
            }),
            "expected localized Chinese already-resolved notice: {items3_dup:?}"
        );
        for item in &items3_dup {
            h.ack(ch, generation, item.id, None).await;
        }
        h.ack_feedback(ch, generation, seq3_dup).await;

        // 5. Chinese multi-choice accepts full-width comma "1，2" and returns Chinese invalid hint on out-of-range.
        let seq4 = h
            .accepted(
                ch,
                generation,
                "im",
                "send inline choice zh multi",
                "tok-c4",
            )
            .await;
        let items4 = h.wait_completed(ch, generation, &[seq4]).await;
        assert_eq!(items4.len(), 1);
        let t4 = &items4[0].text;
        assert!(
            t4.starts_with("【请选择 · D5 · 多选】\n需要跑哪些测试套件？"),
            "{t4}"
        );
        assert!(!t4.contains("wechat_multi_slug"), "{t4}");
        assert!(t4.contains("直接回复「D5 1,2」即可。"), "{t4}");
        h.ack(ch, generation, items4[0].id, None).await;
        h.ack_feedback(ch, generation, seq4).await;

        let seq4_bad = h
            .accepted(ch, generation, "im", "D5 99", "tok-c4-bad")
            .await;
        let items4_bad = h.wait_completed(ch, generation, &[seq4_bad]).await;
        assert!(
            items4_bad.iter().any(|item| {
                item.inbox_sequence == Some(seq4_bad)
                    && item
                        .text
                        .contains("未识别到有效选项（D5，可选 1-3）。请直接回复「D5 1,2」。")
            }),
            "expected localized Chinese invalid-choice hint: {items4_bad:?}"
        );
        for item in &items4_bad {
            h.ack(ch, generation, item.id, None).await;
        }
        h.ack_feedback(ch, generation, seq4_bad).await;

        let seq4_ok = h
            .accepted(ch, generation, "im", "D5 1，2", "tok-c4-ok")
            .await;
        let items4_ok = h.wait_completed(ch, generation, &[seq4_ok]).await;
        assert!(
            items4_ok.iter().any(|item| {
                item.inbox_sequence == Some(seq4_ok)
                    && item
                        .text
                        .contains("Selected: 单元测试 (unit), 端到端测试 (e2e)")
            }),
            "full-width comma multi-select must settle D5: {items4_ok:?}"
        );

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_baka_choice_respond_prevents_reselect_rejects_invalid_and_handles_concurrency()
     {
        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new(&mock).await;
        let (host, services) = h.open_host().await;
        let baka = open_baka(&services).await;

        // Produce choice #1 (single, allowOther=true) and choice #2 (multi, allowOther=false)
        let sent1 = gateway_mutate(
            &services,
            "send",
            json!({
                "sessionId": baka,
                "message": "send inline choice single",
                "backend": h.backend,
            }),
        )
        .await;
        wait_baka_outbox_past(&services, &baka, 0).await;
        wait_baka_run_completed(&services, &baka, sent1["messageId"].as_str().unwrap()).await;

        let sent2 = gateway_mutate(
            &services,
            "send",
            json!({
                "sessionId": baka,
                "message": "send inline choice only multi",
                "backend": h.backend,
            }),
        )
        .await;
        wait_baka_outbox_past(&services, &baka, 1).await;
        wait_baka_run_completed(&services, &baka, sent2["messageId"].as_str().unwrap()).await;

        let outbox_before = gateway_query(
            &services,
            "bakaOutbox",
            json!({ "sessionId": baka, "after": 0, "limit": 10 }),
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
            json!({ "sessionId": baka, "sequence": 1, "choiceId": "wrong", "selectedOptionIds": ["canary"] }),
            json!({ "sessionId": baka, "sequence": 1, "choiceId": "D1", "selectedOptionIds": ["nonexistent"] }),
            json!({ "sessionId": baka, "sequence": 1, "choiceId": "D1", "selectedOptionIds": ["canary", "full"] }),
            json!({ "sessionId": baka, "sequence": 2, "choiceId": "qa_targets", "selectedOptionIds": [] }),
            json!({ "sessionId": baka, "sequence": 2, "choiceId": "qa_targets", "selectedOptionIds": ["unit"], "note": "not allowed" }),
        ] {
            assert!(
                gateway_mutate_result(&services, "respondBakaChoice", bad_payload)
                    .await
                    .is_err()
            );
        }

        // First valid submission on choice #1 succeeds atomically.
        let calls_before = script.calls.load(Ordering::SeqCst);
        let res1 = gateway_mutate(
            &services,
            "respondBakaChoice",
            json!({
                "sessionId": baka,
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
        // and the Baka wakes up to handle the decision message.
        let head_after = gateway_query(
            &services,
            "bakaOutbox",
            json!({ "sessionId": baka, "after": 0, "limit": 0 }),
        )
        .await;
        assert_eq!(head_after["readThrough"], 0);
        assert_eq!(head_after["choiceResolution"]["revision"], 1);
        assert_eq!(head_after["choiceResolution"]["sequence"], 1);
        assert_eq!(head_after["choiceResolution"]["choiceId"], "D1");

        wait_baka_outbox_past(&services, &baka, 2).await;
        wait_baka_run_completed(&services, &baka, res1["messageId"].as_str().unwrap()).await;

        // History projection serves the persisted human-facing display_text while keeping
        // the top QuoteRef intact and leaving the structured LLM message untouched.
        let history_after = gateway_query(
            &services,
            "history",
            json!({
                "sessionId": baka,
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

        // Repeat submission returns already_resolved with original resolution and does NOT wake Baka again.
        let repeat = gateway_mutate(
            &services,
            "respondBakaChoice",
            json!({
                "sessionId": baka,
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
                "respondBakaChoice",
                json!({
                    "sessionId": baka,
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
        wait_baka_run_completed(&services, &baka, resolved[0]["messageId"].as_str().unwrap()).await;

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_baka_choice_send_failure_keeps_card_unresolved_for_retry() {
        let script = Arc::new(Script::default());
        let mock = start_mock(script).await;
        let h = Harness::new(&mock).await;
        let (host, services) = h.open_host().await;

        let ws_moved = h._dir.path().join("baka-choice-home-moved");
        let baka = parse_baka_opened(gateway_mutate(&services, "openBaka", json!({})).await)
            .expect("openBaka");

        let sent = gateway_mutate(
            &services,
            "send",
            json!({
                "sessionId": baka,
                "message": "send inline choice single",
                "backend": h.backend,
            }),
        )
        .await;
        wait_baka_outbox_past(&services, &baka, 0).await;
        wait_baka_run_completed(&services, &baka, sent["messageId"].as_str().unwrap()).await;

        // Temporarily make Baka's $HOME workspace unavailable so send fails with SendRejection::WorkspaceUnavailable.
        std::fs::rename(&h.home, &ws_moved).expect("move workspace away");
        let rejected = gateway_mutate(
            &services,
            "respondBakaChoice",
            json!({
                "sessionId": baka,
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
            "bakaOutbox",
            json!({ "sessionId": baka, "after": 0, "limit": 10 }),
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
            "respondBakaChoice",
            json!({
                "sessionId": baka,
                "sequence": 1,
                "choiceId": "D1",
                "selectedOptionIds": ["full"]
            }),
        )
        .await;
        assert_eq!(retried["kind"], "resolved", "{retried}");
        assert_eq!(retried["resolution"]["selectedOptionIds"], json!(["full"]));
        wait_baka_run_completed(&services, &baka, retried["messageId"].as_str().unwrap()).await;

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
        let baka = open_baka(&services).await;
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

        h.send(&services, &baka, "spawn worker choice_proactive")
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
            pushed[0].text.starts_with(
                "[Choice · D2 · Single choice]\nWorker finished. Promote build to staging?"
            ),
            "unexpected proactive choice text: {}",
            pushed[0].text
        );
        assert!(
            !pushed[0].text.contains("proactive_deploy"),
            "internal choice slug must stay hidden on proactive channel pushes: {}",
            pushed[0].text
        );
        assert!(pushed[0].text.contains("1. Promote now"));
        assert!(pushed[0].text.contains("2. Hold release"));
        assert!(
            pushed[0].text.contains(r#"Reply "D2 1" to choose."#),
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
        let baka = open_baka(&services).await;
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
            choice_items[0]
                .text
                .contains("[Choice · D1 · Single choice]"),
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
            choice2_items[0]
                .text
                .contains("[Choice · D2 · Multiple choice]"),
            "{choice2_items:?}"
        );
        h.ack(ch, generation, choice2_items[0].id, None).await;
        h.ack_feedback(ch, generation, seq_choice2).await;

        // 3. Trigger a pending interactive question (active turn AskUserQuestion) so an interactive
        //    prompt and open Baka choice cards coexist simultaneously.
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

        // 4. Reply with explicit "D1 1 watch p99": must settle choice card D1 via respondBakaChoice,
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
        .expect("D1 reply should be dispatched via respondBakaChoice");

        // Verify D1 is durably resolved in outbox (desktop convergence), D2 is still open,
        // and the pending interactive question is STILL pending.
        let outbox_mid = gateway_query(
            &services,
            "bakaOutbox",
            json!({ "sessionId": baka, "after": 0, "limit": 10 }),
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
            json!({ "sessionId": baka }),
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
            "bakaOutbox",
            json!({ "sessionId": baka, "after": 0, "limit": 10 }),
        )
        .await;
        assert!(
            outbox_after["messages"][1]["choices"]["resolution"].is_null(),
            "bare '1' must never settle open choice card D2: {outbox_after}"
        );
        let pending_q_after = gateway_query(
            &services,
            "pendingInteractions",
            json!({ "sessionId": baka }),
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
                    && item.text.contains("Choice D1 is already resolved")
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
    async fn real_owner_baka_choice_two_different_cards_concurrent_submit_no_revision_conflict() {
        let script = Arc::new(Script::default());
        let mock = start_mock(script).await;
        let h = Harness::new(&mock).await;
        let (host, services) = h.open_host().await;
        let baka = open_baka(&services).await;

        let s1 = gateway_mutate(
            &services,
            "send",
            json!({ "sessionId": baka, "message": "send inline choice single", "backend": h.backend }),
        )
        .await;
        wait_baka_outbox_past(&services, &baka, 0).await;
        wait_baka_run_completed(&services, &baka, s1["messageId"].as_str().unwrap()).await;

        let s2 = gateway_mutate(
            &services,
            "send",
            json!({ "sessionId": baka, "message": "send inline choice only multi", "backend": h.backend }),
        )
        .await;
        wait_baka_outbox_past(&services, &baka, 1).await;
        wait_baka_run_completed(&services, &baka, s2["messageId"].as_str().unwrap()).await;

        // Concurrently submit TWO DIFFERENT choice cards in the same Baka session.
        let (r1, r2) = tokio::join!(
            gateway_mutate_result(
                &services,
                "respondBakaChoice",
                json!({
                    "sessionId": baka,
                    "sequence": 1,
                    "choiceId": "D1",
                    "selectedOptionIds": ["canary"],
                }),
            ),
            gateway_mutate_result(
                &services,
                "respondBakaChoice",
                json!({
                    "sessionId": baka,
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
            "bakaOutbox",
            json!({ "sessionId": baka, "after": 0, "limit": 0 }),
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

        wait_baka_run_completed(&services, &baka, r1["messageId"].as_str().unwrap()).await;
        wait_baka_run_completed(&services, &baka, r2["messageId"].as_str().unwrap()).await;

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_baka_choice_steering_and_followup_refresh_head_and_set_turn_id_accurately()
    {
        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new(&mock).await;
        let (host, services) = h.open_host().await;
        let baka = open_baka(&services).await;

        // Create two open choice cards (D1 at seq 1, D2 at seq 2).
        let s1 = gateway_mutate(
            &services,
            "send",
            json!({ "sessionId": baka, "message": "send inline choice single", "backend": h.backend }),
        )
        .await;
        wait_baka_outbox_past(&services, &baka, 0).await;
        wait_baka_run_completed(&services, &baka, s1["messageId"].as_str().unwrap()).await;

        let s2 = gateway_mutate(
            &services,
            "send",
            json!({ "sessionId": baka, "message": "send inline choice only multi", "backend": h.backend }),
        )
        .await;
        wait_baka_outbox_past(&services, &baka, 1).await;
        wait_baka_run_completed(&services, &baka, s2["messageId"].as_str().unwrap()).await;

        // 1. Idle session -> Followup delivery: both `messageId` and `turnId` are recorded.
        let followup_res = gateway_mutate(
            &services,
            "respondBakaChoice",
            json!({
                "sessionId": baka,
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
        wait_baka_run_completed(
            &services,
            &baka,
            followup_res["messageId"].as_str().unwrap(),
        )
        .await;

        // 2. Active Run held in flight -> Steering delivery: succeeds without EventConflict,
        //    persists stable `messageId`, and omits `turnId` (never writes a nonexistent turnId).
        let held = gateway_mutate(
            &services,
            "send",
            json!({ "sessionId": baka, "message": "hold active run for choice", "backend": h.backend }),
        )
        .await;
        script.wait_held(1).await;

        let steered_res = gateway_mutate_result(
            &services,
            "respondBakaChoice",
            json!({
                "sessionId": baka,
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
        wait_baka_run_completed(&services, &baka, held["messageId"].as_str().unwrap()).await;
        wait_baka_run_completed(&services, &baka, steered_res["messageId"].as_str().unwrap()).await;

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_channel_bridge_preserves_from_channel_and_forwards_baka_followup_after_choice_reply()
     {
        let script = Arc::new(Script::default());
        let mock = start_mock(script).await;
        let h = Harness::new(&mock).await;
        let (host, services) = h.open_host().await;
        let baka = open_baka(&services).await;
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
            card_items[0].text.contains("[Choice · D1 · Single choice]"),
            "{card_items:?}"
        );
        h.ack(ch, generation, card_items[0].id, None).await;
        h.ack_feedback(ch, generation, seq_card).await;

        // 2. IM user settles D1 via "D1 1 watch p99":
        //    - MUST settle via respondBakaChoice using pending.operation_id (preserving from_channel);
        //    - MUST hand off message_id to channel_inbox_submitted so dispatch_pending_once forwards
        //      the Baka's real SendUser follow-up reply back to IM!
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
            "expected Baka's real SendUser follow-up to be forwarded back to IM: {followup_items:?}"
        );
        for item in &followup_items {
            h.ack(ch, generation, item.id, None).await;
        }
        h.ack_feedback(ch, generation, seq_reply).await;

        // 3. Verify outbox resolution persisted messageId and that the persisted RootSourceMessage
        //    for that decision message carries `fromChannel: true`.
        let outbox = gateway_query(
            &services,
            "bakaOutbox",
            json!({ "sessionId": baka, "after": 0, "limit": 10 }),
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
        let baka = open_baka(&services).await;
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
            card_items[0].text.contains("[Choice · D3 · Single choice]"),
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
            "bakaOutbox",
            json!({ "sessionId": baka, "after": 0, "limit": 10 }),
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

        // 4. Explicit "D3 other 自定义方案" settles D3 as note-only and forwards Baka's follow-up back to IM.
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
            "explicit 'D3 other ...' must settle D3 and forward Baka reply to IM: {items_other:?}"
        );
        let outbox_settled = gateway_query(
            &services,
            "bakaOutbox",
            json!({ "sessionId": baka, "after": 0, "limit": 10 }),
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
        let baka = open_baka(&services).await;
        let (ch, generation) = h.add_account_kind("telegram").await;
        h.pair(ch, "steerq", PairingDecision::Approved, None).await;

        // 1. Desktop creates open choice card D1 at sequence 1.
        let card_send = gateway_mutate(
            &services,
            "send",
            json!({
                "sessionId": baka,
                "message": "send inline choice single",
                "backend": h.backend,
            }),
        )
        .await;
        wait_baka_outbox_past(&services, &baka, 0).await;
        wait_baka_run_completed(&services, &baka, card_send["messageId"].as_str().unwrap()).await;

        // 2. Desktop starts Run A ("hold active run for steer choice") and pauses in flight.
        let run_a = gateway_mutate(
            &services,
            "send",
            json!({
                "sessionId": baka,
                "message": "hold active run for steer choice",
                "backend": h.backend,
            }),
        )
        .await;
        script.wait_held(1).await;

        // 3. IM sends ordinary message B ("queued message B"). Channel bridge submits it with
        //    delivery="queue", so it is `dispatched` in channel_inbox with TurnState::Pending.
        let seq_b = h
            .accepted_dm(ch, generation, "steerq", "queued message B", "tok-sq1")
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
        //    respondBakaChoice steers into Run A; channel bridge MUST attach it to standard
        //    inbox tracking (NOT early-complete based on seq_b being submitted).
        let seq_choice = h
            .accepted_dm(ch, generation, "steerq", "D1 1", "tok-sq2")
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
        wait_baka_run_completed(&services, &baka, run_a["messageId"].as_str().unwrap()).await;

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
        let baka = open_baka(&services).await;
        let (ch, generation) = h.add_account_kind("telegram").await;
        h.pair(ch, "dedup", PairingDecision::Approved, None).await;

        // 1. Desktop creates open choice card D1 at sequence 1.
        let card_send = gateway_mutate(
            &services,
            "send",
            json!({
                "sessionId": baka,
                "message": "send inline choice single",
                "backend": h.backend,
            }),
        )
        .await;
        wait_baka_outbox_past(&services, &baka, 0).await;
        wait_baka_run_completed(&services, &baka, card_send["messageId"].as_str().unwrap()).await;

        // 2. IM user starts Run A ("hold active run for steer choice") and pauses in flight.
        let seq_a = h
            .accepted_dm(
                ch,
                generation,
                "dedup",
                "hold active run for steer choice",
                "tok-dd1",
            )
            .await;
        script.wait_held(1).await;

        // 3. Same IM user replies "D1 1", which steers into the SAME Run A (same turn_id + recipient).
        let seq_choice = h
            .accepted_dm(ch, generation, "dedup", "D1 1", "tok-dd2")
            .await;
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
        //    respondBakaChoice under seq_crash's real operation_id so RootStore holds the genuine
        //    agent-consumer caller intent + settled Resolved { message_id } receipt and Baka
        //    outbox seq 2 holds the real follow-up reply.
        let (host1, services1) = h.open_host().await;
        let baka = open_baka(&services1).await;
        let (ch, generation) = h.add_account().await;
        h.pair(ch, "crash", PairingDecision::Approved, None).await;

        let card_send = gateway_mutate(
            &services1,
            "send",
            json!({
                "sessionId": baka,
                "message": "send inline choice single",
                "backend": h.backend,
            }),
        )
        .await;
        wait_baka_outbox_past(&services1, &baka, 0).await;
        wait_baka_run_completed(&services1, &baka, card_send["messageId"].as_str().unwrap()).await;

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
        //    exact post-crash state between respondBakaChoice commit and channel_inbox_submitted:
        //    status='queued', session_id=baka, outbox_cursor=1, agent_message_id=NULL — while D1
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
        //    Resolved { message_id }, attach channel_inbox_submitted, and deliver Baka's real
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
            "crash recovery must replay Resolved and forward real Baka reply, not already-resolved: {recovered:?}"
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
                    && item.text.contains("Choice D1 is already resolved")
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
        let baka = open_baka(&services).await;
        let (ch, generation) = h.add_account_kind("telegram").await;
        h.pair(ch, "steernow", PairingDecision::Approved, None)
            .await;

        // 1. Desktop creates open choice card D1 at baka_outbox_sequence = 1.
        let card_send = gateway_mutate(
            &services,
            "send",
            json!({
                "sessionId": baka,
                "message": "send inline choice single",
                "backend": h.backend,
            }),
        )
        .await;
        wait_baka_outbox_past(&services, &baka, 0).await;
        wait_baka_run_completed(&services, &baka, card_send["messageId"].as_str().unwrap()).await;

        // 2. Desktop starts Run A and holds at Hold #1.
        let run_a = gateway_mutate(
            &services,
            "send",
            json!({
                "sessionId": baka,
                "message": "hold active run for steer now test",
                "backend": h.backend,
            }),
        )
        .await;
        script.wait_held(1).await;

        // 3. IM sends ordinary queued message B (inbox seq 1, delivery="queue" -> TurnState::Pending).
        let seq_b = h
            .accepted_dm(ch, generation, "steernow", "steer-now queued B", "tok-sn1")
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
            .accepted_dm(ch, generation, "steernow", "D1 1", "tok-sn2")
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

        // 5. Release Hold #1: Run A consumes steered D1 1, emits SendUser X (baka_outbox_sequence=2),
        //    and holds at Hold #2 while seq_choice forwards X to IM ahead of queued B!
        script.release.notify_one();
        tokio::time::timeout(Duration::from_secs(20), script.after_x.notified())
            .await
            .expect("the model did not receive the result of SendUser X");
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
        let queue = gateway_query(&services, "queue", json!({ "sessionId": baka })).await;
        let promoted = gateway_mutate(
            &services,
            "editQueue",
            json!({
                "sessionId": baka,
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

        // 7. Release Hold #2: Run A drains promoted B, emits SendUser Y (baka_outbox_sequence=3),
        //    and terminates. Both seq_b and seq_choice must complete, with X delivered EXACTLY ONCE
        //    and Y delivered EXACTLY ONCE!
        script.release_after_x.notify_one();
        let delivered = h.wait_completed(ch, generation, &[seq_b, seq_choice]).await;
        wait_baka_run_completed(&services, &baka, run_a["messageId"].as_str().unwrap()).await;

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
            "X (baka_outbox_sequence=2) must be delivered strictly ONCE after Steer-now promotion: {delivered:?}"
        );
        assert_eq!(
            y_items.len(),
            1,
            "Y (baka_outbox_sequence=3) must be delivered strictly ONCE after Steer-now promotion: {delivered:?}"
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
        let baka = open_baka(&services).await;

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

        let baka_stored = h
            .store
            .get_session::<StoredSessionConfiguration>(&baka)
            .await
            .expect("get baka")
            .expect("baka exists")
            .configuration;

        let make_session = |title: &str, parent: Option<&str>, watch: bool| {
            let h_store = h.store.clone();
            let owner = owner.clone();
            let base = baka_stored.clone();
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
                        .baka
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

        // Seed 12 watched Baka workers (plus archived and unrelated sessions) with 0 pending interactions.
        let mut idle_workers = Vec::new();
        for idx in 0..12 {
            idle_workers.push(make_session(&format!("Idle Worker {idx}"), Some(&baka), true).await);
        }
        let w_child = make_session("Worker Alpha", Some(&baka), true).await;
        let w_child_2 = make_session("Worker Beta", Some(&baka), true).await;
        let w_unwatched = make_session("Worker Unwatched", Some(&baka), false).await;
        let w_archived = make_session("Worker Archived", Some(&baka), true).await;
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
                        client_mcp: None,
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
                    work_facts_delta: None,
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

        let baka_run = admit_and_hold(&baka, 200).await;
        let child_run = admit_and_hold(&w_child, 201).await;
        let child_2_run = admit_and_hold(&w_child_2, 202).await;
        let unwatched_run = admit_and_hold(&w_unwatched, 203).await;
        let archived_run = admit_and_hold(&w_archived, 204).await;
        let unrelated_run = admit_and_hold(&s_unrelated, 205).await;

        establish(
            baka_run,
            &baka,
            "req_baka",
            300,
            question("baka", "Baka question?"),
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

        // 2. Multi-pending collection includes Baka + watched child workers with titles,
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
                (baka.as_str(), "req_baka", None),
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
            &baka,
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
        let baka = open_baka(&services).await;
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

        // Start a real live Baka turn (held mid-turn by the mock script) so seq_later resolves to
        // TurnState::Running { turn_id, terminal: false }, while seq_head is queued behind it
        // (TurnState::Pending -> head_outcome == DispatchOutcome::Waiting).
        let later_msg = h.post(&services, &baka, "inflight", "queue").await;
        script.wait_held(1).await;
        let head_msg = h.post(&services, &baka, "head queued", "queue").await;

        let TurnState::Running {
            turn_id: later_turn_id,
            terminal: None,
            ..
        } = owner
            .channel_turn_state(&baka, &later_msg)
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
                .channel_inbox_prepare(h.deployment, ch, generation, seq_head, baka.clone(), 0)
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
                    baka.clone(),
                    head_msg,
                    0,
                )
                .await
                .expect("submit head")
        );
        assert!(
            h.config
                .channel_inbox_prepare(h.deployment, ch, generation, seq_later, baka.clone(), 0)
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
                    baka.clone(),
                    later_msg,
                    0,
                )
                .await
                .expect("submit later")
        );

        // Seed 2 Baka outbox entries for baka:
        // - seq 1 belongs to another turn -> calls channel_inbox_advance(seq_later, 1, None)
        // - seq 2 belongs to later_turn_id -> calls channel_outbox_enqueue(seq_later, 2, ...)
        let head_record = owner
            .baka
            .storage
            .read(format!("outbox/{baka}/head"))
            .await
            .expect("read outbox head");
        owner
            .baka
            .storage
            .batch(vec![
                Mutation {
                    key: format!("outbox/{baka}/head"),
                    expected_revision: head_record.map(|r| r.revision),
                    data: Data::Present(json!({ "through": 2 })),
                },
                Mutation {
                    key: format!("outbox/{baka}/message/{:020}", 1u64),
                    expected_revision: None,
                    data: Data::Present(
                        serde_json::to_value(BakaMessage {
                            worker_result: None,
                            discovery: None,
                            sequence: 1,
                            message_id: "m-other".into(),
                            index: 0,
                            text: "other turn".into(),
                            attachments: Vec::new(),
                            choices: None,
                            at: 1_000,
                            turn_id: Some("other-turn".into()),
                            handoff: None,
                            reply_to_message_id: None,
                        })
                        .expect("baka message 1"),
                    ),
                },
                Mutation {
                    key: format!("outbox/{baka}/message/{:020}", 2u64),
                    expected_revision: None,
                    data: Data::Present(
                        serde_json::to_value(BakaMessage {
                            worker_result: None,
                            discovery: None,
                            sequence: 2,
                            message_id: "m-later".into(),
                            index: 0,
                            text: "later reply".into(),
                            attachments: Vec::new(),
                            choices: None,
                            at: 1_001,
                            turn_id: Some(later_turn_id),
                            handoff: None,
                            reply_to_message_id: None,
                        })
                        .expect("baka message 2"),
                    ),
                },
            ])
            .await
            .expect("seed baka outbox messages");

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

        let route_store = ChannelRouteStore::new(owner.store.clone(), owner.prefix.clone());
        let outcome = owner
            .dispatch_pending_once(&account, &route_store, seq_later, &CancellationToken::new())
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
        let baka = open_baka(&services).await;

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

        // Start Alice's private live turn on Baka (held mid-turn by mock script).
        let alice_msg = h.post(&services, &baka, "inflight", "queue").await;
        script.wait_held(1).await;
        let gate = owner.producer_gate.lock().await;
        let seq_alice = h
            .accepted(ch, generation, "alice", "private payroll", "tok-alice-1")
            .await;
        assert!(
            h.config
                .channel_inbox_prepare(h.deployment, ch, generation, seq_alice, baka.clone(), 0)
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
                    baka.clone(),
                    alice_msg.clone(),
                    0,
                )
                .await
                .expect("submit alice")
        );

        let alice_run = owner
            .durable
            .latest_run(baka.clone())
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
                            session_id: baka.clone(),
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
                &baka,
                "req_alice_private",
                InteractionOutcome::QuestionAnswer {
                    answers: vec![Some("Approve".into())],
                    committed_at: 501,
                },
            )
            .await
            .expect("answer Alice question on desktop");
        // Release the held model response and wait until Alice's Baka run reaches a terminal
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
    async fn real_owner_baka_choice_snapshots_survive_tool_continuation_and_dismissal() {
        use crate::owner::settings_test_support::assert_choice_receipt;

        fn snapshots(messages: &[(NormalizedRole, String)]) -> Vec<Value> {
            messages
                .iter()
                .filter(|(role, text)| {
                    *role == NormalizedRole::User && text.contains("<open_choices>")
                })
                .map(|(_, text)| {
                    let (origin, body) = text.split_once('\n').unwrap();
                    assert!(origin.ends_with(r#"{"kind":"work_facts_delta"}]"#));
                    let data = body
                        .strip_prefix("<open_choices>\n")
                        .unwrap()
                        .strip_suffix("\n</open_choices>")
                        .unwrap();
                    serde_json::from_str(data).unwrap()
                })
                .collect()
        }

        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new(&mock).await;
        let (host, services) = h.open_host().await;
        let baka = open_baka(&services).await;
        let turn = async |message: &str| {
            let start = script.recorded_requests.lock().unwrap().len();
            let sent = gateway_mutate(
                &services,
                "send",
                json!({"sessionId": baka, "message": message, "backend": h.backend}),
            )
            .await;
            wait_baka_run_completed(&services, &baka, sent["messageId"].as_str().unwrap()).await;
            start
        };
        let open = async || {
            gateway_query(
                &services,
                "bakaOutbox",
                json!({"sessionId": baka, "limit": 0}),
            )
            .await["openChoices"]
                .take()
        };

        let first = turn("send single action card").await;
        wait_baka_outbox_past(&services, &baka, 0).await;
        let cards = open().await;
        assert_eq!(cards[0]["sequence"], 1);
        assert_eq!(cards[0]["choices"]["id"], "manual_dns");
        assert_eq!(cards[0]["choices"]["allowOther"], false);
        assert_eq!(
            cards[0]["choices"]["options"],
            json!([{"id":"done","label":"Done"}])
        );
        let mut history = vec![cards];
        {
            let reqs = script.recorded_requests.lock().unwrap();
            let tools = script.recorded_tools.lock().unwrap();
            assert!(tools[first].iter().any(|t| t == "DismissChoice"));
            assert!(snapshots(&reqs[first]).is_empty());
            let receipt = reqs[first + 1].last().unwrap();
            assert_eq!(receipt.0, NormalizedRole::Tool);
            assert_choice_receipt(&receipt.1, "manual_dns", 1);
        }

        let observed = gateway_query(&services, "observe", json!({ "sessionId": baka })).await;
        let source_run = observed["latestRunId"].as_str().expect("latestRunId");
        let execution = gateway_query(
            &services,
            "execution",
            json!({ "sessionId": baka, "runId": source_run }),
        )
        .await;
        let continued = gateway_mutate(
            &services,
            "continueRun",
            json!({
                "sessionId": baka,
                "sourceRunId": source_run,
                "sourceHighWater": execution["execution"]["highWater"],
                "model": h.backend,
                "thinkingLevel": null
            }),
        )
        .await;
        assert_eq!(continued["kind"], "started", "{continued}");
        let cont_run_id = continued["execution"]["runId"]
            .as_str()
            .expect("continued runId");
        let mut cont_done = false;
        for _ in 0..100 {
            let ex = gateway_query(
                &services,
                "execution",
                json!({ "sessionId": baka, "runId": cont_run_id }),
            )
            .await;
            let state = ex["execution"]["state"]["kind"].as_str().unwrap_or("");
            if !matches!(state, "admitted" | "running" | "waiting") {
                assert_eq!(state, "completed", "{ex}");
                cont_done = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(cont_done, "continueRun did not complete in time");

        assert!(
            script.recorded_requests.lock().unwrap()[first..]
                .iter()
                .all(|request| snapshots(request).is_empty())
        );
        let _ = crate::owner::driver_model::take_session_prefix_stats(&baka);
        let dismiss = turn("dismiss dns via tool").await;
        {
            let reqs = script.recorded_requests.lock().unwrap();
            let initial = &reqs[dismiss];
            let continuation = &reqs[dismiss + 1];
            let tail = initial.last().unwrap();
            assert_eq!(tail.0, NormalizedRole::User);
            assert!(tail.1.ends_with("</open_choices>"));
            assert_eq!(snapshots(initial), history);
            assert!(continuation.starts_with(initial));
            assert_eq!(snapshots(continuation), history);
            let result = continuation.last().unwrap();
            assert_eq!(result.0, NormalizedRole::Tool);
            assert!(
                result
                    .1
                    .contains("Dismissed open choice 'manual_dns' (seq 1)")
            );
        }
        let prefix_stats = crate::owner::driver_model::take_session_prefix_stats(&baka);
        assert!(
            prefix_stats.wire_hits >= 1 && prefix_stats.wire_misses == 0,
            "choice snapshot must hit wire_prefix without misses: {prefix_stats:?}"
        );

        let reused = turn("send single action card").await;
        wait_baka_outbox_past(&services, &baka, 1).await;
        history.push(json!([]));
        {
            let reqs = script.recorded_requests.lock().unwrap();
            assert_eq!(snapshots(&reqs[reused]), history);
            assert_eq!(snapshots(&reqs[reused + 1]), history);
            let receipt = reqs[reused + 1].last().unwrap();
            assert_eq!(receipt.0, NormalizedRole::Tool);
            assert_choice_receipt(&receipt.1, "manual_dns", 2);
        }
        let cards = open().await;
        assert_eq!(cards[0]["sequence"], 2);
        assert_eq!(cards[0]["choices"]["id"], "manual_dns");
        history.push(cards);
        let shown = turn("check choices").await;
        assert_eq!(
            snapshots(&script.recorded_requests.lock().unwrap()[shown]),
            history
        );

        let calls_before_rpc = script.calls.load(Ordering::SeqCst);
        let dismissed = gateway_mutate(
            &services,
            "dismissBakaChoice",
            json!({
                "sessionId": baka,
                "sequence": 2,
                "choiceId": "manual_dns",
                "reason": "Handled manually"
            }),
        )
        .await;
        assert_eq!(dismissed["kind"], "dismissed", "{dismissed}");
        assert_eq!(dismissed["resolution"]["dismissedBy"], "user");
        assert_eq!(script.calls.load(Ordering::SeqCst), calls_before_rpc);

        // Answering a dismissed card returns already_resolved with dismissedBy set (never wakes Baka).
        let late_resp = gateway_mutate(
            &services,
            "respondBakaChoice",
            json!({
                "sessionId": baka,
                "sequence": 2,
                "choiceId": "manual_dns",
                "selectedOptionIds": ["done"]
            }),
        )
        .await;
        assert_eq!(late_resp["kind"], "already_resolved", "{late_resp}");
        assert_eq!(late_resp["resolution"]["dismissedBy"], "user");
        assert_eq!(script.calls.load(Ordering::SeqCst), calls_before_rpc);

        assert!(open().await.as_array().is_none_or(Vec::is_empty));
        history.push(json!([]));
        let closed = turn("check choices after dismissal").await;
        let unchanged = turn("check choices again").await;
        {
            let reqs = script.recorded_requests.lock().unwrap();
            assert_eq!(snapshots(&reqs[closed]), history);
            assert_eq!(snapshots(&reqs[unchanged]), history);
            assert!(
                reqs[unchanged]
                    .last()
                    .unwrap()
                    .1
                    .ends_with("check choices again")
            );
        }

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_channel_bridge_degrades_spec_blocks_for_channels_without_mutating_baka_outbox()
     {
        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new(&mock).await;
        let _ = script.backend.set(h.backend.clone());
        let (host, services) = h.open_host().await;
        let baka = open_baka(&services).await;
        let (ch, generation) = h.add_account().await;
        h.pair(ch, "im", PairingDecision::Approved, Some(true))
            .await;

        // 1. Reply path: composite spec dashboard + verbatim json fence + inline choice card
        let seq = h
            .accepted(ch, generation, "im", "send spec dashboard", "tok-spec-1")
            .await;
        let items = h.wait_completed(ch, generation, &[seq]).await;
        assert_eq!(items.len(), 1);
        let channel_text = &items[0].text;
        assert!(channel_text.contains("集群巡检完成："), "{channel_text}");
        assert!(!channel_text.contains("```spec"), "{channel_text}");
        assert!(!channel_text.contains("\"op\":\"add\""), "{channel_text}");
        assert!(
            channel_text.contains("- 活跃会话: 128 (+12% ↑)"),
            "{channel_text}"
        );
        assert!(
            channel_text.contains("- P95 延迟: 42 ms (↓)"),
            "{channel_text}"
        );
        assert!(channel_text.contains("[核心服务]"), "{channel_text}");
        assert!(channel_text.contains("✓ Gateway: OK"), "{channel_text}");
        assert!(
            channel_text.contains("⚠ Worker: 42 queued"),
            "{channel_text}"
        );
        assert!(
            channel_text
                .contains("| Node | State |\n| --- | --- |\n| us-1 | Ready |\n| ap-1 | Warm |"),
            "{channel_text}"
        );
        assert!(
            channel_text.contains("```json\n{\"raw\": true}\n```"),
            "non-spec fenced block must remain verbatim: {channel_text}"
        );
        assert!(
            channel_text.contains("[Choice · D1 · Single choice]\nScale worker pool?"),
            "{channel_text}"
        );
        assert!(
            !channel_text.contains("dash_action"),
            "internal choice slug must stay hidden in channel fallback: {channel_text}"
        );
        h.ack(ch, generation, items[0].id, None).await;
        h.ack_feedback(ch, generation, seq).await;

        // 2. Proactive push path: Tabs + TabContent + ProgressBar degraded cleanly
        h.send(&services, &baka, "spawn worker spec_proactive")
            .await;
        let pushed = h
            .wait_pull(ch, generation, |items, _| !items.is_empty())
            .await;
        assert_eq!(pushed.len(), 1, "{pushed:?}");
        assert_eq!(pushed[0].inbox_sequence, None);
        let proactive_text = &pushed[0].text;
        assert!(
            proactive_text.contains("定时任务报告："),
            "{proactive_text}"
        );
        assert!(!proactive_text.contains("```spec"), "{proactive_text}");
        assert!(
            !proactive_text.contains("\"op\":\"add\""),
            "{proactive_text}"
        );
        assert!(
            proactive_text.contains("### 摘要\n全部批处理任务已完成"),
            "{proactive_text}"
        );
        assert!(
            proactive_text.contains("### 进度\n归档进度: [████████░░] 80% (8/10)"),
            "{proactive_text}"
        );

        // 3. Native Baka outbox (used by Desktop / TUI) retains the untouched original spec blocks
        let outbox = gateway_query(
            &services,
            "bakaOutbox",
            json!({ "sessionId": baka, "after": 0, "limit": 20 }),
        )
        .await;
        let messages = outbox["messages"]
            .as_array()
            .expect("bakaOutbox messages array");
        assert!(
            messages.iter().any(|m| {
                m["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("```spec") && t.contains("\"op\":\"add\""))
            }),
            "native Baka outbox must keep raw spec block untouched: {outbox}"
        );

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_baka_choice_auto_expire_policy_change_sweeps_without_waking_baka() {
        use maka_agent_facts::configuration::policy::BakaChoiceAutoExpire;

        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new(&mock).await;
        let (host, services, owner) = h.open_host_with_owner().await;
        let baka = open_baka(&services).await;

        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        let old_at = now_ms - 30 * 60 * 60 * 1_000;
        let fresh_at = now_ms - 5 * 60 * 1_000;
        let mk_prompt = |id: &str| crate::contract::BakaChoicePrompt {
            id: id.into(),
            prompt: format!("Decision {id}"),
            mode: crate::contract::BakaChoiceMode::Single,
            options: vec![crate::contract::BakaChoiceOption {
                id: "yes".into(),
                label: "Yes".into(),
                description: None,
            }],
            allow_other: false,
            resolution: None,
        };
        let prefix = baka
            .rsplit_once('_')
            .map(|(head, _)| format!("{head}_"))
            .expect("baka session prefix");
        let storage = maka_host_runtime::storage::Storage::new(
            h.store.clone(),
            prefix,
            maka_plugin_core::storage::Namespace::new(
                "maka.baka",
                maka_plugin_core::scope::Scope::Profile,
            )
            .unwrap(),
        );
        let data = h.store.data_writer().unwrap();
        let mut mutations = Vec::new();
        for (seq, id, at) in [(1u64, "old_card", old_at), (2u64, "fresh_card", fresh_at)] {
            mutations.push(maka_plugin_core::storage::Mutation {
                key: format!("outbox/{baka}/message/{seq:020}"),
                expected_revision: None,
                data: maka_plugin_core::storage::Data::Present(
                    serde_json::to_value(crate::contract::BakaMessage {
                        worker_result: None,
                        discovery: None,
                        sequence: seq,
                        message_id: format!("m-{seq}"),
                        index: 0,
                        text: format!("Msg {seq}"),
                        attachments: Vec::new(),
                        choices: Some(mk_prompt(id)),
                        at,
                        turn_id: Some(format!("turn-{seq}")),
                        handoff: None,
                        reply_to_message_id: None,
                    })
                    .unwrap(),
                ),
            });
        }
        mutations.push(maka_plugin_core::storage::Mutation {
            key: format!("outbox/{baka}/head"),
            expected_revision: None,
            data: maka_plugin_core::storage::Data::Present(json!({ "through": 2 })),
        });
        data.write(storage.prepare_statement(mutations, &data).unwrap())
            .await
            .unwrap();

        let calls_before = script.calls.load(Ordering::SeqCst);
        let before = gateway_query(
            &services,
            "bakaOutbox",
            json!({ "sessionId": baka, "after": 0, "limit": 10 }),
        )
        .await;
        assert_eq!(
            before["openChoices"].as_array().unwrap().len(),
            2,
            "{before}"
        );
        assert_eq!(script.calls.load(Ordering::SeqCst), calls_before);

        let mut baka_changes = owner.baka_changes();
        baka_changes.borrow_and_update();

        let rev = h.config.runtime_policy().await.unwrap().revision;
        assert_eq!(
            h.config
                .set_baka_choice_auto_expire(rev, BakaChoiceAutoExpire::After24h)
                .await
                .unwrap(),
            maka_agent_facts::configuration::policy::RuntimePolicyMutationResult::Committed {
                revision: rev + 1
            }
        );

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        let persisted = loop {
            if let Some(msg) = owner.baka.outbox_message(&baka, 1).await.unwrap()
                && msg
                    .choices
                    .as_ref()
                    .and_then(|c| c.resolution.as_ref())
                    .is_some()
            {
                break msg;
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            assert!(
                !remaining.is_zero(),
                "expected background watcher to persist expired card without lazy bakaOutbox sweep"
            );
            tokio::time::timeout(remaining, baka_changes.changed())
                .await
                .expect("expected baka_changes notification from background expiry watcher")
                .expect("baka_changes channel closed");
        };
        let persisted_res = persisted
            .choices
            .as_ref()
            .and_then(|c| c.resolution.as_ref())
            .expect("persisted resolution");
        assert_eq!(
            persisted_res.dismissed_by,
            Some(crate::contract::BakaChoiceDismissActor::System)
        );
        assert_eq!(persisted_res.note.as_deref(), Some("Expired after 24h"));
        assert_eq!(persisted_res.message_id, None);
        assert_eq!(persisted_res.turn_id, None);

        let after = gateway_query(
            &services,
            "bakaOutbox",
            json!({ "sessionId": baka, "after": 0, "limit": 10 }),
        )
        .await;
        assert_eq!(after["openChoices"].as_array().unwrap().len(), 1, "{after}");
        assert_eq!(after["openChoices"][0]["sequence"], 2);
        assert_eq!(after["openChoices"][0]["choices"]["id"], "fresh_card");
        let expired_msg = &after["messages"][0];
        assert_eq!(expired_msg["sequence"], 1);
        assert_eq!(
            expired_msg["choices"]["resolution"]["dismissedBy"],
            "system"
        );
        assert_eq!(
            expired_msg["choices"]["resolution"]["note"],
            "Expired after 24h"
        );
        assert!(expired_msg["choices"]["resolution"]["messageId"].is_null());
        assert!(expired_msg["choices"]["resolution"]["turnId"].is_null());

        let rev_after = after["choiceResolution"]["revision"].as_u64().unwrap();
        let again = gateway_query(
            &services,
            "bakaOutbox",
            json!({ "sessionId": baka, "after": 0, "limit": 10 }),
        )
        .await;
        assert_eq!(
            again["choiceResolution"]["revision"].as_u64(),
            Some(rev_after)
        );
        assert_eq!(
            script.calls.load(Ordering::SeqCst),
            calls_before,
            "auto-expiring choices must never wake the Baka"
        );

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_baka_choice_respond_rejects_expired_card_without_waking_baka() {
        use maka_agent_facts::configuration::policy::BakaChoiceAutoExpire;

        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new(&mock).await;
        let rev = h.config.runtime_policy().await.unwrap().revision;
        assert_eq!(
            h.config
                .set_baka_choice_auto_expire(rev, BakaChoiceAutoExpire::After24h)
                .await
                .unwrap(),
            maka_agent_facts::configuration::policy::RuntimePolicyMutationResult::Committed {
                revision: rev + 1
            }
        );
        let (host, services, owner) = h.open_host_with_owner().await;
        let baka = open_baka(&services).await;

        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        let old_at = now_ms - 30 * 60 * 60 * 1_000;
        let prefix = baka
            .rsplit_once('_')
            .map(|(head, _)| format!("{head}_"))
            .expect("baka session prefix");
        let storage = maka_host_runtime::storage::Storage::new(
            h.store.clone(),
            prefix,
            maka_plugin_core::storage::Namespace::new(
                "maka.baka",
                maka_plugin_core::scope::Scope::Profile,
            )
            .unwrap(),
        );
        let data = h.store.data_writer().unwrap();
        let prompt = crate::contract::BakaChoicePrompt {
            id: "stale_card".into(),
            prompt: "Stale decision".into(),
            mode: crate::contract::BakaChoiceMode::Single,
            options: vec![crate::contract::BakaChoiceOption {
                id: "yes".into(),
                label: "Yes".into(),
                description: None,
            }],
            allow_other: false,
            resolution: None,
        };
        let mutations = vec![
            maka_plugin_core::storage::Mutation {
                key: format!("outbox/{baka}/message/{:020}", 1u64),
                expected_revision: None,
                data: maka_plugin_core::storage::Data::Present(
                    serde_json::to_value(crate::contract::BakaMessage {
                        worker_result: None,
                        discovery: None,
                        sequence: 1,
                        message_id: "m-1".into(),
                        index: 0,
                        text: "Stale msg".into(),
                        attachments: Vec::new(),
                        choices: Some(prompt),
                        at: old_at,
                        turn_id: Some("turn-1".into()),
                        handoff: None,
                        reply_to_message_id: None,
                    })
                    .unwrap(),
                ),
            },
            maka_plugin_core::storage::Mutation {
                key: format!("outbox/{baka}/head"),
                expected_revision: None,
                data: maka_plugin_core::storage::Data::Present(json!({ "through": 1 })),
            },
        ];
        data.write(storage.prepare_statement(mutations, &data).unwrap())
            .await
            .unwrap();

        let before_msg = owner.baka.outbox_message(&baka, 1).await.unwrap().unwrap();
        assert!(before_msg.choices.unwrap().resolution.is_none());

        let calls_before = script.calls.load(Ordering::SeqCst);
        let response = gateway_mutate(
            &services,
            "respondBakaChoice",
            json!({
                "sessionId": baka,
                "sequence": 1,
                "choiceId": "stale_card",
                "selectedOptionIds": ["yes"],
            }),
        )
        .await;
        assert_eq!(response["kind"], "already_resolved", "{response}");
        assert_eq!(response["sequence"], 1);
        assert_eq!(response["choiceId"], "stale_card");
        assert_eq!(response["resolution"]["dismissedBy"], "system");
        assert_eq!(response["resolution"]["note"], "Expired after 24h");
        assert!(response["resolution"]["messageId"].is_null());
        assert!(response["resolution"]["turnId"].is_null());
        assert!(response["choiceResolutionRevision"].as_u64().is_some());

        let persisted = owner.baka.outbox_message(&baka, 1).await.unwrap().unwrap();
        let persisted_res = persisted
            .choices
            .unwrap()
            .resolution
            .expect("expired card should be persisted as dismissed");
        assert_eq!(
            persisted_res.dismissed_by,
            Some(crate::contract::BakaChoiceDismissActor::System)
        );
        assert_eq!(persisted_res.note.as_deref(), Some("Expired after 24h"));
        assert!(owner.baka.open_choices(&baka).await.unwrap().is_empty());

        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert_eq!(
            script.calls.load(Ordering::SeqCst),
            calls_before,
            "responding to an expired card must never enqueue a message or wake the Baka"
        );

        retire(&host).await;
        h.finish(mock).await;
    }

    #[test]
    fn channel_command_parsing_and_dm_boundary_matrix() {
        use continue_session::{ChannelCommand, format_relative_time};

        assert_eq!(
            parse_channel_command("/continue"),
            Some(ChannelCommand::ContinueList)
        );
        assert_eq!(
            parse_channel_command("  /CONTINUE@MakaBaka  "),
            Some(ChannelCommand::ContinueList)
        );
        assert_eq!(
            parse_channel_command("/continue 2"),
            Some(ChannelCommand::ContinueSelect(2))
        );
        assert_eq!(
            parse_channel_command("/continue@mybot 5"),
            Some(ChannelCommand::ContinueSelect(5))
        );
        assert_eq!(
            parse_channel_command("/continue 0"),
            Some(ChannelCommand::ContinueInvalidArg)
        );
        assert_eq!(
            parse_channel_command("/continue abc"),
            Some(ChannelCommand::ContinueInvalidArg)
        );
        assert_eq!(
            parse_channel_command("/continue 1 extra"),
            Some(ChannelCommand::ContinueInvalidArg)
        );
        assert_eq!(
            parse_channel_command("/continue back"),
            Some(ChannelCommand::ReturnToBaka)
        );
        assert_eq!(
            parse_channel_command("/continue reset"),
            Some(ChannelCommand::ReturnToBaka)
        );
        assert_eq!(
            parse_channel_command("/baka"),
            Some(ChannelCommand::ReturnToBaka)
        );
        assert_eq!(
            parse_channel_command("/baka@makabaka"),
            Some(ChannelCommand::ReturnToBaka)
        );
        assert_eq!(parse_channel_command("/help"), None);
        assert_eq!(parse_channel_command("continue 2"), None);
        assert_eq!(parse_channel_command("/baka extra"), None);

        // Telegram DM vs group/supergroup/topic
        assert!(is_direct_message_target(
            "telegram",
            "1001",
            "1001",
            &json!({"kind": "telegram", "chatId": "1001", "chatType": "private", "messageId": 1})
        ));
        assert!(is_direct_message_target(
            "telegram",
            "1001",
            "1001",
            &json!({"kind": "telegram", "chatId": "1001"})
        ));
        assert!(!is_direct_message_target(
            "telegram",
            "-100555",
            "1001",
            &json!({"kind": "telegram", "chatId": "-100555", "chatType": "supergroup", "messageId": 2})
        ));
        assert!(!is_direct_message_target(
            "telegram",
            "-100555:topic:9",
            "1001",
            &json!({"kind": "telegram", "chatId": "-100555"})
        ));

        // Discord DM vs guild
        assert!(is_direct_message_target(
            "discord",
            "dm-1",
            "u-1",
            &json!({"channelId": "dm-1", "guildId": null, "messageId": "m-1"})
        ));
        assert!(!is_direct_message_target(
            "discord",
            "ch-1",
            "u-1",
            &json!({"channelId": "ch-1", "guildId": "g-1", "messageId": "m-1"})
        ));
        assert!(!is_direct_message_target(
            "discord",
            "dm-1",
            "u-1",
            &json!({})
        ));

        // Slack im vs channel/mpim
        assert!(is_direct_message_target(
            "slack",
            "D100",
            "U100",
            &json!({"kind": "slack", "channel": "D100", "channelType": "im", "messageTs": "1.1"})
        ));
        assert!(!is_direct_message_target(
            "slack",
            "C100",
            "U100",
            &json!({"kind": "slack", "channel": "C100", "channelType": "channel", "messageTs": "1.1"})
        ));
        assert!(!is_direct_message_target(
            "slack",
            "G100",
            "U100",
            &json!({"kind": "slack", "channel": "G100", "channelType": "mpim", "messageTs": "1.1"})
        ));

        // Feishu & DingTalk p2p vs group
        assert!(is_direct_message_target(
            "feishu",
            "oc_1",
            "ou_1",
            &json!({"chatId": "oc_1", "receiveIdType": "chat_id", "chatType": "p2p"})
        ));
        assert!(!is_direct_message_target(
            "feishu",
            "oc_g",
            "ou_1",
            &json!({"chatId": "oc_g", "receiveIdType": "chat_id", "chatType": "group"})
        ));
        assert!(!is_direct_message_target(
            "feishu",
            "oc_1",
            "ou_1",
            &json!({"chatId": "oc_1", "receiveIdType": "chat_id"})
        ));
        assert!(is_direct_message_target(
            "dingtalk",
            "cid_1",
            "u_1",
            &json!({"conversationId": "cid_1", "chatType": "p2p", "senderId": "u_1"})
        ));
        assert!(!is_direct_message_target(
            "dingtalk",
            "cid_g",
            "u_1",
            &json!({"conversationId": "cid_g", "chatType": "group", "senderId": "u_1"})
        ));

        // WeChat personal DM vs mismatch, and unknown channel fail-closed
        assert!(is_direct_message_target(
            "wechat",
            "wx_u1",
            "wx_u1",
            &json!({"kind": "wechat_ilink", "userId": "wx_u1", "contextToken": "ctx"})
        ));
        assert!(!is_direct_message_target(
            "wechat",
            "wx_room",
            "wx_u1",
            &json!({"kind": "wechat_ilink", "userId": "wx_u1", "contextToken": "ctx"})
        ));
        assert!(!is_direct_message_target(
            "unknown.channel",
            "c1",
            "u1",
            &json!({"chatType": "private"})
        ));

        assert_eq!(
            format_relative_time(100_000, 120_000, Language::EN),
            "just now"
        );
        assert_eq!(
            format_relative_time(100_000, 400_000, Language::EN),
            "5m ago"
        );
        assert_eq!(
            format_relative_time(100_000, 400_000, Language::ZH_CN),
            "5分钟前"
        );

        // When switched away from an old session with a pending Permissions approval
        // (matches_current_route == false => is_active_turn = false, bare_reply_eligible = false),
        // ordinary chat passes through as NotInteractive instead of NeedExplicitCommand,
        // while an explicit #<short_id> allow still resolves the old approval.
        let perm_record = InteractionRecord {
            execution: maka_agent_facts::durable::ExecutionIdentity {
                session_id: "old-session".into(),
                turn_id: "turn-old".into(),
                run_id: maka_agent_facts::durable::RunId::new(),
            },
            request_id: "req-perm-old".into(),
            created_at: 1_000,
            request: InteractionRequest::Permissions {
                target: maka_agent_facts::durable::AuthorizationObligation::Tool {
                    tool: maka_agent_facts::durable::ToolKey {
                        attempt: maka_agent_facts::durable::ModelAttemptId::new(),
                        call: "tool-perm-old".into(),
                    },
                },
                tool_use_id: Some("tool-perm-old".into()),
                basis: maka_sandbox::workspace::PermissionBasis {
                    boundary_revision: 1,
                    binding: maka_sandbox::workspace::BindingStamp {
                        id: Uuid::new_v4(),
                        permission_epoch: 1,
                    },
                },
                request: maka_agent_facts::interaction::PermissionRequest {
                    reason: "old session permission".into(),
                    command: None,
                    permissions: maka_sandbox::grant::Permissions {
                        filesystem: Vec::new(),
                        network: maka_sandbox::Network::Allowed,
                    },
                    source: maka_agent_facts::interaction::PermissionSource::Processes,
                },
            },
            outcome: None,
        };
        let prompt = interactive::build_pending_prompt(perm_record, None, None, true);
        let assigned = interactive::assign_short_ids(vec![prompt]);
        let short_id = assigned[0].short_id.clone();
        let switched_away = vec![AddressablePrompt {
            assigned: assigned[0].clone(),
            is_active_turn: false,
            bare_reply_eligible: false,
        }];
        let now = Instant::now();
        assert!(matches!(
            interactive::parse_inbound_reply("hello new session", &switched_away, &[], now),
            ReplyDecision::NotInteractive
        ));
        assert!(matches!(
            interactive::parse_inbound_reply(
                &format!("#{short_id} allow"),
                &switched_away,
                &[],
                now,
            ),
            ReplyDecision::Respond { request_id, .. } if request_id == "req-perm-old"
        ));
    }

    #[tokio::test]
    async fn real_owner_channel_continue_lists_recent_desktop_sessions_switches_and_returns_to_baka()
     {
        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new(&mock).await;
        let (host, services, owner) = h.open_host_with_owner().await;
        let baka = open_baka(&services).await;
        let workspace = json!({"kind": "session", "sessionId": baka});

        // Create 6 ordinary desktop sessions so we can assert top-5 cap + recency order.
        let mut desktop_ids = Vec::new();
        for idx in 1..=6 {
            let title = format!("Desktop Task {idx}");
            let created = gateway_mutate(
                &services,
                "create",
                json!({
                    "title": title,
                    "workspace": workspace,
                    "labels": [],
                    "backend": h.backend,
                }),
            )
            .await;
            let sid = created["session"]["id"].as_str().unwrap().to_owned();
            let msg_id = h
                .post(&services, &sid, &format!("seed context {idx}"), "queue")
                .await;
            wait_baka_run_completed(&services, &sid, &msg_id).await;
            desktop_ids.push(sid);
            tokio::time::sleep(Duration::from_millis(15)).await;
        }

        // Create excluded sessions: archived, incognito, room, and worker child.
        let archived_created = gateway_mutate(
            &services,
            "create",
            json!({
                "title": "Secret Archived Session",
                "workspace": workspace,
                "labels": [],
                "backend": h.backend,
            }),
        )
        .await;
        let archived_id = archived_created["session"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let archived_rev = archived_created["session"]["revision"].as_u64().unwrap();
        gateway_mutate(
            &services,
            "changeSession",
            json!({
                "sessionId": archived_id,
                "expectedRevision": archived_rev,
                "action": "archive",
            }),
        )
        .await;

        let _incognito = gateway_mutate(
            &services,
            "create",
            json!({
                "title": "Secret Incognito Session",
                "workspace": workspace,
                "labels": [],
                "incognito": true,
                "backend": h.backend,
            }),
        )
        .await;

        let mut child_cfg = h
            .store
            .get_session::<StoredSessionConfiguration>(&baka)
            .await
            .expect("get baka stored")
            .expect("baka stored")
            .configuration;
        child_cfg.title = "Hidden Child Worker".into();
        child_cfg.parent_session_id = Some(baka.clone());
        let child_id = format!("{}{}", owner.prefix, Uuid::new_v4().simple());
        h.store
            .create_session(&child_id, &child_id, &child_cfg, 9_000_000_000_000)
            .await
            .expect("create hidden child session");

        let _room = gateway_mutate(
            &services,
            "create",
            json!({
                "kind": "room",
                "title": "Hidden Team Room",
                "workspace": workspace,
                "labels": [],
            }),
        )
        .await;

        let (ch, generation) = h.add_account_kind("telegram").await;
        assert!(matches!(
            h.config
                .pair_channel(
                    h.deployment,
                    Pair {
                        id: ch,
                        expected_revision: h.revision(ch).await,
                        conversation_id: "1001".into(),
                        sender_id: "1001".into(),
                        decision: PairingDecision::Approved,
                        proactive_enabled: Some(false),
                    },
                )
                .await
                .expect("pair telegram dm"),
            Updated::Applied { .. }
        ));

        let dm_target = |msg_id: i64| {
            json!({
                "kind": "telegram",
                "chatId": "1001",
                "chatType": "private",
                "messageId": msg_id,
            })
        };

        // 1. /continue lists top 5 recent desktop conversations and excludes Baka/Archived/Incognito/Room/Child.
        let Admission::Accepted {
            sequence: seq_list,
            feedback_stage,
        } = h
            .config
            .channel_admit(
                h.deployment,
                TEST_PROVIDER.into(),
                ch,
                generation,
                Incoming {
                    conversation_id: "1001".into(),
                    sender_id: "1001".into(),
                    external_message_id: "tg-cmd-1".into(),
                    text: "/continue".into(),
                    attachments: Vec::new(),
                    reply_target: dm_target(101),
                },
            )
            .await
            .expect("admit /continue")
        else {
            panic!("expected accepted /continue");
        };
        assert_eq!(feedback_stage, FeedbackStage::Accepted);

        let items = h.wait_completed(ch, generation, &[seq_list]).await;
        let list_item = items
            .iter()
            .find(|item| item.inbox_sequence == Some(seq_list))
            .expect("list reply");
        assert!(
            list_item.text.contains("1. Desktop Task 6"),
            "{}",
            list_item.text
        );
        assert!(
            list_item.text.contains("2. Desktop Task 5"),
            "{}",
            list_item.text
        );
        assert!(
            list_item.text.contains("5. Desktop Task 2"),
            "{}",
            list_item.text
        );
        assert!(
            !list_item.text.contains("Desktop Task 1"),
            "6th oldest must be capped: {}",
            list_item.text
        );
        assert!(
            !list_item.text.contains("Secret Archived Session"),
            "{}",
            list_item.text
        );
        assert!(
            !list_item.text.contains("Secret Incognito Session"),
            "{}",
            list_item.text
        );
        assert!(
            !list_item.text.contains("Hidden Child Worker"),
            "{}",
            list_item.text
        );
        assert!(
            !list_item.text.contains("Hidden Team Room"),
            "{}",
            list_item.text
        );
        assert!(list_item.text.contains("/baka"), "{}", list_item.text);

        // 2. Out-of-range selection returns clear hint without mutating route.
        let Admission::Accepted {
            sequence: seq_oob, ..
        } = h
            .config
            .channel_admit(
                h.deployment,
                TEST_PROVIDER.into(),
                ch,
                generation,
                Incoming {
                    conversation_id: "1001".into(),
                    sender_id: "1001".into(),
                    external_message_id: "tg-cmd-oob".into(),
                    text: "/continue 9".into(),
                    attachments: Vec::new(),
                    reply_target: dm_target(102),
                },
            )
            .await
            .expect("admit /continue 9")
        else {
            panic!("expected accepted /continue 9");
        };
        let items = h.wait_completed(ch, generation, &[seq_oob]).await;
        let oob_item = items
            .iter()
            .find(|item| item.inbox_sequence == Some(seq_oob))
            .expect("oob reply");
        assert!(
            oob_item.text.contains("1-5") || oob_item.text.contains("Invalid"),
            "{}",
            oob_item.text
        );

        // 3. /continue 2 switches to Desktop Task 5 (index 2 in most-recent list) with context hint.
        let Admission::Accepted {
            sequence: seq_switch,
            ..
        } = h
            .config
            .channel_admit(
                h.deployment,
                TEST_PROVIDER.into(),
                ch,
                generation,
                Incoming {
                    conversation_id: "1001".into(),
                    sender_id: "1001".into(),
                    external_message_id: "tg-cmd-switch".into(),
                    text: "/continue 2".into(),
                    attachments: Vec::new(),
                    reply_target: dm_target(103),
                },
            )
            .await
            .expect("admit /continue 2")
        else {
            panic!("expected accepted /continue 2");
        };
        let items = h.wait_completed(ch, generation, &[seq_switch]).await;
        let switch_item = items
            .iter()
            .find(|item| item.inbox_sequence == Some(seq_switch))
            .expect("switch reply");
        assert!(
            switch_item.text.contains("Desktop Task 5"),
            "{}",
            switch_item.text
        );
        assert!(
            switch_item
                .text
                .contains("desktop-session-reply: seed context 5"),
            "expected latest context preview: {}",
            switch_item.text
        );
        assert!(switch_item.text.contains("/baka"), "{}", switch_item.text);

        // 4. Subsequent message routes directly to Desktop Task 5 and forwards its reply back to IM.
        let Admission::Accepted {
            sequence: seq_msg1, ..
        } = h
            .config
            .channel_admit(
                h.deployment,
                TEST_PROVIDER.into(),
                ch,
                generation,
                Incoming {
                    conversation_id: "1001".into(),
                    sender_id: "1001".into(),
                    external_message_id: "tg-msg-desktop-1".into(),
                    text: "continue-check-alpha".into(),
                    attachments: Vec::new(),
                    reply_target: dm_target(104),
                },
            )
            .await
            .expect("admit desktop msg")
        else {
            panic!("expected accepted desktop msg");
        };
        let items = h.wait_completed(ch, generation, &[seq_msg1]).await;
        let msg1_item = items
            .iter()
            .find(|item| item.inbox_sequence == Some(seq_msg1))
            .expect("desktop reply");
        assert_eq!(
            msg1_item.text,
            "desktop-session-reply: continue-check-alpha"
        );

        // Verify route persists across Host restart.
        let target_task_5 = desktop_ids[4].clone();
        let route_store = ChannelRouteStore::new(owner.store.clone(), owner.prefix.clone());
        let (_, persisted) = route_store
            .load(ch, "1001", "1001")
            .await
            .expect("load persisted route");
        assert_eq!(
            persisted.target_session_id.as_deref(),
            Some(target_task_5.as_str())
        );

        drop(owner);
        retire(&host).await;
        let (host2, _services2) = h.open_host().await;

        let Admission::Accepted {
            sequence: seq_msg2, ..
        } = h
            .config
            .channel_admit(
                h.deployment,
                TEST_PROVIDER.into(),
                ch,
                generation,
                Incoming {
                    conversation_id: "1001".into(),
                    sender_id: "1001".into(),
                    external_message_id: "tg-msg-desktop-2".into(),
                    text: "continue-after-restart".into(),
                    attachments: Vec::new(),
                    reply_target: dm_target(105),
                },
            )
            .await
            .expect("admit post-restart msg")
        else {
            panic!("expected accepted post-restart msg");
        };
        let items = h.wait_completed(ch, generation, &[seq_msg2]).await;
        let msg2_item = items
            .iter()
            .find(|item| item.inbox_sequence == Some(seq_msg2))
            .unwrap_or_else(|| {
                panic!("post-restart desktop reply missing for seq {seq_msg2}; items={items:#?}")
            });
        assert_eq!(
            msg2_item.text,
            "desktop-session-reply: continue-after-restart"
        );

        // 5. /baka switches back to default Baka session.
        let Admission::Accepted {
            sequence: seq_baka, ..
        } = h
            .config
            .channel_admit(
                h.deployment,
                TEST_PROVIDER.into(),
                ch,
                generation,
                Incoming {
                    conversation_id: "1001".into(),
                    sender_id: "1001".into(),
                    external_message_id: "tg-cmd-baka".into(),
                    text: "/baka".into(),
                    attachments: Vec::new(),
                    reply_target: dm_target(106),
                },
            )
            .await
            .expect("admit /baka")
        else {
            panic!("expected accepted /baka");
        };
        let items = h.wait_completed(ch, generation, &[seq_baka]).await;
        let baka_item = items
            .iter()
            .find(|item| item.inbox_sequence == Some(seq_baka))
            .expect("baka reply");
        assert!(baka_item.text.contains("Baka"), "{}", baka_item.text);

        let Admission::Accepted {
            sequence: seq_baka_again,
            ..
        } = h
            .config
            .channel_admit(
                h.deployment,
                TEST_PROVIDER.into(),
                ch,
                generation,
                Incoming {
                    conversation_id: "1001".into(),
                    sender_id: "1001".into(),
                    external_message_id: "tg-msg-baka-again".into(),
                    text: "hello real owner".into(),
                    attachments: Vec::new(),
                    reply_target: dm_target(107),
                },
            )
            .await
            .expect("admit baka message")
        else {
            panic!("expected accepted baka message");
        };
        let items = h.wait_completed(ch, generation, &[seq_baka_again]).await;
        let baka_replies: Vec<&str> = items
            .iter()
            .filter(|item| item.inbox_sequence == Some(seq_baka_again))
            .map(|item| item.text.as_str())
            .collect();
        assert_eq!(
            baka_replies,
            vec!["part 1 from real owner", "part 2 from real owner"]
        );

        retire(&host2).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_channel_continue_enforces_group_unauthorized_and_archived_boundaries() {
        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new(&mock).await;
        let (host, services) = h.open_host().await;
        let baka = open_baka(&services).await;
        let workspace = json!({"kind": "session", "sessionId": baka});

        let created = gateway_mutate(
            &services,
            "create",
            json!({
                "title": "Private Financial Audit",
                "workspace": workspace,
                "labels": [],
                "backend": h.backend,
            }),
        )
        .await;
        let desktop_id = created["session"]["id"].as_str().unwrap().to_owned();
        let desktop_rev = created["session"]["revision"].as_u64().unwrap();

        // 1. Group chats across platforms must reject /continue without leaking desktop titles.
        let group_cases = [
            (
                "telegram",
                "-100555",
                "1001",
                json!({"kind": "telegram", "chatId": "-100555", "chatType": "supergroup", "messageId": 10}),
            ),
            (
                "discord",
                "ch-guild-1",
                "u-1",
                json!({"channelId": "ch-guild-1", "guildId": "g-999", "messageId": "m-1"}),
            ),
            (
                "slack",
                "C999",
                "U999",
                json!({"kind": "slack", "channel": "C999", "channelType": "channel", "messageTs": "1.1"}),
            ),
            (
                "feishu",
                "oc_group_1",
                "ou_1",
                json!({"chatId": "oc_group_1", "receiveIdType": "chat_id", "chatType": "group", "messageId": "om_1"}),
            ),
        ];

        for (kind, conv, sender, reply_target) in group_cases {
            let (ch, generation) = h.add_account_kind(kind).await;
            assert!(matches!(
                h.config
                    .pair_channel(
                        h.deployment,
                        Pair {
                            id: ch,
                            expected_revision: h.revision(ch).await,
                            conversation_id: conv.into(),
                            sender_id: sender.into(),
                            decision: PairingDecision::Approved,
                            proactive_enabled: Some(false),
                        },
                    )
                    .await
                    .expect("pair group"),
                Updated::Applied { .. }
            ));

            let Admission::Accepted { sequence, .. } = h
                .config
                .channel_admit(
                    h.deployment,
                    TEST_PROVIDER.into(),
                    ch,
                    generation,
                    Incoming {
                        conversation_id: conv.into(),
                        sender_id: sender.into(),
                        external_message_id: format!("grp-{kind}-1"),
                        text: "/continue".into(),
                        attachments: Vec::new(),
                        reply_target,
                    },
                )
                .await
                .expect("admit group /continue")
            else {
                panic!("expected accepted group message for {kind}");
            };
            let items = h.wait_completed(ch, generation, &[sequence]).await;
            let reply = items
                .iter()
                .find(|item| item.inbox_sequence == Some(sequence))
                .expect("group rejection reply");
            assert!(
                !reply.text.contains("Private Financial Audit")
                    && !reply.text.contains(&desktop_id),
                "{kind} group leaked desktop session: {}",
                reply.text
            );
            assert!(
                reply.text.contains("direct messages") || reply.text.contains("私聊"),
                "{kind} group rejection message unclear: {}",
                reply.text
            );
        }

        // 2. Unauthorized sender on DM cannot run /continue (admission rejects before bridge).
        let (dm_ch, dm_gen) = h.add_account_kind("discord").await;
        let unauthorized = h
            .config
            .channel_admit(
                h.deployment,
                TEST_PROVIDER.into(),
                dm_ch,
                dm_gen,
                Incoming {
                    conversation_id: "dm-stranger".into(),
                    sender_id: "u-stranger".into(),
                    external_message_id: "dm-unauth-1".into(),
                    text: "/continue".into(),
                    attachments: Vec::new(),
                    reply_target: json!({"channelId": "dm-stranger", "guildId": null, "messageId": "m-u1"}),
                },
            )
            .await
            .expect("admit unauthorized");
        assert_eq!(unauthorized, Admission::PairingRequired);

        // 3. Approved DM switches to desktop session, then desktop session is archived -> next message
        // must clear binding and notify user instead of silently forwarding to Baka.
        assert!(matches!(
            h.config
                .pair_channel(
                    h.deployment,
                    Pair {
                        id: dm_ch,
                        expected_revision: h.revision(dm_ch).await,
                        conversation_id: "dm-owner".into(),
                        sender_id: "u-owner".into(),
                        decision: PairingDecision::Approved,
                        proactive_enabled: Some(false),
                    },
                )
                .await
                .expect("pair discord dm"),
            Updated::Applied { .. }
        ));
        let dm_target = json!({"channelId": "dm-owner", "guildId": null, "messageId": "m-o1"});
        let Admission::Accepted {
            sequence: seq_sel, ..
        } = h
            .config
            .channel_admit(
                h.deployment,
                TEST_PROVIDER.into(),
                dm_ch,
                dm_gen,
                Incoming {
                    conversation_id: "dm-owner".into(),
                    sender_id: "u-owner".into(),
                    external_message_id: "dm-sel-1".into(),
                    text: "/continue 1".into(),
                    attachments: Vec::new(),
                    reply_target: dm_target.clone(),
                },
            )
            .await
            .expect("admit /continue 1")
        else {
            panic!("expected accepted /continue 1");
        };
        let items = h.wait_completed(dm_ch, dm_gen, &[seq_sel]).await;
        assert!(items.iter().any(|item| item.inbox_sequence == Some(seq_sel)
            && item.text.contains("Private Financial Audit")));

        // Archive the bound desktop session.
        gateway_mutate(
            &services,
            "changeSession",
            json!({
                "sessionId": desktop_id,
                "expectedRevision": desktop_rev,
                "action": "archive",
            }),
        )
        .await;

        let calls_before = script.calls.load(Ordering::SeqCst);
        let Admission::Accepted {
            sequence: seq_after_archive,
            ..
        } = h
            .config
            .channel_admit(
                h.deployment,
                TEST_PROVIDER.into(),
                dm_ch,
                dm_gen,
                Incoming {
                    conversation_id: "dm-owner".into(),
                    sender_id: "u-owner".into(),
                    external_message_id: "dm-after-archive".into(),
                    text: "should not silently hit baka".into(),
                    attachments: Vec::new(),
                    reply_target: dm_target,
                },
            )
            .await
            .expect("admit post-archive")
        else {
            panic!("expected accepted post-archive");
        };
        let items = h.wait_completed(dm_ch, dm_gen, &[seq_after_archive]).await;
        let notice = items
            .iter()
            .find(|item| item.inbox_sequence == Some(seq_after_archive))
            .expect("unavailable notice");
        assert!(
            notice.text.contains("Baka") && notice.text.contains("/continue"),
            "{}",
            notice.text
        );
        assert_eq!(
            script.calls.load(Ordering::SeqCst),
            calls_before,
            "message targeting an archived desktop session must not silently run on Baka"
        );

        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_channel_continue_not_swallowed_by_active_interaction_and_attachment_caption_passes()
     {
        use maka_agent_facts::interaction::QuestionOption;
        use maka_config::channels::ChannelMediaPutResult;

        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new(&mock).await;
        let (host, services, owner) = h.open_host_with_owner().await;
        let baka = open_baka(&services).await;
        let workspace = json!({"kind": "session", "sessionId": baka});

        let created = gateway_mutate(
            &services,
            "create",
            json!({
                "title": "Desktop Escape Target",
                "workspace": workspace,
                "labels": [],
                "backend": h.backend,
            }),
        )
        .await;
        let _desktop_id = created["session"]["id"].as_str().unwrap().to_owned();

        let (ch, generation) = h.add_account_kind("telegram").await;
        assert!(matches!(
            h.config
                .pair_channel(
                    h.deployment,
                    Pair {
                        id: ch,
                        expected_revision: h.revision(ch).await,
                        conversation_id: "1001".into(),
                        sender_id: "1001".into(),
                        decision: PairingDecision::Approved,
                        proactive_enabled: Some(true),
                    },
                )
                .await
                .expect("pair telegram dm"),
            Updated::Applied { .. }
        ));
        let dm_target = |msg_id: i64| {
            json!({
                "kind": "telegram",
                "chatId": "1001",
                "chatType": "private",
                "messageId": msg_id,
            })
        };

        // Hold an active Baka turn and attach a pending Question interaction to it.
        let held_msg = h.post(&services, &baka, "inflight", "queue").await;
        script.wait_held(1).await;
        let gate = owner.producer_gate.lock().await;
        let baka_run = owner
            .durable
            .latest_run(baka.clone())
            .await
            .expect("latest_run")
            .expect("baka run");
        let claim = owner.durable.claim(baka_run).await.expect("claim baka run");
        for _ in 0..4 {
            let view = owner
                .durable
                .frontier(baka_run)
                .await
                .expect("baka frontier");
            if owner
                .durable
                .interactions()
                .establish(
                    &claim,
                    (&view).into(),
                    InteractionRecord {
                        execution: maka_agent_facts::durable::ExecutionIdentity {
                            session_id: baka.clone(),
                            turn_id: view.spec.turn_id.clone(),
                            run_id: baka_run,
                        },
                        request_id: "req_pending_q".into(),
                        created_at: 500,
                        request: InteractionRequest::Question {
                            tool_use_id: "tool_pending_q".into(),
                            questions: vec![InteractionQuestion {
                                question: "Choose deployment mode?".into(),
                                options: vec![
                                    QuestionOption {
                                        label: "Canary".into(),
                                        description: None,
                                    },
                                    QuestionOption {
                                        label: "Full".into(),
                                        description: None,
                                    },
                                ],
                            }],
                        },
                        outcome: None,
                    },
                    None,
                    Vec::new(),
                )
                .await
                .is_ok()
            {
                break;
            }
        }
        drop(claim);
        drop(gate);

        // /continue and /baka must bypass dispatch_interactive_replies even while a question is open.
        let Admission::Accepted {
            sequence: seq_cont, ..
        } = h
            .config
            .channel_admit(
                h.deployment,
                TEST_PROVIDER.into(),
                ch,
                generation,
                Incoming {
                    conversation_id: "1001".into(),
                    sender_id: "1001".into(),
                    external_message_id: "tg-cmd-while-q-1".into(),
                    text: "/continue".into(),
                    attachments: Vec::new(),
                    reply_target: dm_target(201),
                },
            )
            .await
            .expect("admit /continue")
        else {
            panic!("expected accepted /continue");
        };
        let items = h.wait_completed(ch, generation, &[seq_cont]).await;
        let cont_reply = items
            .iter()
            .find(|item| item.inbox_sequence == Some(seq_cont))
            .expect("/continue reply");
        assert!(
            cont_reply.text.contains("Desktop Escape Target"),
            "expected /continue list despite active interaction: {}",
            cont_reply.text
        );

        let Admission::Accepted {
            sequence: seq_baka, ..
        } = h
            .config
            .channel_admit(
                h.deployment,
                TEST_PROVIDER.into(),
                ch,
                generation,
                Incoming {
                    conversation_id: "1001".into(),
                    sender_id: "1001".into(),
                    external_message_id: "tg-cmd-while-q-2".into(),
                    text: "/baka".into(),
                    attachments: Vec::new(),
                    reply_target: dm_target(202),
                },
            )
            .await
            .expect("admit /baka")
        else {
            panic!("expected accepted /baka");
        };
        let items = h.wait_completed(ch, generation, &[seq_baka]).await;
        let baka_reply = items
            .iter()
            .find(|item| item.inbox_sequence == Some(seq_baka))
            .expect("/baka reply");
        assert!(baka_reply.text.contains("Baka"), "{}", baka_reply.text);

        // The pending interaction must remain unresolved (neither command was swallowed as an answer).
        let still_open = owner
            .durable
            .interactions()
            .read(&baka, "req_pending_q")
            .await
            .expect("read interaction")
            .expect("interaction exists");
        assert!(
            still_open.outcome.is_none(),
            "/continue and /baka must not resolve the pending interaction"
        );

        // Resolve the pending interaction and release held Baka turn so the attachment caption message runs.
        let _ = gateway_mutate(
            &services,
            "respond",
            json!({
                "sessionId": baka,
                "requestId": "req_pending_q",
                "answer": serde_json::to_value(InteractionAnswer::Question {
                    answers: vec![Some("Canary".into())],
                })
                .unwrap()
            }),
        )
        .await;
        script.release.notify_one();
        // Wait for the manually-claimed held run to settle (completed or fenced-failed) before
        // sending the follow-up attachment+caption message.
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let work = gateway_query(
                    &services,
                    "work",
                    json!({ "sessionId": baka, "target": { "kind": "message", "messageId": held_msg } }),
                )
                .await;
                let state = work["execution"]["state"]["kind"].as_str().unwrap_or("");
                if matches!(state, "completed" | "failed" | "cancelled") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("timed out waiting for held baka run to settle");

        // A message with an attachment and caption "/baka" must NOT be intercepted as a command.
        let ChannelMediaPutResult::Stored { attachment } = h
            .config
            .channel_media_put(
                h.deployment,
                TEST_PROVIDER.into(),
                ch,
                generation,
                "note.png".into(),
                "image/png".into(),
                b"fake-png-bytes".to_vec(),
            )
            .await
            .expect("stage inbound media")
        else {
            panic!("expected stored attachment");
        };
        let Admission::Accepted {
            sequence: seq_caption,
            ..
        } = h
            .config
            .channel_admit(
                h.deployment,
                TEST_PROVIDER.into(),
                ch,
                generation,
                Incoming {
                    conversation_id: "1001".into(),
                    sender_id: "1001".into(),
                    external_message_id: "tg-caption-baka".into(),
                    text: "/baka".into(),
                    attachments: vec![attachment],
                    reply_target: dm_target(203),
                },
            )
            .await
            .expect("admit attachment with /baka caption")
        else {
            panic!("expected accepted attachment caption");
        };
        let items = h.wait_completed(ch, generation, &[seq_caption]).await;
        let caption_reply = items
            .iter()
            .find(|item| item.inbox_sequence == Some(seq_caption))
            .expect("attachment caption reply");
        assert_eq!(
            caption_reply.text, "echoed media back",
            "message with attachment and /baka caption must route to model instead of /baka command"
        );

        drop(owner);
        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn collect_channel_prompts_never_broadcasts_desktop_session_interactions_to_proactive_recipients()
     {
        use maka_agent_facts::interaction::QuestionOption;

        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new(&mock).await;
        let (host, services, owner) = h.open_host_with_owner().await;
        let baka = open_baka(&services).await;
        let workspace = json!({"kind": "session", "sessionId": baka});

        let created = gateway_mutate(
            &services,
            "create",
            json!({
                "title": "Alice Private Desktop",
                "workspace": workspace,
                "labels": [],
                "backend": h.backend,
            }),
        )
        .await;
        let desktop_id = created["session"]["id"].as_str().unwrap().to_owned();

        let (ch, generation) = h.add_account_kind("telegram").await;
        h.pair(ch, "alice", PairingDecision::Approved, Some(false))
            .await;
        h.pair(ch, "bob", PairingDecision::Approved, Some(true))
            .await;
        // Seed Bob's reply_target so Bob is an active proactive recipient on the same account.
        let seq_bob = h
            .accepted(ch, generation, "bob", "hello", "tok-bob-p1")
            .await;
        let bob_items = h.wait_completed(ch, generation, &[seq_bob]).await;
        for item in &bob_items {
            h.ack(ch, generation, item.id, None).await;
        }
        h.ack_feedback(ch, generation, seq_bob).await;

        let account = h
            .config
            .channel_worker_accounts(h.deployment, None, None, None)
            .await
            .expect("worker accounts")
            .into_iter()
            .find(|a| a.id == ch)
            .expect("account");

        // Hold a live turn on Alice's desktop session.
        let desktop_msg = h
            .post(&services, &desktop_id, "hold-private-session-turn", "queue")
            .await;
        script.wait_held(1).await;

        let gate = owner.producer_gate.lock().await;
        let seq_alice = h
            .accepted(ch, generation, "alice", "check secrets", "tok-alice-d1")
            .await;
        assert!(
            h.config
                .channel_inbox_prepare(
                    h.deployment,
                    ch,
                    generation,
                    seq_alice,
                    desktop_id.clone(),
                    0,
                )
                .await
                .expect("prepare alice desktop")
        );
        assert!(
            h.config
                .channel_inbox_submitted(
                    h.deployment,
                    ch,
                    generation,
                    seq_alice,
                    desktop_id.clone(),
                    desktop_msg.clone(),
                    0,
                )
                .await
                .expect("submit alice desktop")
        );

        let desktop_run = owner
            .durable
            .latest_run(desktop_id.clone())
            .await
            .expect("latest desktop run")
            .expect("desktop run exists");
        let claim = owner
            .durable
            .claim(desktop_run)
            .await
            .expect("claim desktop run");
        let mut established_active = false;
        let mut established_other = false;
        for _ in 0..8 {
            if !established_active {
                let view = owner
                    .durable
                    .frontier(desktop_run)
                    .await
                    .expect("desktop frontier");
                match owner
                    .durable
                    .interactions()
                    .establish(
                        &claim,
                        (&view).into(),
                        InteractionRecord {
                            execution: maka_agent_facts::durable::ExecutionIdentity {
                                session_id: desktop_id.clone(),
                                turn_id: view.spec.turn_id.clone(),
                                run_id: desktop_run,
                            },
                            request_id: "req_desktop_active_turn".into(),
                            created_at: 600,
                            request: InteractionRequest::Question {
                                tool_use_id: "tool_desktop_active".into(),
                                questions: vec![InteractionQuestion {
                                    question: "Confirm Alice active desktop action?".into(),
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
                            },
                            outcome: None,
                        },
                        None,
                        Vec::new(),
                    )
                    .await
                {
                    Ok(_) => established_active = true,
                    Err(error)
                        if matches!(
                            error.underlying(),
                            maka_event_log::StoreError::RevisionConflict { .. }
                        ) =>
                    {
                        continue;
                    }
                    Err(error) => panic!("establish active desktop prompt: {error:?}"),
                }
            }
            if !established_other {
                let view2 = owner
                    .durable
                    .frontier(desktop_run)
                    .await
                    .expect("desktop frontier 2");
                match owner
                    .durable
                    .interactions()
                    .establish(
                        &claim,
                        (&view2).into(),
                        InteractionRecord {
                            execution: maka_agent_facts::durable::ExecutionIdentity {
                                session_id: desktop_id.clone(),
                                turn_id: "other-desktop-turn".into(),
                                run_id: desktop_run,
                            },
                            request_id: "req_desktop_other_turn".into(),
                            created_at: 601,
                            request: InteractionRequest::Question {
                                tool_use_id: "tool_desktop_other".into(),
                                questions: vec![InteractionQuestion {
                                    question: "Unrelated desktop turn secret?".into(),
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
                            },
                            outcome: None,
                        },
                        None,
                        Vec::new(),
                    )
                    .await
                {
                    Ok(_) => established_other = true,
                    Err(error)
                        if matches!(
                            error.underlying(),
                            maka_event_log::StoreError::RevisionConflict { .. }
                        ) =>
                    {
                        continue;
                    }
                    Err(error) => panic!("establish other desktop prompt: {error:?}"),
                }
            }
            if established_active && established_other {
                break;
            }
        }
        assert!(established_active && established_other);
        drop(claim);

        // 1. While Alice's active turn is live: ONLY req_desktop_active_turn is collected and
        // routed exclusively to Alice; req_desktop_other_turn is excluded and Bob gets nothing.
        let collected = owner
            .collect_channel_prompts(&account)
            .await
            .expect("collect prompts while active");
        let collected_ids: Vec<&str> = collected
            .assigned
            .iter()
            .map(|item| item.prompt.record.request_id.as_str())
            .collect();
        assert_eq!(collected_ids, vec!["req_desktop_active_turn"]);
        for targets in collected.targets_by_dedup_key.values() {
            assert!(
                targets.contains(&("conv-alice".into(), "user-alice".into())),
                "active turn prompt must target Alice: {targets:?}"
            );
            assert!(
                !targets.contains(&("conv-bob".into(), "user-bob".into())),
                "desktop session prompt must NEVER broadcast to proactive recipient Bob: {targets:?}"
            );
        }

        // 2. Once Alice's inbox completes (no active_turn), desktop session prompts must NOT
        // fall through to proactive_recipients (Bob).
        assert!(
            h.config
                .channel_inbox_advance(
                    h.deployment,
                    ch,
                    generation,
                    seq_alice,
                    1,
                    Some(InboxFinalStatus::Completed),
                )
                .await
                .expect("complete alice inbox")
        );
        let collected_after = owner
            .collect_channel_prompts(&account)
            .await
            .expect("collect prompts after settle");
        assert!(
            collected_after.assigned.is_empty(),
            "settled desktop session prompts must never leak to proactive recipients: {:?}",
            collected_after
                .assigned
                .iter()
                .map(|i| &i.prompt.record.request_id)
                .collect::<Vec<_>>()
        );

        drop(gate);
        script.release.notify_one();
        let _ = desktop_msg;
        drop(owner);
        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_channel_continue_rejects_expired_or_archived_snapshot_without_drift() {
        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new(&mock).await;
        let (host, services, owner) = h.open_host_with_owner().await;
        let baka = open_baka(&services).await;
        let workspace = json!({"kind": "session", "sessionId": baka});

        let mut sessions = Vec::new();
        for title in ["Session C", "Session B", "Session A"] {
            let created = gateway_mutate(
                &services,
                "create",
                json!({
                    "title": title,
                    "workspace": workspace,
                    "labels": [],
                    "backend": h.backend,
                }),
            )
            .await;
            let sid = created["session"]["id"].as_str().unwrap().to_owned();
            let rev = created["session"]["revision"].as_u64().unwrap();
            let msg_id = h.post(&services, &sid, title, "queue").await;
            wait_baka_run_completed(&services, &sid, &msg_id).await;
            sessions.push((sid, rev));
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        let (session_c, _rev_c) = &sessions[0];
        let (session_b, rev_b) = &sessions[1];
        let (session_a, _rev_a) = &sessions[2];

        let (ch, generation) = h.add_account_kind("telegram").await;
        assert!(matches!(
            h.config
                .pair_channel(
                    h.deployment,
                    Pair {
                        id: ch,
                        expected_revision: h.revision(ch).await,
                        conversation_id: "1001".into(),
                        sender_id: "1001".into(),
                        decision: PairingDecision::Approved,
                        proactive_enabled: Some(false),
                    },
                )
                .await
                .expect("pair telegram dm"),
            Updated::Applied { .. }
        ));
        let dm_target = |msg_id: i64| {
            json!({
                "kind": "telegram",
                "chatId": "1001",
                "chatType": "private",
                "messageId": msg_id,
            })
        };

        // 1. List snapshot [A, B, C] and bind to #1 (Session A).
        let Admission::Accepted {
            sequence: seq_list, ..
        } = h
            .config
            .channel_admit(
                h.deployment,
                TEST_PROVIDER.into(),
                ch,
                generation,
                Incoming {
                    conversation_id: "1001".into(),
                    sender_id: "1001".into(),
                    external_message_id: "drift-1".into(),
                    text: "/continue".into(),
                    attachments: Vec::new(),
                    reply_target: dm_target(1),
                },
            )
            .await
            .unwrap()
        else {
            panic!("expected accepted");
        };
        let _ = h.wait_completed(ch, generation, &[seq_list]).await;

        let Admission::Accepted {
            sequence: seq_bind_a,
            ..
        } = h
            .config
            .channel_admit(
                h.deployment,
                TEST_PROVIDER.into(),
                ch,
                generation,
                Incoming {
                    conversation_id: "1001".into(),
                    sender_id: "1001".into(),
                    external_message_id: "drift-2".into(),
                    text: "/continue 1".into(),
                    attachments: Vec::new(),
                    reply_target: dm_target(2),
                },
            )
            .await
            .unwrap()
        else {
            panic!("expected accepted");
        };
        let _ = h.wait_completed(ch, generation, &[seq_bind_a]).await;

        let route_store = ChannelRouteStore::new(owner.store.clone(), owner.prefix.clone());
        let (_, state_after_a) = route_store.load(ch, "1001", "1001").await.unwrap();
        assert_eq!(
            state_after_a.target_session_id.as_deref(),
            Some(session_a.as_str())
        );

        // 2. Archive #2 (Session B). Selecting /continue 2 MUST reject instead of silently
        // shifting and binding #2 to Session C; existing binding (Session A) stays intact.
        gateway_mutate(
            &services,
            "changeSession",
            json!({
                "sessionId": session_b,
                "expectedRevision": rev_b,
                "action": "archive",
            }),
        )
        .await;
        let Admission::Accepted {
            sequence: seq_archived_pick,
            ..
        } = h
            .config
            .channel_admit(
                h.deployment,
                TEST_PROVIDER.into(),
                ch,
                generation,
                Incoming {
                    conversation_id: "1001".into(),
                    sender_id: "1001".into(),
                    external_message_id: "drift-3".into(),
                    text: "/continue 2".into(),
                    attachments: Vec::new(),
                    reply_target: dm_target(3),
                },
            )
            .await
            .unwrap()
        else {
            panic!("expected accepted");
        };
        let items = h.wait_completed(ch, generation, &[seq_archived_pick]).await;
        let archived_pick_reply = items
            .iter()
            .find(|item| item.inbox_sequence == Some(seq_archived_pick))
            .expect("archived pick reply");
        assert!(
            archived_pick_reply.text.contains("/continue"),
            "expected refresh prompt: {}",
            archived_pick_reply.text
        );
        assert!(
            !archived_pick_reply.text.contains("Session C"),
            "must never drift and bind shifted Session C: {}",
            archived_pick_reply.text
        );
        let (rev_before_expire, mut state_before_expire) =
            route_store.load(ch, "1001", "1001").await.unwrap();
        assert_eq!(
            state_before_expire.target_session_id.as_deref(),
            Some(session_a.as_str()),
            "route must stay on Session A when archived snapshot entry is rejected"
        );
        assert_ne!(
            state_before_expire.target_session_id.as_deref(),
            Some(session_c.as_str())
        );

        // 3. Expire the 10-minute snapshot. Selecting /continue 3 MUST reject and keep Session A.
        state_before_expire.candidates_listed_at = 1;
        route_store
            .save(ch, "1001", "1001", rev_before_expire, &state_before_expire)
            .await
            .unwrap();
        let Admission::Accepted {
            sequence: seq_expired_pick,
            ..
        } = h
            .config
            .channel_admit(
                h.deployment,
                TEST_PROVIDER.into(),
                ch,
                generation,
                Incoming {
                    conversation_id: "1001".into(),
                    sender_id: "1001".into(),
                    external_message_id: "drift-4".into(),
                    text: "/continue 3".into(),
                    attachments: Vec::new(),
                    reply_target: dm_target(4),
                },
            )
            .await
            .unwrap()
        else {
            panic!("expected accepted");
        };
        let items = h.wait_completed(ch, generation, &[seq_expired_pick]).await;
        let expired_reply = items
            .iter()
            .find(|item| item.inbox_sequence == Some(seq_expired_pick))
            .expect("expired pick reply");
        assert!(
            expired_reply.text.contains("/continue"),
            "expected refresh prompt on expired snapshot: {}",
            expired_reply.text
        );
        let (_, state_after_expire) = route_store.load(ch, "1001", "1001").await.unwrap();
        assert_eq!(
            state_after_expire.target_session_id.as_deref(),
            Some(session_a.as_str()),
            "route must stay on Session A when snapshot has expired"
        );

        drop(owner);
        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn list_recent_desktop_sessions_paginates_after_cursor_dedups_and_avoids_pinned_starvation()
     {
        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new(&mock).await;
        let (host, services, owner) = h.open_host_with_owner().await;
        let baka = open_baka(&services).await;

        let base_cfg = h
            .store
            .get_session::<StoredSessionConfiguration>(&baka)
            .await
            .expect("get baka stored")
            .expect("baka stored")
            .configuration;

        // Seed 35 older pinned sessions (> 32 first-page catalog size) so page 1 is 100% pinned.
        for idx in 1..=35u64 {
            let mut cfg = base_cfg.clone();
            cfg.title = format!("Old Pinned {idx}");
            cfg.pinned = true;
            cfg.parent_session_id = None;
            let sid = format!("{}{}", owner.prefix, Uuid::new_v4().simple());
            h.store
                .create_session(&sid, &sid, &cfg, 10_000 + idx)
                .await
                .expect("seed pinned session");
        }

        // Seed 2 newer unpinned sessions that live past the pinned block on page 2.
        for (idx, title) in [(1u64, "Fresh Unpinned 1"), (2u64, "Fresh Unpinned 2")] {
            let mut cfg = base_cfg.clone();
            cfg.title = title.into();
            cfg.pinned = false;
            cfg.parent_session_id = None;
            let sid = format!("{}{}", owner.prefix, Uuid::new_v4().simple());
            h.store
                .create_session(&sid, &sid, &cfg, 9_000_000 + idx)
                .await
                .expect("seed fresh unpinned session");
        }

        let listed =
            continue_session::list_recent_desktop_sessions(&owner, &CancellationToken::new())
                .await
                .expect("list_recent_desktop_sessions");
        assert_eq!(listed.len(), continue_session::CONTINUE_LIST_LIMIT);
        let unique_ids: HashSet<&str> = listed.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            unique_ids.len(),
            listed.len(),
            "paginated results must be deduplicated"
        );
        assert_eq!(listed[0].title, "Fresh Unpinned 2");
        assert_eq!(listed[1].title, "Fresh Unpinned 1");

        drop(owner);
        retire(&host).await;
        h.finish(mock).await;
    }

    #[tokio::test]
    async fn real_owner_channel_continue_switch_does_not_swallow_ordinary_message_into_old_pending_question()
     {
        let script = Arc::new(Script::default());
        let mock = start_mock(script.clone()).await;
        let h = Harness::new_interactive(&mock).await;
        let _ = script.backend.set(h.backend.clone());
        let (host, services) = h.open_host().await;
        let baka = open_baka(&services).await;
        let workspace = json!({"kind": "session", "sessionId": baka});

        let created = gateway_mutate(
            &services,
            "create",
            json!({
                "title": "Desktop Target B",
                "workspace": workspace,
                "labels": [],
                "backend": h.backend,
            }),
        )
        .await;
        let _desktop_b = created["session"]["id"].as_str().unwrap().to_owned();

        let (ch, generation) = h.add_account_kind("telegram").await;
        assert!(matches!(
            h.config
                .pair_channel(
                    h.deployment,
                    Pair {
                        id: ch,
                        expected_revision: h.revision(ch).await,
                        conversation_id: "1001".into(),
                        sender_id: "1001".into(),
                        decision: PairingDecision::Approved,
                        proactive_enabled: Some(true),
                    },
                )
                .await
                .expect("pair telegram dm"),
            Updated::Applied { .. }
        ));
        let dm_target = |msg_id: i64| {
            json!({
                "kind": "telegram",
                "chatId": "1001",
                "chatType": "private",
                "messageId": msg_id,
            })
        };

        // Seed reply_target on pairing so Baka's pending interaction is delivered to IM.
        let Admission::Accepted {
            sequence: seq_seed, ..
        } = h
            .config
            .channel_admit(
                h.deployment,
                TEST_PROVIDER.into(),
                ch,
                generation,
                Incoming {
                    conversation_id: "1001".into(),
                    sender_id: "1001".into(),
                    external_message_id: "sw-seed-1".into(),
                    text: "/baka".into(),
                    attachments: Vec::new(),
                    reply_target: dm_target(300),
                },
            )
            .await
            .unwrap()
        else {
            panic!("expected accepted");
        };
        let seed_items = h.wait_completed(ch, generation, &[seq_seed]).await;
        for item in &seed_items {
            h.ack(ch, generation, item.id, None).await;
        }
        h.ack_feedback(ch, generation, seq_seed).await;

        // Spawn a watched Baka worker that asks a real AskUserQuestion delivered to IM (so bare
        // reply would normally apply while chatting with Baka).
        h.send(&services, &baka, "spawn worker question").await;
        let prompt_items = h
            .wait_pull(ch, generation, |items, _| {
                items
                    .iter()
                    .any(|item| item.text.contains("Select deploy environment"))
            })
            .await;
        let prompt_item = prompt_items
            .iter()
            .find(|item| item.text.contains("Select deploy environment"))
            .expect("worker question prompt item");
        let short_id = extract_short_id(&prompt_item.text);
        h.ack(ch, generation, prompt_item.id, None).await;

        // Switch DM route to Desktop Target B while Baka's question is still pending.
        let Admission::Accepted {
            sequence: seq_switch,
            ..
        } = h
            .config
            .channel_admit(
                h.deployment,
                TEST_PROVIDER.into(),
                ch,
                generation,
                Incoming {
                    conversation_id: "1001".into(),
                    sender_id: "1001".into(),
                    external_message_id: "sw-continue-1".into(),
                    text: "/continue 1".into(),
                    attachments: Vec::new(),
                    reply_target: dm_target(301),
                },
            )
            .await
            .unwrap()
        else {
            panic!("expected accepted /continue 1");
        };
        let switch_items = h.wait_completed(ch, generation, &[seq_switch]).await;
        assert!(
            switch_items
                .iter()
                .any(|item| item.inbox_sequence == Some(seq_switch)
                    && item.text.contains("Desktop Target B")),
            "expected switch confirmation: {switch_items:?}"
        );

        // Send an ordinary text message after switching: it MUST route to Desktop Target B
        // instead of being swallowed as a bare free-text answer to Baka's old pending question.
        let Admission::Accepted {
            sequence: seq_for_b,
            ..
        } = h
            .config
            .channel_admit(
                h.deployment,
                TEST_PROVIDER.into(),
                ch,
                generation,
                Incoming {
                    conversation_id: "1001".into(),
                    sender_id: "1001".into(),
                    external_message_id: "sw-msg-for-b".into(),
                    text: "hello-after-switch-to-B".into(),
                    attachments: Vec::new(),
                    reply_target: dm_target(302),
                },
            )
            .await
            .unwrap()
        else {
            panic!("expected accepted msg for B");
        };
        let b_items = h.wait_completed(ch, generation, &[seq_for_b]).await;
        let b_reply = b_items
            .iter()
            .find(|item| item.inbox_sequence == Some(seq_for_b))
            .expect("reply from Desktop Target B");
        assert_eq!(
            b_reply.text, "desktop-session-reply: hello-after-switch-to-B",
            "ordinary message after switching must reach Desktop Target B, not be swallowed by old pending question"
        );

        // Old worker's Q1 ("Select deploy environment") MUST still be unanswered (otherwise
        // the worker would have immediately progressed to Q2 "Enter cluster name").
        assert!(
            !b_items
                .iter()
                .any(|item| item.text.contains("Enter cluster name")),
            "old pending question must remain unanswered after ordinary chat to B: {b_items:?}"
        );

        // Explicit short ID reply still answers the old session's pending question cleanly,
        // causing the worker to advance to Q2 ("Enter cluster name").
        let Admission::Accepted {
            sequence: seq_explicit,
            ..
        } = h
            .config
            .channel_admit(
                h.deployment,
                TEST_PROVIDER.into(),
                ch,
                generation,
                Incoming {
                    conversation_id: "1001".into(),
                    sender_id: "1001".into(),
                    external_message_id: "sw-explicit-short-id".into(),
                    text: format!("#{short_id} 1"),
                    attachments: Vec::new(),
                    reply_target: dm_target(303),
                },
            )
            .await
            .unwrap()
        else {
            panic!("expected accepted explicit reply");
        };
        let explicit_items = h.wait_completed(ch, generation, &[seq_explicit]).await;
        assert!(
            explicit_items.iter().any(|item| {
                item.inbox_sequence == Some(seq_explicit)
                    && item.text.contains(&format!("#{short_id}"))
            }),
            "expected explicit short ID confirmation: {explicit_items:?}"
        );
        let q2_items = h
            .wait_pull(ch, generation, |items, _| {
                items
                    .iter()
                    .any(|item| item.text.contains("Enter cluster name"))
            })
            .await;
        let q2_item = q2_items
            .iter()
            .find(|item| item.text.contains("Enter cluster name"))
            .expect("worker should advance to Q2 after explicit answer");
        let short_id_q2 = extract_short_id(&q2_item.text);
        h.ack(ch, generation, q2_item.id, None).await;
        // Finish Q2 so the worker settles cleanly before Host retirement.
        let Admission::Accepted {
            sequence: seq_q2, ..
        } = h
            .config
            .channel_admit(
                h.deployment,
                TEST_PROVIDER.into(),
                ch,
                generation,
                Incoming {
                    conversation_id: "1001".into(),
                    sender_id: "1001".into(),
                    external_message_id: "sw-explicit-q2".into(),
                    text: format!("#{short_id_q2} 1"),
                    attachments: Vec::new(),
                    reply_target: dm_target(304),
                },
            )
            .await
            .unwrap()
        else {
            panic!("expected accepted Q2 reply");
        };
        let _ = h.wait_completed(ch, generation, &[seq_q2]).await;
        retire(&host).await;
        h.finish(mock).await;
    }
}
