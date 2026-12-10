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

//! Lease-gated global keyboard remapping protocol, rule compiler, and
//! platform-independent state machine.

#[cfg(any(target_os = "macos", windows, test))]
pub(crate) mod state_machine;

#[cfg(not(any(target_os = "macos", windows)))]
use nsh_engine::JsonValue;
use nsh_engine::{HostCall, HostChannel};
#[cfg(any(target_os = "macos", windows, test))]
use serde::Deserialize;
use serde::Serialize;

#[cfg(any(target_os = "macos", windows, test))]
pub(crate) const KEY_COUNT: usize = 128;
#[cfg(any(target_os = "macos", windows, test))]
pub(crate) const CHORD_COUNT: usize = 16;
#[cfg(any(target_os = "macos", windows, test))]
pub(crate) const MAX_RULES: usize = 64;
#[cfg(any(target_os = "macos", windows, test))]
pub(crate) const MAX_APP_CONDITIONS_PER_RULE: usize = 32;
#[cfg(any(target_os = "macos", windows, test))]
pub(crate) const MAX_BUNDLE_ID_LEN: usize = 255;
#[cfg(any(target_os = "macos", windows, test))]
pub(crate) const DEFAULT_ALONE_TIMEOUT_MS: u32 = 250;
#[cfg(any(target_os = "macos", windows, test))]
pub(crate) const MIN_ALONE_TIMEOUT_MS: u32 = 50;
#[cfg(any(target_os = "macos", windows, test))]
pub(crate) const MAX_ALONE_TIMEOUT_MS: u32 = 2000;

#[cfg(any(target_os = "macos", windows, test))]
pub(crate) const KEY_RIGHT_COMMAND: u16 = 0x36; // 54
#[cfg(any(target_os = "macos", windows, test))]
pub(crate) const KEY_LEFT_COMMAND: u16 = 0x37; // 55
#[cfg(any(target_os = "macos", windows, test))]
pub(crate) const KEY_LEFT_SHIFT: u16 = 0x38; // 56
#[cfg(any(target_os = "macos", windows, test))]
pub(crate) const KEY_CAPS_LOCK: u16 = 0x39; // 57
#[cfg(any(target_os = "macos", windows, test))]
pub(crate) const KEY_LEFT_OPTION: u16 = 0x3A; // 58
#[cfg(any(target_os = "macos", windows, test))]
pub(crate) const KEY_LEFT_CONTROL: u16 = 0x3B; // 59
#[cfg(any(target_os = "macos", windows, test))]
pub(crate) const KEY_RIGHT_SHIFT: u16 = 0x3C; // 60
#[cfg(any(target_os = "macos", windows, test))]
pub(crate) const KEY_RIGHT_OPTION: u16 = 0x3D; // 61
#[cfg(any(target_os = "macos", windows, test))]
pub(crate) const KEY_RIGHT_CONTROL: u16 = 0x3E; // 62

#[cfg(any(target_os = "macos", windows, test))]
pub(crate) const MOD_SHIFT: u8 = 1 << 0;
#[cfg(any(target_os = "macos", windows, test))]
pub(crate) const MOD_CONTROL: u8 = 1 << 1;
#[cfg(any(target_os = "macos", windows, test))]
pub(crate) const MOD_OPTION: u8 = 1 << 2;
#[cfg(any(target_os = "macos", windows, test))]
pub(crate) const MOD_COMMAND: u8 = 1 << 3;
#[cfg(test)]
pub(crate) const MOD_ALL: u8 = MOD_SHIFT | MOD_CONTROL | MOD_OPTION | MOD_COMMAND;

#[cfg(any(target_os = "macos", windows, test))]
pub(crate) fn is_modifier_key(key: u16) -> bool {
    state_machine::side_index_for_key(key).is_some()
}

#[cfg(any(target_os = "macos", windows, test))]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct AppCondition {
    pub(crate) if_bundle_ids: Vec<String>,
    pub(crate) unless_bundle_ids: Vec<String>,
}

#[cfg(any(target_os = "macos", windows, test))]
impl AppCondition {
    fn compile(if_list: Vec<String>, unless_list: Vec<String>) -> Result<Self, String> {
        let if_bundle_ids = normalize_bundle_id_list("frontmostApplicationIf", if_list)?;
        let unless_bundle_ids =
            normalize_bundle_id_list("frontmostApplicationUnless", unless_list)?;
        Ok(Self {
            if_bundle_ids,
            unless_bundle_ids,
        })
    }

    pub(crate) fn is_unconditional(&self) -> bool {
        self.if_bundle_ids.is_empty() && self.unless_bundle_ids.is_empty()
    }

    pub(crate) fn matches_normalized(&self, frontmost_lowercase: Option<&str>) -> bool {
        if self.is_unconditional() {
            return true;
        }
        if !self.unless_bundle_ids.is_empty()
            && let Some(id) = frontmost_lowercase
            && self
                .unless_bundle_ids
                .binary_search_by(|entry| entry.as_str().cmp(id))
                .is_ok()
        {
            return false;
        }
        if !self.if_bundle_ids.is_empty() {
            return frontmost_lowercase.is_some_and(|id| {
                self.if_bundle_ids
                    .binary_search_by(|entry| entry.as_str().cmp(id))
                    .is_ok()
            });
        }
        true
    }

    #[cfg(test)]
    pub(crate) fn matches(&self, frontmost: Option<&str>) -> bool {
        let lowered = frontmost.map(str::to_ascii_lowercase);
        self.matches_normalized(lowered.as_deref())
    }
}

#[cfg(any(target_os = "macos", windows, test))]
fn normalize_bundle_id_list(field: &str, raw: Vec<String>) -> Result<Vec<String>, String> {
    if raw.len() > MAX_APP_CONDITIONS_PER_RULE {
        return Err(format!(
            "{field} cannot exceed {MAX_APP_CONDITIONS_PER_RULE} bundle IDs"
        ));
    }
    let mut normalized = Vec::with_capacity(raw.len());
    for entry in raw {
        let trimmed = entry.trim();
        if trimmed.is_empty() || trimmed.len() > MAX_BUNDLE_ID_LEN {
            return Err(format!(
                "{field} contains an invalid bundle ID length: {entry:?}"
            ));
        }
        if trimmed
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
        {
            return Err(format!(
                "{field} contains whitespace or control characters: {entry:?}"
            ));
        }
        normalized.push(trimmed.to_ascii_lowercase());
    }
    normalized.sort();
    normalized.dedup();
    Ok(normalized)
}

#[cfg(any(target_os = "macos", windows, test))]
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct KeyMappingRule {
    pub(crate) from_key: u16,
    pub(crate) to_key: u16,
    pub(crate) from_modifiers: u8,
    pub(crate) to_modifiers: u8,
    #[serde(default)]
    pub(crate) frontmost_application_if: Vec<String>,
    #[serde(default)]
    pub(crate) frontmost_application_unless: Vec<String>,
}

#[cfg(any(target_os = "macos", windows, test))]
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ModifierRemapRule {
    pub(crate) from_key: u16,
    pub(crate) to_key: u16,
    #[serde(default)]
    pub(crate) frontmost_application_if: Vec<String>,
    #[serde(default)]
    pub(crate) frontmost_application_unless: Vec<String>,
}

#[cfg(any(target_os = "macos", windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct KeyAction {
    pub(crate) key: u16,
    #[serde(default)]
    pub(crate) modifiers: u8,
}

#[cfg(any(target_os = "macos", windows, test))]
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct TapHoldRule {
    pub(crate) from_key: u16,
    #[serde(default)]
    pub(crate) to_if_alone: Option<KeyAction>,
    #[serde(default)]
    pub(crate) to_while_held: Option<u8>,
    #[serde(default)]
    pub(crate) to_while_held_keys: Option<Vec<u16>>,
    #[serde(default)]
    pub(crate) alone_timeout_ms: Option<u32>,
    #[serde(default)]
    pub(crate) frontmost_application_if: Vec<String>,
    #[serde(default)]
    pub(crate) frontmost_application_unless: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum StatusCode {
    #[cfg(any(target_os = "macos", windows))]
    Inactive,
    #[cfg(any(target_os = "macos", windows))]
    Active,
    #[cfg(any(target_os = "macos", test))]
    HidMappingUnavailable,
    #[cfg(target_os = "macos")]
    PermissionRequired,
    #[cfg(target_os = "macos")]
    SecureInput,
    #[cfg(any(target_os = "macos", windows))]
    InvalidRules,
    #[cfg(any(target_os = "macos", windows))]
    Unavailable,
    #[cfg(not(any(target_os = "macos", windows)))]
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
    #[cfg(not(any(target_os = "macos", windows)))]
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

#[cfg(any(target_os = "macos", windows, test))]
pub(crate) fn is_supported_key(key: u16) -> bool {
    // Carbon virtual key codes from HIToolbox/Events.h; excludes volume/media keys
    // and F20 (0x5A) which is reserved as the internal CapsLock HID carrier.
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
            | 0x36..=0x3E
            | 0x60..=0x65
            | 0x67
            | 0x6D
            | 0x6F
            | 0x73..=0x7E
    )
}

#[cfg(any(target_os = "macos", windows, test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CompiledChordRule {
    pub(crate) from_key: u16,
    pub(crate) to_key: u16,
    pub(crate) from_modifiers: u8,
    pub(crate) to_modifiers: u8,
    pub(crate) condition: AppCondition,
}

#[cfg(any(target_os = "macos", windows, test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CompiledModifierRemap {
    pub(crate) from_key: u16,
    pub(crate) to_key: u16,
    pub(crate) condition: AppCondition,
}

#[cfg(any(target_os = "macos", windows, test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CompiledTapHoldRule {
    #[cfg_attr(windows, allow(dead_code))]
    pub(crate) from_key: u16,
    #[cfg_attr(windows, allow(dead_code))]
    pub(crate) to_if_alone: Option<KeyAction>,
    #[cfg_attr(windows, allow(dead_code))]
    pub(crate) to_while_held_sides: u8,
    #[cfg_attr(windows, allow(dead_code))]
    pub(crate) alone_timeout_ms: u32,
    #[cfg_attr(windows, allow(dead_code))]
    pub(crate) condition: AppCondition,
}

#[cfg(any(target_os = "macos", windows, test))]
#[derive(Clone, Debug)]
pub(crate) struct CompiledRuleSet {
    chord_rules: Vec<CompiledChordRule>,
    modifier_remaps: Vec<CompiledModifierRemap>,
    tap_hold_rules: Vec<CompiledTapHoldRule>,
    chord_has_key: [[bool; CHORD_COUNT]; KEY_COUNT],
    remap_has_key: [bool; KEY_COUNT],
    #[cfg(any(target_os = "macos", test))]
    tap_hold_has_key: [bool; KEY_COUNT],
    #[cfg(any(target_os = "macos", test))]
    uses_caps_lock: bool,
}

#[cfg(any(target_os = "macos", windows, test))]
impl Default for CompiledRuleSet {
    fn default() -> Self {
        Self {
            chord_rules: Vec::new(),
            modifier_remaps: Vec::new(),
            tap_hold_rules: Vec::new(),
            chord_has_key: [[false; CHORD_COUNT]; KEY_COUNT],
            remap_has_key: [false; KEY_COUNT],
            #[cfg(any(target_os = "macos", test))]
            tap_hold_has_key: [false; KEY_COUNT],
            #[cfg(any(target_os = "macos", test))]
            uses_caps_lock: false,
        }
    }
}

#[cfg(any(target_os = "macos", windows, test))]
fn compile_held_sides(
    to_while_held: Option<u8>,
    to_while_held_keys: Option<Vec<u16>>,
) -> Result<u8, String> {
    match (to_while_held, to_while_held_keys) {
        (Some(mask), None) => {
            if mask == 0 || usize::from(mask) >= CHORD_COUNT {
                return Err(format!(
                    "tapHoldRule toWhileHeld must be in range 1..=15, got {mask}"
                ));
            }
            Ok(state_machine::default_sides_for_generic(mask))
        }
        (None, Some(keys)) => {
            if keys.is_empty() || keys.len() > 8 {
                return Err(format!(
                    "tapHoldRule toWhileHeldKeys must contain 1..=8 modifier keys, got {}",
                    keys.len()
                ));
            }
            let mut sides = 0u8;
            for key in keys {
                let bit = state_machine::side_mask_for_key(key);
                if bit == 0 {
                    return Err(format!(
                        "tapHoldRule toWhileHeldKeys entry {key} must be an independent modifier key"
                    ));
                }
                if (sides & bit) != 0 {
                    return Err(format!(
                        "duplicate modifier key {key} in tapHoldRule toWhileHeldKeys"
                    ));
                }
                sides |= bit;
            }
            Ok(sides)
        }
        (Some(_), Some(_)) | (None, None) => {
            Err("tapHoldRule must specify exactly one of toWhileHeld or toWhileHeldKeys".to_owned())
        }
    }
}

#[cfg(any(target_os = "macos", windows, test))]
impl CompiledRuleSet {
    #[cfg(test)]
    pub(crate) fn compile(rules: Vec<KeyMappingRule>) -> Result<Self, String> {
        Self::compile_v2(rules, Vec::new(), Vec::new())
    }

    pub(crate) fn compile_v2(
        rules: Vec<KeyMappingRule>,
        modifier_remaps: Vec<ModifierRemapRule>,
        tap_hold_rules: Vec<TapHoldRule>,
    ) -> Result<Self, String> {
        let total_rules = rules
            .len()
            .saturating_add(modifier_remaps.len())
            .saturating_add(tap_hold_rules.len());
        if total_rules == 0 || total_rules > MAX_RULES {
            return Err(format!("rules count must be between 1 and {MAX_RULES}"));
        }

        let mut compiled = Self::default();

        for rule in rules {
            if !is_supported_key(rule.from_key) {
                return Err(format!("unsupported fromKey: {}", rule.from_key));
            }
            if !is_supported_key(rule.to_key) {
                return Err(format!("unsupported toKey: {}", rule.to_key));
            }
            if is_modifier_key(rule.from_key) || rule.from_key == KEY_CAPS_LOCK {
                return Err(format!(
                    "key {} must use modifierRemaps or tapHoldRules instead of chord rules",
                    rule.from_key
                ));
            }
            if is_modifier_key(rule.to_key) || rule.to_key == KEY_CAPS_LOCK {
                return Err(format!("key {} cannot be a chord rule toKey", rule.to_key));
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
            let condition = AppCondition::compile(
                rule.frontmost_application_if,
                rule.frontmost_application_unless,
            )?;

            let duplicate = compiled.chord_rules.iter().any(|existing| {
                existing.from_key == rule.from_key
                    && existing.from_modifiers == rule.from_modifiers
                    && existing.condition == condition
            });
            if duplicate {
                return Err(format!(
                    "duplicate mapping chord for key {} with modifiers {}",
                    rule.from_key, rule.from_modifiers
                ));
            }

            compiled.chord_has_key[usize::from(rule.from_key)][usize::from(rule.from_modifiers)] =
                true;
            compiled.chord_rules.push(CompiledChordRule {
                from_key: rule.from_key,
                to_key: rule.to_key,
                from_modifiers: rule.from_modifiers,
                to_modifiers: rule.to_modifiers,
                condition,
            });
        }

        for remap in modifier_remaps {
            if !is_modifier_key(remap.from_key) && remap.from_key != KEY_CAPS_LOCK {
                return Err(format!(
                    "modifierRemap fromKey {} must be an independent modifier or CapsLock; use rules for regular keys",
                    remap.from_key
                ));
            }
            if !is_supported_key(remap.to_key) {
                return Err(format!("unsupported modifierRemap toKey: {}", remap.to_key));
            }
            if remap.to_key == KEY_CAPS_LOCK {
                return Err(format!(
                    "CapsLock ({KEY_CAPS_LOCK}) cannot be a modifierRemap toKey"
                ));
            }
            if remap.from_key == remap.to_key {
                return Err("self-loop modifierRemap rule is not allowed".to_owned());
            }
            let condition = AppCondition::compile(
                remap.frontmost_application_if,
                remap.frontmost_application_unless,
            )?;

            let duplicate = compiled.modifier_remaps.iter().any(|existing| {
                existing.from_key == remap.from_key && existing.condition == condition
            });
            if duplicate {
                return Err(format!(
                    "duplicate modifierRemap for fromKey {}",
                    remap.from_key
                ));
            }

            #[cfg(any(target_os = "macos", test))]
            if remap.from_key == KEY_CAPS_LOCK {
                compiled.uses_caps_lock = true;
            }
            compiled.remap_has_key[usize::from(remap.from_key)] = true;
            compiled.modifier_remaps.push(CompiledModifierRemap {
                from_key: remap.from_key,
                to_key: remap.to_key,
                condition,
            });
        }

        for tap_hold in tap_hold_rules {
            if !is_supported_key(tap_hold.from_key) {
                return Err(format!(
                    "unsupported tapHoldRule fromKey: {}",
                    tap_hold.from_key
                ));
            }
            let to_while_held_sides =
                compile_held_sides(tap_hold.to_while_held, tap_hold.to_while_held_keys)?;
            if let Some(alone) = tap_hold.to_if_alone {
                if !is_supported_key(alone.key) {
                    return Err(format!("unsupported toIfAlone key: {}", alone.key));
                }
                if is_modifier_key(alone.key) || alone.key == KEY_CAPS_LOCK {
                    return Err(format!(
                        "toIfAlone key {} must be a non-modifier key",
                        alone.key
                    ));
                }
                if usize::from(alone.modifiers) >= CHORD_COUNT {
                    return Err(format!(
                        "toIfAlone modifiers out of range (0..15): {}",
                        alone.modifiers
                    ));
                }
            } else if state_machine::side_mask_for_key(tap_hold.from_key) == to_while_held_sides {
                return Err("self-loop tapHoldRule without toIfAlone is not allowed".to_owned());
            }

            let alone_timeout_ms = tap_hold
                .alone_timeout_ms
                .unwrap_or(DEFAULT_ALONE_TIMEOUT_MS);
            if !(MIN_ALONE_TIMEOUT_MS..=MAX_ALONE_TIMEOUT_MS).contains(&alone_timeout_ms) {
                return Err(format!(
                    "aloneTimeoutMs must be between {MIN_ALONE_TIMEOUT_MS} and {MAX_ALONE_TIMEOUT_MS}, got {alone_timeout_ms}"
                ));
            }

            let condition = AppCondition::compile(
                tap_hold.frontmost_application_if,
                tap_hold.frontmost_application_unless,
            )?;

            let dup_tap_hold = compiled.tap_hold_rules.iter().any(|existing| {
                existing.from_key == tap_hold.from_key && existing.condition == condition
            });
            if dup_tap_hold {
                return Err(format!(
                    "duplicate tapHoldRule for fromKey {}",
                    tap_hold.from_key
                ));
            }
            if is_modifier_key(tap_hold.from_key) || tap_hold.from_key == KEY_CAPS_LOCK {
                let conflicts_with_remap = compiled.modifier_remaps.iter().any(|existing| {
                    existing.from_key == tap_hold.from_key && existing.condition == condition
                });
                if conflicts_with_remap {
                    return Err(format!(
                        "conflicting tapHoldRule and modifierRemap for fromKey {}",
                        tap_hold.from_key
                    ));
                }
            } else {
                let conflicts_with_chord = compiled.chord_rules.iter().any(|existing| {
                    existing.from_key == tap_hold.from_key && existing.condition == condition
                });
                if conflicts_with_chord {
                    return Err(format!(
                        "conflicting tapHoldRule and chord rule for fromKey {}",
                        tap_hold.from_key
                    ));
                }
            }

            #[cfg(any(target_os = "macos", test))]
            if tap_hold.from_key == KEY_CAPS_LOCK {
                compiled.uses_caps_lock = true;
            }
            #[cfg(any(target_os = "macos", test))]
            {
                compiled.tap_hold_has_key[usize::from(tap_hold.from_key)] = true;
            }
            compiled.tap_hold_rules.push(CompiledTapHoldRule {
                from_key: tap_hold.from_key,
                to_if_alone: tap_hold.to_if_alone,
                to_while_held_sides,
                alone_timeout_ms,
                condition,
            });
        }

        Ok(compiled)
    }

    pub(crate) fn len(&self) -> usize {
        self.chord_rules.len() + self.modifier_remaps.len() + self.tap_hold_rules.len()
    }

    #[cfg(windows)]
    pub(crate) fn chord_rules(&self) -> &[CompiledChordRule] {
        &self.chord_rules
    }

    #[cfg(windows)]
    pub(crate) fn modifier_remaps(&self) -> &[CompiledModifierRemap] {
        &self.modifier_remaps
    }

    #[cfg(windows)]
    pub(crate) fn tap_hold_rules(&self) -> &[CompiledTapHoldRule] {
        &self.tap_hold_rules
    }

    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn uses_caps_lock(&self) -> bool {
        self.uses_caps_lock
    }

    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn uses_caps_lock_for_app(&self, frontmost_lowercase: Option<&str>) -> bool {
        if !self.uses_caps_lock() {
            return false;
        }
        self.tap_hold_rules.iter().any(|rule| {
            rule.from_key == KEY_CAPS_LOCK && rule.condition.matches_normalized(frontmost_lowercase)
        }) || self.modifier_remaps.iter().any(|remap| {
            remap.from_key == KEY_CAPS_LOCK
                && remap.condition.matches_normalized(frontmost_lowercase)
        })
    }

    pub(crate) fn lookup_chord(
        &self,
        key: u16,
        modifiers: u8,
        frontmost_lowercase: Option<&str>,
    ) -> Option<&CompiledChordRule> {
        let key_idx = usize::from(key);
        let mod_idx = usize::from(modifiers);
        if key_idx >= KEY_COUNT || mod_idx >= CHORD_COUNT || !self.chord_has_key[key_idx][mod_idx] {
            return None;
        }
        self.chord_rules.iter().find(|rule| {
            rule.from_key == key
                && rule.from_modifiers == modifiers
                && rule.condition.matches_normalized(frontmost_lowercase)
        })
    }

    pub(crate) fn lookup_modifier_remap(
        &self,
        key: u16,
        frontmost_lowercase: Option<&str>,
    ) -> Option<&CompiledModifierRemap> {
        let key_idx = usize::from(key);
        if key_idx >= KEY_COUNT || !self.remap_has_key[key_idx] {
            return None;
        }
        self.modifier_remaps.iter().find(|remap| {
            remap.from_key == key && remap.condition.matches_normalized(frontmost_lowercase)
        })
    }

    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn lookup_tap_hold(
        &self,
        key: u16,
        frontmost_lowercase: Option<&str>,
    ) -> Option<&CompiledTapHoldRule> {
        let key_idx = usize::from(key);
        if key_idx >= KEY_COUNT || !self.tap_hold_has_key[key_idx] {
            return None;
        }
        self.tap_hold_rules.iter().find(|rule| {
            rule.from_key == key && rule.condition.matches_normalized(frontmost_lowercase)
        })
    }
}

#[cfg(any(target_os = "macos", windows, test))]
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ApplyRequest {
    owner: String,
    lease_id: String,
    #[serde(default)]
    rules: Vec<KeyMappingRule>,
    #[serde(default)]
    modifier_remaps: Vec<ModifierRemapRule>,
    #[serde(default)]
    tap_hold_rules: Vec<TapHoldRule>,
}

#[cfg(any(target_os = "macos", windows))]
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

    #[cfg(windows)]
    {
        crate::leases::on_revoke("desktop-key-mapping", |lease, _reason| {
            if lease.capability == crate::leases::PrivilegedCapability::KeyMapping {
                crate::windows::key_mapping::revoke_lease(lease.lease_id.clone());
            }
        });
    }

    host.handle("desktopKeyMapping.apply", handle_apply);
    host.handle("desktopKeyMapping.status", handle_status);
    host.handle("desktopKeyMapping.deactivate", handle_deactivate);
}

#[cfg(any(target_os = "macos", windows))]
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
    let compiled = match CompiledRuleSet::compile_v2(
        request.rules,
        request.modifier_remaps,
        request.tap_hold_rules,
    ) {
        Ok(compiled) => compiled,
        Err(error) => {
            #[cfg(target_os = "macos")]
            crate::appkit::key_mapping::invalid_rules_async(request.owner, error, call);
            #[cfg(windows)]
            crate::windows::key_mapping::invalid_rules_async(request.owner, error, call);
            return;
        }
    };

    #[cfg(target_os = "macos")]
    {
        crate::appkit::key_mapping::apply_async(request.owner, request.lease_id, compiled, call);
    }

    #[cfg(windows)]
    {
        if let Err(error) = crate::windows::key_mapping::validate_windows_mvp_rules(&compiled) {
            crate::windows::key_mapping::invalid_rules_async(request.owner, error, call);
            return;
        }
        crate::windows::key_mapping::apply_async(request.owner, request.lease_id, compiled, call);
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn handle_apply(call: HostCall) {
    call.resolve(serde_json::to_value(StatusSnapshot::unsupported()).unwrap_or(JsonValue::Null));
}

#[cfg(any(target_os = "macos", windows))]
fn handle_status(call: HostCall) {
    let request: OwnerRequest = match serde_json::from_value(call.data().clone()) {
        Ok(request) => request,
        Err(error) => {
            call.reject(format!("invalid desktopKeyMapping.status payload: {error}"));
            return;
        }
    };
    #[cfg(target_os = "macos")]
    crate::appkit::key_mapping::status_async(request.owner, call);
    #[cfg(windows)]
    crate::windows::key_mapping::status_async(request.owner, call);
}

#[cfg(not(any(target_os = "macos", windows)))]
fn handle_status(call: HostCall) {
    call.resolve(serde_json::to_value(StatusSnapshot::unsupported()).unwrap_or(JsonValue::Null));
}

#[cfg(any(target_os = "macos", windows))]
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
    #[cfg(target_os = "macos")]
    crate::appkit::key_mapping::deactivate_async(request.owner, call);
    #[cfg(windows)]
    crate::windows::key_mapping::deactivate_async(request.owner, call);
}

#[cfg(not(any(target_os = "macos", windows)))]
fn handle_deactivate(call: HostCall) {
    call.resolve(serde_json::to_value(StatusSnapshot::unsupported()).unwrap_or(JsonValue::Null));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::key_mapping::state_machine::{
        EffectiveModifiers, InputEvent, KeyMappingEngine, OutputEvent, PhysicalModifiers,
        SIDE_LEFT_CONTROL, SIDE_RIGHT_CONTROL,
    };
    use std::sync::{Arc, Mutex};

    const KEY_A: u16 = 0x00;
    const KEY_C: u16 = 0x08;
    const KEY_V: u16 = 0x09;
    const KEY_ESCAPE: u16 = 0x35;
    const KEY_F1: u16 = 0x7A;
    const KEY_HOME: u16 = 0x73;
    const KEY_VOLUME_UP: u16 = 0x48;
    const KEY_F20_CARRIER: u16 = 0x5A;

    fn chord(from_key: u16, from_modifiers: u8, to_key: u16, to_modifiers: u8) -> KeyMappingRule {
        KeyMappingRule {
            from_key,
            to_key,
            from_modifiers,
            to_modifiers,
            frontmost_application_if: Vec::new(),
            frontmost_application_unless: Vec::new(),
        }
    }

    fn remap(from_key: u16, to_key: u16) -> ModifierRemapRule {
        ModifierRemapRule {
            from_key,
            to_key,
            frontmost_application_if: Vec::new(),
            frontmost_application_unless: Vec::new(),
        }
    }

    fn tap_hold(
        from_key: u16,
        to_if_alone: Option<KeyAction>,
        to_while_held: Option<u8>,
        to_while_held_keys: Option<Vec<u16>>,
    ) -> TapHoldRule {
        TapHoldRule {
            from_key,
            to_if_alone,
            to_while_held,
            to_while_held_keys,
            alone_timeout_ms: None,
            frontmost_application_if: Vec::new(),
            frontmost_application_unless: Vec::new(),
        }
    }

    #[test]
    fn compiler_enforces_disjoint_domains_bounds_and_conflicts() {
        assert!(!is_supported_key(KEY_VOLUME_UP));
        assert!(!is_supported_key(KEY_F20_CARRIER));
        assert!(!is_supported_key(0xFF));
        assert!(CompiledRuleSet::compile(Vec::new()).is_err());

        // v1 chord rules: accept regular/fn/nav keys, reject modifiers, CapsLock, self-loop, duplicates.
        assert!(CompiledRuleSet::compile(vec![chord(KEY_F1, 0, KEY_HOME, 0)]).is_ok());
        assert!(
            CompiledRuleSet::compile(vec![chord(KEY_A, MOD_OPTION, KEY_A, MOD_COMMAND)]).is_ok()
        );
        for invalid in [
            chord(KEY_CAPS_LOCK, 0, KEY_ESCAPE, 0),
            chord(KEY_LEFT_CONTROL, 0, KEY_ESCAPE, 0),
            chord(KEY_A, 0, KEY_CAPS_LOCK, 0),
            chord(KEY_A, 0, KEY_LEFT_CONTROL, 0),
            chord(KEY_A, 16, KEY_C, 0),
            chord(KEY_A, 0, KEY_C, 16),
            chord(KEY_A, MOD_OPTION, KEY_A, MOD_OPTION),
            chord(KEY_F20_CARRIER, 0, KEY_A, 0),
        ] {
            assert!(CompiledRuleSet::compile(vec![invalid]).is_err());
        }
        assert!(
            CompiledRuleSet::compile(vec![
                chord(KEY_A, MOD_OPTION, KEY_C, MOD_COMMAND),
                chord(KEY_A, MOD_OPTION, KEY_V, MOD_COMMAND),
            ])
            .is_err()
        );

        // MAX_RULES boundary.
        let mut max_rules = Vec::new();
        for key in [KEY_A, KEY_C, KEY_V, KEY_ESCAPE] {
            for mods in 0..CHORD_COUNT as u8 {
                max_rules.push(chord(key, mods, KEY_A, (mods + 1) % CHORD_COUNT as u8));
            }
        }
        assert_eq!(max_rules.len(), MAX_RULES);
        assert!(CompiledRuleSet::compile(max_rules.clone()).is_ok());
        max_rules.push(chord(0x01, 0, KEY_A, 0));
        assert!(CompiledRuleSet::compile(max_rules).is_err());

        // modifierRemaps: strictly independent modifiers + CapsLock as fromKey; never regular keys or CapsLock target.
        assert!(
            CompiledRuleSet::compile_v2(
                Vec::new(),
                vec![
                    remap(KEY_CAPS_LOCK, KEY_LEFT_CONTROL),
                    remap(KEY_RIGHT_COMMAND, KEY_RIGHT_OPTION)
                ],
                Vec::new(),
            )
            .is_ok()
        );
        assert!(
            CompiledRuleSet::compile_v2(
                Vec::new(),
                vec![remap(KEY_CAPS_LOCK, KEY_ESCAPE)],
                Vec::new(),
            )
            .is_ok()
        );
        for invalid_remap in [
            remap(KEY_A, KEY_ESCAPE),
            remap(KEY_LEFT_CONTROL, KEY_CAPS_LOCK),
            remap(KEY_RIGHT_COMMAND, KEY_RIGHT_COMMAND),
        ] {
            assert!(
                CompiledRuleSet::compile_v2(Vec::new(), vec![invalid_remap], Vec::new()).is_err()
            );
        }

        // tapHoldRules: exact one of toWhileHeld / toWhileHeldKeys, side preservation, self-loop & conflict guards.
        let right_ctrl_hold = CompiledRuleSet::compile_v2(
            Vec::new(),
            Vec::new(),
            vec![tap_hold(
                KEY_RIGHT_CONTROL,
                Some(KeyAction {
                    key: KEY_ESCAPE,
                    modifiers: 0,
                }),
                None,
                Some(vec![KEY_RIGHT_CONTROL]),
            )],
        )
        .unwrap();
        assert_eq!(
            right_ctrl_hold
                .lookup_tap_hold(KEY_RIGHT_CONTROL, None)
                .unwrap()
                .to_while_held_sides,
            SIDE_RIGHT_CONTROL
        );
        let generic_ctrl_hold = CompiledRuleSet::compile_v2(
            Vec::new(),
            Vec::new(),
            vec![tap_hold(
                KEY_CAPS_LOCK,
                Some(KeyAction {
                    key: KEY_ESCAPE,
                    modifiers: 0,
                }),
                Some(MOD_CONTROL),
                None,
            )],
        )
        .unwrap();
        assert_eq!(
            generic_ctrl_hold
                .lookup_tap_hold(KEY_CAPS_LOCK, None)
                .unwrap()
                .to_while_held_sides,
            SIDE_LEFT_CONTROL
        );

        for invalid_th in [
            tap_hold(KEY_CAPS_LOCK, None, None, None),
            tap_hold(
                KEY_CAPS_LOCK,
                None,
                Some(MOD_CONTROL),
                Some(vec![KEY_LEFT_CONTROL]),
            ),
            tap_hold(KEY_CAPS_LOCK, None, Some(0), None),
            tap_hold(KEY_CAPS_LOCK, None, Some(16), None),
            tap_hold(KEY_CAPS_LOCK, None, None, Some(Vec::new())),
            tap_hold(KEY_CAPS_LOCK, None, None, Some(vec![KEY_A])),
            tap_hold(
                KEY_CAPS_LOCK,
                None,
                None,
                Some(vec![KEY_RIGHT_CONTROL, KEY_RIGHT_CONTROL]),
            ),
            tap_hold(KEY_RIGHT_CONTROL, None, None, Some(vec![KEY_RIGHT_CONTROL])),
            tap_hold(KEY_LEFT_CONTROL, None, Some(MOD_CONTROL), None),
            tap_hold(
                KEY_CAPS_LOCK,
                Some(KeyAction {
                    key: KEY_LEFT_CONTROL,
                    modifiers: 0,
                }),
                Some(MOD_CONTROL),
                None,
            ),
            tap_hold(
                KEY_CAPS_LOCK,
                Some(KeyAction {
                    key: KEY_CAPS_LOCK,
                    modifiers: 0,
                }),
                Some(MOD_CONTROL),
                None,
            ),
            TapHoldRule {
                alone_timeout_ms: Some(MIN_ALONE_TIMEOUT_MS - 1),
                ..tap_hold(KEY_CAPS_LOCK, None, Some(MOD_CONTROL), None)
            },
            TapHoldRule {
                alone_timeout_ms: Some(MAX_ALONE_TIMEOUT_MS + 1),
                ..tap_hold(KEY_CAPS_LOCK, None, Some(MOD_CONTROL), None)
            },
        ] {
            assert!(CompiledRuleSet::compile_v2(Vec::new(), Vec::new(), vec![invalid_th]).is_err());
        }

        // Cross-array conflicts rejected for identical conditions, allowed for distinct app conditions.
        assert!(
            CompiledRuleSet::compile_v2(
                Vec::new(),
                vec![remap(KEY_CAPS_LOCK, KEY_LEFT_CONTROL)],
                vec![tap_hold(KEY_CAPS_LOCK, None, Some(MOD_ALL), None)],
            )
            .is_err()
        );
        assert!(
            CompiledRuleSet::compile_v2(
                vec![chord(KEY_A, MOD_CONTROL, KEY_C, 0)],
                Vec::new(),
                vec![tap_hold(KEY_A, None, Some(MOD_CONTROL), None)],
            )
            .is_err()
        );
        let scoped_remap = ModifierRemapRule {
            frontmost_application_if: vec!["com.apple.Safari".to_owned()],
            ..remap(KEY_CAPS_LOCK, KEY_ESCAPE)
        };
        let scoped_th = TapHoldRule {
            frontmost_application_if: vec!["com.apple.Terminal".to_owned()],
            ..tap_hold(
                KEY_CAPS_LOCK,
                Some(KeyAction {
                    key: KEY_ESCAPE,
                    modifiers: 0,
                }),
                Some(MOD_CONTROL),
                None,
            )
        };
        let compiled =
            CompiledRuleSet::compile_v2(Vec::new(), vec![scoped_remap], vec![scoped_th]).unwrap();
        assert!(compiled.uses_caps_lock_for_app(Some("com.apple.terminal")));
        assert!(compiled.uses_caps_lock_for_app(Some("com.apple.safari")));
        assert!(!compiled.uses_caps_lock_for_app(Some("com.apple.finder")));
    }

    #[test]
    fn app_conditions_and_payload_serde_preserve_v1_v2_and_hid_status() {
        let cond = AppCondition::compile(
            vec![
                "Com.Apple.Terminal".to_owned(),
                "  com.mitchellh.ghostty ".to_owned(),
            ],
            vec!["com.apple.terminal".to_owned()],
        )
        .unwrap();
        assert!(!cond.matches(Some("COM.APPLE.TERMINAL")));
        assert!(cond.matches(Some("com.mitchellh.ghostty")));
        assert!(!cond.matches(None));
        assert!(AppCondition::compile(vec!["bad id".to_owned()], Vec::new()).is_err());
        assert!(AppCondition::compile(vec!["".to_owned()], Vec::new()).is_err());

        // v1 payload remains 100% compatible.
        let v1: ApplyRequest = serde_json::from_value(serde_json::json!({
            "owner": "p",
            "leaseId": "l1",
            "rules": [{ "fromKey": 8, "fromModifiers": 4, "toKey": 8, "toModifiers": 8 }]
        }))
        .unwrap();
        assert_eq!((v1.owner.as_str(), v1.lease_id.as_str()), ("p", "l1"));
        assert_eq!(
            CompiledRuleSet::compile_v2(v1.rules, v1.modifier_remaps, v1.tap_hold_rules)
                .unwrap()
                .len(),
            1
        );

        // v2 payload with toWhileHeldKeys + app conditions.
        let v2: ApplyRequest = serde_json::from_value(serde_json::json!({
            "owner": "p",
            "leaseId": "l2",
            "modifierRemaps": [{ "fromKey": 54, "toKey": 61 }],
            "tapHoldRules": [{
                "fromKey": 62,
                "toIfAlone": { "key": 53 },
                "toWhileHeldKeys": [62],
                "frontmostApplicationUnless": ["com.apple.Finder"]
            }]
        }))
        .unwrap();
        assert_eq!(
            CompiledRuleSet::compile_v2(v2.rules, v2.modifier_remaps, v2.tap_hold_rules)
                .unwrap()
                .len(),
            2
        );

        // HID failure status serializes cleanly for plugin-sdk consumers.
        let hid_err = serde_json::to_value(StatusSnapshot {
            supported: true,
            status: StatusCode::HidMappingUnavailable,
            rule_count: 1,
            active_lease_id: Some("l2".to_owned()),
            error: Some("no HID keyboard devices found".to_owned()),
        })
        .unwrap();
        assert_eq!(hid_err["status"], "hidMappingUnavailable");
        assert!(hid_err.get("hidMappingUnavailable").is_none());
        assert_eq!(hid_err["error"], "no HID keyboard devices found");
    }

    #[test]
    fn lease_revocation_tears_down_and_releases_held_state() {
        let _guard = crate::leases::global_test_lock();
        crate::leases::clear_all(crate::leases::RevokeReason::ShellShutdown);
        let mut engine = KeyMappingEngine::default();
        let compiled = CompiledRuleSet::compile_v2(
            vec![chord(KEY_C, MOD_OPTION, KEY_C, MOD_COMMAND)],
            Vec::new(),
            vec![tap_hold(
                KEY_CAPS_LOCK,
                Some(KeyAction {
                    key: KEY_ESCAPE,
                    modifiers: 0,
                }),
                Some(MOD_CONTROL),
                None,
            )],
        )
        .unwrap();
        engine.replace_rules(compiled);
        engine.handle_event(
            InputEvent::KeyDown {
                key: KEY_C,
                physical_mods: PhysicalModifiers::from_generic(MOD_OPTION),
                is_autorepeat: false,
                timestamp_ms: 100,
            },
            None,
        );
        engine.handle_event(
            InputEvent::KeyDown {
                key: KEY_CAPS_LOCK,
                physical_mods: PhysicalModifiers::default(),
                is_autorepeat: false,
                timestamp_ms: 110,
            },
            None,
        );

        let shared_engine = Arc::new(Mutex::new(engine));
        let released = Arc::new(Mutex::new(Vec::<OutputEvent>::new()));
        let eng_hook = Arc::clone(&shared_engine);
        let rel_hook = Arc::clone(&released);

        let lease = crate::leases::grant_for_test(
            "test-plugin-key-mapping-v2",
            crate::leases::PrivilegedCapability::KeyMapping,
        );
        let lease_id = lease.lease_id.clone();
        crate::leases::on_revoke("test-key-mapping-v2-teardown", move |revoked, _reason| {
            if revoked.lease_id == lease_id {
                let events = eng_hook.lock().unwrap().clear_rules();
                rel_hook.lock().unwrap().extend(events);
            }
        });
        assert!(crate::leases::revoke_by_id(
            &lease.lease_id,
            crate::leases::RevokeReason::UserRevoked,
        ));

        let events = released.lock().unwrap();
        assert!(events.iter().any(|ev| matches!(
            ev,
            OutputEvent::FlagsChanged {
                key: KEY_LEFT_CONTROL,
                pressed: false,
                modifiers: EffectiveModifiers {
                    generic: 0,
                    sides: 0
                }
            }
        )));
        assert!(
            events
                .iter()
                .any(|ev| matches!(ev, OutputEvent::KeyUp { key: KEY_C, .. }))
        );
        assert_eq!(shared_engine.lock().unwrap().active_virtual_modifiers(), 0);
        assert_eq!(shared_engine.lock().unwrap().rule_count(), 0);
    }
}
