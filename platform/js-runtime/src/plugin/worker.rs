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
    Captured, Command, Health, Limits, Module, PollClock, Result, State, Statistics,
    captured::Target, engine, failed,
};
use deno_core::v8;
use futures_util::{StreamExt, future::LocalBoxFuture, stream::FuturesUnordered};
use std::{
    collections::BTreeMap,
    future::poll_fn,
    sync::{Arc, atomic::Ordering},
    task::Poll,
};
use tokio::sync::{mpsc, oneshot, watch};

struct BinaryTimer {
    origin: std::time::Instant,
    deadline: Arc<std::sync::atomic::AtomicU64>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl BinaryTimer {
    fn new(isolate: v8::IsolateHandle) -> Result<Self> {
        let origin = std::time::Instant::now();
        let deadline = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let clock = deadline.clone();
        let thread = std::thread::Builder::new()
            .name("maka-binary-slice".into())
            .spawn(move || {
                loop {
                    let end = clock.load(Ordering::Acquire);
                    match end {
                        0 => std::thread::park(),
                        u64::MAX => break,
                        _ => {
                            let remaining = std::time::Duration::from_nanos(end)
                                .saturating_sub(origin.elapsed());
                            if !remaining.is_zero() {
                                std::thread::park_timeout(remaining);
                            } else if clock
                                .compare_exchange(
                                    end,
                                    u64::MAX,
                                    Ordering::AcqRel,
                                    Ordering::Acquire,
                                )
                                .is_ok()
                            {
                                isolate.terminate_execution();
                                break;
                            }
                        }
                    }
                }
            })
            .map_err(failed)?;
        Ok(Self {
            origin,
            deadline,
            thread: Some(thread),
        })
    }

    fn arm(&self, slice: std::time::Duration) -> u64 {
        let end = (self.origin.elapsed().as_nanos() + slice.as_nanos())
            .clamp(1, u128::from(u64::MAX - 1)) as u64;
        self.deadline.store(end, Ordering::Release);
        self.thread.as_ref().unwrap().thread().unpark();
        end
    }

    fn expired(&self, end: u64) -> bool {
        self.deadline.swap(0, Ordering::AcqRel) == u64::MAX
            || self.origin.elapsed().as_nanos() >= end.into()
    }
}

impl Drop for BinaryTimer {
    fn drop(&mut self) {
        self.deadline.store(u64::MAX, Ordering::Release);
        let thread = self.thread.take().unwrap();
        thread.thread().unpark();
        thread.join().expect("binary timer panicked");
    }
}

struct Loaded {
    code: engine::Module,
    calls: usize,
    closing: bool,
    callbacks: BTreeMap<u64, engine::Callbacks>,
}
struct Request {
    module: Module,
    reply: oneshot::Sender<Result<serde_json::Value>>,
    context: Option<Arc<super::request::Owner>>,
}
type Pending = FuturesUnordered<LocalBoxFuture<'static, (u64, Result<v8::Global<v8::Value>>)>>;

pub(super) async fn run(
    mut commands: mpsc::UnboundedReceiver<Command>,
    health: Arc<Health>,
    limits: Limits,
    realm: super::Realm,
) -> Result<()> {
    let mut states: BTreeMap<u64, watch::Sender<State>> = BTreeMap::new();
    let mut requests = BTreeMap::<u64, Request>::new();
    let result = async {
        // Trusted runtime setup precedes the user-script clock. Keep its errors
        // in this result so queued loads still receive the common cleanup below.
        let mut runtime = match realm {
            super::Realm::Pure => engine::pure_runtime(&health, &limits)?,
            super::Realm::Scoped => engine::scoped_runtime(&health, &limits)?,
        };
        health.initializing.store(false, Ordering::SeqCst);
        // V8 allocates Wasm linear memory through its page allocator, outside
        // the ArrayBuffer allocator. A zero adjustment reads its external byte count.
        let check_memory = |runtime: &mut deno_core::JsRuntime| -> Result<()> {
            if realm != super::Realm::Pure {
                return Ok(());
            }
            let external = runtime.v8_isolate().adjust_amount_of_external_allocated_memory(0);
            if usize::try_from(external).is_ok_and(|bytes| bytes > limits.heap_bytes) {
                let error = failed("external heap budget exceeded");
                health.fail(error.clone());
                return Err(error);
            }
            Ok(())
        };
        let serving = async {
            let mut modules = BTreeMap::<u64, Loaded>::new();
            let mut pending = Pending::new();
            let mut binary_timer: Option<BinaryTimer> = None;
            let mut next_call = 0_u64;
            let mut next_callback = 0_u64;
            loop {
                enum Ready {
                    Command(Option<Command>),
                    Complete(u64, Result<v8::Global<v8::Value>>),
                }
                let ready = tokio::select! {
                    biased;
                    _ = health.stopped.cancelled() => return Err(health.error()),
                    value = poll_fn(|cx| {
                        if let Poll::Ready(Some((id, result))) = pending.poll_next_unpin(cx) { return Poll::Ready(Ok(Ready::Complete(id, result))); }
                        if let Poll::Ready(Err(error)) = runtime.poll_event_loop(cx, Default::default()) { return Poll::Ready(Err(failed(error))); }
                        check_memory(&mut runtime)?;
                        if health.stopped.is_cancelled() || runtime.v8_isolate().is_execution_terminating() {
                            return Poll::Ready(Err(health.error()));
                        }
                        if let Poll::Ready(Some((id, result))) = pending.poll_next_unpin(cx) { return Poll::Ready(Ok(Ready::Complete(id, result))); }
                        commands.poll_recv(cx).map(|command| Ok(Ready::Command(command)))
                    }) => value?,
                };
                match ready {
                    Ready::Command(None) => return Ok(()),
                    Ready::Command(Some(command)) => match command {
                        Command::Load {
                            id,
                            name,
                            source,
                            state,
                        } => {
                            super::request::register_module(&mut runtime, id);
                            let prev_mod = super::request::set_current_module(&mut runtime, id);
                            let loaded = engine::load(&mut runtime, &name, &source);
                            super::request::set_current_module(&mut runtime, prev_mod);
                            check_memory(&mut runtime)?;
                            match loaded {
                                Ok(code) => {
                                    modules.insert(
                                        id,
                                        Loaded {
                                            code,
                                            calls: 0,
                                            closing: false,
                                            callbacks: BTreeMap::new(),
                                        },
                                    );
                                    state.send_replace(State::Ready);
                                    states.insert(id, state);
                                }
                                Err(error) => {
                                    super::request::close_module(&mut runtime, id);
                                    state.send_replace(State::Closed(Some(error)));
                                }
                            }
                        }
                        Command::Binary { module, export, inputs, slice, reply } => {
                            let Some(loaded) = modules.get(&module.0.id).filter(|m| !m.closing) else {
                                let _ = reply.send(Err(failed("module is retired")));
                                continue;
                            };
                            let slice = slice.unwrap_or(limits.synchronous_slice).min(limits.synchronous_slice);
                            health.polling.send_replace(None);
                            let timer = match &binary_timer {
                                Some(timer) => timer,
                                None => binary_timer.insert(BinaryTimer::new(runtime.v8_isolate().thread_safe_handle())?),
                            };
                            let deadline = timer.arm(slice);
                            let result = engine::binary(&mut runtime, &loaded.code, &export, inputs, limits.heap_bytes);
                            if !runtime.v8_isolate().is_execution_terminating() {
                                runtime.v8_isolate().perform_microtask_checkpoint();
                            }
                            if health.stopped.is_cancelled() {
                                return Err(health.error());
                            }
                            let result = if timer.expired(deadline) {
                                drop(binary_timer.take());
                                runtime.v8_isolate().cancel_terminate_execution();
                                Err(super::rejected("binary synchronous execution budget exceeded"))
                            } else {
                                result
                            };
                            check_memory(&mut runtime)?;
                            let _ = reply.send(result);
                        }
                        Command::Call {
                            module,
                            target,
                            args,
                            context,
                            timeout,
                            cancel,
                            reply,
                        } => {
                            let Some(loaded) =
                                modules.get_mut(&module.0.id).filter(|loaded| !loaded.closing)
                            else {
                                drop(context);
                                let _ = reply.send(Err(failed("module is retired")));
                                continue;
                            };
                            let prev_mod =
                                super::request::set_current_module(&mut runtime, module.0.id);
                            let call = match target {
                                Target::Path { path, optional } => engine::call(
                                    &mut runtime,
                                    &loaded.code,
                                    &path,
                                    &args,
                                    context.as_ref(),
                                    optional,
                                ),
                                Target::Captured { callback, method } => loaded
                                    .callbacks
                                    .get(&callback)
                                    .ok_or_else(|| failed("callback registration released"))
                                    .and_then(|callbacks| {
                                        engine::call_bound(
                                            &mut runtime,
                                            callbacks,
                                            &method,
                                            &args,
                                            context.as_ref(),
                                        )
                                        .map(Some)
                                    }),
                            };
                            super::request::set_current_module(&mut runtime, prev_mod);
                            match call {
                                Ok(Some(call)) => {
                                    next_call = next_call
                                        .checked_add(1)
                                        .ok_or_else(|| failed("call identity exhausted"))?;
                                    let id = next_call;
                                    loaded.calls += 1;
                                    requests.insert(
                                        id,
                                        Request {
                                            module,
                                            reply,
                                            context,
                                        },
                                    );
                                    pending.push(Box::pin(async move {
                                        let outcome = match (timeout, cancel) {
                                            (Some(limit), Some(token)) => tokio::select! {
                                                biased;
                                                _ = token.cancelled() => {
                                                    Err(failed("plugin call cancelled"))
                                                }
                                                res = tokio::time::timeout(limit, call) => match res {
                                                    Ok(result) => result,
                                                    Err(_) => Err(failed("plugin call timed out")),
                                                },
                                            },
                                            (Some(limit), None) => {
                                                match tokio::time::timeout(limit, call).await {
                                                    Ok(result) => result,
                                                    Err(_) => Err(failed("plugin call timed out")),
                                                }
                                            }
                                            (None, Some(token)) => tokio::select! {
                                                biased;
                                                _ = token.cancelled() => {
                                                    Err(failed("plugin call cancelled"))
                                                }
                                                result = call => result,
                                            },
                                            (None, None) => call.await,
                                        };
                                        (id, outcome)
                                    }));
                                }
                                Ok(None) => {
                                    drop(context);
                                    let _ = reply.send(Ok(serde_json::Value::Null));
                                }
                                Err(error) => {
                                    drop(context);
                                    let _ = reply.send(Err(error));
                                }
                            }
                        }
                        Command::Capture {
                            module, namespace, methods, reply,
                        } => {
                            if reply.is_closed() {
                                continue;
                            }
                            let Some(loaded) = modules
                                .get_mut(&module.0.id)
                                .filter(|m| !m.closing)
                            else {
                                let _ = reply.send(Err(failed("module is retired")));
                                continue;
                            };
                            let names = methods.iter().map(String::as_str).collect::<Vec<_>>();
                            match engine::capture_callbacks(
                                &mut runtime, &loaded.code, &namespace, &names,
                            ) {
                                Ok(callbacks) => {
                                    next_callback = next_callback
                                        .checked_add(1)
                                        .ok_or_else(|| failed("callback identity exhausted"))?;
                                    let id = next_callback;
                                    loaded.callbacks.insert(id, callbacks);
                                    // The payload owns its release obligation even if send succeeds
                                    // but the awaiting future is dropped before receiving it.
                                    let _ = reply.send(Ok(Captured::new(module, id, methods)));
                                }
                                Err(error) => {
                                    let _ = reply.send(Err(error));
                                }
                            }
                        }
                        Command::ReleaseCaptured { module, callback } => {
                            if let Some(loaded) = modules.get_mut(&module) {
                                loaded.callbacks.remove(&callback);
                            }
                        }
                        Command::Close(id) => {
                            if let Some(module) = modules.get_mut(&id) {
                                module.closing = true;
                                if module.calls == 0 {
                                    close(&mut runtime, &mut modules, &mut states, id);
                                }
                            }
                        }
                        Command::Statistics {
                            collect,
                            reply,
                        } => {
                            if collect {
                                runtime.v8_isolate().low_memory_notification();
                            }
                            let _ = reply.send(Statistics {
                                modules: modules.len(),
                                pending_calls: requests.len(),
                                captured_callbacks: modules.values().map(|m| m.callbacks.len()).sum(),
                                used_heap_bytes: runtime
                                    .v8_isolate()
                                    .get_heap_statistics()
                                    .used_heap_size(),
                            });
                        }
                    },
                    Ready::Complete(id, result) => {
                        check_memory(&mut runtime)?;
                        let result = result.and_then(|value| engine::value(&mut runtime, value));
                        if health.stopped.is_cancelled() || runtime.v8_isolate().is_execution_terminating() {
                            return Err(health.error());
                        }
                        let mut request = requests.remove(&id).expect("pending call has an owner");
                        // Context capabilities expire before completion becomes observable.
                        drop(request.context.take());
                        let _ = request.reply.send(result);
                        if let Some(module) = modules.get_mut(&request.module.0.id) {
                            module.calls -= 1;
                            if module.closing && module.calls == 0 {
                                close(&mut runtime, &mut modules, &mut states, request.module.0.id);
                            }
                        }
                    }
                }
                // Keep command floods from creating one unlimited synchronous poll.
                tokio::task::yield_now().await;
            }
        };
        let mut serving = std::pin::pin!(serving);
        poll_fn(|cx| {
            health.polling.send_replace(Some(PollClock {
                started: tokio::time::Instant::now(),
                initializing: health.initializing.load(Ordering::SeqCst),
            }));
            let result = serving.as_mut().poll(cx);
            health.polling.send_replace(None);
            result
        })
        .await
    }
    .await;
    // Runtime, module globals and pending promises have left scope before cleanup
    // acknowledgements. Host resource leases remain with the original application owner.
    if let Err(error) = &result {
        health.fail(error.clone());
    }
    let failure = result.as_ref().err().cloned();
    // Revoke accepted and queued contexts before any close acknowledgement.
    for request in requests.values_mut() {
        drop(request.context.take());
    }
    commands.close();
    let mut queued_replies = Vec::new();
    let mut queued_states = Vec::new();
    while let Some(command) = commands.recv().await {
        match command {
            Command::Call { context, reply, .. } => {
                drop(context);
                queued_replies.push(reply);
            }
            Command::Load { state, .. } => queued_states.push(state),
            _ => {}
        }
    }
    for (_, state) in states {
        state.send_replace(State::Closed(failure.clone()));
    }
    for state in queued_states {
        state.send_replace(State::Closed(Some(health.error())));
    }
    for (_, request) in requests {
        let _ = request.reply.send(Err(health.error()));
    }
    for reply in queued_replies {
        let _ = reply.send(Err(health.error()));
    }
    result
}

fn close(
    runtime: &mut deno_core::JsRuntime,
    modules: &mut BTreeMap<u64, Loaded>,
    states: &mut BTreeMap<u64, watch::Sender<State>>,
    id: u64,
) {
    super::request::close_module(runtime, id);
    modules.remove(&id);
    if let Some(state) = states.remove(&id) {
        state.send_replace(State::Closed(None));
    }
}
