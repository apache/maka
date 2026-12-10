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

#[cfg(any(target_os = "macos", test))]
use super::{CompiledRuleSet, KEY_COUNT, KeyAction};
use super::{
    KEY_LEFT_COMMAND, KEY_LEFT_CONTROL, KEY_LEFT_OPTION, KEY_LEFT_SHIFT, KEY_RIGHT_COMMAND,
    KEY_RIGHT_CONTROL, KEY_RIGHT_OPTION, KEY_RIGHT_SHIFT, MOD_COMMAND, MOD_CONTROL, MOD_OPTION,
    MOD_SHIFT,
};

#[cfg(any(target_os = "macos", test))]
pub(crate) const SIDE_LEFT_SHIFT: u8 = 1 << 0;
#[cfg(any(target_os = "macos", test))]
pub(crate) const SIDE_RIGHT_SHIFT: u8 = 1 << 1;
#[cfg(any(target_os = "macos", test))]
pub(crate) const SIDE_LEFT_CONTROL: u8 = 1 << 2;
#[cfg(any(target_os = "macos", test))]
pub(crate) const SIDE_RIGHT_CONTROL: u8 = 1 << 3;
pub(crate) const SIDE_LEFT_OPTION: u8 = 1 << 4;
pub(crate) const SIDE_RIGHT_OPTION: u8 = 1 << 5;
pub(crate) const SIDE_LEFT_COMMAND: u8 = 1 << 6;
pub(crate) const SIDE_RIGHT_COMMAND: u8 = 1 << 7;

pub(crate) const MOD_SIDE_COUNT: usize = 8;

pub(crate) const SIDE_TO_KEY: [u16; MOD_SIDE_COUNT] = [
    KEY_LEFT_SHIFT,
    KEY_RIGHT_SHIFT,
    KEY_LEFT_CONTROL,
    KEY_RIGHT_CONTROL,
    KEY_LEFT_OPTION,
    KEY_RIGHT_OPTION,
    KEY_LEFT_COMMAND,
    KEY_RIGHT_COMMAND,
];

pub(crate) const SIDE_TO_GENERIC_BIT: [u8; MOD_SIDE_COUNT] = [
    MOD_SHIFT,
    MOD_SHIFT,
    MOD_CONTROL,
    MOD_CONTROL,
    MOD_OPTION,
    MOD_OPTION,
    MOD_COMMAND,
    MOD_COMMAND,
];

const GENERIC_TO_DEFAULT_SIDE: [usize; 4] = [0, 2, 4, 6];

#[cfg(any(target_os = "macos", test))]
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

pub(crate) fn default_sides_for_generic(generic: u8) -> u8 {
    let mut sides = 0u8;
    for (bit, &default_side) in GENERIC_TO_DEFAULT_SIDE.iter().enumerate() {
        if (generic & (1u8 << bit)) != 0 {
            sides |= 1u8 << default_side;
        }
    }
    sides
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PhysicalModifiers {
    pub(crate) sides: u8,
    pub(crate) generic: u8,
}

#[cfg(any(target_os = "macos", test))]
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

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct EffectiveModifiers {
    pub(crate) generic: u8,
    pub(crate) sides: u8,
}

#[cfg(any(target_os = "macos", test))]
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

#[cfg(any(target_os = "macos", test))]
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

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EngineDecision {
    PassThrough,
    ModifyFlags(EffectiveModifiers),
    Replace(Vec<OutputEvent>),
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
enum ActiveKeyState {
    MappedKey {
        to_key: u16,
        modifiers: EffectiveModifiers,
    },
    VirtualModifier {
        side_idx: u8,
    },
    TapHold {
        pressed_at_ms: u64,
        alone_timeout_ms: u32,
        to_if_alone: Option<KeyAction>,
        emitted_sides: u8,
        interrupted: bool,
    },
}

#[cfg(any(target_os = "macos", test))]
pub(crate) struct KeyMappingEngine {
    compiled: CompiledRuleSet,
    active: [Option<ActiveKeyState>; KEY_COUNT],
    virtual_side_refcount: [u8; MOD_SIDE_COUNT],
    suppressed_physical_sides: u8,
    tracked_physical_sides: u8,
}

#[cfg(any(target_os = "macos", test))]
impl Default for KeyMappingEngine {
    fn default() -> Self {
        Self {
            compiled: CompiledRuleSet::default(),
            active: std::array::from_fn(|_| None),
            virtual_side_refcount: [0; MOD_SIDE_COUNT],
            suppressed_physical_sides: 0,
            tracked_physical_sides: 0,
        }
    }
}

#[cfg(any(target_os = "macos", test))]
impl KeyMappingEngine {
    pub(crate) fn rule_count(&self) -> usize {
        self.compiled.len()
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn uses_caps_lock(&self) -> bool {
        self.compiled.uses_caps_lock()
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn uses_caps_lock_for_app(&self, frontmost_lowercase: Option<&str>) -> bool {
        self.compiled.uses_caps_lock_for_app(frontmost_lowercase)
    }

    pub(crate) fn is_key_active(&self, key: u16) -> bool {
        usize::from(key) < KEY_COUNT && self.active[usize::from(key)].is_some()
    }

    pub(crate) fn has_active_keys(&self) -> bool {
        self.suppressed_physical_sides != 0
            || self.active_virtual_sides() != 0
            || self.active.iter().any(Option::is_some)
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

    pub(crate) fn replace_rules(&mut self, compiled: CompiledRuleSet) -> Vec<OutputEvent> {
        let releases = self.release_all();
        self.compiled = compiled;
        releases
    }

    pub(crate) fn clear_rules(&mut self) -> Vec<OutputEvent> {
        let releases = self.release_all();
        self.compiled = CompiledRuleSet::default();
        releases
    }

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
                    for side_idx in (0..MOD_SIDE_COUNT).rev() {
                        if (emitted_sides & (1u8 << side_idx)) != 0 {
                            sides_to_release.push(side_idx as u8);
                        }
                    }
                }
            }
        }

        let mut events = key_ups;
        self.suppressed_physical_sides = 0;
        self.tracked_physical_sides = 0;

        for side_idx in sides_to_release {
            self.release_virtual_side(side_idx, PhysicalModifiers::default(), &mut events);
        }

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
            } => {
                let physical_mods = self.reconcile_physical_modifiers(physical_mods, None);
                self.handle_press(
                    key,
                    physical_mods,
                    false,
                    is_autorepeat,
                    timestamp_ms,
                    frontmost_bundle_id,
                )
            }
            InputEvent::KeyUp {
                key,
                physical_mods,
                timestamp_ms,
            } => {
                let physical_mods = self.reconcile_physical_modifiers(physical_mods, None);
                self.handle_release(key, physical_mods, timestamp_ms)
            }
            InputEvent::FlagsChanged {
                key,
                pressed,
                physical_mods,
                timestamp_ms,
            } => {
                let physical_mods =
                    self.reconcile_physical_modifiers(physical_mods, Some((key, pressed)));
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

    // WindowServer's CombinedSessionState can feed synthetic virtual modifiers back into
    // subsequent CGEventGetFlags snapshots; subtract virtual-only sides against tracked physical
    // presses before mutating refcounts while preserving remote/non-HID modifiers in other bits.
    fn reconcile_physical_modifiers(
        &mut self,
        raw: PhysicalModifiers,
        flag_change: Option<(u16, bool)>,
    ) -> PhysicalModifiers {
        let pre_virtual_sides = self.active_virtual_sides();

        if let Some((key, pressed)) = flag_change {
            let side_bit = side_mask_for_key(key);
            if side_bit != 0 {
                if pressed {
                    self.tracked_physical_sides |= side_bit;
                } else {
                    self.tracked_physical_sides &= !side_bit;
                }
            }
        }

        let unshadowed = !pre_virtual_sides;
        self.tracked_physical_sides |= raw.sides & unshadowed;
        for (bit, &family_mask) in FAMILY_SIDE_MASKS.iter().enumerate() {
            if (raw.generic & (1u8 << bit)) == 0 {
                self.tracked_physical_sides &= !family_mask;
            } else if (raw.sides & family_mask) != 0 {
                let clear_mask = (family_mask & unshadowed) & !raw.sides;
                self.tracked_physical_sides &= !clear_mask;
            }
        }

        let virtual_only_sides = pre_virtual_sides & !self.tracked_physical_sides;
        let clean_sides = raw.sides & !virtual_only_sides;

        let mut clean_generic = raw.generic;
        for (bit, &family_mask) in FAMILY_SIDE_MASKS.iter().enumerate() {
            let generic_bit = 1u8 << bit;
            if (clean_generic & generic_bit) == 0 {
                continue;
            }
            if (raw.sides & family_mask) != 0 {
                if (clean_sides & family_mask) == 0 {
                    clean_generic &= !generic_bit;
                }
            } else if (virtual_only_sides & family_mask) != 0
                && (self.tracked_physical_sides & family_mask) == 0
            {
                clean_generic &= !generic_bit;
            }
        }

        PhysicalModifiers::new(clean_sides, clean_generic)
    }

    fn effective_modifiers(&self, physical: PhysicalModifiers) -> EffectiveModifiers {
        let unsuppressed_sides = physical.sides & !self.suppressed_physical_sides;
        let virtual_sides = self.active_virtual_sides();
        let combined_sides = unsuppressed_sides | virtual_sides;

        let mut generic = self.active_virtual_modifiers();
        for (bit, &family_mask) in FAMILY_SIDE_MASKS.iter().enumerate() {
            let generic_fallback = (physical.sides & family_mask) == 0
                && (self.suppressed_physical_sides & family_mask) == 0
                && (physical.generic & (1u8 << bit)) != 0;
            if (unsuppressed_sides & family_mask) != 0 || generic_fallback {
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

        // Check already-active keys before interrupting pending tap-holds so a tap-hold key's
        // own autorepeat never self-interrupts toIfAlone.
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
                    EngineDecision::Replace(Vec::new())
                }
            };
        }

        self.interrupt_other_tap_holds(key_idx);

        if is_autorepeat {
            return if self.needs_flag_rewrite() {
                EngineDecision::ModifyFlags(self.effective_modifiers(physical_mods))
            } else {
                EngineDecision::PassThrough
            };
        }

        if let Some(tap_hold) = self
            .compiled
            .lookup_tap_hold(key, frontmost_bundle_id)
            .cloned()
        {
            self.suppressed_physical_sides |= side_mask_for_key(key);
            let emitted_sides = tap_hold.to_while_held_sides;
            let mut out = Vec::new();
            for side_idx in 0..MOD_SIDE_COUNT {
                if (emitted_sides & (1u8 << side_idx)) != 0 {
                    self.press_virtual_side(side_idx as u8, physical_mods, &mut out);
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
                for side_idx in (0..MOD_SIDE_COUNT).rev() {
                    if (emitted_sides & (1u8 << side_idx)) != 0 {
                        self.release_virtual_side(side_idx as u8, physical_mods, &mut out);
                    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::key_mapping::{
        CompiledRuleSet, KEY_CAPS_LOCK, KeyMappingRule, MOD_ALL, ModifierRemapRule, TapHoldRule,
    };

    const KEY_A: u16 = 0x00;
    const KEY_C: u16 = 0x08;
    const KEY_J: u16 = 0x26;
    const KEY_ESCAPE: u16 = 0x35;
    const KEY_DOWN_ARROW: u16 = 0x7D;

    fn chord(
        from_key: u16,
        from_modifiers: u8,
        to_key: u16,
        to_modifiers: u8,
        app_if: &[&str],
    ) -> KeyMappingRule {
        KeyMappingRule {
            from_key,
            to_key,
            from_modifiers,
            to_modifiers,
            frontmost_application_if: app_if.iter().map(|s| (*s).to_owned()).collect(),
            frontmost_application_unless: Vec::new(),
        }
    }

    fn tap_hold(
        from_key: u16,
        to_if_alone: Option<KeyAction>,
        to_while_held: Option<u8>,
        to_while_held_keys: Option<Vec<u16>>,
        alone_timeout_ms: Option<u32>,
    ) -> TapHoldRule {
        TapHoldRule {
            from_key,
            to_if_alone,
            to_while_held,
            to_while_held_keys,
            alone_timeout_ms,
            frontmost_application_if: Vec::new(),
            frontmost_application_unless: Vec::new(),
        }
    }

    #[test]
    fn tap_hold_invariants_cover_quick_tap_interrupt_timeout_hyper_and_right_side_semantics() {
        let compiled = CompiledRuleSet::compile_v2(
            vec![chord(
                KEY_J,
                MOD_CONTROL,
                KEY_DOWN_ARROW,
                0,
                &["com.apple.Terminal"],
            )],
            Vec::new(),
            vec![
                tap_hold(
                    KEY_CAPS_LOCK,
                    Some(KeyAction {
                        key: KEY_ESCAPE,
                        modifiers: 0,
                    }),
                    Some(MOD_CONTROL),
                    None,
                    Some(200),
                ),
                tap_hold(
                    KEY_RIGHT_CONTROL,
                    Some(KeyAction {
                        key: KEY_ESCAPE,
                        modifiers: 0,
                    }),
                    None,
                    Some(vec![KEY_RIGHT_CONTROL]),
                    Some(200),
                ),
                tap_hold(KEY_LEFT_OPTION, None, Some(MOD_ALL), None, None),
            ],
        )
        .unwrap();
        let mut engine = KeyMappingEngine::default();
        engine.replace_rules(compiled);

        // Quick tap with own autorepeat still emits clean un-modified Escape.
        assert_eq!(
            engine.handle_event(
                InputEvent::KeyDown {
                    key: KEY_CAPS_LOCK,
                    physical_mods: PhysicalModifiers::default(),
                    is_autorepeat: false,
                    timestamp_ms: 100,
                },
                None,
            ),
            EngineDecision::Replace(vec![OutputEvent::FlagsChanged {
                key: KEY_LEFT_CONTROL,
                pressed: true,
                modifiers: EffectiveModifiers {
                    generic: MOD_CONTROL,
                    sides: SIDE_LEFT_CONTROL,
                },
            }])
        );
        assert_eq!(
            engine.handle_event(
                InputEvent::KeyDown {
                    key: KEY_CAPS_LOCK,
                    physical_mods: PhysicalModifiers::default(),
                    is_autorepeat: true,
                    timestamp_ms: 140,
                },
                None,
            ),
            EngineDecision::Replace(Vec::new())
        );
        assert_eq!(
            engine.handle_event(
                InputEvent::KeyUp {
                    key: KEY_CAPS_LOCK,
                    physical_mods: PhysicalModifiers::default(),
                    timestamp_ms: 180,
                },
                None,
            ),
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

        // RightControl Tap-Hold emits exact RightControl (not LeftControl), composes with chords,
        // and suppresses toIfAlone when interrupted or timed out.
        assert_eq!(
            engine.handle_event(
                InputEvent::FlagsChanged {
                    key: KEY_RIGHT_CONTROL,
                    pressed: true,
                    physical_mods: PhysicalModifiers::from_sides(SIDE_RIGHT_CONTROL),
                    timestamp_ms: 300,
                },
                Some("com.apple.terminal"),
            ),
            EngineDecision::Replace(vec![OutputEvent::FlagsChanged {
                key: KEY_RIGHT_CONTROL,
                pressed: true,
                modifiers: EffectiveModifiers {
                    generic: MOD_CONTROL,
                    sides: SIDE_RIGHT_CONTROL,
                },
            }])
        );
        assert_eq!(
            engine.handle_event(
                InputEvent::KeyDown {
                    key: KEY_J,
                    physical_mods: PhysicalModifiers::from_sides(SIDE_RIGHT_CONTROL),
                    is_autorepeat: false,
                    timestamp_ms: 320,
                },
                Some("com.apple.terminal"),
            ),
            EngineDecision::Replace(vec![OutputEvent::KeyDown {
                key: KEY_DOWN_ARROW,
                modifiers: EffectiveModifiers::default(),
                is_repeat: false,
            }])
        );
        engine.handle_event(
            InputEvent::KeyUp {
                key: KEY_J,
                physical_mods: PhysicalModifiers::from_sides(SIDE_RIGHT_CONTROL),
                timestamp_ms: 340,
            },
            Some("com.apple.terminal"),
        );
        assert_eq!(
            engine.handle_event(
                InputEvent::FlagsChanged {
                    key: KEY_RIGHT_CONTROL,
                    pressed: false,
                    physical_mods: PhysicalModifiers::default(),
                    timestamp_ms: 360,
                },
                Some("com.apple.terminal"),
            ),
            EngineDecision::Replace(vec![OutputEvent::FlagsChanged {
                key: KEY_RIGHT_CONTROL,
                pressed: false,
                modifiers: EffectiveModifiers::default(),
            }])
        );

        // Timeout suppresses toIfAlone.
        engine.handle_event(
            InputEvent::FlagsChanged {
                key: KEY_RIGHT_CONTROL,
                pressed: true,
                physical_mods: PhysicalModifiers::from_sides(SIDE_RIGHT_CONTROL),
                timestamp_ms: 1000,
            },
            None,
        );
        assert_eq!(
            engine.handle_event(
                InputEvent::FlagsChanged {
                    key: KEY_RIGHT_CONTROL,
                    pressed: false,
                    physical_mods: PhysicalModifiers::default(),
                    timestamp_ms: 1201,
                },
                None,
            ),
            EngineDecision::Replace(vec![OutputEvent::FlagsChanged {
                key: KEY_RIGHT_CONTROL,
                pressed: false,
                modifiers: EffectiveModifiers::default(),
            }])
        );

        // Hyper asserts all 4 modifiers and clears cleanly on release_all without firing toIfAlone.
        engine.handle_event(
            InputEvent::FlagsChanged {
                key: KEY_LEFT_OPTION,
                pressed: true,
                physical_mods: PhysicalModifiers::from_sides(SIDE_LEFT_OPTION),
                timestamp_ms: 2000,
            },
            None,
        );
        assert_eq!(engine.active_virtual_modifiers(), MOD_ALL);
        let releases = engine.release_all();
        assert_eq!(releases.len(), 4);
        assert_eq!(engine.active_virtual_sides(), 0);
        assert!(!engine.has_active_keys());
    }

    #[test]
    fn independent_sides_refcount_and_app_scoped_capslock_passthrough() {
        let compiled = CompiledRuleSet::compile_v2(
            Vec::new(),
            vec![
                ModifierRemapRule {
                    from_key: KEY_RIGHT_COMMAND,
                    to_key: KEY_RIGHT_OPTION,
                    frontmost_application_if: Vec::new(),
                    frontmost_application_unless: Vec::new(),
                },
                ModifierRemapRule {
                    from_key: KEY_CAPS_LOCK,
                    to_key: KEY_LEFT_CONTROL,
                    frontmost_application_if: vec!["com.apple.Terminal".to_owned()],
                    frontmost_application_unless: Vec::new(),
                },
            ],
            Vec::new(),
        )
        .unwrap();
        let mut engine = KeyMappingEngine::default();
        engine.replace_rules(compiled);

        // RightCommand -> RightOption suppresses only RightCommand; LeftCommand stays physical.
        assert_eq!(
            engine.handle_event(
                InputEvent::FlagsChanged {
                    key: KEY_RIGHT_COMMAND,
                    pressed: true,
                    physical_mods: PhysicalModifiers::from_sides(
                        SIDE_LEFT_COMMAND | SIDE_RIGHT_COMMAND
                    ),
                    timestamp_ms: 10,
                },
                None,
            ),
            EngineDecision::Replace(vec![OutputEvent::FlagsChanged {
                key: KEY_RIGHT_OPTION,
                pressed: true,
                modifiers: EffectiveModifiers {
                    generic: MOD_COMMAND | MOD_OPTION,
                    sides: SIDE_LEFT_COMMAND | SIDE_RIGHT_OPTION,
                },
            }])
        );
        assert_eq!(
            engine.handle_event(
                InputEvent::KeyDown {
                    key: KEY_A,
                    physical_mods: PhysicalModifiers::from_sides(
                        SIDE_LEFT_COMMAND | SIDE_RIGHT_COMMAND
                    ),
                    is_autorepeat: false,
                    timestamp_ms: 20,
                },
                None,
            ),
            EngineDecision::ModifyFlags(EffectiveModifiers {
                generic: MOD_COMMAND | MOD_OPTION,
                sides: SIDE_LEFT_COMMAND | SIDE_RIGHT_OPTION,
            })
        );
        engine.release_all();

        // App-scoped CapsLock passes through in Safari (so platform can toggle native CapsLock).
        assert_eq!(
            engine.handle_event(
                InputEvent::KeyDown {
                    key: KEY_CAPS_LOCK,
                    physical_mods: PhysicalModifiers::default(),
                    is_autorepeat: false,
                    timestamp_ms: 100,
                },
                Some("com.apple.safari"),
            ),
            EngineDecision::PassThrough
        );
        assert!(!engine.is_key_active(KEY_CAPS_LOCK));

        // Overlapping virtual LeftControl sources release only when refcount reaches zero.
        let overlap = CompiledRuleSet::compile_v2(
            Vec::new(),
            vec![ModifierRemapRule {
                from_key: KEY_CAPS_LOCK,
                to_key: KEY_LEFT_CONTROL,
                frontmost_application_if: Vec::new(),
                frontmost_application_unless: Vec::new(),
            }],
            vec![tap_hold(
                KEY_RIGHT_OPTION,
                None,
                Some(MOD_CONTROL),
                None,
                None,
            )],
        )
        .unwrap();
        engine.replace_rules(overlap);
        engine.handle_event(
            InputEvent::KeyDown {
                key: KEY_CAPS_LOCK,
                physical_mods: PhysicalModifiers::default(),
                is_autorepeat: false,
                timestamp_ms: 10,
            },
            None,
        );
        assert_eq!(
            engine.handle_event(
                InputEvent::FlagsChanged {
                    key: KEY_RIGHT_OPTION,
                    pressed: true,
                    physical_mods: PhysicalModifiers::from_sides(SIDE_RIGHT_OPTION),
                    timestamp_ms: 20,
                },
                None,
            ),
            EngineDecision::Replace(Vec::new())
        );
        assert_eq!(
            engine.handle_event(
                InputEvent::KeyUp {
                    key: KEY_CAPS_LOCK,
                    physical_mods: PhysicalModifiers::from_sides(SIDE_RIGHT_OPTION),
                    timestamp_ms: 30,
                },
                None,
            ),
            EngineDecision::Replace(Vec::new())
        );
        assert_eq!(engine.active_virtual_sides(), SIDE_LEFT_CONTROL);
        assert_eq!(
            engine.handle_event(
                InputEvent::FlagsChanged {
                    key: KEY_RIGHT_OPTION,
                    pressed: false,
                    physical_mods: PhysicalModifiers::default(),
                    timestamp_ms: 40,
                },
                None,
            ),
            EngineDecision::Replace(vec![OutputEvent::FlagsChanged {
                key: KEY_LEFT_CONTROL,
                pressed: false,
                modifiers: EffectiveModifiers::default(),
            }])
        );
    }

    #[test]
    fn fuzz_invariant_no_stuck_keys_or_modifiers_across_arbitrary_sequences() {
        let compiled = CompiledRuleSet::compile_v2(
            vec![
                chord(KEY_C, MOD_OPTION, KEY_C, MOD_COMMAND, &[]),
                chord(
                    KEY_J,
                    MOD_CONTROL,
                    KEY_DOWN_ARROW,
                    0,
                    &["com.apple.Terminal"],
                ),
            ],
            vec![ModifierRemapRule {
                from_key: KEY_RIGHT_COMMAND,
                to_key: KEY_RIGHT_OPTION,
                frontmost_application_if: Vec::new(),
                frontmost_application_unless: vec!["com.apple.Safari".to_owned()],
            }],
            vec![
                tap_hold(
                    KEY_CAPS_LOCK,
                    Some(KeyAction {
                        key: KEY_ESCAPE,
                        modifiers: 0,
                    }),
                    Some(MOD_CONTROL),
                    None,
                    Some(200),
                ),
                tap_hold(
                    KEY_RIGHT_CONTROL,
                    Some(KeyAction {
                        key: KEY_ESCAPE,
                        modifiers: 0,
                    }),
                    None,
                    Some(vec![KEY_RIGHT_CONTROL]),
                    Some(200),
                ),
            ],
        )
        .unwrap();

        let keys = [
            KEY_CAPS_LOCK,
            KEY_RIGHT_CONTROL,
            KEY_RIGHT_COMMAND,
            KEY_LEFT_OPTION,
            KEY_A,
            KEY_C,
            KEY_J,
        ];
        let apps: [Option<&str>; 3] = [None, Some("com.apple.terminal"), Some("com.apple.safari")];

        let mut engine = KeyMappingEngine::default();
        engine.replace_rules(compiled.clone());

        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        let mut down_keys = [false; KEY_COUNT];
        let mut down_sides = 0u8;
        let mut t = 0u64;
        let mut emitted_virtual_sides = 0u8;

        for step in 0..400 {
            t += 15 + (next() % 120);
            let app = apps[(next() as usize) % apps.len()];
            if step % 60 == 59 {
                let releases = engine.replace_rules(compiled.clone());
                for ev in releases {
                    if let OutputEvent::FlagsChanged { key, pressed, .. } = ev {
                        let bit = side_mask_for_key(key);
                        if pressed {
                            emitted_virtual_sides |= bit;
                        } else {
                            emitted_virtual_sides &= !bit;
                        }
                    }
                }
                assert_eq!(emitted_virtual_sides, 0);
                assert!(!engine.has_active_keys());
                down_keys = [false; KEY_COUNT];
                down_sides = 0;
                continue;
            }

            let key = keys[(next() as usize) % keys.len()];
            let key_idx = usize::from(key);
            let side_bit = side_mask_for_key(key);
            let is_mod = side_bit != 0;

            let event = if down_keys[key_idx] && (next() % 3 == 0) && !is_mod {
                InputEvent::KeyDown {
                    key,
                    physical_mods: PhysicalModifiers::from_sides(down_sides),
                    is_autorepeat: true,
                    timestamp_ms: t,
                }
            } else if down_keys[key_idx] {
                down_keys[key_idx] = false;
                down_sides &= !side_bit;
                if is_mod {
                    InputEvent::FlagsChanged {
                        key,
                        pressed: false,
                        physical_mods: PhysicalModifiers::from_sides(down_sides),
                        timestamp_ms: t,
                    }
                } else {
                    InputEvent::KeyUp {
                        key,
                        physical_mods: PhysicalModifiers::from_sides(down_sides),
                        timestamp_ms: t,
                    }
                }
            } else {
                down_keys[key_idx] = true;
                down_sides |= side_bit;
                if is_mod {
                    InputEvent::FlagsChanged {
                        key,
                        pressed: true,
                        physical_mods: PhysicalModifiers::from_sides(down_sides),
                        timestamp_ms: t,
                    }
                } else {
                    InputEvent::KeyDown {
                        key,
                        physical_mods: PhysicalModifiers::from_sides(down_sides),
                        is_autorepeat: false,
                        timestamp_ms: t,
                    }
                }
            };

            if let EngineDecision::Replace(outputs) = engine.handle_event(event, app) {
                for ev in outputs {
                    if let OutputEvent::FlagsChanged { key, pressed, .. } = ev {
                        let bit = side_mask_for_key(key);
                        if pressed {
                            assert_eq!(emitted_virtual_sides & bit, 0, "duplicate virtual press");
                            emitted_virtual_sides |= bit;
                        } else {
                            assert_ne!(emitted_virtual_sides & bit, 0, "unmatched virtual release");
                            emitted_virtual_sides &= !bit;
                        }
                    }
                }
            }
            assert_eq!(emitted_virtual_sides, engine.active_virtual_sides());
        }

        for ev in engine.release_all() {
            if let OutputEvent::FlagsChanged { key, pressed, .. } = ev {
                let bit = side_mask_for_key(key);
                if pressed {
                    emitted_virtual_sides |= bit;
                } else {
                    emitted_virtual_sides &= !bit;
                }
            }
        }
        assert_eq!(emitted_virtual_sides, 0);
        assert!(!engine.has_active_keys());
    }

    #[test]
    fn combined_session_state_feedback_does_not_stick_virtual_modifier_or_pollute_to_if_alone() {
        let compiled = CompiledRuleSet::compile_v2(
            Vec::new(),
            Vec::new(),
            vec![
                tap_hold(
                    KEY_CAPS_LOCK,
                    Some(KeyAction {
                        key: KEY_ESCAPE,
                        modifiers: 0,
                    }),
                    Some(MOD_CONTROL),
                    None,
                    Some(200),
                ),
                tap_hold(
                    KEY_RIGHT_CONTROL,
                    Some(KeyAction {
                        key: KEY_ESCAPE,
                        modifiers: 0,
                    }),
                    None,
                    Some(vec![KEY_RIGHT_CONTROL]),
                    Some(200),
                ),
            ],
        )
        .unwrap();
        let mut engine = KeyMappingEngine::default();
        engine.replace_rules(compiled);

        // Device-mask + generic feedback on CapsLock KeyUp must release virtual LeftControl
        // cleanly and emit un-modified Escape.
        engine.handle_event(
            InputEvent::KeyDown {
                key: KEY_CAPS_LOCK,
                physical_mods: PhysicalModifiers::default(),
                is_autorepeat: false,
                timestamp_ms: 10,
            },
            None,
        );
        assert_eq!(
            engine.handle_event(
                InputEvent::KeyUp {
                    key: KEY_CAPS_LOCK,
                    physical_mods: PhysicalModifiers::from_sides(SIDE_LEFT_CONTROL),
                    timestamp_ms: 60,
                },
                None,
            ),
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
        assert_eq!(engine.active_virtual_sides(), 0);
        assert!(!engine.has_active_keys());

        // Generic-only feedback on CapsLock KeyUp must behave identically.
        engine.handle_event(
            InputEvent::KeyDown {
                key: KEY_CAPS_LOCK,
                physical_mods: PhysicalModifiers::default(),
                is_autorepeat: false,
                timestamp_ms: 100,
            },
            None,
        );
        assert_eq!(
            engine.handle_event(
                InputEvent::KeyUp {
                    key: KEY_CAPS_LOCK,
                    physical_mods: PhysicalModifiers::from_generic(MOD_CONTROL),
                    timestamp_ms: 140,
                },
                None,
            ),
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

        // Feedback on RightControl Tap-Hold release must still clear virtual RightControl.
        engine.handle_event(
            InputEvent::FlagsChanged {
                key: KEY_RIGHT_CONTROL,
                pressed: true,
                physical_mods: PhysicalModifiers::from_sides(SIDE_RIGHT_CONTROL),
                timestamp_ms: 200,
            },
            None,
        );
        assert_eq!(
            engine.handle_event(
                InputEvent::FlagsChanged {
                    key: KEY_RIGHT_CONTROL,
                    pressed: false,
                    physical_mods: PhysicalModifiers::from_sides(SIDE_RIGHT_CONTROL),
                    timestamp_ms: 230,
                },
                None,
            ),
            EngineDecision::Replace(vec![
                OutputEvent::FlagsChanged {
                    key: KEY_RIGHT_CONTROL,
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

        // Physical RightControl held alongside CapsLock virtual LeftControl survives feedback
        // reconciliation when CapsLock releases.
        let caps_only = CompiledRuleSet::compile_v2(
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
                Some(200),
            )],
        )
        .unwrap();
        engine.replace_rules(caps_only);
        engine.handle_event(
            InputEvent::KeyDown {
                key: KEY_CAPS_LOCK,
                physical_mods: PhysicalModifiers::default(),
                is_autorepeat: false,
                timestamp_ms: 300,
            },
            None,
        );
        engine.handle_event(
            InputEvent::FlagsChanged {
                key: KEY_RIGHT_CONTROL,
                pressed: true,
                physical_mods: PhysicalModifiers::from_sides(
                    SIDE_LEFT_CONTROL | SIDE_RIGHT_CONTROL,
                ),
                timestamp_ms: 310,
            },
            None,
        );
        assert_eq!(
            engine.handle_event(
                InputEvent::KeyUp {
                    key: KEY_CAPS_LOCK,
                    physical_mods: PhysicalModifiers::from_sides(
                        SIDE_LEFT_CONTROL | SIDE_RIGHT_CONTROL,
                    ),
                    timestamp_ms: 320,
                },
                None,
            ),
            EngineDecision::Replace(vec![OutputEvent::FlagsChanged {
                key: KEY_LEFT_CONTROL,
                pressed: false,
                modifiers: EffectiveModifiers {
                    generic: MOD_CONTROL,
                    sides: SIDE_RIGHT_CONTROL,
                },
            }])
        );
    }

    #[test]
    fn remote_non_hid_modifiers_trigger_chords_and_survive_virtual_modifier_rewrite() {
        let compiled = CompiledRuleSet::compile_v2(
            vec![
                chord(KEY_A, MOD_OPTION, KEY_C, MOD_COMMAND, &[]),
                chord(KEY_J, MOD_CONTROL | MOD_OPTION, KEY_DOWN_ARROW, 0, &[]),
            ],
            Vec::new(),
            vec![tap_hold(
                KEY_CAPS_LOCK,
                Some(KeyAction {
                    key: KEY_ESCAPE,
                    modifiers: 0,
                }),
                Some(MOD_CONTROL),
                None,
                Some(200),
            )],
        )
        .unwrap();
        let mut engine = KeyMappingEngine::default();
        engine.replace_rules(compiled);

        // Remote/VNC/Universal Control event carrying generic Option without prior FlagsChanged.
        assert_eq!(
            engine.handle_event(
                InputEvent::KeyDown {
                    key: KEY_A,
                    physical_mods: PhysicalModifiers::from_generic(MOD_OPTION),
                    is_autorepeat: false,
                    timestamp_ms: 10,
                },
                None,
            ),
            EngineDecision::Replace(vec![OutputEvent::KeyDown {
                key: KEY_C,
                modifiers: EffectiveModifiers {
                    generic: MOD_COMMAND,
                    sides: SIDE_LEFT_COMMAND,
                },
                is_repeat: false,
            }])
        );
        engine.handle_event(
            InputEvent::KeyUp {
                key: KEY_A,
                physical_mods: PhysicalModifiers::from_generic(MOD_OPTION),
                timestamp_ms: 20,
            },
            None,
        );

        // While virtual Control is active, remote Shift is preserved in ModifyFlags even when
        // input_flags also echoes virtual Control.
        engine.handle_event(
            InputEvent::KeyDown {
                key: KEY_CAPS_LOCK,
                physical_mods: PhysicalModifiers::default(),
                is_autorepeat: false,
                timestamp_ms: 30,
            },
            None,
        );
        assert_eq!(
            engine.handle_event(
                InputEvent::KeyDown {
                    key: KEY_A,
                    physical_mods: PhysicalModifiers::new(
                        SIDE_LEFT_CONTROL,
                        MOD_CONTROL | MOD_SHIFT,
                    ),
                    is_autorepeat: false,
                    timestamp_ms: 40,
                },
                None,
            ),
            EngineDecision::ModifyFlags(EffectiveModifiers {
                generic: MOD_CONTROL | MOD_SHIFT,
                sides: SIDE_LEFT_CONTROL,
            })
        );
        // Virtual Control composes with remote Option to match Ctrl+Opt+J.
        assert_eq!(
            engine.handle_event(
                InputEvent::KeyDown {
                    key: KEY_J,
                    physical_mods: PhysicalModifiers::from_generic(MOD_OPTION),
                    is_autorepeat: false,
                    timestamp_ms: 50,
                },
                None,
            ),
            EngineDecision::Replace(vec![OutputEvent::KeyDown {
                key: KEY_DOWN_ARROW,
                modifiers: EffectiveModifiers::default(),
                is_repeat: false,
            }])
        );
    }

    #[test]
    fn rapid_modifier_tap_and_double_tap_preserve_every_transition() {
        let compiled = CompiledRuleSet::compile_v2(
            vec![chord(KEY_A, MOD_SHIFT, KEY_C, MOD_COMMAND, &[])],
            Vec::new(),
            vec![tap_hold(
                KEY_RIGHT_CONTROL,
                Some(KeyAction {
                    key: KEY_ESCAPE,
                    modifiers: 0,
                }),
                None,
                Some(vec![KEY_RIGHT_CONTROL]),
                Some(200),
            )],
        )
        .unwrap();
        let mut engine = KeyMappingEngine::default();
        engine.replace_rules(compiled);

        // Back-to-back 5ms double-tap on RightControl emits two full Escape taps.
        for base in [10u64, 20u64] {
            assert_eq!(
                engine.handle_event(
                    InputEvent::FlagsChanged {
                        key: KEY_RIGHT_CONTROL,
                        pressed: true,
                        physical_mods: PhysicalModifiers::from_sides(SIDE_RIGHT_CONTROL),
                        timestamp_ms: base,
                    },
                    None,
                ),
                EngineDecision::Replace(vec![OutputEvent::FlagsChanged {
                    key: KEY_RIGHT_CONTROL,
                    pressed: true,
                    modifiers: EffectiveModifiers {
                        generic: MOD_CONTROL,
                        sides: SIDE_RIGHT_CONTROL,
                    },
                }])
            );
            assert_eq!(
                engine.handle_event(
                    InputEvent::FlagsChanged {
                        key: KEY_RIGHT_CONTROL,
                        pressed: false,
                        physical_mods: PhysicalModifiers::default(),
                        timestamp_ms: base + 5,
                    },
                    None,
                ),
                EngineDecision::Replace(vec![
                    OutputEvent::FlagsChanged {
                        key: KEY_RIGHT_CONTROL,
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

        // Fast Shift+A where Shift is already released after KeyDown(A) was queued still matches
        // because KeyDown carries the event-time Shift snapshot.
        assert_eq!(
            engine.handle_event(
                InputEvent::KeyDown {
                    key: KEY_A,
                    physical_mods: PhysicalModifiers::from_sides(SIDE_LEFT_SHIFT),
                    is_autorepeat: false,
                    timestamp_ms: 40,
                },
                None,
            ),
            EngineDecision::Replace(vec![OutputEvent::KeyDown {
                key: KEY_C,
                modifiers: EffectiveModifiers {
                    generic: MOD_COMMAND,
                    sides: SIDE_LEFT_COMMAND,
                },
                is_repeat: false,
            }])
        );
    }
}
