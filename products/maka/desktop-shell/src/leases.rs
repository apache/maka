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

//! Authoritative runtime lease registry for privileged cross-application
//! desktop capabilities (`keyMapping`, `menuBarItems`).
//!
//! Leases are ephemeral (cleared on reconnect and shell shutdown), globally
//! single-active per capability, and fenced by a monotonic connection generation.
//!
//! UI plugins currently share the workbench QuickJS isolate with
//! `capabilities.host = ["*"]`, so hiding `grant` from `UiContext.desktop.leases`
//! is cooperative API-level scoping rather than a JS isolate sandbox boundary.

use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use nsh_engine::{HostCall, HostChannel};
use serde::{Deserialize, Serialize};
use serde_json::{Value as JsonValue, json};

const MAX_OWNER_BYTES: usize = 128;
const MAX_ID_BYTES: usize = 128;
const MAX_PLUGIN_NAME_BYTES: usize = 128;
const MAX_SUMMARY_BYTES: usize = 256;
const MAX_DETAILS_COUNT: usize = 8;
const MAX_DETAIL_BYTES: usize = 160;
const MAX_SCOPE_DIGEST_BYTES: usize = 128;

const WORKBENCH_EVENT_HOOK: &str = "workbench-events";

static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);
static GLOBAL_REGISTRY: OnceLock<Mutex<LeaseRegistry>> = OnceLock::new();

type RevokeHook = Arc<dyn Fn(&LeaseSnapshot, RevokeReason) + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum PrivilegedCapability {
    KeyMapping,
    MenuBarItems,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum RevokeReason {
    UserRevoked,
    PluginReleased,
    OwnerDisposed,
    Superseded,
    ConnectionClosed,
    ShellShutdown,
    PermissionRevoked,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LeaseSnapshot {
    pub(crate) lease_id: String,
    pub(crate) owner: String,
    pub(crate) instance_id: String,
    pub(crate) package_id: String,
    pub(crate) plugin_name: String,
    pub(crate) capability: PrivilegedCapability,
    pub(crate) summary: String,
    pub(crate) details: Vec<String>,
    pub(crate) scope_digest: Option<String>,
    pub(crate) granted_at_ms: u64,
}

#[derive(Clone, Debug)]
struct LeaseRecord {
    generation: u64,
    snapshot: LeaseSnapshot,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GrantRequest {
    owner: String,
    instance_id: String,
    package_id: String,
    plugin_name: String,
    capability: PrivilegedCapability,
    summary: String,
    #[serde(default)]
    details: Vec<String>,
    #[serde(default)]
    scope_digest: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RevokeRequest {
    #[serde(default)]
    lease_id: Option<String>,
    #[serde(default)]
    owner: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RevokeOwnerRequest {
    owner: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListRequest {
    #[serde(default)]
    owner: Option<String>,
    #[serde(default)]
    capability: Option<PrivilegedCapability>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StatusRequest {
    owner: String,
    capability: PrivilegedCapability,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct StatusResponse {
    active: bool,
    lease: Option<LeaseSnapshot>,
}

#[derive(Default)]
struct LeaseRegistry {
    active: HashMap<PrivilegedCapability, LeaseRecord>,
    current_generation: u64,
    next_seq: u64,
    revoke_hooks: BTreeMap<&'static str, RevokeHook>,
}

impl LeaseRegistry {
    fn set_revoke_hook(&mut self, key: &'static str, hook: RevokeHook) {
        self.revoke_hooks.insert(key, hook);
    }

    fn hooks(&self) -> Vec<RevokeHook> {
        self.revoke_hooks.values().cloned().collect()
    }

    fn grant(
        &mut self,
        generation: u64,
        request: GrantRequest,
    ) -> Result<(LeaseSnapshot, Option<LeaseSnapshot>, Vec<RevokeHook>), String> {
        if generation < self.current_generation {
            return Err("stale desktop lease connection generation".to_owned());
        }
        let owner = sanitize_identifier("owner", &request.owner, MAX_OWNER_BYTES)?;
        let instance_id = sanitize_identifier("instanceId", &request.instance_id, MAX_ID_BYTES)?;
        let package_id = sanitize_identifier("packageId", &request.package_id, MAX_ID_BYTES)?;
        let plugin_name =
            sanitize_display("pluginName", &request.plugin_name, MAX_PLUGIN_NAME_BYTES)?;
        let summary = sanitize_display("summary", &request.summary, MAX_SUMMARY_BYTES)?;
        if request.details.len() > MAX_DETAILS_COUNT {
            return Err(format!(
                "details exceeds maximum count of {MAX_DETAILS_COUNT}"
            ));
        }
        let mut details = Vec::with_capacity(request.details.len());
        for item in &request.details {
            details.push(sanitize_display("details", item, MAX_DETAIL_BYTES)?);
        }
        let scope_digest = sanitize_optional_identifier(
            "scopeDigest",
            request.scope_digest.as_deref(),
            MAX_SCOPE_DIGEST_BYTES,
        )?;

        self.next_seq = self.next_seq.saturating_add(1);
        let lease_id = format!("lease-{}", self.next_seq);
        let granted_at_ms = now_ms();
        let snapshot = LeaseSnapshot {
            lease_id,
            owner,
            instance_id,
            package_id,
            plugin_name,
            capability: request.capability,
            summary,
            details,
            scope_digest,
            granted_at_ms,
        };
        let record = LeaseRecord {
            generation,
            snapshot: snapshot.clone(),
        };
        let superseded = self
            .active
            .insert(request.capability, record)
            .map(|old| old.snapshot);
        let hooks = if superseded.is_some() {
            self.hooks()
        } else {
            Vec::new()
        };
        Ok((snapshot, superseded, hooks))
    }

    #[cfg(any(target_os = "macos", windows, test))]
    fn verify(&self, lease_id: &str, owner: &str, capability: PrivilegedCapability) -> bool {
        self.active.get(&capability).is_some_and(|record| {
            record.snapshot.lease_id == lease_id && record.snapshot.owner == owner
        })
    }

    fn status(&self, owner: &str, capability: PrivilegedCapability) -> Option<LeaseSnapshot> {
        self.active
            .get(&capability)
            .filter(|record| record.snapshot.owner == owner)
            .map(|record| record.snapshot.clone())
    }

    fn list(
        &self,
        owner: Option<&str>,
        capability: Option<PrivilegedCapability>,
    ) -> Vec<LeaseSnapshot> {
        let mut out: Vec<LeaseSnapshot> = self
            .active
            .values()
            .filter(|record| {
                owner.is_none_or(|o| record.snapshot.owner == o)
                    && capability.is_none_or(|c| record.snapshot.capability == c)
            })
            .map(|record| record.snapshot.clone())
            .collect();
        out.sort_by(|a, b| {
            a.granted_at_ms
                .cmp(&b.granted_at_ms)
                .then_with(|| a.lease_id.cmp(&b.lease_id))
        });
        out
    }

    fn revoke_by_request(
        &mut self,
        request: &RevokeRequest,
    ) -> Result<(Vec<LeaseSnapshot>, RevokeReason, Vec<RevokeHook>), String> {
        let (reason, capabilities): (RevokeReason, Vec<PrivilegedCapability>) =
            if let Some(owner) = request.owner.as_deref() {
                let owner = sanitize_identifier("owner", owner, MAX_OWNER_BYTES)?;
                let matched = self
                    .active
                    .iter()
                    .filter(|(_, record)| {
                        if record.snapshot.owner != owner {
                            return false;
                        }
                        if let Some(lease_id) = request.lease_id.as_deref()
                            && record.snapshot.lease_id != lease_id
                        {
                            return false;
                        }
                        true
                    })
                    .map(|(&cap, _)| cap)
                    .collect();
                (RevokeReason::PluginReleased, matched)
            } else {
                let lease_id = request
                    .lease_id
                    .as_deref()
                    .ok_or_else(|| "leaseId or owner is required".to_owned())?;
                let lease_id = sanitize_identifier("leaseId", lease_id, MAX_ID_BYTES)?;
                let matched = self
                    .active
                    .iter()
                    .filter(|(_, record)| record.snapshot.lease_id == lease_id)
                    .map(|(&cap, _)| cap)
                    .collect();
                (RevokeReason::UserRevoked, matched)
            };

        let mut removed = Vec::with_capacity(capabilities.len());
        for cap in capabilities {
            if let Some(record) = self.active.remove(&cap) {
                removed.push(record.snapshot);
            }
        }
        let hooks = if removed.is_empty() {
            Vec::new()
        } else {
            self.hooks()
        };
        Ok((removed, reason, hooks))
    }

    #[cfg(any(target_os = "macos", windows, test))]
    fn revoke_by_id(&mut self, lease_id: &str) -> (Vec<LeaseSnapshot>, Vec<RevokeHook>) {
        let capabilities: Vec<PrivilegedCapability> = self
            .active
            .iter()
            .filter(|(_, record)| record.snapshot.lease_id == lease_id)
            .map(|(&cap, _)| cap)
            .collect();
        let mut removed = Vec::with_capacity(capabilities.len());
        for cap in capabilities {
            if let Some(record) = self.active.remove(&cap) {
                removed.push(record.snapshot);
            }
        }
        let hooks = if removed.is_empty() {
            Vec::new()
        } else {
            self.hooks()
        };
        (removed, hooks)
    }

    fn revoke_owner(&mut self, owner: &str) -> (Vec<LeaseSnapshot>, Vec<RevokeHook>) {
        let capabilities: Vec<PrivilegedCapability> = self
            .active
            .iter()
            .filter(|(_, record)| record.snapshot.owner == owner)
            .map(|(&cap, _)| cap)
            .collect();
        let mut removed = Vec::with_capacity(capabilities.len());
        for cap in capabilities {
            if let Some(record) = self.active.remove(&cap) {
                removed.push(record.snapshot);
            }
        }
        let hooks = if removed.is_empty() {
            Vec::new()
        } else {
            self.hooks()
        };
        (removed, hooks)
    }

    fn clear_generation_before(
        &mut self,
        generation: u64,
    ) -> (Vec<LeaseSnapshot>, Vec<RevokeHook>) {
        self.current_generation = self.current_generation.max(generation);
        let floor = self.current_generation;
        let capabilities: Vec<PrivilegedCapability> = self
            .active
            .iter()
            .filter(|(_, record)| record.generation < floor)
            .map(|(&cap, _)| cap)
            .collect();
        let mut removed = Vec::with_capacity(capabilities.len());
        for cap in capabilities {
            if let Some(record) = self.active.remove(&cap) {
                removed.push(record.snapshot);
            }
        }
        let hooks = if removed.is_empty() {
            Vec::new()
        } else {
            self.hooks()
        };
        (removed, hooks)
    }

    fn clear_all(&mut self) -> (Vec<LeaseSnapshot>, Vec<RevokeHook>) {
        if self.active.is_empty() {
            return (Vec::new(), Vec::new());
        }
        let removed: Vec<LeaseSnapshot> = self
            .active
            .drain()
            .map(|(_, record)| record.snapshot)
            .collect();
        let hooks = self.hooks();
        (removed, hooks)
    }
}

fn registry() -> &'static Mutex<LeaseRegistry> {
    GLOBAL_REGISTRY.get_or_init(|| Mutex::new(LeaseRegistry::default()))
}

// Always invoke hooks AFTER releasing the registry mutex so native teardown
// callbacks cannot deadlock or re-enter a locked registry.
fn dispatch_revoked(snapshots: &[LeaseSnapshot], reason: RevokeReason, hooks: &[RevokeHook]) {
    for snapshot in snapshots {
        for hook in hooks {
            hook(snapshot, reason);
        }
    }
}

fn is_bidi_format(ch: char) -> bool {
    matches!(
        ch,
        '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

fn sanitize_identifier(field: &str, value: &str, max_bytes: usize) -> Result<String, String> {
    if value.is_empty() {
        return Err(format!("{field} must not be empty"));
    }
    if value.len() > max_bytes {
        return Err(format!("{field} exceeds {max_bytes} bytes"));
    }
    if value
        .chars()
        .any(|ch| ch.is_control() || is_bidi_format(ch))
    {
        return Err(format!("{field} contains disallowed control characters"));
    }
    Ok(value.to_owned())
}

fn sanitize_optional_identifier(
    field: &str,
    value: Option<&str>,
    max_bytes: usize,
) -> Result<Option<String>, String> {
    match value {
        None | Some("") => Ok(None),
        Some(v) => sanitize_identifier(field, v, max_bytes).map(Some),
    }
}

fn sanitize_display(field: &str, value: &str, max_bytes: usize) -> Result<String, String> {
    if value.len() > max_bytes.saturating_mul(4) {
        return Err(format!("{field} exceeds {max_bytes} bytes"));
    }
    let mut cleaned = String::with_capacity(value.len().min(max_bytes));
    for ch in value.chars() {
        if matches!(ch, '\r' | '\n' | '\t') {
            cleaned.push(' ');
        } else if ch.is_control() || is_bidi_format(ch) {
            continue;
        } else {
            cleaned.push(ch);
        }
    }
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return Err(format!("{field} must not be empty"));
    }
    if trimmed.len() > max_bytes {
        return Err(format!("{field} exceeds {max_bytes} bytes"));
    }
    Ok(trimmed.to_owned())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(any(target_os = "macos", windows, test))]
pub(crate) fn verify(lease_id: &str, owner: &str, capability: PrivilegedCapability) -> bool {
    let guard = registry().lock().unwrap_or_else(|e| e.into_inner());
    guard.verify(lease_id, owner, capability)
}

#[cfg(any(target_os = "macos", windows, test))]
pub(crate) fn revoke_by_id(lease_id: &str, reason: RevokeReason) -> bool {
    let (removed, hooks) = {
        let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
        guard.revoke_by_id(lease_id)
    };
    dispatch_revoked(&removed, reason, &hooks);
    !removed.is_empty()
}

pub(crate) fn on_revoke(
    key: &'static str,
    hook: impl Fn(&LeaseSnapshot, RevokeReason) + Send + Sync + 'static,
) {
    let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
    guard.set_revoke_hook(key, Arc::new(hook));
}

#[cfg(test)]
pub(crate) fn global_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
pub(crate) fn grant_for_test(owner: &str, capability: PrivilegedCapability) -> LeaseSnapshot {
    let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
    let generation = guard.current_generation.max(1);
    let (snapshot, _, _) = guard
        .grant(
            generation,
            GrantRequest {
                owner: owner.to_owned(),
                instance_id: format!("inst-{owner}"),
                package_id: format!("pkg.{owner}"),
                plugin_name: format!("Plugin {owner}"),
                capability,
                summary: "Test lease".to_owned(),
                details: Vec::new(),
                scope_digest: None,
            },
        )
        .expect("test lease grant");
    snapshot
}

pub(crate) fn clear_all(reason: RevokeReason) {
    let (removed, hooks) = {
        let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
        guard.clear_all()
    };
    dispatch_revoked(&removed, reason, &hooks);
}

pub(crate) fn register(host: &HostChannel) {
    let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
    let (stale, stale_hooks) = {
        let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
        guard.clear_generation_before(generation)
    };
    dispatch_revoked(&stale, RevokeReason::ConnectionClosed, &stale_hooks);

    let event_host = host.clone();
    on_revoke(WORKBENCH_EVENT_HOOK, move |lease, reason| {
        let _ = event_host.send(
            "desktopLeases.changed",
            json!({
                "kind": "revoked",
                "lease": lease,
                "reason": reason,
            }),
        );
    });

    host.handle("desktopLeases.grant", move |call| {
        handle_grant(call, generation);
    });
    host.handle("desktopLeases.revoke", handle_revoke);
    host.handle("desktopLeases.revokeOwner", handle_revoke_owner);
    host.handle("desktopLeases.list", handle_list);
    host.handle("desktopLeases.status", handle_status);
}

fn capability_supported(capability: PrivilegedCapability) -> bool {
    #[cfg(target_os = "macos")]
    {
        matches!(
            capability,
            PrivilegedCapability::KeyMapping | PrivilegedCapability::MenuBarItems
        )
    }
    #[cfg(windows)]
    {
        matches!(capability, PrivilegedCapability::KeyMapping)
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = capability;
        false
    }
}

fn handle_grant(call: HostCall, generation: u64) {
    if call.sender().is_closed() {
        call.reject("the engine is closing");
        return;
    }
    let request: GrantRequest = match serde_json::from_value(call.data().clone()) {
        Ok(request) => request,
        Err(error) => {
            call.reject(format!("invalid desktopLeases.grant payload: {error}"));
            return;
        }
    };
    if !capability_supported(request.capability) {
        call.reject(format!(
            "desktop capability {:?} is not supported on this platform",
            request.capability
        ));
        return;
    }
    let result = {
        let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
        guard.grant(generation, request)
    };
    match result {
        Ok((snapshot, superseded, hooks)) => {
            if let Some(old) = superseded {
                dispatch_revoked(&[old], RevokeReason::Superseded, &hooks);
            }
            let _ = call.sender().send(
                "desktopLeases.changed",
                json!({
                    "kind": "granted",
                    "lease": &snapshot,
                }),
            );
            call.resolve(serde_json::to_value(snapshot).unwrap_or(JsonValue::Null));
        }
        Err(error) => call.reject(error),
    }
}

fn handle_revoke(call: HostCall) {
    let request: RevokeRequest = match serde_json::from_value(call.data().clone()) {
        Ok(request) => request,
        Err(error) => {
            call.reject(format!("invalid desktopLeases.revoke payload: {error}"));
            return;
        }
    };
    let result = {
        let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
        guard.revoke_by_request(&request)
    };
    match result {
        Ok((removed, reason, hooks)) => {
            dispatch_revoked(&removed, reason, &hooks);
            call.resolve(json!({ "revoked": !removed.is_empty() }));
        }
        Err(error) => call.reject(error),
    }
}

fn handle_revoke_owner(call: HostCall) {
    let request: RevokeOwnerRequest = match serde_json::from_value(call.data().clone()) {
        Ok(request) => request,
        Err(error) => {
            call.reject(format!(
                "invalid desktopLeases.revokeOwner payload: {error}"
            ));
            return;
        }
    };
    let owner = match sanitize_identifier("owner", &request.owner, MAX_OWNER_BYTES) {
        Ok(owner) => owner,
        Err(error) => {
            call.reject(error);
            return;
        }
    };
    let (removed, hooks) = {
        let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
        guard.revoke_owner(&owner)
    };
    dispatch_revoked(&removed, RevokeReason::OwnerDisposed, &hooks);
    call.resolve(json!({ "revoked": removed.len() }));
}

fn handle_list(call: HostCall) {
    let request: ListRequest = if call.data().is_null() {
        ListRequest::default()
    } else {
        match serde_json::from_value(call.data().clone()) {
            Ok(request) => request,
            Err(error) => {
                call.reject(format!("invalid desktopLeases.list payload: {error}"));
                return;
            }
        }
    };
    let snapshots = {
        let guard = registry().lock().unwrap_or_else(|e| e.into_inner());
        guard.list(request.owner.as_deref(), request.capability)
    };
    call.resolve(serde_json::to_value(snapshots).unwrap_or(JsonValue::Array(Vec::new())));
}

fn handle_status(call: HostCall) {
    let request: StatusRequest = match serde_json::from_value(call.data().clone()) {
        Ok(request) => request,
        Err(error) => {
            call.reject(format!("invalid desktopLeases.status payload: {error}"));
            return;
        }
    };
    let owner = match sanitize_identifier("owner", &request.owner, MAX_OWNER_BYTES) {
        Ok(owner) => owner,
        Err(error) => {
            call.reject(error);
            return;
        }
    };
    let lease = {
        let guard = registry().lock().unwrap_or_else(|e| e.into_inner());
        guard.status(&owner, request.capability)
    };
    call.resolve(
        serde_json::to_value(StatusResponse {
            active: lease.is_some(),
            lease,
        })
        .unwrap_or(JsonValue::Null),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_request(owner: &str, capability: PrivilegedCapability) -> GrantRequest {
        GrantRequest {
            owner: owner.to_owned(),
            instance_id: format!("inst-{owner}"),
            package_id: format!("pkg.{owner}"),
            plugin_name: format!("Plugin {owner}"),
            capability,
            summary: "Remap CapsLock to Escape".to_owned(),
            details: vec!["CapsLock -> Escape".to_owned()],
            scope_digest: Some("sha256-deadbeef".to_owned()),
        }
    }

    #[test]
    fn grant_issues_unique_ids_and_verify_checks_id_owner_and_capability() {
        let mut reg = LeaseRegistry::default();
        let (first, superseded, _) = reg
            .grant(1, sample_request("ui-1", PrivilegedCapability::KeyMapping))
            .unwrap();
        assert!(superseded.is_none());
        assert_eq!(first.lease_id, "lease-1");

        let (second, _, _) = reg
            .grant(
                1,
                sample_request("ui-1", PrivilegedCapability::MenuBarItems),
            )
            .unwrap();
        assert_eq!(second.lease_id, "lease-2");

        assert!(reg.verify(&first.lease_id, "ui-1", PrivilegedCapability::KeyMapping));
        assert!(!reg.verify("lease-999", "ui-1", PrivilegedCapability::KeyMapping));
        assert!(!reg.verify(&first.lease_id, "ui-2", PrivilegedCapability::KeyMapping));
        assert!(!reg.verify(&first.lease_id, "ui-1", PrivilegedCapability::MenuBarItems));

        let listed = reg.list(None, None);
        assert_eq!(listed.len(), 2);
    }

    #[test]
    fn single_active_capability_supersedes_prior_owner_and_triggers_hook_outside_lock() {
        let shared = Arc::new(Mutex::new(LeaseRegistry::default()));
        let seen = Arc::new(Mutex::new(Vec::<(String, RevokeReason, usize)>::new()));
        {
            let shared_ref = Arc::clone(&shared);
            let seen_ref = Arc::clone(&seen);
            shared.lock().unwrap().set_revoke_hook(
                "test-teardown",
                Arc::new(move |lease, reason| {
                    // Re-acquiring the registry mutex proves hooks run outside the lock.
                    let active_count = shared_ref.lock().unwrap().list(None, None).len();
                    seen_ref
                        .lock()
                        .unwrap()
                        .push((lease.lease_id.clone(), reason, active_count));
                }),
            );
        }

        let (first, _, _) = shared
            .lock()
            .unwrap()
            .grant(1, sample_request("ui-1", PrivilegedCapability::KeyMapping))
            .unwrap();

        let (second, superseded, hooks) = shared
            .lock()
            .unwrap()
            .grant(1, sample_request("ui-2", PrivilegedCapability::KeyMapping))
            .unwrap();
        let old = superseded.expect("prior lease must be superseded");
        assert_eq!(old.lease_id, first.lease_id);
        dispatch_revoked(&[old], RevokeReason::Superseded, &hooks);

        {
            let guard = shared.lock().unwrap();
            assert!(!guard.verify(&first.lease_id, "ui-1", PrivilegedCapability::KeyMapping));
            assert!(guard.verify(&second.lease_id, "ui-2", PrivilegedCapability::KeyMapping));
        }

        let (removed, clear_hooks) = shared.lock().unwrap().clear_all();
        dispatch_revoked(&removed, RevokeReason::ShellShutdown, &clear_hooks);

        assert_eq!(
            *seen.lock().unwrap(),
            vec![
                (first.lease_id, RevokeReason::Superseded, 1),
                (second.lease_id, RevokeReason::ShellShutdown, 0),
            ]
        );
    }

    #[test]
    fn revoke_owner_clear_generation_and_clear_all_fire_expected_reasons() {
        let mut reg = LeaseRegistry::default();
        let (g1_km, _, _) = reg
            .grant(1, sample_request("ui-1", PrivilegedCapability::KeyMapping))
            .unwrap();
        let (g2_mb, _, _) = reg
            .grant(
                2,
                sample_request("ui-2", PrivilegedCapability::MenuBarItems),
            )
            .unwrap();

        let (stale, _) = reg.clear_generation_before(2);
        assert_eq!(stale.len(), 1);
        assert_eq!(stale[0].lease_id, g1_km.lease_id);
        assert!(reg.verify(&g2_mb.lease_id, "ui-2", PrivilegedCapability::MenuBarItems));

        let (owner_removed, _) = reg.revoke_owner("ui-2");
        assert_eq!(owner_removed.len(), 1);
        assert_eq!(owner_removed[0].lease_id, g2_mb.lease_id);
        assert!(reg.list(None, None).is_empty());

        reg.grant(2, sample_request("ui-3", PrivilegedCapability::KeyMapping))
            .unwrap();
        let (all_removed, _) = reg.clear_all();
        assert_eq!(all_removed.len(), 1);
        assert!(reg.list(None, None).is_empty());
    }

    #[test]
    fn plugin_revoke_enforces_owner_and_lease_id_match() {
        let mut reg = LeaseRegistry::default();
        let (granted, _, _) = reg
            .grant(1, sample_request("ui-1", PrivilegedCapability::KeyMapping))
            .unwrap();

        let (wrong_owner, _, _) = reg
            .revoke_by_request(&RevokeRequest {
                lease_id: Some(granted.lease_id.clone()),
                owner: Some("ui-2".to_owned()),
            })
            .unwrap();
        assert!(wrong_owner.is_empty());

        let (wrong_id, _, _) = reg
            .revoke_by_request(&RevokeRequest {
                lease_id: Some("lease-999".to_owned()),
                owner: Some("ui-1".to_owned()),
            })
            .unwrap();
        assert!(wrong_id.is_empty());

        let (matched, reason, _) = reg
            .revoke_by_request(&RevokeRequest {
                lease_id: Some(granted.lease_id.clone()),
                owner: Some("ui-1".to_owned()),
            })
            .unwrap();
        assert_eq!(matched.len(), 1);
        assert_eq!(reason, RevokeReason::PluginReleased);
    }

    #[test]
    fn input_validation_rejects_oversized_and_sanitizes_control_and_bidi_chars() {
        let mut reg = LeaseRegistry::default();

        let mut dirty = sample_request("ui-1", PrivilegedCapability::KeyMapping);
        dirty.plugin_name = "  Key\tMapper\u{202E}\x07  ".to_owned();
        dirty.summary = "Line1\nLine2\r\u{2066}\x00".to_owned();
        dirty.details = vec!["Rule\x1b[31mOne".to_owned()];
        let (granted, _, _) = reg.grant(1, dirty).unwrap();
        assert_eq!(granted.plugin_name, "Key Mapper");
        assert_eq!(granted.summary, "Line1 Line2");
        assert_eq!(granted.details, vec!["Rule[31mOne"]);

        let mut long_summary = sample_request("ui-1", PrivilegedCapability::KeyMapping);
        long_summary.summary = "x".repeat(MAX_SUMMARY_BYTES + 1);
        assert!(reg.grant(1, long_summary).is_err());

        let mut too_many_details = sample_request("ui-1", PrivilegedCapability::KeyMapping);
        too_many_details.details = vec!["rule".to_owned(); MAX_DETAILS_COUNT + 1];
        assert!(reg.grant(1, too_many_details).is_err());

        let mut long_detail = sample_request("ui-1", PrivilegedCapability::KeyMapping);
        long_detail.details = vec!["d".repeat(MAX_DETAIL_BYTES + 1)];
        assert!(reg.grant(1, long_detail).is_err());

        let mut bad_owner = sample_request("ui-1\nspoof", PrivilegedCapability::KeyMapping);
        bad_owner.summary = "ok".to_owned();
        assert!(reg.grant(1, bad_owner).is_err());
    }

    #[test]
    fn grant_rejects_stale_connection_generation() {
        let mut reg = LeaseRegistry::default();
        let (stale_removed, _) = reg.clear_generation_before(3);
        assert!(stale_removed.is_empty());

        let err = match reg.grant(
            2,
            sample_request("ui-old", PrivilegedCapability::KeyMapping),
        ) {
            Err(err) => err,
            Ok(_) => panic!("stale connection generation grant must be rejected"),
        };
        assert!(err.contains("stale"));
        assert!(reg.list(None, None).is_empty());

        let (fresh, _, _) = reg
            .grant(
                3,
                sample_request("ui-new", PrivilegedCapability::KeyMapping),
            )
            .unwrap();
        assert!(reg.verify(&fresh.lease_id, "ui-new", PrivilegedCapability::KeyMapping));
    }

    #[test]
    fn global_verify_and_on_revoke_work_end_to_end() {
        let _guard = global_test_lock();
        clear_all(RevokeReason::ShellShutdown);
        let seen = Arc::new(Mutex::new(Vec::<(String, RevokeReason)>::new()));
        let seen_ref = Arc::clone(&seen);
        on_revoke("test-global-verify", move |lease, reason| {
            seen_ref
                .lock()
                .unwrap()
                .push((lease.lease_id.clone(), reason));
        });

        let lease = {
            let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
            let generation = guard.current_generation.max(1);
            let (snap, _, _) = guard
                .grant(
                    generation,
                    sample_request("ui-global", PrivilegedCapability::KeyMapping),
                )
                .unwrap();
            snap
        };
        assert!(verify(
            &lease.lease_id,
            "ui-global",
            PrivilegedCapability::KeyMapping
        ));
        clear_all(RevokeReason::ShellShutdown);
        assert!(!verify(
            &lease.lease_id,
            "ui-global",
            PrivilegedCapability::KeyMapping
        ));
        assert!(
            seen.lock()
                .unwrap()
                .iter()
                .any(|(id, r)| id == &lease.lease_id && *r == RevokeReason::ShellShutdown)
        );

        let fatal = grant_for_test("ui-fatal", PrivilegedCapability::KeyMapping);
        assert!(revoke_by_id(
            &fatal.lease_id,
            RevokeReason::PermissionRevoked
        ));
        assert!(!verify(
            &fatal.lease_id,
            "ui-fatal",
            PrivilegedCapability::KeyMapping
        ));
        // Second revocation is an idempotent no-op and must not re-fire hooks.
        let count_after_first = seen.lock().unwrap().len();
        assert!(!revoke_by_id(&fatal.lease_id, RevokeReason::Unavailable));
        assert_eq!(seen.lock().unwrap().len(), count_after_first);
        assert!(
            seen.lock()
                .unwrap()
                .iter()
                .any(|(id, r)| id == &fatal.lease_id && *r == RevokeReason::PermissionRevoked)
        );
    }

    #[test]
    fn platform_capability_gate_enables_only_supported_capabilities() {
        #[cfg(windows)]
        {
            assert!(capability_supported(PrivilegedCapability::KeyMapping));
            assert!(!capability_supported(PrivilegedCapability::MenuBarItems));
        }
        #[cfg(target_os = "macos")]
        {
            assert!(capability_supported(PrivilegedCapability::KeyMapping));
            assert!(capability_supported(PrivilegedCapability::MenuBarItems));
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            assert!(!capability_supported(PrivilegedCapability::KeyMapping));
            assert!(!capability_supported(PrivilegedCapability::MenuBarItems));
        }
    }

    #[test]
    fn register_does_not_leak_host_channel_reference_cycle() {
        let host1 = HostChannel::default();
        let sentinel = Arc::new(());
        let weak = Arc::downgrade(&sentinel);
        host1.handle("desktopLeases.testSentinel", move |call| {
            let _keep = &sentinel;
            call.resolve(JsonValue::Null);
        });
        register(&host1);

        // Re-registering on a replacement HostChannel (as happens on Host
        // reconnect) replaces WORKBENCH_EVENT_HOOK; once `host1` is dropped,
        // its handlers must drop with it rather than leaking via a cycle.
        let host2 = HostChannel::default();
        register(&host2);
        drop(host1);
        assert!(
            weak.upgrade().is_none(),
            "old HostChannel handlers must be released after reconnect"
        );
    }
}
