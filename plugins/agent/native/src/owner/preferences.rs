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
use maka_agent_facts::durable::BackendSpec;
use maka_agent_state::{SessionQuiescenceGuard, session_catalog::Record};
use maka_event_log::{
    StoreError,
    writeback::{Notification, Prepared, Statement},
};
use maka_plugin_core::operation::RecoveryRef;

impl Owner {
    pub(super) async fn backend_available(
        &self,
        backend: &BackendPreference,
    ) -> Result<bool, String> {
        if let Some(host_root_id) = backend.host_root_id() {
            let Some(router) = self.remote_inference.router() else {
                return Ok(false);
            };
            let peer = router
                .peers()
                .into_iter()
                .find(|p| p.root_id == host_root_id);
            if peer.as_ref().is_none_or(|p| !p.online) {
                return Ok(false);
            }
            let host_name = peer
                .as_ref()
                .map(|p| p.name.clone())
                .unwrap_or_else(|| host_root_id.chars().take(8).collect());
            let matches_catalog = |catalog: &crate::remote_inference::CachedPeerCatalog| {
                catalog
                    .native
                    .iter()
                    .chain(catalog.external.iter())
                    .any(|choice| {
                        super::models::same_model(&choice.selection, backend)
                            || choice
                                .aliases
                                .iter()
                                .any(|alias| super::models::same_model(alias, backend))
                    })
            };
            if let Some(cached) = self.remote_inference.cached_catalog_fresh(host_root_id)
                && matches_catalog(&cached)
            {
                return Ok(true);
            }
            return match tokio::time::timeout(
                Duration::from_secs(4),
                crate::remote_inference::model::fetch_peer_catalog(
                    &router,
                    host_root_id,
                    &host_name,
                    false,
                ),
            )
            .await
            {
                Ok(Ok(catalog)) => {
                    let matched = matches_catalog(&catalog);
                    self.remote_inference
                        .store_catalog(host_root_id.to_owned(), catalog);
                    Ok(matched)
                }
                _ => Ok(false),
            };
        }
        Ok(match backend {
            BackendPreference::Model {
                connection_id,
                model_id,
                service_tier,
                ..
            } => {
                let snapshot = {
                    let public_guard = self.catalog.snapshot.read().await;
                    public_guard
                        .as_ref()
                        .map_err(|_| "agent_configuration_unavailable")?
                        .clone()
                };
                self.configuration
                    .catalog()
                    .await
                    .map_err(|_| "agent_configuration_unavailable")?
                    .connections
                    .iter()
                    .any(|row| {
                        row.connection_id == *connection_id
                            && row.enabled
                            && row.enabled_model_ids.contains(model_id)
                            && service_tier.as_ref().is_none_or(|tier| {
                                row.models.iter().any(|model| {
                                    &model.id == model_id
                                        && model.service_tiers.iter().any(|item| &item.id == tier)
                                })
                            })
                            && maka_providers::definition(&row.provider, snapshot.clone()).is_ok()
                    })
            }
            BackendPreference::Executor { selection } => {
                self.executors.select(selection.clone()).is_ok()
            }
        })
    }

    pub async fn select_backend(
        self: &Arc<Self>,
        input: SelectBackend,
        scope: &maka_capabilities::call::Scope,
        _operation: &RecoveryRef,
    ) -> Result<NativeMutation<MetadataResult>, String> {
        if !self.owns(&input.session_id) {
            return Ok(metadata_rejected(Rejection::SessionUnavailable));
        }
        let ordered = Arc::new(self.runs.ordered(&input.session_id).await);
        if self.stop.is_cancelled() || self.runs.state().await.closing {
            return Ok(metadata_rejected(Rejection::Closed));
        }
        let Some(record) = self
            .canonical_catalog()?
            .record(&input.session_id)
            .await
            .map_err(|error| error.to_string())?
        else {
            return Ok(metadata_rejected(Rejection::SessionUnavailable));
        };
        if record.is_room {
            return Err("agent_room_has_no_backend".into());
        }
        if record.metadata.archived {
            return Ok(metadata_rejected(Rejection::SessionUnavailable));
        }
        let configuration: StoredSessionConfiguration =
            serde_json::from_value(record.metadata.configuration.clone())
                .map_err(|error| format!("agent_session_configuration_invalid: {error}"))?;
        if configuration.backend.as_ref() == Some(&input.backend) {
            return Ok(NativeMutation::Returned(MetadataResult::Committed {
                session: Box::new(crate::service::summary(self, record)?),
            }));
        }
        if !self.backend_available(&input.backend).await? {
            return Ok(metadata_rejected(Rejection::ToolsUnavailable));
        }
        let is_user = matches!(
            scope.identity,
            maka_capabilities::call::Identity::Remote { .. }
        );
        let was_external = configuration
            .backend
            .as_ref()
            .is_some_and(is_external_backend);
        let target_external = is_external_backend(&input.backend);
        let role_permissions = configuration
            .applied_role
            .as_ref()
            .map(|role| role.permissions)
            .unwrap_or(maka_agent_api::role::RolePermissions::Inherit);
        let access_transition = if is_user && !was_external && target_external {
            let external_access = role_permissions.clip(WorkspaceAccess::DangerFullAccess);
            (configuration.permissions.access != external_access)
                .then_some((external_access, Some(configuration.permissions.access)))
        } else if is_user && was_external && !target_external {
            configuration
                .native_access_before_external
                .filter(|previous| *previous != configuration.permissions.access)
                .map(|previous| (previous, None))
        } else {
            None
        };
        let clear_saved_native = is_user
            && was_external
            && !target_external
            && configuration.native_access_before_external.is_some()
            && access_transition.is_none();
        let guard = if access_transition.is_some() {
            let busy = self.runs.state().await.busy(&input.session_id)
                || self.mcp_projects.has_any_client(&input.session_id);
            let guard = self
                .durable
                .quiescence_guard(self.run_owner(), input.session_id.clone())
                .map_err(|error| error.to_string())?;
            if busy
                || !guard
                    .observe()
                    .await
                    .map_err(|error| error.to_string())?
                    .is_quiescent()
            {
                return Ok(metadata_rejected(Rejection::Busy));
            }
            Some(guard)
        } else {
            None
        };
        self.prepare_configuration(record, ordered, guard, move |configuration| {
            configuration.backend = Some(input.backend);
            if let Some((next_access, saved_native)) = access_transition {
                configuration.boundary_revision = configuration
                    .boundary_revision
                    .checked_add(1)
                    .filter(|revision| *revision <= maka_agent_facts::interaction::MAX_SAFE_INTEGER)
                    .ok_or_else(|| {
                        StoreError::InvalidTransition(
                            "permission boundary revision exhausted".into(),
                        )
                    })?;
                configuration.permissions.access = next_access;
                configuration.native_access_before_external = saved_native;
            } else if clear_saved_native {
                configuration.native_access_before_external = None;
            }
            Ok(())
        })
        .await
    }

    pub async fn remembered_backend(
        &self,
        session: &str,
    ) -> Result<Option<BackendPreference>, String> {
        self.require_session(session).await?;
        let Some((run, backend)) = self
            .durable
            .latest_message_backend(self.run_owner(), session.to_owned())
            .await
            .map_err(|error| error.to_string())?
        else {
            return Ok(None);
        };
        let preference = match &backend {
            BackendSpec::Model { descriptor, .. } => {
                let bytes = self
                    .durable
                    .content(run, descriptor.clone())
                    .await
                    .map_err(|error| error.to_string())?;
                let accepted = crate::model::AcceptedModel::from_backend(&backend, &bytes)
                    .map_err(|error| error.to_string())?;
                BackendPreference::Model {
                    host_root_id: accepted.binding.host_root_id,
                    connection_id: accepted.binding.connection_id,
                    model_id: accepted.binding.model,
                    service_tier: accepted.service_tier,
                    thinking_level: accepted.thinking_level,
                }
            }
            BackendSpec::Executor {
                descriptor,
                selection,
            } => {
                let bytes = self
                    .durable
                    .content(run, descriptor.clone())
                    .await
                    .map_err(|error| error.to_string())?;
                let accepted: crate::executor::Accepted = serde_json::from_slice(&bytes)
                    .map_err(|error| format!("agent_executor_descriptor_invalid: {error}"))?;
                if &accepted.selection != selection {
                    return Err("agent_executor_descriptor_changed".into());
                }
                BackendPreference::Executor {
                    selection: accepted.selection,
                }
            }
            BackendSpec::Historical {} => return Err("agent_message_backend_unavailable".into()),
        };
        Ok(Some(preference))
    }

    pub(super) async fn prepare_configuration<F>(
        &self,
        mut record: Record,
        ordered: Arc<runs::Ordered>,
        guard: Option<SessionQuiescenceGuard>,
        update: F,
    ) -> Result<NativeMutation<MetadataResult>, String>
    where
        F: FnOnce(&mut StoredSessionConfiguration) -> Result<(), StoreError>
            + std::marker::Send
            + 'static,
    {
        let writer = match &guard {
            Some(guard) => guard.data_writer().clone(),
            None => self
                .store
                .data_writer()
                .map_err(|error| error.to_string())?,
        };
        let prepared = self
            .store
            .prepare_session_metadata(
                &record.metadata.id,
                record.metadata.revision,
                update,
                &writer,
                ConfigurationChange {
                    ordered,
                    guard,
                    root: self
                        .store
                        .owned_root()
                        .map_err(|_| "agent_root_unavailable")?,
                },
            )
            .await;
        let (preview, change) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => return metadata_change_error(error),
        };
        let configuration = serde_json::to_value(&preview.configuration)
            .map_err(|error| format!("agent_session_configuration_invalid: {error}"))?;
        record.metadata = preview.map_configuration(|_| configuration);
        Ok(NativeMutation::Commit {
            value: MetadataResult::Committed {
                session: Box::new(crate::service::summary(self, record)?),
            },
            change,
        })
    }
}

struct ConfigurationChange {
    root: Arc<maka_event_log::root::RootOwner>,
    ordered: Arc<runs::Ordered>,
    guard: Option<SessionQuiescenceGuard>,
}
impl Statement for ConfigurationChange {
    type Value = Arc<maka_event_log::root::RootOwner>;
    type Output = ();
    fn retain(&self) -> Vec<Arc<dyn std::marker::Send + Sync>> {
        vec![self.ordered.clone()]
    }
    fn execute(
        &self,
        connection: &rusqlite::Connection,
    ) -> Result<Prepared<Self::Value>, StoreError> {
        if let Some(guard) = &self.guard {
            guard.validate(connection)?;
        }
        Ok(Prepared {
            value: self.root.clone(),
            changed: false,
            notification: Notification::NONE,
        })
    }
    fn committed(root: Self::Value) {
        root.capability_source_changed();
    }
    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}
fn metadata_rejected(reason: Rejection) -> NativeMutation<MetadataResult> {
    NativeMutation::Returned(MetadataResult::Rejected { reason })
}
fn metadata_change_error(error: StoreError) -> Result<NativeMutation<MetadataResult>, String> {
    Ok(match error {
        StoreError::SessionRevisionConflict { expected, actual } => {
            NativeMutation::Returned(MetadataResult::RevisionConflict { expected, actual })
        }
        StoreError::SessionBusy => metadata_rejected(Rejection::Busy),
        StoreError::SessionNotFound | StoreError::SessionRetired => {
            metadata_rejected(Rejection::SessionUnavailable)
        }
        error => return Err(format!("agent_metadata_prepare_failed: {error}")),
    })
}
