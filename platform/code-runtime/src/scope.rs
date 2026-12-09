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

use crate::{CellContext, CellDiagnostic, CellDiagnosticKind, ToolCall};
use maka_agent_facts::tools::{ToolError, ToolExecutor};
use serde_json::Value;
use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
};
use tokio::{runtime::Handle, sync::oneshot};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

#[derive(Default)]
struct State {
    sealed: bool,
    calls: Vec<ToolCall>,
}

pub struct ToolScope {
    context: CellContext,
    executor: Arc<dyn ToolExecutor>,
    names: HashSet<String>,
    cancellation: CancellationToken,
    tasks: TaskTracker,
    host: Handle,
    state: Mutex<State>,
}

impl ToolScope {
    pub fn new(
        context: CellContext,
        executor: Arc<dyn ToolExecutor>,
        cancellation: CancellationToken,
        host: Handle,
    ) -> Arc<Self> {
        Arc::new(Self {
            names: executor.names().into_iter().collect(),
            context,
            executor,
            cancellation,
            tasks: TaskTracker::new(),
            host,
            state: Mutex::new(State::default()),
        })
    }

    pub fn cancel(&self) {
        self.cancellation.cancel();
    }

    pub async fn settle(&self) {
        {
            let mut state = self.state.lock().unwrap();
            state.sealed = true;
            self.tasks.close();
        }
        self.tasks.wait().await;
    }

    pub fn calls(&self) -> Vec<ToolCall> {
        self.state.lock().unwrap().calls.clone()
    }

    pub fn start(
        self: &Arc<Self>,
        name: String,
        input: Value,
    ) -> Result<oneshot::Receiver<Result<Value, CellDiagnostic>>, CellDiagnostic> {
        if let Some(error) = self.context.failure() {
            return Err(CellDiagnostic::new(
                CellDiagnosticKind::ToolFailure,
                error.to_string(),
            ));
        }
        // Hold the state lock across task registration so settle cannot close
        // the tracker between admission and spawn_on.
        let mut state = self.state.lock().unwrap();
        if self.cancellation.is_cancelled() {
            return Err(CellDiagnostic::new(
                CellDiagnosticKind::ExecutionError,
                "cell cancelled",
            ));
        }
        if state.sealed {
            return Err(CellDiagnostic::new(
                CellDiagnosticKind::ExecutionError,
                "cell settled",
            ));
        }
        if !self.names.contains(&name) {
            return Err(CellDiagnostic::new(
                CellDiagnosticKind::UnknownTool,
                format!("unknown tool: {name}"),
            ));
        }
        let index = state.calls.len() + 1;
        state.calls.push(ToolCall {
            index,
            name: name.clone(),
        });
        let (sender, receiver) = oneshot::channel();
        let scope = self.clone();
        self.tasks.spawn_on(
            async move {
                use futures_util::FutureExt;
                let result = std::panic::AssertUnwindSafe(async {
                    if scope.cancellation.is_cancelled() {
                        return Err(ToolError::Failed(
                            "cell cancelled before tool dispatch".into(),
                        ));
                    }
                    scope
                        .executor
                        .invoke(name, input, scope.cancellation.clone())
                        .await
                })
                .catch_unwind()
                .await;
                let result = result.unwrap_or_else(|_| {
                    Err(ToolError::CleanupUnconfirmed(
                        "tool executor panicked".into(),
                    ))
                });
                if let Err(
                    error @ (ToolError::Persistence(_)
                    | ToolError::CleanupUnconfirmed(_)
                    | ToolError::OutcomeUnknown(_)
                    | ToolError::OperationUnknown { .. }
                    | ToolError::OperationCleanupUnconfirmed { .. }),
                ) = &result
                {
                    scope.context.fail(error.clone());
                }
                // The effect is settled even if user code no longer observes its result.
                let result = result.map_err(|error| {
                    let mut diagnostic =
                        CellDiagnostic::new(CellDiagnosticKind::ToolFailure, error.to_string());
                    if let ToolError::Native(error) = error {
                        diagnostic.native = Some(error);
                    }
                    diagnostic
                });
                let _ = sender.send(result);
            },
            &self.host,
        );
        Ok(receiver)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CellStore;
    use maka_agent_facts::tools::ToolFuture;
    use std::sync::{
        Barrier,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    use std::task::{Context, Poll, Waker};
    use tokio::sync::Notify;

    struct CountingExecutor {
        invocations: Arc<AtomicUsize>,
        completed: Arc<AtomicUsize>,
        settled: Arc<AtomicBool>,
        invoked_after_settle: Arc<AtomicUsize>,
        yield_once: bool,
    }

    impl ToolExecutor for CountingExecutor {
        fn names(&self) -> Vec<String> {
            vec!["echo".into()]
        }

        fn invoke(
            &self,
            _name: String,
            input: Value,
            _cancellation: CancellationToken,
        ) -> ToolFuture {
            let invocations = self.invocations.clone();
            let completed = self.completed.clone();
            let settled = self.settled.clone();
            let invoked_after_settle = self.invoked_after_settle.clone();
            let yield_once = self.yield_once;
            Box::pin(async move {
                if settled.load(Ordering::SeqCst) {
                    invoked_after_settle.fetch_add(1, Ordering::SeqCst);
                }
                invocations.fetch_add(1, Ordering::SeqCst);
                if yield_once {
                    tokio::task::yield_now().await;
                    if settled.load(Ordering::SeqCst) {
                        invoked_after_settle.fetch_add(1, Ordering::SeqCst);
                    }
                }
                completed.fetch_add(1, Ordering::SeqCst);
                Ok(input)
            })
        }
    }

    struct GatedExecutor {
        entered: Arc<Notify>,
        release: Arc<Notify>,
        invocations: Arc<AtomicUsize>,
    }

    impl ToolExecutor for GatedExecutor {
        fn names(&self) -> Vec<String> {
            vec!["slow".into()]
        }

        fn invoke(
            &self,
            _name: String,
            input: Value,
            _cancellation: CancellationToken,
        ) -> ToolFuture {
            let entered = self.entered.clone();
            let release = self.release.clone();
            let invocations = self.invocations.clone();
            Box::pin(async move {
                let n = invocations.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    entered.notify_one();
                    release.notified().await;
                }
                Ok(input)
            })
        }
    }

    fn test_context() -> CellContext {
        CellContext::new(CellStore::temporary().unwrap(), Vec::new()).unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn start_after_settle_without_cancel_is_rejected() {
        let invocations = Arc::new(AtomicUsize::new(0));
        let executor = Arc::new(CountingExecutor {
            invocations: invocations.clone(),
            completed: Arc::new(AtomicUsize::new(0)),
            settled: Arc::new(AtomicBool::new(false)),
            invoked_after_settle: Arc::new(AtomicUsize::new(0)),
            yield_once: false,
        });
        let scope = ToolScope::new(
            test_context(),
            executor,
            CancellationToken::new(),
            Handle::current(),
        );

        scope.settle().await;

        let err = scope
            .start("echo".into(), Value::Null)
            .expect_err("start after settle must be rejected");
        assert_eq!(err.kind, CellDiagnosticKind::ExecutionError);
        assert_eq!(err.message, "cell settled");

        tokio::task::yield_now().await;
        assert!(scope.calls().is_empty());
        assert_eq!(invocations.load(Ordering::SeqCst), 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn settle_seals_immediately_while_draining_in_flight_tool() {
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let invocations = Arc::new(AtomicUsize::new(0));
        let executor = Arc::new(GatedExecutor {
            entered: entered.clone(),
            release: release.clone(),
            invocations: invocations.clone(),
        });
        let scope = ToolScope::new(
            test_context(),
            executor,
            CancellationToken::new(),
            Handle::current(),
        );

        let rx = scope
            .start("slow".into(), serde_json::json!({"ok": true}))
            .expect("initial tool call should start");
        entered.notified().await;

        let mut settle = Box::pin(scope.settle());
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        assert!(
            matches!(settle.as_mut().poll(&mut cx), Poll::Pending),
            "settle must wait for in-flight tool"
        );

        let err = scope
            .start("slow".into(), Value::Null)
            .expect_err("start while settle is draining must be rejected");
        assert_eq!(err.kind, CellDiagnosticKind::ExecutionError);
        assert_eq!(err.message, "cell settled");

        release.notify_one();
        settle.await;

        assert_eq!(rx.await.unwrap().unwrap(), serde_json::json!({"ok": true}));
        assert_eq!(scope.calls().len(), 1);
        assert_eq!(invocations.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_start_and_settle_never_runs_after_settle_returns() {
        for cancel_before_settle in [false, true] {
            for _ in 0..100 {
                let invocations = Arc::new(AtomicUsize::new(0));
                let completed = Arc::new(AtomicUsize::new(0));
                let settled = Arc::new(AtomicBool::new(false));
                let invoked_after_settle = Arc::new(AtomicUsize::new(0));
                let executor = Arc::new(CountingExecutor {
                    invocations: invocations.clone(),
                    completed: completed.clone(),
                    settled: settled.clone(),
                    invoked_after_settle: invoked_after_settle.clone(),
                    yield_once: true,
                });
                let scope = ToolScope::new(
                    test_context(),
                    executor,
                    CancellationToken::new(),
                    Handle::current(),
                );

                let barrier = Arc::new(Barrier::new(2));
                let worker_barrier = barrier.clone();
                let worker_scope = scope.clone();
                let worker = std::thread::spawn(move || {
                    worker_barrier.wait();
                    let mut receivers = Vec::new();
                    for _ in 0..8 {
                        if let Ok(rx) = worker_scope.start("echo".into(), Value::Null) {
                            receivers.push(rx);
                        }
                    }
                    receivers
                });

                barrier.wait();
                if cancel_before_settle {
                    scope.cancel();
                }
                scope.settle().await;
                settled.store(true, Ordering::SeqCst);

                let mut receivers = worker.join().unwrap();
                for rx in &mut receivers {
                    assert!(
                        rx.try_recv().is_ok(),
                        "every admitted tool task must finish before settle returns"
                    );
                }
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;

                assert_eq!(
                    invoked_after_settle.load(Ordering::SeqCst),
                    0,
                    "tool task must not run after settle returns"
                );
                assert_eq!(scope.calls().len(), receivers.len());
                assert_eq!(
                    completed.load(Ordering::SeqCst),
                    invocations.load(Ordering::SeqCst)
                );
                if !cancel_before_settle {
                    assert_eq!(invocations.load(Ordering::SeqCst), receivers.len());
                }
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn start_after_cancel_and_settle_reports_cell_cancelled() {
        let executor = Arc::new(CountingExecutor {
            invocations: Arc::new(AtomicUsize::new(0)),
            completed: Arc::new(AtomicUsize::new(0)),
            settled: Arc::new(AtomicBool::new(false)),
            invoked_after_settle: Arc::new(AtomicUsize::new(0)),
            yield_once: false,
        });
        let scope = ToolScope::new(
            test_context(),
            executor,
            CancellationToken::new(),
            Handle::current(),
        );

        scope.cancel();
        scope.settle().await;

        let err = scope
            .start("echo".into(), Value::Null)
            .expect_err("start after cancel must be rejected");
        assert_eq!(err.kind, CellDiagnosticKind::ExecutionError);
        assert_eq!(err.message, "cell cancelled");
    }
}
