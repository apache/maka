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
    creation,
    send::{PreparedAgentSend, PreparedSend},
    *,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use maka_agent_api::contract::cross_root::{
    Action, CompletionDestination, CompletionStatus, DELIVER, DeliveryRequest, ENDPOINT, MAX_HOPS,
    Operation, ReadOutput,
};
use maka_agent_facts::{
    artifact::content_digest,
    durable::{RunOwner, Terminal, UnixMillis},
    interaction::entity_id,
    message::MessageOrigin,
    read::{ReadInput, ResourceAddress},
    room::RoomAuthor,
};
use maka_agent_state::{
    cross_root::{
        Dispatch, Inbox, NextOutgoing, OriginalDirectDispatch, Outgoing, PendingWatches,
        PublishCompletion, RecordDirectDispatch, SetDispatch, Watch,
    },
    queue::MessageResolution,
    room::Post,
};
use maka_capabilities::call::Scope;
use maka_event_log::{
    StoreError,
    root_store::DataWriter,
    writeback::{Notification, Prepared, Statement},
};
use maka_host_runtime::application::RootCallError;
use maka_plugin_core::operation::RecoveryRef;
use serde::de::DeserializeOwned;
use std::{collections::BTreeSet, time::Duration};
use uuid::Uuid;

pub(super) fn validate_id(id: &str) -> Result<(), String> {
    entity_id(id).map_err(|_| format!("Invalid Root or Session ID '{id}'"))
}

pub(super) fn session_target(
    root: Option<String>,
    session: &str,
) -> Result<(Option<String>, String), String> {
    if let Some(root) = &root {
        validate_id(root)?;
    }
    if !session.starts_with("maka://root/") {
        return Ok((root, session.to_owned()));
    }
    let Some(ResourceAddress::RootSession(address)) = ResourceAddress::parse(session)? else {
        return Err("Root-qualified Session URI required".into());
    };
    let (qualified_root, address) = address.into_parts();
    if root.is_some_and(|root| root != qualified_root) {
        return Err("rootId does not match the Session URI".into());
    }
    match address {
        ResourceAddress::Session {
            session_id,
            through: None,
        } => Ok((Some(qualified_root), session_id)),
        _ => Err("Root-qualified Session URI must identify a Session".into()),
    }
}

fn digest(operation: &Operation) -> Result<String, String> {
    serde_json::to_vec(operation)
        .map(|bytes| content_digest(&bytes))
        .map_err(|e| e.to_string())
}

fn payload(operation: Operation) -> Result<Value, String> {
    let request_digest = digest(&operation)?;
    serde_json::to_value(DeliveryRequest {
        operation,
        request_digest,
    })
    .map_err(|e| e.to_string())
}

pub(super) fn outgoing(operation: Operation) -> Result<Outgoing, String> {
    Ok(Outgoing {
        op_id: operation.op_id,
        request: payload(operation)?,
    })
}

pub(super) fn related_id(operation: Uuid, context: &[&str]) -> Uuid {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    digest.update(operation.as_bytes());
    for field in context {
        digest.update((field.len() as u64).to_be_bytes());
        digest.update(field.as_bytes());
    }
    let bytes: [u8; 32] = digest.finalize().into();
    uuid::Builder::from_custom_bytes(bytes[..16].try_into().expect("16 digest bytes")).into_uuid()
}

fn clock() -> Result<i64, String> {
    now().try_into().map_err(|_| "invalid clock".into())
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CompletionRoute {
    source_root: String,
    original_op_id: Uuid,
    hop_count: u8,
    destination: CompletionDestination,
}

pub(super) struct RoomRelay {
    pub inbox: Inbox,
    pub author: RoomAuthor,
    pub hop: u8,
}

impl Owner {
    fn root_writer(&self) -> Result<DataWriter, String> {
        self.store.data_writer().map_err(|e| e.to_string())
    }

    pub(super) async fn create_remote(
        &self,
        input: SessionCreateInput,
        target: String,
        request: &RecoveryRef,
        scope: &Scope,
    ) -> Result<NativeMutation<SessionCreateOutput>, String> {
        validate_remote_create(&input)?;
        self.call_root(Operation {
            op_id: request.operation,
            source_root: self.data_source.state_domain.clone(),
            target_root: target,
            hop_count: self.outgoing_hop(scope).await?,
            action: Action::Create {
                input: Box::new(input),
            },
        })
        .await
        .map(NativeMutation::Returned)
    }

    pub(super) async fn send_remote(
        &self,
        input: SessionSendInput,
        target: String,
        request: &RecoveryRef,
        scope: &Scope,
    ) -> Result<NativeMutation<SendResult>, String> {
        validate_id(&input.session_id)?;
        if self.settings.bot {
            self.bot.load().await.map_err(|e| e.to_string())?;
        }
        if scope
            .identity
            .agent()
            .is_some_and(|caller| self.bot.is(&caller.session_id))
        {
            return Ok(NativeMutation::Returned(SendResult::NotYourWorker {
                session_id: input.session_id,
            }));
        }
        let watches_completion = scope.identity.agent().is_some()
            && !matches!(input.on_complete, Some(SessionNotifyMode::None));
        let operation = Operation {
            op_id: request.operation,
            source_root: self.data_source.state_domain.clone(),
            target_root: target,
            hop_count: self.outgoing_hop(scope).await?,
            action: Action::Send {
                input: Box::new(input),
                caller: scope.identity.agent().cloned(),
            },
        };
        let router = self.root_router.as_ref().ok_or_else(|| {
            format!(
                "No cross-Root route configured for '{}'",
                operation.target_root
            )
        })?;
        let root = operation.target_root.clone();
        let outgoing = outgoing(operation)?;
        let op_id = outgoing.op_id;
        let request = outgoing.request;
        if watches_completion {
            self.message_writer(scope)?
                .write(RecordDirectDispatch {
                    owner: self.run_owner(),
                    outgoing: Outgoing {
                        op_id,
                        request: request.clone(),
                    },
                })
                .await
                .map_err(|e| e.to_string())?;
        }
        let value = router
            .call(&root, ENDPOINT, DELIVER, request, Some(op_id))
            .await
            .map_err(|e| e.to_string())?;
        let receipt = serde_json::from_value(value).map_err(|e| e.to_string())?;
        Ok(NativeMutation::Returned(receipt))
    }

    async fn outgoing_hop(&self, scope: &Scope) -> Result<u8, String> {
        let hop = match scope.identity.agent() {
            None => 0,
            Some(execution) => self
                .caller_room_hop(execution, None)
                .await?
                .unwrap_or(0)
                .saturating_add(1),
        };
        if hop > MAX_HOPS {
            return Err("agent_room_hop_limit_reached".into());
        }
        Ok(hop)
    }

    async fn call_root<T: DeserializeOwned>(&self, operation: Operation) -> Result<T, String> {
        let router = self.root_router.as_ref().ok_or_else(|| {
            format!(
                "No cross-Root route configured for '{}'",
                operation.target_root
            )
        })?;
        let op_id = operation.op_id;
        let root = operation.target_root.clone();
        let value = router
            .call(&root, ENDPOINT, DELIVER, payload(operation)?, Some(op_id))
            .await
            .map_err(|e| e.to_string())?;
        serde_json::from_value(value).map_err(|e| e.to_string())
    }

    pub(crate) async fn read_root_resource(
        self: &Arc<Self>,
        input: ReadInput,
        scope: &Scope,
        source_root: Option<&str>,
    ) -> Result<ReadOutput, String> {
        self.require_root_ingress(scope, source_root)?;
        let mut request = input.resolve().map_err(|e| e.to_string())?;
        let Some(ResourceAddress::RootSession(address)) = ResourceAddress::parse(request.path())?
        else {
            return Err("Read requires a Root-qualified Session resource".into());
        };
        if address.root_id() != self.data_source.state_domain {
            return Err("Read address belongs to another Root".into());
        }
        let resource = address.into_parts().1;
        let session_id = match &resource {
            ResourceAddress::Session { session_id, .. }
            | ResourceAddress::SessionToolResult { session_id, .. }
            | ResourceAddress::SessionAttachment { session_id, .. } => session_id,
            _ => unreachable!("Root qualifier only permits supported Session resources"),
        };
        if self
            .scoped_session(scope, session_id)
            .await?
            .configuration
            .incognito
        {
            return Err("Private Sessions cannot be read across Roots".into());
        }

        use maka_files_native::{Output, resource};
        let output = match resource {
            ResourceAddress::Session {
                session_id,
                through,
            } => {
                let (markdown, through) = self
                    .render_session_markdown(&session_id, through, scope)
                    .await?;
                if !request.is_continuation() {
                    request
                        .bind_resource(&ResourceAddress::Session {
                            session_id,
                            through,
                        })
                        .map_err(|e| e.to_string())?;
                }
                let page = request
                    .page_with_budget(&markdown, resource::page_budget())
                    .map_err(|e| e.to_string())?;
                Output::Json(serde_json::to_value(page).map_err(|e| e.to_string())?)
            }
            ResourceAddress::SessionToolResult {
                session_id,
                event_id,
            } => resource::read_tool_result(
                self.root_writer()?,
                self.run_owner(),
                session_id,
                event_id,
                request,
                &scope.cancellation,
            )
            .await
            .map_err(|e| e.to_string())?,
            ResourceAddress::SessionAttachment {
                session_id,
                attachment_id,
            } => resource::read_attachment(
                self.root_writer()?,
                self.run_owner(),
                session_id,
                attachment_id,
                request,
                &scope.cancellation,
            )
            .await
            .map_err(|e| e.to_string())?,
            _ => unreachable!("Root qualifier only permits supported Session resources"),
        };
        Ok(match output {
            Output::Json(value) => ReadOutput::Page { value },
            Output::Image { mime_type, bytes } => ReadOutput::Image {
                mime_type,
                data: STANDARD.encode(bytes),
            },
        })
    }

    fn require_root_ingress(&self, scope: &Scope, source_root: Option<&str>) -> Result<(), String> {
        if !matches!(
            scope.identity,
            maka_capabilities::call::Identity::Remote { .. }
        ) || self.store.checkpoint_execution().is_some()
        {
            return Err("Cross-Root operations require an admitted Host peer".into());
        }
        #[cfg(test)]
        if source_root.is_none() && self.root_router.is_some() {
            return Ok(());
        }
        source_root
            .map(|_| ())
            .ok_or_else(|| "cross_root_source_unbound".into())
    }

    pub(crate) async fn deliver_root_operation(
        self: &Arc<Self>,
        request: DeliveryRequest,
        transport_operation: &RecoveryRef,
        scope: &Scope,
        source_root: Option<&str>,
    ) -> Result<NativeMutation<Value>, String> {
        self.require_root_ingress(scope, source_root)?;
        let operation = request.operation;
        validate_id(&operation.source_root)?;
        if source_root.is_some_and(|root| root != operation.source_root) {
            return Err("cross_root_source_peer_mismatch".into());
        }
        if operation.target_root != self.data_source.state_domain
            || operation.source_root == operation.target_root
        {
            return Err("cross_root_wrong_destination".into());
        }
        if operation.op_id.is_nil() {
            return Err("cross_root_invalid_operation_id".into());
        }
        if operation.hop_count > MAX_HOPS {
            return Err("agent_room_hop_limit_reached".into());
        }
        if request.request_digest != digest(&operation)? {
            return Err("cross_root_invalid_request_digest".into());
        }
        let inbox = Inbox {
            source_root: operation.source_root,
            op_id: operation.op_id,
            digest: request.request_digest,
        };
        let writer = self.root_writer()?;
        if let Some(receipt) = inbox.receipt(&writer).await.map_err(|e| e.to_string())? {
            return Ok(NativeMutation::Returned(receipt));
        }
        let hop = operation.hop_count;
        match operation.action {
            Action::Create { input } => {
                validate_remote_create(&input)?;
                let material = serde_json::json!({
                    "sourceRevision": input.source_revision,
                    "patchDigest": input.patch_digest,
                });
                let result = self
                    .create_session_tool_local(
                        *input,
                        transport_operation,
                        scope,
                        Some(creation::Relay {
                            inbox: inbox.clone(),
                            material: material.clone(),
                        }),
                    )
                    .await?;
                match result {
                    NativeMutation::Returned(value) => {
                        settle(&writer, inbox, &value, Some(material), None)
                    }
                    NativeMutation::Computed { change } => Ok(NativeMutation::Computed { change }),
                    NativeMutation::Commit { .. } => {
                        unreachable!("new Session creation computes its receipt")
                    }
                }
            }
            Action::Wake {
                source_room_id,
                source_message_id,
                target_session_id,
                author,
                mut message,
                evidence,
            } => {
                validate_id(&source_room_id)?;
                validate_id(&source_message_id)?;
                validate_id(&target_session_id)?;
                for item in evidence {
                    message.push_str(&format!(
                        "\n\nPublished evidence: {} ({}, {} bytes) {}",
                        item.name, item.digest, item.bytes, item.uri
                    ));
                }
                let destination = CompletionDestination::Room {
                    session_id: source_room_id.clone(),
                    message_id: source_message_id.clone(),
                };
                let origin = MessageOrigin::Room {
                    root_id: Some(inbox.source_root.clone()),
                    session_id: source_room_id,
                    message_id: source_message_id,
                    author,
                    reply_to: None,
                    mentions: Vec::new(),
                    hop_count: Some(hop),
                };
                if self
                    .rooms()?
                    .exists(&target_session_id)
                    .await
                    .map_err(|e| e.to_string())?
                {
                    return Err("A Room wake must target an Agent Session".into());
                }
                let send = new_send(target_session_id, message);
                self.admit_root_send(
                    send,
                    Some(origin),
                    Some(SendCompletion::Watch {
                        destination,
                        hop_count: hop,
                    }),
                    inbox,
                    transport_operation,
                    scope,
                )
                .await
            }
            Action::Send { input, caller } => {
                validate_id(&input.session_id)?;
                if input.root_id.is_some() {
                    return Err("A delivered SessionSend must name a Session on this Root".into());
                }
                let is_room = self
                    .rooms()?
                    .exists(&input.session_id)
                    .await
                    .map_err(|e| e.to_string())?;
                if is_room {
                    let author = match caller {
                        Some(caller) => RoomAuthor::Remote {
                            root_id: inbox.source_root.clone(),
                            session_id: caller.session_id,
                        },
                        None => RoomAuthor::Human,
                    };
                    return self
                        .send_room_relay(
                            to_send(*input),
                            transport_operation,
                            scope,
                            Some(RoomRelay { inbox, author, hop }),
                        )
                        .await
                        .map(|result| match result {
                            NativeMutation::Computed { change } => {
                                NativeMutation::Computed { change }
                            }
                            _ => unreachable!("Room post computes its receipt"),
                        });
                }
                let destination = caller.as_ref().and_then(|caller| {
                    (!matches!(input.on_complete, Some(SessionNotifyMode::None))).then(|| {
                        CompletionDestination::Session {
                            session_id: caller.session_id.clone(),
                        }
                    })
                });
                let origin = MessageOrigin::CrossRoot {
                    root_id: inbox.source_root.clone(),
                    session_id: caller.map(|caller| caller.session_id),
                    hop_count: hop,
                };
                self.admit_root_send(
                    to_send(*input),
                    Some(origin),
                    destination.map(|destination| SendCompletion::Watch {
                        destination,
                        hop_count: hop,
                    }),
                    inbox,
                    transport_operation,
                    scope,
                )
                .await
            }
            Action::Complete {
                original_op_id,
                destination,
                worker_session_id,
                message_id,
                status,
            } => {
                if inbox.op_id
                    != related_id(
                        original_op_id,
                        &[
                            "complete",
                            &self.data_source.state_domain,
                            &inbox.source_root,
                        ],
                    )
                {
                    return Err("cross_root_invalid_completion_id".into());
                }
                let worker = ResourceAddress::Session {
                    session_id: worker_session_id.clone(),
                    through: None,
                }
                .format_qualified(&inbox.source_root)?;
                validate_id(&message_id)?;
                let label = match status {
                    CompletionStatus::Completed => "completed",
                    CompletionStatus::Failed => "failed",
                    CompletionStatus::Cancelled => "was cancelled",
                };
                let text = format!("Remote Agent {worker} {label} message {message_id}.");
                match destination {
                    CompletionDestination::Room {
                        session_id,
                        message_id,
                    } => {
                        validate_id(&session_id)?;
                        validate_id(&message_id)?;
                        self.scoped_session(scope, &session_id).await?;
                        let room = self.rooms()?;
                        let post = Post {
                            session: session_id.clone(),
                            id: format!("m_{}", inbox.op_id),
                            at: UnixMillis(clock()?),
                            author: RoomAuthor::Remote {
                                root_id: inbox.source_root.clone(),
                                session_id: worker_session_id.clone(),
                            },
                            content: text.into(),
                            reply_to: Some(message_id.clone()),
                            mentions: Vec::new(),
                            deliveries: Vec::new(),
                            published_evidence: Vec::new(),
                        };
                        let change = writer
                            .prepare_result(|_| {
                                Ok(RoomCompletion {
                                    inbox,
                                    owner: self.run_owner(),
                                    original_op_id,
                                    session_id,
                                    source_message_id: message_id,
                                    worker_session_id: worker_session_id.clone(),
                                    post: room.post_statement(post),
                                })
                            })
                            .map_err(|e| e.to_string())?;
                        Ok(NativeMutation::Computed { change })
                    }
                    CompletionDestination::Session { session_id } => {
                        validate_id(&session_id)?;
                        let original = OriginalDirectDispatch {
                            owner: self.run_owner(),
                            op_id: original_op_id,
                            target_root: inbox.source_root.clone(),
                            worker_session: worker_session_id.clone(),
                            caller_session: session_id.clone(),
                        };
                        let send = new_send(session_id, text);
                        let origin = MessageOrigin::CrossRoot {
                            root_id: inbox.source_root.clone(),
                            session_id: Some(worker_session_id),
                            hop_count: hop,
                        };
                        self.admit_root_send(
                            send,
                            Some(origin),
                            Some(SendCompletion::Verify(original)),
                            inbox,
                            transport_operation,
                            scope,
                        )
                        .await
                    }
                }
            }
        }
    }

    async fn admit_root_send(
        self: &Arc<Self>,
        input: Send,
        origin: Option<MessageOrigin>,
        completion: Option<SendCompletion>,
        inbox: Inbox,
        request: &RecoveryRef,
        scope: &Scope,
    ) -> Result<NativeMutation<Value>, String> {
        if !input.mentions.is_empty() || input.reply_to.is_some() {
            return Err("agent_room_message_required".into());
        }
        let key = self.send_key(request, &input.session_id);
        let mut message: MessageInput = input.message.clone().into();
        message.attachments = self
            .attachment_refs(&input.session_id, input.attachments.clone(), scope)
            .await?;
        let writer = self.root_writer()?;
        match self
            .prepare_agent_send(input, message, origin, &key, request, scope)
            .await?
        {
            PreparedSend::Returned(value) => {
                let original = match completion {
                    Some(SendCompletion::Verify(original)) => Some(original),
                    _ => None,
                };
                settle(&writer, inbox, &value, None, original)
            }
            PreparedSend::Ready {
                mut value,
                statement,
            } => {
                let (watch, original) = match completion {
                    Some(SendCompletion::Watch {
                        destination,
                        hop_count,
                    }) => {
                        value.completion = Some(CompletionRegistration::Registered);
                        let watch = Watch {
                            session: value.session_id.clone(),
                            message: value.message_id.clone(),
                            route: serde_json::to_value(CompletionRoute {
                                source_root: inbox.source_root.clone(),
                                original_op_id: inbox.op_id,
                                hop_count,
                                destination,
                            })
                            .map_err(|e| e.to_string())?,
                        };
                        (Some(watch), None)
                    }
                    Some(SendCompletion::Verify(original)) => (None, Some(original)),
                    None => (None, None),
                };
                let change = writer
                    .prepare_result(|_| {
                        Ok(RootSend {
                            owner: self.run_owner(),
                            inbox,
                            value,
                            statement,
                            watch,
                            original,
                        })
                    })
                    .map_err(|e| e.to_string())?;
                Ok(NativeMutation::Computed { change })
            }
        }
    }

    pub(super) fn start_root_delivery(self: &Arc<Self>) {
        let Some(router) = self.root_router.clone() else {
            return;
        };
        let owner = self.clone();
        self.background(move |stop| async move {
            let mut changes = owner.store.subscribe_changes();
            loop {
                match owner.dispatch_next_root(&*router, &stop).await {
                    Ok(NextDispatch::Ready) => continue,
                    Ok(NextDispatch::Closed) => return,
                    Ok(NextDispatch::Wait(Some(delay))) => tokio::select! {
                        () = stop.cancelled() => return,
                        () = tokio::time::sleep(delay) => {},
                        result = changes.changed() => if result.is_err() { return; },
                    },
                    Ok(NextDispatch::Wait(None)) => tokio::select! {
                        () = stop.cancelled() => return,
                        result = changes.changed() => if result.is_err() { return; },
                    },
                    Err(error) => {
                        tracing::error!(%error, "Cross-Root outbox stopped");
                        return;
                    }
                }
            }
        });
        let owner = self.clone();
        self.background(move |stop| async move {
            let mut changes = owner.store.subscribe_changes();
            loop {
                if let Err(error) = owner.publish_root_completions(&stop).await {
                    tracing::error!(%error, "Cross-Root completion publication failed");
                }
                tokio::select! {
                    () = stop.cancelled() => return,
                    result = changes.changed() => if result.is_err() { return; },
                }
            }
        });
    }

    async fn dispatch_next_root(
        &self,
        router: &dyn maka_host_runtime::application::RootRouter,
        stop: &CancellationToken,
    ) -> Result<NextDispatch, String> {
        let writer = self.root_writer()?;
        let Some((op_id, at, request)) = writer
            .query(NextOutgoing(self.run_owner()))
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(NextDispatch::Wait(None));
        };
        let delay = at.saturating_sub(clock()?);
        if delay > 0 {
            return Ok(NextDispatch::Wait(Some(Duration::from_millis(
                delay as u64,
            ))));
        }
        let target = request
            .pointer("/operation/targetRoot")
            .and_then(Value::as_str)
            .ok_or("Stored cross-Root operation has no target")?
            .to_owned();
        let result = tokio::select! {
            biased;
            () = stop.cancelled() => return Ok(NextDispatch::Closed),
            result = router.call(&target, ENDPOINT, DELIVER, request, Some(Uuid::new_v4())) => result,
        };
        let result = match result {
            Ok(value) => Dispatch::Settled(value),
            Err(RootCallError::Rejected(error)) => {
                Dispatch::Settled(serde_json::json!({ "error": error }))
            }
            Err(RootCallError::Unavailable(error)) => {
                tracing::debug!(%target, %op_id, %error, "Cross-Root delivery deferred");
                Dispatch::RetryAt(clock()?.saturating_add(2_000))
            }
        };
        let Some(_producer) = self.producer().await else {
            return Ok(NextDispatch::Closed);
        };
        writer
            .write(SetDispatch {
                owner: self.run_owner(),
                op_id,
                result,
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(NextDispatch::Ready)
    }

    async fn publish_root_completions(&self, stop: &CancellationToken) -> Result<(), String> {
        let writer = self.root_writer()?;
        let mut after = None;
        while !stop.is_cancelled() {
            let watches = writer
                .query(PendingWatches {
                    owner: self.run_owner(),
                    after,
                })
                .await
                .map_err(|e| e.to_string())?;
            let Some(last) = watches.last() else {
                return Ok(());
            };
            after = Some((last.session.clone(), last.message.clone()));
            let mut runs = BTreeSet::new();
            let mut resolutions = Vec::with_capacity(watches.len());
            for watch in watches {
                let resolution = self
                    .durable
                    .queue()
                    .resolve_message(watch.session.clone(), watch.message.clone())
                    .await
                    .map_err(|e| e.to_string())?;
                if let MessageResolution::Delivered { run, .. } = resolution {
                    runs.insert(run);
                }
                resolutions.push((watch, resolution));
            }
            let states = self
                .durable
                .notification_states(self.run_owner(), runs)
                .await
                .map_err(|e| e.to_string())?;
            for (watch, resolution) in resolutions {
                let terminal = match resolution {
                    MessageResolution::Delivered { run, .. } => {
                        states.get(&run).and_then(|state| state.terminal.clone())
                    }
                    MessageResolution::Cancelled | MessageResolution::Missing => {
                        Some(Terminal::Cancelled)
                    }
                    MessageResolution::Pending => None,
                };
                let status = match terminal {
                    Some(Terminal::Completed) => CompletionStatus::Completed,
                    Some(Terminal::Failed) => CompletionStatus::Failed,
                    Some(Terminal::Cancelled) => CompletionStatus::Cancelled,
                    None => continue,
                };
                let route: CompletionRoute =
                    serde_json::from_value(watch.route.clone()).map_err(|e| e.to_string())?;
                let outgoing = outgoing(Operation {
                    op_id: related_id(
                        route.original_op_id,
                        &[
                            "complete",
                            &route.source_root,
                            &self.data_source.state_domain,
                        ],
                    ),
                    source_root: self.data_source.state_domain.clone(),
                    target_root: route.source_root,
                    hop_count: route.hop_count,
                    action: Action::Complete {
                        original_op_id: route.original_op_id,
                        destination: route.destination,
                        worker_session_id: watch.session.clone(),
                        message_id: watch.message.clone(),
                        status,
                    },
                })?;
                let Some(_producer) = self.producer().await else {
                    return Ok(());
                };
                writer
                    .write(PublishCompletion {
                        owner: self.run_owner(),
                        watch,
                        outgoing,
                    })
                    .await
                    .map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }
}

enum NextDispatch {
    Ready,
    Wait(Option<Duration>),
    Closed,
}

fn validate_remote_create(input: &SessionCreateInput) -> Result<(), String> {
    if input.target_root.is_some() || input.fork_from.is_some() {
        return Err("Cross-Root creation requires a new Session on the target Root".into());
    }
    match &input.workspace {
        None
        | Some(SessionWorkspaceTarget::Same | SessionWorkspaceTarget::Worktree { path: None }) => {
            Err("Cross-Root creation requires an explicit workspace on the target Root".into())
        }
        _ => Ok(()),
    }
}

fn new_send(session_id: String, message: String) -> Send {
    Send {
        session_id,
        message,
        delivery: Some(SendDelivery::Queue),
        on_complete: None,
        backend: None,
        expected_run_id: None,
        attachments: Vec::new(),
        mentions: Vec::new(),
        reply_to: None,
        quotes: Vec::new(),
    }
}

fn to_send(input: SessionSendInput) -> Send {
    Send {
        session_id: input.session_id,
        message: input.message,
        delivery: input.delivery,
        on_complete: None,
        backend: input.backend,
        expected_run_id: input.expected_run_id,
        attachments: input.attachments,
        mentions: input.mentions,
        reply_to: input.reply_to,
        quotes: Vec::new(),
    }
}

enum SendCompletion {
    Watch {
        destination: CompletionDestination,
        hop_count: u8,
    },
    Verify(OriginalDirectDispatch),
}

fn settle(
    writer: &DataWriter,
    inbox: Inbox,
    receipt: &impl Serialize,
    material: Option<Value>,
    original: Option<OriginalDirectDispatch>,
) -> Result<NativeMutation<Value>, String> {
    let receipt = serde_json::to_value(receipt).map_err(|e| e.to_string())?;
    let change = writer
        .prepare_result(|_| {
            Ok(RecordReceipt {
                inbox,
                receipt,
                material,
                original,
            })
        })
        .map_err(|e| e.to_string())?;
    Ok(NativeMutation::Computed { change })
}

fn unchanged(value: Value) -> Prepared<Value> {
    Prepared {
        value,
        changed: false,
        notification: Notification::NONE,
    }
}

struct RecordReceipt {
    inbox: Inbox,
    receipt: Value,
    material: Option<Value>,
    original: Option<OriginalDirectDispatch>,
}

impl Statement for RecordReceipt {
    type Value = Value;
    type Output = Value;

    fn execute(&self, db: &rusqlite::Connection) -> Result<Prepared<Value>, StoreError> {
        if let Some(original) = self.inbox.read(db)? {
            return Ok(unchanged(original));
        }
        if let Some(original) = &self.original {
            original.verify(db)?;
        }
        self.inbox
            .record(db, &self.receipt, self.material.as_ref())?;
        Ok(Prepared {
            value: self.receipt.clone(),
            changed: true,
            notification: Notification::NONE,
        })
    }

    fn committed(value: Value) -> Value {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        matches!(
            error.underlying(),
            StoreError::InvalidTransition(_) | StoreError::SessionNotFound
        )
    }
}

struct RootSend {
    owner: RunOwner,
    inbox: Inbox,
    value: super::send::QueuedSend,
    statement: Box<PreparedAgentSend>,
    watch: Option<Watch>,
    original: Option<OriginalDirectDispatch>,
}

impl Statement for RootSend {
    type Value = Value;
    type Output = Value;

    fn retain(&self) -> Vec<Arc<dyn std::marker::Send + Sync>> {
        self.statement.retain()
    }

    fn execute(&self, db: &rusqlite::Connection) -> Result<Prepared<Value>, StoreError> {
        if let Some(original) = self.inbox.read(db)? {
            return Ok(unchanged(original));
        }
        if let Some(original) = &self.original {
            original.verify(db)?;
        }
        let queued = self.statement.execute(db)?;
        if let Some(watch) = &self.watch {
            watch.insert(db, &self.owner)?;
        }
        let receipt = serde_json::to_value(self.value.clone().receipt(queued.value.revision))?;
        self.inbox.record(db, &receipt, None)?;
        Ok(Prepared {
            value: receipt,
            changed: true,
            notification: queued.notification,
        })
    }

    fn committed(value: Value) -> Value {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        Inbox::is_conflict(error)
            || OriginalDirectDispatch::is_missing(error)
            || PreparedAgentSend::isolated_rejection(error)
    }
}

struct RoomCompletion {
    inbox: Inbox,
    owner: RunOwner,
    original_op_id: Uuid,
    session_id: String,
    source_message_id: String,
    worker_session_id: String,
    post: maka_agent_state::room::PostStatement,
}

impl Statement for RoomCompletion {
    type Value = Value;
    type Output = Value;

    fn execute(&self, db: &rusqlite::Connection) -> Result<Prepared<Value>, StoreError> {
        if let Some(original) = self.inbox.read(db)? {
            return Ok(unchanged(original));
        }
        let owner = serde_json::to_string(&self.owner)?;
        let matches: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_cross_root_outbox WHERE owner=?1 AND op_id=?2 AND room=?3
                AND json_extract(request_json, '$.operation.targetRoot')=?4
                AND json_extract(request_json, '$.operation.action.sourceMessageId')=?5
                AND json_extract(request_json, '$.operation.action.targetSessionId')=?6)",
            rusqlite::params![
                owner, self.original_op_id.to_string(), self.session_id, self.inbox.source_root,
                self.source_message_id, self.worker_session_id,
            ],
            |row| row.get(0),
        )?;
        if !matches {
            return Err(StoreError::InvalidTransition(
                "cross_root_completion_without_original_delivery".into(),
            ));
        }
        let posted = self.post.execute(db)?;
        let receipt = serde_json::json!({ "messageId": posted.value.id });
        self.inbox.record(db, &receipt, None)?;
        Ok(Prepared {
            value: receipt,
            changed: true,
            notification: posted.notification,
        })
    }

    fn committed(value: Value) -> Value {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        matches!(
            error.underlying(),
            StoreError::InvalidTransition(_) | StoreError::SessionNotFound
        )
    }
}
