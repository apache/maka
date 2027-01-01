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

use crate::contract::{HostCapabilities, Workspace, WorkspaceAccess, WorkspacePermissions};
use maka_sandbox::workspace::{BindingRef, BindingStamp};
use serde::{Deserialize, Serialize};

pub fn normalize_system_prompt(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StoredSessionConfiguration {
    #[serde(default)]
    pub incognito: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_room: Option<crate::contract::HomeRoomRef>,
    /// The schedule that opened this conversation for one of its checks. Set only at creation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule_id: Option<String>,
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
    #[serde(
        default = "HostCapabilities::all",
        skip_serializing_if = "HostCapabilities::is_all"
    )]
    pub host_capabilities: HostCapabilities,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_capability_ceiling: Option<HostCapabilities>,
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
    pub home_room: Option<crate::contract::HomeRoomRef>,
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
    #[serde(
        default = "HostCapabilities::all",
        skip_serializing_if = "HostCapabilities::is_all"
    )]
    pub host_capabilities: HostCapabilities,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_capability_ceiling: Option<HostCapabilities>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_access_before_external: Option<WorkspaceAccess>,
    #[serde(rename = "boundary_revision")]
    pub boundary_revision: u64,
}

impl StoredSessionConfiguration {
    pub fn is_external(&self) -> bool {
        self.backend
            .as_ref()
            .is_some_and(crate::contract::BackendPreference::is_external)
    }

    pub fn effective_access(&self) -> WorkspaceAccess {
        if self.is_external() {
            WorkspaceAccess::DangerFullAccess
        } else {
            self.permissions.access
        }
    }

    pub fn effective_host_capabilities(&self) -> HostCapabilities {
        if self.effective_access() == WorkspaceAccess::ReadOnly {
            return HostCapabilities::default();
        }
        self.host_capabilities.intersect(
            self.host_capability_ceiling
                .unwrap_or(HostCapabilities::ALL),
        )
    }

    pub fn resolve(
        self,
        workspace: Workspace,
        stamp: BindingStamp,
    ) -> Result<ResolvedConfiguration, &'static str> {
        let boundary_revision = self
            .workspace
            .boundary_revision(self.boundary_revision, stamp)?;
        let host_capabilities = self.effective_host_capabilities();
        let is_external = self.is_external();
        let mut permissions = self.permissions;
        let mut native_access_before_external = self.native_access_before_external;
        if is_external && permissions.access != WorkspaceAccess::DangerFullAccess {
            native_access_before_external.get_or_insert(permissions.access);
            permissions.access = WorkspaceAccess::DangerFullAccess;
        }
        Ok(ResolvedConfiguration {
            host_capabilities,
            host_capability_ceiling: self.host_capability_ceiling,
            incognito: self.incognito,
            parent_session_id: self.parent_session_id,
            home_room: self.home_room,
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
            permissions,
            native_access_before_external,
            boundary_revision,
        })
    }
}

impl ResolvedConfiguration {
    pub fn allows_tool(&self, name: &str) -> bool {
        let enabled = match name {
            "Desktop" => self.host_capabilities.desktop,
            "Browser" => self.host_capabilities.browser,
            _ => true,
        };
        enabled
            && self
                .tools
                .as_ref()
                .is_none_or(|tools| tools.iter().any(|tool| tool == name))
    }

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
    fn host_capabilities_default_on_respect_explicit_off_ceiling_tools_and_read_only() {
        let mut stored: StoredSessionConfiguration = serde_json::from_value(sample_stored_json(
            serde_json::json!({"tools": ["Desktop", "Browser"]}),
        ))
        .unwrap();
        let resolve = |configuration: StoredSessionConfiguration| {
            let stamp = BindingStamp {
                id: configuration.workspace.id,
                permission_epoch: 1,
            };
            configuration
                .resolve(
                    Workspace {
                        path: "/project".into(),
                        project_id: None,
                        worktree: None,
                    },
                    stamp,
                )
                .unwrap()
        };
        assert!(resolve(stored.clone()).allows_tool("Desktop"));
        assert!(resolve(stored.clone()).allows_tool("Browser"));

        stored.permissions.access = WorkspaceAccess::DangerFullAccess;
        stored.host_capabilities = HostCapabilities::NONE;
        assert!(!resolve(stored.clone()).allows_tool("Desktop"));
        assert!(!resolve(stored.clone()).allows_tool("Browser"));
        let serialized = serde_json::to_value(&stored).unwrap();
        assert_eq!(
            serialized["hostCapabilities"],
            serde_json::json!({"desktop": false, "browser": false})
        );

        stored.permissions.access = WorkspaceAccess::WorkspaceWrite;
        stored.host_capabilities = HostCapabilities::ALL;
        stored.host_capability_ceiling = Some(HostCapabilities {
            desktop: false,
            browser: true,
        });
        let limited = resolve(stored.clone());
        assert!(!limited.allows_tool("Desktop"));
        assert!(limited.allows_tool("Browser"));
        stored.tools = Some(vec!["Desktop".into()]);
        assert!(!resolve(stored.clone()).allows_tool("Browser"));
        stored.tools = None;
        stored.permissions.access = WorkspaceAccess::ReadOnly;
        assert!(!resolve(stored).allows_tool("Browser"));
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
    fn normalize_system_prompt_trims_and_clears() {
        assert_eq!(normalize_system_prompt(None), None);
        assert_eq!(normalize_system_prompt(Some("")), None);
        assert_eq!(normalize_system_prompt(Some("   \n\t  ")), None);
        assert_eq!(
            normalize_system_prompt(Some("  Focus on Rust safety. \n")),
            Some("Focus on Rust safety.".to_owned())
        );
    }

    #[test]
    fn resolve_always_promotes_external_executor_while_preserving_restorable_native_access() {
        let external_backend = serde_json::json!({
            "kind": "executor",
            "selection": {
                "executor": "external",
                "settings": { "runtime": "codex" }
            }
        });
        let resolve = |stored: StoredSessionConfiguration| {
            let stamp = BindingStamp {
                id: stored.workspace.id,
                permission_epoch: 1,
            };
            stored
                .resolve(
                    Workspace {
                        path: "/project".into(),
                        project_id: None,
                        worktree: None,
                    },
                    stamp,
                )
                .unwrap()
        };

        for stored_access in ["workspace_write", "read_only"] {
            let stored: StoredSessionConfiguration =
                serde_json::from_value(sample_stored_json(serde_json::json!({
                    "backend": external_backend,
                    "permissions": { "access": stored_access, "requestPermissions": true }
                })))
                .unwrap();
            assert_eq!(stored.effective_access(), WorkspaceAccess::DangerFullAccess);
            assert_eq!(stored.effective_host_capabilities(), HostCapabilities::ALL);
            let resolved = resolve(stored);
            assert_eq!(
                resolved.permissions.access,
                WorkspaceAccess::DangerFullAccess
            );
            assert_eq!(
                resolved.native_access_before_external,
                Some(if stored_access == "read_only" {
                    WorkspaceAccess::ReadOnly
                } else {
                    WorkspaceAccess::WorkspaceWrite
                })
            );
        }

        // Native model sessions are never escalated by resolve().
        let native: StoredSessionConfiguration =
            serde_json::from_value(sample_stored_json(serde_json::json!({
                "backend": {
                    "kind": "model",
                    "connectionId": "conn-1",
                    "modelId": "gpt-5",
                    "thinkingLevel": null
                },
                "permissions": { "access": "workspace_write", "requestPermissions": true }
            })))
            .unwrap();
        assert_eq!(native.effective_access(), WorkspaceAccess::WorkspaceWrite);
        let resolved_native = resolve(native);
        assert_eq!(
            resolved_native.permissions.access,
            WorkspaceAccess::WorkspaceWrite
        );
        assert_eq!(resolved_native.native_access_before_external, None);
    }
}
