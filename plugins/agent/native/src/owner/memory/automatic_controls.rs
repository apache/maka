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
use maka_agent_facts::{
    durable::{BackendSpec, RunOrigin, Trigger},
    memory::MemoryAdmission,
};
use maka_event_log::{root_store::DataWriter, writeback::Statement};
use stored::automatic;

async fn prepared<S>(writer: DataWriter, statement: S) -> Result<NativeMutation<S::Value>, String>
where
    S: Statement,
    S::Value: Serialize,
{
    let change = tokio::task::spawn_blocking(move || writer.prepare_result(|_| Ok(statement)))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    Ok(NativeMutation::Computed { change })
}

impl Owner {
    pub(in crate::owner) async fn capture_automatic_memory_epoch(
        &self,
        session: &str,
        configuration: &ResolvedConfiguration,
        grant: Option<automatic::Grant>,
        master_epoch: u64,
        captured_project: Option<&str>,
    ) -> Result<Option<u64>, String> {
        if grant
            .as_ref()
            .is_some_and(|g| !g.enabled && g.master_epoch == master_epoch)
        {
            return Ok(None);
        }
        let basis = configuration.permission_basis();
        let resolved;
        let project = match captured_project {
            Some(location) => location,
            None => {
                resolved = self.project_memory_scope(session, configuration).await?;
                &resolved.location
            }
        };
        if let Some(grant) = grant
            && grant.basis == basis
            && grant.project == project
        {
            if grant.master_epoch == master_epoch {
                return Ok(grant.enabled.then_some(grant.epoch));
            }
            if grant.enabled {
                let writer = self.store.data_writer().map_err(|e| e.to_string())?;
                return writer
                    .write(automatic::Renew {
                        owner: self.run_owner(),
                        session: session.into(),
                        grant,
                        master_epoch,
                    })
                    .await
                    .map_err(|e| e.to_string());
            }
        }
        let writer = self.store.data_writer().map_err(|e| e.to_string())?;
        let authority = self
            .configuration
            .memory_authority()
            .await
            .map_err(|e| e.to_string())?;
        if !authority.enabled || authority.epoch != master_epoch {
            return Ok(None);
        }
        let status = writer
            .write(automatic::Set {
                owner: self.run_owner(),
                session: session.into(),
                selection: automatic::Selection::Inherit(project.into(), basis),
                master_epoch,
                authority: Arc::new(authority),
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(status.enabled.then_some(status.epoch))
    }

    pub(in crate::owner) async fn edited_automatic_memory_epoch(
        &self,
        session: &str,
        configuration: &ResolvedConfiguration,
        enqueue_epoch: Option<u64>,
    ) -> Result<Option<u64>, String> {
        let Some(original) = enqueue_epoch else {
            return Ok(None);
        };
        let (enabled, master_epoch) = self
            .configuration
            .memory_state()
            .await
            .map_err(|e| e.to_string())?;
        if !enabled || self.store.checkpoint_execution().is_some() {
            return Ok(None);
        }
        let writer = self.store.data_writer().map_err(|e| e.to_string())?;
        let (room, grant) = writer
            .query(automatic::SendState {
                owner: self.run_owner(),
                session: session.into(),
            })
            .await
            .map_err(|e| e.to_string())?;
        let Some(grant) = grant else {
            return Ok(None);
        };
        if room
            || !grant.enabled
            || grant.epoch != original
            || grant.master_epoch != master_epoch
            || grant.basis != configuration.permission_basis()
        {
            return Ok(None);
        }
        let project = self.project_memory_scope(session, configuration).await?;
        Ok((project.location == grant.project).then_some(original))
    }

    async fn can_inherit_automatic_memory(&self, session: &str) -> Result<bool, String> {
        if self.store.checkpoint_execution().is_some() {
            return Ok(false);
        }
        if !self.settings.bot {
            return Ok(true);
        }
        self.bot.load().await.map_err(|e| e.to_string())?;
        Ok(!self.bot.is(session))
    }

    pub(crate) async fn automatic_memory(
        self: &Arc<Self>,
        input: AutomaticMemoryRead,
        scope: &Scope,
    ) -> Result<AutomaticMemoryStatus, String> {
        management(scope)?;
        let session = self.scoped_session(scope, &input.session_id).await?;
        let writer = self.extraction_writer(scope).await?;
        let (enabled, epoch) = self
            .configuration
            .memory_state()
            .await
            .map_err(|e| e.to_string())?;
        let (mut status, project) = writer
            .query(automatic::Status {
                owner: self.run_owner(),
                session: input.session_id.clone(),
                before_sequence: input.before_sequence,
                master_epoch: epoch,
            })
            .await
            .map_err(|e| e.to_string())?;
        status.enabled &= enabled && self.store.checkpoint_execution().is_none();
        if status.enabled && project.is_none() {
            status.enabled = self.can_inherit_automatic_memory(&input.session_id).await?;
        }
        if status.enabled {
            status.enabled = match self
                .project_memory_scope(&input.session_id, &session.configuration)
                .await
            {
                Ok(scope) => project.is_none_or(|expected| expected == scope.location),
                Err(error) => {
                    tracing::warn!(session=%input.session_id, %error, "Automatic memory project unavailable");
                    false
                }
            };
        }
        if !status.enabled {
            status.pending_through = None;
        }
        Ok(status)
    }

    pub(crate) async fn set_automatic_memory(
        self: &Arc<Self>,
        input: SetAutomaticMemory,
        scope: &Scope,
    ) -> Result<NativeMutation<AutomaticMemoryStatus>, String> {
        management(scope)?;
        let session = self.scoped_session(scope, &input.session_id).await?;
        let writer = self.extraction_writer(scope).await?;
        let selection = if input.enabled {
            if session.archived
                || session.configuration.incognito
                || session.configuration.parent_session_id.is_some()
                || session.configuration.tools.is_some()
                || maka_agent_state::room::RoomStore::new(writer.clone(), self.run_owner())
                    .exists(&input.session_id)
                    .await
                    .map_err(|e| e.to_string())?
            {
                return Err("agent_memory_ordinary_session_required".into());
            }
            let backend = match &session.configuration.backend {
                Some(backend) => Some(backend.clone()),
                None => self.remembered_backend(&input.session_id).await?,
            };
            if matches!(backend, Some(BackendPreference::Executor { .. })) {
                return Err("agent_memory_executor_unavailable".into());
            }
            let project = self
                .project_memory_scope(&input.session_id, &session.configuration)
                .await?;
            automatic::Selection::Enable(project.location, session.configuration.permission_basis())
        } else {
            let initial = self
                .can_inherit_automatic_memory(&input.session_id)
                .await?
                .then(|| session.configuration.permission_basis());
            automatic::Selection::Disable(initial)
        };
        let authority = self
            .configuration
            .memory_authority()
            .await
            .map_err(|e| e.to_string())?;
        if input.enabled && !authority.enabled {
            return Err("agent_memory_disabled".into());
        }
        prepared(
            writer,
            automatic::Set {
                owner: self.run_owner(),
                session: input.session_id,
                selection,
                master_epoch: authority.epoch,
                authority: Arc::new(authority),
            },
        )
        .await
    }

    pub(crate) async fn mark_automatic_memory(
        self: &Arc<Self>,
        scope: &Scope,
    ) -> Result<NativeMutation<bool>, String> {
        let access = self.access_for_scope(scope).await?;
        let spec = access.spec();
        if !matches!(spec.trigger, Trigger::Message { .. })
            || !matches!(spec.origin, RunOrigin::Local)
            || !matches!(spec.backend, BackendSpec::Model { .. })
            || !matches!(
                spec.memory_admission,
                MemoryAdmission::Enabled | MemoryAdmission::Disabled
            )
        {
            return Err("agent_memory_ordinary_session_required".into());
        }
        let session = self.scoped_session(scope, &spec.session_id).await?;
        let project = self
            .project_memory_scope(&spec.session_id, &session.configuration)
            .await?;
        let writer = self.extraction_writer(scope).await?;
        let authority = self
            .configuration
            .memory_authority()
            .await
            .map_err(|e| e.to_string())?;
        if !authority.enabled {
            return Err("agent_memory_disabled".into());
        }
        prepared(
            writer,
            automatic::Mark {
                run: access.execution().run_id,
                project: project.location,
                master_epoch: authority.epoch,
                authority: Arc::new(authority),
            },
        )
        .await
    }
}
