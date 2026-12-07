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

use crate::contract::{Workspace, WorkspaceAccess, WorkspacePermissions};
use maka_sandbox::workspace::{BindingRef, BindingStamp};
use serde::{Deserialize, Serialize};

pub const MAX_SESSION_SYSTEM_PROMPT_CHARS: usize = 32_000;

pub fn normalize_system_prompt(raw: Option<&str>) -> Result<Option<String>, &'static str> {
    let Some(value) = raw else {
        return Ok(None);
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > MAX_SESSION_SYSTEM_PROMPT_CHARS {
        return Err("agent_system_prompt_too_long");
    }
    Ok(Some(trimmed.to_owned()))
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StoredSessionConfiguration {
    #[serde(default)]
    pub incognito: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<crate::contract::BackendPreference>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_role: Option<crate::role::AppliedRole>,
    #[serde(default)]
    pub collaboration_mode: maka_agent_facts::execution::CollaborationMode,
    #[serde(default)]
    pub tools: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    pub title: String,
    pub title_is_manual: bool,
    #[serde(default)]
    pub pinned: bool,
    pub labels: Vec<String>,
    pub workspace: BindingRef,
    pub permissions: WorkspacePermissions,
    /// Native sandbox access captured before auto-promoting an external-agent session
    /// to full access, restored if the user switches the session back to a native model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_access_before_external: Option<WorkspaceAccess>,
    /// Local permission base. Resolve with the binding epoch before checking authority.
    #[serde(rename = "boundary_revision")]
    pub boundary_revision: u64,
}

/// Current workspace and permission authority resolved in the Session read's
/// database snapshot. Historical captured configurations must never be upgraded.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResolvedConfiguration {
    #[serde(default)]
    pub incognito: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<crate::contract::BackendPreference>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_role: Option<crate::role::AppliedRole>,
    #[serde(default)]
    pub collaboration_mode: maka_agent_facts::execution::CollaborationMode,
    #[serde(default)]
    pub tools: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    pub title: String,
    pub title_is_manual: bool,
    #[serde(default)]
    pub pinned: bool,
    pub labels: Vec<String>,
    pub workspace: Workspace,
    pub binding: BindingStamp,
    pub permissions: WorkspacePermissions,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_access_before_external: Option<WorkspaceAccess>,
    #[serde(rename = "boundary_revision")]
    pub boundary_revision: u64,
}

impl StoredSessionConfiguration {
    pub fn resolve(
        self,
        workspace: Workspace,
        stamp: BindingStamp,
    ) -> Result<ResolvedConfiguration, &'static str> {
        let boundary_revision = self
            .workspace
            .boundary_revision(self.boundary_revision, stamp)?;
        Ok(ResolvedConfiguration {
            incognito: self.incognito,
            parent_session_id: self.parent_session_id,
            backend: self.backend,
            applied_role: self.applied_role,
            collaboration_mode: self.collaboration_mode,
            tools: self.tools,
            compaction_prompt: self.compaction_prompt,
            system_prompt: self.system_prompt,
            title: self.title,
            title_is_manual: self.title_is_manual,
            pinned: self.pinned,
            labels: self.labels,
            workspace,
            binding: stamp,
            permissions: self.permissions,
            native_access_before_external: self.native_access_before_external,
            boundary_revision,
        })
    }
}

impl ResolvedConfiguration {
    pub fn permission_basis(&self) -> maka_sandbox::workspace::PermissionBasis {
        maka_sandbox::workspace::PermissionBasis {
            boundary_revision: self.boundary_revision,
            binding: self.binding,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_stored_json(extra: serde_json::Value) -> serde_json::Value {
        let mut base = serde_json::json!({
            "title": "Test",
            "titleIsManual": true,
            "labels": [],
            "workspace": { "id": "00000000-0000-4000-8000-000000000001", "permissionEpochAtAttach": 1, "metadataEpochAtAttach": 1 },
            "permissions": { "access": "workspace_write", "requestPermissions": false },
            "boundary_revision": 0
        });
        if let (Some(target), Some(add)) = (base.as_object_mut(), extra.as_object()) {
            for (k, v) in add {
                target.insert(k.clone(), v.clone());
            }
        }
        base
    }

    #[test]
    fn legacy_stored_configuration_without_system_prompt_deserializes() {
        let legacy = sample_stored_json(serde_json::json!({}));
        let decoded: StoredSessionConfiguration =
            serde_json::from_value(legacy).expect("legacy configuration must deserialize");
        assert_eq!(decoded.system_prompt, None);
        let reencoded = serde_json::to_value(&decoded).expect("serialize");
        assert!(
            reencoded.get("systemPrompt").is_none(),
            "None system_prompt must be omitted from JSON"
        );
    }

    #[test]
    fn stored_configuration_round_trips_system_prompt() {
        let json = sample_stored_json(serde_json::json!({
            "systemPrompt": "Always respond concisely in bullet points."
        }));
        let decoded: StoredSessionConfiguration =
            serde_json::from_value(json).expect("deserialize");
        assert_eq!(
            decoded.system_prompt.as_deref(),
            Some("Always respond concisely in bullet points.")
        );
        let reencoded = serde_json::to_value(&decoded).expect("serialize");
        assert_eq!(
            reencoded.get("systemPrompt").and_then(|v| v.as_str()),
            Some("Always respond concisely in bullet points.")
        );
    }

    #[test]
    fn normalize_system_prompt_trims_clears_and_bounds() {
        assert_eq!(normalize_system_prompt(None), Ok(None));
        assert_eq!(normalize_system_prompt(Some("")), Ok(None));
        assert_eq!(normalize_system_prompt(Some("   \n\t  ")), Ok(None));
        assert_eq!(
            normalize_system_prompt(Some("  Focus on Rust safety. \n")),
            Ok(Some("Focus on Rust safety.".to_owned()))
        );
        let exact = "a".repeat(MAX_SESSION_SYSTEM_PROMPT_CHARS);
        assert_eq!(normalize_system_prompt(Some(&exact)), Ok(Some(exact)));
        let exact_unicode = "中".repeat(MAX_SESSION_SYSTEM_PROMPT_CHARS);
        assert_eq!(
            normalize_system_prompt(Some(&exact_unicode)),
            Ok(Some(exact_unicode))
        );
        let too_long = "a".repeat(MAX_SESSION_SYSTEM_PROMPT_CHARS + 1);
        assert_eq!(
            normalize_system_prompt(Some(&too_long)),
            Err("agent_system_prompt_too_long")
        );
    }
}
