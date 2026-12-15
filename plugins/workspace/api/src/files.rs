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

use maka_plugin_core::contract::{Contract, Interface, Method, MethodMode, Transport};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const IMPLEMENTATION: &str = "maka.workspace.files";
pub const EXPORT: &str = "files";
pub const CONTRACT_NAME: &str = "maka.workspace.Files";
pub const CONTRACT_VERSION: u32 = 1;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "WorkspaceFileResult")]
pub enum FileResult {
    Completed {
        value: Value,
    },
    /// A known completed failure. Uncertain external effects use the original receipt.
    Failed {
        message: String,
    },
}

impl FileResult {
    pub fn is_error(&self) -> bool {
        matches!(self, Self::Failed { .. })
    }

    pub fn method_is_error(method: &str, value: &Value) -> bool {
        if !matches!(method, "read" | "write" | "edit" | "applyPatch") {
            return false;
        }
        match value.get("kind").and_then(Value::as_str) {
            Some("failed") => Self::deserialize(value).is_ok_and(|result| result.is_error()),
            Some("completed") if method == "applyPatch" => value
                .get("value")
                .is_some_and(maka_fs_tools::patch_result_is_error),
            _ => false,
        }
    }
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "WorkspaceMediaRefFrame")]
pub enum MediaRefFrame {
    MediaRef {
        #[serde(rename = "mimeType")]
        mime_type: String,
        #[serde(rename = "ref")]
        reference: maka_agent_facts::attachment::StorageRef,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<maka_agent_facts::tool_output::ImageDetail>,
    },
}

pub const MAX_CROSS_SESSION_AUDIO_READ_BYTES: usize = 20 * 1024 * 1024;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "WorkspaceAudioFrame")]
pub enum AudioFrame {
    AudioChunk {
        #[serde(rename = "mimeType")]
        mime_type: String,
        #[serde(rename = "totalBytes")]
        total_bytes: usize,
        offset: usize,
        data: String,
    },
    AudioComplete {},
}

#[derive(Deserialize, JsonSchema)]
#[serde(untagged)]
#[schemars(rename = "WorkspaceReadFrame")]
pub enum ReadFrame {
    MediaRef(MediaRefFrame),
    Image(maka_agent_api::contract::ImageFrame),
    Audio(AudioFrame),
    File(FileResult),
}

pub fn method(name: &str) -> Option<(&'static str, bool)> {
    use maka_fs_tools::*;
    Some(match name {
        "read" => (READ_NAME, false),
        "write" => (WRITE_NAME, true),
        "edit" => (EDIT_NAME, true),
        "applyPatch" => (PATCH_NAME, true),
        _ => return None,
    })
}
pub fn contract() -> Contract {
    let mut methods: BTreeMap<String, Method> = [
        ("read", maka_fs_tools::read_schema()),
        ("write", maka_fs_tools::write_schema()),
        ("edit", maka_fs_tools::edit_schema()),
        ("applyPatch", maka_fs_tools::patch_schema()),
    ]
    .into_iter()
    .map(|(name, input)| {
        (
            name.into(),
            Method {
                progress: None,
                mode: if name == "read" {
                    MethodMode::Subscription
                } else {
                    MethodMode::Mutation
                },
                input: input.into(),
                output: if name == "read" {
                    schemars::schema_for!(ReadFrame)
                } else {
                    schemars::schema_for!(FileResult)
                }
                .into(),
                resources: BTreeMap::new(),
            },
        )
    })
    .collect();
    methods.insert(
        "publishChange".into(),
        Method {
            progress: None,
            mode: MethodMode::Mutation,
            input: schemars::schema_for!(maka_fs_tools::publication::PublishChange).into(),
            output: schemars::schema_for!(maka_fs_tools::publication::PublicationResult).into(),
            resources: BTreeMap::from([(
                "content".into(),
                maka_plugin_core::contract::binary_resource_type().optional(),
            )]),
        },
    );
    Contract {
        name: CONTRACT_NAME.into(),
        version: CONTRACT_VERSION,
        transport: Transport::Remote,
        interface: Interface::Service { methods },
    }
}

pub fn native() -> maka_plugin_core::package::NativeDefinition {
    maka_plugin_core::package::NativeDefinition::new(
        IMPLEMENTATION,
        serde_json::json!({"type":"object","properties":{},"required":[],"additionalProperties":false}),
        [(EXPORT, contract())],
    )
}
