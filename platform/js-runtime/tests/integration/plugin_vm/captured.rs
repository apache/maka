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
use maka_js_runtime::plugin::Captured;
use std::sync::Arc;

async fn capture(module: &Module, name: &str, method: &str) -> Captured {
    module
        .capture(vec![name.into()], vec![method.into()])
        .await
        .unwrap()
}

#[tokio::test]
async fn worker_registration_freezes_async_functions_receiver_and_module_identity() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let vm = Vm::pure(Limits::default()).unwrap();
        let first = vm.load("first.mjs".into(), r#"
            export let service = { label: 'first', async read(input) { return this.label + ':' + input; } };
            export function replace() { service.read = () => 'changed function'; service = {read: () => 'changed namespace'}; }
        "#.into()).unwrap();
        let second = vm.load("second.mjs".into(), "export const service = { label:'second', async read(input) { return this.label + ':' + input; } };".into()).unwrap();
        let old = capture(&first, "service", "read").await;
        let other = capture(&second, "service", "read").await;
        first.call(vec!["replace".into()], vec![]).await.unwrap();
        assert_eq!(old.call("read", vec![json!("draft")]).await.unwrap(), json!("first:draft"));
        assert_eq!(other.call("read", vec![json!("draft")]).await.unwrap(), json!("second:draft"));
        assert!(old.call("replace", vec![]).await.is_err());
        assert_eq!(vm.statistics(false).await.unwrap().captured_callbacks, 2);
        drop(old);
        assert_eq!(vm.statistics(false).await.unwrap().captured_callbacks, 1);
        first.close().await.unwrap();
        assert!(capture_result(&first).await.is_err());
        assert_eq!(other.call("read", vec![json!("live")]).await.unwrap(), json!("second:live"));
        second.close().await.unwrap();
        assert!(other.call("read", vec![]).await.is_err());
        assert_eq!(vm.statistics(false).await.unwrap().captured_callbacks, 0);
        vm.shutdown().await;
    }).await.unwrap();
}
async fn capture_result(module: &Module) -> Result<Captured, Error> {
    module
        .capture(vec!["service".into()], vec!["read".into()])
        .await
}

#[derive(Clone)]
struct Gate {
    started: Arc<tokio::sync::Semaphore>,
    release: Arc<tokio::sync::Semaphore>,
    finished: Arc<tokio::sync::Semaphore>,
}
impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            started: Arc::new(tokio::sync::Semaphore::new(0)),
            release: Arc::new(tokio::sync::Semaphore::new(0)),
            finished: Arc::new(tokio::sync::Semaphore::new(0)),
        })
    }
}
impl RequestBridge for Gate {
    fn invoke(
        &self,
        method: Value,
    ) -> futures_util::future::BoxFuture<'static, Result<Value, Error>> {
        let gate = self.clone();
        Box::pin(async move {
            match method.as_str().unwrap() {
                "wait" => {
                    gate.started.add_permits(1);
                    let _permit = gate.release.acquire_owned().await.unwrap();
                    Ok(json!("captured"))
                }
                "finished" => {
                    gate.finished.add_permits(1);
                    Ok(Value::Null)
                }
                _ => panic!("unexpected bridge method"),
            }
        })
    }
}
const GATED: &str = r#"
    export const service = { async read(context) {
        const value = await context.invoke('wait');
        await context.invoke('finished');
        return value;
    }};
"#;

#[tokio::test]
async fn accepted_promises_survive_all_external_vm_module_handles_and_waiters() {
    tokio::time::timeout(Duration::from_secs(10), async {
        {
            let gate = Gate::new();
            let vm = Vm::scoped(Limits::default()).unwrap();
            let module = vm.load("last-owner.mjs".into(), GATED.into()).unwrap();
            let callbacks = capture(&module, "service", "read").await;
            let weak = module.downgrade();
            let mut pending = Box::pin(callbacks.call_with_context("read", vec![], gate.clone()));
            assert!(futures_util::poll!(pending.as_mut()).is_pending());
            let _started = gate.started.acquire().await.unwrap();
            assert_eq!(vm.statistics(false).await.unwrap().pending_calls, 1);
            drop(pending);
            drop(callbacks);
            drop(module);
            drop(vm);
            assert!(
                weak.upgrade().is_some(),
                "accepted Request is now the sole module/VM owner"
            );
            gate.release.add_permits(1);
            let _finished = gate.finished.acquire().await.unwrap();
            while weak.upgrade().is_some() {
                tokio::task::yield_now().await;
            }
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn explicit_close_waits_for_captured_work_after_reply_observer_is_abandoned() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let gate = Gate::new();
        let vm = Vm::scoped(Limits::default()).unwrap();
        let module = vm.load("close-owned.mjs".into(), GATED.into()).unwrap();
        let callbacks = capture(&module, "service", "read").await;
        let mut pending = Box::pin(callbacks.call_with_context("read", vec![], gate.clone()));
        assert!(futures_util::poll!(pending.as_mut()).is_pending());
        let _started = gate.started.acquire().await.unwrap();
        drop(pending);
        let closing = tokio::spawn({
            let module = module.clone();
            async move { module.close().await }
        });
        while module.ready().await.is_ok() {
            tokio::task::yield_now().await;
        }
        assert!(!closing.is_finished());
        assert_eq!(vm.statistics(false).await.unwrap().pending_calls, 1);
        assert!(callbacks.call("read", vec![]).await.is_err());
        gate.release.add_permits(1);
        closing.await.unwrap().unwrap();
        let _finished = gate.finished.acquire().await.unwrap();
        assert_eq!(vm.statistics(false).await.unwrap().pending_calls, 0);
        assert_eq!(vm.statistics(false).await.unwrap().captured_callbacks, 0);
        vm.shutdown().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn worker_registration_checks_input_result_json_and_registration_shapes() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let vm = Vm::pure(Limits::default()).unwrap();
        let module = vm.load("json-boundary.mjs".into(), r#"
            let calls = 0;
            export const service = {read(value) { calls++; return value; }, json() {return {toJSON(){return {calls};}};}, circular() { const value={}; value.self=value; return value; }};
        "#.into()).unwrap();
        for methods in [vec![], vec!["read".into(),"read".into()], vec!["x".repeat(129)]] {
            assert!(module.capture(vec!["service".into()], methods).await.is_err());
        }
        assert!(module.capture(vec!["service".into();33], vec!["read".into()]).await.is_err());
        let callbacks = module.capture(vec!["service".into()], vec!["read".into(),"json".into(),"circular".into()]).await.unwrap();
        for value in [json!(u64::MAX), json!(i64::MAX), json!(9_007_199_254_740_993_u64)] {
            assert!(callbacks.call("read", vec![json!({"nested":[value]})]).await
                .unwrap_err().to_string().contains("represented exactly"));
        }
        assert_eq!(callbacks.call("json", vec![]).await.unwrap(), json!({"calls":0}));
        assert!(callbacks.call("circular", vec![]).await.is_err());
        assert_eq!(callbacks.call("read", vec![json!("valid")]).await.unwrap(), json!("valid"));
        assert!(!vm.is_terminated(), "ordinary invalid values do not terminate the whole worker");
        module.close().await.unwrap();
        vm.shutdown().await;
    }).await.unwrap();
}

#[tokio::test]
async fn capture_getters_and_result_to_json_stalls_terminate_the_actual_worker_domain() {
    tokio::time::timeout(Duration::from_secs(10), async {
        for capture_stall in [true, false] {
            let vm = Vm::pure(Limits {
                synchronous_slice: Duration::from_millis(200),
                ..Limits::default()
            })
            .unwrap();
            let source = if capture_stall {
                "export const service = {get read(){while(true){}}};"
            } else {
                "export const service = {read(){return {toJSON(){while(true){}}};}};"
            };
            let module = vm.load("stall.mjs".into(), source.into()).unwrap();
            if capture_stall {
                assert!(capture_result(&module).await.is_err());
            } else {
                let callbacks = capture_result(&module).await.unwrap();
                assert!(callbacks.call("read", vec![]).await.is_err());
            }
            assert!(vm.is_terminated());
            module.close().await.unwrap();
            vm.shutdown().await;
        }
    })
    .await
    .unwrap();
}

struct Inexact;
impl RequestBridge for Inexact {
    fn invoke(&self, _: Value) -> futures_util::future::BoxFuture<'static, Result<Value, Error>> {
        Box::pin(async { Ok(json!({"nested":[u64::MAX]})) })
    }
}
#[tokio::test]
async fn native_bridge_rejects_inexact_integer_results_without_bigint_or_rounding() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let vm = Vm::scoped(Limits::default()).unwrap();
        let module = vm
            .load(
                "inexact-output.mjs".into(),
                r#"
            export const service = {async read(context) {
                try { await context.invoke('read'); return false; }
                catch(error) { return error.message.includes('represented exactly'); }
            }};
        "#
                .into(),
            )
            .unwrap();
        let callbacks = capture_result(&module).await.unwrap();
        assert_eq!(
            callbacks
                .call_with_context("read", vec![], Arc::new(Inexact))
                .await
                .unwrap(),
            json!(true)
        );
        assert!(!vm.is_terminated());
        module.close().await.unwrap();
        vm.shutdown().await;
    })
    .await
    .unwrap();
}

struct CountInput(Arc<std::sync::atomic::AtomicUsize>);
impl RequestBridge for CountInput {
    fn invoke(
        &self,
        input: Value,
    ) -> futures_util::future::BoxFuture<'static, Result<Value, Error>> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Box::pin(async move { Ok(input) })
    }
}
#[tokio::test]
async fn native_bridge_checks_json_and_admits_complete_large_input() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let vm = Vm::scoped(Limits::default()).unwrap();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let module = vm.load("input-json.mjs".into(), r#"
            export const service = { async read(mode, context) {
                const input = mode==='bigint' ? {nested:[9007199254740993n]} : {text:'x'.repeat(32*1024*1024)};
                try { const result=await context.invoke(input); return mode==='large' && result.text.length===32*1024*1024; }
                catch(error) { return mode==='bigint' && error.message.includes('BigInt'); }
            }};
        "#.into()).unwrap();
        let callbacks = capture_result(&module).await.unwrap();
        for mode in ["bigint", "large"] {
            assert_eq!(callbacks.call_with_context("read", vec![json!(mode)], Arc::new(CountInput(calls.clone()))).await.unwrap(), json!(true));
        }
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(!vm.is_terminated());
        module.close().await.unwrap();
        vm.shutdown().await;
    }).await.unwrap();
}

#[tokio::test]
async fn pure_worker_has_no_ambient_host_ops() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let vm = Vm::pure(Limits::default()).unwrap();
        let module = vm.load("pure.mjs".into(), "export const service = { async read() { await Promise.resolve(); return [typeof Deno, typeof fetch, typeof console]; } };".into()).unwrap();
        let captured = module.capture(vec!["service".into()], vec!["read".into()]).await.unwrap();
        assert_eq!(captured.call("read", vec![]).await.unwrap(), json!(["undefined","undefined","undefined"]));
        module.close().await.unwrap();
        vm.shutdown().await;
    }).await.unwrap();
}

#[tokio::test]
async fn pure_and_scoped_workers_expose_codecs_and_scoped_ergonomics() {
    tokio::time::timeout(Duration::from_secs(10), async {
        for (scoped, vm) in [
            (false, Vm::pure(Limits::default()).unwrap()),
            (true, Vm::scoped(Limits::default()).unwrap()),
        ] {
            let module = vm.load("codec.mjs".into(), r#"
                export function decode() {
                    const bytes = Uint8Array.from(atob('AP8b5Lit5paH8J+Zgg=='), c => c.charCodeAt(0));
                    let invalid;
                    try { atob('invalid!'); } catch (error) { invalid = error.name; }
                    return {
                        bytes: Array.from(bytes),
                        text: new TextDecoder().decode(bytes.subarray(3)),
                        encoded: Array.from(new TextEncoder().encode('A')),
                        roundtrip: btoa('maka'),
                        query: new URL('https://example.test/?value=embedded').searchParams.get('value'),
                        invalid,
                        deno: typeof Deno,
                        buffer: typeof Buffer,
                        console: typeof console,
                        timer: typeof setTimeout,
                        uuidLen: typeof crypto === 'object' ? crypto.randomUUID().length : 0,
                    };
                }
            "#.into()).unwrap();
            let result = module.call(vec!["decode".into()], vec![]).await;
            module.close().await.unwrap();
            vm.shutdown().await;
            assert_eq!(result.unwrap(), json!({
                "bytes": [0, 255, 27, 228, 184, 173, 230, 150, 135, 240, 159, 153, 130],
                "text": "中文🙂",
                "encoded": [65],
                "roundtrip": "bWFrYQ==",
                "query": "embedded",
                "invalid": "InvalidCharacterError",
                "deno": "undefined",
                "buffer": "undefined",
                "console": if scoped { "object" } else { "undefined" },
                "timer": if scoped { "function" } else { "undefined" },
                "uuidLen": if scoped { 36 } else { 0 },
            }));
        }
    }).await.unwrap();
}

#[tokio::test]
async fn pure_and_scoped_plugins_enforce_off_heap_budget_and_allow_wasm() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let limits = Limits {
            heap_bytes: 16 * 1024 * 1024,
            ..Limits::default()
        };
        type VmFactory = fn(Limits) -> Result<Vm, Error>;
        let factories: [VmFactory; 2] = [Vm::pure, Vm::scoped];
        for make_vm in factories {
            let vm = make_vm(limits.clone()).unwrap();
            let module = vm
                .load(
                    "budget.mjs".into(),
                    r#"
                        export function checkWithinBudget() {
                            let resizableError = null;
                            try {
                                new ArrayBuffer(1024, { maxByteLength: 4096 });
                            } catch (error) {
                                resizableError = error.name;
                            }
                            return {
                                wasm: typeof WebAssembly,
                                sab: typeof SharedArrayBuffer,
                                atomics: typeof Atomics,
                                resizableError,
                                withinBudget: new Uint8Array(4 * 1024 * 1024).byteLength,
                            };
                        }
                        export function exceedSingle() {
                            return new Uint8Array(24 * 1024 * 1024).byteLength;
                        }
                    "#
                    .into(),
                )
                .unwrap();
            let ok = module
                .call(vec!["checkWithinBudget".into()], vec![])
                .await
                .unwrap();
            assert_eq!(
                ok,
                json!({
                    "wasm": "object",
                    "sab": "undefined",
                    "atomics": "undefined",
                    "resizableError": "RangeError",
                    "withinBudget": 4 * 1024 * 1024,
                })
            );
            assert!(!vm.is_terminated());

            let single_err = module
                .call(vec!["exceedSingle".into()], vec![])
                .await
                .expect_err("single off-heap ArrayBuffer above heap_bytes must fail");
            let single_msg = single_err.to_string();
            assert!(
                single_msg.contains("heap budget exceeded")
                    || single_msg.contains("RangeError")
                    || single_msg.contains("Array buffer allocation failed"),
                "expected ArrayBuffer budget rejection, got: {single_msg}"
            );
            let _ = module.close().await;
            vm.shutdown().await;

            let vm2 = make_vm(limits.clone()).unwrap();
            let cumulative = vm2
                .load(
                    "cumulative.mjs".into(),
                    r#"
                        export function exceedCumulative() {
                            const kept = [];
                            for (let i = 0; i < 6; i++) {
                                kept.push(new Uint8Array(4 * 1024 * 1024));
                            }
                            return kept.length;
                        }
                    "#
                    .into(),
                )
                .unwrap();
            let cum_err = cumulative
                .call(vec!["exceedCumulative".into()], vec![])
                .await
                .expect_err(
                    "cumulative off-heap ArrayBuffer allocations above heap_bytes must fail",
                );
            let cum_msg = cum_err.to_string();
            assert!(
                cum_msg.contains("heap budget exceeded")
                    || cum_msg.contains("RangeError")
                    || cum_msg.contains("Array buffer allocation failed"),
                "expected cumulative ArrayBuffer budget rejection, got: {cum_msg}"
            );
            let _ = cumulative.close().await;
            vm2.shutdown().await;
        }
        let pure = Vm::pure(limits).unwrap();
        let module = pure
            .load(
                "linear-memory.mjs".into(),
                r#"
            const memory = new WebAssembly.Memory({initial: 1});
            export function grow() {
                memory.grow(256);
                return new Uint8Array([1]);
            }
        "#
                .into(),
            )
            .unwrap();
        module.ready().await.unwrap();
        let err = module.call_binary("grow", &[]).await.unwrap_err();
        assert!(
            err.to_string().contains("external heap budget exceeded"),
            "{err}"
        );
        assert!(pure.is_terminated());
    })
    .await
    .unwrap();
}
