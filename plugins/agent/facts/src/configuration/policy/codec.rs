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

use super::*;
use crate::configuration::validation::{revision, text};
use serde_json::Value;
use std::collections::BTreeSet;

pub fn normalize_mutation(mut input: Value) -> Result<RuntimePolicyMutationInput, String> {
    integer_field(&mut input, "expectedRevision");
    if let Some(operation) = input.get_mut("operation")
        && operation.get("kind").and_then(Value::as_str) == Some("set_network_proxy")
        && let Some(value) = operation.get_mut("value")
    {
        integer_field(value, "port");
    }
    let mut input: RuntimePolicyMutationInput =
        serde_json::from_value(input).map_err(|e| e.to_string())?;
    revision(input.expected_revision, false)?;
    normalize_operation(&mut input.operation)?;
    Ok(input)
}

pub fn decode_canonical_snapshot(mut input: Value) -> Result<RuntimePolicySnapshot, String> {
    integer_field(&mut input, "revision");
    if let Some(value) = input
        .get_mut("policy")
        .and_then(|p| p.get_mut("networkProxy"))
    {
        integer_field(value, "port");
    }
    let mut snapshot: RuntimePolicySnapshot =
        serde_json::from_value(input.clone()).map_err(|e| e.to_string())?;
    revision(snapshot.revision, false)?;
    normalize_policy(&mut snapshot.policy)?;
    // Object key order is not semantic, including with serde_json/preserve_order.
    // Only integer spellings are normalized in the original comparison value;
    // dropped fields, trimming and subagent normalization must remain detectable.
    if serde_json::to_value(&snapshot).map_err(|e| e.to_string())? != input {
        return Err("runtime policy snapshot must be canonical".into());
    }
    Ok(snapshot)
}

pub(super) fn integer_field(value: &mut Value, key: &str) {
    if let Some(number) = value.get_mut(key)
        && let Some(float) = number.as_f64()
        && float >= 0.0
        && float <= crate::configuration::validation::MAX_SAFE_INTEGER as f64
        && float.fract() == 0.0
    {
        *number = Value::from(float as u64);
    }
}

fn normalize_policy(policy: &mut RuntimePolicy) -> Result<(), String> {
    policy.predictions.validate()?;
    proxy(&mut policy.network_proxy)?;
    shell(&mut policy.shell)?;
    external_agents(&policy.external_agents)?;
    Ok(())
}

fn normalize_operation(operation: &mut RuntimePolicyMutation) -> Result<(), String> {
    match operation {
        RuntimePolicyMutation::SetNetworkProxy { value } => proxy(value),
        RuntimePolicyMutation::SetShell { value } => shell(value),
        RuntimePolicyMutation::SetExternalAgents { value } => external_agents(value),
        RuntimePolicyMutation::SetPersonalization { .. }
        | RuntimePolicyMutation::PatchAgentSettings { .. }
        | RuntimePolicyMutation::SetMemory { .. }
        | RuntimePolicyMutation::SetWorkspaceInstructions { .. }
        | RuntimePolicyMutation::SetChatDefaults { .. }
        | RuntimePolicyMutation::SetDecisions { .. } => Ok(()),
    }
}
fn external_agents(value: &ExternalAgents) -> Result<(), String> {
    let executable = &value.antigravity.executable;

    if !executable.is_empty()
        && (!executable.starts_with('/') || executable.chars().any(|c| c <= '\u{1f}'))
    {
        return Err("Antigravity executable must be an absolute macOS path".into());
    }
    Ok(())
}
fn controls(value: &str) -> bool {
    value
        .chars()
        .any(|c| c <= '\u{1f}' || ('\u{7f}'..='\u{9f}').contains(&c))
}
pub(super) fn trim(value: &str) -> &str {
    // ECMAScript WhiteSpace + LineTerminator; Rust additionally trims U+0085.
    value.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}')
}
pub(super) fn proxy(value: &mut NetworkProxy) -> Result<(), String> {
    if controls(&value.host) {
        return Err("network proxy host contains controls".into());
    }
    value.host = trim(&value.host).into();
    if value.enabled && value.host.is_empty() {
        return Err("enabled proxy requires host".into());
    }
    if value.port == 0 {
        return Err("invalid proxy port".into());
    }

    for values in [&value.bypass_list, &value.auto_bypass_domains] {
        let mut seen = BTreeSet::new();
        for item in values {
            text(item)?;
            if !seen.insert(item) {
                return Err("duplicate proxy domain".into());
            }
        }
    }
    Ok(())
}
fn shell(value: &mut ShellPolicy) -> Result<(), String> {
    value.executable = trim(&value.executable).into();
    if controls(&value.executable)
        || (value.preference == ShellPreference::GitBash && value.executable.is_empty())
    {
        return Err("invalid shell executable".into());
    }
    Ok(())
}
