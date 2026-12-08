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

use maka_config::{
    ConfigurationStore,
    channels::{
        BumpGeneration, Channel, CredentialAction, Incoming, OutboxAckOutcome, Pair, Remove, Save,
        Updated, WorkerAccount,
    },
};
use maka_event_log::RootStore;
use maka_host_runtime::application::Context;
use maka_plugin_core::{
    composition::InstanceId, deployment::DeploymentRef, package::Implementation,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use uuid::Uuid;

const SECRET_LIMIT_BYTES: usize = 256 * 1024;

#[derive(Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsChannelsRead")]
pub struct Read {
    #[serde(default)]
    pub channel_kind: Option<String>,
}

#[derive(Serialize, JsonSchema)]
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
    pub expected_revision: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ChannelCredentialWrite")]
pub struct CredentialWrite {
    pub id: Uuid,
    pub generation: u64,
    pub expected_revision: u64,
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
    pub expected_revision: u64,
    pub conversation_id: String,
    pub sender_id: String,
    pub external_message_id: String,
    pub text: String,
    pub reply_target: Value,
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

fn decode<T: DeserializeOwned>(input: Value) -> Result<T, String> {
    serde_json::from_value(input).map_err(|_| "settings_input_invalid".into())
}

fn read_secret_attachment(context: &Context) -> Result<Option<String>, String> {
    let Some(resource) = context.attachments().get("secret") else {
        return Ok(None);
    };
    if resource.bytes() == 0 || resource.bytes() > SECRET_LIMIT_BYTES {
        return Err("settings_secret_invalid".into());
    }
    let bytes = resource
        .read(0..resource.bytes())
        .map_err(|_| "settings_secret_unavailable")?;
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| "settings_secret_invalid".into())
}

pub(crate) async fn installations(
    log: &RootStore,
    source: &DeploymentRef,
) -> Result<Vec<Installation>, String> {
    let loaded = log
        .load_application(source.deployment)
        .await
        .map_err(|_| "settings_deployment_unavailable")?
        .ok_or("settings_deployment_unavailable")?;
    Ok(loaded
        .plan()
        .instances()
        .values()
        .filter(|node| {
            !node.disabled
                && node.configuration.get("bot").and_then(Value::as_bool) == Some(true)
                && node.host_entry().is_some_and(|entry| {
                    matches!(&entry.implementation, Implementation::Native { implementation } if implementation == maka_agent_api::IMPLEMENTATION)
                })
        })
        .map(|node| Installation { id: node.identity.clone(), name: node.path.join(" / ") })
        .collect())
}

pub(crate) async fn read(
    store: &ConfigurationStore,
    log: &RootStore,
    source: &DeploymentRef,
    input: Value,
) -> Result<Value, String> {
    let input: Read = decode(input)?;
    let channels = store
        .channels(source.deployment, input.channel_kind)
        .await
        .map_err(|_| "settings_store_unavailable")?;
    super::connections::encode(Snapshot {
        channels,
        installations: installations(log, source).await?,
    })
}

pub(crate) async fn save(
    store: &ConfigurationStore,
    log: &RootStore,
    source: &DeploymentRef,
    input: Value,
    context: Context,
) -> Result<Value, String> {
    context.operation().ok_or("settings_mutation_required")?;
    let input: Save = decode(input)?;
    if !installations(log, source)
        .await?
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
    input: Value,
) -> Result<Value, String> {
    let input: WorkerAccountsRead = decode(input)?;
    let accounts = store
        .channel_worker_accounts(source.deployment, input.channel_kind, None)
        .await
        .map_err(|_| "settings_store_unavailable")?;
    super::connections::encode(WorkerAccountsSnapshot { accounts })
}

pub(crate) async fn credential_read(
    store: &ConfigurationStore,
    input: Value,
) -> Result<Value, String> {
    let input: CredentialRead = decode(input)?;
    super::connections::encode(
        store
            .channel_credential_read(input.id, input.generation, input.expected_revision)
            .await
            .map_err(|_| "settings_store_unavailable")?,
    )
}

pub(crate) async fn credential_write(
    store: &ConfigurationStore,
    input: Value,
    context: Context,
) -> Result<Value, String> {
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
            .channel_credential_write(input.id, input.generation, input.expected_revision, secret)
            .await
            .map_err(|_| "settings_effect_unknown")?,
    )
}

pub(crate) async fn status_report(
    store: &ConfigurationStore,
    input: Value,
    context: Context,
) -> Result<Value, String> {
    context.operation().ok_or("settings_mutation_required")?;
    let input: StatusReport = decode(input)?;
    super::connections::encode(
        store
            .channel_status_report(input.id, input.generation, input.status, input.detail)
            .await
            .map_err(|_| "settings_effect_unknown")?,
    )
}

pub(crate) async fn inbound_submit(
    store: &ConfigurationStore,
    input: Value,
    context: Context,
) -> Result<Value, String> {
    context.operation().ok_or("settings_mutation_required")?;
    let input: InboundSubmit = decode(input)?;
    let incoming = Incoming {
        conversation_id: input.conversation_id,
        sender_id: input.sender_id,
        external_message_id: input.external_message_id,
        text: input.text,
        reply_target: input.reply_target,
    };
    super::connections::encode(
        store
            .channel_admit(
                input.id,
                input.generation,
                input.expected_revision,
                incoming,
            )
            .await
            .map_err(|_| "settings_effect_unknown")?,
    )
}

pub(crate) async fn outbox_pull(store: &ConfigurationStore, input: Value) -> Result<Value, String> {
    let input: OutboxPull = decode(input)?;
    let limit = usize::try_from(input.limit.unwrap_or(20)).unwrap_or(20);
    super::connections::encode(
        store
            .channel_outbox_pull(input.id, input.generation, limit)
            .await
            .map_err(|_| "settings_store_unavailable")?,
    )
}

pub(crate) async fn outbox_ack(
    store: &ConfigurationStore,
    input: Value,
    context: Context,
) -> Result<Value, String> {
    context.operation().ok_or("settings_mutation_required")?;
    let input: OutboxAck = decode(input)?;
    super::connections::encode(
        store
            .channel_outbox_ack(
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
