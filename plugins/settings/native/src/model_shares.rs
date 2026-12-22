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

use futures_util::future::BoxFuture;
use maka_agent_api::executor::ExternalRuntime;
use maka_agent_facts::configuration::policy::{
    ExternalAgentShareScope, ModelShareScope, ShareScope,
};
use maka_config::ConfigurationStore;
use maka_host_runtime::application::Context;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "ModelShareScopeMode")]
pub enum ScopeMode {
    None,
    All,
    Selected,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ModelShareScopeSummary")]
pub struct ScopeSummary {
    pub models_mode: ScopeMode,
    pub connection_count: u32,
    pub model_count: u32,
    pub external_mode: ScopeMode,
    pub external_count: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "ModelShareStatus")]
pub enum ShareStatus {
    Pending,
    Active,
    Revoked,
    Expired,
    Exhausted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "ModelShareSourceStatus")]
pub enum SourceStatus {
    Pending,
    Active,
    Revoked,
    Expired,
    Exhausted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "ModelShareConnectionStatus")]
pub enum ConnectionStatus {
    Connecting,
    Online,
    Offline,
    RouteExpired,
    Revoked,
    Expired,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ModelShareSummary")]
pub struct ModelShareSummary {
    pub share_id: String,
    pub status: ShareStatus,
    pub scope: ShareScope,
    pub scope_summary: ScopeSummary,
    pub note: String,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub invite_expires_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub grant_expires_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1u64, max = 9_007_199_254_740_991u64))]
    pub token_limit: Option<u64>,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub tokens_used: u64,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub created_at_ms: u64,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub updated_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub redeemed_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consumer_peer_id: Option<String>,
    pub consumer_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub last_seen_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub revoked_at_ms: Option<u64>,
    pub connected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ModelShareSourceSummary")]
pub struct ModelShareSourceSummary {
    pub source_id: String,
    pub share_id: String,
    pub provider_root_id: String,
    pub provider_peer_id: String,
    pub provider_name: String,
    pub note: String,
    pub state: SourceStatus,
    pub connection_status: ConnectionStatus,
    pub needs_reconnect_ticket: bool,
    pub also_in_same_server: bool,
    pub scope_summary: ScopeSummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub expires_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1u64, max = 9_007_199_254_740_991u64))]
    pub token_limit: Option<u64>,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub tokens_used: u64,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub created_at_ms: u64,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub updated_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub last_connected_at_ms: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ModelSharesRead")]
pub struct ModelSharesRead {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ModelSharesSnapshot")]
pub struct ModelSharesSnapshot {
    pub shares: Vec<ModelShareSummary>,
    pub sources: Vec<ModelShareSourceSummary>,
}

/// Non-persistent progress event delivering a freshly signed one-time invite URI.
/// Never written into durable application_operations outcomes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ModelShareUriDelivery")]
pub struct ModelShareUriDelivery {
    pub share_id: String,
    pub uri: String,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub invite_expires_at_ms: u64,
    pub direct_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "CreateModelShareInput")]
pub struct CreateModelShareInput {
    pub scope: ShareScope,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub invite_ttl_secs: Option<u64>,
    #[serde(default)]
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub grant_expires_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1u64, max = 9_007_199_254_740_991u64))]
    pub token_limit: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ReissueModelShareInput")]
pub struct ReissueModelShareInput {
    pub share_id: String,
    #[serde(default)]
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub invite_ttl_secs: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "UpdateModelShareInput")]
pub struct UpdateModelShareInput {
    pub share_id: String,
    #[serde(default)]
    pub scope: Option<ShareScope>,
    #[serde(default)]
    pub note: Option<String>,
    /// Present with null clears expiry; omitted leaves expiry unchanged.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_present_option"
    )]
    #[schemars(with = "Option<Option<u64>>")]
    pub grant_expires_at_ms: Option<Option<u64>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_present_option"
    )]
    #[schemars(
        with = "Option<Option<u64>>",
        range(min = 1u64, max = 9_007_199_254_740_991u64)
    )]
    pub token_limit: Option<Option<u64>>,
}

fn deserialize_present_option<'de, D>(deserializer: D) -> Result<Option<Option<u64>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<u64>::deserialize(deserializer).map(Some)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "RevokeModelShareInput")]
pub struct RevokeModelShareInput {
    pub share_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "RevokeModelShareResult")]
pub struct RevokeModelShareResult {
    pub revoked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "PreviewModelShareInput")]
pub struct PreviewModelShareInput {
    pub uri: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ModelSharePreview")]
pub struct ModelSharePreview {
    pub share_id: String,
    pub provider_name: String,
    pub provider_root_id: String,
    pub provider_peer_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub scope_summary: ScopeSummary,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub invite_expires_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub grant_expires_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1u64, max = 9_007_199_254_740_991u64))]
    pub token_limit: Option<u64>,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub tokens_used: u64,
    pub expired: bool,
    pub is_self: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing_source_id: Option<String>,
    pub also_in_same_server: bool,
}

/// Ticket URI is delivered via the transient "ticket" resource attachment, never in durable JSON input.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ConnectModelShareInput")]
pub struct ConnectModelShareInput {
    #[serde(default)]
    pub expected_share_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "RemoveModelShareSourceInput")]
pub struct RemoveModelShareSourceInput {
    pub source_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "RemoveModelShareSourceResult")]
pub struct RemoveModelShareSourceResult {
    pub removed: bool,
}

pub trait ModelShareNetwork: Send + Sync {
    fn list(&self) -> BoxFuture<'_, Result<ModelSharesSnapshot, String>>;
    fn subscribe(&self) -> tokio::sync::watch::Receiver<u64>;
    fn create_invite(
        &self,
        input: CreateModelShareInput,
    ) -> BoxFuture<'_, Result<(ModelShareSummary, ModelShareUriDelivery), String>>;
    fn reissue_invite(
        &self,
        input: ReissueModelShareInput,
    ) -> BoxFuture<'_, Result<(ModelShareSummary, ModelShareUriDelivery), String>>;
    fn update_share(
        &self,
        input: UpdateModelShareInput,
    ) -> BoxFuture<'_, Result<ModelShareSummary, String>>;
    fn revoke_share(&self, share_id: String) -> BoxFuture<'_, Result<bool, String>>;
    fn preview(&self, uri: String) -> BoxFuture<'_, Result<ModelSharePreview, String>>;
    fn connect(
        &self,
        uri: String,
        expected_share_id: Option<String>,
    ) -> BoxFuture<'_, Result<ModelShareSourceSummary, String>>;
    fn remove_source(&self, source_id: String) -> BoxFuture<'_, Result<bool, String>>;
}

pub(crate) async fn validate_share_scope(
    store: &ConfigurationStore,
    scope: &mut ShareScope,
) -> Result<(), String> {
    scope.normalize();
    if scope.is_empty() {
        return Err("share scope must select at least one model or external agent".into());
    }
    if let ModelShareScope::Selected {
        connection_ids,
        models,
    } = &scope.models
    {
        let catalog = store
            .catalog()
            .await
            .map_err(|_| "settings_store_unavailable".to_owned())?;
        let local_ids: std::collections::BTreeSet<&str> = catalog
            .connections
            .iter()
            .map(|c| c.connection_id.as_str())
            .collect();
        for conn_id in connection_ids {
            if conn_id.trim().is_empty() || !local_ids.contains(conn_id.as_str()) {
                return Err(format!(
                    "model share connection '{conn_id}' is not a local native connection"
                ));
            }
        }
        for model_ref in models {
            if model_ref.connection_id.trim().is_empty()
                || model_ref.model_id.trim().is_empty()
                || !local_ids.contains(model_ref.connection_id.as_str())
            {
                return Err(format!(
                    "model share target '{}:{}' is not a local native connection",
                    model_ref.connection_id, model_ref.model_id
                ));
            }
        }
    }
    if let ExternalAgentShareScope::Selected { runtimes } = &scope.external_agents {
        for runtime in runtimes {
            ExternalRuntime::parse(runtime)
                .map_err(|_| format!("invalid external agent runtime '{runtime}'"))?;
        }
    }
    Ok(())
}

pub(crate) async fn list(
    network: Option<&Arc<dyn ModelShareNetwork>>,
    input: Value,
) -> Result<Value, String> {
    let _: ModelSharesRead =
        serde_json::from_value(input).map_err(|_| "settings_input_invalid".to_owned())?;
    let snapshot = match network {
        Some(net) => net.list().await?,
        None => ModelSharesSnapshot {
            shares: Vec::new(),
            sources: Vec::new(),
        },
    };
    serde_json::to_value(snapshot).map_err(|_| "settings_output_invalid".to_owned())
}

pub(crate) async fn watch(
    network: Option<&Arc<dyn ModelShareNetwork>>,
    input: Value,
    context: Context,
) -> Result<Value, String> {
    let _: ModelSharesRead =
        serde_json::from_value(input).map_err(|_| "settings_input_invalid".to_owned())?;
    let Some(net) = network else {
        context
            .emit(
                serde_json::to_value(ModelSharesSnapshot {
                    shares: Vec::new(),
                    sources: Vec::new(),
                })
                .map_err(|_| "settings_output_invalid".to_owned())?,
            )
            .await
            .map_err(|_| "settings_observation_cancelled".to_owned())?;
        context.scope().cancellation.cancelled().await;
        return Err("settings_observation_cancelled".into());
    };
    let mut rx = net.subscribe();
    loop {
        rx.borrow_and_update();
        let snapshot = net.list().await?;
        let value =
            serde_json::to_value(snapshot).map_err(|_| "settings_output_invalid".to_owned())?;
        context
            .emit(value)
            .await
            .map_err(|_| "settings_observation_cancelled".to_owned())?;
        tokio::select! {
            biased;
            () = context.scope().cancellation.cancelled() => {
                return Err("settings_observation_cancelled".into());
            }
            changed = rx.changed() => {
                if changed.is_err() {
                    return Err("settings_observation_closed".into());
                }
            }
        }
    }
}

pub(crate) async fn create_invite(
    store: &ConfigurationStore,
    network: Option<&Arc<dyn ModelShareNetwork>>,
    input: Value,
    context: Context,
) -> Result<Value, String> {
    context.operation().ok_or("settings_mutation_required")?;
    let mut request: CreateModelShareInput =
        serde_json::from_value(input).map_err(|_| "settings_input_invalid".to_owned())?;
    validate_share_scope(store, &mut request.scope).await?;
    let net = network.ok_or("model_sharing_unavailable")?;
    let (summary, delivery) = net.create_invite(request).await?;
    // Deliver the signed URI exclusively over the non-persistent progress channel.
    let progress =
        serde_json::to_value(delivery).map_err(|_| "settings_output_invalid".to_owned())?;
    let _ = context.emit(progress).await;
    serde_json::to_value(summary).map_err(|_| "settings_output_invalid".to_owned())
}

pub(crate) async fn reissue_invite(
    network: Option<&Arc<dyn ModelShareNetwork>>,
    input: Value,
    context: Context,
) -> Result<Value, String> {
    context.operation().ok_or("settings_mutation_required")?;
    let request: ReissueModelShareInput =
        serde_json::from_value(input).map_err(|_| "settings_input_invalid".to_owned())?;
    let net = network.ok_or("model_sharing_unavailable")?;
    let (summary, delivery) = net.reissue_invite(request).await?;
    let progress =
        serde_json::to_value(delivery).map_err(|_| "settings_output_invalid".to_owned())?;
    let _ = context.emit(progress).await;
    serde_json::to_value(summary).map_err(|_| "settings_output_invalid".to_owned())
}

pub(crate) async fn update(
    store: &ConfigurationStore,
    network: Option<&Arc<dyn ModelShareNetwork>>,
    input: Value,
    context: Context,
) -> Result<Value, String> {
    context.operation().ok_or("settings_mutation_required")?;
    let mut request: UpdateModelShareInput =
        serde_json::from_value(input).map_err(|_| "settings_input_invalid".to_owned())?;
    if let Some(scope) = request.scope.as_mut() {
        validate_share_scope(store, scope).await?;
    }
    let net = network.ok_or("model_sharing_unavailable")?;
    let summary = net.update_share(request).await?;
    serde_json::to_value(summary).map_err(|_| "settings_output_invalid".to_owned())
}

pub(crate) async fn revoke(
    network: Option<&Arc<dyn ModelShareNetwork>>,
    input: Value,
    context: Context,
) -> Result<Value, String> {
    context.operation().ok_or("settings_mutation_required")?;
    let request: RevokeModelShareInput =
        serde_json::from_value(input).map_err(|_| "settings_input_invalid".to_owned())?;
    let net = network.ok_or("model_sharing_unavailable")?;
    let revoked = net.revoke_share(request.share_id).await?;
    serde_json::to_value(RevokeModelShareResult { revoked })
        .map_err(|_| "settings_output_invalid".to_owned())
}

pub(crate) async fn preview(
    network: Option<&Arc<dyn ModelShareNetwork>>,
    input: Value,
) -> Result<Value, String> {
    let request: PreviewModelShareInput =
        serde_json::from_value(input).map_err(|_| "settings_input_invalid".to_owned())?;
    let net = network.ok_or("model_sharing_unavailable")?;
    let preview = net.preview(request.uri).await?;
    serde_json::to_value(preview).map_err(|_| "settings_output_invalid".to_owned())
}

pub(crate) async fn connect(
    network: Option<&Arc<dyn ModelShareNetwork>>,
    input: Value,
    context: Context,
) -> Result<Value, String> {
    context.operation().ok_or("settings_mutation_required")?;
    let request: ConnectModelShareInput =
        serde_json::from_value(input).map_err(|_| "settings_input_invalid".to_owned())?;
    let resource = context
        .attachments()
        .get("ticket")
        .ok_or("model_share_ticket_missing")?;
    let bytes = resource.bytes();
    if bytes == 0 || bytes > 16 * 1024 {
        return Err("model_share_ticket_invalid".into());
    }
    let raw = resource
        .read(0..bytes)
        .map_err(|_| "model_share_ticket_unavailable".to_owned())?;
    let uri = String::from_utf8(raw).map_err(|_| "model_share_ticket_invalid".to_owned())?;
    let uri = uri.trim().to_owned();
    if uri.is_empty() || uri.chars().any(char::is_control) {
        return Err("model_share_ticket_invalid".into());
    }
    let net = network.ok_or("model_sharing_unavailable")?;
    let summary = net.connect(uri, request.expected_share_id).await?;
    serde_json::to_value(summary).map_err(|_| "settings_output_invalid".to_owned())
}

pub(crate) async fn remove_source(
    network: Option<&Arc<dyn ModelShareNetwork>>,
    input: Value,
    context: Context,
) -> Result<Value, String> {
    context.operation().ok_or("settings_mutation_required")?;
    let request: RemoveModelShareSourceInput =
        serde_json::from_value(input).map_err(|_| "settings_input_invalid".to_owned())?;
    let net = network.ok_or("model_sharing_unavailable")?;
    let removed = net.remove_source(request.source_id).await?;
    serde_json::to_value(RemoveModelShareSourceResult { removed })
        .map_err(|_| "settings_output_invalid".to_owned())
}
