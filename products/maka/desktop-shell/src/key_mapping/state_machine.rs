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

//! Platform-independent deterministic keyboard remapping state machine.
//!
//! Handles v1 chord rules, v2 1:1 key/modifier remaps, Karabiner-style Tap-Hold
//! (`toIfAlone` + `toWhileHeld`), frontmost-application conditions, left/right
//! physical vs. virtual modifier reconciliation, and the Stuck-Modifier Guard
//! that releases all virtually-held modifiers and mapped keys on teardown,
//! pause, timeout, lease revocation, or rule replacement.

use super::{
    CompiledRuleSet, KEY_COUNT, KEY_LEFT_COMMAND, KEY_LEFT_CONTROL, KEY_LEFT_OPTION,
    KEY_LEFT_SHIFT, KEY_RIGHT_COMMAND, KEY_RIGHT_CONTROL, KEY_RIGHT_OPTION, KEY_RIGHT_SHIFT,
    KeyAction, MOD_COMMAND, MOD_CONTROL, MOD_OPTION, MOD_SHIFT,
};

pub(crate) const SIDE_LEFT_SHIFT: u8 = 1 << 0;
pub(crate) const SIDE_RIGHT_SHIFT: u8 = 1 << 1;
pub(crate) const SIDE_LEFT_CONTROL: u8 = 1 << 2;
pub(crate) const SIDE_RIGHT_CONTROL: u8 = 1 << 3;
pub(crate) const SIDE_LEFT_OPTION: u8 = 1 << 4;
pub(crate) const SIDE_RIGHT_OPTION: u8 = 1 << 5;
pub(crate) const SIDE_LEFT_COMMAND: u8 = 1 << 6;
pub(crate) const SIDE_RIGHT_COMMAND: u8 = 1 << 7;

const MOD_SIDE_COUNT: usize = 8;

const SIDE_TO_KEY: [u16; MOD_SIDE_COUNT] = [
    KEY_LEFT_SHIFT,
    KEY_RIGHT_SHIFT,
    KEY_LEFT_CONTROL,
    KEY_RIGHT_CONTROL,
    KEY_LEFT_OPTION,
    KEY_RIGHT_OPTION,
    KEY_LEFT_COMMAND,
    KEY_RIGHT_COMMAND,
];

const SIDE_TO_GENERIC_BIT: [u8; MOD_SIDE_COUNT] = [
    MOD_SHIFT,
    MOD_SHIFT,
    MOD_CONTROL,
    MOD_CONTROL,
    MOD_OPTION,
    MOD_OPTION,
    MOD_COMMAND,
    MOD_COMMAND,
];

const GENERIC_TO_DEFAULT_SIDE: [usize; 4] = [
    0, // MOD_SHIFT -> LeftShift
    2, // MOD_CONTROL -> LeftControl
    4, // MOD_OPTION -> LeftOption
    6, // MOD_COMMAND -> LeftCommand
];

const FAMILY_SIDE_MASKS: [u8; 4] = [
    SIDE_LEFT_SHIFT | SIDE_RIGHT_SHIFT,
    SIDE_LEFT_CONTROL | SIDE_RIGHT_CONTROL,
    SIDE_LEFT_OPTION | SIDE_RIGHT_OPTION,
    SIDE_LEFT_COMMAND | SIDE_RIGHT_COMMAND,
];

pub(crate) fn side_index_for_key(key: u16) -> Option<usize> {
    match key {
        KEY_LEFT_SHIFT => Some(0),
        KEY_RIGHT_SHIFT => Some(1),
        KEY_LEFT_CONTROL => Some(2),
        KEY_RIGHT_CONTROL => Some(3),
        KEY_LEFT_OPTION => Some(4),
        KEY_RIGHT_OPTION => Some(5),
        KEY_LEFT_COMMAND => Some(6),
        KEY_RIGHT_COMMAND => Some(7),
        _ => None,
    }
}

pub(crate) fn side_mask_for_key(key: u16) -> u8 {
    side_index_for_key(key).map_or(0, |idx| 1u8 << idx)
}

/// Snapshot of physical modifier state on an incoming keyboard event.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PhysicalModifiers {
    /// Device-specific 8-bit side mask (`SIDE_*`).
    pub(crate) sides: u8,
    /// Generic 4-bit modifier mask (1=Shift, 2=Control, 4=Option, 8=Command).
    /// Used as fallback for modifier families that do not report side bits.
    pub(crate) generic: u8,
}

impl PhysicalModifiers {
    pub(crate) const fn new(sides: u8, generic: u8) -> Self {
        Self {
            sides,
            generic: generic & 0x0F,
        }
    }

    #[cfg(test)]
    pub(crate) const fn from_generic(generic: u8) -> Self {
        Self::new(0, generic)
    }

    #[cfg(test)]
    pub(crate) fn from_sides(sides: u8) -> Self {
        let mut generic = 0u8;
        for (bit, &family_mask) in FAMILY_SIDE_MASKS.iter().enumerate() {
            if (sides & family_mask) != 0 {
                generic |= 1u8 << bit;
            }
        }
        Self::new(sides, generic)
    }
}

/// Effective modifier state to stamp onto emitted or modified events.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct EffectiveModifiers {
    /// Generic 4-bit modifier bitmask (1=Shift, 2=Control, 4=Option, 8=Command).
    pub(crate) generic: u8,
    /// Device-specific 8-bit side mask combining unsuppressed physical sides and
    /// active virtual modifier sides.
    pub(crate) sides: u8,
}

/// Incoming platform-neutral keyboard event fed into `KeyMappingEngine`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InputEvent {
    KeyDown {
        key: u16,
        physical_mods: PhysicalModifiers,
        is_autorepeat: bool,
        timestamp_ms: u64,
    },
    KeyUp {
        key: u16,
        physical_mods: PhysicalModifiers,
        timestamp_ms: u64,
    },
    FlagsChanged {
        key: u16,
        pressed: bool,
        physical_mods: PhysicalModifiers,
        timestamp_ms: u64,
    },
}

/// Synthetic keyboard event produced by the state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OutputEvent {
    KeyDown {
        key: u16,
        modifiers: EffectiveModifiers,
        is_repeat: bool,
    },
    KeyUp {
        key: u16,
        modifiers: EffectiveModifiers,
    },
    FlagsChanged {
        key: u16,
        pressed: bool,
        modifiers: EffectiveModifiers,
    },
}

/// Action the platform event tap must perform for an incoming event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EngineDecision {
    /// Leave the incoming event completely untouched.
    PassThrough,
    /// Keep the incoming event but rewrite its modifier flags to `modifiers`.
    ModifyFlags(EffectiveModifiers),
    /// Suppress the incoming event and emit zero or more synthetic events in order.
    Replace(Vec<OutputEvent>),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SmallSideList {
    sides: [u8; 4],
    len: u8,
}

impl SmallSideList {
    fn push(&mut self, side_idx: u8) {
        let idx = usize::from(self.len);
        debug_assert!(idx < self.sides.len());
        if idx < self.sides.len() {
            self.sides[idx] = side_idx;
            self.len += 1;
        }
    }

    fn as_slice(&self) -> &[u8] {
        &self.sides[..usize::from(self.len)]
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ActiveKeyState {
    /// Physical key remapped to a non-modifier key (chord rule or 1:1 key remap).
    MappedKey {
        to_key: u16,
        modifiers: EffectiveModifiers,
    },
    /// Physical key remapped 1:1 to a virtual modifier key (e.g. LeftControl, RightOption).
    VirtualModifier { side_idx: u8 },
    /// Physical key currently held under a Karabiner-style Tap-Hold rule.
    TapHold {
        pressed_at_ms: u64,
        alone_timeout_ms: u32,
        to_if_alone: Option<KeyAction>,
        emitted_sides: SmallSideList,
        interrupted: bool,
    },
}

/// Deterministic, platform-independent key remapping state machine.
pub(crate) struct KeyMappingEngine {
    compiled: CompiledRuleSet,
    active: [Option<ActiveKeyState>; KEY_COUNT],
    virtual_side_refcount: [u8; MOD_SIDE_COUNT],
    suppressed_physical_sides: u8,
}

impl Default for KeyMappingEngine {
    fn default() -> Self {
        Self {
            compiled: CompiledRuleSet::default(),
            active: std::array::from_fn(|_| None),
            virtual_side_refcount: [0; MOD_SIDE_COUNT],
            suppressed_physical_sides: 0,
        }
    }
}

impl KeyMappingEngine {
    pub(crate) fn rule_count(&self) -> usize {
        self.compiled.len()
    }

    #[cfg(test)]
    pub(crate) fn uses_caps_lock(&self) -> bool {
        self.compiled.uses_caps_lock()
    }

    pub(crate) fn uses_caps_lock_for_app(&self, frontmost_lowercase: Option<&str>) -> bool {
        self.compiled.uses_caps_lock_for_app(frontmost_lowercase)
    }

    pub(crate) fn is_key_active(&self, key: u16) -> bool {
        usize::from(key) < KEY_COUNT && self.active[usize::from(key)].is_some()
    }

    pub(crate) fn active_virtual_modifiers(&self) -> u8 {
        let mut mask = 0u8;
        for (idx, &count) in self.virtual_side_refcount.iter().enumerate() {
            if count > 0 {
                mask |= SIDE_TO_GENERIC_BIT[idx];
            }
        }
        mask
    }

    pub(crate) fn active_virtual_sides(&self) -> u8 {
        let mut mask = 0u8;
        for (idx, &count) in self.virtual_side_refcount.iter().enumerate() {
            if count > 0 {
                mask |= 1u8 << idx;
            }
        }
        mask
    }

    #[cfg(test)]
    pub(crate) fn suppressed_physical_sides(&self) -> u8 {
        self.suppressed_physical_sides
    }

    /// Replaces the active rule set after running the Stuck-Modifier Guard to
    /// release every currently held mapped key and virtual modifier.
    pub(crate) fn replace_rules(&mut self, compiled: CompiledRuleSet) -> Vec<OutputEvent> {
        let releases = self.release_all();
        self.compiled = compiled;
        releases
    }

    /// Clears all rules and releases every held mapped key and virtual modifier.
    pub(crate) fn clear_rules(&mut self) -> Vec<OutputEvent> {
        let releases = self.release_all();
        self.compiled = CompiledRuleSet::default();
        releases
    }

    /// Stuck-Modifier Guard: immediately drains all active mapped keys,
    /// tap-hold states (WITHOUT firing `toIfAlone`), and virtual modifiers,
    /// returning ordered release events (non-modifier KeyUps first, then
    /// virtual modifier FlagsChanged releases) and resetting all tracking state.
    pub(crate) fn release_all(&mut self) -> Vec<OutputEvent> {
        let mut key_ups = Vec::new();
        let mut sides_to_release: Vec<u8> = Vec::new();

        for slot in &mut self.active {
            let Some(entry) = slot.take() else {
                continue;
            };
            match entry {
                ActiveKeyState::MappedKey { to_key, modifiers } => {
                    key_ups.push(OutputEvent::KeyUp {
                        key: to_key,
                        modifiers,
                    });
                }
                ActiveKeyState::VirtualModifier { side_idx } => {
                    sides_to_release.push(side_idx);
                }
                ActiveKeyState::TapHold { emitted_sides, .. } => {
                    for &side_idx in emitted_sides.as_slice().iter().rev() {
                        sides_to_release.push(side_idx);
                    }
                }
            }
        }

        let mut events = key_ups;
        self.suppressed_physical_sides = 0;

        for side_idx in sides_to_release {
            self.release_virtual_side(side_idx, PhysicalModifiers::default(), &mut events);
        }

        // Defensive sweep: guarantee zero virtual modifier bits can remain pressed.
        for side_idx in 0..MOD_SIDE_COUNT {
            if self.virtual_side_refcount[side_idx] > 0 {
                self.virtual_side_refcount[side_idx] = 0;
                events.push(OutputEvent::FlagsChanged {
                    key: SIDE_TO_KEY[side_idx],
                    pressed: false,
                    modifiers: EffectiveModifiers {
                        generic: self.active_virtual_modifiers(),
                        sides: self.active_virtual_sides(),
                    },
                });
            }
        }

        events
    }

    /// Processes one keyboard event and returns the exact platform action.
    ///
    /// `frontmost_bundle_id` should be the cached lowercase bundle identifier
    /// of the frontmost application (or `None` if unknown).
    pub(crate) fn handle_event(
        &mut self,
        event: InputEvent,
        frontmost_bundle_id: Option<&str>,
    ) -> EngineDecision {
        match event {
            InputEvent::KeyDown {
                key,
                physical_mods,
                is_autorepeat,
                timestamp_ms,
            } => self.handle_press(
                key,
                physical_mods,
                false,
                is_autorepeat,
                timestamp_ms,
                frontmost_bundle_id,
            ),
            InputEvent::KeyUp {
                key,
                physical_mods,
                timestamp_ms,
            } => self.handle_release(key, physical_mods, timestamp_ms),
            InputEvent::FlagsChanged {
                key,
                pressed,
                physical_mods,
                timestamp_ms,
            } => {
                if pressed {
                    self.handle_press(
                        key,
                        physical_mods,
                        true,
                        false,
                        timestamp_ms,
                        frontmost_bundle_id,
                    )
                } else {
                    self.handle_release(key, physical_mods, timestamp_ms)
                }
            }
        }
    }

    fn effective_modifiers(&self, physical: PhysicalModifiers) -> EffectiveModifiers {
        let unsuppressed_sides = physical.sides & !self.suppressed_physical_sides;
        let virtual_sides = self.active_virtual_sides();
        let combined_sides = unsuppressed_sides | virtual_sides;

        let mut generic = self.active_virtual_modifiers();
        for (bit, &family_mask) in FAMILY_SIDE_MASKS.iter().enumerate() {
            if (unsuppressed_sides & family_mask) != 0 {
                generic |= 1u8 << bit;
            } else if (physical.sides & family_mask) == 0
                && (self.suppressed_physical_sides & family_mask) == 0
                && (physical.generic & (1u8 << bit)) != 0
            {
                // Preserve generic-only modifiers (synthetic/non-device events)
                // when no physical side in that modifier family is suppressed.
                generic |= 1u8 << bit;
            }
        }

        EffectiveModifiers {
            generic,
            sides: combined_sides,
        }
    }

    fn needs_flag_rewrite(&self) -> bool {
        self.suppressed_physical_sides != 0 || self.active_virtual_sides() != 0
    }

    fn interrupt_other_tap_holds(&mut self, except_key: usize) {
        for (idx, slot) in self.active.iter_mut().enumerate() {
            if idx == except_key {
                continue;
            }
            if let Some(ActiveKeyState::TapHold { interrupted, .. }) = slot {
                *interrupted = true;
            }
        }
    }

    fn press_virtual_side(
        &mut self,
        side_idx: u8,
        physical_mods: PhysicalModifiers,
        out: &mut Vec<OutputEvent>,
    ) {
        let idx = usize::from(side_idx);
        let prev = self.virtual_side_refcount[idx];
        self.virtual_side_refcount[idx] = prev.saturating_add(1);
        if prev == 0 {
            out.push(OutputEvent::FlagsChanged {
                key: SIDE_TO_KEY[idx],
                pressed: true,
                modifiers: self.effective_modifiers(physical_mods),
            });
        }
    }

    fn release_virtual_side(
        &mut self,
        side_idx: u8,
        physical_mods: PhysicalModifiers,
        out: &mut Vec<OutputEvent>,
    ) {
        let idx = usize::from(side_idx);
        let prev = self.virtual_side_refcount[idx];
        if prev == 0 {
            return;
        }
        let next = prev - 1;
        self.virtual_side_refcount[idx] = next;
        if next == 0 {
            out.push(OutputEvent::FlagsChanged {
                key: SIDE_TO_KEY[idx],
                pressed: false,
                modifiers: self.effective_modifiers(physical_mods),
            });
        }
    }

    fn handle_press(
        &mut self,
        key: u16,
        physical_mods: PhysicalModifiers,
        is_flags_changed: bool,
        is_autorepeat: bool,
        timestamp_ms: u64,
        frontmost_bundle_id: Option<&str>,
    ) -> EngineDecision {
        let key_idx = usize::from(key);
        if key_idx >= KEY_COUNT {
            return EngineDecision::PassThrough;
        }

        // 1. If this physical key is already active (held), handle autorepeat / duplicate press
        //    BEFORE interrupting pending tap-holds so a tap-hold key's own autorepeat never
        //    self-interrupts `toIfAlone`.
        if let Some(existing) = &self.active[key_idx] {
            return match existing {
                ActiveKeyState::MappedKey { to_key, modifiers } => {
                    if is_flags_changed {
                        EngineDecision::Replace(Vec::new())
                    } else {
                        EngineDecision::Replace(vec![OutputEvent::KeyDown {
                            key: *to_key,
                            modifiers: *modifiers,
                            is_repeat: true,
                        }])
                    }
                }
                ActiveKeyState::VirtualModifier { .. } | ActiveKeyState::TapHold { .. } => {
                    // Suppress key autorepeat while holding a virtual modifier / tap-hold key.
                    EngineDecision::Replace(Vec::new())
                }
            };
        }

        // 2. Any other key press interrupts currently pending Tap-Hold keys so releasing them
        //    later will NOT spuriously fire `toIfAlone`.
        self.interrupt_other_tap_holds(key_idx);

        // Unmapped autorepeat of a key we are not holding should never start a new rule.
        if is_autorepeat {
            return if self.needs_flag_rewrite() {
                EngineDecision::ModifyFlags(self.effective_modifiers(physical_mods))
            } else {
                EngineDecision::PassThrough
            };
        }

        // 3. Check Tap-Hold rules first (highest precedence for dual-role keys).
        if let Some(tap_hold) = self
            .compiled
            .lookup_tap_hold(key, frontmost_bundle_id)
            .cloned()
        {
            self.suppressed_physical_sides |= side_mask_for_key(key);
            let mut emitted_sides = SmallSideList::default();
            let mut out = Vec::new();
            for (bit, &default_side) in GENERIC_TO_DEFAULT_SIDE.iter().enumerate() {
                if (tap_hold.to_while_held & (1u8 << bit)) != 0 {
                    let side_idx = default_side as u8;
                    emitted_sides.push(side_idx);
                    self.press_virtual_side(side_idx, physical_mods, &mut out);
                }
            }
            self.active[key_idx] = Some(ActiveKeyState::TapHold {
                pressed_at_ms: timestamp_ms,
                alone_timeout_ms: tap_hold.alone_timeout_ms,
                to_if_alone: tap_hold.to_if_alone,
                emitted_sides,
                interrupted: false,
            });
            return EngineDecision::Replace(out);
        }

        // 4. Check 1:1 modifier / simple key remaps.
        if let Some(remap) = self
            .compiled
            .lookup_modifier_remap(key, frontmost_bundle_id)
            .cloned()
        {
            self.suppressed_physical_sides |= side_mask_for_key(key);
            if let Some(target_side_idx) = side_index_for_key(remap.to_key) {
                let mut out = Vec::new();
                self.press_virtual_side(target_side_idx as u8, physical_mods, &mut out);
                self.active[key_idx] = Some(ActiveKeyState::VirtualModifier {
                    side_idx: target_side_idx as u8,
                });
                return EngineDecision::Replace(out);
            }
            let effective = self.effective_modifiers(physical_mods);
            self.active[key_idx] = Some(ActiveKeyState::MappedKey {
                to_key: remap.to_key,
                modifiers: effective,
            });
            return EngineDecision::Replace(vec![OutputEvent::KeyDown {
                key: remap.to_key,
                modifiers: effective,
                is_repeat: false,
            }]);
        }

        // 5. Check chord rules (for non-FlagsChanged KeyDown events).
        if !is_flags_changed {
            let effective = self.effective_modifiers(physical_mods);
            if let Some(rule) =
                self.compiled
                    .lookup_chord(key, effective.generic, frontmost_bundle_id)
            {
                let target_mods = EffectiveModifiers {
                    generic: rule.to_modifiers,
                    sides: default_sides_for_generic(rule.to_modifiers),
                };
                self.active[key_idx] = Some(ActiveKeyState::MappedKey {
                    to_key: rule.to_key,
                    modifiers: target_mods,
                });
                return EngineDecision::Replace(vec![OutputEvent::KeyDown {
                    key: rule.to_key,
                    modifiers: target_mods,
                    is_repeat: false,
                }]);
            }
        }

        // 6. Unmapped key: preserve zero-cost passthrough unless virtual/suppressed modifiers
        //    require rewriting flags on the outgoing event.
        if self.needs_flag_rewrite() {
            EngineDecision::ModifyFlags(self.effective_modifiers(physical_mods))
        } else {
            EngineDecision::PassThrough
        }
    }

    fn handle_release(
        &mut self,
        key: u16,
        physical_mods: PhysicalModifiers,
        timestamp_ms: u64,
    ) -> EngineDecision {
        let key_idx = usize::from(key);
        if key_idx >= KEY_COUNT {
            return EngineDecision::PassThrough;
        }

        let Some(entry) = self.active[key_idx].take() else {
            return if self.needs_flag_rewrite() {
                EngineDecision::ModifyFlags(self.effective_modifiers(physical_mods))
            } else {
                EngineDecision::PassThrough
            };
        };

        self.suppressed_physical_sides &= !side_mask_for_key(key);

        match entry {
            ActiveKeyState::MappedKey { to_key, modifiers } => {
                EngineDecision::Replace(vec![OutputEvent::KeyUp {
                    key: to_key,
                    modifiers,
                }])
            }
            ActiveKeyState::VirtualModifier { side_idx } => {
                let mut out = Vec::new();
                self.release_virtual_side(side_idx, physical_mods, &mut out);
                EngineDecision::Replace(out)
            }
            ActiveKeyState::TapHold {
                pressed_at_ms,
                alone_timeout_ms,
                to_if_alone,
                emitted_sides,
                interrupted,
            } => {
                let mut out = Vec::new();
                for &side_idx in emitted_sides.as_slice().iter().rev() {
                    self.release_virtual_side(side_idx, physical_mods, &mut out);
                }

                let within_timeout =
                    timestamp_ms.saturating_sub(pressed_at_ms) <= u64::from(alone_timeout_ms);
                if !interrupted
                    && within_timeout
                    && let Some(alone) = to_if_alone
                {
                    let base = self.effective_modifiers(physical_mods);
                    let alone_mods = EffectiveModifiers {
                        generic: base.generic | alone.modifiers,
                        sides: base.sides | default_sides_for_generic(alone.modifiers),
                    };
                    out.push(OutputEvent::KeyDown {
                        key: alone.key,
                        modifiers: alone_mods,
                        is_repeat: false,
                    });
                    out.push(OutputEvent::KeyUp {
                        key: alone.key,
                        modifiers: alone_mods,
                    });
                }

                EngineDecision::Replace(out)
            }
        }
    }
}

fn default_sides_for_generic(generic: u8) -> u8 {
    let mut sides = 0u8;
    for (bit, &default_side) in GENERIC_TO_DEFAULT_SIDE.iter().enumerate() {
        if (generic & (1u8 << bit)) != 0 {
            sides |= 1u8 << default_side;
        }
    }
    sides
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::key_mapping::{
        AppCondition, CompiledRuleSet, KEY_CAPS_LOCK, KeyMappingRule, MOD_ALL, ModifierRemapRule,
        TapHoldRule,
    };

    const KEY_A: u16 = 0x00;
    const KEY_C: u16 = 0x08;
    const KEY_V: u16 = 0x09;
    const KEY_J: u16 = 0x26;
    const KEY_ESCAPE: u16 = 0x35;
    const KEY_DOWN_ARROW: u16 = 0x7D;
    const KEY_DELETE: u16 = 0x33;
    const KEY_FORWARD_DELETE: u16 = 0x75;
    const KEY_F1: u16 = 0x7A;

    fn chord(
        from_key: u16,
        from_modifiers: u8,
        to_key: u16,
        to_modifiers: u8,
        condition: AppCondition,
    ) -> KeyMappingRule {
        KeyMappingRule {
            from_key,
            to_key,
            from_modifiers,
            to_modifiers,
            frontmost_application_if: condition.if_bundle_ids,
            frontmost_application_unless: condition.unless_bundle_ids,
        }
    }

    fn capslock_tap_hold(to_while_held: u8, alone_timeout_ms: Option<u32>) -> TapHoldRule {
        TapHoldRule {
            from_key: KEY_CAPS_LOCK,
            to_if_alone: Some(KeyAction {
                key: KEY_ESCAPE,
                modifiers: 0,
            }),
            to_while_held,
            alone_timeout_ms,
            frontmost_application_if: Vec::new(),
            frontmost_application_unless: Vec::new(),
        }
    }

    #[test]
    fn tap_hold_quick_tap_capslock_emits_escape_and_releases_virtual_control() {
        let mut engine = KeyMappingEngine::default();
        let compiled = CompiledRuleSet::compile_v2(
            Vec::new(),
            Vec::new(),
            vec![capslock_tap_hold(MOD_CONTROL, Some(250))],
        )
        .unwrap();
        assert!(compiled.uses_caps_lock());
        assert!(engine.replace_rules(compiled).is_empty());

        // Press CapsLock at t=1000ms -> activates virtual LeftControl.
        let down = engine.handle_event(
            InputEvent::KeyDown {
                key: KEY_CAPS_LOCK,
                physical_mods: PhysicalModifiers::default(),
                is_autorepeat: false,
                timestamp_ms: 1000,
            },
            None,
        );
        assert_eq!(
            down,
            EngineDecision::Replace(vec![OutputEvent::FlagsChanged {
                key: KEY_LEFT_CONTROL,
                pressed: true,
                modifiers: EffectiveModifiers {
                    generic: MOD_CONTROL,
                    sides: SIDE_LEFT_CONTROL,
                },
            }])
        );
        assert_eq!(engine.active_virtual_modifiers(), MOD_CONTROL);

        // Autorepeat of CapsLock itself at t=1150ms MUST be suppressed and MUST NOT
        // interrupt `toIfAlone`.
        let repeat = engine.handle_event(
            InputEvent::KeyDown {
                key: KEY_CAPS_LOCK,
                physical_mods: PhysicalModifiers::default(),
                is_autorepeat: true,
                timestamp_ms: 1150,
            },
            None,
        );
        assert_eq!(repeat, EngineDecision::Replace(Vec::new()));

        // Release CapsLock at t=1200ms (200ms <= 250ms) -> releases Control, then fires Escape down+up.
        let up = engine.handle_event(
            InputEvent::KeyUp {
                key: KEY_CAPS_LOCK,
                physical_mods: PhysicalModifiers::default(),
                timestamp_ms: 1200,
            },
            None,
        );
        assert_eq!(
            up,
            EngineDecision::Replace(vec![
                OutputEvent::FlagsChanged {
                    key: KEY_LEFT_CONTROL,
                    pressed: false,
                    modifiers: EffectiveModifiers::default(),
                },
                OutputEvent::KeyDown {
                    key: KEY_ESCAPE,
                    modifiers: EffectiveModifiers::default(),
                    is_repeat: false,
                },
                OutputEvent::KeyUp {
                    key: KEY_ESCAPE,
                    modifiers: EffectiveModifiers::default(),
                },
            ])
        );
        assert_eq!(engine.active_virtual_modifiers(), 0);
    }

    #[test]
    fn tap_hold_interrupted_by_chord_key_sends_ctrl_j_without_escape() {
        let mut engine = KeyMappingEngine::default();
        let compiled = CompiledRuleSet::compile_v2(
            Vec::new(),
            Vec::new(),
            vec![capslock_tap_hold(MOD_CONTROL, Some(250))],
        )
        .unwrap();
        engine.replace_rules(compiled);

        // Press CapsLock at t=1000ms.
        let _ = engine.handle_event(
            InputEvent::KeyDown {
                key: KEY_CAPS_LOCK,
                physical_mods: PhysicalModifiers::default(),
                is_autorepeat: false,
                timestamp_ms: 1000,
            },
            Some("com.apple.terminal"),
        );

        // Press J at t=1080ms -> receives virtual Control via ModifyFlags.
        let j_down = engine.handle_event(
            InputEvent::KeyDown {
                key: KEY_J,
                physical_mods: PhysicalModifiers::default(),
                is_autorepeat: false,
                timestamp_ms: 1080,
            },
            Some("com.apple.terminal"),
        );
        assert_eq!(
            j_down,
            EngineDecision::ModifyFlags(EffectiveModifiers {
                generic: MOD_CONTROL,
                sides: SIDE_LEFT_CONTROL,
            })
        );

        let j_up = engine.handle_event(
            InputEvent::KeyUp {
                key: KEY_J,
                physical_mods: PhysicalModifiers::default(),
                timestamp_ms: 1120,
            },
            Some("com.apple.terminal"),
        );
        assert_eq!(
            j_up,
            EngineDecision::ModifyFlags(EffectiveModifiers {
                generic: MOD_CONTROL,
                sides: SIDE_LEFT_CONTROL,
            })
        );

        // Release CapsLock at t=1150ms (even within 250ms!) -> ONLY releases Control, NO Escape!
        let caps_up = engine.handle_event(
            InputEvent::KeyUp {
                key: KEY_CAPS_LOCK,
                physical_mods: PhysicalModifiers::default(),
                timestamp_ms: 1150,
            },
            Some("com.apple.terminal"),
        );
        assert_eq!(
            caps_up,
            EngineDecision::Replace(vec![OutputEvent::FlagsChanged {
                key: KEY_LEFT_CONTROL,
                pressed: false,
                modifiers: EffectiveModifiers::default(),
            }])
        );
    }

    #[test]
    fn tap_hold_exceeding_alone_timeout_does_not_emit_escape() {
        let mut engine = KeyMappingEngine::default();
        let compiled = CompiledRuleSet::compile_v2(
            Vec::new(),
            Vec::new(),
            vec![capslock_tap_hold(MOD_CONTROL, Some(250))],
        )
        .unwrap();
        engine.replace_rules(compiled);

        let _ = engine.handle_event(
            InputEvent::KeyDown {
                key: KEY_CAPS_LOCK,
                physical_mods: PhysicalModifiers::default(),
                is_autorepeat: false,
                timestamp_ms: 1000,
            },
            None,
        );

        // Release after 251ms -> exceeds 250ms timeout, so only Control up is emitted.
        let up = engine.handle_event(
            InputEvent::KeyUp {
                key: KEY_CAPS_LOCK,
                physical_mods: PhysicalModifiers::default(),
                timestamp_ms: 1251,
            },
            None,
        );
        assert_eq!(
            up,
            EngineDecision::Replace(vec![OutputEvent::FlagsChanged {
                key: KEY_LEFT_CONTROL,
                pressed: false,
                modifiers: EffectiveModifiers::default(),
            }])
        );
    }

    #[test]
    fn tap_hold_hyper_key_activates_and_releases_all_four_modifiers() {
        let mut engine = KeyMappingEngine::default();
        let compiled = CompiledRuleSet::compile_v2(
            Vec::new(),
            Vec::new(),
            vec![capslock_tap_hold(MOD_ALL, Some(250))],
        )
        .unwrap();
        engine.replace_rules(compiled);

        let down = engine.handle_event(
            InputEvent::KeyDown {
                key: KEY_CAPS_LOCK,
                physical_mods: PhysicalModifiers::default(),
                is_autorepeat: false,
                timestamp_ms: 500,
            },
            None,
        );
        assert_eq!(
            down,
            EngineDecision::Replace(vec![
                OutputEvent::FlagsChanged {
                    key: KEY_LEFT_SHIFT,
                    pressed: true,
                    modifiers: EffectiveModifiers {
                        generic: MOD_SHIFT,
                        sides: SIDE_LEFT_SHIFT,
                    },
                },
                OutputEvent::FlagsChanged {
                    key: KEY_LEFT_CONTROL,
                    pressed: true,
                    modifiers: EffectiveModifiers {
                        generic: MOD_SHIFT | MOD_CONTROL,
                        sides: SIDE_LEFT_SHIFT | SIDE_LEFT_CONTROL,
                    },
                },
                OutputEvent::FlagsChanged {
                    key: KEY_LEFT_OPTION,
                    pressed: true,
                    modifiers: EffectiveModifiers {
                        generic: MOD_SHIFT | MOD_CONTROL | MOD_OPTION,
                        sides: SIDE_LEFT_SHIFT | SIDE_LEFT_CONTROL | SIDE_LEFT_OPTION,
                    },
                },
                OutputEvent::FlagsChanged {
                    key: KEY_LEFT_COMMAND,
                    pressed: true,
                    modifiers: EffectiveModifiers {
                        generic: MOD_ALL,
                        sides: SIDE_LEFT_SHIFT
                            | SIDE_LEFT_CONTROL
                            | SIDE_LEFT_OPTION
                            | SIDE_LEFT_COMMAND,
                    },
                },
            ])
        );
        assert_eq!(engine.active_virtual_modifiers(), MOD_ALL);

        // Press J -> Hyper+J
        let j_down = engine.handle_event(
            InputEvent::KeyDown {
                key: KEY_J,
                physical_mods: PhysicalModifiers::default(),
                is_autorepeat: false,
                timestamp_ms: 550,
            },
            None,
        );
        assert_eq!(
            j_down,
            EngineDecision::ModifyFlags(EffectiveModifiers {
                generic: MOD_ALL,
                sides: SIDE_LEFT_SHIFT | SIDE_LEFT_CONTROL | SIDE_LEFT_OPTION | SIDE_LEFT_COMMAND,
            })
        );

        // Release CapsLock -> LIFO release of all 4 modifiers, no Escape.
        let up = engine.handle_event(
            InputEvent::KeyUp {
                key: KEY_CAPS_LOCK,
                physical_mods: PhysicalModifiers::default(),
                timestamp_ms: 600,
            },
            None,
        );
        assert_eq!(
            up,
            EngineDecision::Replace(vec![
                OutputEvent::FlagsChanged {
                    key: KEY_LEFT_COMMAND,
                    pressed: false,
                    modifiers: EffectiveModifiers {
                        generic: MOD_SHIFT | MOD_CONTROL | MOD_OPTION,
                        sides: SIDE_LEFT_SHIFT | SIDE_LEFT_CONTROL | SIDE_LEFT_OPTION,
                    },
                },
                OutputEvent::FlagsChanged {
                    key: KEY_LEFT_OPTION,
                    pressed: false,
                    modifiers: EffectiveModifiers {
                        generic: MOD_SHIFT | MOD_CONTROL,
                        sides: SIDE_LEFT_SHIFT | SIDE_LEFT_CONTROL,
                    },
                },
                OutputEvent::FlagsChanged {
                    key: KEY_LEFT_CONTROL,
                    pressed: false,
                    modifiers: EffectiveModifiers {
                        generic: MOD_SHIFT,
                        sides: SIDE_LEFT_SHIFT,
                    },
                },
                OutputEvent::FlagsChanged {
                    key: KEY_LEFT_SHIFT,
                    pressed: false,
                    modifiers: EffectiveModifiers::default(),
                },
            ])
        );
        assert_eq!(engine.active_virtual_modifiers(), 0);
    }

    #[test]
    fn independent_left_right_modifier_remap_strips_suppressed_side_only() {
        let mut engine = KeyMappingEngine::default();
        // RightCommand -> RightOption
        let compiled = CompiledRuleSet::compile_v2(
            Vec::new(),
            vec![ModifierRemapRule {
                from_key: KEY_RIGHT_COMMAND,
                to_key: KEY_RIGHT_OPTION,
                frontmost_application_if: Vec::new(),
                frontmost_application_unless: Vec::new(),
            }],
            Vec::new(),
        )
        .unwrap();
        engine.replace_rules(compiled);

        // Physical RightCommand down -> emits RightOption down, suppresses RightCommand.
        let rcmd_down = engine.handle_event(
            InputEvent::FlagsChanged {
                key: KEY_RIGHT_COMMAND,
                pressed: true,
                physical_mods: PhysicalModifiers::from_sides(SIDE_RIGHT_COMMAND),
                timestamp_ms: 100,
            },
            None,
        );
        assert_eq!(
            rcmd_down,
            EngineDecision::Replace(vec![OutputEvent::FlagsChanged {
                key: KEY_RIGHT_OPTION,
                pressed: true,
                modifiers: EffectiveModifiers {
                    generic: MOD_OPTION,
                    sides: SIDE_RIGHT_OPTION,
                },
            }])
        );
        assert_eq!(engine.suppressed_physical_sides(), SIDE_RIGHT_COMMAND);

        // Press A while holding ONLY physical RightCommand -> receives Option (NOT Command!).
        let a_down = engine.handle_event(
            InputEvent::KeyDown {
                key: KEY_A,
                physical_mods: PhysicalModifiers::from_sides(SIDE_RIGHT_COMMAND),
                is_autorepeat: false,
                timestamp_ms: 120,
            },
            None,
        );
        assert_eq!(
            a_down,
            EngineDecision::ModifyFlags(EffectiveModifiers {
                generic: MOD_OPTION,
                sides: SIDE_RIGHT_OPTION,
            })
        );

        // Now ALSO press physical LeftCommand -> LeftCommand is NOT suppressed, so effective
        // modifiers contain BOTH Command (Left) and Option (Right)!
        let lcmd_down = engine.handle_event(
            InputEvent::FlagsChanged {
                key: KEY_LEFT_COMMAND,
                pressed: true,
                physical_mods: PhysicalModifiers::from_sides(
                    SIDE_LEFT_COMMAND | SIDE_RIGHT_COMMAND,
                ),
                timestamp_ms: 140,
            },
            None,
        );
        assert_eq!(
            lcmd_down,
            EngineDecision::ModifyFlags(EffectiveModifiers {
                generic: MOD_COMMAND | MOD_OPTION,
                sides: SIDE_LEFT_COMMAND | SIDE_RIGHT_OPTION,
            })
        );

        // Release physical RightCommand while LeftCommand stays held -> releases RightOption,
        // keeps LeftCommand active.
        let rcmd_up = engine.handle_event(
            InputEvent::FlagsChanged {
                key: KEY_RIGHT_COMMAND,
                pressed: false,
                physical_mods: PhysicalModifiers::from_sides(SIDE_LEFT_COMMAND),
                timestamp_ms: 180,
            },
            None,
        );
        assert_eq!(
            rcmd_up,
            EngineDecision::Replace(vec![OutputEvent::FlagsChanged {
                key: KEY_RIGHT_OPTION,
                pressed: false,
                modifiers: EffectiveModifiers {
                    generic: MOD_COMMAND,
                    sides: SIDE_LEFT_COMMAND,
                },
            }])
        );
        assert_eq!(engine.suppressed_physical_sides(), 0);
        assert_eq!(engine.active_virtual_sides(), 0);
    }

    #[test]
    fn tap_hold_and_vim_chord_compose_with_app_conditions() {
        let mut engine = KeyMappingEngine::default();
        let compiled = CompiledRuleSet::compile_v2(
            vec![chord(
                KEY_J,
                MOD_CONTROL,
                KEY_DOWN_ARROW,
                0,
                AppCondition {
                    if_bundle_ids: Vec::new(),
                    unless_bundle_ids: vec![
                        "com.apple.Terminal".to_owned(),
                        "com.googlecode.iterm2".to_owned(),
                        "com.mitchellh.ghostty".to_owned(),
                    ],
                },
            )],
            Vec::new(),
            vec![capslock_tap_hold(MOD_CONTROL, Some(250))],
        )
        .unwrap();
        engine.replace_rules(compiled);

        // Hold CapsLock (virtual Control) and press J in Safari -> becomes DownArrow!
        let _ = engine.handle_event(
            InputEvent::KeyDown {
                key: KEY_CAPS_LOCK,
                physical_mods: PhysicalModifiers::default(),
                is_autorepeat: false,
                timestamp_ms: 1000,
            },
            Some("com.apple.safari"),
        );
        let j_safari = engine.handle_event(
            InputEvent::KeyDown {
                key: KEY_J,
                physical_mods: PhysicalModifiers::default(),
                is_autorepeat: false,
                timestamp_ms: 1050,
            },
            Some("com.apple.safari"),
        );
        assert_eq!(
            j_safari,
            EngineDecision::Replace(vec![OutputEvent::KeyDown {
                key: KEY_DOWN_ARROW,
                modifiers: EffectiveModifiers::default(),
                is_repeat: false,
            }])
        );
        let _ = engine.handle_event(
            InputEvent::KeyUp {
                key: KEY_J,
                physical_mods: PhysicalModifiers::default(),
                timestamp_ms: 1090,
            },
            Some("com.apple.safari"),
        );

        // Still holding CapsLock, switch to Ghostty (in unless list, case-insensitive) ->
        // Vim chord is skipped, so Ghostty gets Ctrl+J!
        let j_ghostty = engine.handle_event(
            InputEvent::KeyDown {
                key: KEY_J,
                physical_mods: PhysicalModifiers::default(),
                is_autorepeat: false,
                timestamp_ms: 1120,
            },
            Some("com.mitchellh.ghostty"),
        );
        assert_eq!(
            j_ghostty,
            EngineDecision::ModifyFlags(EffectiveModifiers {
                generic: MOD_CONTROL,
                sides: SIDE_LEFT_CONTROL,
            })
        );
    }

    #[test]
    fn stuck_modifier_guard_releases_hyper_and_held_keys_without_firing_alone() {
        let mut engine = KeyMappingEngine::default();
        let compiled = CompiledRuleSet::compile_v2(
            vec![chord(
                KEY_A,
                MOD_OPTION,
                KEY_C,
                MOD_COMMAND,
                AppCondition::default(),
            )],
            vec![ModifierRemapRule {
                from_key: KEY_F1,
                to_key: KEY_ESCAPE,
                frontmost_application_if: Vec::new(),
                frontmost_application_unless: Vec::new(),
            }],
            vec![capslock_tap_hold(MOD_ALL, Some(250))],
        )
        .unwrap();
        engine.replace_rules(compiled);

        // Hold CapsLock (Hyper), press Option+A (-> Cmd+C), and hold F1 (-> Escape).
        let _ = engine.handle_event(
            InputEvent::KeyDown {
                key: KEY_CAPS_LOCK,
                physical_mods: PhysicalModifiers::default(),
                is_autorepeat: false,
                timestamp_ms: 100,
            },
            None,
        );
        let _ = engine.handle_event(
            InputEvent::KeyDown {
                key: KEY_F1,
                physical_mods: PhysicalModifiers::default(),
                is_autorepeat: false,
                timestamp_ms: 110,
            },
            None,
        );

        // Simulate Secure Input / deactivate / lease revoke / tap timeout / rule switch!
        let releases = engine.release_all();
        // Expect Escape KeyUp FIRST, followed by all 4 Hyper modifier releases (no Escape tap!).
        assert_eq!(releases.len(), 5);
        assert!(matches!(
            releases[0],
            OutputEvent::KeyUp {
                key: KEY_ESCAPE,
                ..
            }
        ));
        assert_eq!(
            &releases[1..],
            &[
                OutputEvent::FlagsChanged {
                    key: KEY_LEFT_COMMAND,
                    pressed: false,
                    modifiers: EffectiveModifiers {
                        generic: MOD_SHIFT | MOD_CONTROL | MOD_OPTION,
                        sides: SIDE_LEFT_SHIFT | SIDE_LEFT_CONTROL | SIDE_LEFT_OPTION,
                    },
                },
                OutputEvent::FlagsChanged {
                    key: KEY_LEFT_OPTION,
                    pressed: false,
                    modifiers: EffectiveModifiers {
                        generic: MOD_SHIFT | MOD_CONTROL,
                        sides: SIDE_LEFT_SHIFT | SIDE_LEFT_CONTROL,
                    },
                },
                OutputEvent::FlagsChanged {
                    key: KEY_LEFT_CONTROL,
                    pressed: false,
                    modifiers: EffectiveModifiers {
                        generic: MOD_SHIFT,
                        sides: SIDE_LEFT_SHIFT,
                    },
                },
                OutputEvent::FlagsChanged {
                    key: KEY_LEFT_SHIFT,
                    pressed: false,
                    modifiers: EffectiveModifiers::default(),
                },
            ]
        );
        assert_eq!(engine.active_virtual_modifiers(), 0);
        assert_eq!(engine.active_virtual_sides(), 0);
        assert_eq!(engine.suppressed_physical_sides(), 0);
        // Second call is an idempotent no-op.
        assert!(engine.release_all().is_empty());
    }

    #[test]
    fn replace_rules_flushes_active_modifiers_and_keys_atomically() {
        let mut engine = KeyMappingEngine::default();
        let copy = CompiledRuleSet::compile(vec![chord(
            KEY_A,
            MOD_OPTION,
            KEY_C,
            MOD_COMMAND,
            AppCondition::default(),
        )])
        .unwrap();
        let paste = CompiledRuleSet::compile(vec![chord(
            KEY_A,
            MOD_OPTION,
            KEY_V,
            MOD_COMMAND,
            AppCondition::default(),
        )])
        .unwrap();

        engine.replace_rules(copy);
        let down = engine.handle_event(
            InputEvent::KeyDown {
                key: KEY_A,
                physical_mods: PhysicalModifiers::from_generic(MOD_OPTION),
                is_autorepeat: false,
                timestamp_ms: 10,
            },
            None,
        );
        assert_eq!(
            down,
            EngineDecision::Replace(vec![OutputEvent::KeyDown {
                key: KEY_C,
                modifiers: EffectiveModifiers {
                    generic: MOD_COMMAND,
                    sides: SIDE_LEFT_COMMAND,
                },
                is_repeat: false,
            }])
        );

        // Replacing rules immediately drains held keys to guarantee zero stuck state.
        let flushed = engine.replace_rules(paste);
        assert_eq!(
            flushed,
            vec![OutputEvent::KeyUp {
                key: KEY_C,
                modifiers: EffectiveModifiers {
                    generic: MOD_COMMAND,
                    sides: SIDE_LEFT_COMMAND,
                },
            }]
        );

        // Next press picks up the updated rule (Command+V).
        let next = engine.handle_event(
            InputEvent::KeyDown {
                key: KEY_A,
                physical_mods: PhysicalModifiers::from_generic(MOD_OPTION),
                is_autorepeat: false,
                timestamp_ms: 20,
            },
            None,
        );
        assert_eq!(
            next,
            EngineDecision::Replace(vec![OutputEvent::KeyDown {
                key: KEY_V,
                modifiers: EffectiveModifiers {
                    generic: MOD_COMMAND,
                    sides: SIDE_LEFT_COMMAND,
                },
                is_repeat: false,
            }])
        );
    }

    #[test]
    fn simple_non_modifier_remap_preserves_modifiers_and_autorepeat() {
        let mut engine = KeyMappingEngine::default();
        let compiled = CompiledRuleSet::compile_v2(
            Vec::new(),
            vec![ModifierRemapRule {
                from_key: KEY_FORWARD_DELETE,
                to_key: KEY_DELETE,
                frontmost_application_if: Vec::new(),
                frontmost_application_unless: Vec::new(),
            }],
            Vec::new(),
        )
        .unwrap();
        engine.replace_rules(compiled);

        let down = engine.handle_event(
            InputEvent::KeyDown {
                key: KEY_FORWARD_DELETE,
                physical_mods: PhysicalModifiers::from_sides(SIDE_LEFT_OPTION),
                is_autorepeat: false,
                timestamp_ms: 10,
            },
            None,
        );
        assert_eq!(
            down,
            EngineDecision::Replace(vec![OutputEvent::KeyDown {
                key: KEY_DELETE,
                modifiers: EffectiveModifiers {
                    generic: MOD_OPTION,
                    sides: SIDE_LEFT_OPTION,
                },
                is_repeat: false,
            }])
        );

        let repeat = engine.handle_event(
            InputEvent::KeyDown {
                key: KEY_FORWARD_DELETE,
                physical_mods: PhysicalModifiers::from_sides(SIDE_LEFT_OPTION),
                is_autorepeat: true,
                timestamp_ms: 50,
            },
            None,
        );
        assert_eq!(
            repeat,
            EngineDecision::Replace(vec![OutputEvent::KeyDown {
                key: KEY_DELETE,
                modifiers: EffectiveModifiers {
                    generic: MOD_OPTION,
                    sides: SIDE_LEFT_OPTION,
                },
                is_repeat: true,
            }])
        );

        let up = engine.handle_event(
            InputEvent::KeyUp {
                key: KEY_FORWARD_DELETE,
                physical_mods: PhysicalModifiers::from_sides(SIDE_LEFT_OPTION),
                timestamp_ms: 80,
            },
            None,
        );
        assert_eq!(
            up,
            EngineDecision::Replace(vec![OutputEvent::KeyUp {
                key: KEY_DELETE,
                modifiers: EffectiveModifiers {
                    generic: MOD_OPTION,
                    sides: SIDE_LEFT_OPTION,
                },
            }])
        );
    }

    #[test]
    fn tap_hold_on_left_control_taps_escape_and_holds_control() {
        let mut engine = KeyMappingEngine::default();
        let compiled = CompiledRuleSet::compile_v2(
            Vec::new(),
            Vec::new(),
            vec![TapHoldRule {
                from_key: KEY_LEFT_CONTROL,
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
        assert!(!compiled.uses_caps_lock());
        engine.replace_rules(compiled);

        // Quick tap LeftControl -> Escape.
        let down = engine.handle_event(
            InputEvent::FlagsChanged {
                key: KEY_LEFT_CONTROL,
                pressed: true,
                physical_mods: PhysicalModifiers::from_sides(SIDE_LEFT_CONTROL),
                timestamp_ms: 100,
            },
            None,
        );
        assert_eq!(
            down,
            EngineDecision::Replace(vec![OutputEvent::FlagsChanged {
                key: KEY_LEFT_CONTROL,
                pressed: true,
                modifiers: EffectiveModifiers {
                    generic: MOD_CONTROL,
                    sides: SIDE_LEFT_CONTROL,
                },
            }])
        );

        let up = engine.handle_event(
            InputEvent::FlagsChanged {
                key: KEY_LEFT_CONTROL,
                pressed: false,
                physical_mods: PhysicalModifiers::default(),
                timestamp_ms: 180,
            },
            None,
        );
        assert_eq!(
            up,
            EngineDecision::Replace(vec![
                OutputEvent::FlagsChanged {
                    key: KEY_LEFT_CONTROL,
                    pressed: false,
                    modifiers: EffectiveModifiers::default(),
                },
                OutputEvent::KeyDown {
                    key: KEY_ESCAPE,
                    modifiers: EffectiveModifiers::default(),
                    is_repeat: false,
                },
                OutputEvent::KeyUp {
                    key: KEY_ESCAPE,
                    modifiers: EffectiveModifiers::default(),
                },
            ])
        );
    }

    #[test]
    fn tap_hold_alone_with_modifiers_emits_shortcut() {
        const KEY_SPACE: u16 = 0x31;
        let mut engine = KeyMappingEngine::default();
        let compiled = CompiledRuleSet::compile_v2(
            Vec::new(),
            Vec::new(),
            vec![TapHoldRule {
                from_key: KEY_CAPS_LOCK,
                to_if_alone: Some(KeyAction {
                    key: KEY_SPACE,
                    modifiers: MOD_COMMAND,
                }),
                to_while_held: MOD_CONTROL,
                alone_timeout_ms: None,
                frontmost_application_if: Vec::new(),
                frontmost_application_unless: Vec::new(),
            }],
        )
        .unwrap();
        engine.replace_rules(compiled);

        let _ = engine.handle_event(
            InputEvent::KeyDown {
                key: KEY_CAPS_LOCK,
                physical_mods: PhysicalModifiers::default(),
                is_autorepeat: false,
                timestamp_ms: 1000,
            },
            None,
        );
        let up = engine.handle_event(
            InputEvent::KeyUp {
                key: KEY_CAPS_LOCK,
                physical_mods: PhysicalModifiers::default(),
                timestamp_ms: 1100,
            },
            None,
        );
        assert_eq!(
            up,
            EngineDecision::Replace(vec![
                OutputEvent::FlagsChanged {
                    key: KEY_LEFT_CONTROL,
                    pressed: false,
                    modifiers: EffectiveModifiers::default(),
                },
                OutputEvent::KeyDown {
                    key: KEY_SPACE,
                    modifiers: EffectiveModifiers {
                        generic: MOD_COMMAND,
                        sides: SIDE_LEFT_COMMAND,
                    },
                    is_repeat: false,
                },
                OutputEvent::KeyUp {
                    key: KEY_SPACE,
                    modifiers: EffectiveModifiers {
                        generic: MOD_COMMAND,
                        sides: SIDE_LEFT_COMMAND,
                    },
                },
            ])
        );
    }

    #[test]
    fn capslock_one_to_one_remaps_to_left_control_and_escape() {
        // 1:1 CapsLock -> LeftControl
        let mut engine = KeyMappingEngine::default();
        let compiled = CompiledRuleSet::compile_v2(
            Vec::new(),
            vec![ModifierRemapRule {
                from_key: KEY_CAPS_LOCK,
                to_key: KEY_LEFT_CONTROL,
                frontmost_application_if: Vec::new(),
                frontmost_application_unless: Vec::new(),
            }],
            Vec::new(),
        )
        .unwrap();
        engine.replace_rules(compiled);

        let down = engine.handle_event(
            InputEvent::KeyDown {
                key: KEY_CAPS_LOCK,
                physical_mods: PhysicalModifiers::default(),
                is_autorepeat: false,
                timestamp_ms: 10,
            },
            None,
        );
        assert_eq!(
            down,
            EngineDecision::Replace(vec![OutputEvent::FlagsChanged {
                key: KEY_LEFT_CONTROL,
                pressed: true,
                modifiers: EffectiveModifiers {
                    generic: MOD_CONTROL,
                    sides: SIDE_LEFT_CONTROL,
                },
            }])
        );
        // Autorepeat while holding CapsLock -> LeftControl must be suppressed.
        assert_eq!(
            engine.handle_event(
                InputEvent::KeyDown {
                    key: KEY_CAPS_LOCK,
                    physical_mods: PhysicalModifiers::default(),
                    is_autorepeat: true,
                    timestamp_ms: 50,
                },
                None,
            ),
            EngineDecision::Replace(Vec::new())
        );
        let up = engine.handle_event(
            InputEvent::KeyUp {
                key: KEY_CAPS_LOCK,
                physical_mods: PhysicalModifiers::default(),
                timestamp_ms: 100,
            },
            None,
        );
        assert_eq!(
            up,
            EngineDecision::Replace(vec![OutputEvent::FlagsChanged {
                key: KEY_LEFT_CONTROL,
                pressed: false,
                modifiers: EffectiveModifiers::default(),
            }])
        );

        // 1:1 CapsLock -> Escape
        let compiled_esc = CompiledRuleSet::compile_v2(
            Vec::new(),
            vec![ModifierRemapRule {
                from_key: KEY_CAPS_LOCK,
                to_key: KEY_ESCAPE,
                frontmost_application_if: Vec::new(),
                frontmost_application_unless: Vec::new(),
            }],
            Vec::new(),
        )
        .unwrap();
        engine.replace_rules(compiled_esc);

        assert_eq!(
            engine.handle_event(
                InputEvent::KeyDown {
                    key: KEY_CAPS_LOCK,
                    physical_mods: PhysicalModifiers::default(),
                    is_autorepeat: false,
                    timestamp_ms: 200,
                },
                None,
            ),
            EngineDecision::Replace(vec![OutputEvent::KeyDown {
                key: KEY_ESCAPE,
                modifiers: EffectiveModifiers::default(),
                is_repeat: false,
            }])
        );
        assert_eq!(
            engine.handle_event(
                InputEvent::KeyUp {
                    key: KEY_CAPS_LOCK,
                    physical_mods: PhysicalModifiers::default(),
                    timestamp_ms: 220,
                },
                None,
            ),
            EngineDecision::Replace(vec![OutputEvent::KeyUp {
                key: KEY_ESCAPE,
                modifiers: EffectiveModifiers::default(),
            }])
        );
    }

    #[test]
    fn overlapping_virtual_modifiers_refcount_and_stuck_guard_release_once() {
        let mut engine = KeyMappingEngine::default();
        let compiled = CompiledRuleSet::compile_v2(
            Vec::new(),
            vec![ModifierRemapRule {
                from_key: KEY_RIGHT_OPTION,
                to_key: KEY_LEFT_CONTROL,
                frontmost_application_if: Vec::new(),
                frontmost_application_unless: Vec::new(),
            }],
            vec![capslock_tap_hold(MOD_CONTROL, Some(250))],
        )
        .unwrap();
        engine.replace_rules(compiled);

        // Press CapsLock (refcount[LeftControl]: 0 -> 1) -> emits FlagsChanged down.
        let d1 = engine.handle_event(
            InputEvent::KeyDown {
                key: KEY_CAPS_LOCK,
                physical_mods: PhysicalModifiers::default(),
                is_autorepeat: false,
                timestamp_ms: 10,
            },
            None,
        );
        assert_eq!(
            d1,
            EngineDecision::Replace(vec![OutputEvent::FlagsChanged {
                key: KEY_LEFT_CONTROL,
                pressed: true,
                modifiers: EffectiveModifiers {
                    generic: MOD_CONTROL,
                    sides: SIDE_LEFT_CONTROL,
                },
            }])
        );

        // Press RightOption -> LeftControl (refcount[LeftControl]: 1 -> 2) -> no duplicate down!
        let d2 = engine.handle_event(
            InputEvent::FlagsChanged {
                key: KEY_RIGHT_OPTION,
                pressed: true,
                physical_mods: PhysicalModifiers::from_sides(SIDE_RIGHT_OPTION),
                timestamp_ms: 20,
            },
            None,
        );
        assert_eq!(d2, EngineDecision::Replace(Vec::new()));

        // Stuck-Modifier Guard releases LeftControl exactly ONCE when both are drained.
        let releases = engine.release_all();
        assert_eq!(
            releases,
            vec![OutputEvent::FlagsChanged {
                key: KEY_LEFT_CONTROL,
                pressed: false,
                modifiers: EffectiveModifiers::default(),
            }]
        );
        assert_eq!(engine.active_virtual_modifiers(), 0);
        assert_eq!(engine.suppressed_physical_sides(), 0);
    }

    #[test]
    fn physical_modifiers_new_masks_generic_and_preserves_sides() {
        let mods = PhysicalModifiers::new(SIDE_LEFT_SHIFT | SIDE_RIGHT_COMMAND, 0xFF);
        assert_eq!(mods.sides, SIDE_LEFT_SHIFT | SIDE_RIGHT_COMMAND);
        assert_eq!(mods.generic, 0x0F);
    }

    #[test]
    fn app_scoped_capslock_tracks_active_key_and_chord_miss_returns_passthrough() {
        let capslock_cmd = chord(
            KEY_CAPS_LOCK,
            MOD_COMMAND,
            KEY_ESCAPE,
            0,
            AppCondition {
                if_bundle_ids: vec!["com.apple.Terminal".to_owned()],
                unless_bundle_ids: Vec::new(),
            },
        );

        let compiled =
            CompiledRuleSet::compile_v2(vec![capslock_cmd], Vec::new(), Vec::new()).unwrap();
        let mut engine = KeyMappingEngine::default();
        engine.replace_rules(compiled);

        assert!(engine.uses_caps_lock_for_app(Some("com.apple.terminal")));
        assert!(!engine.uses_caps_lock_for_app(Some("com.apple.safari")));
        assert!(!engine.is_key_active(KEY_CAPS_LOCK));

        // Plain CapsLock (without Cmd) inside Terminal misses chord -> PassThrough so
        // platform layer toggles real CapsLock state instead of swallowing F20.
        let plain = engine.handle_event(
            InputEvent::KeyDown {
                key: KEY_CAPS_LOCK,
                physical_mods: PhysicalModifiers::default(),
                is_autorepeat: false,
                timestamp_ms: 10,
            },
            Some("com.apple.terminal"),
        );
        assert_eq!(plain, EngineDecision::PassThrough);
        assert!(!engine.is_key_active(KEY_CAPS_LOCK));

        // Cmd + CapsLock inside Terminal hits chord -> Escape and marks CapsLock active.
        let hit = engine.handle_event(
            InputEvent::KeyDown {
                key: KEY_CAPS_LOCK,
                physical_mods: PhysicalModifiers::new(SIDE_LEFT_COMMAND, MOD_COMMAND),
                is_autorepeat: false,
                timestamp_ms: 20,
            },
            Some("com.apple.terminal"),
        );
        assert_eq!(
            hit,
            EngineDecision::Replace(vec![OutputEvent::KeyDown {
                key: KEY_ESCAPE,
                modifiers: EffectiveModifiers::default(),
                is_repeat: false,
            }])
        );
        assert!(engine.is_key_active(KEY_CAPS_LOCK));

        // App-switch guard releases active CapsLock cleanly.
        let releases = engine.release_all();
        assert_eq!(
            releases,
            vec![OutputEvent::KeyUp {
                key: KEY_ESCAPE,
                modifiers: EffectiveModifiers::default(),
            }]
        );
        assert!(!engine.is_key_active(KEY_CAPS_LOCK));
    }
}
