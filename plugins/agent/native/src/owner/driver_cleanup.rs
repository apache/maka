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

//! Original runtime custody, not another execution or recovery ledger.
use super::*;
use futures_util::{
    FutureExt, StreamExt,
    stream::{BoxStream, FuturesUnordered, SelectAll},
};
use maka_event_log::root_store::{RetainedWorkSettlement, SessionWorkLease, WorkEffects};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ScopeCleanup {
    Confirmed,
    Pending,
    Unconfirmed,
}

pub(super) enum OriginalScope {
    Driver {
        driver: Option<Arc<driver::NativeDriver>>,
        cells: Option<Arc<driver_cells::RunCells>>,
        effects: WorkEffects,
        state: maka_agent_state::Store,
        pending: Option<Box<maka_agent_engine::PendingPublication>>,
    },
    Preparation(Option<Box<driver_model::DriverModel>>),
}
enum SettlementOwner {
    Pending(SessionWorkLease),
    Unconfirmed(RetainedWorkSettlement),
}
struct RetainedMaterial {
    original: Arc<OriginalScope>,
    settlement: SettlementOwner,
}
pub(super) struct RetainedScope {
    material: std::sync::Mutex<Option<RetainedMaterial>>,
    close_requested: CancellationToken,
    close_checked: CancellationToken,
    observer_exited: std::sync::atomic::AtomicBool,
    observer: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
}

struct ObserverExitGuard {
    retained: Arc<RetainedScope>,
    owner: Arc<Owner>,
}

impl Drop for ObserverExitGuard {
    fn drop(&mut self) {
        if self.retained.mark_unconfirmed_if_present() {
            self.retained
                .observer_exited
                .store(true, std::sync::atomic::Ordering::Release);
            self.owner.physical_availability_changed();
        }
    }
}

impl RetainedScope {
    pub(super) fn observer_exited(&self) -> bool {
        self.observer_exited
            .load(std::sync::atomic::Ordering::Acquire)
    }
    /// Escalate a pending teardown lease to unconfirmed retention; returns true when transitioned.
    fn mark_unconfirmed(&self) -> bool {
        let mut guard = self.material.lock().unwrap_or_else(|e| e.into_inner());
        let Some(material) = guard.take() else {
            return false;
        };
        let (transitioned, settlement) = match material.settlement {
            SettlementOwner::Pending(lease) => (
                true,
                SettlementOwner::Unconfirmed(
                    lease.retain_original_material(material.original.clone()),
                ),
            ),
            unconfirmed @ SettlementOwner::Unconfirmed(_) => (false, unconfirmed),
        };
        *guard = Some(RetainedMaterial {
            original: material.original,
            settlement,
        });
        transitioned
    }
    fn mark_unconfirmed_if_present(&self) -> bool {
        let mut guard = self.material.lock().unwrap_or_else(|e| e.into_inner());
        let Some(material) = guard.take() else {
            return false;
        };
        let settlement = match material.settlement {
            SettlementOwner::Pending(lease) => SettlementOwner::Unconfirmed(
                lease.retain_original_material(material.original.clone()),
            ),
            unconfirmed @ SettlementOwner::Unconfirmed(_) => unconfirmed,
        };
        *guard = Some(RetainedMaterial {
            original: material.original,
            settlement,
        });
        true
    }
    async fn release(self: &Arc<Self>, owner: &Arc<Owner>, session: &str) {
        let settlement = self.material.lock().unwrap().take().map(|material| {
            drop(material.original);
            material.settlement
        });
        let mut runs = owner.runs.state().await;
        if let Some(scopes) = runs.retained_cleanup.get_mut(session) {
            scopes.retain(|candidate| !Arc::ptr_eq(candidate, self));
            if scopes.is_empty() {
                runs.retained_cleanup.remove(session);
            }
        }
        drop(runs);
        if let Some(settlement) = settlement {
            match settlement {
                SettlementOwner::Pending(lease) => lease.finish(),
                SettlementOwner::Unconfirmed(settlement) => settlement.confirm_cleanup(),
            }
        }
        if let Err(error) = owner.mcp_projects.prune().await {
            tracing::warn!(error = %error, "MCP snapshot prune failed after retained Run cleanup");
        }
        owner.physical_availability_changed();
    }
}
impl OriginalScope {
    async fn join_workers(&self) -> Result<(), RunError> {
        match self {
            Self::Driver {
                driver: Some(driver),
                ..
            } => driver.join_original_workers().await,
            Self::Driver {
                driver: None,
                cells: Some(cells),
                ..
            } => {
                cells.join_original_workers().await;
                Ok(())
            }
            Self::Preparation(Some(model)) => model.original_worker_join().await,
            _ => Ok(()),
        }
    }

    fn model_changes(&self) -> Option<tokio::sync::watch::Receiver<()>> {
        match self {
            Self::Driver {
                driver: Some(driver),
                ..
            } => match &driver.backend {
                driver::NativeBackend::Model { model, .. } => {
                    Some(model.original_cleanup.changes())
                }
                _ => None,
            },
            Self::Preparation(Some(model)) => Some(model.original_cleanup.changes()),
            _ => None,
        }
    }
    async fn signals(&self) -> Vec<BoxFuture<'static, ()>> {
        match self {
            Self::Driver {
                driver: Some(driver),
                ..
            } => driver.original_cleanup_signals().await,
            Self::Driver {
                driver: None,
                cells: Some(cells),
                ..
            } => cells.original_cleanup_signals(),
            _ => Vec::new(),
        }
    }
    fn is_pending_executor_teardown(&self) -> bool {
        match self {
            Self::Driver {
                driver: Some(driver),
                pending: None,
                ..
            } => driver.is_normal_pending_executor_teardown(true),
            _ => false,
        }
    }
    fn effects_clean(&self) -> bool {
        match self {
            Self::Driver { effects, .. } => effects.seal().is_ok(),
            Self::Preparation(_) => true,
        }
    }
    fn is_unrecoverable(&self) -> bool {
        match self {
            Self::Driver {
                driver: Some(driver),
                ..
            } => driver.is_cleanup_unrecoverable(),
            Self::Driver {
                driver: None,
                cells: None,
                pending: None,
                ..
            } => true,
            Self::Preparation(Some(model)) => model.is_cleanup_unrecoverable(),
            Self::Preparation(None) => true,
            _ => false,
        }
    }
    async fn confirmed(&self) -> Result<bool, RunError> {
        match self {
            Self::Driver {
                driver,
                cells,
                effects,
                state,
                pending,
            } => {
                if let Some(pending) = pending {
                    pending.reconcile(state).await?;
                }
                let closed = match (driver, cells) {
                    (Some(driver), _) => driver.original_cleanup_confirmed().await?,
                    (None, Some(cells)) => {
                        cells.coordinator.cancel();
                        cells.close_original_workers();
                        cells.coordinator.is_idle()
                            && !cells.has_original_workers()
                            && cells.original_cleanup_confirmed().await?
                    }
                    (None, None) => pending.is_some(),
                };
                Ok(closed && !effects.has_pending())
            }
            Self::Preparation(Some(model)) => model.original_cleanup_confirmed().await,
            // The original owner was lost before providing a resource observer.
            Self::Preparation(None) => Ok(false),
        }
    }
}
impl Owner {
    pub(super) async fn try_confirm_retained_scopes(self: &Arc<Self>) {
        let scopes = {
            let runs = self.runs.state().await;
            runs.retained_cleanup
                .values()
                .flat_map(|scopes| scopes.iter().cloned())
                .collect::<Vec<_>>()
        };
        for scope in &scopes {
            scope.close_requested.cancel();
        }
        for scope in scopes {
            let observer = scope.observer.lock().unwrap().take();
            if let Some(mut observer) = observer {
                tokio::select! {
                    result = &mut observer => if let Err(error) = result {
                        tracing::error!(%error, "Original cleanup observer failed to join normally");
                    },
                    () = scope.close_checked.cancelled() => {
                        *scope.observer.lock().unwrap() = Some(observer);
                    }
                }
            }
            let material = scope.material.lock().unwrap();
            let Some(material) = material.as_ref() else {
                continue;
            };
            let (kind, run) = match material.original.as_ref() {
                OriginalScope::Driver {
                    driver: Some(driver),
                    ..
                } => ("driver", Some(driver.access.execution().run_id)),
                OriginalScope::Driver { .. } => ("driver_missing", None),
                OriginalScope::Preparation(Some(model)) => {
                    ("preparation", Some(model.execution.run_id))
                }
                OriginalScope::Preparation(None) => ("preparation_missing", None),
            };
            tracing::warn!(scope_kind = kind, run_id = ?run, "Original retained Scope has no positive Root cleanup fence");
        }
    }

    pub(super) async fn retain_original_preparation(
        self: &Arc<Self>,
        session: String,
        lease: SessionWorkLease,
        model: Option<driver_model::DriverModel>,
    ) {
        self.retain_original_scope(
            session,
            lease,
            OriginalScope::Preparation(model.map(Box::new)),
        )
        .await;
    }
    pub(super) async fn retain_original_scope(
        self: &Arc<Self>,
        session: String,
        lease: SessionWorkLease,
        original: OriginalScope,
    ) {
        self.retain_scope(session, lease, original, false).await;
    }
    pub(super) async fn retain_scope(
        self: &Arc<Self>,
        session: String,
        lease: SessionWorkLease,
        original: OriginalScope,
        pending_teardown: bool,
    ) {
        if !pending_teardown && let OriginalScope::Driver { effects, .. } = &original {
            let _historical_failure = effects.seal();
        }
        let original = Arc::new(original);
        let settlement = if pending_teardown {
            SettlementOwner::Pending(lease)
        } else {
            SettlementOwner::Unconfirmed(lease.retain_original_material(original.clone()))
        };
        let scope = Arc::new(RetainedScope {
            material: std::sync::Mutex::new(Some(RetainedMaterial {
                original,
                settlement,
            })),
            close_requested: CancellationToken::new(),
            close_checked: CancellationToken::new(),
            observer_exited: std::sync::atomic::AtomicBool::new(false),
            observer: std::sync::Mutex::new(None),
        });
        let mut runs = self.runs.state().await;
        runs.retained_cleanup
            .entry(session.clone())
            .or_default()
            .push(scope.clone());
        scope.start_observer(self.clone(), session);
        drop(runs);
        self.physical_availability_changed();
    }
}
impl RetainedScope {
    fn start_observer(self: &Arc<Self>, owner: Arc<Owner>, session: String) {
        let mut observer_slot = self.observer.lock().unwrap();
        if observer_slot.is_some() {
            return;
        }
        if self.material.lock().unwrap().is_none() {
            return;
        }
        let retained = self.clone();
        let observer = tokio::spawn(async move {
            let _exit_guard = ObserverExitGuard {
                retained: retained.clone(),
                owner: owner.clone(),
            };
            let mut notices = match owner.store.subscribe_session(&session) {
                Ok(notices) => Some(notices),
                Err(error) => {
                    tracing::error!(%error, "original SQL cleanup observation unavailable");
                    None
                }
            };
            let mut physical = FuturesUnordered::<BoxFuture<'static, ()>>::new();
            let mut cells = SelectAll::<BoxStream<'static, ()>>::new();
            let mut model_changes;
            {
                let original = match retained.material.lock().unwrap().as_ref() {
                    Some(material) => material.original.clone(),
                    None => return,
                };
                model_changes = original.model_changes();
                match original.as_ref() {
                    OriginalScope::Driver {
                        driver,
                        cells: preflight_cells,
                        ..
                    } => {
                        if let Some(runtime) = driver
                            .as_ref()
                            .and_then(|driver| driver.run_cells())
                            .or(preflight_cells.as_ref())
                        {
                            let (js, python, coordinator) = runtime.physical_changes();
                            for receiver in [js, python, coordinator] {
                                cells.push(
                                    futures_util::stream::unfold(
                                        receiver,
                                        |mut receiver| async move {
                                            receiver.changed().await.ok()?;
                                            Some(((), receiver))
                                        },
                                    )
                                    .boxed(),
                                );
                            }
                        }
                        physical.push(
                            async move {
                                if let OriginalScope::Driver { effects, .. } = original.as_ref() {
                                    let _historical_failure = effects.settle().await;
                                }
                            }
                            .boxed(),
                        );
                    }
                    OriginalScope::Preparation(Some(model)) => {
                        let workers = model.workers.clone();
                        physical.push(
                            async move {
                                workers.wait().await;
                            }
                            .boxed(),
                        );
                    }
                    OriginalScope::Preparation(None) => {}
                }
            }
            loop {
                if let Some(changes) = model_changes.as_mut() {
                    changes.borrow_and_update();
                }
                if let Some(notices) = notices.as_mut() {
                    notices.borrow_and_update();
                }
                let original = {
                    let material = retained.material.lock().unwrap();
                    match material.as_ref() {
                        Some(material) => material.original.clone(),
                        None => return,
                    }
                };
                let close_round = retained.close_requested.is_cancelled()
                    && !retained.close_checked.is_cancelled();
                let probe = std::panic::AssertUnwindSafe(async {
                    if close_round {
                        // Only owned joins are drained. Effect signals remain wakeups,
                        // so an unconfirmed external fence cannot block shutdown.
                        original.join_workers().await?;
                    }
                    physical.extend(original.signals().await);
                    // Drain ready hints so every remaining source has installed its wake.
                    futures_util::future::poll_fn(|cx| {
                        while let std::task::Poll::Ready(Some(())) = physical.poll_next_unpin(cx) {}
                        std::task::Poll::Ready(())
                    })
                    .await;
                    let confirmed = original.confirmed().await;
                    // A probe may itself retain a newly pending original reader.
                    if !matches!(&confirmed, Ok(true)) {
                        physical.extend(original.signals().await);
                    }
                    confirmed
                })
                .catch_unwind()
                .await;
                let (panicked, confirmed) = match probe {
                    Ok(confirmed) => (false, confirmed),
                    Err(_) => (
                        true,
                        Err(RunError::Internal("original cleanup probe panicked".into())),
                    ),
                };
                let unrecoverable = panicked || original.is_unrecoverable();
                let effects_clean = original.effects_clean();
                let still_pending_teardown =
                    effects_clean && original.is_pending_executor_teardown();
                drop(original);
                if matches!(&confirmed, Ok(true)) {
                    if !effects_clean {
                        retained.mark_unconfirmed();
                    }
                    physical.clear();
                    cells.clear();
                    retained.release(&owner, &session).await;
                    return;
                }
                match confirmed {
                    Ok(true) => unreachable!("confirmed scope handled"),
                    Ok(false) => {
                        if (close_round || unrecoverable || !still_pending_teardown)
                            && retained.mark_unconfirmed()
                            && !close_round
                        {
                            tracing::error!(
                                session = %session,
                                "Original executor cleanup remained unconfirmed after teardown"
                            );
                        }
                    }
                    Err(error) => {
                        retained.mark_unconfirmed();
                        tracing::error!(%error, "original cleanup remains unconfirmed");
                    }
                }
                if unrecoverable {
                    retained
                        .observer_exited
                        .store(true, std::sync::atomic::Ordering::Release);
                }
                if close_round {
                    // Report the failed close probe without losing late original ACKs.
                    retained.close_checked.cancel();
                }
                if unrecoverable {
                    return;
                }
                tokio::select! {
                    biased;
                    () = retained.close_requested.cancelled(), if !retained.close_checked.is_cancelled() => {},
                    changed = async { model_changes.as_mut().expect("original model receiver branch enabled").changed().await }, if model_changes.is_some() => if changed.is_err() { model_changes = None; },
                    changed = async { notices.as_mut().expect("SQL receiver branch enabled").changed().await }, if notices.is_some() => if changed.is_err() { notices = None; },
                    _ = physical.next(), if !physical.is_empty() => {},
                    _ = cells.next(), if !cells.is_empty() => {},
                    else => {
                        if retained.mark_unconfirmed() {
                            tracing::error!(
                                session = %session,
                                "Original cleanup observer exhausted signals while teardown remained unconfirmed"
                            );
                        }
                        return;
                    }
                }
            }
        });
        *observer_slot = Some(observer);
    }
}
