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
use crate::remote_inference::protocol::Discovery;
use maka_agent_api::contract::{ModelChoice, ModelResult, ModelsCursor, ModelsPage, ModelsRead};
use maka_agent_facts::executor::{BackendPreference, Effort, Selection, Settings};
use maka_agent_ports::executor::Error as ExecutorError;

impl Owner {
    pub(crate) async fn native_choices(&self) -> Result<Vec<ModelChoice>, String> {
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
    pub(crate) async fn external_choices(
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
                    source_name: if let Ok(native) =
                        runtime_id.parse::<maka_agent_api::executor::NativeRuntime>()
                    {
                        format!("Native CLI · {}", native.name())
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
        let (query, limit, continuation, read) = match input {
            ModelsRead::Start { query, limit } => (query, limit, None, CatalogRead::Refresh),
            ModelsRead::Continue { revision, cursor } => (
                cursor.query,
                cursor.limit,
                Some((revision, cursor.offset)),
                CatalogRead::Snapshot,
            ),
        };
        self.models_page(query, limit, continuation, read, cancellation)
            .await
    }

    pub(crate) async fn models_page(
        &self,
        query: String,
        limit: Option<u32>,
        continuation: Option<(String, u64)>,
        read: CatalogRead,
        cancellation: &CancellationToken,
    ) -> Result<ModelsPage, String> {
        const DEFAULT_MODEL_PAGE_LIMIT: usize = 16;
        const MAX_MODEL_PAGE_LIMIT: usize = 2048;
        if cancellation.is_cancelled() {
            return Err(ExecutorError::Cancelled.to_string());
        }
        if query.chars().any(char::is_control) {
            return Err("agent_model_query_invalid".into());
        }
        let page_size = limit
            .map(|value| (value as usize).clamp(1, MAX_MODEL_PAGE_LIMIT))
            .unwrap_or(DEFAULT_MODEL_PAGE_LIMIT);
        let mut choices = self.native_choices().await?;
        let mut refreshing = false;
        match self.external_choices(None, read, cancellation).await {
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
        let (remote, pending) = self.remote_choices(read == CatalogRead::Refresh);
        choices.extend(remote);
        refreshing |= pending;
        let revision = hex::encode(Sha256::digest(
            serde_json::to_vec(&choices).map_err(|e| e.to_string())?,
        ));
        let offset = match continuation {
            Some((expected, _)) if expected != revision => return Ok(ModelsPage::Changed),
            Some((_, offset)) => offset,
            None => 0,
        };
        let terms: Vec<_> = query.split_whitespace().map(str::to_lowercase).collect();
        choices.retain(|choice| {
            if terms.is_empty() {
                return true;
            }
            let [source, model, detail] = match &choice.selection {
                BackendPreference::Model {
                    connection_id,
                    model_id,
                    service_tier,
                    ..
                } => [
                    connection_id.as_str(),
                    model_id.as_str(),
                    service_tier.as_deref().unwrap_or_default(),
                ],
                BackendPreference::Executor { selection } => [
                    selection.executor.as_str(),
                    selection.settings.model.as_deref().unwrap_or_default(),
                    selection.settings.runtime.as_deref().unwrap_or_default(),
                ],
            };
            let haystack = [
                choice.host_name.as_deref().unwrap_or_default(),
                &choice.source_name,
                &choice.label,
                choice.selection.host_root_id().unwrap_or_default(),
                source,
                model,
                detail,
            ]
            .join(" ")
            .to_lowercase();
            terms.iter().all(|term| haystack.contains(term))
        });
        let offset = usize::try_from(offset).map_err(|_| "agent_model_cursor_invalid")?;
        if offset > choices.len() {
            return Err("agent_model_cursor_invalid".into());
        }
        let complete = choices.len().saturating_sub(offset) <= page_size;
        let choices = choices.into_iter().skip(offset).take(page_size).collect();
        Ok(ModelsPage::Ready {
            revision,
            choices,
            refreshing,
            complete,
            next: (!complete).then_some(ModelsCursor {
                query,
                offset: (offset + page_size) as u64,
                limit,
            }),
        })
    }
    pub async fn model(
        &self,
        backend: &BackendPreference,
        cancellation: &CancellationToken,
    ) -> Result<ModelResult, String> {
        if cancellation.is_cancelled() {
            return Err(ExecutorError::Cancelled.to_string());
        }
        let matches = |choice: &ModelChoice| {
            same_model(&choice.selection, backend)
                || choice
                    .aliases
                    .iter()
                    .any(|alias| same_model(alias, backend))
        };
        if let Some(root_id) = backend.host_root_id() {
            let Some(peer) = self
                .remote_inference
                .peers()
                .into_iter()
                .find(|p| p.online && p.root_id == root_id)
            else {
                return Ok(ModelResult::Unavailable {
                    message: format!(
                        "Remote host '{}' is offline",
                        root_id.chars().take(8).collect::<String>()
                    ),
                    temporary: true,
                });
            };
            let mut catalog = self
                .remote_inference
                .catalog(self, &peer, true)
                .expect("online peer");
            let name = &peer.name;
            let external = matches!(backend, BackendPreference::Executor { .. });
            let resolve = catalog.wait_for(|snapshot| {
                snapshot.as_ref().is_some_and(|page| {
                    !external
                        || page.discovery != Discovery::Refreshing
                        || page.choices.iter().any(matches)
                })
            });
            let reason = tokio::select! {
                () = cancellation.cancelled() => return Err(ExecutorError::Cancelled.to_string()),
                result = tokio::time::timeout(Duration::from_secs(4), resolve) => match result {
                    Ok(Ok(snapshot)) => {
                        let page = snapshot.as_ref().expect("resolved catalog");
                        if let Some(choice) = page.choices.iter().find(|c| matches(c)) {
                            return Ok(ModelResult::Ready { choice: Box::new(choice.clone()) });
                        }
                        if !external || page.discovery == Discovery::Ready {
                            return Ok(ModelResult::Unavailable {
                                message: format!("Selected model is no longer shared by remote host '{name}'"),
                                temporary: false,
                            });
                        }
                        "external agent discovery failed"
                    }
                    Ok(Err(_)) => "catalog unavailable",
                    Err(_) => "timed out",
                }
            };
            return Ok(ModelResult::Unavailable {
                message: format!("Remote host '{name}': {reason}"),
                temporary: true,
            });
        }
        let find_match = |choices: Vec<ModelChoice>| choices.into_iter().find(matches);
        let (matched, discovery_failed) = match backend {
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

    fn remote_choices(&self, refresh: bool) -> (Vec<ModelChoice>, bool) {
        let mut refreshing = false;
        let peers: Vec<_> = self
            .remote_inference
            .peers()
            .into_iter()
            .filter(|p| p.online)
            .collect();
        let mut pages = Vec::with_capacity(peers.len());
        for peer in &peers {
            if let Some(rx) = self.remote_inference.catalog(self, peer, refresh) {
                if let Some(page) = rx.borrow().as_ref() {
                    refreshing |= page.discovery == Discovery::Refreshing;
                    pages.push((peer.clone(), page.choices.clone()));
                } else {
                    refreshing = true;
                }
            }
        }
        (merge_remote_peer_choices(pages), refreshing)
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

fn remote_choice_dedup_key(selection: &BackendPreference) -> Option<String> {
    match selection {
        BackendPreference::Model {
            connection_id,
            model_id,
            service_tier,
            ..
        } => Some(format!(
            "m:{connection_id}:{model_id}:{}",
            service_tier.as_deref().unwrap_or("")
        )),
        BackendPreference::Executor { selection } => Some(format!(
            "e:{}:{}:{}",
            selection.executor,
            selection.settings.runtime.as_deref().unwrap_or(""),
            selection.settings.model.as_deref().unwrap_or("")
        )),
    }
}

fn merge_remote_peer_choices(
    peer_choices: Vec<(
        maka_host_runtime::application::PeerRootSummary,
        Vec<ModelChoice>,
    )>,
) -> Vec<ModelChoice> {
    let mut choices = Vec::new();
    let mut directory_seen = std::collections::BTreeSet::<(String, String)>::new();
    let mut share_pages = Vec::new();
    for (peer, page) in peer_choices {
        if peer.underlying_root_id.is_some() {
            share_pages.push((peer, page));
            continue;
        }
        for choice in page {
            if let Some(key) = remote_choice_dedup_key(&choice.selection) {
                directory_seen.insert((peer.root_id.clone(), key));
            }
            choices.push(choice);
        }
    }
    for (peer, page) in share_pages {
        let underlying = peer.underlying_root_id.as_deref().unwrap_or("");
        for choice in page {
            if let Some(key) = remote_choice_dedup_key(&choice.selection)
                && directory_seen.contains(&(underlying.to_owned(), key))
            {
                continue;
            }
            choices.push(choice);
        }
    }
    choices
}

#[cfg(test)]
mod model_share_router_tests {
    use super::*;
    use crate::remote_inference::InferenceRouter;
    use futures_util::future::BoxFuture;
    use maka_host_runtime::application::{
        Attachments, PeerRootSummary, RootCallError, RootRouter, RootStream,
    };
    use serde_json::Value;
    use std::sync::Arc;
    use uuid::Uuid;

    struct StaticRouter(Vec<PeerRootSummary>);
    impl RootRouter for StaticRouter {
        fn peers(&self) -> Vec<PeerRootSummary> {
            self.0.clone()
        }
        fn call<'a>(
            &'a self,
            _root: &'a str,
            _endpoint: &'a str,
            _method: &'a str,
            _input: Value,
            _attachments: Attachments,
            _mutation: Option<Uuid>,
        ) -> BoxFuture<'a, Result<Value, RootCallError>> {
            Box::pin(async { Ok(Value::Null) })
        }
        fn open_stream<'a>(
            &'a self,
            _root: &'a str,
            _channel: &'a str,
        ) -> BoxFuture<'a, Result<RootStream, RootCallError>> {
            Box::pin(async { Err(RootCallError::Unavailable("stub".into())) })
        }
    }

    fn model_choice(host_root_id: &str, connection_id: &str, model_id: &str) -> ModelChoice {
        ModelChoice {
            host_root_id: Some(host_root_id.into()),
            host_name: Some("Host".into()),
            provider_id: Some("test".into()),
            service_tiers: Vec::new(),
            aliases: Vec::new(),
            source_name: format!("{host_root_id}:{connection_id}"),
            label: model_id.into(),
            thinking_levels: Vec::new(),
            default_thinking_level: None,
            selection: BackendPreference::Model {
                host_root_id: Some(host_root_id.into()),
                connection_id: connection_id.into(),
                model_id: model_id.into(),
                thinking_level: None,
                service_tier: None,
            },
        }
    }

    #[tokio::test]
    async fn inference_router_isolates_base_root_router_and_deduplicates_picker_choices() {
        let dir_root = "provider-root-1";
        let share_route = "share:src-1";
        let base: Arc<dyn RootRouter> = Arc::new(StaticRouter(vec![PeerRootSummary {
            root_id: dir_root.into(),
            name: "ProviderDir".into(),
            online: true,
            underlying_root_id: None,
        }]));
        let shares: Arc<dyn RootRouter> = Arc::new(StaticRouter(vec![PeerRootSummary {
            root_id: share_route.into(),
            name: "ProviderShare".into(),
            online: true,
            underlying_root_id: Some(dir_root.into()),
        }]));

        // Base RootRouter (SessionList / cross-root RPCs) never exposes share:* sources.
        assert_eq!(base.peers().len(), 1);
        assert!(
            base.peers()
                .iter()
                .all(|p| !p.root_id.starts_with("share:"))
        );

        let combined = InferenceRouter::combine(Some(base), Some(shares)).unwrap();
        let peers = combined.peers();
        assert_eq!(peers.len(), 2);
        assert!(peers.iter().any(|p| p.root_id == dir_root));
        assert!(peers.iter().any(|p| p.root_id == share_route));

        // Cross-root RPC against share:* is rejected even on InferenceRouter.
        let err = combined
            .call(
                share_route,
                "agent",
                "sessions",
                Value::Null,
                Attachments::new(),
                None,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, RootCallError::Rejected(_)));

        // Picker deduplication collapses overlapping (underlying_root_id, connection, model)
        // while keeping unshared directory models AND extra share-only models.
        let merged = merge_remote_peer_choices(vec![
            (
                peers[0].clone(),
                vec![
                    model_choice(dir_root, "conn-a", "gpt-shared"),
                    model_choice(dir_root, "conn-a", "gpt-dir-only"),
                ],
            ),
            (
                peers[1].clone(),
                vec![
                    model_choice(share_route, "conn-a", "gpt-shared"),
                    model_choice(share_route, "conn-b", "gpt-share-only"),
                ],
            ),
        ]);
        let ids: Vec<String> = merged
            .iter()
            .map(|c| format!("{}:{}", c.source_name, c.label))
            .collect();
        assert_eq!(
            ids,
            vec![
                "provider-root-1:conn-a:gpt-shared",
                "provider-root-1:conn-a:gpt-dir-only",
                "share:src-1:conn-b:gpt-share-only",
            ]
        );
    }
}
