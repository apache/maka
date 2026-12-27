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

use maka_capabilities::call::ResourceEncoding;
use maka_config::{
    ConfigurationStore,
    channels::{
        BumpGeneration, Channel, CredentialAction, Incoming, OutboxAckOutcome, Pair, Remove, Save,
        Updated, WorkerAccount,
    },
};
use maka_host_runtime::application::Context;
use maka_plugin_core::{
    composition::InstanceId, contract::text_resource_type, deployment::DeploymentRef,
    package::Implementation,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::collections::BTreeMap;
use uuid::Uuid;

const SECRET_LIMIT_BYTES: usize = 256 * 1024;
const SECRET_CHUNK_LIMIT: usize = 64 * 1024;

#[derive(Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsChannelsRead")]
pub struct Read {
    #[serde(default)]
    pub channel_kind: Option<String>,
}

#[derive(Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsChannelInstallation")]
pub struct Installation {
    pub id: InstanceId,
    pub name: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsChannelsSnapshot")]
pub struct Snapshot {
    pub channels: Vec<Channel>,
    pub installations: Vec<Installation>,
}

#[derive(Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ChannelWorkerAccountsRead")]
pub struct WorkerAccountsRead {
    #[serde(default)]
    pub channel_kind: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ChannelWorkerAccountsSnapshot")]
pub struct WorkerAccountsSnapshot {
    pub accounts: Vec<WorkerAccount>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ChannelCredentialRead")]
pub struct CredentialRead {
    pub id: Uuid,
    pub generation: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ChannelCredentialWrite")]
pub struct CredentialWrite {
    pub id: Uuid,
    pub generation: u64,
    #[serde(default)]
    pub clear: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ChannelStatusReport")]
pub struct StatusReport {
    pub id: Uuid,
    pub generation: u64,
    pub status: String,
    #[serde(default)]
    pub detail: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ChannelInboundSubmit")]
pub struct InboundSubmit {
    pub id: Uuid,
    pub generation: u64,
    pub conversation_id: String,
    pub sender_id: String,
    pub external_message_id: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub attachments: Vec<maka_config::channels::ChannelAttachmentRef>,
    pub reply_target: Value,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ChannelMediaPut")]
pub struct MediaPut {
    pub id: Uuid,
    pub generation: u64,
    pub name: String,
    pub mime_type: String,
    pub data_base64: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ChannelMediaGet")]
pub struct MediaGet {
    pub id: Uuid,
    pub generation: u64,
    pub media_id: Uuid,
}

#[derive(Serialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[schemars(rename = "ChannelMediaGetResponse")]
pub enum MediaGetResponse {
    Ready {
        attachment: maka_config::channels::ChannelAttachmentRef,
        data_base64: String,
    },
    NotFound,
    StaleGeneration,
    Revoked,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ChannelOutboxPull")]
pub struct OutboxPull {
    pub id: Uuid,
    pub generation: u64,
    #[serde(default)]
    pub limit: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ChannelOutboxAck")]
pub struct OutboxAck {
    pub id: Uuid,
    pub generation: u64,
    pub outbox_id: i64,
    pub outcome: OutboxAckOutcome,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub next_reply_target: Option<Value>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ChannelFeedbackAck")]
pub struct FeedbackAck {
    pub id: Uuid,
    pub generation: u64,
    pub through_sequence: i64,
}

fn decode<T: DeserializeOwned>(input: Value) -> Result<T, String> {
    serde_json::from_value(input).map_err(|_| "settings_input_invalid".into())
}

fn require_unconstrained(context: &Context) -> Result<(), String> {
    if !matches!(
        context.scope().sandbox_floor(),
        maka_sandbox::Sandbox::Disabled
    ) {
        return Err(
            "IsolationUnavailable: host channel access cannot enforce the caller's resource floor"
                .into(),
        );
    }
    Ok(())
}

pub(crate) struct DeploymentIndex {
    host_packages: BTreeMap<InstanceId, String>,
    baka_installations: Vec<Installation>,
}

impl DeploymentIndex {
    pub(crate) fn new(plan: &maka_plugin_core::plan::Plan) -> Self {
        let mut host_packages = BTreeMap::new();
        let mut baka_installations = Vec::new();
        for (id, node) in plan.instances() {
            if node.disabled {
                continue;
            }
            let Some(entry) = node.host_entry() else {
                continue;
            };
            host_packages.insert(id.clone(), node.package.id.clone());
            if node.configuration.get("baka").and_then(Value::as_bool) == Some(true)
                && matches!(
                    &entry.implementation,
                    Implementation::Native { implementation }
                        if implementation == maka_agent_api::IMPLEMENTATION
                )
            {
                baka_installations.push(Installation {
                    id: node.identity.clone(),
                    name: node.path.join(" / "),
                });
            }
        }
        Self {
            host_packages,
            baka_installations,
        }
    }

    fn requester_package(&self, context: &Context) -> Result<String, String> {
        require_unconstrained(context)?;
        if context.requester().remote_target().is_some() {
            return Err("channel_runtime_local_only".into());
        }
        self.host_packages
            .get(context.requester().instance())
            .cloned()
            .ok_or_else(|| "channel_provider_unauthorized".into())
    }
}

fn read_secret_attachment(context: &Context) -> Result<Option<String>, String> {
    let Some(resource) = context.attachments().get("secret") else {
        return Ok(None);
    };
    if resource.resource_type() != text_resource_type()
        || resource.encoding() != ResourceEncoding::Utf8
    {
        return Err("settings_secret_invalid".into());
    }
    let length = resource.bytes();
    if length == 0 || length > SECRET_LIMIT_BYTES {
        return Err("settings_secret_invalid".into());
    }
    let mut bytes = Vec::with_capacity(length);
    while bytes.len() < length {
        let offset = bytes.len();
        let mut end = length.min(offset + SECRET_CHUNK_LIMIT);
        let mut chunk = resource.read(offset..end);
        // UTF-8 resources reject ranges inside a Unicode scalar.
        for _ in 0..3 {
            if chunk.is_ok() || end <= offset + 1 {
                break;
            }
            end -= 1;
            chunk = resource.read(offset..end);
        }
        let chunk = chunk.map_err(|_| "settings_secret_unavailable")?;
        if chunk.len() != end - offset || chunk.is_empty() {
            return Err("settings_secret_unavailable".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| "settings_secret_invalid".into())
}

pub(crate) async fn read(
    store: &ConfigurationStore,
    source: &DeploymentRef,
    deployment: &DeploymentIndex,
    input: Value,
    context: Context,
) -> Result<Value, String> {
    require_unconstrained(&context)?;
    let input: Read = decode(input)?;
    let channels = store
        .channels(source.deployment, input.channel_kind)
        .await
        .map_err(|_| "settings_store_unavailable")?;
    super::connections::encode(Snapshot {
        channels,
        installations: deployment.baka_installations.clone(),
    })
}

pub(crate) async fn save(
    store: &ConfigurationStore,
    source: &DeploymentRef,
    deployment: &DeploymentIndex,
    input: Value,
    context: Context,
) -> Result<Value, String> {
    require_unconstrained(&context)?;
    context.operation().ok_or("settings_mutation_required")?;
    let input: Save = decode(input)?;
    if !deployment
        .baka_installations
        .iter()
        .any(|i| i.id == input.installation_id)
    {
        return super::connections::encode(Updated::Rejected);
    }
    let credential = match (input.credential, read_secret_attachment(&context)) {
        (CredentialAction::Keep | CredentialAction::Delete, Ok(None)) => None,
        (CredentialAction::Replace, Ok(Some(secret))) => Some(secret),
        _ => return super::connections::encode(Updated::Rejected),
    };
    super::connections::encode(
        store
            .save_channel(source.deployment, input, credential)
            .await
            .map_err(|_| "settings_effect_unknown")?,
    )
}

pub(crate) async fn remove(
    store: &ConfigurationStore,
    source: &DeploymentRef,
    input: Value,
    context: Context,
) -> Result<Value, String> {
    require_unconstrained(&context)?;
    context.operation().ok_or("settings_mutation_required")?;
    super::connections::encode(
        store
            .remove_channel(source.deployment, decode::<Remove>(input)?)
            .await
            .map_err(|_| "settings_effect_unknown")?,
    )
}

pub(crate) async fn pair(
    store: &ConfigurationStore,
    source: &DeploymentRef,
    input: Value,
    context: Context,
) -> Result<Value, String> {
    require_unconstrained(&context)?;
    context.operation().ok_or("settings_mutation_required")?;
    super::connections::encode(
        store
            .pair_channel(source.deployment, decode::<Pair>(input)?)
            .await
            .map_err(|_| "settings_effect_unknown")?,
    )
}

pub(crate) async fn bump_generation(
    store: &ConfigurationStore,
    source: &DeploymentRef,
    input: Value,
    context: Context,
) -> Result<Value, String> {
    require_unconstrained(&context)?;
    context.operation().ok_or("settings_mutation_required")?;
    super::connections::encode(
        store
            .bump_channel_generation(source.deployment, decode::<BumpGeneration>(input)?)
            .await
            .map_err(|_| "settings_effect_unknown")?,
    )
}

pub(crate) async fn worker_accounts(
    store: &ConfigurationStore,
    source: &DeploymentRef,
    deployment: &DeploymentIndex,
    input: Value,
    context: Context,
) -> Result<Value, String> {
    let provider = deployment.requester_package(&context)?;
    let input: WorkerAccountsRead = decode(input)?;
    let accounts = store
        .channel_worker_accounts(source.deployment, Some(provider), input.channel_kind, None)
        .await
        .map_err(|_| "settings_store_unavailable")?;
    super::connections::encode(WorkerAccountsSnapshot { accounts })
}

pub(crate) async fn credential_read(
    store: &ConfigurationStore,
    source: &DeploymentRef,
    deployment: &DeploymentIndex,
    input: Value,
    context: Context,
) -> Result<Value, String> {
    let provider = deployment.requester_package(&context)?;
    let input: CredentialRead = decode(input)?;
    super::connections::encode(
        store
            .channel_credential_read(source.deployment, provider, input.id, input.generation)
            .await
            .map_err(|_| "settings_store_unavailable")?,
    )
}

pub(crate) async fn credential_write(
    store: &ConfigurationStore,
    source: &DeploymentRef,
    deployment: &DeploymentIndex,
    input: Value,
    context: Context,
) -> Result<Value, String> {
    let provider = deployment.requester_package(&context)?;
    context.operation().ok_or("settings_mutation_required")?;
    let input: CredentialWrite = decode(input)?;
    let secret = if input.clear {
        if context.attachments().get("secret").is_some() {
            return Err("settings_input_invalid".into());
        }
        None
    } else {
        Some(read_secret_attachment(&context)?.ok_or("settings_input_invalid")?)
    };
    super::connections::encode(
        store
            .channel_credential_write(
                source.deployment,
                provider,
                input.id,
                input.generation,
                secret,
            )
            .await
            .map_err(|_| "settings_effect_unknown")?,
    )
}

pub(crate) async fn status_report(
    store: &ConfigurationStore,
    source: &DeploymentRef,
    deployment: &DeploymentIndex,
    input: Value,
    context: Context,
) -> Result<Value, String> {
    let provider = deployment.requester_package(&context)?;
    context.operation().ok_or("settings_mutation_required")?;
    let input: StatusReport = decode(input)?;
    super::connections::encode(
        store
            .channel_status_report(
                source.deployment,
                provider,
                input.id,
                input.generation,
                input.status,
                input.detail,
            )
            .await
            .map_err(|_| "settings_effect_unknown")?,
    )
}

pub(crate) async fn inbound_submit(
    store: &ConfigurationStore,
    source: &DeploymentRef,
    deployment: &DeploymentIndex,
    input: Value,
    context: Context,
) -> Result<Value, String> {
    let provider = deployment.requester_package(&context)?;
    context.operation().ok_or("settings_mutation_required")?;
    let input: InboundSubmit = decode(input)?;
    let incoming = Incoming {
        conversation_id: input.conversation_id,
        sender_id: input.sender_id,
        external_message_id: input.external_message_id,
        text: input.text,
        attachments: input.attachments,
        reply_target: input.reply_target,
    };
    super::connections::encode(
        store
            .channel_admit(
                source.deployment,
                provider,
                input.id,
                input.generation,
                incoming,
            )
            .await
            .map_err(|_| "settings_effect_unknown")?,
    )
}

pub(crate) async fn outbox_pull(
    store: &ConfigurationStore,
    source: &DeploymentRef,
    deployment: &DeploymentIndex,
    input: Value,
    context: Context,
) -> Result<Value, String> {
    let provider = deployment.requester_package(&context)?;
    let input: OutboxPull = decode(input)?;
    let limit = usize::try_from(input.limit.unwrap_or(20)).unwrap_or(20);
    super::connections::encode(
        store
            .channel_outbox_pull(
                source.deployment,
                provider,
                input.id,
                input.generation,
                limit,
            )
            .await
            .map_err(|_| "settings_store_unavailable")?,
    )
}

pub(crate) async fn outbox_ack(
    store: &ConfigurationStore,
    source: &DeploymentRef,
    deployment: &DeploymentIndex,
    input: Value,
    context: Context,
) -> Result<Value, String> {
    let provider = deployment.requester_package(&context)?;
    context.operation().ok_or("settings_mutation_required")?;
    let input: OutboxAck = decode(input)?;
    super::connections::encode(
        store
            .channel_outbox_ack(
                source.deployment,
                provider,
                input.id,
                input.generation,
                input.outbox_id,
                input.outcome,
                input.error,
                input.next_reply_target,
            )
            .await
            .map_err(|_| "settings_effect_unknown")?,
    )
}

pub(crate) async fn feedback_ack(
    store: &ConfigurationStore,
    source: &DeploymentRef,
    deployment: &DeploymentIndex,
    input: Value,
    context: Context,
) -> Result<Value, String> {
    let provider = deployment.requester_package(&context)?;
    context.operation().ok_or("settings_mutation_required")?;
    let input: FeedbackAck = decode(input)?;
    super::connections::encode(
        store
            .channel_feedback_ack(
                source.deployment,
                provider,
                input.id,
                input.generation,
                input.through_sequence,
            )
            .await
            .map_err(|_| "settings_effect_unknown")?,
    )
}

const OFFLOAD_BASE64_THRESHOLD: usize = 256 * 1024;

pub(crate) async fn media_put(
    store: &ConfigurationStore,
    source: &DeploymentRef,
    deployment: &DeploymentIndex,
    input: Value,
    context: Context,
) -> Result<Value, String> {
    use base64::Engine as _;
    let provider = deployment.requester_package(&context)?;
    let input: MediaPut = decode(input)?;
    let max_b64 = (maka_config::channels::MAX_CHANNEL_MEDIA_BYTES / 3 + 2) * 4;
    if input.data_base64.is_empty() || input.data_base64.len() > max_b64 {
        return Err("settings_input_invalid".into());
    }
    let data_base64 = input.data_base64;
    let bytes = if data_base64.len() > OFFLOAD_BASE64_THRESHOLD {
        tokio::task::spawn_blocking(move || {
            base64::engine::general_purpose::STANDARD
                .decode(data_base64.as_bytes())
                .map_err(|_| "settings_input_invalid".to_owned())
        })
        .await
        .map_err(|_| "settings_effect_unknown".to_owned())??
    } else {
        base64::engine::general_purpose::STANDARD
            .decode(data_base64.as_bytes())
            .map_err(|_| "settings_input_invalid".to_owned())?
    };
    let result = store
        .channel_media_put(
            source.deployment,
            provider,
            input.id,
            input.generation,
            input.name,
            input.mime_type,
            bytes,
        )
        .await
        .map_err(|err| match err {
            maka_config::ConfigError::Invalid(_) => "settings_input_invalid",
            _ => "settings_effect_unknown",
        })?;
    super::connections::encode(result)
}

pub(crate) async fn media_get(
    store: &ConfigurationStore,
    source: &DeploymentRef,
    deployment: &DeploymentIndex,
    input: Value,
    context: Context,
) -> Result<Value, String> {
    use base64::Engine as _;
    let provider = deployment.requester_package(&context)?;
    let input: MediaGet = decode(input)?;
    let result = store
        .channel_media_get(
            source.deployment,
            provider,
            input.id,
            input.generation,
            input.media_id,
        )
        .await
        .map_err(|_| "settings_store_unavailable")?;
    let response = match result {
        maka_config::channels::ChannelMediaGetResult::Ready { attachment, bytes } => {
            let data_base64 = if bytes.len() > OFFLOAD_BASE64_THRESHOLD {
                tokio::task::spawn_blocking(move || {
                    base64::engine::general_purpose::STANDARD.encode(bytes)
                })
                .await
                .map_err(|_| "settings_store_unavailable".to_owned())?
            } else {
                base64::engine::general_purpose::STANDARD.encode(bytes)
            };
            MediaGetResponse::Ready {
                attachment,
                data_base64,
            }
        }
        maka_config::channels::ChannelMediaGetResult::NotFound => MediaGetResponse::NotFound,
        maka_config::channels::ChannelMediaGetResult::StaleGeneration => {
            MediaGetResponse::StaleGeneration
        }
        maka_config::channels::ChannelMediaGetResult::Revoked => MediaGetResponse::Revoked,
    };
    super::connections::encode(response)
}
