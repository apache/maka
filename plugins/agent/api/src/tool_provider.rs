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

//! Generic service contract allowing any Host plugin (JS or Native) to expose
//! Agent tools with session and workspace context.

use maka_plugin_core::contract::{Contract, Interface, Method, MethodMode, Transport};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const CONTRACT_NAME: &str = "maka.agent.ToolProvider";
pub const IMPORT: &str = "toolProviders";

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentToolProviderListInput")]
pub struct ListToolsInput {}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentToolProviderTool")]
pub struct ProvidedTool {
    #[schemars(length(min = 1))]
    pub name: String,
    #[schemars(length(min = 1))]
    pub description: String,
    pub input_schema: Value,
    #[serde(default = "default_true")]
    pub nestable: bool,
    #[serde(default)]
    pub parallel: bool,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presentation: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentToolProviderListOutput")]
pub struct ListToolsOutput {
    pub tools: Vec<ProvidedTool>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentToolProviderCallInput")]
pub struct CallToolInput {
    #[schemars(length(min = 1))]
    pub name: String,
    pub arguments: Value,
    #[schemars(length(min = 1))]
    pub session_id: String,
    #[serde(default)]
    pub workspace_path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentToolProviderImage")]
pub struct ToolImageOutput {
    #[schemars(length(min = 1))]
    pub data: String,
    #[schemars(length(min = 1))]
    pub mime_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<maka_agent_facts::tool_output::ImageDetail>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentToolProviderCallOutput")]
pub struct CallToolOutput {
    pub content: Value,
    #[serde(default)]
    pub is_error: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ToolImageOutput>,
}

pub fn contract() -> Contract {
    let method = |mode, input: Value, output: Value| Method {
        mode,
        progress: None,
        input: input.into(),
        output: output.into(),
        resources: BTreeMap::new(),
    };
    Contract {
        name: CONTRACT_NAME.into(),
        version: 1,
        transport: Transport::Remote,
        interface: Interface::Service {
            methods: BTreeMap::from([
                (
                    "listTools".into(),
                    method(
                        MethodMode::Query,
                        serde_json::to_value(schemars::schema_for!(ListToolsInput))
                            .expect("listTools input schema"),
                        serde_json::to_value(schemars::schema_for!(ListToolsOutput))
                            .expect("listTools output schema"),
                    ),
                ),
                (
                    "callTool".into(),
                    method(
                        MethodMode::Mutation,
                        serde_json::to_value(schemars::schema_for!(CallToolInput))
                            .expect("callTool input schema"),
                        serde_json::to_value(schemars::schema_for!(CallToolOutput))
                            .expect("callTool output schema"),
                    ),
                ),
            ]),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgraded_contract_accepts_legacy_tool_provider_without_new_optional_fields() {
        #[derive(Serialize, Deserialize, JsonSchema)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct LegacyProvidedTool {
            #[schemars(length(min = 1))]
            name: String,
            #[schemars(length(min = 1))]
            description: String,
            input_schema: Value,
            #[serde(default = "default_true")]
            nestable: bool,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            presentation: Option<String>,
        }
        #[derive(Serialize, Deserialize, JsonSchema)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct LegacyListToolsOutput {
            tools: Vec<LegacyProvidedTool>,
        }
        #[derive(Serialize, Deserialize, JsonSchema)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct LegacyCallToolOutput {
            content: Value,
            #[serde(default)]
            is_error: bool,
        }

        let method = |mode, input: Value, output: Value| Method {
            mode,
            progress: None,
            input: input.into(),
            output: output.into(),
            resources: BTreeMap::new(),
        };
        let legacy = Contract {
            name: CONTRACT_NAME.into(),
            version: 1,
            transport: Transport::Remote,
            interface: Interface::Service {
                methods: BTreeMap::from([
                    (
                        "listTools".into(),
                        method(
                            MethodMode::Query,
                            serde_json::to_value(schemars::schema_for!(ListToolsInput)).unwrap(),
                            serde_json::to_value(schemars::schema_for!(LegacyListToolsOutput))
                                .unwrap(),
                        ),
                    ),
                    (
                        "callTool".into(),
                        method(
                            MethodMode::Mutation,
                            serde_json::to_value(schemars::schema_for!(CallToolInput)).unwrap(),
                            serde_json::to_value(schemars::schema_for!(LegacyCallToolOutput))
                                .unwrap(),
                        ),
                    ),
                ]),
            },
        };
        assert!(contract().accepts(&legacy));
    }
}
