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

mod stage;
pub use stage::*;

use maka_plugin_core::contract::{Contract, Interface, Method, MethodMode, Transport};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "ComputerEvaluate")]
#[serde(deny_unknown_fields)]
pub struct Evaluate {
    pub code: String,
    /// Execution budget. Trusted consent and macOS/Windows native waits pause it.
    /// Ordinary asynchronous waits remain charged. Interrupted REPLs require reset.
    #[serde(default = "default_timeout")]
    #[schemars(range(min = 1))]
    pub timeout_ms: u64,
    /// Short, user-facing description of this call, in the user’s language.
    pub title: Option<String>,
}
fn default_timeout() -> u64 {
    30_000
}

pub fn validate(name: &str, input: &Value) -> Result<(), String> {
    match name {
        "cua_repl" => {
            let input: Evaluate =
                serde_json::from_value(input.clone()).map_err(|e| e.to_string())?;
            if input.timeout_ms == 0
                || std::time::Instant::now()
                    .checked_add(std::time::Duration::from_millis(input.timeout_ms))
                    .is_none()
            {
                return Err("Cua timeout_ms must be positive and representable".into());
            }
            Ok(())
        }
        "cua_reset" if input.as_object().is_some_and(|v| v.is_empty()) => Ok(()),
        _ => Err("unknown Computer Use tool or invalid input".into()),
    }
}

pub const IMPLEMENTATION: &str = "maka.workspace.computer";
pub const EXPORT: &str = "computer";

#[derive(Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ComputerConfiguration")]
pub struct Configuration {
    #[serde(default)]
    pub desktop: maka_capabilities::computer::Desktop,
    #[serde(default)]
    pub browsers: Vec<maka_capabilities::computer::BrowserConnection>,
    /// Explicit opt-in to recording computer output audio.
    #[serde(default)]
    pub audio: bool,
    /// Optional browser preparation allowed by Maka Host policy.
    ///
    /// This policy is captured for one activation. Updated configuration applies
    /// to new admissions after the replacement is ready; accepted work drains
    /// under its captured policy. Commit/adoption acknowledges desired input only.
    /// Old header removal and native cleanup require their own completion.
    #[serde(default)]
    pub browser_preparation: BrowserPreparation,
}

/// Maka Host policy for requesting or adopting optional browser preparations.
/// The raw fields are independently configurable. Effective Maka popup adoption
/// and relay use `popup || !request_headers.is_empty()` so headers can reach the
/// first request.
///
/// | `popup` | `request_headers` | Effective Maka popup adoption/relay |
/// | --- | --- | --- |
/// | `false` | empty | `false` |
/// | `true` | empty | `true` |
/// | `false` | nonempty | `true` |
/// | `true` | nonempty | `true` |
///
/// Defaults request neither preparation; they do not report native hook state.
/// Original full preparation may still run fixed preparers enabled natively.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ComputerBrowserPreparation")]
pub struct BrowserPreparation {
    /// Raw Maka opt-in for popup adoption and relay.
    ///
    /// Nonempty `request_headers` also enables effective Maka popup adoption and
    /// relay, even when this raw flag is `false`.
    ///
    /// `false` or omitting an enable call does not confirm that Original page
    /// hooks are off. No native popup-state query or disable RPC is established.
    pub popup: bool,
    /// Request headers passed to the native browser preparation boundary.
    ///
    /// A nonempty list also enables effective Maka popup adoption and relay so
    /// headers can reach the first request.
    ///
    /// An empty list alone does not confirm that existing native hooks are off.
    /// An explicitly submitted empty list needs an actual disable acknowledgement;
    /// leaving the default empty list unsubmitted provides no such confirmation.
    pub request_headers: Vec<BrowserPreparationHeader>,
}

/// A request header selected by Maka Host browser preparation policy.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ComputerBrowserPreparationHeader")]
pub struct BrowserPreparationHeader {
    /// Header name validated by the native browser provider.
    pub name: String,
    /// Header value validated by the native browser provider.
    pub value: String,
}

#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "ComputerReplState")]
pub enum ReplState {
    Fresh,
    Ready,
    ResetRequired,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "ComputerResult")]
pub enum ResultValue {
    /// Immutable output in this original invocation's Session/Turn. The explicit
    /// Agent output projection consumes it; the identifier is not a read grant.
    Completed {
        artifact: String,
        state: ReplState,
    },
    Failed {
        message: String,
        state: ReplState,
    },
}

pub fn target() -> maka_agent_facts::interaction::GrantTarget {
    use maka_agent_facts::interaction::{GrantCapability, GrantScope, GrantTarget};
    GrantTarget {
        provider_id: "maka_workspace_computer".into(),
        contract_id: "maka_workspace_computer_v1".into(),
        server_id: "maka_workspace_computer".into(),
        tool_name: "cua_repl".into(),
        capability: GrantCapability::ComputerUse,
        scope: GrantScope::Capability {},
    }
}

pub fn audio_target() -> maka_agent_facts::interaction::GrantTarget {
    maka_agent_facts::interaction::GrantTarget {
        capability: maka_agent_facts::interaction::GrantCapability::ComputerAudio,
        ..target()
    }
}

pub fn is_browser_target(candidate: &maka_agent_facts::interaction::GrantTarget) -> bool {
    is_browser_origin_target(
        candidate,
        maka_agent_facts::interaction::GrantCapability::Browser,
    )
}

/// Match independent browsing-history consent for the actual selected profile.
pub fn is_browser_history_target(candidate: &maka_agent_facts::interaction::GrantTarget) -> bool {
    use maka_agent_facts::interaction::{GrantCapability, GrantScope};
    let mut expected = target();
    expected.capability = GrantCapability::BrowserHistory;
    expected.scope = candidate.scope.clone();
    candidate == &expected
        && matches!(&candidate.scope,
        GrantScope::BrowserProfile { browser_id, generation }
            if !browser_id.is_empty() && !generation.is_empty())
        && candidate.validate().is_ok()
}

/// Recognize file download consent from the original Computer Use producer.
pub fn is_browser_download_target(candidate: &maka_agent_facts::interaction::GrantTarget) -> bool {
    is_browser_origin_target(
        candidate,
        maka_agent_facts::interaction::GrantCapability::BrowserDownload,
    )
}

/// Recognize file upload consent from the original Computer Use producer.
pub fn is_browser_upload_target(candidate: &maka_agent_facts::interaction::GrantTarget) -> bool {
    is_browser_origin_target(
        candidate,
        maka_agent_facts::interaction::GrantCapability::BrowserUpload,
    )
}

fn is_browser_origin_target(
    candidate: &maka_agent_facts::interaction::GrantTarget,
    capability: maka_agent_facts::interaction::GrantCapability,
) -> bool {
    use maka_agent_facts::interaction::GrantScope;
    if candidate.validate().is_err()
        || candidate.capability != capability
        || !matches!(candidate.scope, GrantScope::BrowserOrigin { .. })
    {
        return false;
    }
    let mut expected = target();
    expected.capability = capability;
    expected.scope = candidate.scope.clone();
    candidate == &expected
}

pub fn configuration_schema() -> Value {
    schemars::schema_for!(Configuration).into()
}
pub fn contract() -> Contract {
    let empty = serde_json::json!({"type":"object","properties":{},"additionalProperties":false});
    Contract {
        name: "maka.workspace.Computer".into(),
        version: 1,
        transport: Transport::Remote,
        interface: Interface::Service {
            methods: BTreeMap::from([
                stage::method::<WatchStage, StageSnapshot>("watchStage", MethodMode::Subscription),
                stage::method::<WatchFrames, FrameNotice>("watchFrames", MethodMode::Subscription),
                stage::method::<ReadFrame, FrameResult>("readFrame", MethodMode::Query),
                stage::method::<PresentTarget, PresentationResult>(
                    "presentTarget",
                    MethodMode::Mutation,
                ),
                (
                    "evaluate".into(),
                    Method {
                        mode: MethodMode::Mutation,
                        input: schemars::schema_for!(Evaluate).into(),
                        output: schemars::schema_for!(ResultValue).into(),
                        progress: None,
                        resources: BTreeMap::new(),
                    },
                ),
                (
                    "reset".into(),
                    Method {
                        mode: MethodMode::Mutation,
                        input: empty.clone().into(),
                        output: schemars::schema_for!(ResultValue).into(),
                        progress: None,
                        resources: BTreeMap::new(),
                    },
                ),
                (
                    "state".into(),
                    Method {
                        mode: MethodMode::Query,
                        input: empty.clone().into(),
                        output: schemars::schema_for!(ReplState).into(),
                        progress: None,
                        resources: BTreeMap::new(),
                    },
                ),
            ]),
        },
    }
}
pub fn native() -> maka_plugin_core::package::NativeDefinition {
    maka_plugin_core::package::NativeDefinition::new(
        IMPLEMENTATION,
        configuration_schema(),
        [(EXPORT, contract())],
    )
}
