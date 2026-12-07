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
//! single-active per capability, and authenticated by a 128-bit bearer token
//! returned only from `desktopLeases.grant`.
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
use uuid::Uuid;

const MAX_OWNER_BYTES: usize = 128;
const MAX_ID_BYTES: usize = 128;
const MAX_PLUGIN_NAME_BYTES: usize = 128;
const MAX_SUMMARY_BYTES: usize = 256;
const MAX_DETAILS_COUNT: usize = 16;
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
    token: String,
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

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct GrantResponse {
    token: String,
    #[serde(flatten)]
    snapshot: LeaseSnapshot,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RevokeRequest {
    #[serde(default)]
    lease_id: Option<String>,
    #[serde(default)]
    owner: Option<String>,
    #[serde(default)]
    token: Option<String>,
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
    #[serde(default)]
    token: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct StatusResponse {
    active: bool,
    lease: Option<LeaseSnapshot>,
    token_valid: bool,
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
    ) -> Result<(GrantResponse, Option<LeaseSnapshot>, Vec<RevokeHook>), String> {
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
        let token = Uuid::new_v4().to_string();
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
            token: token.clone(),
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
        Ok((GrantResponse { token, snapshot }, superseded, hooks))
    }

    fn verify(&self, token: &str, owner: &str, capability: PrivilegedCapability) -> bool {
        self.active.get(&capability).is_some_and(|record| {
            record.snapshot.owner == owner && constant_time_eq(&record.token, token)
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
                        if let Some(token) = request.token.as_deref()
                            && !constant_time_eq(&record.token, token)
                        {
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

fn constant_time_eq(left: &str, right: &str) -> bool {
    let left = left.as_bytes();
    let right = right.as_bytes();
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&a, &b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

pub(crate) fn on_revoke(
    key: &'static str,
    hook: impl Fn(&LeaseSnapshot, RevokeReason) + Send + Sync + 'static,
) {
    let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
    guard.set_revoke_hook(key, Arc::new(hook));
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

    let grant_host = host.clone();
    host.handle("desktopLeases.grant", move |call| {
        handle_grant(call, generation, &grant_host);
    });
    host.handle("desktopLeases.revoke", handle_revoke);
    host.handle("desktopLeases.revokeOwner", handle_revoke_owner);
    host.handle("desktopLeases.list", handle_list);
    host.handle("desktopLeases.status", handle_status);
}

fn handle_grant(call: HostCall, generation: u64, host: &HostChannel) {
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
    let result = {
        let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
        guard.grant(generation, request)
    };
    match result {
        Ok((response, superseded, hooks)) => {
            if let Some(old) = superseded {
                dispatch_revoked(&[old], RevokeReason::Superseded, &hooks);
            }
            let _ = host.send(
                "desktopLeases.changed",
                json!({
                    "kind": "granted",
                    "lease": &response.snapshot,
                }),
            );
            call.resolve(serde_json::to_value(response).unwrap_or(JsonValue::Null));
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
    let (lease, token_valid) = {
        let guard = registry().lock().unwrap_or_else(|e| e.into_inner());
        let lease = guard.status(&owner, request.capability);
        let token_valid = request
            .token
            .as_deref()
            .is_some_and(|token| guard.verify(token, &owner, request.capability));
        (lease, token_valid)
    };
    call.resolve(
        serde_json::to_value(StatusResponse {
            active: lease.is_some(),
            lease,
            token_valid,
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
    fn grant_issues_unique_tokens_and_list_never_leaks_token() {
        let mut reg = LeaseRegistry::default();
        let (first, superseded, _) = reg
            .grant(1, sample_request("ui-1", PrivilegedCapability::KeyMapping))
            .unwrap();
        assert!(superseded.is_none());
        assert_eq!(first.snapshot.lease_id, "lease-1");
        assert!(Uuid::parse_str(&first.token).is_ok());

        let (second, _, _) = reg
            .grant(
                1,
                sample_request("ui-1", PrivilegedCapability::MenuBarItems),
            )
            .unwrap();
        assert_eq!(second.snapshot.lease_id, "lease-2");
        assert_ne!(first.token, second.token);

        let listed = reg.list(None, None);
        assert_eq!(listed.len(), 2);
        let listed_json = serde_json::to_string(&listed).unwrap();
        assert!(!listed_json.contains(&first.token));
        assert!(!listed_json.contains(&second.token));
        assert!(!listed_json.contains("\"token\""));
    }

    #[test]
    fn verify_rejects_wrong_token_owner_capability_and_revoked_lease() {
        let mut reg = LeaseRegistry::default();
        let (granted, _, _) = reg
            .grant(1, sample_request("ui-1", PrivilegedCapability::KeyMapping))
            .unwrap();

        assert!(reg.verify(&granted.token, "ui-1", PrivilegedCapability::KeyMapping));
        assert!(!reg.verify("wrong-token", "ui-1", PrivilegedCapability::KeyMapping));
        assert!(!reg.verify(&granted.token, "ui-2", PrivilegedCapability::KeyMapping));
        assert!(!reg.verify(&granted.token, "ui-1", PrivilegedCapability::MenuBarItems));

        let (removed, reason, _) = reg
            .revoke_by_request(&RevokeRequest {
                lease_id: Some(granted.snapshot.lease_id.clone()),
                owner: None,
                token: None,
            })
            .unwrap();
        assert_eq!(removed.len(), 1);
        assert_eq!(reason, RevokeReason::UserRevoked);
        assert!(!reg.verify(&granted.token, "ui-1", PrivilegedCapability::KeyMapping));
    }

    #[test]
    fn grant_supersedes_same_capability_only_and_fires_superseded_reason() {
        let mut reg = LeaseRegistry::default();
        let events = Arc::new(Mutex::new(Vec::<(String, RevokeReason)>::new()));
        let recorded = Arc::clone(&events);
        reg.set_revoke_hook(
            "test-hook",
            Arc::new(move |snapshot, reason| {
                recorded
                    .lock()
                    .unwrap()
                    .push((snapshot.lease_id.clone(), reason));
            }),
        );

        let (km1, _, _) = reg
            .grant(1, sample_request("ui-1", PrivilegedCapability::KeyMapping))
            .unwrap();
        let (mb1, _, _) = reg
            .grant(
                1,
                sample_request("ui-1", PrivilegedCapability::MenuBarItems),
            )
            .unwrap();
        let (km2, superseded, hooks) = reg
            .grant(1, sample_request("ui-2", PrivilegedCapability::KeyMapping))
            .unwrap();
        let old = superseded.expect("previous keyMapping lease must be superseded");
        assert_eq!(old.lease_id, km1.snapshot.lease_id);
        dispatch_revoked(&[old], RevokeReason::Superseded, &hooks);

        assert!(!reg.verify(&km1.token, "ui-1", PrivilegedCapability::KeyMapping));
        assert!(reg.verify(&km2.token, "ui-2", PrivilegedCapability::KeyMapping));
        assert!(reg.verify(&mb1.token, "ui-1", PrivilegedCapability::MenuBarItems));
        assert_eq!(
            *events.lock().unwrap(),
            vec![(km1.snapshot.lease_id, RevokeReason::Superseded)]
        );
    }

    #[test]
    fn revoke_hooks_run_outside_lock_and_allow_reentrant_queries() {
        let shared = Arc::new(Mutex::new(LeaseRegistry::default()));
        let reentrant_seen = Arc::new(Mutex::new(None::<usize>));
        {
            let shared_ref = Arc::clone(&shared);
            let seen_ref = Arc::clone(&reentrant_seen);
            let mut guard = shared.lock().unwrap();
            guard.set_revoke_hook(
                "reentrant-check",
                Arc::new(move |_snapshot, _reason| {
                    let count = shared_ref.lock().unwrap().list(None, None).len();
                    *seen_ref.lock().unwrap() = Some(count);
                }),
            );
            guard
                .grant(1, sample_request("ui-1", PrivilegedCapability::KeyMapping))
                .unwrap();
        }
        let (removed, hooks) = {
            let mut guard = shared.lock().unwrap();
            guard.clear_all()
        };
        dispatch_revoked(&removed, RevokeReason::ShellShutdown, &hooks);
        assert_eq!(*reentrant_seen.lock().unwrap(), Some(0));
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
        assert_eq!(stale[0].lease_id, g1_km.snapshot.lease_id);
        assert!(reg.verify(&g2_mb.token, "ui-2", PrivilegedCapability::MenuBarItems));

        let (owner_removed, _) = reg.revoke_owner("ui-2");
        assert_eq!(owner_removed.len(), 1);
        assert_eq!(owner_removed[0].lease_id, g2_mb.snapshot.lease_id);
        assert!(reg.list(None, None).is_empty());

        reg.grant(2, sample_request("ui-3", PrivilegedCapability::KeyMapping))
            .unwrap();
        let (all_removed, _) = reg.clear_all();
        assert_eq!(all_removed.len(), 1);
        assert!(reg.list(None, None).is_empty());
    }

    #[test]
    fn plugin_revoke_enforces_owner_and_token_match() {
        let mut reg = LeaseRegistry::default();
        let (granted, _, _) = reg
            .grant(1, sample_request("ui-1", PrivilegedCapability::KeyMapping))
            .unwrap();

        let (wrong_owner, _, _) = reg
            .revoke_by_request(&RevokeRequest {
                lease_id: Some(granted.snapshot.lease_id.clone()),
                owner: Some("ui-2".to_owned()),
                token: None,
            })
            .unwrap();
        assert!(wrong_owner.is_empty());

        let (wrong_token, _, _) = reg
            .revoke_by_request(&RevokeRequest {
                lease_id: None,
                owner: Some("ui-1".to_owned()),
                token: Some("not-the-token".to_owned()),
            })
            .unwrap();
        assert!(wrong_token.is_empty());

        let (matched, reason, _) = reg
            .revoke_by_request(&RevokeRequest {
                lease_id: None,
                owner: Some("ui-1".to_owned()),
                token: Some(granted.token.clone()),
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
        assert_eq!(granted.snapshot.plugin_name, "Key Mapper");
        assert_eq!(granted.snapshot.summary, "Line1 Line2");
        assert_eq!(granted.snapshot.details, vec!["Rule[31mOne"]);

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
        assert!(reg.verify(&fresh.token, "ui-new", PrivilegedCapability::KeyMapping));
    }
}
