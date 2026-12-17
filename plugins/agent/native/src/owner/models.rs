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
use crate::executor::CatalogRead;
use maka_agent_api::contract::{
    ModelChoice, ModelRead, ModelResult, ModelsCursor, ModelsPage, ModelsRead,
};
use maka_agent_facts::executor::{BackendPreference, Effort, Selection, Settings};
use maka_agent_ports::executor::Error as ExecutorError;

impl Owner {
    pub(super) async fn native_choices(&self) -> Result<Vec<ModelChoice>, String> {
        let snapshot = self
            .catalog
            .snapshot
            .read()
            .await
            .as_ref()
            .map_err(|_| "agent_configuration_unavailable")?
            .clone();
        let catalog = self
            .configuration
            .catalog()
            .await
            .map_err(|_| "agent_configuration_unavailable")?;
        let mut choices = Vec::new();
        for row in catalog.connections.iter().filter(|row| row.enabled) {
            if maka_providers::definition(&row.provider, snapshot.clone()).is_err() {
                continue;
            }
            for id in &row.enabled_model_ids {
                let overrides = row
                    .model_overrides
                    .as_ref()
                    .and_then(|all| all.get(id))
                    .cloned();
                let metadata = match maka_providers::model_metadata(
                    row,
                    id,
                    overrides,
                    snapshot.clone(),
                )
                .await
                {
                    Ok(metadata) => metadata,
                    Err(_) => continue,
                };
                choices.push(ModelChoice {
                    host_root_id: None,
                    host_name: None,
                    aliases: Vec::new(),
                    selection: BackendPreference::Model {
                        host_root_id: None,
                        service_tier: None,
                        connection_id: row.connection_id.clone(),
                        model_id: id.clone(),
                        thinking_level: None,
                    },
                    provider_id: Some(row.provider.name.clone()),
                    source_name: row.name.clone(),
                    service_tiers: metadata.info.service_tiers,
                    label: metadata.info.display_name.unwrap_or_else(|| id.clone()),
                    thinking_levels: metadata.thinking_levels.into_iter().map(level).collect(),
                    default_thinking_level: metadata.default_thinking_level.map(level),
                });
            }
        }
        Ok(choices)
    }
    pub(super) async fn external_choices(
        &self,
        requested_runtime: Option<&str>,
        read: CatalogRead,
        cancellation: &CancellationToken,
    ) -> Result<(Vec<ModelChoice>, bool, bool), ExecutorError> {
        if !self.executors.contains("external") {
            return Ok((Vec::new(), false, false));
        }
        let Some(cwd) = self.external_cwd().await.map_err(ExecutorError::Provider)? else {
            return Ok((Vec::new(), false, false));
        };
        let (runtimes, refreshing, last_failed) = self
            .executors
            .external_catalog(cwd, requested_runtime, read, cancellation.clone())
            .await?;
        let mut choices = Vec::new();
        let mut discovery_failed = last_failed;
        for runtime in &runtimes {
            let runtime_id = runtime
                .get("runtime")
                .and_then(Value::as_str)
                .ok_or_else(|| ExecutorError::Provider("agent_external_catalog_invalid".into()))?;
            if requested_runtime.is_some_and(|requested| requested != runtime_id) {
                continue;
            }
            for field in ["installation", "models"] {
                if let Some(error) = runtime
                    .get(field)
                    .filter(|value| value.get("kind").and_then(Value::as_str) == Some("error"))
                {
                    discovery_failed = true;
                    tracing::warn!(
                        runtime = runtime_id,
                        stage = field,
                        detail = error.get("detail").and_then(serde_json::Value::as_str),
                        "External agent model discovery failed"
                    );
                }
            }
            if runtime.get("installation").is_some_and(|installation| {
                !matches!(
                    installation.get("kind").and_then(Value::as_str),
                    Some("not_found" | "error" | "unsupported")
                )
            }) && runtime
                .pointer("/authentication/kind")
                .and_then(Value::as_str)
                != Some("unauthenticated")
            {
                let (source_name, label) = if let Ok(native) =
                    runtime_id.parse::<maka_agent_api::executor::NativeRuntime>()
                {
                    (
                        format!("Native CLI · {}", native.name()),
                        format!("{} · native default", native.name()),
                    )
                } else {
                    let name = runtime
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(runtime_id);
                    (format!("ACP · {name}"), format!("{name} · default"))
                };
                choices.push(ModelChoice {
                    host_root_id: None,
                    host_name: None,
                    provider_id: None,
                    service_tiers: Vec::new(),
                    selection: external_selection(runtime_id, None, None),
                    aliases: Vec::new(),
                    source_name,
                    label,
                    thinking_levels: vec![],
                    default_thinking_level: None,
                });
            }
            if runtime.pointer("/models/kind").and_then(Value::as_str) != Some("ok") {
                continue;
            }
            let models = runtime
                .pointer("/models/models")
                .and_then(Value::as_array)
                .ok_or_else(|| ExecutorError::Provider("agent_external_catalog_invalid".into()))?;
            for model in models {
                let id = model.get("id").and_then(Value::as_str).ok_or_else(|| {
                    ExecutorError::Provider("agent_external_catalog_invalid".into())
                })?;
                let levels: Vec<String> = model
                    .get("effortLevels")
                    .cloned()
                    .map(serde_json::from_value)
                    .transpose()
                    .map_err(|error| {
                        ExecutorError::Provider(format!("agent_external_catalog_invalid: {error}"))
                    })?
                    .unwrap_or_default();
                choices.push(ModelChoice {
                    host_root_id: None,
                    host_name: None,
                    provider_id: None,
                    service_tiers: Vec::new(),
                    selection: external_selection(runtime_id, Some(id), None),
                    aliases: model
                        .get("aliases")
                        .map(|aliases| {
                            #[derive(serde::Deserialize)]
                            struct Alias {
                                id: String,
                                effort: Effort,
                            }
                            serde_json::from_value::<Vec<Alias>>(aliases.clone()).map(|aliases| {
                                aliases
                                    .into_iter()
                                    .map(|alias| {
                                        external_selection(
                                            runtime_id,
                                            Some(&alias.id),
                                            Some(alias.effort),
                                        )
                                    })
                                    .collect()
                            })
                        })
                        .transpose()
                        .map_err(|_| {
                            ExecutorError::Provider("agent_external_catalog_invalid".into())
                        })?
                        .unwrap_or_default(),
                    source_name: if runtime_id
                        .parse::<maka_agent_api::executor::NativeRuntime>()
                        .is_ok()
                    {
                        format!("Native CLI · {runtime_id}")
                    } else {
                        let name = runtime
                            .get("name")
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or(runtime_id);
                        format!("ACP · {name}")
                    },
                    label: model
                        .get("displayName")
                        .and_then(Value::as_str)
                        .unwrap_or(id)
                        .into(),
                    thinking_levels: levels,
                    default_thinking_level: model
                        .get("defaultEffort")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                });
            }
        }
        Ok((choices, refreshing, discovery_failed))
    }
    pub(super) async fn external_cwd(&self) -> Result<Option<String>, String> {
        let excluded = self.private_exclusions()?;
        let DirectoryPage::Roots { roots } =
            workspace::browse(Directories::Roots, self.home.as_deref(), excluded).await?
        else {
            unreachable!("roots query")
        };
        Ok(roots.into_iter().next().map(|root| root.path))
    }
    pub async fn models(
        &self,
        input: ModelsRead,
        cancellation: &CancellationToken,
    ) -> Result<ModelsPage, String> {
        if cancellation.is_cancelled() {
            return Err(ExecutorError::Cancelled.to_string());
        }
        let refresh = matches!(input, ModelsRead::Start { .. });
        let (query, offset, expected) = match input {
            ModelsRead::Start { query } => (query, 0, None),
            ModelsRead::Continue { revision, cursor } => {
                (cursor.query, cursor.offset, Some(revision))
            }
        };
        if query.chars().any(char::is_control) {
            return Err("agent_model_query_invalid".into());
        }
        let mut choices = self.native_choices().await?;
        let mut refreshing = false;
        match self
            .external_choices(
                None,
                if refresh {
                    CatalogRead::Refresh
                } else {
                    CatalogRead::Snapshot
                },
                cancellation,
            )
            .await
        {
            Ok((external, pending, _)) => {
                choices.extend(external);
                refreshing = pending;
            }
            Err(error @ (ExecutorError::Cancelled | ExecutorError::Retired)) => {
                return Err(error.to_string());
            }
            Err(error) => {
                tracing::warn!(%error, "External model discovery unavailable; retaining native choices")
            }
        }
        choices.extend(self.remote_choices(refresh, cancellation).await);
        let revision = hex::encode(Sha256::digest(
            serde_json::to_vec(&choices).map_err(|e| e.to_string())?,
        ));
        if expected
            .as_ref()
            .is_some_and(|expected| *expected != revision)
        {
            return Ok(ModelsPage::Changed);
        }
        let terms: Vec<_> = query.split_whitespace().map(str::to_lowercase).collect();
        choices.retain(|choice| {
            let haystack = format!(
                "{} {} {} {}",
                choice.host_name.as_deref().unwrap_or(""),
                choice.source_name,
                choice.label,
                serde_json::to_string(&choice.selection).expect("model identity")
            )
            .to_lowercase();
            terms.iter().all(|term| haystack.contains(term))
        });
        let offset = usize::try_from(offset).map_err(|_| "agent_model_cursor_invalid")?;
        if offset > choices.len() {
            return Err("agent_model_cursor_invalid".into());
        }
        let complete = choices.len().saturating_sub(offset) <= 16;
        let choices = choices.into_iter().skip(offset).take(16).collect();
        Ok(ModelsPage::Ready {
            revision,
            choices,
            refreshing,
            complete,
            next: (!complete).then_some(ModelsCursor {
                query,
                offset: (offset + 16) as u64,
            }),
        })
    }
    pub async fn model(
        &self,
        input: ModelRead,
        cancellation: &CancellationToken,
    ) -> Result<ModelResult, String> {
        if cancellation.is_cancelled() {
            return Err(ExecutorError::Cancelled.to_string());
        }
        let find_match = |choices: Vec<ModelChoice>| {
            choices.into_iter().find(|choice| {
                same_model(&choice.selection, &input.backend)
                    || choice
                        .aliases
                        .iter()
                        .any(|alias| same_model(alias, &input.backend))
            })
        };
        if let Some(host_root_id) = input.backend.host_root_id() {
            let Some(router) = self.remote_inference.router() else {
                return Ok(ModelResult::Unavailable {
                    message: "Remote host routing is unavailable".into(),
                    temporary: true,
                });
            };
            let peer = router
                .peers()
                .into_iter()
                .find(|p| p.root_id == host_root_id);
            let host_name = peer
                .as_ref()
                .map(|p| p.name.clone())
                .unwrap_or_else(|| host_root_id.chars().take(8).collect());
            if peer.as_ref().is_none_or(|p| !p.online) {
                return Ok(ModelResult::Unavailable {
                    message: format!("Remote host '{host_name}' is offline"),
                    temporary: true,
                });
            }
            if let Some(cached) = self.remote_inference.cached_catalog_fresh(host_root_id) {
                let all: Vec<ModelChoice> =
                    cached.native.into_iter().chain(cached.external).collect();
                if let Some(choice) = find_match(all) {
                    return Ok(ModelResult::Ready {
                        choice: Box::new(choice),
                    });
                }
            }
            let fetched = tokio::time::timeout(
                Duration::from_secs(4),
                crate::remote_inference::model::fetch_peer_catalog(
                    &router,
                    host_root_id,
                    &host_name,
                    true,
                ),
            )
            .await;
            return match fetched {
                Ok(Ok(catalog)) => {
                    self.remote_inference
                        .store_catalog(host_root_id.to_owned(), catalog.clone());
                    let all: Vec<ModelChoice> =
                        catalog.native.into_iter().chain(catalog.external).collect();
                    match find_match(all) {
                        Some(choice) => Ok(ModelResult::Ready {
                            choice: Box::new(choice),
                        }),
                        None => Ok(ModelResult::Unavailable {
                            message: format!(
                                "Selected model is no longer shared by remote host '{host_name}'"
                            ),
                            temporary: false,
                        }),
                    }
                }
                Ok(Err(error)) => Ok(ModelResult::Unavailable {
                    message: format!("Remote host '{host_name}' is unavailable: {error}"),
                    temporary: true,
                }),
                Err(_) => Ok(ModelResult::Unavailable {
                    message: format!("Remote host '{host_name}' timed out"),
                    temporary: true,
                }),
            };
        }
        let (matched, discovery_failed) = match &input.backend {
            BackendPreference::Model { .. } => (find_match(self.native_choices().await?), false),
            BackendPreference::Executor { selection } if selection.executor == "external" => {
                match selection.settings.runtime.as_deref() {
                    Some(runtime) => {
                        let (choices, refreshing, failed) = self
                            .external_choices(Some(runtime), CatalogRead::Refresh, cancellation)
                            .await
                            .map_err(|error| {
                                if !matches!(error, ExecutorError::Cancelled | ExecutorError::Retired) {
                                    tracing::warn!(runtime, %error, "External model validation failed");
                                }
                                error.to_string()
                            })?;
                        if let Some(choice) = find_match(choices) {
                            (Some(choice), false)
                        } else if refreshing {
                            let (choices, _, failed) = self
                                .external_choices(Some(runtime), CatalogRead::Resolve, cancellation)
                                .await
                                .map_err(|error| {
                                    if !matches!(error, ExecutorError::Cancelled | ExecutorError::Retired) {
                                        tracing::warn!(runtime, %error, "External model validation failed");
                                    }
                                    error.to_string()
                                })?;
                            (find_match(choices), failed)
                        } else {
                            (None, failed)
                        }
                    }
                    None => (None, false),
                }
            }
            BackendPreference::Executor { .. } => (None, false),
        };
        match matched {
            Some(choice) => Ok(ModelResult::Ready {
                choice: Box::new(choice),
            }),
            None if discovery_failed => Err("External agent model discovery failed".into()),
            None => Ok(ModelResult::Unavailable {
                message: "Selected execution source or model is unavailable".into(),
                temporary: false,
            }),
        }
    }

    async fn remote_choices(
        &self,
        refresh: bool,
        cancellation: &CancellationToken,
    ) -> Vec<ModelChoice> {
        let Some(router) = self.remote_inference.router() else {
            return Vec::new();
        };
        let peers = router.peers();
        if peers.is_empty() {
            return Vec::new();
        }
        if refresh {
            let futs = peers.iter().filter(|p| p.online).map(|peer| {
                let router = router.clone();
                let root_id = peer.root_id.clone();
                let name = peer.name.clone();
                let cancel = cancellation.clone();
                async move {
                    let res = tokio::select! {
                        biased;
                        () = cancel.cancelled() => return None,
                        res = tokio::time::timeout(
                            Duration::from_secs(3),
                            crate::remote_inference::model::fetch_peer_catalog(&router, &root_id, &name, true),
                        ) => res,
                    };
                    match res {
                        Ok(Ok(catalog)) => Some((root_id, catalog)),
                        Ok(Err(error)) => {
                            tracing::debug!(%root_id, %error, "Skipping peer model catalog");
                            None
                        }
                        Err(_) => {
                            tracing::debug!(%root_id, "Peer model catalog fetch timed out");
                            None
                        }
                    }
                }
            });
            for (root_id, catalog) in futures_util::future::join_all(futs)
                .await
                .into_iter()
                .flatten()
            {
                self.remote_inference.store_catalog(root_id, catalog);
            }
        }
        let cached = self.remote_inference.all_cached_catalogs();
        let mut out = Vec::new();
        for peer in &peers {
            if !peer.online {
                continue;
            }
            if let Some(entry) = cached.get(&peer.root_id) {
                out.extend(entry.native.iter().cloned());
                out.extend(entry.external.iter().cloned());
            }
        }
        out
    }
}
fn external_selection(
    runtime: &str,
    model: Option<&str>,
    level: Option<Effort>,
) -> BackendPreference {
    BackendPreference::Executor {
        selection: Selection {
            host_root_id: None,
            executor: "external".into(),
            settings: Settings {
                runtime: Some(runtime.into()),
                model: model.map(str::to_owned),
                thinking_level: level,
            },
        },
    }
}

fn level(level: maka_agent_facts::execution::ThinkingLevel) -> String {
    serde_json::to_value(level)
        .expect("thinking level")
        .as_str()
        .expect("thinking level string")
        .into()
}
pub(super) fn same_model(a: &BackendPreference, b: &BackendPreference) -> bool {
    match (a, b) {
        (
            BackendPreference::Model {
                host_root_id: ah,
                connection_id: a,
                model_id: am,
                ..
            },
            BackendPreference::Model {
                host_root_id: bh,
                connection_id: b,
                model_id: bm,
                ..
            },
        ) => ah == bh && a == b && am == bm,
        (
            BackendPreference::Executor { selection: a },
            BackendPreference::Executor { selection: b },
        ) => {
            a.host_root_id == b.host_root_id
                && a.executor == b.executor
                && a.settings.runtime == b.settings.runtime
                && a.settings.model == b.settings.model
        }
        _ => false,
    }
}
