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

use maka_agent_ports::executor::Outcome;
use maka_plugin_core::contract::{Contract, Interface, Method, MethodMode, Transport};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
pub mod setup;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentServiceExecutor")]
pub struct ServiceExecutor {
    #[schemars(regex(pattern = "^[a-zA-Z][a-zA-Z0-9._:-]*$"))]
    pub name: String,
    #[schemars(length(min = 1))]
    pub import: String,
    /// Exact member of the explicitly bound import, never a discovery index.
    #[serde(default)]
    pub member: usize,
    #[serde(default)]
    pub setup: Option<setup::Binding>,
}
pub use maka_agent_facts::executor::Selection;
/// Explicit opt-in to native CLI and custom external ACP agents' full-access permissions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentExternalConfiguration")]
pub struct ExternalConfiguration {
    #[serde(default)]
    pub runtimes: NativeRuntimeSwitches,
    #[serde(default)]
    pub commands: NativeCommands,
    #[serde(default)]
    #[schemars(extend("propertyNames" = {
        "type": "string",
        "minLength": 1,
        "maxLength": 64,
        "pattern": "^[A-Za-z0-9][A-Za-z0-9._:-]*$",
        "not": { "enum": ["antigravity", "codex", "claude"] }
    }))]
    pub acp_agents: BTreeMap<String, CustomAcpAgent>,
}
impl ExternalConfiguration {
    pub fn enabled_runtimes(&self) -> impl Iterator<Item = NativeRuntime> + '_ {
        NativeRuntime::ALL
            .into_iter()
            .filter(|runtime| self.runtimes.enabled(*runtime))
    }
    pub fn enabled_acp_agents(&self) -> impl Iterator<Item = (&str, &CustomAcpAgent)> + '_ {
        self.acp_agents
            .iter()
            .filter(|(_, agent)| agent.enabled)
            .map(|(id, agent)| (id.as_str(), agent))
    }
    pub fn has_enabled_runtime(&self) -> bool {
        self.enabled_runtimes().next().is_some() || self.enabled_acp_agents().next().is_some()
    }
    pub fn command(&self, runtime: NativeRuntime) -> Option<&NativeCommand> {
        match runtime {
            NativeRuntime::Antigravity => self.commands.antigravity.as_ref(),
            NativeRuntime::Codex => self.commands.codex.as_ref(),
            NativeRuntime::Claude => self.commands.claude.as_ref(),
        }
    }
    pub fn acp_agent(&self, id: &str) -> Option<&CustomAcpAgent> {
        self.acp_agents.get(id)
    }
    pub fn runtime_enabled(&self, runtime: &ExternalRuntime) -> bool {
        match runtime {
            ExternalRuntime::Native(native) => self.runtimes.enabled(*native),
            ExternalRuntime::Acp(id) => self.acp_agents.get(id).is_some_and(|agent| agent.enabled),
        }
    }
}

fn default_custom_acp_enabled() -> bool {
    true
}

pub(crate) fn non_empty_text_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": "string",
        "minLength": 1,
        "pattern": r"^[^\u0000-\u001f\u007f-\u009f]*[^\s\u0000-\u001f\u007f-\u009f][^\u0000-\u001f\u007f-\u009f]*$"
    })
}

pub(crate) fn command_args_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": "array",
        "items": {
            "type": "string",
            "pattern": r"^[^\u0000]*$"
        }
    })
}

pub(crate) fn command_env_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": "object",
        "propertyNames": {
            "type": "string",
            "pattern": r"^[^=\u0000-\u001f\u007f-\u009f]*[^\s=\u0000-\u001f\u007f-\u009f][^=\u0000-\u001f\u007f-\u009f]*$"
        },
        "additionalProperties": {
            "type": "string",
            "pattern": r"^[^\u0000]*$"
        }
    })
}

pub(crate) enum CommandFieldError {
    Executable,
    Args,
    Env,
}

pub(crate) fn validate_command_fields(
    executable: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
) -> Result<(), CommandFieldError> {
    if executable.trim().is_empty() || executable.chars().any(char::is_control) {
        return Err(CommandFieldError::Executable);
    }
    if args.iter().any(|arg| arg.contains('\0')) {
        return Err(CommandFieldError::Args);
    }
    for (key, value) in env {
        if key.trim().is_empty()
            || key.contains('=')
            || key.chars().any(char::is_control)
            || value.contains('\0')
        {
            return Err(CommandFieldError::Env);
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentCustomAcpAgent")]
pub struct CustomAcpAgent {
    #[schemars(schema_with = "non_empty_text_schema")]
    pub name: String,
    #[serde(default = "default_custom_acp_enabled")]
    pub enabled: bool,
    #[schemars(schema_with = "non_empty_text_schema")]
    pub executable: String,
    #[serde(default)]
    #[schemars(schema_with = "command_args_schema")]
    pub args: Vec<String>,
    #[serde(default)]
    #[schemars(schema_with = "command_env_schema")]
    pub env: BTreeMap<String, String>,
}
impl CustomAcpAgent {
    pub fn as_command(&self) -> NativeCommand {
        NativeCommand {
            executable: self.executable.clone(),
            args: self.args.clone(),
            env: self.env.clone(),
        }
    }
    pub fn validate(&self, id: &str) -> Result<(), String> {
        validate_custom_acp_id(id)?;
        if self.name.trim().is_empty() || self.name.chars().any(char::is_control) {
            return Err(format!(
                "Custom ACP agent '{id}' requires a valid display name"
            ));
        }
        validate_command_fields(&self.executable, &self.args, &self.env).map_err(|err| match err {
            CommandFieldError::Executable => {
                format!("Custom ACP agent '{id}' requires a valid executable")
            }
            CommandFieldError::Args => {
                format!("Custom ACP agent '{id}' contains an invalid argument")
            }
            CommandFieldError::Env => {
                format!("Custom ACP agent '{id}' contains an invalid environment variable")
            }
        })
    }
}

pub fn validate_custom_acp_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > 64 {
        return Err("Custom ACP agent id must be 1 to 64 characters".into());
    }
    if id.parse::<NativeRuntime>().is_ok() {
        return Err(format!(
            "Custom ACP agent id '{id}' is reserved for a built-in runtime"
        ));
    }
    if !id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte))
    {
        return Err(format!("Invalid custom ACP agent id '{id}'"));
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ExternalRuntime {
    Native(NativeRuntime),
    Acp(String),
}
impl Serialize for ExternalRuntime {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}
impl ExternalRuntime {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Native(native) => native.as_str(),
            Self::Acp(id) => id.as_str(),
        }
    }
    pub fn parse(value: &str) -> Result<Self, String> {
        if let Ok(native) = value.parse::<NativeRuntime>() {
            return Ok(Self::Native(native));
        }
        validate_custom_acp_id(value)?;
        Ok(Self::Acp(value.to_owned()))
    }
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentNativeRuntime")]
pub enum NativeRuntime {
    Antigravity,
    Codex,
    Claude,
}
impl NativeRuntime {
    pub const ALL: [Self; 3] = [Self::Antigravity, Self::Codex, Self::Claude];
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Antigravity => "antigravity",
            Self::Codex => "codex",
            Self::Claude => "claude",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Antigravity => "Antigravity",
            Self::Codex => "Codex",
            Self::Claude => "Claude Code",
        }
    }
    pub fn executable(self) -> &'static str {
        match self {
            Self::Antigravity => "agy",
            Self::Codex => "codex",
            Self::Claude => "claude",
        }
    }
    pub fn reports_usage_limits(self) -> bool {
        matches!(self, Self::Antigravity)
    }
}
impl std::str::FromStr for NativeRuntime {
    type Err = String;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|runtime| runtime.as_str() == value)
            .ok_or_else(|| format!("unsupported native runtime: {value}"))
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentNativeRuntimeSwitches")]
pub struct NativeRuntimeSwitches {
    #[serde(default)]
    pub antigravity: bool,
    #[serde(default)]
    pub codex: bool,
    #[serde(default)]
    pub claude: bool,
}
impl NativeRuntimeSwitches {
    pub fn enabled(&self, runtime: NativeRuntime) -> bool {
        match runtime {
            NativeRuntime::Antigravity => self.antigravity,
            NativeRuntime::Codex => self.codex,
            NativeRuntime::Claude => self.claude,
        }
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentNativeCommands")]
pub struct NativeCommands {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub antigravity: Option<NativeCommand>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex: Option<NativeCommand>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude: Option<NativeCommand>,
}
/// Ordinary launch overrides. Authentication remains in the native CLI login store.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentNativeCommand")]
pub struct NativeCommand {
    #[schemars(length(min = 1))]
    pub executable: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

/// Observations and text; immutable attachments travel in the actual request resources.
/// No path, invocation or conversation key is authority.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ExecutorExecute")]
pub struct Execute {
    pub task_id: maka_agent_facts::durable::ExternalTaskId,
    #[serde(
        default,
        skip_serializing_if = "maka_agent_facts::language::Language::is_english"
    )]
    pub language: maka_agent_facts::language::Language,
    pub execution: maka_agent_facts::durable::ExecutionIdentity,
    #[schemars(length(min = 1))]
    pub conversation_key: String,
    pub message: String,
    #[schemars(length(min = 1))]
    pub cwd: String,
    pub instructions: Option<String>,
    pub settings: maka_agent_facts::executor::Settings,
}
/// A provider-owned append-only output record. `index` is zero based.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ExecutorIndexedOutput")]
pub struct IndexedOutput {
    pub index: u64,
    pub output: maka_agent_facts::executor::Output,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "ExecutorTaskState")]
pub enum TaskState {
    Running,
    /// The original task may still exist. This never permits a new execute.
    Unknown {
        diagnostic: String,
    },
    Closed {
        outcome: Outcome,
    },
}

/// Read only the exact provider task. A cursor requests output from that index;
/// no cursor observes headers only, with no output reads. Never starts a job.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ExecutorObserve")]
pub struct Observe {
    pub task_id: maka_agent_facts::durable::ExternalTaskId,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub after_index: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "ExecutorTaskObservation")]
pub enum TaskObservation {
    /// Absence is not proof that the original job never ran.
    Missing,
    Found {
        task_id: maka_agent_facts::durable::ExternalTaskId,
        /// Exclusive item count represented by this page; zero for header-only observation.
        observed: u64,
        has_more: bool,
        #[schemars(length(max = 256))]
        outputs: Vec<IndexedOutput>,
        state: TaskState,
        cleanup: maka_plugin_core::operation::OperationCleanup,
    },
}

pub fn contract() -> Contract {
    Contract {
        name: "maka.agent.Executor".into(),
        version: 2,
        transport: Transport::Remote,
        interface: Interface::Service {
            methods: BTreeMap::from([
                (
                    "execute".into(),
                    Method {
                        progress: Some(schemars::schema_for!(IndexedOutput).into()),
                        mode: MethodMode::Mutation,
                        input: schemars::schema_for!(Execute).into(),
                        output: schemars::schema_for!(Outcome).into(),
                        resources: BTreeMap::from([(
                            "attachments".into(),
                            maka_plugin_core::contract::binary_resource_type().optional(),
                        )]),
                    },
                ),
                (
                    "observe".into(),
                    Method {
                        progress: None,
                        mode: MethodMode::Subscription,
                        input: schemars::schema_for!(Observe).into(),
                        output: schemars::schema_for!(TaskObservation).into(),
                        resources: BTreeMap::new(),
                    },
                ),
            ]),
        },
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AttachmentMetadata {
    pub name: String,
    pub mime_type: String,
    pub bytes: u64,
    pub digest: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn custom_acp_schema_rejects_invalid_keys_and_values_before_activation() {
        let schema = serde_json::to_value(schemars::schema_for!(ExternalConfiguration)).unwrap();
        let validator = jsonschema::validator_for(&schema).expect("compile external schema");

        assert!(validator.is_valid(&json!({
            "acpAgents": {
                "my-agent_1": {
                    "name": "My Agent",
                    "enabled": true,
                    "executable": "C:\\Program Files\\Agent\\agent.exe",
                    "args": ["--acp"],
                    "env": { "API_KEY": "line1\nline2 " }
                }
            }
        })));

        for bad in [
            json!({"acpAgents": {"codex": {"name": "X", "executable": "x"}}}),
            json!({"acpAgents": {"claude": {"name": "X", "executable": "x"}}}),
            json!({"acpAgents": {"antigravity": {"name": "X", "executable": "x"}}}),
            json!({"acpAgents": {"-bad": {"name": "X", "executable": "x"}}}),
            json!({"acpAgents": {"ok": {"name": "   ", "executable": "x"}}}),
            json!({"acpAgents": {"ok": {"name": "X", "executable": "a\nb"}}}),
            json!({"acpAgents": {"ok": {"name": "X", "executable": "x", "args": ["a\u{0000}b"]}}}),
            json!({"acpAgents": {"ok": {"name": "X", "executable": "x", "env": {"A=B": "1"}}}}),
            json!({"acpAgents": {"ok": {"name": "X", "executable": "x", "env": {"A": "1\u{0000}2"}}}}),
            json!({"acpAgents": {"ok": {"name": "Bad\u{0081}Name", "executable": "x"}}}),
            json!({"acpAgents": {"ok": {"name": "X", "executable": "x\u{0085}"}}}),
            json!({"acpAgents": {"ok": {"name": "X", "executable": "x", "env": {"A\u{0090}B": "1"}}}}),
        ] {
            assert!(!validator.is_valid(&bad), "schema should reject {bad}");
        }
    }

    #[test]
    fn external_runtime_map_serialization_matches_legacy_native_runtime_order() {
        let cmd = |exe: &str| NativeCommand {
            executable: exe.into(),
            args: Vec::new(),
            env: BTreeMap::new(),
        };
        let legacy: BTreeMap<NativeRuntime, NativeCommand> = BTreeMap::from([
            (NativeRuntime::Codex, cmd("codex")),
            (NativeRuntime::Claude, cmd("claude")),
        ]);
        let current: BTreeMap<ExternalRuntime, NativeCommand> = BTreeMap::from([
            (ExternalRuntime::Native(NativeRuntime::Codex), cmd("codex")),
            (
                ExternalRuntime::Native(NativeRuntime::Claude),
                cmd("claude"),
            ),
        ]);
        assert_eq!(
            serde_json::to_vec(&legacy).unwrap(),
            serde_json::to_vec(&current).unwrap()
        );
    }
}
