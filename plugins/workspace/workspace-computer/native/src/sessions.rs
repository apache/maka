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
use api::{StageFrame, StagePhase};
use maka_agent_facts::durable::{RunId, RunOwner, Terminal};
use maka_agent_state::session_catalog::{RunStatus, SessionCatalog};
use maka_computer_use::{
    Session,
    preview::{PreviewRegistry, PreviewSnapshot},
};
use maka_sandbox::workspace::PermissionBasis;
use std::{collections::BTreeSet, sync::Mutex};

#[derive(Default)]
pub(super) struct Sessions {
    driver: Arc<tokio::sync::Mutex<maka_computer_use::Driver>>,
    registry: Mutex<Registry>,
    pub preview_changed: tokio::sync::Notify,
}
#[derive(Default)]
struct Registry {
    entries: BTreeMap<String, Arc<Epoch>>,
    interrupted: BTreeSet<RunId>,
}
pub(super) enum End {
    Finished,
    Stopped,
    Interrupted,
}
pub(super) struct Live {
    pub native: Arc<tokio::sync::Mutex<Session>>,
    pub files: Arc<browser_files::SessionFiles>,
    pub stop: CancellationToken,
}
pub(super) struct Epoch {
    pub id: String,
    pub run: RunId,
    pub basis: PermissionBasis,
    pub preview: PreviewRegistry,
    pub state: Mutex<State>,
    pub frames: Mutex<BTreeMap<String, Arc<StageFrame>>>,
    pub changed: tokio::sync::watch::Sender<()>,
    pub producers: Mutex<BTreeMap<String, tokio::sync::watch::Sender<()>>>,
}
pub(super) enum State {
    Live {
        run: Arc<Live>,
        authority: Arc<preview::Authority>,
    },
    Finished {
        snapshot: PreviewSnapshot,
        floor: maka_sandbox::Sandbox,
    },
    Stopped,
}
impl Epoch {
    pub fn phase(&self) -> StagePhase {
        match *self.state.lock().unwrap() {
            State::Live { .. } => StagePhase::Live,
            State::Finished { .. } => StagePhase::Finished,
            State::Stopped => StagePhase::Stopped,
        }
    }
    pub fn snapshot(&self) -> PreviewSnapshot {
        match &*self.state.lock().unwrap() {
            State::Live { .. } => self.preview.snapshot(),
            State::Finished { snapshot, .. } => snapshot.clone(),
            State::Stopped => PreviewSnapshot {
                revision: 0,
                active_target: None,
                targets: vec![],
            },
        }
    }
    pub fn publish(
        &self,
        session: &str,
        id: &str,
        revision: u64,
        data: String,
        width: u32,
        height: u32,
    ) {
        let state = self.state.lock().unwrap();
        if !matches!(*state, State::Live { .. }) {
            return;
        }
        let snapshot = self.preview.snapshot();
        if !snapshot
            .targets
            .iter()
            .any(|t| t.id == id && t.revision == revision)
        {
            return;
        }
        let mut frames = self.frames.lock().unwrap();
        frames.retain(|_, f| {
            snapshot
                .targets
                .iter()
                .any(|t| t.id == f.target_id && t.revision == f.revision)
        });
        let sequence = frames.get(id).map_or(1, |f| f.sequence + 1);
        frames.insert(
            id.into(),
            Arc::new(StageFrame {
                revision,
                session_id: session.into(),
                binding_id: self.id.clone(),
                target_id: id.into(),
                sequence,
                mime_type: "image/jpeg".into(),
                data_base64: data,
                width,
                height,
            }),
        );
        self.changed.send_replace(());
    }
    fn end(&self, finished: bool) {
        let mut state = self.state.lock().unwrap();
        let floor = match &*state {
            State::Live { run, authority } => {
                run.stop.cancel();
                Some(authority.floor.clone())
            }
            State::Finished { .. } if finished => return,
            _ => None,
        };
        let mut frames = self.frames.lock().unwrap();
        *state = if finished {
            let mut snapshot = self.preview.snapshot();
            snapshot
                .targets
                .retain(|t| frames.get(&t.id).is_some_and(|f| f.revision == t.revision));
            frames.retain(|id, _| snapshot.targets.iter().any(|t| t.id == *id));
            State::Finished {
                snapshot,
                floor: floor.expect("live epoch carries authority floor"),
            }
        } else {
            frames.clear();
            State::Stopped
        };
        self.preview.clear();
        self.changed.send_replace(());
    }
    pub async fn allowed(&self, owner: &Computer, session: &str) -> Result<bool, ToolError> {
        let Some(record) = owner
            .store
            .get_session::<maka_agent_api::session::StoredSessionConfiguration>(session)
            .await
            .map_err(failed)?
        else {
            return Ok(false);
        };
        if record.archived {
            return Ok(false);
        }
        let config = maka_agent_authority::permissions::resolve_session(record)
            .map_err(failed)?
            .configuration;
        if config.permission_basis() != self.basis {
            return Ok(false);
        }
        let (snapshot, finished_floor) = {
            let state = self.state.lock().unwrap();
            match &*state {
                State::Live { .. } => (self.preview.snapshot(), None),
                State::Finished { snapshot, floor } => (snapshot.clone(), Some(floor.clone())),
                State::Stopped => (
                    PreviewSnapshot {
                        revision: 0,
                        active_target: None,
                        targets: vec![],
                    },
                    None,
                ),
            }
        };
        use maka_computer_use::{BrowserAttachmentOrigin, preview::PreviewKind};
        for t in snapshot.targets {
            match t.kind {
                PreviewKind::App if !config.host_capabilities.desktop => return Ok(false),
                PreviewKind::Tab(_) if !config.host_capabilities.browser => return Ok(false),
                PreviewKind::Tab(BrowserAttachmentOrigin::Site(origin)) => {
                    if let Some(floor) = &finished_floor {
                        if browser_access::network_allowed(&browser_access::ceiling(floor), &origin)
                            .is_err()
                        {
                            return Ok(false);
                        }
                        if !access::full_access(config.permissions.access, floor) {
                            let store = maka_agent_state::interactions::InteractionsStore::new(
                                owner.store.data_writer().map_err(failed)?,
                            );
                            let grant = store
                                .client_capability_grant(session, &browser_access::target(origin))
                                .await
                                .map_err(failed)?;
                            if grant.is_none_or(|grant| grant.basis != Some(self.basis)) {
                                return Ok(false);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(true)
    }
}
impl Sessions {
    pub fn preview_epoch(&self, id: &str) -> Option<Arc<Epoch>> {
        self.registry.lock().unwrap().entries.get(id).cloned()
    }
    pub fn end(&self, session: &str, epoch: &Arc<Epoch>, reason: End) {
        let mut registry = self.registry.lock().unwrap();
        if !registry
            .entries
            .get(session)
            .is_some_and(|current| Arc::ptr_eq(current, epoch))
        {
            return;
        }
        let finished = matches!(reason, End::Finished);
        epoch.end(finished);
        if finished {
            registry.entries.retain(|id, other| {
                if id == session
                    || other.phase() != StagePhase::Finished
                    || other.changed.receiver_count() != 0
                {
                    return true;
                }
                other.end(false);
                false
            });
        } else {
            registry.entries.remove(session);
            if matches!(reason, End::Interrupted) {
                registry.interrupted.insert(epoch.run);
            }
        }
        drop(registry);
        self.preview_changed.notify_waiters();
    }
    pub async fn begin(
        &self,
        owner: &Arc<Computer>,
        call: &Call,
        basis: PermissionBasis,
    ) -> Result<(Arc<Epoch>, Arc<Live>), ToolError> {
        let source = &call.authority.call().execution;
        let session = source.session_id.clone();
        let authority = Arc::new(preview::Authority::new(owner, call, basis).await?);
        let mut registry = self.registry.lock().unwrap();
        if registry.interrupted.contains(&source.run_id) {
            return Err(failed("Computer run interrupted"));
        }
        if let Some(epoch) = registry.entries.get(&session)
            && epoch.run == source.run_id
        {
            let mut state = epoch.state.lock().unwrap();
            let State::Live {
                run,
                authority: current,
            } = &mut *state
            else {
                return Err(failed("Computer run ended"));
            };
            if basis != epoch.basis || run.stop.is_cancelled() {
                return Err(failed("Computer permission changed"));
            }
            if call.operation.method == "browser" {
                *current = authority;
            }
            return Ok((epoch.clone(), run.clone()));
        }
        let mut changes = owner.store.subscribe_session(&session).map_err(failed)?;
        let native = Session::new(self.driver.clone());
        let preview = native.preview.clone();
        let id = native.epoch.to_string();
        let run = Arc::new(Live {
            native: Arc::new(tokio::sync::Mutex::new(native)),
            files: Default::default(),
            stop: owner.stopping.child_token(),
        });
        let epoch = Arc::new(Epoch {
            id,
            run: source.run_id,
            basis,
            preview,
            state: Mutex::new(State::Live {
                run: run.clone(),
                authority,
            }),
            frames: Default::default(),
            changed: tokio::sync::watch::channel(()).0,
            producers: Default::default(),
        });
        let previous = registry.entries.insert(session.clone(), epoch.clone());
        drop(registry);
        if let Some(previous) = previous {
            previous.end(false);
        }
        self.preview_changed.notify_waiters();
        let access = call.authority.clone();
        let service = owner.clone();
        let active = run.clone();
        let observed = epoch.clone();
        owner.tasks.spawn(async move {
            let result = async {
                loop {
                    changes.borrow_and_update();
                    if active.stop.is_cancelled() {
                        return Ok(false);
                    }
                    match access.run_current().await {
                        Ok(()) => {
                            if !observed.allowed(&service, &session).await? {
                                return Ok(false);
                            }
                        }
                        Err(ToolError::Failed(_)) => {
                            let completed = latest(&service, access.run_owner(), &session)
                                .await?
                                .is_some_and(|r| {
                                    r.run == observed.run
                                        && !r.stopped
                                        && r.terminal == Some(Terminal::Completed)
                                });
                            return Ok(completed && observed.allowed(&service, &session).await?);
                        }
                        Err(error) => return Err(error),
                    }
                    tokio::select! {
                        biased;
                        _=active.stop.cancelled()=>return Ok(false),
                        result=changes.changed()=>result.map_err(failed)?
                    }
                }
            }
            .await;
            if let Err(e) = &result {
                tracing::error!("Computer Run observation failed: {e}")
            }
            let reason = if matches!(result, Ok(true)) {
                End::Finished
            } else {
                End::Stopped
            };
            service.sessions.end(&session, &observed, reason);
            let interrupted_owner = service
                .sessions
                .registry
                .lock()
                .unwrap()
                .interrupted
                .contains(&observed.run)
                .then(|| access.run_owner().clone());
            drop(access);
            if let Err(e) = active.native.lock().await.close().await {
                tracing::error!("Computer cleanup failed: {e}")
            }
            if let Err(e) = active.files.close().await {
                tracing::error!("Browser files cleanup failed: {e}")
            }
            drop(active);
            watch(
                &service,
                &session,
                &observed,
                interrupted_owner.as_ref(),
                changes,
            )
            .await;
        });
        Ok((epoch, run))
    }
}

async fn watch(
    service: &Computer,
    session: &str,
    observed: &Arc<Epoch>,
    interrupted_owner: Option<&RunOwner>,
    mut changes: maka_event_log::SessionSubscription,
) {
    let run = observed.run;
    let mut registry = observed.preview.subscribe();
    loop {
        changes.borrow_and_update();
        let keep = if let Some(source) = interrupted_owner {
            latest(service, source, session).await.map(|latest| {
                latest.is_some_and(|r| r.run == run && !r.stopped && r.terminal.is_none())
            })
        } else if observed.phase() == StagePhase::Finished {
            observed.allowed(service, session).await
        } else {
            return;
        };
        match keep {
            Ok(true) => {}
            Ok(false) => break,
            Err(error) => {
                tracing::error!(%error, "Stage Session observation failed");
                break;
            }
        }
        tokio::select! {
            _ = service.stopping.cancelled() => break,
            _ = registry.changed() => break,
            result = changes.changed() => if result.is_err() { break },
        }
    }
    if interrupted_owner.is_some() {
        service
            .sessions
            .registry
            .lock()
            .unwrap()
            .interrupted
            .remove(&run);
    } else {
        service.sessions.end(session, observed, End::Stopped);
    }
}

async fn latest(
    service: &Computer,
    source: &RunOwner,
    session: &str,
) -> Result<Option<RunStatus>, ToolError> {
    let prefix = maka_agent_authority::session_namespace(
        service.store.owned_root().map_err(failed)?.root_id(),
        source.deployment,
        &source.namespace,
    );
    let catalog = SessionCatalog::new(
        service.store.data_writer().map_err(failed)?,
        source.clone(),
        prefix,
    )
    .map_err(failed)?;
    Ok(catalog
        .record(session)
        .await
        .map_err(failed)?
        .and_then(|r| r.status.latest))
}
