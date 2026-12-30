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

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::executor::NativeRuntime;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "AgentExternalAgentsRead")]
pub struct ExternalAgentsRead {
    #[serde(default)]
    pub inspect: bool,
    #[serde(default)]
    pub refresh: bool,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentExternalAgents")]
pub struct ExternalAgents {
    pub target: ConfigurationTarget,
    pub configured: bool,
    pub runtimes: Vec<RuntimeOption>,
    pub state: ExternalAgentsState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentExternalRuntimeKind")]
pub enum RuntimeKind {
    Native,
    Acp,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentExternalRuntimeOption")]
pub struct RuntimeOption {
    pub id: String,
    pub name: String,
    pub kind: RuntimeKind,
    pub enabled: bool,
    pub usage_limits: bool,
}

pub fn runtime_options(
    configuration: Option<&crate::executor::ExternalConfiguration>,
) -> Vec<RuntimeOption> {
    let mut options: Vec<RuntimeOption> = NativeRuntime::ALL
        .into_iter()
        .map(|runtime| RuntimeOption {
            id: runtime.as_str().into(),
            name: runtime.name().into(),
            kind: RuntimeKind::Native,
            enabled: configuration
                .is_some_and(|configuration| configuration.runtimes.enabled(runtime)),
            usage_limits: runtime.reports_usage_limits(),
        })
        .collect();
    if let Some(configuration) = configuration {
        for (id, agent) in &configuration.acp_agents {
            options.push(RuntimeOption {
                id: id.clone(),
                name: agent.name.clone(),
                kind: RuntimeKind::Acp,
                enabled: agent.enabled,
                usage_limits: false,
            });
        }
    }
    options
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "AgentExternalUsageLimitsRead")]
pub struct ExternalUsageLimitsRead {
    pub runtime: String,
    #[serde(default)]
    pub refresh: bool,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "AgentExternalUsageLimits")]
pub enum ExternalUsageLimits {
    Ready {
        limits: Vec<maka_agent_ports::provider::UsageLimit>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        refreshing: bool,
    },
    Unsupported,
    Unavailable,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentExternalAgentsTarget")]
pub struct ConfigurationTarget {
    pub source: crate::contract::DataSource,
    pub path: Vec<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "AgentExternalAgentsState")]
pub enum ExternalAgentsState {
    Disabled,
    Enabled,
    WorkspaceRequired,
    Unavailable { message: String },
    Ready { runtimes: Vec<RuntimeRecord> },
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentExternalRuntime")]
pub struct RuntimeRecord {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol_version: Option<String>,
    #[serde(default)]
    pub usage_limits: bool,
    pub installation: Installation,
    pub authentication: Authentication,
    pub models: Models,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "AgentExternalInstallation")]
pub enum Installation {
    Available {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<String>,
    },
    NotFound,
    Unsupported {
        detail: String,
    },
    Error {
        detail: String,
    },
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "AgentExternalAuthentication")]
pub enum Authentication {
    Authenticated {
        source: String,
    },
    Unauthenticated {
        source: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    Unsupported,
    Unknown {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        configured: Option<Vec<String>>,
    },
    Error {
        detail: String,
    },
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "AgentExternalModels")]
pub enum Models {
    Ready {
        count: usize,
    },
    Unauthenticated {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    Unsupported {
        detail: String,
    },
    Unavailable,
    Error {
        detail: String,
    },
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "AgentExternalAcpCandidatesRead")]
pub struct ExternalAcpCandidatesRead {
    #[serde(default)]
    pub probe: bool,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentExternalAcpCandidates")]
pub struct ExternalAcpCandidates {
    pub candidates: Vec<ExternalAcpCandidate>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentExternalAcpCandidate")]
pub struct ExternalAcpCandidate {
    pub name: String,
    pub executable: String,
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configured_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentExternalAcpTestRead")]
pub struct ExternalAcpTestRead {
    #[schemars(schema_with = "crate::executor::non_empty_text_schema")]
    pub executable: String,
    #[serde(default)]
    #[schemars(schema_with = "crate::executor::command_args_schema")]
    pub args: Vec<String>,
    #[serde(default)]
    #[schemars(schema_with = "crate::executor::command_env_schema")]
    pub env: BTreeMap<String, String>,
}

impl ExternalAcpTestRead {
    pub fn validate(&self) -> Result<(), String> {
        crate::executor::validate_command_fields(&self.executable, &self.args, &self.env).map_err(
            |err| match err {
                crate::executor::CommandFieldError::Executable => {
                    "Executable command is invalid".into()
                }
                crate::executor::CommandFieldError::Args => {
                    "Executable arguments are invalid".into()
                }
                crate::executor::CommandFieldError::Env => {
                    "Environment variables are invalid".into()
                }
            },
        )
    }

    pub fn as_command(&self) -> crate::executor::NativeCommand {
        crate::executor::NativeCommand {
            executable: self.executable.trim().to_owned(),
            args: self.args.clone(),
            env: self.env.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "AgentExternalAcpTestResult")]
pub enum ExternalAcpTestResult {
    Connected {
        #[serde(rename = "protocolVersion")]
        protocol_version: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
    },
    NotFound,
    Unsupported {
        detail: String,
    },
    Failed {
        detail: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(executable: &str) -> ExternalAcpTestRead {
        ExternalAcpTestRead {
            executable: executable.into(),
            args: Vec::new(),
            env: BTreeMap::new(),
        }
    }

    #[test]
    fn validate_rejects_blank_control_and_nul_inputs() {
        assert!(read("agent").validate().is_ok());
        assert!(read("").validate().is_err());
        assert!(read("   ").validate().is_err());
        assert!(read("agent\n").validate().is_err());
        assert!(read("ag\u{7}ent").validate().is_err());

        let mut args = read("agent");
        args.args = vec!["ok".into(), "with\u{0}nul".into()];
        assert!(args.validate().is_err());

        let mut env = read("agent");
        env.env.insert("KEY\u{0}".into(), "value".into());
        assert!(env.validate().is_err());
        let mut env = read("agent");
        env.env.insert("KEY".into(), "va\u{0}lue".into());
        assert!(env.validate().is_err());
        let mut env = read("agent");
        env.env.insert("=KEY".into(), "value".into());
        assert!(env.validate().is_err());
        let mut env = read("agent");
        env.env.insert("  ".into(), "value".into());
        assert!(env.validate().is_err());
        let mut env = read("agent");
        env.env.insert("KEY\u{1}".into(), "value".into());
        assert!(env.validate().is_err());
    }

    #[test]
    fn validate_accepts_valid_inputs() {
        let mut input = read("  agent  ");
        input.args = vec!["--acp".into(), "with space".into()];
        input.env.insert("MOCK_KEY".into(), "mock-value".into());
        input.env.insert("OTHER".into(), String::new());
        assert!(input.validate().is_ok());
        assert_eq!(input.as_command().executable, "agent");
        assert_eq!(input.as_command().args, vec!["--acp", "with space"]);
        assert_eq!(
            input.as_command().env.get("MOCK_KEY").map(String::as_str),
            Some("mock-value")
        );
    }
}
