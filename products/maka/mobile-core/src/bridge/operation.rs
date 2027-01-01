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

use super::{
    Bridge, MessageKind, MutationFailure, Rpc, contains_secret, decode, error, is_chat_mutation,
};
use maka_remote_client::{
    Attachments, OperationState, PendingOperationJournal, ReadResource, RemoteCallHandle,
    RemoteClientError, RootId,
};
use nsh_engine::{HostCall, HostSender};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(super) const PROGRESS_WINDOW: u64 = 8;
pub(super) const PROGRESS_ACK_STALL_TIMEOUT: Duration = Duration::from_secs(30);

const MUTATION_SCOPE: &str = "ios";
const ATTACHED_SCOPE: &str = "ios:attachment";
const RECEIPTS: &str = "receipts";

pub(super) struct Operations {
    journal: PendingOperationJournal,
    inflight: Mutex<BTreeSet<Uuid>>,
    next_delivery: AtomicU64,
    progress: Mutex<BTreeMap<u64, ProgressWindow>>,
    stall_timeout: Duration,
}

impl Operations {
    pub(super) fn new(journal: PendingOperationJournal, stall_timeout: Duration) -> Self {
        Self {
            journal,
            inflight: Mutex::default(),
            next_delivery: AtomicU64::new(0),
            progress: Mutex::default(),
            stall_timeout,
        }
    }

    pub(super) async fn close(&self) -> Result<(), String> {
        self.journal.clone().close().await.map_err(error)
    }

    pub(super) fn acknowledge(&self, data: Value) -> Result<Value, String> {
        let ProgressAck {
            delivery_id,
            sequence,
        } = decode(data)?;
        if let Some(window) = self.progress.lock().unwrap().get(&delivery_id)
            && sequence <= window.sent
        {
            // JavaScript ACK tasks can arrive out of order.
            window.acknowledged.send_if_modified(|acknowledged| {
                if sequence <= *acknowledged {
                    return false;
                }
                *acknowledged = sequence;
                true
            });
        }
        Ok(Value::Null)
    }

    fn claim(&self, op_id: Uuid) -> Option<InFlight<'_>> {
        let claimed = self.inflight.lock().unwrap().insert(op_id);
        claimed.then(|| InFlight {
            operations: self,
            op_id,
        })
    }

    fn start_progress<'a>(
        &'a self,
        caller: Option<&HostCall>,
        progress_id: Option<&'a str>,
        retired: CancellationToken,
    ) -> Option<MutationProgress<'a>> {
        let (caller, progress_id) = caller.filter(|call| !call.is_post()).zip(progress_id)?;
        let delivery_id = self.next_delivery.fetch_add(1, Ordering::Relaxed) + 1;
        let (acknowledged, ack) = watch::channel(0);
        self.progress.lock().unwrap().insert(
            delivery_id,
            ProgressWindow {
                sent: 0,
                acknowledged,
            },
        );
        Some(MutationProgress {
            operations: self,
            sender: caller.sender(),
            progress_id,
            delivery_id,
            retired,
            ack,
            stalled: AtomicBool::new(false),
        })
    }
}

struct InFlight<'a> {
    operations: &'a Operations,
    op_id: Uuid,
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.operations.inflight.lock().unwrap().remove(&self.op_id);
    }
}

struct ProgressWindow {
    sent: u64,
    acknowledged: watch::Sender<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProgressAck {
    delivery_id: u64,
    sequence: u64,
}

struct MutationProgress<'a> {
    operations: &'a Operations,
    sender: HostSender,
    progress_id: &'a str,
    delivery_id: u64,
    retired: CancellationToken,
    ack: watch::Receiver<u64>,
    stalled: AtomicBool,
}

impl MutationProgress<'_> {
    async fn emit(
        &self,
        root: &RootId,
        generation: u64,
        value: Value,
        requires_observer: bool,
    ) -> Option<u64> {
        if self.stalled.load(Ordering::Relaxed) {
            return None;
        }
        let mut ack = self.ack.clone();
        let mut event = json!({
            "rootId": root, "generation": generation, "progressId": self.progress_id,
            "deliveryId": self.delivery_id, "requiresObserver": requires_observer,
        });
        event["value"] = value;
        loop {
            {
                let mut progress = self.operations.progress.lock().unwrap();
                if self.retired.is_cancelled() {
                    return None;
                }
                let window = progress
                    .get_mut(&self.delivery_id)
                    .expect("active delivery");
                if window.sent - *ack.borrow_and_update() < PROGRESS_WINDOW {
                    let sequence = window.sent + 1;
                    event["sequence"] = sequence.into();
                    if self
                        .sender
                        .send("ios.mutationProgress", event)
                        .expect("valid progress event name")
                    {
                        window.sent = sequence;
                        return Some(sequence);
                    }
                    return None;
                }
            }
            // A dead or stalled consumer must not hold up the terminal receipt.
            tokio::select! {
                biased;
                _ = self.retired.cancelled() => return None,
                _ = self.sender.closed() => return None,
                changed = ack.changed() => {
                    if changed.is_err() {
                        return None;
                    }
                }
                _ = tokio::time::sleep(self.operations.stall_timeout) => {
                    self.stalled.store(true, Ordering::Relaxed);
                    log::warn!(
                        "iOS mutation progress ACK stalled for Host {root}, delivery {}; continuing without progress",
                        self.delivery_id,
                    );
                    return None;
                }
            }
        }
    }
}

impl Drop for MutationProgress<'_> {
    fn drop(&mut self) {
        self.operations
            .progress
            .lock()
            .unwrap()
            .remove(&self.delivery_id);
    }
}

impl Bridge {
    pub(super) async fn mutate(
        self: &Arc<Self>,
        mut data: Value,
        caller: Option<&HostCall>,
    ) -> Result<Value, MutationFailure> {
        // Keep credentials out of serde diagnostics and the durable JSON.
        let secret = match data.as_object_mut().and_then(|data| data.remove("secret")) {
            Some(Value::String(secret)) => Some(secret),
            None | Some(Value::Null) => None,
            Some(_) => return Err("secret must be UTF-8 text".to_owned().into()),
        };
        let rpc: Rpc = decode(data)?;
        let attachments = credential_attachments(&rpc, secret)?;
        let generation = rpc
            .generation
            .ok_or_else(|| "root-scoped mutations require a connection generation".to_owned())?;
        let op_id = rpc
            .operation_id
            .ok_or_else(|| "operationId is required".to_owned())?;
        let message = if let Some(kind) = rpc.prepare_message {
            if rpc.endpoint != "agent" || rpc.method != "send" {
                return Err("Message preparation requires agent.send".to_owned().into());
            }
            Some((
                kind,
                rpc.input["sessionId"]
                    .as_str()
                    .ok_or_else(|| "Message session is required".to_owned())?
                    .to_owned(),
            ))
        } else {
            None
        };
        let deadline = is_chat_mutation(&rpc.endpoint, &rpc.method)
            .then(|| tokio::time::Instant::now() + self.chat_mutation_timeout);
        let (calls, retired) = {
            let state = self.state.lock().await;
            let host = Self::target(&state, &rpc)?;
            let calls = self.fleet.remote_calls(&rpc.root_id).map_err(error)?;
            (calls, host.retired.clone())
        };
        let progress = self
            .operations
            .start_progress(caller, rpc.progress_id.as_deref(), retired);
        let in_flight = self.operations.claim(op_id).ok_or_else(|| {
            MutationFailure::Unconfirmed(error(RemoteClientError::OperationInProgress(op_id)))
        })?;
        let scope = if attachments.is_empty() {
            MUTATION_SCOPE
        } else {
            ATTACHED_SCOPE
        };
        let root = &rpc.root_id;
        let observer = progress.as_ref();
        let prepared = AtomicBool::new(false);
        let observed = &prepared;
        let mutation = self.fleet.call_remote_idempotent(
            &calls,
            op_id,
            scope,
            (&rpc.endpoint, &rpc.method, rpc.input),
            attachments,
            (
                |reference: String| async move {
                    let Some((kind, session)) = message else {
                        observed.store(true, Ordering::Relaxed);
                        return Ok(());
                    };
                    let unavailable = || "Message identity could not be delivered before confirmation".to_owned();
                    let progress = observer.ok_or_else(unavailable)?;
                    let message_id = match kind {
                        MessageKind::Room => maka_operation_id::room_post(&session, reference.as_bytes()),
                        MessageKind::Agent => maka_operation_id::agent_message(&session, reference.as_bytes()),
                    }.ok_or_else(|| "Invalid message session ID".to_owned())?;
                    let sequence = progress.emit(root, generation, json!({
                        "kind": "message_prepared", "messageId": message_id,
                    }), true).await.ok_or_else(unavailable)?;
                    let mut ack = progress.ack.clone();
                    tokio::select! {
                        biased;
                        _ = progress.retired.cancelled() => Err(unavailable()),
                        _ = progress.sender.closed() => Err(unavailable()),
                        seen = ack.wait_for(|value| *value >= sequence) => {
                            seen.map(drop).map_err(|_| unavailable())?;
                            observed.store(true, Ordering::Relaxed);
                            Ok(())
                        },
                        _ = tokio::time::sleep(progress.operations.stall_timeout) => Err(unavailable()),
                    }
                },
                |value| async move {
                    if let Some(progress) = observer {
                        progress.emit(root, generation, value, false).await;
                    }
                },
                deadline,
            ),
        );
        let result = match Box::pin(mutation).await {
            Err(
                RemoteClientError::OperationInProgress(_)
                | RemoteClientError::OperationNeedsReconciliation(_),
            ) => {
                prepared.store(true, Ordering::Relaxed);
                let operation = self.operations.journal.get(op_id).await.map_err(error)?;
                let replay = scope == MUTATION_SCOPE
                    && operation.is_some_and(|operation| operation.reference_json.is_some());
                let recovery = self.fleet.reconcile_remote(&calls, op_id, RECEIPTS, replay);
                if let Some(deadline) = deadline {
                    tokio::time::timeout_at(deadline, recovery)
                        .await
                        .map_err(|cause| MutationFailure::Unconfirmed(error(cause)))?
                } else {
                    recovery.await
                }
            }
            result => result,
        };
        drop(in_flight);

        if result.is_err() {
            // A replacement can skip a live operation during its initial scan.
            // Hand the journal back to that admission once the original call ends.
            let state = self.state.lock().await;
            if let Some(active) = state.connections.get(root.as_str())
                && active.id != generation
                && active.info["endpoints"]
                    .as_array()
                    .is_some_and(|endpoints| endpoints.iter().any(|endpoint| endpoint == RECEIPTS))
            {
                let calls = self.fleet.remote_calls(root).map_err(error)?;
                self.start_reconciliation(root.clone(), active.retired.clone(), calls);
            }
        }
        let value = match result {
            Err(RemoteClientError::MutationCleanup {
                diagnostic,
                reference,
                result,
            }) => {
                log::warn!(
                    "remote Host mutation {} cleanup failed: {diagnostic}",
                    reference["operation"]
                );
                result.map_err(|cause| match cause {
                    RemoteClientError::HostRejected(detail) => MutationFailure::Rejected(detail),
                    cause => MutationFailure::from(cause),
                })?
            }
            Err(RemoteClientError::HostRejected(detail)) => {
                return Err(if prepared.load(Ordering::Relaxed) {
                    MutationFailure::Rejected(detail)
                } else {
                    MutationFailure::NotSubmitted(detail)
                });
            }
            result => result.map_err(MutationFailure::from)?,
        };
        Ok(json!({"value": value}))
    }

    pub(super) fn start_reconciliation(
        self: &Arc<Self>,
        root_id: RootId,
        retired: CancellationToken,
        calls: RemoteCallHandle,
    ) {
        let bridge = self.clone();
        self.tasks.spawn_on(
            retired.run_until_cancelled_owned(async move {
                if let Err(cause) = bridge.reconcile_operations(&root_id, &calls).await {
                    log::warn!("recover remote Host operations for Root {root_id}: {cause}");
                }
            }),
            &self.runtime,
        );
    }

    async fn reconcile_operations(
        &self,
        root_id: &RootId,
        calls: &RemoteCallHandle,
    ) -> Result<(), RemoteClientError> {
        let journal = &self.operations.journal;
        let unresolved = journal.unresolved(root_id).await?;
        for operation in unresolved {
            let Some(_claim) = self.operations.claim(operation.op_id) else {
                continue;
            };
            let result = self
                .fleet
                .reconcile_remote(
                    calls,
                    operation.op_id,
                    RECEIPTS,
                    operation.scope == MUTATION_SCOPE && operation.reference_json.is_some(),
                )
                .await;
            if operation.endpoint == "agent"
                && operation.method == "send"
                && journal
                    .get(operation.op_id)
                    .await?
                    .is_some_and(|operation| {
                        matches!(
                            operation.state,
                            OperationState::Settled | OperationState::Failed
                        )
                    })
            {
                let input: Value = serde_json::from_str(&operation.payload_json)?;
                let mut receipt = json!({
                    "rootId": root_id,
                    "sessionId": input["sessionId"],
                    "operationId": operation.op_id,
                });
                let outcome = match &result {
                    Err(RemoteClientError::MutationCleanup { result, .. }) => result.as_ref(),
                    result => result,
                };
                match outcome {
                    Ok(value) => {
                        receipt["value"] = value.clone();
                        self.emit("ios.recoveredSend", receipt);
                    }
                    Err(RemoteClientError::HostRejected(reason)) => {
                        receipt["rejected"] = json!(reason);
                        self.emit("ios.recoveredSend", receipt);
                    }
                    Err(RemoteClientError::MutationNotExecuted) => {
                        receipt["rejected"] =
                            json!(RemoteClientError::MutationNotExecuted.to_string());
                        self.emit("ios.recoveredSend", receipt);
                    }
                    Err(_) => {}
                }
            }
            if let Err(cause) = result {
                log::warn!(
                    "recover operation {} for Root {root_id}: {cause}",
                    operation.op_id
                );
            }
        }
        Ok(())
    }
}

fn decision_url(value: &Value) -> bool {
    value.as_str().is_some_and(|raw| {
        url::Url::parse(raw).is_ok_and(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.has_host()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none_or(|query| {
                    let Some(version) = query.strip_prefix("api-version=") else {
                        return false;
                    };
                    let date = version.strip_suffix("-preview").unwrap_or(version);
                    date.len() == 10
                        && date.bytes().enumerate().all(|(i, b)| {
                            if matches!(i, 4 | 7) {
                                b == b'-'
                            } else {
                                b.is_ascii_digit()
                            }
                        })
                })
                && url.fragment().is_none()
        })
    })
}

fn credential_attachments(rpc: &Rpc, secret: Option<String>) -> Result<Attachments, String> {
    if contains_secret(&rpc.input) {
        return Err("secret belongs in the request attachment, not JSON input".into());
    }
    let operation = (rpc.endpoint.as_str(), rpc.method.as_str());
    if matches!(
        operation,
        (
            "settings",
            "saveCredential" | "saveUsageCredential" | "updateNetwork" | "channelSave"
        ) | ("web", "saveKey")
    ) && !rpc.input.is_object()
    {
        return Err("credential mutation input must be a JSON object".into());
    }
    let required = match operation {
        ("settings", "previewModelShare") => {
            return Err("model share preview requires a query".into());
        }
        ("decisions_api", "save") if !decision_url(&rpc.input["settings"]["url"]) => {
            return Err("invalid decision endpoint".into());
        }
        ("settings", "connectModelShare") => {
            let ticket = secret.ok_or("missing model share ticket")?;
            if rpc.input.as_object().is_none_or(|obj| obj.len() != 1)
                || !rpc.input["expectedShareId"]
                    .as_str()
                    .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
                || !super::model_ticket(&ticket)
            {
                return Err("invalid model share ticket".into());
            }
            return Ok(Attachments::from([(
                "ticket".into(),
                ReadResource::utf8(ticket),
            )]));
        }
        ("decisions_api", "credential") => {
            let input = rpc.input.as_object().ok_or("invalid decision credential")?;
            if input
                .keys()
                .any(|key| !matches!(key.as_str(), "url" | "revision" | "target" | "change"))
                || rpc.input["target"] != json!({"kind":"api_key"})
                || !rpc.input["revision"].is_null() && !rpc.input["revision"].is_u64()
                || !decision_url(&rpc.input["url"])
            {
                return Err("invalid decision credential".into());
            }
            match rpc.input["change"].as_str() {
                Some("replace")
                    if secret
                        .as_ref()
                        .is_some_and(|s| !s.trim().is_empty() && !s.contains(['\r', '\n'])) =>
                {
                    true
                }
                Some("remove") => false,
                _ => return Err("invalid decision credential change".into()),
            }
        }
        ("settings", "saveCredential" | "saveUsageCredential") | ("web", "saveKey") => true,
        ("settings", "updateNetwork" | "channelSave") => {
            let label = if rpc.method == "channelSave" {
                "channel"
            } else {
                "network"
            };
            match rpc.input.get("credential").and_then(Value::as_str) {
                Some("replace") => true,
                Some("keep" | "delete") => false,
                _ => return Err(format!("settings {label} credential action is invalid")),
            }
        }
        _ => false,
    };
    match (required, secret) {
        (true, Some(secret)) => Ok(Attachments::from([(
            "secret".into(),
            ReadResource::utf8(secret),
        )])),
        (false, None) => Ok(Attachments::new()),
        (true, None) => Err("this mutation requires a secret attachment".into()),
        (false, Some(_)) => Err("this mutation does not accept a secret attachment".into()),
    }
}

#[cfg(test)]
mod credential_boundary {
    use super::*;

    #[test]
    fn decision_keys_only_travel_as_a_single_replace_attachment() {
        let mut rpc: Rpc = decode(json!({
            "rootId":"synthetic","endpoint":"decisions_api","method":"credential",
            "input":{"url":"https://example.invalid/decisions","revision":1,
                     "target":{"kind":"api_key"},"change":"replace"}
        }))
        .unwrap();
        let key = || Some("synthetic-only".to_owned());
        let resources = credential_attachments(&rpc, key()).unwrap();
        assert_eq!(resources.len(), 1);
        assert!(!rpc.input.to_string().contains("synthetic-only"));
        for invalid in [None, Some(" ".into()), Some("a\nb".into())] {
            assert!(credential_attachments(&rpc, invalid).is_err());
        }
        for version in ["2025-01-01", "2025-01-01-preview"] {
            rpc.input["url"] = json!(format!("https://example.invalid/?api-version={version}"));
            assert_eq!(credential_attachments(&rpc, key()).unwrap().len(), 1);
        }
        for url in [
            "https://example.invalid/?api-version=2025-01-01&key=private",
            "https://example.invalid/?api-version=private",
            "https://example.invalid/?key=private",
            "https://user:private@example.invalid",
            "https://example.invalid/#key",
        ] {
            rpc.input["url"] = json!(url);
            assert!(credential_attachments(&rpc, key()).is_err());
        }
        rpc.input["url"] = json!("https://example.invalid/decisions");
        rpc.input["change"] = json!("remove");
        assert!(credential_attachments(&rpc, None).unwrap().is_empty());
        assert!(credential_attachments(&rpc, key()).is_err());
        rpc.input["change"] = json!("replace");
        rpc.input["target"] = json!({"kind":"header","name":"x-test"});
        assert!(credential_attachments(&rpc, key()).is_err());
        rpc.input["target"] = json!({"kind":"api_key"});
        rpc.input["value"] = json!("synthetic-only");
        assert!(credential_attachments(&rpc, key()).is_err());
        rpc.method = "save".into();
        assert!(credential_attachments(&rpc, key()).is_err());
    }

    #[test]
    fn ticket_requires_reviewed_identity_and_never_enters_replay_input() {
        let mut rpc: Rpc = decode(json!({
            "rootId":"synthetic","endpoint":"settings","method":"connectModelShare",
            "input":{"expectedShareId":"0123456789abcdef0123456789abcdef"}
        }))
        .unwrap();
        let mut ticket = String::from("maka://model/v1?payload=");
        ticket.push_str(&"A".repeat(16 * 1024 - ticket.len()));
        let resources = credential_attachments(&rpc, Some(ticket.clone())).unwrap();
        assert_eq!(resources.len(), 1);
        assert!(resources.contains_key("ticket"));
        assert!(!rpc.input.to_string().contains("payload"));
        for invalid in [
            None,
            Some(ticket.clone() + "A"),
            Some("maka://model/v1?payload=".into()),
            Some("maka://model/v1?payload=x\ny".into()),
        ] {
            assert!(credential_attachments(&rpc, invalid).is_err());
        }
        rpc.input["uri"] = json!("not-allowed");
        assert!(credential_attachments(&rpc, Some(ticket.clone())).is_err());
        rpc.input = json!({});
        assert!(credential_attachments(&rpc, Some(ticket)).is_err());
    }
}
