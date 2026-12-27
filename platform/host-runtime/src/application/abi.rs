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

//! Actual JavaScript service activation and request-context ABI.
use maka_plugin_core::contract::{Contract, ResourceType};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HostActivation {
    pub contract: Contract,
    pub service: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HostObservation {
    pub source: maka_capabilities::call::Identity,
    pub operation: Option<maka_plugin_core::operation::RecoveryRef>,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InlineTextAttachment {
    pub text: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum HostAttachment {
    Forward(String),
    Text(InlineTextAttachment),
}

/// Operations invokable through a plugin's `context.invoke` (per-request) or
/// `host.invoke` (instance-lifetime, passed to `activate(configuration, host)`).
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "operation", rename_all = "camelCase", deny_unknown_fields)]
pub enum HostRequest {
    StateRead {
        key: String,
    },
    StateScan {
        query: maka_plugin_core::storage::Scan,
    },
    /// Direct namespace-scoped KV batch write for background/instance work.
    StateWrite {
        mutations: Vec<maka_plugin_core::storage::Mutation>,
    },
    /// Seal a pure write description committed atomically with a durable mutation receipt.
    CompleteState {
        mutations: Vec<maka_plugin_core::storage::Mutation>,
        value: Value,
    },
    Emit {
        value: Value,
    },
    /// Resolves once the active request or subscription scope is cancelled.
    WaitCancelled,
    Call {
        import: String,
        #[serde(default)]
        provider: usize,
        method: String,
        input: Value,
        #[serde(default)]
        attachments: BTreeMap<String, HostAttachment>,
    },
    Mutate {
        import: String,
        #[serde(default)]
        provider: usize,
        method: String,
        input: Value,
        #[serde(rename = "operationId")]
        operation_id: uuid::Uuid,
        #[serde(default)]
        recovery: Value,
        #[serde(default)]
        attachments: BTreeMap<String, HostAttachment>,
    },
    Subscribe {
        import: String,
        #[serde(default)]
        provider: usize,
        method: String,
        input: Value,
        #[serde(default)]
        attachments: BTreeMap<String, HostAttachment>,
    },
    SubscriptionNext {
        #[serde(rename = "subscriptionId")]
        subscription_id: u64,
    },
    SubscriptionClose {
        #[serde(rename = "subscriptionId")]
        subscription_id: u64,
    },
    BeginMutation {
        import: String,
        #[serde(default)]
        provider: usize,
        method: String,
        input: Value,
        #[serde(rename = "operationId")]
        operation_id: uuid::Uuid,
        #[serde(default)]
        recovery: Value,
        #[serde(default)]
        attachments: BTreeMap<String, HostAttachment>,
    },
    MutationNext {
        #[serde(rename = "mutationId")]
        mutation_id: u64,
    },
    MutationCancel {
        #[serde(rename = "mutationId")]
        mutation_id: u64,
    },
    LookupIntent {
        #[serde(rename = "operationId")]
        operation_id: uuid::Uuid,
    },
    Recover {
        reference: maka_plugin_core::operation::RecoveryRef,
    },
    Metadata {
        slot: String,
    },
    Read {
        slot: String,
        start: usize,
        end: usize,
    },
    /// Host-managed HTTP(S) request, cancelled cleanly on plugin retirement.
    Fetch {
        url: String,
        #[serde(default)]
        method: Option<String>,
        #[serde(default)]
        headers: BTreeMap<String, String>,
        #[serde(default)]
        body: Option<String>,
        #[serde(default, rename = "bodyBinary")]
        body_binary: bool,
        #[serde(default, rename = "responseBinary")]
        response_binary: bool,
        #[serde(default, rename = "maxResponseBytes")]
        max_response_bytes: Option<usize>,
        #[serde(default, rename = "timeoutMs")]
        timeout_ms: Option<u64>,
    },
    /// Host-managed WebSocket connection, closed cleanly on plugin retirement.
    WebSocketConnect {
        url: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
        #[serde(default)]
        protocols: Vec<String>,
    },
    WebSocketSend {
        #[serde(rename = "socketId")]
        socket_id: u64,
        data: String,
        #[serde(default)]
        binary: bool,
    },
    WebSocketRecv {
        #[serde(rename = "socketId")]
        socket_id: u64,
    },
    WebSocketClose {
        #[serde(rename = "socketId")]
        socket_id: u64,
        #[serde(default)]
        code: Option<u16>,
        #[serde(default)]
        reason: Option<String>,
    },
    /// Host-managed bidirectional stdio process, killed cleanly on plugin retirement.
    ProcessSpawn {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        cwd: Option<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
        #[serde(default, rename = "clearEnv")]
        clear_env: bool,
    },
    ProcessWrite {
        #[serde(rename = "processId")]
        process_id: u64,
        #[serde(default)]
        data: Option<String>,
        #[serde(default)]
        binary: bool,
        #[serde(default)]
        close: bool,
    },
    ProcessRead {
        #[serde(rename = "processId")]
        process_id: u64,
    },
    ProcessKill {
        #[serde(rename = "processId")]
        process_id: u64,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResourceMetadata {
    #[serde(rename = "type")]
    pub resource_type: ResourceType,
    pub bytes: usize,
    pub metadata: Value,
}
