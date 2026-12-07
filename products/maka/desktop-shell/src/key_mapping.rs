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

//! Lease-gated global keyboard remapping protocol, rule compiler, and held-key
//! release state machine.
//!
//! macOS materializes active rule sets through a pure-Rust `CGEventTap` in
//! `appkit::key_mapping`; non-macOS targets degrade gracefully with
//! `{ supported: false, status: "unsupported" }`.

#[cfg(not(target_os = "macos"))]
use nsh_engine::JsonValue;
use nsh_engine::{HostCall, HostChannel};
#[cfg(any(target_os = "macos", test))]
use serde::Deserialize;
use serde::Serialize;

#[cfg(any(target_os = "macos", test))]
pub(crate) const KEY_COUNT: usize = 128;
#[cfg(any(target_os = "macos", test))]
pub(crate) const CHORD_COUNT: usize = 16;
#[cfg(any(target_os = "macos", test))]
pub(crate) const MAX_RULES: usize = 64;

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct KeyMappingRule {
    pub(crate) from_key: u16,
    pub(crate) to_key: u16,
    pub(crate) from_modifiers: u8,
    pub(crate) to_modifiers: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum StatusCode {
    #[cfg(any(target_os = "macos", test))]
    Inactive,
    #[cfg(any(target_os = "macos", test))]
    Active,
    #[cfg(any(target_os = "macos", test))]
    PermissionRequired,
    #[cfg(any(target_os = "macos", test))]
    SecureInput,
    #[cfg(any(target_os = "macos", test))]
    InvalidRules,
    #[cfg(any(target_os = "macos", test))]
    Unavailable,
    #[cfg(not(target_os = "macos"))]
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StatusSnapshot {
    pub(crate) supported: bool,
    pub(crate) status: StatusCode,
    pub(crate) rule_count: usize,
    pub(crate) active_lease_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
}

impl StatusSnapshot {
    #[cfg(not(target_os = "macos"))]
    fn unsupported() -> Self {
        Self {
            supported: false,
            status: StatusCode::Unsupported,
            rule_count: 0,
            active_lease_id: None,
            error: None,
        }
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn is_supported_key(key: u16) -> bool {
    // Carbon virtual key codes from HIToolbox/Events.h: ANSI letters/digits,
    // Return, Tab, Space, Delete, Escape, and arrow keys.
    matches!(
        key,
        0x00..=0x09
            | 0x0B..=0x17
            | 0x19..=0x1A
            | 0x1C..=0x1D
            | 0x1F..=0x20
            | 0x22..=0x26
            | 0x28
            | 0x2D..=0x2E
            | 0x30..=0x31
            | 0x33
            | 0x35
            | 0x7B..=0x7E
    )
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Debug)]
pub(crate) struct CompiledRuleSet {
    rules: Vec<KeyMappingRule>,
    // 0 means pass through; i + 1 indexes `rules[i]`.
    chord_index: [[u8; CHORD_COUNT]; KEY_COUNT],
}

#[cfg(any(target_os = "macos", test))]
impl Default for CompiledRuleSet {
    fn default() -> Self {
        Self {
            rules: Vec::new(),
            chord_index: [[0; CHORD_COUNT]; KEY_COUNT],
        }
    }
}

#[cfg(any(target_os = "macos", test))]
impl CompiledRuleSet {
    pub(crate) fn compile(rules: Vec<KeyMappingRule>) -> Result<Self, String> {
        if rules.is_empty() || rules.len() > MAX_RULES {
            return Err(format!("rules count must be between 1 and {MAX_RULES}"));
        }
        let mut chord_index = [[0u8; CHORD_COUNT]; KEY_COUNT];
        for (i, &rule) in rules.iter().enumerate() {
            if !is_supported_key(rule.from_key) {
                return Err(format!("unsupported fromKey: {}", rule.from_key));
            }
            if !is_supported_key(rule.to_key) {
                return Err(format!("unsupported toKey: {}", rule.to_key));
            }
            if usize::from(rule.from_modifiers) >= CHORD_COUNT {
                return Err(format!(
                    "fromModifiers out of range (0..15): {}",
                    rule.from_modifiers
                ));
            }
            if usize::from(rule.to_modifiers) >= CHORD_COUNT {
                return Err(format!(
                    "toModifiers out of range (0..15): {}",
                    rule.to_modifiers
                ));
            }
            if rule.from_key == rule.to_key && rule.from_modifiers == rule.to_modifiers {
                return Err("self-loop key mapping rule is not allowed".to_owned());
            }
            let slot =
                &mut chord_index[usize::from(rule.from_key)][usize::from(rule.from_modifiers)];
            if *slot != 0 {
                return Err(format!(
                    "duplicate mapping chord for key {} with modifiers {}",
                    rule.from_key, rule.from_modifiers
                ));
            }
            *slot = (i + 1) as u8;
        }
        Ok(Self { rules, chord_index })
    }

    pub(crate) fn len(&self) -> usize {
        self.rules.len()
    }

    pub(crate) fn lookup(&self, key: u16, modifiers: u8) -> Option<KeyMappingRule> {
        let key_idx = usize::from(key);
        let mod_idx = usize::from(modifiers);
        if key_idx >= KEY_COUNT || mod_idx >= CHORD_COUNT {
            return None;
        }
        let entry = self.chord_index[key_idx][mod_idx];
        if entry == 0 {
            None
        } else {
            self.rules.get(usize::from(entry - 1)).copied()
        }
    }
}

#[cfg(any(target_os = "macos", test))]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum KeyDownAction<'a, D, R> {
    PassThrough,
    RepeatHeld(&'a R),
    Mapped(D),
}

/// Tracks active rules and held physical keys so every remapped key-down owns a
/// matching prepared key-up until physical release or teardown.
#[cfg(any(target_os = "macos", test))]
pub(crate) struct TranslationEngine<R> {
    compiled: CompiledRuleSet,
    releases: [Option<R>; KEY_COUNT],
}

#[cfg(any(target_os = "macos", test))]
impl<R> Default for TranslationEngine<R> {
    fn default() -> Self {
        Self {
            compiled: CompiledRuleSet::default(),
            releases: std::array::from_fn(|_| None),
        }
    }
}

#[cfg(any(target_os = "macos", test))]
impl<R> TranslationEngine<R> {
    pub(crate) fn replace_rules(&mut self, compiled: CompiledRuleSet) {
        self.compiled = compiled;
    }

    pub(crate) fn clear_rules(&mut self) {
        self.compiled = CompiledRuleSet::default();
    }

    pub(crate) fn rule_count(&self) -> usize {
        self.compiled.len()
    }

    pub(crate) fn on_key_up(&mut self, key: u16) -> Option<R> {
        let idx = usize::from(key);
        if idx >= KEY_COUNT {
            return None;
        }
        self.releases[idx].take()
    }

    pub(crate) fn on_key_down<D>(
        &mut self,
        key: u16,
        modifiers: u8,
        is_autorepeat: bool,
        make_pair: impl FnOnce(KeyMappingRule) -> Option<(D, R)>,
    ) -> KeyDownAction<'_, D, R> {
        let idx = usize::from(key);
        if idx >= KEY_COUNT {
            return KeyDownAction::PassThrough;
        }
        if self.releases[idx].is_some() {
            return KeyDownAction::RepeatHeld(
                self.releases[idx].as_ref().expect("checked is_some"),
            );
        }
        if is_autorepeat {
            return KeyDownAction::PassThrough;
        }
        let Some(rule) = self.compiled.lookup(key, modifiers) else {
            return KeyDownAction::PassThrough;
        };
        let Some((down, up)) = make_pair(rule) else {
            return KeyDownAction::PassThrough;
        };
        self.releases[idx] = Some(up);
        KeyDownAction::Mapped(down)
    }

    pub(crate) fn drain_held(&mut self) -> Vec<R> {
        let mut out = Vec::new();
        for slot in &mut self.releases {
            if let Some(release) = slot.take() {
                out.push(release);
            }
        }
        out
    }
}

#[cfg(target_os = "macos")]
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ApplyRequest {
    owner: String,
    lease_id: String,
    rules: Vec<KeyMappingRule>,
}

#[cfg(target_os = "macos")]
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OwnerRequest {
    owner: String,
}

pub(crate) fn register(host: &HostChannel) {
    #[cfg(target_os = "macos")]
    {
        crate::leases::on_revoke("desktop-key-mapping", |lease, _reason| {
            if lease.capability == crate::leases::PrivilegedCapability::KeyMapping {
                crate::appkit::key_mapping::revoke_lease(lease.lease_id.clone());
            }
        });
    }

    host.handle("desktopKeyMapping.apply", handle_apply);
    host.handle("desktopKeyMapping.status", handle_status);
    host.handle("desktopKeyMapping.deactivate", handle_deactivate);
}

#[cfg(target_os = "macos")]
fn handle_apply(call: HostCall) {
    if call.sender().is_closed() {
        call.reject("the engine is closing");
        return;
    }
    let request: ApplyRequest = match serde_json::from_value(call.data().clone()) {
        Ok(request) => request,
        Err(error) => {
            call.reject(format!("invalid desktopKeyMapping.apply payload: {error}"));
            return;
        }
    };
    if !crate::leases::verify(
        &request.lease_id,
        &request.owner,
        crate::leases::PrivilegedCapability::KeyMapping,
    ) {
        call.reject("active keyMapping lease is required");
        return;
    }
    match CompiledRuleSet::compile(request.rules) {
        Ok(compiled) => {
            crate::appkit::key_mapping::apply_async(request.owner, request.lease_id, compiled, call)
        }
        Err(error) => {
            crate::appkit::key_mapping::invalid_rules_async(request.owner, error, call);
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn handle_apply(call: HostCall) {
    call.resolve(serde_json::to_value(StatusSnapshot::unsupported()).unwrap_or(JsonValue::Null));
}

#[cfg(target_os = "macos")]
fn handle_status(call: HostCall) {
    let request: OwnerRequest = match serde_json::from_value(call.data().clone()) {
        Ok(request) => request,
        Err(error) => {
            call.reject(format!("invalid desktopKeyMapping.status payload: {error}"));
            return;
        }
    };
    crate::appkit::key_mapping::status_async(request.owner, call);
}

#[cfg(not(target_os = "macos"))]
fn handle_status(call: HostCall) {
    call.resolve(serde_json::to_value(StatusSnapshot::unsupported()).unwrap_or(JsonValue::Null));
}

#[cfg(target_os = "macos")]
fn handle_deactivate(call: HostCall) {
    let request: OwnerRequest = match serde_json::from_value(call.data().clone()) {
        Ok(request) => request,
        Err(error) => {
            call.reject(format!(
                "invalid desktopKeyMapping.deactivate payload: {error}"
            ));
            return;
        }
    };
    crate::appkit::key_mapping::deactivate_async(request.owner, call);
}

#[cfg(not(target_os = "macos"))]
fn handle_deactivate(call: HostCall) {
    call.resolve(serde_json::to_value(StatusSnapshot::unsupported()).unwrap_or(JsonValue::Null));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    const KEY_A: u16 = 0x00;
    const KEY_C: u16 = 0x08;
    const KEY_V: u16 = 0x09;
    const KEY_ESCAPE: u16 = 0x35;
    const MOD_SHIFT: u8 = 1;
    const MOD_OPTION: u8 = 4;
    const MOD_COMMAND: u8 = 8;

    fn rule(from_key: u16, from_modifiers: u8, to_key: u16, to_modifiers: u8) -> KeyMappingRule {
        KeyMappingRule {
            from_key,
            to_key,
            from_modifiers,
            to_modifiers,
        }
    }

    #[test]
    fn compiler_validates_bounds_allowlist_duplicates_and_self_loops() {
        assert!(CompiledRuleSet::compile(Vec::new()).is_err());

        // Unsupported key codes (e.g. F1 / volume / out-of-range) are rejected.
        assert!(CompiledRuleSet::compile(vec![rule(0x7A, 0, KEY_A, 0)]).is_err());
        assert!(CompiledRuleSet::compile(vec![rule(KEY_A, 0, 0xFF, 0)]).is_err());

        // Modifier bits above 0..=15 are rejected.
        assert!(CompiledRuleSet::compile(vec![rule(KEY_A, 16, KEY_C, 0)]).is_err());
        assert!(CompiledRuleSet::compile(vec![rule(KEY_A, 0, KEY_C, 16)]).is_err());

        // Exact self-loop is rejected, but same key with different modifiers is valid.
        assert!(
            CompiledRuleSet::compile(vec![rule(KEY_A, MOD_OPTION, KEY_A, MOD_OPTION)]).is_err()
        );
        assert!(
            CompiledRuleSet::compile(vec![rule(KEY_A, MOD_OPTION, KEY_A, MOD_COMMAND)]).is_ok()
        );

        // Duplicate source chord is rejected.
        assert!(
            CompiledRuleSet::compile(vec![
                rule(KEY_A, MOD_OPTION, KEY_C, MOD_COMMAND),
                rule(KEY_A, MOD_OPTION, KEY_V, MOD_COMMAND),
            ])
            .is_err()
        );

        // Over MAX_RULES is rejected; exact MAX_RULES succeeds.
        let mut max_rules = Vec::new();
        for key in [KEY_A, KEY_C, KEY_V, KEY_ESCAPE] {
            for mods in 0..CHORD_COUNT as u8 {
                max_rules.push(rule(key, mods, KEY_A, (mods + 1) % CHORD_COUNT as u8));
            }
        }
        assert_eq!(max_rules.len(), MAX_RULES);
        assert!(CompiledRuleSet::compile(max_rules.clone()).is_ok());
        max_rules.push(rule(0x01, 0, KEY_A, 0));
        assert!(CompiledRuleSet::compile(max_rules).is_err());
    }

    #[test]
    fn translation_engine_preserves_held_key_release_across_rule_edits_and_teardown() {
        let mut engine: TranslationEngine<(u16, u8)> = TranslationEngine::default();
        let copy = rule(KEY_A, MOD_OPTION, KEY_C, MOD_COMMAND);
        let paste = rule(KEY_A, MOD_OPTION, KEY_V, MOD_COMMAND);
        engine.replace_rules(CompiledRuleSet::compile(vec![copy]).unwrap());

        // Initial press maps Option+A -> Command+C and stores release (KEY_C, MOD_COMMAND).
        let down = engine.on_key_down(KEY_A, MOD_OPTION, false, |r| {
            Some(((r.to_key, r.to_modifiers), (r.to_key, r.to_modifiers)))
        });
        assert_eq!(down, KeyDownAction::Mapped((KEY_C, MOD_COMMAND)));

        // Editing rules mid-hold does NOT corrupt the held key's autorepeat or key-up.
        engine.replace_rules(CompiledRuleSet::compile(vec![paste]).unwrap());
        let repeat = engine.on_key_down(KEY_A, 0, true, |_| -> Option<((u16, u8), (u16, u8))> {
            unreachable!()
        });
        assert_eq!(repeat, KeyDownAction::RepeatHeld(&(KEY_C, MOD_COMMAND)));

        // Physical key-up emits the original prepared release even after rule change.
        assert_eq!(engine.on_key_up(KEY_A), Some((KEY_C, MOD_COMMAND)));
        assert_eq!(engine.on_key_up(KEY_A), None);

        // Next press picks up the updated rule (Command+V).
        let next_down = engine.on_key_down(KEY_A, MOD_OPTION, false, |r| {
            Some(((r.to_key, r.to_modifiers), (r.to_key, r.to_modifiers)))
        });
        assert_eq!(next_down, KeyDownAction::Mapped((KEY_V, MOD_COMMAND)));

        // Unmapped autorepeat passes through.
        assert_eq!(
            engine.on_key_down(
                KEY_C,
                MOD_SHIFT,
                true,
                |_| -> Option<((u16, u8), (u16, u8))> { unreachable!() }
            ),
            KeyDownAction::PassThrough
        );

        // Teardown drains all held releases so synthetic key-ups prevent stuck keys.
        assert_eq!(engine.drain_held(), vec![(KEY_V, MOD_COMMAND)]);
        assert!(engine.drain_held().is_empty());
    }

    #[test]
    fn lease_revocation_triggers_teardown_and_drains_held_keys() {
        let _guard = crate::leases::global_test_lock();
        crate::leases::clear_all(crate::leases::RevokeReason::ShellShutdown);
        let granted = crate::leases::grant_for_test(
            "ui-km-test",
            crate::leases::PrivilegedCapability::KeyMapping,
        );
        assert!(crate::leases::verify(
            &granted.lease_id,
            "ui-km-test",
            crate::leases::PrivilegedCapability::KeyMapping,
        ));

        let engine = Arc::new(Mutex::new(TranslationEngine::<(u16, u8)>::default()));
        let released = Arc::new(Mutex::new(Vec::<(u16, u8)>::new()));
        let active_lease = Arc::new(Mutex::new(Some(granted.lease_id.clone())));

        {
            let mut eng = engine.lock().unwrap();
            eng.replace_rules(
                CompiledRuleSet::compile(vec![rule(KEY_A, MOD_OPTION, KEY_C, MOD_COMMAND)])
                    .unwrap(),
            );
            let _ = eng.on_key_down(KEY_A, MOD_OPTION, false, |r| {
                Some(((r.to_key, r.to_modifiers), (r.to_key, r.to_modifiers)))
            });
        }

        let eng_hook = Arc::clone(&engine);
        let rel_hook = Arc::clone(&released);
        let lease_hook = Arc::clone(&active_lease);
        crate::leases::on_revoke("test-km-teardown", move |snapshot, _reason| {
            if snapshot.capability != crate::leases::PrivilegedCapability::KeyMapping {
                return;
            }
            let mut active = lease_hook.lock().unwrap();
            if active.as_deref() == Some(snapshot.lease_id.as_str()) {
                *active = None;
                let mut eng = eng_hook.lock().unwrap();
                eng.clear_rules();
                rel_hook.lock().unwrap().extend(eng.drain_held());
            }
        });

        crate::leases::clear_all(crate::leases::RevokeReason::UserRevoked);

        assert!(!crate::leases::verify(
            &granted.lease_id,
            "ui-km-test",
            crate::leases::PrivilegedCapability::KeyMapping,
        ));
        assert_eq!(*released.lock().unwrap(), vec![(KEY_C, MOD_COMMAND)]);
        assert_eq!(engine.lock().unwrap().rule_count(), 0);
        assert!(active_lease.lock().unwrap().is_none());
    }
}
