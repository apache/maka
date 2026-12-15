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
use maka_agent_facts::durable::{RunId, Terminal};
use maka_computer_use::{
    Session,
    preview::{PreviewRegistry, PreviewSnapshot},
};
use maka_sandbox::workspace::PermissionBasis;
use std::sync::Mutex;

#[derive(Default)]
pub(super) struct Sessions {
    driver: Arc<tokio::sync::Mutex<maka_computer_use::Driver>>,
    entries: Mutex<BTreeMap<String, Arc<Epoch>>>,
    pub preview_changed: tokio::sync::Notify,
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
    Finished(PreviewSnapshot),
    Stopped,
}
impl Epoch {
    pub fn phase(&self) -> StagePhase {
        match *self.state.lock().unwrap() {
            State::Live { .. } => StagePhase::Live,
            State::Finished(_) => StagePhase::Finished,
            State::Stopped => StagePhase::Stopped,
        }
    }
    pub fn snapshot(&self) -> PreviewSnapshot {
        match &*self.state.lock().unwrap() {
            State::Live { .. } => self.preview.snapshot(),
            State::Finished(snapshot) => snapshot.clone(),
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
    pub fn end(&self, finished: bool) {
        let mut state = self.state.lock().unwrap();
        if let State::Live { run, .. } = &*state {
            run.stop.cancel()
        } else if finished {
            return;
        }
        let mut frames = self.frames.lock().unwrap();
        *state = if finished {
            let mut snapshot = self.preview.snapshot();
            snapshot
                .targets
                .retain(|t| frames.get(&t.id).is_some_and(|f| f.revision == t.revision));
            snapshot.active_target = snapshot.targets.last().map(|t| t.id.clone());
            State::Finished(snapshot)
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
        use maka_computer_use::{BrowserAttachmentOrigin, preview::PreviewKind};
        for t in self.snapshot().targets {
            match t.kind {
                PreviewKind::App if !config.host_capabilities.desktop => return Ok(false),
                PreviewKind::Tab(_) if !config.host_capabilities.browser => return Ok(false),
                PreviewKind::Tab(BrowserAttachmentOrigin::Site(origin))
                    if self.phase() == StagePhase::Finished =>
                {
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
                _ => {}
            }
        }
        Ok(true)
    }
}
impl Sessions {
    pub fn preview_epoch(&self, id: &str) -> Option<Arc<Epoch>> {
        self.entries.lock().unwrap().get(id).cloned()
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
        let mut changes = call.authority.changes().map_err(failed)?;
        let mut entries = self.entries.lock().unwrap();
        if let Some(epoch) = entries.get(&session)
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
        let previous = entries.insert(session.clone(), epoch.clone());
        drop(entries);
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
                        Ok(()) => {}
                        Err(ToolError::Failed(_)) => {
                            let source = access.run_owner();
                            let prefix = maka_agent_authority::session_namespace(
                                service.store.owned_root().map_err(failed)?.root_id(),
                                source.deployment,
                                &source.namespace,
                            );
                            let catalog = maka_agent_state::session_catalog::SessionCatalog::new(
                                service.store.data_writer().map_err(failed)?,
                                source.clone(),
                                prefix,
                            )
                            .map_err(failed)?;
                            let record = catalog.record(&session).await.map_err(failed)?;
                            let completed = record.and_then(|r| r.status.latest).is_some_and(|r| {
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
            observed.end(matches!(result, Ok(true)));
            service.sessions.preview_changed.notify_waiters();
            drop(access);
            if let Err(e) = active.native.lock().await.close().await {
                tracing::error!("Computer cleanup failed: {e}")
            }
            if let Err(e) = active.files.close().await {
                tracing::error!("Browser files cleanup failed: {e}")
            }
        });
        Ok((epoch, run))
    }
}
pub(super) fn watch(owner: &Arc<Computer>) {
    let mut changes = owner.store.subscribe_catalog_changes();
    let weak = Arc::downgrade(owner);
    let stop = owner.stopping.clone();
    owner.tasks.spawn(async move {
        loop {
            tokio::select! {_=stop.cancelled()=>return,r=changes.changed()=>if r.is_err(){return}}
            let Some(owner) = weak.upgrade() else { return };
            let entries = owner.sessions.entries.lock().unwrap().clone();
            for (id, epoch) in entries {
                if epoch.phase() == StagePhase::Stopped {
                    continue;
                }
                let allowed = epoch
                    .allowed(&owner, &id)
                    .await
                    .inspect_err(|e| tracing::error!(%e,"Stage authority observation failed"));
                if !matches!(allowed, Ok(true)) {
                    epoch.end(false);
                    owner.sessions.preview_changed.notify_waiters();
                }
            }
        }
    });
}
