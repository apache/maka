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

use super::*;
use maka_js_runtime::plugin::RequestBridge;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

struct Echo {
    label: String,
    calls: Arc<AtomicUsize>,
}
impl RequestBridge for Echo {
    fn invoke(
        &self,
        input: Value,
    ) -> futures_util::future::BoxFuture<'static, Result<Value, Error>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let value = if input == "inexact" {
            json!(u64::MAX)
        } else {
            json!({"label":self.label,"input":input})
        };
        Box::pin(async move { Ok(value) })
    }
}
#[tokio::test]
async fn private_contexts_expire_before_reply_without_an_ambient_or_json_address() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let vm = Vm::scoped(Limits::default()).unwrap();
        let module = vm.load("contexts.mjs".into(), r#"
            let saved;
            export const service = {
                async read(input, context) {
                    if (typeof Deno!=='undefined' || typeof fetch!=='undefined') throw Error('ambient capability');
                    if (!Object.isFrozen(context)) throw Error('mutable context');
                    saved=context;
                    return await context.invoke(input);
                },
                async stale() { try { await saved.invoke('old'); return false; } catch(e) { return e.message.includes('expired'); } },
                async invalid(mode, context) {
                    try {
                        await context.invoke(mode==='bigint'?1n:'inexact');
                        return false;
                    } catch(e) { return e.message.includes(mode==='bigint'?'BigInt':'represented exactly'); }
                },
                mutateIntrinsics() { Object.freeze=()=>{throw Error('poisoned freeze')}; }
            };
        "#.into()).unwrap();
        let callbacks = module.capture(vec!["service".into()], vec!["read".into(),"stale".into(),"invalid".into(),"mutateIntrinsics".into()]).await.unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let bridge = Arc::new(Echo { label:"first".into(), calls:calls.clone() });
        let weak = Arc::downgrade(&bridge);
        assert_eq!(callbacks.call_with_context("read", vec![json!("value")], bridge).await.unwrap(), json!({"label":"first","input":"value"}));
        assert!(weak.upgrade().is_none(), "reply cannot precede ContextState release");
        assert_eq!(callbacks.call("stale", vec![]).await.unwrap(), json!(true));
        assert!(callbacks.call("read", vec![json!("forged"),json!({"invoke":"1","moduleId":1})]).await.is_err());
        for mode in ["bigint","inexact"] {
            assert_eq!(callbacks.call_with_context("invalid", vec![json!(mode)], Arc::new(Echo { label:mode.into(),calls:calls.clone() })).await.unwrap(), json!(true));
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2, "invalid inputs never dispatch");
        callbacks.call("mutateIntrinsics", vec![]).await.unwrap();
        assert_eq!(callbacks.call_with_context("read", vec![Value::Null], Arc::new(Echo { label:"second".into(),calls:calls.clone() })).await.unwrap(), json!({"label":"second","input":null}));
        assert!(!vm.is_terminated());
        module.close().await.unwrap();
        vm.shutdown().await;
        let pure = Vm::pure(Limits::default()).unwrap();
        let module = pure.load("pure.mjs".into(), "export const service={read(){return 1}};".into()).unwrap();
        let callbacks = module.capture(vec!["service".into()],vec!["read".into()]).await.unwrap();
        assert!(callbacks.call_with_context("read", vec![], Arc::new(Echo {label:"forbidden".into(),calls})).await.is_err());
        module.close().await.unwrap();
        pure.shutdown().await;
    }).await.unwrap();
}

struct Held {
    label: String,
    started: Arc<tokio::sync::Semaphore>,
    release: Arc<tokio::sync::Semaphore>,
}
impl RequestBridge for Held {
    fn invoke(&self, _: Value) -> futures_util::future::BoxFuture<'static, Result<Value, Error>> {
        let value = self.label.clone();
        let release = self.release.clone();
        self.started.add_permits(1);
        Box::pin(async move {
            release.acquire_owned().await.unwrap().forget();
            Ok(json!(value))
        })
    }
}
struct Panicking(bool);
impl RequestBridge for Panicking {
    fn invoke(&self, _: Value) -> futures_util::future::BoxFuture<'static, Result<Value, Error>> {
        assert!(!self.0, "bridge preparation panic");
        Box::pin(async { panic!("observer polling panic") })
    }
}
#[tokio::test]
async fn persistent_instance_context_and_timers_run_in_background_until_revoked() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let vm = Vm::scoped(Limits::default()).unwrap();
        let module = vm
            .load(
                "background.mjs".into(),
                r#"
            let savedHost = null;
            let ticks = 0;
            let timer = null;
            export function activate(cfg, host) {
                savedHost = host;
                console.info('activating', cfg.name);
                timer = setInterval(async () => {
                    try {
                        await savedHost.invoke({ tick: ++ticks });
                    } catch {
                        clearInterval(timer);
                    }
                }, 10);
                return { ok: true };
            }
            export async function probe() {
                try {
                    await savedHost.invoke({ probe: true });
                    return 'alive';
                } catch (e) {
                    return e.message;
                }
            }
            export function close() {
                if (timer !== null) clearInterval(timer);
            }
        "#
                .into(),
            )
            .unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let owner = maka_js_runtime::plugin::ContextOwner::new(Arc::new(Echo {
            label: "instance".into(),
            calls: calls.clone(),
        }));
        assert_eq!(
            module
                .call_with_context(vec!["activate".into()], vec![json!({"name": "bg"})], &owner)
                .await
                .unwrap(),
            json!({"ok": true})
        );
        // Wait for background timer to invoke host at least twice after activate() returned
        while calls.load(Ordering::SeqCst) < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            module.call(vec!["probe".into()], vec![]).await.unwrap(),
            json!("alive")
        );
        // Dropping ContextOwner immediately revokes the persistent host handle
        drop(owner);
        assert!(
            module
                .call(vec!["probe".into()], vec![])
                .await
                .unwrap()
                .as_str()
                .unwrap()
                .contains("expired")
        );
        module
            .call_optional(vec!["close".into()], vec![])
            .await
            .unwrap();
        assert_eq!(
            module
                .call_optional(vec!["nonexistent".into()], vec![])
                .await
                .unwrap(),
            Value::Null
        );
        module.close().await.unwrap();
        vm.shutdown().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn shared_worker_isolates_panics_and_releases_contexts_on_actual_completion_or_termination() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let vm = Vm::scoped(Limits::default()).unwrap();
        let module = vm.load("held-contexts.mjs".into(), r#"
            export const service={
                async one(input, context) { try { return await context.invoke(input); } catch(e) { return e.message; } }
            };
        "#.into()).unwrap();
        let callbacks = module.capture(vec!["service".into()],vec!["one".into()]).await.unwrap();
        let started = Arc::new(tokio::sync::Semaphore::new(0));
        let release = Arc::new(tokio::sync::Semaphore::new(0));
        let held = Arc::new(Held {label:"survives-panic".into(),started:started.clone(),release:release.clone()});
        let healthy = tokio::spawn({ let callbacks=callbacks.clone(); async move { callbacks.call_with_context("one",vec![Value::Null],held).await } });
        started.acquire().await.unwrap().forget();
        for (preparation, expected) in [(true,"preparation panicked"),(false,"observer panicked")] {
            assert!(callbacks.call_with_context("one",vec![Value::Null],Arc::new(Panicking(preparation))).await.unwrap().as_str().unwrap().contains(expected));
            assert!(!vm.is_terminated());
            assert!(!healthy.is_finished(),"another accepted callback survives the op panic");
        }
        release.add_permits(1);
        assert_eq!(healthy.await.unwrap().unwrap(),json!("survives-panic"));
        let held = Arc::new(Held {label:"abandoned".into(),started:started.clone(),release:release.clone()});
        let weak = Arc::downgrade(&held);
        let mut observer = Box::pin(callbacks.call_with_context("one",vec![Value::Null],held));
        assert!(futures_util::poll!(observer.as_mut()).is_pending());
        started.acquire().await.unwrap().forget();
        drop(observer);
        assert!(weak.upgrade().is_some(),"dropping the observer cannot expire the actual pending callback");
        release.add_permits(1);
        while weak.upgrade().is_some() { tokio::task::yield_now().await; }
        let held = Arc::new(Held {label:"terminal".into(),started:started.clone(),release:release.clone()});
        let weak = Arc::downgrade(&held);
        let pending = tokio::spawn({ let callbacks=callbacks.clone(); async move { callbacks.call_with_context("one",vec![Value::Null],held).await } });
        started.acquire().await.unwrap().forget();
        vm.terminate("test request termination");
        let failure = vm.failed().await.to_string();
        assert_eq!(
            failure,
            "plugin VM: test request termination (phase: script poll)"
        );
        vm.terminate("later termination must not replace the first reason");
        let Err(load_error) = vm.load(
            "after-termination.mjs".into(),
            "export const value = 1;".into(),
        ) else {
            panic!("a terminated VM must refuse new modules");
        };
        assert_eq!(load_error.to_string(), failure);
        assert!(pending.await.unwrap().is_err());
        assert!(weak.upgrade().is_none(), "terminal reply follows all context releases");
        module.close().await.unwrap();
        vm.shutdown().await;
    }).await.unwrap();
}

#[tokio::test]
async fn shared_vm_module_close_cancels_async_timers_isolates_rejections_and_bounds_close_hook() {
    struct DelayedBridge;
    impl RequestBridge for DelayedBridge {
        fn invoke(
            &self,
            input: Value,
        ) -> futures_util::future::BoxFuture<'static, Result<Value, Error>> {
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(15)).await;
                Ok(input)
            })
        }
    }

    tokio::time::timeout(Duration::from_secs(15), async {
        let vm = Vm::scoped(Limits::default()).unwrap();
        let mod_a = vm
            .load(
                "mod-a.mjs".into(),
                r#"
                globalThis.__aTicks = 0;
                globalThis.__bTicks = 0;
                export async function startAfterAwait(host) {
                    await host.invoke({ step: 'init' });
                    setInterval(() => {
                        globalThis.__aTicks += 1;
                    }, 15);
                    Promise.reject(new Error('background boom'));
                    setTimeout(async () => {
                        throw new Error('async timer boom');
                    }, 5);
                    return 'started';
                }
                "#
                .into(),
            )
            .unwrap();
        let mod_b = vm
            .load(
                "mod-b.mjs".into(),
                r#"
                export const service = {
                    startTimer() {
                        setInterval(() => {
                            globalThis.__bTicks += 1;
                        }, 15);
                        return 'ok';
                    },
                    ping() {
                        return { a: globalThis.__aTicks, b: globalThis.__bTicks };
                    },
                };
                "#
                .into(),
            )
            .unwrap();
        let mod_c = vm
            .load(
                "mod-c.mjs".into(),
                r#"
                export function close() {
                    return new Promise(() => {});
                }
                "#
                .into(),
            )
            .unwrap();

        let owner_a = maka_js_runtime::plugin::ContextOwner::new(Arc::new(DelayedBridge));
        assert_eq!(
            mod_a
                .call_with_context(vec!["startAfterAwait".into()], vec![], &owner_a)
                .await
                .unwrap(),
            json!("started")
        );
        let b = mod_b
            .capture(
                vec!["service".into()],
                vec!["startTimer".into(), "ping".into()],
            )
            .await
            .unwrap();
        b.call("startTimer", vec![]).await.unwrap();
        tokio::time::sleep(Duration::from_millis(70)).await;

        assert!(
            !vm.is_terminated(),
            "unhandled rejection must not kill shared VM"
        );
        let before = b.call("ping", vec![]).await.unwrap();
        assert!(before["a"].as_u64().unwrap() >= 1);
        assert!(before["b"].as_u64().unwrap() >= 1);

        // Closing module A stops even intervals created after an async await, leaving B alive.
        drop(owner_a);
        mod_a.close().await.unwrap();
        let after_close_a = b.call("ping", vec![]).await.unwrap()["a"].as_u64().unwrap();
        let after_close_b = b.call("ping", vec![]).await.unwrap()["b"].as_u64().unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        let later = b.call("ping", vec![]).await.unwrap();
        assert_eq!(
            later["a"].as_u64().unwrap(),
            after_close_a,
            "module A async-created interval must stop after module A closes"
        );
        assert!(
            later["b"].as_u64().unwrap() > after_close_b,
            "module B interval must stay alive after module A closes"
        );

        // A hung close() hook times out in the worker, releases module.calls so
        // mod_c.close() completes promptly, and does not poison sibling module B.
        let timed_out = mod_c
            .call_optional_with_timeout(vec!["close".into()], vec![], Duration::from_millis(100))
            .await;
        assert!(timed_out.is_err(), "hung close() hook must report timeout");
        mod_c.close().await.unwrap();
        assert!(!vm.is_terminated());
        assert!(b.call("ping", vec![]).await.is_ok());

        mod_b.close().await.unwrap();
        vm.shutdown().await;
    })
    .await
    .unwrap();
}
