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

//! First-class JavaScript Host execution adapter: supports instance-level
//! background lifecycle, streaming Host subscriptions/mutations, and
//! Host-managed HTTP/WebSocket/process I/O with deterministic teardown.

mod io;

use futures_util::future::BoxFuture;
use io::IoState;
use maka_host_runtime::{
    application::{
        Context, Handler, HandlerError, HandlerResult, HandlerValue, Mutation, NativeRequest,
        NativeServices, Result, Subscription,
        abi::{HostActivation, HostObservation, HostRequest},
        backend::{self, HostInstanceContext},
        operations::receipt_value,
        requests::materialize_instance_attachments,
    },
    storage::{StateChange, Storage},
};
use maka_js_runtime::plugin::{Captured, ContextOwner, Limits, Vm};
use maka_plugin_core::{
    contract::Interface, package::EntryDeclaration, runtime::Published, storage::Store as _,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Mutex as AsyncMutex, Notify};
use tokio_util::sync::CancellationToken;

pub fn factory(limits: Limits) -> Arc<dyn backend::Factory> {
    Arc::new(Factory(limits))
}

struct Factory(Limits);
impl backend::Factory for Factory {
    fn create(&self) -> Result<Arc<dyn backend::Realm>> {
        Vm::scoped(self.0.clone())
            .map(|vm| Arc::new(Realm(vm)) as Arc<dyn backend::Realm>)
            .map_err(message)
    }
}

struct Realm(Vm);
impl backend::Realm for Realm {
    fn load(&self, name: String, source: String) -> Result<Arc<dyn backend::Module>> {
        self.0
            .load(name, source)
            .map(|module| {
                Arc::new(Module {
                    module,
                    runtime: Arc::new(Mutex::new(None)),
                    owner: Arc::new(Mutex::new(None)),
                }) as Arc<dyn backend::Module>
            })
            .map_err(message)
    }
    fn is_terminated(&self) -> bool {
        self.0.is_terminated()
    }
    fn failed(&self) -> BoxFuture<'static, String> {
        let vm = self.0.clone();
        Box::pin(async move { vm.failed().await.to_string() })
    }
    fn shutdown(&self) -> BoxFuture<'static, ()> {
        let vm = self.0.clone();
        Box::pin(async move { vm.shutdown().await })
    }
}

struct SubscriptionSlot {
    subscription: Subscription,
    owned_request: Option<NativeRequest>,
}

struct ActiveSubscription {
    close_requested: CancellationToken,
    producer_stop: CancellationToken,
    slot: AsyncMutex<Option<SubscriptionSlot>>,
}

struct MutationSlot {
    mutation: Mutation,
    owned_request: Option<NativeRequest>,
}

struct ActiveMutation {
    cancel: CancellationToken,
    slot: AsyncMutex<Option<MutationSlot>>,
}

struct InflightGuard {
    runtime: Arc<ActivationRuntime>,
}

impl Drop for InflightGuard {
    fn drop(&mut self) {
        if self.runtime.inflight.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.runtime.inflight_zero.notify_waiters();
        }
    }
}

#[derive(Default)]
struct RequestStreamsState {
    closed: bool,
    subscriptions: Vec<u64>,
    mutations: Vec<u64>,
}

#[derive(Default)]
struct RequestStreams(Mutex<RequestStreamsState>);

impl RequestStreams {
    fn record_subscription(&self, id: u64) -> bool {
        let mut state = self.0.lock().unwrap();
        if state.closed {
            return false;
        }
        state.subscriptions.push(id);
        true
    }

    fn record_mutation(&self, id: u64) -> bool {
        let mut state = self.0.lock().unwrap();
        if state.closed {
            return false;
        }
        state.mutations.push(id);
        true
    }

    fn close_and_take(&self) -> (Vec<u64>, Vec<u64>) {
        let mut state = self.0.lock().unwrap();
        state.closed = true;
        (
            std::mem::take(&mut state.subscriptions),
            std::mem::take(&mut state.mutations),
        )
    }
}

struct ActivationRuntime {
    services: NativeServices,
    state: Result<Storage>,
    shutdown: CancellationToken,
    next_id: AtomicU64,
    inflight: AtomicUsize,
    inflight_zero: Notify,
    subscriptions: Mutex<HashMap<u64, Arc<ActiveSubscription>>>,
    mutations: Mutex<HashMap<u64, Arc<ActiveMutation>>>,
    io: IoState,
}

impl ActivationRuntime {
    fn new(instance: HostInstanceContext) -> Arc<Self> {
        let shutdown = CancellationToken::new();
        Arc::new(Self {
            services: instance.services,
            state: instance.state,
            io: IoState::new(shutdown.clone()),
            shutdown,
            next_id: AtomicU64::new(1),
            inflight: AtomicUsize::new(0),
            inflight_zero: Notify::new(),
            subscriptions: Mutex::new(HashMap::new()),
            mutations: Mutex::new(HashMap::new()),
        })
    }

    fn track_inflight(self: &Arc<Self>) -> Result<InflightGuard> {
        self.inflight.fetch_add(1, Ordering::AcqRel);
        let guard = InflightGuard {
            runtime: self.clone(),
        };
        if self.shutdown.is_cancelled() {
            drop(guard);
            return Err("plugin activation is closing".into());
        }
        Ok(guard)
    }

    fn new_instance_request(
        self: &Arc<Self>,
    ) -> Result<(NativeRequest, CancellationToken, InflightGuard)> {
        let guard = self.track_inflight()?;
        let cancel = self.shutdown.child_token();
        let request = self
            .services
            .request(maka_capabilities::call::Identity::Native, cancel.clone())?;
        Ok((request, cancel, guard))
    }

    async fn finish_subscription_entry(entry: Arc<ActiveSubscription>) -> Result<Value> {
        entry.close_requested.cancel();
        entry.producer_stop.cancel();
        let mut guard = entry.slot.lock().await;
        if let Some(mut slot) = guard.take() {
            slot.subscription.cancel();
            let completion = slot.subscription.completion().await;
            if let Some(req) = slot.owned_request {
                let _ = req.finish().await;
            }
            // Active cancellation commonly makes upstream emit() return an error;
            // only cleanup failure is an error on explicit close.
            completion.cleanup?;
        }
        Ok(Value::Null)
    }

    async fn finish_mutation_entry(entry: Arc<ActiveMutation>) -> Result<Value> {
        entry.cancel.cancel();
        let mut guard = entry.slot.lock().await;
        if let Some(slot) = guard.take() {
            let completion = slot.mutation.completion().await;
            if let Some(req) = slot.owned_request {
                let _ = req.finish().await;
            }
            completion.cleanup?;
            return receipt_value(completion.reply);
        }
        Ok(Value::Null)
    }

    async fn cleanup_request_streams(&self, streams: &RequestStreams) {
        let (sub_ids, mut_ids) = streams.close_and_take();
        for id in sub_ids {
            let entry = self.subscriptions.lock().unwrap().remove(&id);
            if let Some(entry) = entry {
                let _ = Self::finish_subscription_entry(entry).await;
            }
        }
        for id in mut_ids {
            let entry = self.mutations.lock().unwrap().remove(&id);
            if let Some(entry) = entry {
                let _ = Self::finish_mutation_entry(entry).await;
            }
        }
    }

    fn handle_shared_operation(
        self: &Arc<Self>,
        operation: HostRequest,
        request_context: Option<(&Context, &Arc<RequestStreams>)>,
    ) -> Result<BoxFuture<'static, Result<Value>>> {
        let cancel = request_context
            .map(|(ctx, _)| ctx.scope().cancellation.clone())
            .unwrap_or_else(|| self.shutdown.clone());

        match operation {
            HostRequest::Subscribe {
                import,
                provider,
                method,
                input,
                attachments,
            } => {
                let runtime = self.clone();
                let req_streams = request_context.map(|(_, s)| s.clone());
                let (sub_future, owned_request, inflight) = if let Some((ctx, _)) = request_context
                {
                    let forwarded = ctx.forward_attachments(attachments)?;
                    let fut = ctx.subscribe(&import, provider, method, input, forwarded)?;
                    (fut, None, None)
                } else {
                    let resolved = materialize_instance_attachments(attachments)?;
                    let (req, _, guard) = self.new_instance_request()?;
                    let fut = req.subscribe(&import, provider, method, input, resolved)?;
                    (fut, Some(req), Some(guard))
                };
                Ok(Box::pin(async move {
                    let _inflight = inflight;
                    let subscription = match sub_future.await {
                        Ok(sub) => sub,
                        Err(error) => {
                            if let Some(req) = owned_request {
                                let _ = req.finish().await;
                            }
                            return Err(error);
                        }
                    };
                    let producer_stop = subscription.stop_token();
                    let entry = Arc::new(ActiveSubscription {
                        close_requested: CancellationToken::new(),
                        producer_stop,
                        slot: AsyncMutex::new(Some(SubscriptionSlot {
                            subscription,
                            owned_request,
                        })),
                    });
                    let id = runtime.next_id.fetch_add(1, Ordering::Relaxed);
                    let inserted = {
                        let mut map = runtime.subscriptions.lock().unwrap();
                        if runtime.shutdown.is_cancelled() || cancel.is_cancelled() {
                            false
                        } else {
                            map.insert(id, entry.clone());
                            true
                        }
                    };
                    if !inserted {
                        let _ = Self::finish_subscription_entry(entry).await;
                        return Err("plugin activation is closing".into());
                    }
                    if let Some(streams) = req_streams
                        && !streams.record_subscription(id)
                    {
                        let removed = runtime.subscriptions.lock().unwrap().remove(&id);
                        if let Some(entry) = removed {
                            let _ = Self::finish_subscription_entry(entry).await;
                        }
                        return Err("Host request already completed".into());
                    }
                    Ok(json!({ "subscriptionId": id }))
                }))
            }
            HostRequest::SubscriptionNext { subscription_id } => {
                let entry = self
                    .subscriptions
                    .lock()
                    .unwrap()
                    .get(&subscription_id)
                    .cloned()
                    .ok_or("unknown or closed subscription")?;
                let runtime = self.clone();
                Ok(Box::pin(async move {
                    let mut guard = tokio::select! {
                        _ = entry.close_requested.cancelled() => {
                            return Ok(json!({ "done": true }));
                        }
                        _ = runtime.shutdown.cancelled() => {
                            return Ok(json!({ "done": true }));
                        }
                        _ = cancel.cancelled() => {
                            return Err("Host request was revoked".into());
                        }
                        guard = entry.slot.lock() => guard,
                    };
                    let Some(active) = guard.as_mut() else {
                        return Ok(json!({ "done": true }));
                    };
                    let cancelled =
                        entry.close_requested.is_cancelled() || runtime.shutdown.is_cancelled();
                    let next = if cancelled {
                        None
                    } else {
                        tokio::select! {
                            biased;
                            _ = entry.close_requested.cancelled() => None,
                            _ = runtime.shutdown.cancelled() => None,
                            _ = cancel.cancelled() => {
                                return Err("Host request was revoked".into());
                            }
                            item = active.subscription.recv() => item,
                        }
                    };
                    match next {
                        Some(value) => Ok(json!({ "done": false, "value": value })),
                        None => {
                            let Some(slot) = guard.take() else {
                                return Ok(json!({ "done": true }));
                            };
                            runtime
                                .subscriptions
                                .lock()
                                .unwrap()
                                .remove(&subscription_id);
                            let completion = slot.subscription.completion().await;
                            if let Some(req) = slot.owned_request {
                                let _ = req.finish().await;
                            }
                            if !entry.close_requested.is_cancelled()
                                && !runtime.shutdown.is_cancelled()
                            {
                                completion.cleanup?;
                                completion.result?;
                            }
                            Ok(json!({ "done": true }))
                        }
                    }
                }))
            }
            HostRequest::SubscriptionClose { subscription_id } => {
                let entry = self.subscriptions.lock().unwrap().remove(&subscription_id);
                Ok(Box::pin(async move {
                    if let Some(entry) = entry {
                        Self::finish_subscription_entry(entry).await?;
                    }
                    Ok(Value::Null)
                }))
            }
            HostRequest::BeginMutation {
                import,
                provider,
                method,
                input,
                operation_id,
                recovery,
                attachments,
            } => {
                let runtime = self.clone();
                let req_streams = request_context.map(|(_, s)| s.clone());
                let (mut_future, owned_request, mut_cancel, inflight) =
                    if let Some((ctx, _)) = request_context {
                        let forwarded = ctx.forward_attachments(attachments)?;
                        let (mut_cancel, fut) = ctx.begin_mutation_with_cancel(
                            &import,
                            provider,
                            method,
                            input,
                            operation_id,
                            recovery,
                            forwarded,
                        )?;
                        (fut, None, mut_cancel, None)
                    } else {
                        let resolved = materialize_instance_attachments(attachments)?;
                        let (req, mut_cancel, guard) = self.new_instance_request()?;
                        let fut = req.begin_mutation(
                            &import,
                            provider,
                            method,
                            input,
                            operation_id,
                            recovery,
                            resolved,
                        )?;
                        (fut, Some(req), mut_cancel, Some(guard))
                    };
                Ok(Box::pin(async move {
                    let _inflight = inflight;
                    let mutation = match mut_future.await {
                        Ok(mutation) => mutation,
                        Err(error) => {
                            if let Some(req) = owned_request {
                                let _ = req.finish().await;
                            }
                            return Err(error);
                        }
                    };
                    let entry = Arc::new(ActiveMutation {
                        cancel: mut_cancel,
                        slot: AsyncMutex::new(Some(MutationSlot {
                            mutation,
                            owned_request,
                        })),
                    });
                    let id = runtime.next_id.fetch_add(1, Ordering::Relaxed);
                    let inserted = {
                        let mut map = runtime.mutations.lock().unwrap();
                        if runtime.shutdown.is_cancelled() || cancel.is_cancelled() {
                            false
                        } else {
                            map.insert(id, entry.clone());
                            true
                        }
                    };
                    if !inserted {
                        let _ = Self::finish_mutation_entry(entry).await;
                        return Err("plugin activation is closing".into());
                    }
                    if let Some(streams) = req_streams
                        && !streams.record_mutation(id)
                    {
                        let removed = runtime.mutations.lock().unwrap().remove(&id);
                        if let Some(entry) = removed {
                            let _ = Self::finish_mutation_entry(entry).await;
                        }
                        return Err("Host request already completed".into());
                    }
                    Ok(json!({ "mutationId": id }))
                }))
            }
            HostRequest::MutationNext { mutation_id } => {
                let entry = self
                    .mutations
                    .lock()
                    .unwrap()
                    .get(&mutation_id)
                    .cloned()
                    .ok_or("unknown or finished mutation")?;
                let runtime = self.clone();
                Ok(Box::pin(async move {
                    let mut guard = tokio::select! {
                        _ = entry.cancel.cancelled() => {
                            return Err("mutation was cancelled".into());
                        }
                        _ = runtime.shutdown.cancelled() => {
                            return Err("plugin activation is closing".into());
                        }
                        _ = cancel.cancelled() => {
                            return Err("Host request was revoked".into());
                        }
                        guard = entry.slot.lock() => guard,
                    };
                    let Some(active) = guard.as_mut() else {
                        return Err("mutation already settled".into());
                    };
                    let next = tokio::select! {
                        biased;
                        _ = entry.cancel.cancelled() => None,
                        _ = runtime.shutdown.cancelled() => None,
                        _ = cancel.cancelled() => {
                            return Err("Host request was revoked".into());
                        }
                        item = active.mutation.recv() => item,
                    };
                    match next {
                        Some(value) => Ok(json!({ "kind": "progress", "value": value })),
                        None => {
                            let Some(slot) = guard.take() else {
                                return Err("mutation already settled".into());
                            };
                            drop(guard);
                            let completion = slot.mutation.completion().await;
                            runtime.mutations.lock().unwrap().remove(&mutation_id);
                            if let Some(req) = slot.owned_request {
                                let _ = req.finish().await;
                            }
                            completion.cleanup?;
                            let reply = receipt_value(completion.reply)?;
                            Ok(json!({ "kind": "finished", "reply": reply }))
                        }
                    }
                }))
            }
            HostRequest::MutationCancel { mutation_id } => {
                let entry = self.mutations.lock().unwrap().remove(&mutation_id);
                Ok(Box::pin(async move {
                    if let Some(entry) = entry {
                        let _ = Self::finish_mutation_entry(entry).await;
                    }
                    Ok(Value::Null)
                }))
            }
            HostRequest::Fetch {
                url,
                method,
                headers,
                body,
                body_binary,
                response_binary,
                max_response_bytes,
                timeout_ms,
            } => {
                let runtime = self.clone();
                Ok(Box::pin(async move {
                    runtime
                        .io
                        .fetch(
                            url,
                            method,
                            headers,
                            body,
                            body_binary,
                            response_binary,
                            max_response_bytes,
                            timeout_ms,
                            cancel,
                        )
                        .await
                }))
            }
            HostRequest::WebSocketConnect {
                url,
                headers,
                protocols,
            } => {
                let runtime = self.clone();
                Ok(Box::pin(async move {
                    runtime.io.ws_connect(url, headers, protocols, cancel).await
                }))
            }
            HostRequest::WebSocketSend {
                socket_id,
                data,
                binary,
            } => {
                let runtime = self.clone();
                Ok(Box::pin(async move {
                    runtime.io.ws_send(socket_id, data, binary, cancel).await
                }))
            }
            HostRequest::WebSocketRecv { socket_id } => {
                let runtime = self.clone();
                Ok(Box::pin(async move {
                    runtime.io.ws_recv(socket_id, cancel).await
                }))
            }
            HostRequest::WebSocketClose {
                socket_id,
                code,
                reason,
            } => {
                let runtime = self.clone();
                Ok(Box::pin(async move {
                    runtime.io.ws_close(socket_id, code, reason).await
                }))
            }
            HostRequest::ProcessSpawn {
                command,
                args,
                cwd,
                env,
                clear_env,
            } => {
                let runtime = self.clone();
                Ok(Box::pin(async move {
                    runtime
                        .io
                        .process_spawn(command, args, cwd, env, clear_env)
                        .await
                }))
            }
            HostRequest::ProcessWrite {
                process_id,
                data,
                binary,
                close,
            } => {
                let runtime = self.clone();
                Ok(Box::pin(async move {
                    runtime
                        .io
                        .process_write(process_id, data, binary, close, cancel)
                        .await
                }))
            }
            HostRequest::ProcessRead { process_id } => {
                let runtime = self.clone();
                Ok(Box::pin(async move {
                    runtime.io.process_read(process_id, cancel).await
                }))
            }
            HostRequest::ProcessKill { process_id } => {
                let runtime = self.clone();
                Ok(Box::pin(async move {
                    runtime.io.process_kill(process_id).await
                }))
            }
            other => {
                if let Some((ctx, _)) = request_context {
                    Ok(ctx.request(other))
                } else {
                    self.handle_instance_only_operation(other)
                }
            }
        }
    }

    fn handle_instance_only_operation(
        self: &Arc<Self>,
        operation: HostRequest,
    ) -> Result<BoxFuture<'static, Result<Value>>> {
        match operation {
            HostRequest::StateRead { key } => {
                let store = self.state.clone()?;
                let guard = self.track_inflight()?;
                Ok(Box::pin(async move {
                    let _guard = guard;
                    let record = store.read(key).await.map_err(|e| e.to_string())?;
                    serde_json::to_value(record).map_err(|e| e.to_string())
                }))
            }
            HostRequest::StateScan { query } => {
                let store = self.state.clone()?;
                let guard = self.track_inflight()?;
                Ok(Box::pin(async move {
                    let _guard = guard;
                    let page = store.scan(query).await.map_err(|e| e.to_string())?;
                    serde_json::to_value(page).map_err(|e| e.to_string())
                }))
            }
            HostRequest::StateWrite { mutations } => {
                let store = self.state.clone()?;
                let guard = self.track_inflight()?;
                Ok(Box::pin(async move {
                    let _guard = guard;
                    let records = store.batch(mutations).await.map_err(|e| e.to_string())?;
                    serde_json::to_value(records).map_err(|e| e.to_string())
                }))
            }
            HostRequest::Call {
                import,
                provider,
                method,
                input,
                attachments,
            } => {
                let resolved = materialize_instance_attachments(attachments)?;
                let (req, _, guard) = self.new_instance_request()?;
                let fut = req.call(&import, provider, method, input, resolved)?;
                Ok(Box::pin(async move {
                    let _guard = guard;
                    let res = fut.await;
                    let _ = req.finish().await;
                    res
                }))
            }
            HostRequest::Mutate {
                import,
                provider,
                method,
                input,
                operation_id,
                recovery,
                attachments,
            } => {
                let resolved = materialize_instance_attachments(attachments)?;
                let (req, _, guard) = self.new_instance_request()?;
                let fut = req.mutate(
                    &import,
                    provider,
                    method,
                    input,
                    operation_id,
                    recovery,
                    resolved,
                )?;
                Ok(Box::pin(async move {
                    let _guard = guard;
                    let reply = fut.await;
                    let _ = req.finish().await;
                    receipt_value(reply?)
                }))
            }
            HostRequest::LookupIntent { operation_id } => {
                let (req, _, guard) = self.new_instance_request()?;
                let fut = req.lookup_intent(operation_id)?;
                Ok(Box::pin(async move {
                    let _guard = guard;
                    let res = fut.await;
                    let _ = req.finish().await;
                    serde_json::to_value(res?).map_err(|e| e.to_string())
                }))
            }
            HostRequest::Recover { reference } => {
                let (req, _, guard) = self.new_instance_request()?;
                let fut = req.recover(reference.clone())?;
                Ok(Box::pin(async move {
                    let _guard = guard;
                    let res = fut.await;
                    let _ = req.finish().await;
                    let reply =
                        maka_host_runtime::application::operations::receipt_reply(reference, res);
                    receipt_value(reply)
                }))
            }
            HostRequest::CompleteState { .. } => {
                Err("completeState is only available inside a durable mutation handler".into())
            }
            HostRequest::Emit { .. } => {
                Err("emit is only available inside a subscription or mutation handler".into())
            }
            HostRequest::WaitCancelled => {
                Err("waitCancelled is only available inside a request handler".into())
            }
            HostRequest::Metadata { .. } | HostRequest::Read { .. } => {
                Err("resource metadata/read is only available inside a request handler".into())
            }
            _ => Err("unsupported instance host operation".into()),
        }
    }

    async fn close(&self) {
        self.shutdown.cancel();

        let subs: Vec<_> = self
            .subscriptions
            .lock()
            .unwrap()
            .drain()
            .map(|(_, s)| s)
            .collect();
        for entry in subs {
            let _ = Self::finish_subscription_entry(entry).await;
        }

        let muts: Vec<_> = self
            .mutations
            .lock()
            .unwrap()
            .drain()
            .map(|(_, m)| m)
            .collect();
        for entry in muts {
            let _ = Self::finish_mutation_entry(entry).await;
        }

        self.io.close_all().await;

        while self.inflight.load(Ordering::Acquire) > 0 {
            let notified = self.inflight_zero.notified();
            if self.inflight.load(Ordering::Acquire) == 0 {
                break;
            }
            notified.await;
        }
    }
}

struct InstanceBridge(Arc<ActivationRuntime>);
impl maka_js_runtime::plugin::RequestBridge for InstanceBridge {
    fn invoke(
        &self,
        input: Value,
    ) -> BoxFuture<'static, std::result::Result<Value, maka_js_runtime::plugin::Error>> {
        let request = (|| {
            let operation: HostRequest = serde_json::from_value(input).map_err(message)?;
            self.0.handle_shared_operation(operation, None)
        })();
        Box::pin(async move {
            request
                .map_err(|diagnostic| maka_js_runtime::plugin::Error::Rejected { diagnostic })?
                .await
                .map_err(|diagnostic| maka_js_runtime::plugin::Error::Rejected { diagnostic })
        })
    }
}

struct Module {
    module: maka_js_runtime::plugin::Module,
    runtime: Arc<Mutex<Option<Arc<ActivationRuntime>>>>,
    owner: Arc<Mutex<Option<ContextOwner>>>,
}
impl backend::Module for Module {
    fn activate(
        &self,
        entry: Arc<EntryDeclaration>,
        configuration: Value,
        instance: HostInstanceContext,
    ) -> BoxFuture<'static, Result<backend::Exports>> {
        let module = self.module.clone();
        let host_shutdown = instance.shutdown.clone();
        let runtime = ActivationRuntime::new(instance);
        let runtime_slot = self.runtime.clone();
        let owner_slot = self.owner.clone();
        Box::pin(async move {
            let owner = ContextOwner::new(Arc::new(InstanceBridge(runtime.clone())));
            let activate_cancel = CancellationToken::new();
            let outcome = {
                let activated = async {
                    let actual: BTreeMap<String, HostActivation> = serde_json::from_value(
                        module
                            .call_with_context_cancellable(
                                vec!["activate".into()],
                                vec![configuration],
                                &owner,
                                activate_cancel.clone(),
                            )
                            .await
                            .map_err(message)?,
                    )
                    .map_err(message)?;
                    entry
                        .check_exports(&actual, |actual| &actual.contract)
                        .map_err(message)?;
                    let mut exports = BTreeMap::new();
                    for (name, actual) in actual {
                        let Interface::Service { methods } = &actual.contract.interface else {
                            return Err("Host export must declare a service".into());
                        };
                        if actual.service.is_empty() {
                            return Err("service namespace is missing".into());
                        }
                        let callbacks = module
                            .capture(actual.service, methods.keys().cloned().collect())
                            .await
                            .map_err(message)?;
                        exports.insert(
                            name,
                            Published {
                                contract: actual.contract,
                                value: Arc::new(Service {
                                    callbacks,
                                    runtime: runtime.clone(),
                                }) as Arc<dyn Handler>,
                            },
                        );
                    }
                    Ok(exports)
                };
                tokio::pin!(activated);
                tokio::select! {
                    biased;
                    result = &mut activated => result,
                    _ = host_shutdown.cancelled() => {
                        runtime.close().await;
                        activate_cancel.cancel();
                        let _ = (&mut activated).await;
                        Err("plugin activation was cancelled".into())
                    }
                }
            };
            match outcome {
                Ok(exports) => {
                    if host_shutdown.is_cancelled() || runtime.shutdown.is_cancelled() {
                        drop(owner);
                        runtime.close().await;
                        return Err("plugin activation was cancelled".into());
                    }
                    *runtime_slot.lock().unwrap() = Some(runtime);
                    *owner_slot.lock().unwrap() = Some(owner);
                    Ok(exports)
                }
                Err(error) => {
                    drop(owner);
                    runtime.close().await;
                    Err(error)
                }
            }
        })
    }
    fn close(&self) -> BoxFuture<'static, Result<()>> {
        let module = self.module.clone();
        let runtime = self.runtime.lock().unwrap().take();
        let owner = self.owner.lock().unwrap().take();
        Box::pin(async move {
            let mut hook_error: Option<String> = None;
            if let Some(runtime) = runtime {
                if let Err(error) = module
                    .call_optional_with_timeout(
                        vec!["close".into()],
                        vec![],
                        Duration::from_secs(5),
                    )
                    .await
                {
                    hook_error = Some(error.to_string());
                }
                drop(owner);
                runtime.close().await;
            } else {
                drop(owner);
            }
            let close_res = module.close().await.map_err(message);
            match (close_res, hook_error) {
                (Err(err), _) => Err(err),
                (Ok(()), Some(err)) => Err(err),
                (Ok(()), None) => Ok(()),
            }
        })
    }
}

struct Service {
    callbacks: Captured,
    runtime: Arc<ActivationRuntime>,
}
impl Handler for Service {
    fn call(
        &self,
        method: String,
        input: Value,
        context: Context,
    ) -> BoxFuture<'static, HandlerResult> {
        let callbacks = self.callbacks.clone();
        let runtime = self.runtime.clone();
        Box::pin(async move {
            let observation = serde_json::to_value(HostObservation {
                source: context.scope().identity.clone(),
                operation: context.operation().cloned(),
            })
            .map_err(|error| HandlerError::Unknown {
                diagnostic: error.to_string(),
            })?;
            let cancel = context.scope().cancellation.child_token();
            let _cancel_on_drop = CancelOnDrop(cancel.clone());
            let streams = Arc::new(RequestStreams::default());
            let request = Arc::new(Request {
                context,
                cancel,
                runtime: runtime.clone(),
                streams: streams.clone(),
                completion: Mutex::new(None),
            });
            let result = callbacks
                .call_with_context(&method, vec![input, observation], request.clone())
                .await;
            runtime.cleanup_request_streams(&streams).await;
            let value = result.map_err(|error| match error {
                maka_js_runtime::plugin::Error::Rejected { diagnostic } => {
                    HandlerError::Returned { diagnostic }
                }
                maka_js_runtime::plugin::Error::Unavailable { diagnostic } => {
                    HandlerError::Unknown { diagnostic }
                }
            })?;
            let completion = request
                .completion
                .lock()
                .expect("state completion lock poisoned")
                .take();
            match completion {
                Some((declared, state)) if declared == value => {
                    Ok(HandlerValue::Commit { value, state })
                }
                Some(_) => Err(HandlerError::Returned {
                    diagnostic: "callback output does not match its sealed state completion".into(),
                }),
                None => Ok(HandlerValue::Json(value)),
            }
        })
    }
}

struct CancelOnDrop(CancellationToken);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

struct Request {
    context: Context,
    cancel: CancellationToken,
    runtime: Arc<ActivationRuntime>,
    streams: Arc<RequestStreams>,
    completion: Mutex<Option<(Value, StateChange)>>,
}
impl maka_js_runtime::plugin::RequestBridge for Request {
    fn invoke(
        &self,
        input: Value,
    ) -> BoxFuture<'static, std::result::Result<Value, maka_js_runtime::plugin::Error>> {
        let request = (|| {
            let operation: HostRequest = serde_json::from_value(input).map_err(message)?;
            let mut completion = self
                .completion
                .lock()
                .expect("state completion lock poisoned");
            if completion.is_some() {
                return Err("callback state completion is already sealed".to_string());
            }
            match operation {
                HostRequest::CompleteState { mutations, value } => {
                    let state = self.context.prepare_state(mutations)?;
                    *completion = Some((value.clone(), state));
                    Ok(Box::pin(async move { Ok(value) }) as BoxFuture<'static, Result<Value>>)
                }
                HostRequest::WaitCancelled => {
                    let cancel = self.cancel.clone();
                    Ok(Box::pin(async move {
                        cancel.cancelled().await;
                        Ok(Value::Null)
                    }) as BoxFuture<'static, Result<Value>>)
                }
                operation => self
                    .runtime
                    .handle_shared_operation(operation, Some((&self.context, &self.streams))),
            }
        })();
        Box::pin(async move {
            request
                .map_err(|diagnostic| maka_js_runtime::plugin::Error::Rejected { diagnostic })?
                .await
                .map_err(|diagnostic| maka_js_runtime::plugin::Error::Rejected { diagnostic })
        })
    }
}

fn message(error: impl std::fmt::Display) -> String {
    error.to_string()
}

#[cfg(test)]
mod tests {
    use super::io::IoState;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio_util::sync::CancellationToken;

    async fn fetch(
        body: &[u8],
        chunked: bool,
        binary: bool,
        limit: Option<usize>,
    ) -> Result<serde_json::Value, String> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let serve = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut lines = BufReader::new(&mut socket).lines();
            while let Some(line) = lines.next_line().await.unwrap() {
                if line.is_empty() {
                    break;
                }
            }
            let mut response = b"HTTP/1.1 200 OK\r\nConnection: close\r\n".to_vec();
            if chunked {
                response.extend_from_slice(b"Transfer-Encoding: chunked\r\n\r\n");
                for chunk in body.chunks(256) {
                    response.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
                    response.extend_from_slice(chunk);
                    response.extend_from_slice(b"\r\n");
                }
                response.extend_from_slice(b"0\r\n\r\n");
            } else {
                response.extend_from_slice(
                    format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes(),
                );
                response.extend_from_slice(body);
            }
            // An over-limit client may close the connection before the write completes.
            let _ = socket.write_all(&response).await;
        };
        let io = IoState::new(CancellationToken::new());
        let request = io.fetch(
            url,
            None,
            Default::default(),
            None,
            false,
            binary,
            limit,
            Some(10_000),
            CancellationToken::new(),
        );
        tokio::pin!(request);
        tokio::select! {
            () = serve => request.await,
            result = &mut request => result,
        }
    }

    #[tokio::test]
    async fn fetch_enforces_byte_limits_in_both_response_modes() {
        for chunked in [false, true] {
            for binary in [false, true] {
                let label = if binary { "binary" } else { "text" };
                for limit in [0, 256] {
                    let body = vec![b'x'; limit + 1];
                    let error = fetch(&body, chunked, binary, Some(limit))
                        .await
                        .unwrap_err();
                    assert_eq!(
                        error,
                        format!("{label} response exceeds {limit} byte limit")
                    );
                    let response = fetch(&body[..limit], chunked, binary, Some(limit))
                        .await
                        .unwrap();
                    let expected = if binary {
                        use base64::Engine as _;
                        base64::engine::general_purpose::STANDARD.encode(&body[..limit])
                    } else {
                        "x".repeat(limit)
                    };
                    assert_eq!(response["body"], expected);
                }
            }
        }
    }

    #[tokio::test]
    async fn fetch_decodes_text_after_joining_chunks() {
        let text = format!("{}界", "a".repeat(255));
        for limit in [None, Some(text.len()), Some(text.len() + 1)] {
            let response = fetch(text.as_bytes(), true, false, limit).await.unwrap();
            assert_eq!(response["body"], text);
        }
        let response = fetch(b"\xff", false, false, Some(1)).await.unwrap();
        assert_eq!(response["body"], "�");
    }
}
