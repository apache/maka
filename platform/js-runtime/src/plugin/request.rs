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
//! Native request capabilities and VM-owned timers/console for trusted plugin VMs.
use super::{
    Result, failed,
    json::{Json, JsonInput},
};
use deno_core::{JsRuntime, OpState, op2, v8};
use deno_error::JsErrorBox;
use futures_util::{FutureExt, future::BoxFuture};
use serde_json::Value;
use std::{
    cell::RefCell,
    collections::HashMap,
    panic::AssertUnwindSafe,
    rc::Rc,
    sync::{Arc, Weak},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

/// Native bridge backing a JS request or instance context.
/// Actual work and cleanup belong to the native owner before returning an
/// observation future. Dropping the owner revokes the JS handle immediately.
pub trait RequestBridge: Send + Sync + 'static {
    fn invoke(&self, input: Value) -> BoxFuture<'static, Result<Value>>;
}

pub(super) struct Owner {
    bridge: Arc<dyn RequestBridge>,
}
impl Owner {
    pub(super) fn new(bridge: Arc<dyn RequestBridge>) -> Self {
        Self { bridge }
    }
}

/// Caller-owned handle keeping a persistent plugin context (such as the
/// instance-level `host` passed to `activate`) alive until dropped.
pub struct ContextOwner(pub(super) Arc<Owner>);
impl ContextOwner {
    pub fn new(bridge: Arc<dyn RequestBridge>) -> Self {
        Self(Arc::new(Owner::new(bridge)))
    }
}

pub(super) struct Handle(Weak<Owner>);
impl Handle {
    pub(super) fn new(owner: &Arc<Owner>) -> Self {
        Self(Arc::downgrade(owner))
    }
}
// SAFETY: Handle contains only a Rust Weak; it holds no traced V8/cppgc values.
unsafe impl deno_core::GarbageCollected for Handle {
    fn trace(&self, _: &mut v8::cppgc::Visitor) {}
    fn get_name(&self) -> &'static std::ffi::CStr {
        c"MakaRequest"
    }
}

pub(super) struct Factory(pub v8::Global<v8::Function>);

struct Timers {
    stop: CancellationToken,
    current_module: u64,
    modules: HashMap<u64, CancellationToken>,
    active: HashMap<u32, CancellationToken>,
}

#[op2]
async fn op_maka_request(
    #[cppgc] handle: &Handle,
    #[scoped] input: JsonInput,
) -> std::result::Result<Json, JsErrorBox> {
    let owner = handle
        .0
        .upgrade()
        .ok_or_else(|| JsErrorBox::generic("request context expired"))?;
    let observing = std::panic::catch_unwind(AssertUnwindSafe(|| owner.bridge.invoke(input.0)));
    drop(owner);
    let observing =
        observing.map_err(|_| JsErrorBox::generic("request bridge preparation panicked"))?;
    let output = AssertUnwindSafe(observing)
        .catch_unwind()
        .await
        .map_err(|_| JsErrorBox::generic("request observer panicked"))?
        .map_err(|e| JsErrorBox::generic(e.to_string()))?;
    tokio::task::yield_now().await;
    Json::encode(&output)
}

#[op2(fast)]
fn op_maka_plugin_current_module(state: &OpState) -> f64 {
    state
        .try_borrow::<Timers>()
        .map_or(0.0, |timers| timers.current_module as f64)
}

#[op2(fast)]
fn op_maka_plugin_set_module(state: &mut OpState, module_id: f64) {
    if let Some(timers) = state.try_borrow_mut::<Timers>() {
        timers.current_module = if module_id.is_finite() && module_id > 0.0 {
            module_id as u64
        } else {
            0
        };
    }
}

#[op2]
async fn op_maka_plugin_timer(
    state: Rc<RefCell<OpState>>,
    id: u32,
    millis: f64,
    module_id: f64,
) -> bool {
    let token = {
        let mut state = state.borrow_mut();
        let Some(timers) = state.try_borrow_mut::<Timers>() else {
            return false;
        };
        let parent = if module_id.is_finite() && module_id > 0.0 {
            let Some(mod_token) = timers.modules.get(&(module_id as u64)) else {
                return false;
            };
            mod_token
        } else {
            &timers.stop
        };
        if parent.is_cancelled() {
            return false;
        }
        let token = parent.child_token();
        timers.active.insert(id, token.clone());
        token
    };
    let delay = if millis.is_finite() && millis > 0.0 {
        Duration::from_millis(millis.min(u64::MAX as f64) as u64)
    } else {
        Duration::ZERO
    };
    let fired = tokio::select! {
        _ = token.cancelled() => false,
        _ = tokio::time::sleep(delay) => true,
    };
    if let Some(timers) = state.borrow_mut().try_borrow_mut::<Timers>() {
        timers.active.remove(&id);
    }
    fired
}

#[op2(fast)]
fn op_maka_plugin_clear_timer(state: &mut OpState, id: u32) {
    if let Some(timers) = state.try_borrow_mut::<Timers>()
        && let Some(token) = timers.active.remove(&id)
    {
        token.cancel();
    }
}

#[op2(fast)]
fn op_maka_plugin_console(#[string] level: &str, #[string] message: &str) {
    match level {
        "error" => tracing::error!(target: "maka_plugin_js", "{message}"),
        "warn" => tracing::warn!(target: "maka_plugin_js", "{message}"),
        "debug" => tracing::debug!(target: "maka_plugin_js", "{message}"),
        _ => tracing::info!(target: "maka_plugin_js", "{message}"),
    }
}

#[op2]
#[string]
fn op_maka_plugin_random_uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}

deno_core::extension!(
    maka_requests,
    ops = [
        op_maka_request,
        op_maka_plugin_current_module,
        op_maka_plugin_set_module,
        op_maka_plugin_timer,
        op_maka_plugin_clear_timer,
        op_maka_plugin_console,
        op_maka_plugin_random_uuid,
    ]
);

pub(super) fn register_module(runtime: &mut JsRuntime, id: u64) {
    let state = runtime.op_state();
    let mut state = state.borrow_mut();
    if let Some(timers) = state.try_borrow_mut::<Timers>() {
        let token = timers.stop.child_token();
        timers.modules.insert(id, token);
    }
}

pub(super) fn set_current_module(runtime: &mut JsRuntime, id: u64) -> u64 {
    let state = runtime.op_state();
    let mut state = state.borrow_mut();
    if let Some(timers) = state.try_borrow_mut::<Timers>() {
        std::mem::replace(&mut timers.current_module, id)
    } else {
        0
    }
}

pub(super) fn close_module(runtime: &mut JsRuntime, id: u64) {
    let state = runtime.op_state();
    let mut state = state.borrow_mut();
    if let Some(timers) = state.try_borrow_mut::<Timers>()
        && let Some(token) = timers.modules.remove(&id)
    {
        token.cancel();
    }
}

pub(super) fn initialize(runtime: &mut JsRuntime, stop: CancellationToken) -> Result<()> {
    let factory = runtime
        .execute_script(
            "maka-request-factory",
            r#"
        ((core, ops, freeze) => {
            const {
                op_maka_request: invoke,
                op_maka_plugin_current_module: currentModuleOp,
                op_maka_plugin_set_module: setModuleOp,
                op_maka_plugin_timer: startTimer,
                op_maka_plugin_clear_timer: clearTimerOp,
                op_maka_plugin_console: logOp,
                op_maka_plugin_random_uuid: randomUuidOp,
            } = ops;

            const logErr = (err) => {
                logOp('error', err && err.stack ? String(err.stack) : String(err));
            };

            // Keep background unhandled rejections from tearing down sibling
            // plugins sharing a Realm::Shared VM.
            if (typeof core.setUnhandledPromiseRejectionHandler === 'function') {
                core.setUnhandledPromiseRejectionHandler((_promise, reason) => {
                    logErr(reason);
                    return true;
                });
            }

            // Propagate owning module identity across async/await continuations
            // so timers created after an await still cancel when their module closes.
            const promiseModules = new WeakMap();
            const moduleStack = [];
            if (typeof core.setPromiseHooks === 'function') {
                core.setPromiseHooks(
                    (promise, parent) => {
                        const owner =
                            currentModuleOp() ||
                            (parent ? (promiseModules.get(parent) ?? 0) : 0);
                        if (owner) promiseModules.set(promise, owner);
                    },
                    (promise) => {
                        moduleStack.push(currentModuleOp());
                        setModuleOp(promiseModules.get(promise) ?? 0);
                    },
                    () => {
                        setModuleOp(moduleStack.length > 0 ? moduleStack.pop() : 0);
                    },
                    null,
                );
            }

            let nextTimerId = 1;
            const timers = new Map();
            const runTimer = (ownerModule, fn, args) => {
                const prev = currentModuleOp();
                setModuleOp(ownerModule);
                try {
                    const out = fn(...args);
                    if (out && typeof out.then === 'function') {
                        Promise.resolve(out).catch(logErr);
                    }
                } catch (err) {
                    logErr(err);
                } finally {
                    setModuleOp(prev);
                }
            };
            const scheduleOnce = (fn, ms, args) => {
                if (typeof fn !== 'function') throw new TypeError('timer callback must be a function');
                const ownerModule = currentModuleOp();
                const id = nextTimerId++;
                const entry = { cancelled: false };
                timers.set(id, entry);
                startTimer(id, Number(ms) || 0, ownerModule).then((fired) => {
                    timers.delete(id);
                    if (fired && !entry.cancelled) {
                        runTimer(ownerModule, fn, args);
                    }
                });
                return id;
            };
            const scheduleInterval = (fn, ms, args) => {
                if (typeof fn !== 'function') throw new TypeError('timer callback must be a function');
                const ownerModule = currentModuleOp();
                const id = nextTimerId++;
                const entry = { cancelled: false, opId: id };
                timers.set(id, entry);
                const delay = Math.max(1, Number(ms) || 0);
                const tick = () => {
                    const opId = nextTimerId++;
                    entry.opId = opId;
                    startTimer(opId, delay, ownerModule).then((fired) => {
                        if (!fired || entry.cancelled) {
                            timers.delete(id);
                            return;
                        }
                        runTimer(ownerModule, fn, args);
                        if (!entry.cancelled) tick();
                    });
                };
                tick();
                return id;
            };
            const cancelTimer = (id) => {
                const entry = timers.get(id);
                if (!entry) return;
                entry.cancelled = true;
                timers.delete(id);
                clearTimerOp(entry.opId ?? id);
            };
            globalThis.setTimeout = (fn, ms = 0, ...args) => scheduleOnce(fn, ms, args);
            globalThis.clearTimeout = cancelTimer;
            globalThis.setInterval = (fn, ms = 0, ...args) => scheduleInterval(fn, ms, args);
            globalThis.clearInterval = cancelTimer;

            const formatArg = (value) => {
                if (typeof value === 'string') return value;
                if (value instanceof Error) return value.stack || value.message || String(value);
                try { return JSON.stringify(value); } catch { return String(value); }
            };
            const emit = (level) => (...args) => logOp(level, args.map(formatArg).join(' '));
            globalThis.console = freeze({
                log: emit('info'),
                info: emit('info'),
                warn: emit('warn'),
                error: emit('error'),
                debug: emit('debug'),
            });

            globalThis.crypto = freeze({
                randomUUID: () => randomUuidOp(),
            });

            return (native) => freeze({
                invoke: (input) => invoke(native, input),
            });
        })(Deno.core, Deno.core.ops, Object.freeze)
    "#,
        )
        .map_err(failed)?;
    let factory = {
        deno_core::scope!(scope, runtime);
        let factory =
            v8::Local::<v8::Function>::try_from(v8::Local::new(scope, factory)).map_err(failed)?;
        v8::Global::new(scope, factory)
    };
    let state = runtime.op_state();
    let mut state = state.borrow_mut();
    state.put(Factory(factory));
    state.put(Timers {
        stop,
        current_module: 0,
        modules: HashMap::new(),
        active: HashMap::new(),
    });
    Ok(())
}
