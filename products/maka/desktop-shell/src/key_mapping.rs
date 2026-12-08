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
//!
//! macOS materializes active rule sets through a pure-Rust `CGEventTap` +
//! `IOKit` HID `UserKeyMapping` engine in `appkit::key_mapping`; non-macOS
//! targets degrade gracefully with `{ supported: false, status: "unsupported" }`.

#[cfg(any(target_os = "macos", test))]
pub(crate) mod state_machine;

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
pub(crate) const MAX_APP_CONDITIONS_PER_RULE: usize = 32;
#[cfg(any(target_os = "macos", test))]
pub(crate) const MAX_BUNDLE_ID_LEN: usize = 255;
#[cfg(any(target_os = "macos", test))]
pub(crate) const DEFAULT_ALONE_TIMEOUT_MS: u32 = 250;
#[cfg(any(target_os = "macos", test))]
pub(crate) const MIN_ALONE_TIMEOUT_MS: u32 = 50;
#[cfg(any(target_os = "macos", test))]
pub(crate) const MAX_ALONE_TIMEOUT_MS: u32 = 2000;

// macOS Carbon virtual key codes for independent modifiers and CapsLock.
#[cfg(any(target_os = "macos", test))]
pub(crate) const KEY_RIGHT_COMMAND: u16 = 0x36; // 54
#[cfg(any(target_os = "macos", test))]
pub(crate) const KEY_LEFT_COMMAND: u16 = 0x37; // 55
#[cfg(any(target_os = "macos", test))]
pub(crate) const KEY_LEFT_SHIFT: u16 = 0x38; // 56
#[cfg(any(target_os = "macos", test))]
pub(crate) const KEY_CAPS_LOCK: u16 = 0x39; // 57
#[cfg(any(target_os = "macos", test))]
pub(crate) const KEY_LEFT_OPTION: u16 = 0x3A; // 58
#[cfg(any(target_os = "macos", test))]
pub(crate) const KEY_LEFT_CONTROL: u16 = 0x3B; // 59
#[cfg(any(target_os = "macos", test))]
pub(crate) const KEY_RIGHT_SHIFT: u16 = 0x3C; // 60
#[cfg(any(target_os = "macos", test))]
pub(crate) const KEY_RIGHT_OPTION: u16 = 0x3D; // 61
#[cfg(any(target_os = "macos", test))]
pub(crate) const KEY_RIGHT_CONTROL: u16 = 0x3E; // 62

// Generic 4-bit modifier bitmask (compatible with v1).
#[cfg(any(target_os = "macos", test))]
pub(crate) const MOD_SHIFT: u8 = 1 << 0; // 1
#[cfg(any(target_os = "macos", test))]
pub(crate) const MOD_CONTROL: u8 = 1 << 1; // 2
#[cfg(any(target_os = "macos", test))]
pub(crate) const MOD_OPTION: u8 = 1 << 2; // 4
#[cfg(any(target_os = "macos", test))]
pub(crate) const MOD_COMMAND: u8 = 1 << 3; // 8
#[cfg(test)]
pub(crate) const MOD_ALL: u8 = MOD_SHIFT | MOD_CONTROL | MOD_OPTION | MOD_COMMAND;

#[cfg(any(target_os = "macos", test))]
pub(crate) fn modifier_bit_for_key(key: u16) -> Option<u8> {
    match key {
        KEY_LEFT_SHIFT | KEY_RIGHT_SHIFT => Some(MOD_SHIFT),
        KEY_LEFT_CONTROL | KEY_RIGHT_CONTROL => Some(MOD_CONTROL),
        KEY_LEFT_OPTION | KEY_RIGHT_OPTION => Some(MOD_OPTION),
        KEY_LEFT_COMMAND | KEY_RIGHT_COMMAND => Some(MOD_COMMAND),
        _ => None,
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn is_modifier_key(key: u16) -> bool {
    modifier_bit_for_key(key).is_some()
}

/// Normalized frontmost-application filter attached to any rule.
#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct AppCondition {
    /// Sorted, deduplicated lowercase bundle IDs. If non-empty, frontmost app MUST match.
    pub(crate) if_bundle_ids: Vec<String>,
    /// Sorted, deduplicated lowercase bundle IDs. If non-empty, frontmost app MUST NOT match.
    pub(crate) unless_bundle_ids: Vec<String>,
}

#[cfg(any(target_os = "macos", test))]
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

    /// Evaluates the condition against an already-lowercased frontmost bundle ID
    /// (zero allocation on the CGEventTap hot path).
    ///
    /// Precedence: `unless` (deny list) always wins over `if` (allow list).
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

#[cfg(any(target_os = "macos", test))]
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

#[cfg(any(target_os = "macos", test))]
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

/// 1:1 simple remap for keys, independent left/right modifiers, or CapsLock.
#[cfg(any(target_os = "macos", test))]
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

/// Key + optional modifier bitmask emitted on Tap-Hold `toIfAlone`.
#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct KeyAction {
    pub(crate) key: u16,
    #[serde(default)]
    pub(crate) modifiers: u8,
}

/// Karabiner-style Tap-Hold rule (`toIfAlone` + `toWhileHeld`).
#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct TapHoldRule {
    pub(crate) from_key: u16,
    #[serde(default)]
    pub(crate) to_if_alone: Option<KeyAction>,
    pub(crate) to_while_held: u8,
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
    #[cfg(target_os = "macos")]
    Inactive,
    #[cfg(target_os = "macos")]
    Active,
    #[cfg(target_os = "macos")]
    PermissionRequired,
    #[cfg(target_os = "macos")]
    SecureInput,
    #[cfg(target_os = "macos")]
    InvalidRules,
    #[cfg(target_os = "macos")]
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
    // Carbon virtual key codes from HIToolbox/Events.h:
    // - ANSI letters/digits, Return, Tab, Space, Delete, Escape
    // - Independent left/right modifiers (54..=62) + CapsLock (57)
    // - Function keys F1..F12
    // - Navigation keys: Home, End, PageUp, PageDown, ForwardDelete, and arrows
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
            // RightCommand(0x36), LeftCommand(0x37), LeftShift(0x38), CapsLock(0x39),
            // LeftOption(0x3A), LeftControl(0x3B), RightShift(0x3C), RightOption(0x3D),
            // RightControl(0x3E)
            | 0x36..=0x3E
            // F5(0x60), F6(0x61), F7(0x62), F3(0x63), F8(0x64), F9(0x65), F11(0x67),
            // F10(0x6D), F12(0x6F)
            | 0x60..=0x65
            | 0x67
            | 0x6D
            | 0x6F
            // Home(0x73), PageUp(0x74), ForwardDelete(0x75), F4(0x76), End(0x77),
            // F2(0x78), PageDown(0x79), F1(0x7A), Left/Right/Down/Up arrows(0x7B..=0x7E)
            | 0x73..=0x7E
    )
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CompiledChordRule {
    pub(crate) from_key: u16,
    pub(crate) to_key: u16,
    pub(crate) from_modifiers: u8,
    pub(crate) to_modifiers: u8,
    pub(crate) condition: AppCondition,
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CompiledModifierRemap {
    pub(crate) from_key: u16,
    pub(crate) to_key: u16,
    pub(crate) condition: AppCondition,
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CompiledTapHoldRule {
    pub(crate) from_key: u16,
    pub(crate) to_if_alone: Option<KeyAction>,
    pub(crate) to_while_held: u8,
    pub(crate) alone_timeout_ms: u32,
    pub(crate) condition: AppCondition,
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Debug)]
pub(crate) struct CompiledRuleSet {
    chord_rules: Vec<CompiledChordRule>,
    modifier_remaps: Vec<CompiledModifierRemap>,
    tap_hold_rules: Vec<CompiledTapHoldRule>,
    // Small bitmask acceleration for fast O(1) miss rejection on the CGEventTap hot path.
    chord_has_key: [[bool; CHORD_COUNT]; KEY_COUNT],
    remap_has_key: [bool; KEY_COUNT],
    tap_hold_has_key: [bool; KEY_COUNT],
    uses_caps_lock: bool,
}

#[cfg(any(target_os = "macos", test))]
impl Default for CompiledRuleSet {
    fn default() -> Self {
        Self {
            chord_rules: Vec::new(),
            modifier_remaps: Vec::new(),
            tap_hold_rules: Vec::new(),
            chord_has_key: [[false; CHORD_COUNT]; KEY_COUNT],
            remap_has_key: [false; KEY_COUNT],
            tap_hold_has_key: [false; KEY_COUNT],
            uses_caps_lock: false,
        }
    }
}

#[cfg(any(target_os = "macos", test))]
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

        // 1. Validate & compile chord rules (v1 compatible + optional app conditions).
        for rule in rules {
            if !is_supported_key(rule.from_key) {
                return Err(format!("unsupported fromKey: {}", rule.from_key));
            }
            if !is_supported_key(rule.to_key) {
                return Err(format!("unsupported toKey: {}", rule.to_key));
            }
            if is_modifier_key(rule.from_key) {
                return Err(format!(
                    "modifier key {} must use modifierRemaps or tapHoldRules instead of chord rules",
                    rule.from_key
                ));
            }
            if is_modifier_key(rule.to_key) {
                return Err(format!(
                    "modifier key {} cannot be a chord rule toKey; use modifierRemaps or tapHoldRules",
                    rule.to_key
                ));
            }
            if rule.to_key == KEY_CAPS_LOCK {
                return Err(format!(
                    "CapsLock ({KEY_CAPS_LOCK}) cannot be a chord rule toKey"
                ));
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

            if rule.from_key == KEY_CAPS_LOCK {
                compiled.uses_caps_lock = true;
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

        // 2. Validate & compile 1:1 simple key / modifier remaps.
        for remap in modifier_remaps {
            if !is_supported_key(remap.from_key) {
                return Err(format!(
                    "unsupported modifierRemap fromKey: {}",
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
            let conflicts_with_chord = compiled.chord_rules.iter().any(|existing| {
                existing.from_key == remap.from_key && existing.condition == condition
            });
            if conflicts_with_chord {
                return Err(format!(
                    "conflicting modifierRemap and chord rule for fromKey {}",
                    remap.from_key
                ));
            }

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

        // 3. Validate & compile Karabiner-style Tap-Hold rules.
        for tap_hold in tap_hold_rules {
            if !is_supported_key(tap_hold.from_key) {
                return Err(format!(
                    "unsupported tapHoldRule fromKey: {}",
                    tap_hold.from_key
                ));
            }
            if tap_hold.to_while_held == 0 || usize::from(tap_hold.to_while_held) >= CHORD_COUNT {
                return Err(format!(
                    "tapHoldRule toWhileHeld must be in range 1..=15, got {}",
                    tap_hold.to_while_held
                ));
            }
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
            } else if modifier_bit_for_key(tap_hold.from_key) == Some(tap_hold.to_while_held) {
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
            let conflicts_with_remap = compiled.modifier_remaps.iter().any(|existing| {
                existing.from_key == tap_hold.from_key && existing.condition == condition
            });
            if conflicts_with_remap {
                return Err(format!(
                    "conflicting tapHoldRule and modifierRemap for fromKey {}",
                    tap_hold.from_key
                ));
            }
            let conflicts_with_chord = compiled.chord_rules.iter().any(|existing| {
                existing.from_key == tap_hold.from_key && existing.condition == condition
            });
            if conflicts_with_chord {
                return Err(format!(
                    "conflicting tapHoldRule and chord rule for fromKey {}",
                    tap_hold.from_key
                ));
            }

            if tap_hold.from_key == KEY_CAPS_LOCK {
                compiled.uses_caps_lock = true;
            }
            compiled.tap_hold_has_key[usize::from(tap_hold.from_key)] = true;
            compiled.tap_hold_rules.push(CompiledTapHoldRule {
                from_key: tap_hold.from_key,
                to_if_alone: tap_hold.to_if_alone,
                to_while_held: tap_hold.to_while_held,
                alone_timeout_ms,
                condition,
            });
        }

        Ok(compiled)
    }

    pub(crate) fn len(&self) -> usize {
        self.chord_rules.len() + self.modifier_remaps.len() + self.tap_hold_rules.len()
    }

    pub(crate) fn uses_caps_lock(&self) -> bool {
        self.uses_caps_lock
    }

    pub(crate) fn uses_caps_lock_for_app(&self, frontmost_lowercase: Option<&str>) -> bool {
        if !self.uses_caps_lock() {
            return false;
        }
        self.tap_hold_rules.iter().any(|rule| {
            rule.from_key == KEY_CAPS_LOCK && rule.condition.matches_normalized(frontmost_lowercase)
        }) || self.modifier_remaps.iter().any(|remap| {
            remap.from_key == KEY_CAPS_LOCK
                && remap.condition.matches_normalized(frontmost_lowercase)
        }) || self.chord_rules.iter().any(|rule| {
            rule.from_key == KEY_CAPS_LOCK && rule.condition.matches_normalized(frontmost_lowercase)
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

#[cfg(any(target_os = "macos", test))]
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
    match CompiledRuleSet::compile_v2(
        request.rules,
        request.modifier_remaps,
        request.tap_hold_rules,
    ) {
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
    use crate::key_mapping::state_machine::{
        EffectiveModifiers, InputEvent, KeyMappingEngine, OutputEvent, PhysicalModifiers,
        SIDE_LEFT_COMMAND, SIDE_LEFT_CONTROL,
    };
    use std::sync::{Arc, Mutex};

    const KEY_A: u16 = 0x00;
    const KEY_C: u16 = 0x08;
    const KEY_V: u16 = 0x09;
    const KEY_ESCAPE: u16 = 0x35;
    const KEY_F1: u16 = 0x7A;
    const KEY_F12: u16 = 0x6F;
    const KEY_HOME: u16 = 0x73;
    const KEY_END: u16 = 0x77;
    const KEY_PAGE_UP: u16 = 0x74;
    const KEY_PAGE_DOWN: u16 = 0x79;
    const KEY_FORWARD_DELETE: u16 = 0x75;
    const KEY_VOLUME_UP: u16 = 0x48;
    const KEY_F20_CARRIER: u16 = 0x5A;

    fn rule(from_key: u16, from_modifiers: u8, to_key: u16, to_modifiers: u8) -> KeyMappingRule {
        KeyMappingRule {
            from_key,
            to_key,
            from_modifiers,
            to_modifiers,
            frontmost_application_if: Vec::new(),
            frontmost_application_unless: Vec::new(),
        }
    }

    #[test]
    fn allowlist_covers_modifiers_capslock_function_and_navigation_keys() {
        for key in [
            KEY_RIGHT_COMMAND,
            KEY_LEFT_COMMAND,
            KEY_LEFT_SHIFT,
            KEY_CAPS_LOCK,
            KEY_LEFT_OPTION,
            KEY_LEFT_CONTROL,
            KEY_RIGHT_SHIFT,
            KEY_RIGHT_OPTION,
            KEY_RIGHT_CONTROL,
            // F1..F12
            0x7A,
            0x78,
            0x63,
            0x76,
            0x60,
            0x61,
            0x62,
            0x64,
            0x65,
            0x6D,
            0x67,
            0x6F,
            // Navigation
            KEY_HOME,
            KEY_END,
            KEY_PAGE_UP,
            KEY_PAGE_DOWN,
            KEY_FORWARD_DELETE,
        ] {
            assert!(
                is_supported_key(key),
                "expected key {key:#x} to be supported"
            );
        }
        // Volume keys, internal F20 carrier, and out-of-range codes must remain rejected.
        assert!(!is_supported_key(KEY_VOLUME_UP));
        assert!(!is_supported_key(KEY_F20_CARRIER));
        assert!(!is_supported_key(0xFF));
    }

    #[test]
    fn compiler_validates_bounds_allowlist_duplicates_and_self_loops() {
        assert!(CompiledRuleSet::compile(Vec::new()).is_err());

        // Function and navigation keys are now accepted in v2.
        assert!(CompiledRuleSet::compile(vec![rule(KEY_F1, 0, KEY_ESCAPE, 0)]).is_ok());
        assert!(CompiledRuleSet::compile(vec![rule(KEY_F12, 0, KEY_HOME, 0)]).is_ok());
        assert!(CompiledRuleSet::compile(vec![rule(KEY_FORWARD_DELETE, 0, KEY_END, 0)]).is_ok());

        // Truly unsupported key codes (volume / F20 carrier / out-of-range) are rejected.
        assert!(CompiledRuleSet::compile(vec![rule(KEY_VOLUME_UP, 0, KEY_A, 0)]).is_err());
        assert!(CompiledRuleSet::compile(vec![rule(KEY_F20_CARRIER, 0, KEY_A, 0)]).is_err());
        assert!(CompiledRuleSet::compile(vec![rule(KEY_A, 0, 0xFF, 0)]).is_err());

        // Modifier keys must use modifierRemaps/tapHoldRules, not chord rules.
        assert!(CompiledRuleSet::compile(vec![rule(KEY_LEFT_SHIFT, 0, KEY_A, 0)]).is_err());
        assert!(CompiledRuleSet::compile(vec![rule(KEY_A, 0, KEY_RIGHT_OPTION, 0)]).is_err());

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

        // Duplicate unconditional source chord is rejected.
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
    fn compiler_validates_v2_modifier_remaps_and_tap_hold_rules() {
        // Valid 1:1 CapsLock -> LeftControl and RightCommand -> RightOption.
        let compiled = CompiledRuleSet::compile_v2(
            Vec::new(),
            vec![
                ModifierRemapRule {
                    from_key: KEY_CAPS_LOCK,
                    to_key: KEY_LEFT_CONTROL,
                    frontmost_application_if: Vec::new(),
                    frontmost_application_unless: Vec::new(),
                },
                ModifierRemapRule {
                    from_key: KEY_RIGHT_COMMAND,
                    to_key: KEY_RIGHT_OPTION,
                    frontmost_application_if: Vec::new(),
                    frontmost_application_unless: Vec::new(),
                },
            ],
            Vec::new(),
        )
        .unwrap();
        assert_eq!(compiled.len(), 2);
        assert!(compiled.uses_caps_lock());

        // Self-loop modifier remap is rejected.
        assert!(
            CompiledRuleSet::compile_v2(
                Vec::new(),
                vec![ModifierRemapRule {
                    from_key: KEY_LEFT_CONTROL,
                    to_key: KEY_LEFT_CONTROL,
                    frontmost_application_if: Vec::new(),
                    frontmost_application_unless: Vec::new(),
                }],
                Vec::new(),
            )
            .is_err()
        );

        // Invalid tapHold timeout (< 50 or > 2000) is rejected.
        assert!(
            CompiledRuleSet::compile_v2(
                Vec::new(),
                Vec::new(),
                vec![TapHoldRule {
                    from_key: KEY_CAPS_LOCK,
                    to_if_alone: Some(KeyAction {
                        key: KEY_ESCAPE,
                        modifiers: 0,
                    }),
                    to_while_held: MOD_CONTROL,
                    alone_timeout_ms: Some(10),
                    frontmost_application_if: Vec::new(),
                    frontmost_application_unless: Vec::new(),
                }],
            )
            .is_err()
        );
        assert!(
            CompiledRuleSet::compile_v2(
                Vec::new(),
                Vec::new(),
                vec![TapHoldRule {
                    from_key: KEY_CAPS_LOCK,
                    to_if_alone: Some(KeyAction {
                        key: KEY_ESCAPE,
                        modifiers: 0,
                    }),
                    to_while_held: MOD_CONTROL,
                    alone_timeout_ms: Some(5000),
                    frontmost_application_if: Vec::new(),
                    frontmost_application_unless: Vec::new(),
                }],
            )
            .is_err()
        );

        // toWhileHeld == 0 or > 15 is rejected.
        assert!(
            CompiledRuleSet::compile_v2(
                Vec::new(),
                Vec::new(),
                vec![TapHoldRule {
                    from_key: KEY_CAPS_LOCK,
                    to_if_alone: Some(KeyAction {
                        key: KEY_ESCAPE,
                        modifiers: 0,
                    }),
                    to_while_held: 0,
                    alone_timeout_ms: None,
                    frontmost_application_if: Vec::new(),
                    frontmost_application_unless: Vec::new(),
                }],
            )
            .is_err()
        );

        // Self-loop tapHoldRule (LeftControl -> Control with no toIfAlone) is rejected.
        assert!(
            CompiledRuleSet::compile_v2(
                Vec::new(),
                Vec::new(),
                vec![TapHoldRule {
                    from_key: KEY_LEFT_CONTROL,
                    to_if_alone: None,
                    to_while_held: MOD_CONTROL,
                    alone_timeout_ms: None,
                    frontmost_application_if: Vec::new(),
                    frontmost_application_unless: Vec::new(),
                }],
            )
            .is_err()
        );

        // Conflicting unconditional modifierRemap + tapHoldRule on same key is rejected.
        assert!(
            CompiledRuleSet::compile_v2(
                Vec::new(),
                vec![ModifierRemapRule {
                    from_key: KEY_CAPS_LOCK,
                    to_key: KEY_LEFT_CONTROL,
                    frontmost_application_if: Vec::new(),
                    frontmost_application_unless: Vec::new(),
                }],
                vec![TapHoldRule {
                    from_key: KEY_CAPS_LOCK,
                    to_if_alone: Some(KeyAction {
                        key: KEY_ESCAPE,
                        modifiers: 0,
                    }),
                    to_while_held: MOD_ALL,
                    alone_timeout_ms: None,
                    frontmost_application_if: Vec::new(),
                    frontmost_application_unless: Vec::new(),
                }],
            )
            .is_err()
        );
    }

    #[test]
    fn app_conditions_normalize_case_and_enforce_unless_priority() {
        let cond = AppCondition::compile(
            vec![
                "com.apple.Safari".to_owned(),
                "COM.APPLE.TERMINAL".to_owned(),
            ],
            vec!["com.apple.terminal".to_owned()],
        )
        .unwrap();

        // Allow list matches case-insensitively.
        assert!(cond.matches(Some("com.apple.safari")));
        assert!(cond.matches(Some("COM.APPLE.SAFARI")));
        // Deny list (`unless`) takes precedence over allow list (`if`).
        assert!(!cond.matches(Some("com.apple.Terminal")));
        assert!(!cond.matches(Some("com.apple.terminal")));
        // Non-matching or unknown app is rejected when `if` is non-empty.
        assert!(!cond.matches(Some("com.microsoft.vscode")));
        assert!(!cond.matches(None));

        // Invalid bundle IDs (empty / whitespace) are rejected.
        assert!(AppCondition::compile(vec!["   ".to_owned()], Vec::new()).is_err());
        assert!(AppCondition::compile(Vec::new(), vec!["com.foo bar".to_owned()]).is_err());

        // Distinct app conditions on the same chord are allowed; first matching wins.
        let mut r_term = rule(KEY_A, MOD_OPTION, KEY_C, MOD_COMMAND);
        r_term.frontmost_application_if = vec!["com.apple.Terminal".to_owned()];
        let mut r_other = rule(KEY_A, MOD_OPTION, KEY_V, MOD_COMMAND);
        r_other.frontmost_application_unless = vec!["com.apple.Terminal".to_owned()];

        let compiled = CompiledRuleSet::compile(vec![r_term, r_other]).unwrap();
        assert_eq!(
            compiled
                .lookup_chord(KEY_A, MOD_OPTION, Some("com.apple.terminal"))
                .map(|r| r.to_key),
            Some(KEY_C)
        );
        assert_eq!(
            compiled
                .lookup_chord(KEY_A, MOD_OPTION, Some("com.apple.safari"))
                .map(|r| r.to_key),
            Some(KEY_V)
        );
    }

    #[test]
    fn v1_and_v2_apply_payloads_deserialize_cleanly() {
        // Exact v1 JSON payload from maka-plugin-keyboard v0.3.0.
        let v1_json = serde_json::json!({
            "owner": "ui-keyboard",
            "leaseId": "lease-1",
            "rules": [
                {
                    "fromKey": 0,
                    "fromModifiers": 4,
                    "toKey": 8,
                    "toModifiers": 8
                }
            ]
        });
        let v1: ApplyRequest = serde_json::from_value(v1_json).unwrap();
        assert_eq!(v1.owner, "ui-keyboard");
        assert_eq!(v1.lease_id, "lease-1");
        assert_eq!(v1.rules.len(), 1);
        assert!(v1.modifier_remaps.is_empty());
        assert!(v1.tap_hold_rules.is_empty());
        assert!(
            CompiledRuleSet::compile_v2(v1.rules, v1.modifier_remaps, v1.tap_hold_rules).is_ok()
        );

        // Full v2 JSON payload with tapHoldRules, modifierRemaps, and app conditions.
        let v2_json = serde_json::json!({
            "owner": "ui-keyboard",
            "leaseId": "lease-2",
            "tapHoldRules": [
                {
                    "fromKey": 57,
                    "toIfAlone": { "key": 53 },
                    "toWhileHeld": 2,
                    "aloneTimeoutMs": 280
                }
            ],
            "modifierRemaps": [
                {
                    "fromKey": 54,
                    "toKey": 61,
                    "frontmostApplicationUnless": ["com.apple.Terminal"]
                }
            ]
        });
        let v2: ApplyRequest = serde_json::from_value(v2_json).unwrap();
        assert_eq!(v2.owner, "ui-keyboard");
        assert_eq!(v2.lease_id, "lease-2");
        assert!(v2.rules.is_empty());
        assert_eq!(v2.tap_hold_rules.len(), 1);
        assert_eq!(v2.modifier_remaps.len(), 1);
        let compiled =
            CompiledRuleSet::compile_v2(v2.rules, v2.modifier_remaps, v2.tap_hold_rules).unwrap();
        assert_eq!(compiled.len(), 2);
        assert!(compiled.uses_caps_lock());
    }

    #[test]
    fn lease_revocation_triggers_teardown_and_releases_held_keys_and_modifiers() {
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

        let engine = Arc::new(Mutex::new(KeyMappingEngine::default()));
        let released = Arc::new(Mutex::new(Vec::<OutputEvent>::new()));
        let active_lease = Arc::new(Mutex::new(Some(granted.lease_id.clone())));

        {
            let mut eng = engine.lock().unwrap();
            let compiled = CompiledRuleSet::compile_v2(
                vec![rule(KEY_A, MOD_OPTION, KEY_C, MOD_COMMAND)],
                Vec::new(),
                vec![TapHoldRule {
                    from_key: KEY_CAPS_LOCK,
                    to_if_alone: Some(KeyAction {
                        key: KEY_ESCAPE,
                        modifiers: 0,
                    }),
                    to_while_held: MOD_CONTROL,
                    alone_timeout_ms: Some(250),
                    frontmost_application_if: Vec::new(),
                    frontmost_application_unless: Vec::new(),
                }],
            )
            .unwrap();
            eng.replace_rules(compiled);
            let _ = eng.handle_event(
                InputEvent::KeyDown {
                    key: KEY_A,
                    physical_mods: PhysicalModifiers::from_generic(MOD_OPTION),
                    is_autorepeat: false,
                    timestamp_ms: 10,
                },
                None,
            );
            let _ = eng.handle_event(
                InputEvent::KeyDown {
                    key: KEY_CAPS_LOCK,
                    physical_mods: PhysicalModifiers::default(),
                    is_autorepeat: false,
                    timestamp_ms: 20,
                },
                None,
            );
            assert_eq!(eng.active_virtual_modifiers(), MOD_CONTROL);
            assert!(eng.uses_caps_lock());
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
                rel_hook.lock().unwrap().extend(eng.clear_rules());
            }
        });

        crate::leases::clear_all(crate::leases::RevokeReason::UserRevoked);

        assert!(!crate::leases::verify(
            &granted.lease_id,
            "ui-km-test",
            crate::leases::PrivilegedCapability::KeyMapping,
        ));
        assert_eq!(
            *released.lock().unwrap(),
            vec![
                OutputEvent::KeyUp {
                    key: KEY_C,
                    modifiers: EffectiveModifiers {
                        generic: MOD_COMMAND,
                        sides: SIDE_LEFT_COMMAND,
                    },
                },
                OutputEvent::FlagsChanged {
                    key: KEY_LEFT_CONTROL,
                    pressed: false,
                    modifiers: EffectiveModifiers::default(),
                },
            ]
        );
        assert_eq!(engine.lock().unwrap().rule_count(), 0);
        assert_eq!(engine.lock().unwrap().active_virtual_modifiers(), 0);
        assert!(active_lease.lock().unwrap().is_none());
        // Verify side constant usage so non-macOS test builds have zero dead_code warnings.
        assert_ne!(SIDE_LEFT_CONTROL, 0);
    }

    #[test]
    fn compiler_rejects_capslock_as_target_and_asymmetric_chord_conflicts() {
        // CapsLock cannot be a target key in chord rules, modifierRemaps, or tapHold toIfAlone.
        assert!(CompiledRuleSet::compile(vec![rule(KEY_A, 0, KEY_CAPS_LOCK, 0)]).is_err());
        assert!(
            CompiledRuleSet::compile_v2(
                Vec::new(),
                vec![ModifierRemapRule {
                    from_key: KEY_RIGHT_OPTION,
                    to_key: KEY_CAPS_LOCK,
                    frontmost_application_if: Vec::new(),
                    frontmost_application_unless: Vec::new(),
                }],
                Vec::new(),
            )
            .is_err()
        );
        assert!(
            CompiledRuleSet::compile_v2(
                Vec::new(),
                Vec::new(),
                vec![TapHoldRule {
                    from_key: KEY_LEFT_CONTROL,
                    to_if_alone: Some(KeyAction {
                        key: KEY_CAPS_LOCK,
                        modifiers: 0,
                    }),
                    to_while_held: MOD_CONTROL,
                    alone_timeout_ms: None,
                    frontmost_application_if: Vec::new(),
                    frontmost_application_unless: Vec::new(),
                }],
            )
            .is_err()
        );

        // Chord rule shadowed by modifierRemap on the same (fromKey, condition) is rejected.
        assert!(
            CompiledRuleSet::compile_v2(
                vec![rule(KEY_A, MOD_COMMAND, KEY_C, MOD_COMMAND)],
                vec![ModifierRemapRule {
                    from_key: KEY_A,
                    to_key: KEY_ESCAPE,
                    frontmost_application_if: Vec::new(),
                    frontmost_application_unless: Vec::new(),
                }],
                Vec::new(),
            )
            .is_err()
        );

        // Chord rule shadowed by tapHoldRule on the same (fromKey, condition) is rejected.
        assert!(
            CompiledRuleSet::compile_v2(
                vec![rule(KEY_CAPS_LOCK, MOD_COMMAND, KEY_ESCAPE, 0)],
                Vec::new(),
                vec![TapHoldRule {
                    from_key: KEY_CAPS_LOCK,
                    to_if_alone: Some(KeyAction {
                        key: KEY_ESCAPE,
                        modifiers: 0,
                    }),
                    to_while_held: MOD_CONTROL,
                    alone_timeout_ms: None,
                    frontmost_application_if: Vec::new(),
                    frontmost_application_unless: Vec::new(),
                }],
            )
            .is_err()
        );

        // Distinct app conditions on the same fromKey across chord + tapHold remain valid.
        let mut chord_safari = rule(KEY_CAPS_LOCK, MOD_COMMAND, KEY_ESCAPE, 0);
        chord_safari.frontmost_application_if = vec!["com.apple.Safari".to_owned()];
        let compiled = CompiledRuleSet::compile_v2(
            vec![chord_safari],
            Vec::new(),
            vec![TapHoldRule {
                from_key: KEY_CAPS_LOCK,
                to_if_alone: Some(KeyAction {
                    key: KEY_ESCAPE,
                    modifiers: 0,
                }),
                to_while_held: MOD_CONTROL,
                alone_timeout_ms: None,
                frontmost_application_if: vec!["com.apple.Terminal".to_owned()],
                frontmost_application_unless: Vec::new(),
            }],
        )
        .unwrap();
        assert!(compiled.uses_caps_lock_for_app(Some("com.apple.terminal")));
        assert!(compiled.uses_caps_lock_for_app(Some("com.apple.safari")));
        assert!(!compiled.uses_caps_lock_for_app(Some("com.apple.finder")));
    }

    #[test]
    fn uses_caps_lock_for_app_respects_if_and_unless_conditions() {
        let compiled_if = CompiledRuleSet::compile_v2(
            Vec::new(),
            Vec::new(),
            vec![TapHoldRule {
                from_key: KEY_CAPS_LOCK,
                to_if_alone: Some(KeyAction {
                    key: KEY_ESCAPE,
                    modifiers: 0,
                }),
                to_while_held: MOD_CONTROL,
                alone_timeout_ms: None,
                frontmost_application_if: vec!["com.apple.Terminal".to_owned()],
                frontmost_application_unless: Vec::new(),
            }],
        )
        .unwrap();
        assert!(compiled_if.uses_caps_lock());
        assert!(compiled_if.uses_caps_lock_for_app(Some("com.apple.terminal")));
        assert!(!compiled_if.uses_caps_lock_for_app(Some("com.apple.safari")));
        assert!(!compiled_if.uses_caps_lock_for_app(None));

        let compiled_unless = CompiledRuleSet::compile_v2(
            Vec::new(),
            vec![ModifierRemapRule {
                from_key: KEY_CAPS_LOCK,
                to_key: KEY_LEFT_CONTROL,
                frontmost_application_if: Vec::new(),
                frontmost_application_unless: vec!["com.example.Game".to_owned()],
            }],
            Vec::new(),
        )
        .unwrap();
        assert!(compiled_unless.uses_caps_lock_for_app(Some("com.apple.safari")));
        assert!(compiled_unless.uses_caps_lock_for_app(None));
        assert!(!compiled_unless.uses_caps_lock_for_app(Some("com.example.game")));
    }
}
