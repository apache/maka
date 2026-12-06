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
        Attachments, Context, Handler, HandlerError, HandlerResult, HandlerValue, Mutation,
        NativeRequest, NativeServices, Result, Subscription,
        abi::{HostActivation, HostObservation, HostRequest},
        backend::{self, HostInstanceContext},
        operations::receipt_value,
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
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::Mutex as AsyncMutex;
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

struct ActiveSubscription {
    subscription: Subscription,
    _request: Option<NativeRequest>,
}

struct ActiveMutation {
    mutation: Mutation,
    cancel: CancellationToken,
    _request: Option<NativeRequest>,
}

struct ActivationRuntime {
    services: NativeServices,
    state: Result<Storage>,
    shutdown: CancellationToken,
    next_id: AtomicU64,
    subscriptions: Mutex<HashMap<u64, Arc<AsyncMutex<Option<ActiveSubscription>>>>>,
    mutations: Mutex<HashMap<u64, Arc<AsyncMutex<Option<ActiveMutation>>>>>,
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
            subscriptions: Mutex::new(HashMap::new()),
            mutations: Mutex::new(HashMap::new()),
        })
    }

    fn new_instance_request(&self) -> Result<(NativeRequest, CancellationToken)> {
        if self.shutdown.is_cancelled() {
            return Err("plugin activation is closing".into());
        }
        let cancel = self.shutdown.child_token();
        let request = self
            .services
            .request(maka_capabilities::call::Identity::Native, cancel.clone())?;
        Ok((request, cancel))
    }

    fn handle_shared_operation(
        self: &Arc<Self>,
        operation: HostRequest,
        request_context: Option<&Context>,
    ) -> Result<BoxFuture<'static, Result<Value>>> {
        match operation {
            HostRequest::Subscribe {
                import,
                provider,
                method,
                input,
                attachments,
            } => {
                let runtime = self.clone();
                let (sub_future, owned_request) = if let Some(ctx) = request_context {
                    let forwarded = ctx.forward_attachments(attachments)?;
                    (
                        ctx.subscribe(&import, provider, method, input, forwarded)?,
                        None,
                    )
                } else {
                    if !attachments.is_empty() {
                        return Err("instance host calls do not have request attachments".into());
                    }
                    let (req, _) = self.new_instance_request()?;
                    let fut =
                        req.subscribe(&import, provider, method, input, Attachments::default())?;
                    (fut, Some(req))
                };
                Ok(Box::pin(async move {
                    let subscription = sub_future.await?;
                    if runtime.shutdown.is_cancelled() {
                        let _ = subscription.completion().await;
                        return Err("plugin activation is closing".into());
                    }
                    let id = runtime.next_id.fetch_add(1, Ordering::Relaxed);
                    runtime.subscriptions.lock().unwrap().insert(
                        id,
                        Arc::new(AsyncMutex::new(Some(ActiveSubscription {
                            subscription,
                            _request: owned_request,
                        }))),
                    );
                    Ok(json!({ "subscriptionId": id }))
                }))
            }
            HostRequest::SubscriptionNext { subscription_id } => {
                let runtime = self.clone();
                Ok(Box::pin(async move {
                    let slot = runtime
                        .subscriptions
                        .lock()
                        .unwrap()
                        .get(&subscription_id)
                        .cloned()
                        .ok_or("unknown or closed subscription")?;
                    let mut guard = slot.lock().await;
                    let Some(active) = guard.as_mut() else {
                        return Ok(json!({ "done": true }));
                    };
                    let next = tokio::select! {
                        _ = runtime.shutdown.cancelled() => None,
                        item = active.subscription.recv() => item,
                    };
                    if let Some(value) = next {
                        Ok(json!({ "done": false, "value": value }))
                    } else {
                        runtime
                            .subscriptions
                            .lock()
                            .unwrap()
                            .remove(&subscription_id);
                        if let Some(active) = guard.take() {
                            let completion = active.subscription.completion().await;
                            if let Some(req) = active._request {
                                let _ = req.finish().await;
                            }
                            if !runtime.shutdown.is_cancelled() {
                                completion.result?;
                            }
                        }
                        Ok(json!({ "done": true }))
                    }
                }))
            }
            HostRequest::SubscriptionClose { subscription_id } => {
                let runtime = self.clone();
                Ok(Box::pin(async move {
                    let Some(slot) = runtime
                        .subscriptions
                        .lock()
                        .unwrap()
                        .remove(&subscription_id)
                    else {
                        return Ok(Value::Null);
                    };
                    let mut guard = slot.lock().await;
                    if let Some(mut active) = guard.take() {
                        active.subscription.cancel();
                        let _ = active.subscription.completion().await;
                        if let Some(req) = active._request {
                            let _ = req.finish().await;
                        }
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
                let (mut_future, cancel, owned_request) = if let Some(ctx) = request_context {
                    let forwarded = ctx.forward_attachments(attachments)?;
                    let cancel = ctx.scope().cancellation.child_token();
                    (
                        ctx.begin_mutation(
                            &import,
                            provider,
                            method,
                            input,
                            operation_id,
                            recovery,
                            forwarded,
                        )?,
                        cancel,
                        None,
                    )
                } else {
                    if !attachments.is_empty() {
                        return Err("instance host calls do not have request attachments".into());
                    }
                    let (req, cancel) = self.new_instance_request()?;
                    let fut = req.begin_mutation(
                        &import,
                        provider,
                        method,
                        input,
                        operation_id,
                        recovery,
                        Attachments::default(),
                    )?;
                    (fut, cancel, Some(req))
                };
                Ok(Box::pin(async move {
                    let mutation = mut_future.await?;
                    let id = runtime.next_id.fetch_add(1, Ordering::Relaxed);
                    runtime.mutations.lock().unwrap().insert(
                        id,
                        Arc::new(AsyncMutex::new(Some(ActiveMutation {
                            mutation,
                            cancel,
                            _request: owned_request,
                        }))),
                    );
                    Ok(json!({ "mutationId": id }))
                }))
            }
            HostRequest::MutationNext { mutation_id } => {
                let runtime = self.clone();
                Ok(Box::pin(async move {
                    let slot = runtime
                        .mutations
                        .lock()
                        .unwrap()
                        .get(&mutation_id)
                        .cloned()
                        .ok_or("unknown or finished mutation")?;
                    let mut guard = slot.lock().await;
                    let Some(active) = guard.as_mut() else {
                        return Err("mutation already finished".into());
                    };
                    if let Some(value) = active.mutation.recv().await {
                        Ok(json!({ "kind": "progress", "value": value }))
                    } else {
                        runtime.mutations.lock().unwrap().remove(&mutation_id);
                        let active = guard.take().expect("checked active mutation");
                        let reply = active.mutation.result().await;
                        if let Some(req) = active._request {
                            let _ = req.finish().await;
                        }
                        Ok(json!({
                            "kind": "finished",
                            "reply": receipt_value(reply)?,
                        }))
                    }
                }))
            }
            HostRequest::MutationCancel { mutation_id } => {
                let runtime = self.clone();
                Ok(Box::pin(async move {
                    let Some(slot) = runtime.mutations.lock().unwrap().remove(&mutation_id) else {
                        return Ok(Value::Null);
                    };
                    let mut guard = slot.lock().await;
                    if let Some(active) = guard.take() {
                        active.cancel.cancel();
                        let _ = active.mutation.completion().await;
                        if let Some(req) = active._request {
                            let _ = req.finish().await;
                        }
                    }
                    Ok(Value::Null)
                }))
            }
            HostRequest::Fetch {
                url,
                method,
                headers,
                body,
                timeout_ms,
            } => {
                let runtime = self.clone();
                Ok(Box::pin(async move {
                    runtime
                        .io
                        .fetch(url, method, headers, body, timeout_ms)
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
                    runtime.io.ws_connect(url, headers, protocols).await
                }))
            }
            HostRequest::WebSocketSend {
                socket_id,
                data,
                binary,
            } => {
                let runtime = self.clone();
                Ok(Box::pin(async move {
                    runtime.io.ws_send(socket_id, data, binary).await
                }))
            }
            HostRequest::WebSocketRecv { socket_id } => {
                let runtime = self.clone();
                Ok(Box::pin(async move { runtime.io.ws_recv(socket_id).await }))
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
                        .process_write(process_id, data, binary, close)
                        .await
                }))
            }
            HostRequest::ProcessRead { process_id } => {
                let runtime = self.clone();
                Ok(Box::pin(async move {
                    runtime.io.process_read(process_id).await
                }))
            }
            HostRequest::ProcessKill { process_id } => {
                let runtime = self.clone();
                Ok(Box::pin(async move {
                    runtime.io.process_kill(process_id).await
                }))
            }
            other => {
                if let Some(ctx) = request_context {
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
                Ok(Box::pin(async move {
                    let record = store.read(key).await.map_err(|e| e.to_string())?;
                    serde_json::to_value(record).map_err(|e| e.to_string())
                }))
            }
            HostRequest::StateScan { query } => {
                let store = self.state.clone()?;
                Ok(Box::pin(async move {
                    let page = store.scan(query).await.map_err(|e| e.to_string())?;
                    serde_json::to_value(page).map_err(|e| e.to_string())
                }))
            }
            HostRequest::StateWrite { mutations } => {
                let store = self.state.clone()?;
                Ok(Box::pin(async move {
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
                if !attachments.is_empty() {
                    return Err("instance host calls do not have request attachments".into());
                }
                let (req, _) = self.new_instance_request()?;
                let fut = req.call(&import, provider, method, input, Attachments::default())?;
                Ok(Box::pin(async move {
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
                if !attachments.is_empty() {
                    return Err("instance host calls do not have request attachments".into());
                }
                let (req, _) = self.new_instance_request()?;
                let fut = req.mutate(
                    &import,
                    provider,
                    method,
                    input,
                    operation_id,
                    recovery,
                    Attachments::default(),
                )?;
                Ok(Box::pin(async move {
                    let reply = fut.await;
                    let _ = req.finish().await;
                    receipt_value(reply?)
                }))
            }
            HostRequest::LookupIntent { operation_id } => {
                let (req, _) = self.new_instance_request()?;
                let fut = req.lookup_intent(operation_id)?;
                Ok(Box::pin(async move {
                    let res = fut.await;
                    let _ = req.finish().await;
                    serde_json::to_value(res?).map_err(|e| e.to_string())
                }))
            }
            HostRequest::Recover { reference } => {
                let (req, _) = self.new_instance_request()?;
                let fut = req.recover(reference.clone())?;
                Ok(Box::pin(async move {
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
        for slot in subs {
            let mut guard = slot.lock().await;
            if let Some(mut active) = guard.take() {
                active.subscription.cancel();
                let _ = active.subscription.completion().await;
                if let Some(req) = active._request {
                    let _ = req.finish().await;
                }
            }
        }

        let muts: Vec<_> = self
            .mutations
            .lock()
            .unwrap()
            .drain()
            .map(|(_, m)| m)
            .collect();
        for slot in muts {
            let mut guard = slot.lock().await;
            if let Some(active) = guard.take() {
                active.cancel.cancel();
                let _ = active.mutation.completion().await;
                if let Some(req) = active._request {
                    let _ = req.finish().await;
                }
            }
        }

        self.io.close_all().await;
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
        let runtime = ActivationRuntime::new(instance);
        *self.runtime.lock().unwrap() = Some(runtime.clone());
        let owner_slot = self.owner.clone();
        Box::pin(async move {
            let owner = ContextOwner::new(Arc::new(InstanceBridge(runtime.clone())));
            let activated = async {
                let actual: BTreeMap<String, HostActivation> = serde_json::from_value(
                    module
                        .call_with_context(vec!["activate".into()], vec![configuration], &owner)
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
            }
            .await;
            match activated {
                Ok(exports) => {
                    if runtime.shutdown.is_cancelled() {
                        drop(owner);
                        runtime.close().await;
                        return Err("plugin activation was cancelled".into());
                    }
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
            if let Some(runtime) = runtime {
                runtime.shutdown.cancel();
                let _ = tokio::time::timeout(
                    Duration::from_secs(5),
                    module.call_optional(vec!["close".into()], vec![]),
                )
                .await;
                drop(owner);
                runtime.close().await;
            } else {
                drop(owner);
            }
            module.close().await.map_err(message)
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
            let request = Arc::new(Request {
                context,
                runtime,
                completion: Mutex::new(None),
            });
            let value = callbacks
                .call_with_context(&method, vec![input, observation], request.clone())
                .await
                .map_err(|error| match error {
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

struct Request {
    context: Context,
    runtime: Arc<ActivationRuntime>,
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
                operation => self
                    .runtime
                    .handle_shared_operation(operation, Some(&self.context)),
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

fn message(error: impl ToString) -> String {
    error.to_string()
}
