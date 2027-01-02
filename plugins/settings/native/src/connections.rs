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

use crate::contract::*;
use crate::usage_cache::{FlightOutcome, UsageLimitsCache, UsageLimitsKey};
use maka_agent_facts::configuration::*;
use maka_agent_facts::provider::Identity;
use maka_agent_ports::provider::{self, Definition};
use maka_config::{ConfigurationStore, UsageFingerprint};
use maka_plugin_core::scope::Scope;
use maka_providers::catalog::Snapshot;
use serde::Serialize;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const USAGE_LIMITS_TTL: Duration = Duration::from_secs(300);
const MAX_RETRY_AFTER_TTL: Duration = Duration::from_secs(3600);
const USAGE_LIMITS_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

pub(crate) fn encode(value: impl Serialize) -> Result<Value, String> {
    let value = serde_json::to_value(value).map_err(|_| "settings_output_invalid")?;
    Ok(value)
}
pub(crate) fn definition(
    identity: &Identity,
    snapshot: Arc<Snapshot>,
) -> Result<Definition, String> {
    maka_providers::definition(identity, snapshot)
        .map_err(|_| "settings_provider_unavailable".into())
}

pub(crate) async fn page(
    store: &ConfigurationStore,
    input: Value,
    snapshot: Arc<Snapshot>,
) -> Result<Value, String> {
    let input: ConnectionsRead =
        serde_json::from_value(input).map_err(|_| "settings_input_invalid")?;
    let catalog = store
        .connection_summaries()
        .await
        .map_err(|_| "settings_store_unavailable")?;
    let offset = match input {
        ConnectionsRead::Start => 0,
        ConnectionsRead::Continue { revision, offset } => {
            if revision != catalog.revision {
                return encode(ConnectionsPage::Changed {
                    revision: catalog.revision,
                });
            }
            if offset >= catalog.connections.len() {
                return Err("settings_cursor_invalid".into());
            }
            offset
        }
    };
    let end = (offset + 16).min(catalog.connections.len());
    let connections = catalog.connections[offset..end]
        .iter()
        .map(|row| {
            let provider = definition(&row.provider, snapshot.clone()).ok();
            ConnectionSummary {
                editable: provider.is_some(),
                basis: row.basis.clone(),
                slug: row.slug.clone(),
                name: row.name.clone(),
                provider: row.provider.clone(),
                enabled: row.enabled,
                enabled_model_count: row.enabled_model_count,
                usage_limits: provider
                    .as_ref()
                    .is_some_and(|provider| provider.descriptor().usage_authentication.is_some()),
                discovery: provider
                    .as_ref()
                    .is_none_or(|provider| provider.descriptor().discovery),
            }
        })
        .collect();
    encode(ConnectionsPage::Ready {
        revision: catalog.revision,
        default_target: catalog.default_target,
        connections,
        next: (end < catalog.connections.len()).then_some(end),
    })
}

pub(crate) async fn dictation_connections(store: &ConfigurationStore) -> Result<Value, String> {
    crate::dictation::dictation_connections(store).await
}

pub(crate) async fn dictation_status(
    store: &ConfigurationStore,
    voice_assets: &crate::dictation::voice_assets_service::VoiceAssetsCoordinator,
    input: Value,
) -> Result<Value, String> {
    let _: crate::preferences::Read =
        serde_json::from_value(input).map_err(|_| "settings_input_invalid")?;
    crate::dictation::dictation_status_with_assets_json(store, Some(voice_assets)).await
}

pub(crate) async fn transcribe(
    store: &ConfigurationStore,
    voice_assets: &crate::dictation::voice_assets_service::VoiceAssetsCoordinator,
    input: DictationInput,
    cancellation: CancellationToken,
) -> Result<Value, String> {
    crate::dictation::transcribe_with_assets(store, Some(voice_assets), input, cancellation).await
}

pub(crate) async fn voice_assets_status(
    store: &ConfigurationStore,
    voice_assets: &crate::dictation::voice_assets_service::VoiceAssetsCoordinator,
    input: Value,
) -> Result<Value, String> {
    let read: VoiceAssetsStatusInput =
        serde_json::from_value(input).map_err(|_| "settings_input_invalid")?;
    let runtime_policy = store
        .runtime_policy()
        .await
        .map_err(|_| "settings_store_unavailable".to_string())?;
    let active_model_id = match runtime_policy.policy.dictation.target {
        Some(maka_agent_facts::configuration::policy::DictationTarget::LocalNative {
            model_id,
        }) => model_id,
        _ => None,
    };
    let mut status = voice_assets
        .status_for_model(active_model_id, read.verify)
        .await?;
    // Pure read: never mutate ConfigurationStore during voiceAssetsStatus queries.
    status.builtin_local_connection_id = find_builtin_local_connection_id(store).await;
    encode(status)
}

pub(crate) async fn voice_asset_install(
    store: &ConfigurationStore,
    voice_assets: &crate::dictation::voice_assets_service::VoiceAssetsCoordinator,
    input: Value,
    cancellation: CancellationToken,
) -> Result<Value, String> {
    let req: VoiceAssetActionInput =
        serde_json::from_value(input).map_err(|_| "settings_input_invalid")?;
    let network = store
        .network_configuration()
        .await
        .map_err(|_| "settings_store_unavailable".to_string())?;
    let network_policy =
        maka_network::Policy::from_host_settings(&network.proxy, network.password.as_deref())
            .await
            .map_err(|error| match error {
                maka_network::Error::ProxyDiscovery(_) => {
                    "System proxy discovery failed".to_string()
                }
                _ => "Invalid network configuration".to_string(),
            })?;
    let result = voice_assets
        .install(&req.asset_id, network_policy, cancellation)
        .await?;
    if voice_assets.is_llm_asset(&req.asset_id)
        && let Err(error) = sync_builtin_local_connection(store, voice_assets).await
    {
        tracing::warn!(%error, asset_id = %req.asset_id, "Failed to sync Built-in Local connection after install");
        return Err(error);
    }
    encode(result)
}

pub(crate) async fn voice_asset_remove(
    store: &ConfigurationStore,
    voice_assets: &crate::dictation::voice_assets_service::VoiceAssetsCoordinator,
    input: Value,
) -> Result<Value, String> {
    let req: VoiceAssetActionInput =
        serde_json::from_value(input).map_err(|_| "settings_input_invalid")?;
    let result = voice_assets.remove(&req.asset_id).await?;
    if voice_assets.is_llm_asset(&req.asset_id)
        && let Err(error) = sync_builtin_local_connection(store, voice_assets).await
    {
        tracing::warn!(%error, asset_id = %req.asset_id, "Failed to sync Built-in Local connection after removal");
        return Err(error);
    }
    encode(result)
}

/// Pure read helper returning the existing managed `Built-in Local` connection ID, if any.
pub(crate) async fn find_builtin_local_connection_id(store: &ConfigurationStore) -> Option<String> {
    match store.catalog().await {
        Ok(catalog) => catalog
            .connections
            .into_iter()
            .find(|row| {
                row.provider.package_id == maka_providers::builtin_local::ID
                    && row.provider.name == maka_providers::builtin_local::NAME
            })
            .map(|row| row.connection_id),
        Err(error) => {
            tracing::warn!(%error, "Failed to read catalog while looking up Built-in Local connection");
            None
        }
    }
}

fn builtin_local_sync_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

/// Synchronize the managed `Built-in Local` connection in `ConfigurationStore` with
/// the set of downloaded local LLM GGUF weights on disk.
///
/// Serializes only the lightweight disk-scan + catalog-sync critical section so
/// concurrent model downloads remain fully parallel while preventing an older
/// install snapshot from overwriting a newer one. Fails closed on transient I/O
/// errors and reports slug collisions explicitly without blind retries.
pub(crate) async fn sync_builtin_local_connection(
    store: &ConfigurationStore,
    voice_assets: &crate::dictation::voice_assets_service::VoiceAssetsCoordinator,
) -> Result<Option<String>, String> {
    let _sync_guard = builtin_local_sync_lock().lock().await;

    // At most one refresh pass if an unrelated external Settings edit advanced the
    // catalog/connection revision while we held the local sync lock.
    for refreshed in [false, true] {
        let installed_ids = voice_assets.installed_llm_model_ids().await?;
        let catalog = store
            .catalog()
            .await
            .map_err(|error| format!("Failed to read settings catalog: {error}"))?;
        let existing = catalog.connections.iter().find(|row| {
            row.provider.package_id == maka_providers::builtin_local::ID
                && row.provider.name == maka_providers::builtin_local::NAME
        });

        match existing {
            Some(row) => {
                let want_enabled = !installed_ids.is_empty();
                if row.enabled == want_enabled && row.enabled_model_ids == installed_ids {
                    return Ok(Some(row.connection_id.clone()));
                }
                match store
                    .update_connection(UpdateCatalogConnectionInput {
                        expected: ConnectionVersionBasis {
                            connection_id: row.connection_id.clone(),
                            revision: row.revision,
                        },
                        changes: ConnectionCatalogEntryUpdate {
                            enabled: Some(want_enabled),
                            enabled_model_ids: Some(installed_ids),
                            ..Default::default()
                        },
                    })
                    .await
                {
                    Ok(CatalogMutationResult::Committed { .. }) => {
                        return Ok(Some(row.connection_id.clone()));
                    }
                    Ok(
                        CatalogMutationResult::ConnectionStale { .. }
                        | CatalogMutationResult::RevisionConflict { .. },
                    ) if !refreshed => {
                        continue;
                    }
                    Ok(other) => {
                        return Err(format!(
                            "Failed to update Built-in Local connection: {other:?}"
                        ));
                    }
                    Err(error) => {
                        return Err(format!(
                            "Failed to persist Built-in Local connection update: {error}"
                        ));
                    }
                }
            }
            None => {
                if installed_ids.is_empty() {
                    return Ok(None);
                }
                // Detect deterministic user slug collision before attempting creation.
                if let Some(conflict) = catalog.connections.iter().find(|row| {
                    row.slug
                        .eq_ignore_ascii_case(maka_providers::builtin_local::CONNECTION_SLUG)
                }) {
                    return Err(format!(
                        "Cannot register Built-in Local connection: slug '{}' is already used by connection '{}'",
                        maka_providers::builtin_local::CONNECTION_SLUG,
                        conflict.name
                    ));
                }
                let draft = ConnectionCatalogEntryDraft {
                    slug: maka_providers::builtin_local::CONNECTION_SLUG.to_owned(),
                    name: maka_providers::builtin_local::CONNECTION_NAME.to_owned(),
                    provider: Identity {
                        scope: Scope::Profile,
                        package_id: maka_providers::builtin_local::ID.to_owned(),
                        entry_id: maka_providers::builtin_local::ID.to_owned(),
                        name: maka_providers::builtin_local::NAME.to_owned(),
                    },
                    configuration: serde_json::json!({
                        "baseUrl": maka_providers::builtin_local::BASE_URL,
                    }),
                    enabled: true,
                    enabled_model_ids: installed_ids,
                    model_overrides: None,
                    request_body_overlay: None,
                };
                match store
                    .create_connection(CreateCatalogConnectionInput {
                        expected_catalog_revision: catalog.revision,
                        connection: draft,
                    })
                    .await
                {
                    Ok(CatalogMutationResult::Committed {
                        connection: Some(basis),
                        ..
                    }) => return Ok(Some(basis.connection_id)),
                    Ok(CatalogMutationResult::ConnectionExists { .. }) => {
                        // Do not blindly retry deterministic slug conflicts; only proceed if
                        // an external caller created the managed Built-in Local connection.
                        if !refreshed && find_builtin_local_connection_id(store).await.is_some() {
                            continue;
                        }
                        return Err(format!(
                            "Cannot register Built-in Local connection: slug '{}' is already occupied by another connection",
                            maka_providers::builtin_local::CONNECTION_SLUG
                        ));
                    }
                    Ok(CatalogMutationResult::RevisionConflict { .. }) if !refreshed => {
                        continue;
                    }
                    Ok(other) => {
                        return Err(format!(
                            "Failed to create Built-in Local connection: {other:?}"
                        ));
                    }
                    Err(error) => {
                        return Err(format!(
                            "Failed to persist Built-in Local connection: {error}"
                        ));
                    }
                }
            }
        }
    }
    Err("Failed to synchronize Built-in Local connection after catalog refresh".to_owned())
}

pub(crate) async fn usage_limits(
    store: &Arc<ConfigurationStore>,
    cache: &Arc<UsageLimitsCache<UsageLimitsKey>>,
    input: Value,
    snapshot: Arc<Snapshot>,
    cancellation: CancellationToken,
) -> Result<Value, String> {
    let expected: ConnectionVersionBasis =
        serde_json::from_value(input).map_err(|_| "settings_input_invalid")?;
    let Some(observation) = store
        .observe_usage(expected)
        .await
        .map_err(|_| "settings_store_unavailable")?
    else {
        return encode(ConnectionUsageLimits::Superseded);
    };
    let provider = definition(&observation.connection.provider, snapshot)?;
    let Some(authentication) = provider.descriptor().usage_authentication else {
        return encode(ConnectionUsageLimits::Unsupported);
    };
    let uses_access_key = authentication != provider::UsageAuthentication::Provider;
    let credential = if uses_access_key {
        let Some(key) = observation
            .access_key()
            .map_err(|_| "settings_store_unavailable")?
        else {
            return encode(ConnectionUsageLimits::UsageCredentialRequired);
        };
        provider::UsageCredential::AccessKey(key)
    } else {
        let Some(credential) = observation
            .provider_credential()
            .map_err(|_| "settings_store_unavailable")?
        else {
            return encode(ConnectionUsageLimits::AuthenticationRequired);
        };
        provider::UsageCredential::Provider {
            credential,
            request_headers: observation
                .request_headers()
                .map_err(|_| "settings_store_unavailable")?,
        }
    };
    let fingerprint = observation.fingerprint(uses_access_key);
    let slot_id = fingerprint.connection_id().to_owned();
    let policy = tokio::select! {
        biased;
        _ = cache.stop().cancelled() => return Err("settings_store_unavailable".into()),
        _ = cancellation.cancelled() => return Err("settings_usage_limits_cancelled".into()),
        result = maka_network::Policy::from_host_settings(
            &observation.network.proxy,
            observation.network.password.as_deref(),
        ) => {
            result.map_err(|_| "settings_network_unavailable".to_owned())?
        }
    };
    let request = provider::UsageLimitsRequest {
        connection: provider::Connection {
            id: observation.connection.connection_id.clone(),
            revision: observation.connection.revision,
            configuration: observation.connection.configuration.clone(),
        },
        credential,
    };
    drop(observation);
    let store = store.clone();
    cache
        .get_or_fetch(
            &slot_id,
            (fingerprint.clone(), policy.clone()),
            cancellation,
            move |stop| async move {
                fetch_usage_limits(
                    store,
                    request,
                    fingerprint,
                    policy,
                    provider,
                    uses_access_key,
                    stop,
                )
                .await
                .unwrap_or_else(FlightOutcome::Error)
            },
        )
        .await
        .map(|value| (*value).clone())
}

async fn fetch_usage_limits(
    store: Arc<ConfigurationStore>,
    request: provider::UsageLimitsRequest,
    fingerprint: UsageFingerprint,
    policy: maka_network::Policy,
    provider: Definition,
    uses_access_key: bool,
    stop: CancellationToken,
) -> Result<FlightOutcome, String> {
    if stop.is_cancelled() {
        return Err("settings_store_unavailable".into());
    }
    let transport =
        maka_model::provider_transport(&policy).map_err(|_| "settings_network_unavailable")?;
    let request_cancel = stop.child_token();
    let _cancel_on_drop = request_cancel.clone().drop_guard();
    let call = provider.usage_limits(
        request,
        provider::Context {
            transport,
            cancellation: request_cancel.clone(),
            interaction: None,
        },
    );
    tokio::pin!(call);
    let result = tokio::select! {
        biased;
        result = &mut call => result,
        _ = tokio::time::sleep(USAGE_LIMITS_REQUEST_TIMEOUT) => {
            request_cancel.cancel();
            let settled = call.await;
            tracing::warn!(
                error = ?settled.err(),
                connection_id = %fingerprint.connection_id(),
                "Provider usage request timed out"
            );
            Err(provider::Error::Transport("usage request timed out".into()))
        }
    };
    if stop.is_cancelled() {
        return Err("settings_store_unavailable".into());
    }
    if !store
        .usage_fingerprint_current(&fingerprint)
        .await
        .map_err(|_| "settings_store_unavailable")?
    {
        return Ok(FlightOutcome::Uncacheable(encode(
            ConnectionUsageLimits::Superseded,
        )?));
    }
    classify_usage_result(result, uses_access_key, fingerprint.connection_id())
}

fn classify_usage_result(
    result: Result<Vec<provider::UsageLimit>, provider::Error>,
    uses_access_key: bool,
    connection_id: &str,
) -> Result<FlightOutcome, String> {
    let (limits, ttl) = match result {
        Ok(limits) => (
            ConnectionUsageLimits::Ready { limits },
            Some(USAGE_LIMITS_TTL),
        ),
        Err(provider::Error::AuthenticationRequired) if uses_access_key => (
            ConnectionUsageLimits::UsageCredentialRequired,
            Some(USAGE_LIMITS_TTL),
        ),
        Err(provider::Error::AuthenticationRequired) => (
            ConnectionUsageLimits::AuthenticationRequired,
            Some(USAGE_LIMITS_TTL),
        ),
        Err(provider::Error::Unavailable) => (ConnectionUsageLimits::Unsupported, None),
        Err(provider::Error::Cancelled) => (ConnectionUsageLimits::Unavailable, None),
        Err(provider::Error::RateLimited { retry_after }) => {
            let ttl = retry_after.map_or(USAGE_LIMITS_TTL, |after| {
                after.clamp(USAGE_LIMITS_TTL, MAX_RETRY_AFTER_TTL)
            });
            tracing::warn!(
                connection_id = %connection_id,
                retry_after_secs = retry_after.map(|d| d.as_secs()),
                "Provider usage limits rate limited"
            );
            (ConnectionUsageLimits::Unavailable, Some(ttl))
        }
        Err(error) => {
            tracing::warn!(%error, connection_id = %connection_id, "Provider usage limits unavailable");
            (ConnectionUsageLimits::Unavailable, Some(USAGE_LIMITS_TTL))
        }
    };
    let value = encode(limits)?;
    Ok(match ttl {
        Some(ttl) => FlightOutcome::Cacheable { value, ttl },
        None => FlightOutcome::Uncacheable(value),
    })
}

pub(crate) async fn detail(store: &ConfigurationStore, input: Value) -> Result<Value, String> {
    let expected: ConnectionRead =
        serde_json::from_value(input).map_err(|_| "settings_input_invalid")?;
    let catalog = store
        .catalog()
        .await
        .map_err(|_| "settings_store_unavailable")?;
    let row = catalog
        .connections
        .into_iter()
        .find(|row| row.connection_id == expected.connection_id);
    match row {
        Some(row)
            if expected
                .revision
                .is_none_or(|revision| row.revision == revision) =>
        {
            let discovered_model_ids = expected.include_editing_facts.then(|| {
                row.models
                    .iter()
                    .filter(|model| maka_config::model_catalog::is_chat_capable(&row, model))
                    .map(|model| model.id.clone())
                    .collect()
            });
            encode(ConnectionDetail::Ready {
                target: Box::new(ConnectionCredentialTarget {
                    connection_id: row.connection_id,
                    revision: row.revision,
                    slug: row.slug,
                    provider: row.provider,
                    configuration: row.configuration,
                }),
                name: row.name,
                enabled: row.enabled,
                enabled_model_count: row.enabled_model_ids.len(),
                editing: discovered_model_ids.map(|discovered_model_ids| ConnectionEditingFacts {
                    discovered_model_ids,
                    enabled_model_ids: row.enabled_model_ids,
                    model_overrides: row.model_overrides,
                    request_body_overlay: row.request_body_overlay,
                }),
            })
        }
        actual => encode(ConnectionDetail::Stale {
            actual: actual.map(|row| ConnectionVersionBasis {
                connection_id: row.connection_id,
                revision: row.revision,
            }),
        }),
    }
}
pub(crate) fn providers(input: Value, snapshot: Arc<Snapshot>) -> Result<Value, String> {
    let input: ProvidersRead =
        serde_json::from_value(input).map_err(|_| "settings_input_invalid")?;
    let mut identities = vec![Identity {
        package_id: maka_providers::codex::ID.into(),
        entry_id: maka_providers::codex::ID.into(),
        scope: Scope::Profile,
        name: "chatgpt".into(),
    }];
    identities.extend(
        maka_providers::api::ApiProviders::names()
            .map_err(|_| "settings_provider_unavailable")?
            .into_iter()
            .map(|name| Identity {
                package_id: maka_providers::api::ID.into(),
                entry_id: maka_providers::api::ID.into(),
                scope: Scope::Profile,
                name,
            }),
    );
    if input.offset >= identities.len() && input.offset != 0 {
        return Err("settings_cursor_invalid".into());
    }
    let mut providers = Vec::new();
    let mut next = None;
    let mut provider_bytes = 0;
    // Include the envelope and largest possible cursor in the byte budget.
    let envelope_bytes = serde_json::to_vec(&ProvidersPage {
        providers: Vec::new(),
        next: Some(usize::MAX),
    })
    .map_err(|_| "settings_output_invalid")?
    .len();
    for (offset, identity) in identities.into_iter().enumerate().skip(input.offset) {
        let provider = definition(&identity, snapshot.clone())?;
        let descriptor = provider.descriptor();
        let realtime = maka_providers::realtime_protocols(&identity);
        let summary = ProviderSummary {
            custom_endpoint: descriptor.custom_endpoint,
            identity,
            label: descriptor.label.clone(),
            authentication: descriptor
                .authentication
                .iter()
                .map(|method| ProviderAuthenticationSummary {
                    label: method.label.clone(),
                    interactive: method.interactive,
                })
                .collect(),
            realtime,
        };
        let row_bytes = serde_json::to_vec(&summary)
            .map_err(|_| "settings_output_invalid")?
            .len()
            + usize::from(!providers.is_empty());
        let bytes = provider_bytes + row_bytes + envelope_bytes;
        if !providers.is_empty() && bytes > 128 * 1024 {
            next = Some(offset);
            break;
        }
        provider_bytes += row_bytes;
        providers.push(summary);
    }
    encode(ProvidersPage { providers, next })
}

pub(crate) fn provider(input: Value, snapshot: Arc<Snapshot>) -> Result<Value, String> {
    let identity = serde_json::from_value(input).map_err(|_| "settings_input_invalid")?;
    let descriptor = definition(&identity, snapshot)?.descriptor().clone();
    encode(Provider {
        identity,
        descriptor,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use provider::Error as PErr;

    #[test]
    fn classify_usage_result_maps_all_outcomes_and_ttl_bounds() {
        let s = Duration::from_secs;
        let m5 = Some(s(300));
        let rl = |d| Err(PErr::RateLimited { retry_after: d });
        for (res, uses_key, kind, expected_ttl) in [
            (Ok(vec![]), false, "ready", m5),
            (
                Err(PErr::AuthenticationRequired),
                false,
                "authentication_required",
                m5,
            ),
            (
                Err(PErr::AuthenticationRequired),
                true,
                "usage_credential_required",
                m5,
            ),
            (Err(PErr::Unavailable), false, "unsupported", None),
            (Err(PErr::Cancelled), false, "unavailable", None),
            (rl(None), false, "unavailable", m5),
            (rl(Some(s(60))), false, "unavailable", m5),
            (rl(Some(s(900))), false, "unavailable", Some(s(900))),
            (rl(Some(Duration::MAX)), false, "unavailable", Some(s(3600))),
            (Err(PErr::Http(500)), false, "unavailable", m5),
            (
                Err(PErr::Transport("timed out".into())),
                false,
                "unavailable",
                m5,
            ),
        ] {
            match classify_usage_result(res, uses_key, "c").unwrap() {
                FlightOutcome::Cacheable { value, ttl } => {
                    assert_eq!(value["kind"], kind);
                    assert_eq!(Some(ttl), expected_ttl);
                }
                FlightOutcome::Uncacheable(value) => {
                    assert_eq!(value["kind"], kind);
                    assert_eq!(expected_ttl, None);
                }
                FlightOutcome::Error(err) => panic!("unexpected error: {err}"),
            }
        }
    }
}
