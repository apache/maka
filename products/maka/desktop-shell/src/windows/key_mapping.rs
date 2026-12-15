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

use std::{
    cell::RefCell,
    mem::size_of,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr,
    sync::{
        OnceLock,
        mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use nsh_engine::{HostCall, JsonValue};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, GetLastError, HANDLE, HWND, LPARAM, LRESULT, WPARAM,
    },
    Security::{
        GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL,
        TOKEN_QUERY, TokenIntegrityLevel,
    },
    System::Threading::{
        GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, OpenProcess, OpenProcessToken,
        PROCESS_QUERY_LIMITED_INFORMATION,
    },
    UI::{
        Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
        Input::KeyboardAndMouse::{
            GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
            KEYEVENTF_KEYUP, SendInput, VK_0, VK_1, VK_2, VK_3, VK_4, VK_5, VK_6, VK_7, VK_8, VK_9,
            VK_A, VK_B, VK_BACK, VK_C, VK_CAPITAL, VK_D, VK_DELETE, VK_DOWN, VK_E, VK_END,
            VK_ESCAPE, VK_F, VK_F1, VK_F2, VK_F3, VK_F4, VK_F5, VK_F6, VK_F7, VK_F8, VK_F9, VK_F10,
            VK_F11, VK_F12, VK_G, VK_H, VK_HOME, VK_I, VK_J, VK_K, VK_L, VK_LCONTROL, VK_LEFT,
            VK_LMENU, VK_LSHIFT, VK_LWIN, VK_M, VK_N, VK_NEXT, VK_O, VK_P, VK_PRIOR, VK_Q, VK_R,
            VK_RCONTROL, VK_RETURN, VK_RIGHT, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_S, VK_SPACE, VK_T,
            VK_TAB, VK_U, VK_UP, VK_V, VK_W, VK_X, VK_Y, VK_Z,
        },
        WindowsAndMessaging::{
            CallNextHookEx, DispatchMessageW, EVENT_SYSTEM_DESKTOPSWITCH, EVENT_SYSTEM_FOREGROUND,
            GetForegroundWindow, GetMessageW, GetWindowThreadProcessId, HHOOK, KBDLLHOOKSTRUCT,
            LLKHF_EXTENDED, LLKHF_INJECTED, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW,
            SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL,
            WINEVENT_OUTOFCONTEXT, WM_APP, WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN,
            WM_SYSKEYUP,
        },
    },
};

use crate::{
    key_mapping::{
        CompiledRuleSet, KEY_COUNT, MOD_COMMAND, MOD_CONTROL, MOD_OPTION, StatusCode,
        StatusSnapshot, is_modifier_key,
        state_machine::{
            MOD_SIDE_COUNT, SIDE_LEFT_COMMAND, SIDE_LEFT_OPTION, SIDE_RIGHT_COMMAND,
            SIDE_RIGHT_OPTION, SIDE_TO_GENERIC_BIT, SIDE_TO_KEY, default_sides_for_generic,
            side_index_for_key, side_mask_for_key,
        },
    },
    leases::{
        PrivilegedCapability, RevokeReason, revoke_by_id as revoke_lease_by_id,
        verify as verify_lease,
    },
};

pub(crate) const SYNTHETIC_EVENT_EXTRA_INFO: usize = 0x4D4B_5731;

// Windows keyboard drivers emit a synthetic LeftControl prefix with scan code 0x21D for AltGr.
const ALTGR_FAKE_LCTRL_SCAN_CODE: u32 = 0x21D;

// Unassigned VK pulsed around Alt/Win suppression/restore so Windows does not activate
// the menu bar or Start menu on bare modifier release.
const VK_MENU_MASK: u16 = 0xE8;

const WM_APP_COMMAND: u32 = WM_APP + 0x21;

const KEY_L: u16 = 0x25;
const KEY_FORWARD_DELETE: u16 = 0x75;

const ALT_WIN_SIDE_MASK: u8 =
    SIDE_LEFT_OPTION | SIDE_RIGHT_OPTION | SIDE_LEFT_COMMAND | SIDE_RIGHT_COMMAND;

const SECURITY_MANDATORY_MEDIUM_RID: u32 = 0x0000_2000;

const WORKER_ACK_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WinKeySpec {
    pub(crate) vk: u16,
    pub(crate) scan_code: u16,
    pub(crate) extended: bool,
}

impl WinKeySpec {
    const fn new(vk: u16, scan_code: u16, extended: bool) -> Self {
        Self {
            vk,
            scan_code,
            extended,
        }
    }
}

const MENU_MASK_SPEC: WinKeySpec = WinKeySpec::new(VK_MENU_MASK, 0, false);

const SIDE_TO_VK: [u16; MOD_SIDE_COUNT] = [
    VK_LSHIFT,
    VK_RSHIFT,
    VK_LCONTROL,
    VK_RCONTROL,
    VK_LMENU,
    VK_RMENU,
    VK_LWIN,
    VK_RWIN,
];

pub(crate) fn canonical_key_to_win(key: u16) -> Option<WinKeySpec> {
    let spec = match key {
        0x00 => WinKeySpec::new(VK_A, 0x1E, false),
        0x01 => WinKeySpec::new(VK_S, 0x1F, false),
        0x02 => WinKeySpec::new(VK_D, 0x20, false),
        0x03 => WinKeySpec::new(VK_F, 0x21, false),
        0x04 => WinKeySpec::new(VK_H, 0x23, false),
        0x05 => WinKeySpec::new(VK_G, 0x22, false),
        0x06 => WinKeySpec::new(VK_Z, 0x2C, false),
        0x07 => WinKeySpec::new(VK_X, 0x2D, false),
        0x08 => WinKeySpec::new(VK_C, 0x2E, false),
        0x09 => WinKeySpec::new(VK_V, 0x2F, false),
        0x0B => WinKeySpec::new(VK_B, 0x30, false),
        0x0C => WinKeySpec::new(VK_Q, 0x10, false),
        0x0D => WinKeySpec::new(VK_W, 0x11, false),
        0x0E => WinKeySpec::new(VK_E, 0x12, false),
        0x0F => WinKeySpec::new(VK_R, 0x13, false),
        0x10 => WinKeySpec::new(VK_Y, 0x15, false),
        0x11 => WinKeySpec::new(VK_T, 0x14, false),
        0x12 => WinKeySpec::new(VK_1, 0x02, false),
        0x13 => WinKeySpec::new(VK_2, 0x03, false),
        0x14 => WinKeySpec::new(VK_3, 0x04, false),
        0x15 => WinKeySpec::new(VK_4, 0x05, false),
        0x16 => WinKeySpec::new(VK_6, 0x07, false),
        0x17 => WinKeySpec::new(VK_5, 0x06, false),
        0x19 => WinKeySpec::new(VK_9, 0x0A, false),
        0x1A => WinKeySpec::new(VK_7, 0x08, false),
        0x1C => WinKeySpec::new(VK_8, 0x09, false),
        0x1D => WinKeySpec::new(VK_0, 0x0B, false),
        0x1F => WinKeySpec::new(VK_O, 0x18, false),
        0x20 => WinKeySpec::new(VK_U, 0x16, false),
        0x22 => WinKeySpec::new(VK_I, 0x17, false),
        0x23 => WinKeySpec::new(VK_P, 0x19, false),
        0x24 => WinKeySpec::new(VK_RETURN, 0x1C, false),
        0x25 => WinKeySpec::new(VK_L, 0x26, false),
        0x26 => WinKeySpec::new(VK_J, 0x24, false),
        0x28 => WinKeySpec::new(VK_K, 0x25, false),
        0x2D => WinKeySpec::new(VK_N, 0x31, false),
        0x2E => WinKeySpec::new(VK_M, 0x32, false),
        0x30 => WinKeySpec::new(VK_TAB, 0x0F, false),
        0x31 => WinKeySpec::new(VK_SPACE, 0x39, false),
        0x33 => WinKeySpec::new(VK_BACK, 0x0E, false),
        0x35 => WinKeySpec::new(VK_ESCAPE, 0x01, false),
        0x36 => WinKeySpec::new(VK_RWIN, 0x5C, true),
        0x37 => WinKeySpec::new(VK_LWIN, 0x5B, true),
        0x38 => WinKeySpec::new(VK_LSHIFT, 0x2A, false),
        0x39 => WinKeySpec::new(VK_CAPITAL, 0x3A, false),
        0x3A => WinKeySpec::new(VK_LMENU, 0x38, false),
        0x3B => WinKeySpec::new(VK_LCONTROL, 0x1D, false),
        0x3C => WinKeySpec::new(VK_RSHIFT, 0x36, false),
        0x3D => WinKeySpec::new(VK_RMENU, 0x38, true),
        0x3E => WinKeySpec::new(VK_RCONTROL, 0x1D, true),
        0x60 => WinKeySpec::new(VK_F5, 0x3F, false),
        0x61 => WinKeySpec::new(VK_F6, 0x40, false),
        0x62 => WinKeySpec::new(VK_F7, 0x41, false),
        0x63 => WinKeySpec::new(VK_F3, 0x3D, false),
        0x64 => WinKeySpec::new(VK_F8, 0x42, false),
        0x65 => WinKeySpec::new(VK_F9, 0x43, false),
        0x67 => WinKeySpec::new(VK_F11, 0x57, false),
        0x6D => WinKeySpec::new(VK_F10, 0x44, false),
        0x6F => WinKeySpec::new(VK_F12, 0x58, false),
        0x76 => WinKeySpec::new(VK_F4, 0x3E, false),
        0x78 => WinKeySpec::new(VK_F2, 0x3C, false),
        0x7A => WinKeySpec::new(VK_F1, 0x3B, false),
        0x73 => WinKeySpec::new(VK_HOME, 0x47, true),
        0x74 => WinKeySpec::new(VK_PRIOR, 0x49, true),
        0x75 => WinKeySpec::new(VK_DELETE, 0x53, true),
        0x77 => WinKeySpec::new(VK_END, 0x4F, true),
        0x79 => WinKeySpec::new(VK_NEXT, 0x51, true),
        0x7B => WinKeySpec::new(VK_LEFT, 0x4B, true),
        0x7C => WinKeySpec::new(VK_RIGHT, 0x4D, true),
        0x7D => WinKeySpec::new(VK_DOWN, 0x50, true),
        0x7E => WinKeySpec::new(VK_UP, 0x48, true),
        _ => return None,
    };
    Some(spec)
}

// Numpad Enter carries LLKHF_EXTENDED=1 while main Return has 0; dedicated navigation/arrow/Delete
// keys carry LLKHF_EXTENDED=1 while NumLock-off numpad keys carry 0.
pub(crate) fn win_vk_to_canonical(vk: u16, extended: bool) -> Option<u16> {
    let key = match vk {
        VK_A => 0x00,
        VK_S => 0x01,
        VK_D => 0x02,
        VK_F => 0x03,
        VK_H => 0x04,
        VK_G => 0x05,
        VK_Z => 0x06,
        VK_X => 0x07,
        VK_C => 0x08,
        VK_V => 0x09,
        VK_B => 0x0B,
        VK_Q => 0x0C,
        VK_W => 0x0D,
        VK_E => 0x0E,
        VK_R => 0x0F,
        VK_Y => 0x10,
        VK_T => 0x11,
        VK_1 => 0x12,
        VK_2 => 0x13,
        VK_3 => 0x14,
        VK_4 => 0x15,
        VK_6 => 0x16,
        VK_5 => 0x17,
        VK_9 => 0x19,
        VK_7 => 0x1A,
        VK_8 => 0x1C,
        VK_0 => 0x1D,
        VK_O => 0x1F,
        VK_U => 0x20,
        VK_I => 0x22,
        VK_P => 0x23,
        VK_RETURN if !extended => 0x24,
        VK_L => 0x25,
        VK_J => 0x26,
        VK_K => 0x28,
        VK_N => 0x2D,
        VK_M => 0x2E,
        VK_TAB => 0x30,
        VK_SPACE => 0x31,
        VK_BACK => 0x33,
        VK_ESCAPE => 0x35,
        VK_RWIN => 0x36,
        VK_LWIN => 0x37,
        VK_LSHIFT => 0x38,
        VK_CAPITAL => 0x39,
        VK_LMENU => 0x3A,
        VK_LCONTROL => 0x3B,
        VK_RSHIFT => 0x3C,
        VK_RMENU => 0x3D,
        VK_RCONTROL => 0x3E,
        VK_F5 => 0x60,
        VK_F6 => 0x61,
        VK_F7 => 0x62,
        VK_F3 => 0x63,
        VK_F8 => 0x64,
        VK_F9 => 0x65,
        VK_F11 => 0x67,
        VK_F10 => 0x6D,
        VK_F12 => 0x6F,
        VK_F4 => 0x76,
        VK_F2 => 0x78,
        VK_F1 => 0x7A,
        VK_HOME if extended => 0x73,
        VK_PRIOR if extended => 0x74,
        VK_DELETE if extended => 0x75,
        VK_END if extended => 0x77,
        VK_NEXT if extended => 0x79,
        VK_LEFT if extended => 0x7B,
        VK_RIGHT if extended => 0x7C,
        VK_DOWN if extended => 0x7D,
        VK_UP if extended => 0x7E,
        _ => return None,
    };
    Some(key)
}

fn is_reserved_windows_chord(key: u16, modifiers: u8) -> Option<&'static str> {
    if key == KEY_FORWARD_DELETE
        && (modifiers & (MOD_CONTROL | MOD_OPTION)) == (MOD_CONTROL | MOD_OPTION)
    {
        return Some("Ctrl+Alt+Delete is a Windows system-reserved shortcut");
    }
    if key == KEY_L && modifiers == MOD_COMMAND {
        return Some("Win+L is a Windows system-reserved lock shortcut");
    }
    None
}

pub(crate) fn validate_windows_mvp_rules(compiled: &CompiledRuleSet) -> Result<(), String> {
    if !compiled.tap_hold_rules().is_empty() {
        return Err("Windows key mapping MVP does not support tapHoldRules yet".to_owned());
    }

    for rule in compiled.chord_rules() {
        if !rule.condition.is_unconditional() {
            return Err(
                "Windows key mapping MVP does not support frontmostApplicationIf/frontmostApplicationUnless app filters yet"
                    .to_owned(),
            );
        }
        if canonical_key_to_win(rule.from_key).is_none() {
            return Err(format!(
                "Windows key mapping does not support fromKey {}",
                rule.from_key
            ));
        }
        if canonical_key_to_win(rule.to_key).is_none() {
            return Err(format!(
                "Windows key mapping does not support toKey {}",
                rule.to_key
            ));
        }
        if let Some(reason) = is_reserved_windows_chord(rule.from_key, rule.from_modifiers) {
            return Err(format!("unsupported source chord: {reason}"));
        }
        if let Some(reason) = is_reserved_windows_chord(rule.to_key, rule.to_modifiers) {
            return Err(format!("unsupported target chord: {reason}"));
        }
    }

    for remap in compiled.modifier_remaps() {
        if !remap.condition.is_unconditional() {
            return Err(
                "Windows key mapping MVP does not support frontmostApplicationIf/frontmostApplicationUnless app filters yet"
                    .to_owned(),
            );
        }
        if canonical_key_to_win(remap.from_key).is_none() {
            return Err(format!(
                "Windows key mapping does not support modifierRemap fromKey {}",
                remap.from_key
            ));
        }
        if canonical_key_to_win(remap.to_key).is_none() {
            return Err(format!(
                "Windows key mapping does not support modifierRemap toKey {}",
                remap.to_key
            ));
        }
    }

    Ok(())
}

pub(crate) const fn is_own_synthetic_event(flags: u32, extra_info: usize) -> bool {
    (flags & LLKHF_INJECTED) != 0 && extra_info == SYNTHETIC_EVENT_EXTRA_INFO
}

pub(crate) const fn is_altgr_fake_lctrl(vk: u16, scan_code: u32) -> bool {
    vk == VK_LCONTROL && scan_code == ALTGR_FAKE_LCTRL_SCAN_CODE
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WinKeyOutput {
    pub(crate) spec: WinKeySpec,
    pub(crate) key_up: bool,
    pub(crate) tracked_canonical: Option<u16>,
}

impl WinKeyOutput {
    fn tracked_down(canonical: u16) -> Option<Self> {
        canonical_key_to_win(canonical).map(|spec| Self {
            spec,
            key_up: false,
            tracked_canonical: Some(canonical),
        })
    }

    fn tracked_up(canonical: u16) -> Option<Self> {
        canonical_key_to_win(canonical).map(|spec| Self {
            spec,
            key_up: true,
            tracked_canonical: Some(canonical),
        })
    }

    fn untracked_down(canonical: u16) -> Option<Self> {
        canonical_key_to_win(canonical).map(|spec| Self {
            spec,
            key_up: false,
            tracked_canonical: None,
        })
    }

    fn untracked_up(canonical: u16) -> Option<Self> {
        canonical_key_to_win(canonical).map(|spec| Self {
            spec,
            key_up: true,
            tracked_canonical: None,
        })
    }

    fn push_menu_mask(out: &mut Vec<Self>) {
        out.push(Self {
            spec: MENU_MASK_SPEC,
            key_up: false,
            tracked_canonical: None,
        });
        out.push(Self {
            spec: MENU_MASK_SPEC,
            key_up: true,
            tracked_canonical: None,
        });
    }

    fn to_input(self) -> INPUT {
        let mut flags = 0u32;
        if self.spec.extended {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        if self.key_up {
            flags |= KEYEVENTF_KEYUP;
        }
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: self.spec.vk,
                    wScan: self.spec.scan_code,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: SYNTHETIC_EVENT_EXTRA_INFO,
                },
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HookAction {
    pub(crate) suppress: bool,
    pub(crate) outputs: Vec<WinKeyOutput>,
}

impl HookAction {
    fn pass_through() -> Self {
        Self {
            suppress: false,
            outputs: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActiveKey {
    Chord {
        to_key: u16,
        target_sides: u8,
        seq: u64,
        override_modifiers: bool,
    },
    ModifierToKey {
        to_key: u16,
    },
    ModifierToModifier {
        target_side_idx: u8,
    },
}

#[derive(Clone, Copy)]
pub(crate) struct MapperState {
    physical_sides: u8,
    suppressed_physical_sides: u8,
    virtual_side_refcount: [u8; MOD_SIDE_COUNT],
    os_mod_down: u8,
    next_chord_seq: u64,
    active: [Option<ActiveKey>; KEY_COUNT],
    synthetic_held: [bool; KEY_COUNT],
}

impl Default for MapperState {
    fn default() -> Self {
        Self {
            physical_sides: 0,
            suppressed_physical_sides: 0,
            virtual_side_refcount: [0; MOD_SIDE_COUNT],
            os_mod_down: 0,
            next_chord_seq: 0,
            active: [None; KEY_COUNT],
            synthetic_held: [false; KEY_COUNT],
        }
    }
}

pub(crate) enum PreparedHookEvent {
    PassThrough,
    SuppressOnly,
    Emit {
        prev_state: Box<MapperState>,
        action: HookAction,
    },
}

pub(crate) struct WindowsKeyMapper {
    compiled: CompiledRuleSet,
    state: MapperState,
    // Synthetic keyups rejected by UIPI while entering an elevated/secure desktop;
    // flushed before re-syncing OS modifier state upon returning to a standard window.
    pending_release_keys: [bool; KEY_COUNT],
}

impl Default for WindowsKeyMapper {
    fn default() -> Self {
        Self {
            compiled: CompiledRuleSet::default(),
            state: MapperState::default(),
            pending_release_keys: [false; KEY_COUNT],
        }
    }
}

impl WindowsKeyMapper {
    pub(crate) fn new(compiled: CompiledRuleSet) -> Self {
        Self {
            compiled,
            state: MapperState::default(),
            pending_release_keys: [false; KEY_COUNT],
        }
    }

    pub(crate) fn record_undelivered_releases(&mut self, undelivered: &[WinKeyOutput]) {
        for ev in undelivered {
            if ev.key_up
                && let Some(canonical) = ev.tracked_canonical
            {
                let idx = usize::from(canonical);
                if idx < KEY_COUNT {
                    self.pending_release_keys[idx] = true;
                }
            }
        }
    }

    pub(crate) fn take_pending_releases(&mut self) -> Vec<WinKeyOutput> {
        let mut non_mod_ups = Vec::new();
        let mut mod_ups = Vec::new();
        for (key_idx, pending) in self.pending_release_keys.iter_mut().enumerate() {
            if !*pending {
                continue;
            }
            *pending = false;
            let key = key_idx as u16;
            if let Some(ev) = WinKeyOutput::tracked_up(key) {
                if is_modifier_key(key) {
                    mod_ups.push(ev);
                } else {
                    non_mod_ups.push(ev);
                }
            }
        }
        non_mod_ups.extend(mod_ups);
        non_mod_ups
    }

    pub(crate) fn install_rules_and_sync_physical<F>(
        &mut self,
        compiled: CompiledRuleSet,
        is_vk_down: F,
    ) where
        F: Fn(u16) -> bool,
    {
        self.compiled = compiled;
        self.sync_physical_sides_from_os(is_vk_down);
    }

    pub(crate) fn sync_physical_sides_from_os<F>(&mut self, is_vk_down: F)
    where
        F: Fn(u16) -> bool,
    {
        let mut held = 0u8;
        for (idx, &vk) in SIDE_TO_VK.iter().enumerate() {
            // Never mistake an uncompensated synthetic modifier release for a physical hold.
            if self.pending_release_keys[usize::from(SIDE_TO_KEY[idx])] {
                continue;
            }
            if is_vk_down(vk) {
                held |= 1u8 << idx;
            }
        }
        self.state.physical_sides = held;
        self.state.suppressed_physical_sides = 0;
        self.state.os_mod_down = held;
    }

    // Skips `skip_vk` so GetAsyncKeyState never races the transition currently
    // being delivered by WH_KEYBOARD_LL.
    pub(crate) fn reconcile_physical_sides<F>(&mut self, is_vk_down: F, skip_vk: Option<u16>)
    where
        F: Fn(u16) -> bool,
    {
        for (idx, &vk) in SIDE_TO_VK.iter().enumerate() {
            if skip_vk == Some(vk) {
                continue;
            }
            let bit = 1u8 << idx;
            let key_idx = usize::from(SIDE_TO_KEY[idx]);
            if (self.state.physical_sides & bit) != 0
                && (self.state.suppressed_physical_sides & bit) == 0
                && (self.state.os_mod_down & bit) != 0
                && !self.state.synthetic_held[key_idx]
                && !is_vk_down(vk)
            {
                self.state.physical_sides &= !bit;
                if self.state.virtual_side_refcount[idx] == 0 {
                    self.state.os_mod_down &= !bit;
                } else {
                    self.state.synthetic_held[key_idx] = true;
                }
            }
        }
    }

    fn active_virtual_sides(&self) -> u8 {
        let mut mask = 0u8;
        for (idx, &count) in self.state.virtual_side_refcount.iter().enumerate() {
            if count > 0 {
                mask |= 1u8 << idx;
            }
        }
        mask
    }

    fn phys_unsuppressed_sides(&self) -> u8 {
        self.state.physical_sides & !self.state.suppressed_physical_sides
    }

    fn non_chord_sides(&self) -> u8 {
        self.phys_unsuppressed_sides() | self.active_virtual_sides()
    }

    fn latest_active_chord_target_sides(&self) -> Option<u8> {
        let mut best: Option<(u64, u8)> = None;
        for slot in self.state.active.iter().flatten() {
            if let ActiveKey::Chord {
                target_sides,
                seq,
                override_modifiers: true,
                ..
            } = *slot
                && best.is_none_or(|(best_seq, _)| seq > best_seq)
            {
                best = Some((seq, target_sides));
            }
        }
        best.map(|(_, sides)| sides)
    }

    fn clear_chord_modifier_overrides(&mut self) {
        for slot in self.state.active.iter_mut().flatten() {
            if let ActiveKey::Chord {
                override_modifiers, ..
            } = slot
            {
                *override_modifiers = false;
            }
        }
    }

    fn desired_os_mod_down(&self) -> u8 {
        self.latest_active_chord_target_sides()
            .unwrap_or_else(|| self.non_chord_sides())
    }

    fn effective_generic_modifiers(&self) -> u8 {
        let combined = self.non_chord_sides();
        let mut generic = 0u8;
        for (idx, &generic_bit) in SIDE_TO_GENERIC_BIT.iter().enumerate() {
            if (combined & (1u8 << idx)) != 0 {
                generic |= generic_bit;
            }
        }
        generic
    }

    fn sync_os_modifiers(&mut self, outputs: &mut Vec<WinKeyOutput>) {
        let desired = self.desired_os_mod_down();
        let current = self.state.os_mod_down;
        let to_release = current & !desired;
        let to_press = desired & !current;
        let phys_unsuppressed = self.phys_unsuppressed_sides();
        let has_active_chord = self.latest_active_chord_target_sides().is_some();

        if (to_release & ALT_WIN_SIDE_MASK) != 0 {
            WinKeyOutput::push_menu_mask(outputs);
        }

        for side_idx in (0..MOD_SIDE_COUNT).rev() {
            let bit = 1u8 << side_idx;
            if (to_release & bit) != 0 {
                let canonical = SIDE_TO_KEY[side_idx];
                let ev = if self.state.synthetic_held[usize::from(canonical)] {
                    WinKeyOutput::tracked_up(canonical)
                } else {
                    WinKeyOutput::untracked_up(canonical)
                };
                if let Some(ev) = ev {
                    outputs.push(ev);
                }
                self.state.os_mod_down &= !bit;
            }
        }

        let mut restored_physical_alt_or_win = false;
        for (side_idx, &canonical) in SIDE_TO_KEY.iter().enumerate() {
            let bit = 1u8 << side_idx;
            if (to_press & bit) != 0 {
                let owned_by_engine = (phys_unsuppressed & bit) == 0 || has_active_chord;
                let ev = if owned_by_engine {
                    WinKeyOutput::tracked_down(canonical)
                } else {
                    if (bit & ALT_WIN_SIDE_MASK) != 0 {
                        restored_physical_alt_or_win = true;
                    }
                    WinKeyOutput::untracked_down(canonical)
                };
                if let Some(ev) = ev {
                    outputs.push(ev);
                }
                self.state.os_mod_down |= bit;
            }
        }

        if restored_physical_alt_or_win {
            WinKeyOutput::push_menu_mask(outputs);
        }

        // Hand ownership back to the user's physical modifier once no chord or
        // virtual remap holds it, so release_all() does not release physical keys.
        if !has_active_chord {
            for side_idx in 0..MOD_SIDE_COUNT {
                let bit = 1u8 << side_idx;
                if (self.state.os_mod_down & bit) != 0
                    && (phys_unsuppressed & bit) != 0
                    && self.state.virtual_side_refcount[side_idx] == 0
                {
                    self.state.synthetic_held[usize::from(SIDE_TO_KEY[side_idx])] = false;
                }
            }
        }
    }

    pub(crate) fn prepare_hook_event<F>(
        &mut self,
        vk: u16,
        extended: bool,
        key_up: bool,
        is_vk_down: F,
    ) -> PreparedHookEvent
    where
        F: Fn(u16) -> bool,
    {
        self.reconcile_physical_sides(is_vk_down, Some(vk));
        let prev_state = self.state;
        let action = self.handle_key_event(vk, extended, key_up);
        if action.outputs.is_empty() {
            if action.suppress {
                PreparedHookEvent::SuppressOnly
            } else {
                PreparedHookEvent::PassThrough
            }
        } else {
            PreparedHookEvent::Emit {
                prev_state: Box::new(prev_state),
                action,
            }
        }
    }

    // Rolls back state and refuses to suppress when SendInput returns 0 (UIPI drop);
    // partially delivered batches commit the delivered subset and flush release_all().
    pub(crate) fn finish_hook_event(
        &mut self,
        prev_state: MapperState,
        action: &HookAction,
        sent: usize,
    ) -> (bool, Vec<WinKeyOutput>) {
        if sent == 0 {
            self.state = prev_state;
            return (false, Vec::new());
        }
        let recovery = self.commit_send_result(&action.outputs, sent);
        (action.suppress, recovery)
    }

    pub(crate) fn handle_key_event(&mut self, vk: u16, extended: bool, key_up: bool) -> HookAction {
        let Some(key) = win_vk_to_canonical(vk, extended) else {
            return HookAction::pass_through();
        };
        if key_up {
            self.handle_key_up(key)
        } else {
            self.handle_key_down(key)
        }
    }

    fn handle_key_down(&mut self, key: u16) -> HookAction {
        let key_idx = usize::from(key);
        if key_idx >= KEY_COUNT {
            return HookAction::pass_through();
        }

        let phys_side_bit = side_mask_for_key(key);

        if let Some(existing) = self.state.active[key_idx] {
            if phys_side_bit != 0 {
                self.state.physical_sides |= phys_side_bit;
            }
            return match existing {
                ActiveKey::Chord { to_key, .. } | ActiveKey::ModifierToKey { to_key } => {
                    let mut outputs = Vec::with_capacity(1);
                    if let Some(ev) = WinKeyOutput::tracked_down(to_key) {
                        outputs.push(ev);
                    }
                    HookAction {
                        suppress: true,
                        outputs,
                    }
                }
                ActiveKey::ModifierToModifier { .. } => HookAction {
                    suppress: true,
                    outputs: Vec::new(),
                },
            };
        }

        if phys_side_bit != 0 {
            self.state.physical_sides |= phys_side_bit;
        }

        if let Some(remap) = self.compiled.lookup_modifier_remap(key, None).cloned() {
            self.state.suppressed_physical_sides |= phys_side_bit;
            let mut outputs = Vec::new();
            if let Some(target_side_idx) = side_index_for_key(remap.to_key) {
                self.state.virtual_side_refcount[target_side_idx] =
                    self.state.virtual_side_refcount[target_side_idx].saturating_add(1);
                self.state.active[key_idx] = Some(ActiveKey::ModifierToModifier {
                    target_side_idx: target_side_idx as u8,
                });
                self.sync_os_modifiers(&mut outputs);
                return HookAction {
                    suppress: true,
                    outputs,
                };
            }
            // Release any previously OS-held physical modifier (e.g. key repeat after
            // sync_physical_sides_from_os) before emitting the remapped target key.
            self.sync_os_modifiers(&mut outputs);
            if let Some(ev) = WinKeyOutput::tracked_down(remap.to_key) {
                outputs.push(ev);
            }
            self.state.active[key_idx] = Some(ActiveKey::ModifierToKey {
                to_key: remap.to_key,
            });
            return HookAction {
                suppress: true,
                outputs,
            };
        }

        if !is_modifier_key(key) {
            let effective_generic = self.effective_generic_modifiers();
            if let Some(rule) = self.compiled.lookup_chord(key, effective_generic, None) {
                let to_key = rule.to_key;
                let target_sides = default_sides_for_generic(rule.to_modifiers);
                self.state.next_chord_seq = self.state.next_chord_seq.saturating_add(1);
                self.state.active[key_idx] = Some(ActiveKey::Chord {
                    to_key,
                    target_sides,
                    seq: self.state.next_chord_seq,
                    override_modifiers: true,
                });

                let mut outputs = Vec::new();
                self.sync_os_modifiers(&mut outputs);
                if let Some(ev) = WinKeyOutput::tracked_down(to_key) {
                    outputs.push(ev);
                }
                return HookAction {
                    suppress: true,
                    outputs,
                };
            }

            if self.latest_active_chord_target_sides().is_some() {
                self.clear_chord_modifier_overrides();
                let mut outputs = Vec::new();
                self.sync_os_modifiers(&mut outputs);
                return HookAction {
                    suppress: false,
                    outputs,
                };
            }
        }

        if phys_side_bit != 0 {
            if (self.state.os_mod_down & phys_side_bit) != 0
                || self.latest_active_chord_target_sides().is_some()
            {
                return HookAction {
                    suppress: true,
                    outputs: Vec::new(),
                };
            }
            self.state.os_mod_down |= phys_side_bit;
        }

        HookAction::pass_through()
    }

    fn handle_key_up(&mut self, key: u16) -> HookAction {
        let key_idx = usize::from(key);
        if key_idx >= KEY_COUNT {
            return HookAction::pass_through();
        }

        let phys_side_bit = side_mask_for_key(key);
        if phys_side_bit != 0 {
            self.state.physical_sides &= !phys_side_bit;
        }

        let Some(entry) = self.state.active[key_idx].take() else {
            if phys_side_bit != 0 {
                let desired = self.desired_os_mod_down();
                if (desired & phys_side_bit) != 0 {
                    // Suppressing physical keyup transfers release responsibility to synthetic_held.
                    self.state.synthetic_held[key_idx] = true;
                    return HookAction {
                        suppress: true,
                        outputs: Vec::new(),
                    };
                }
                if (self.state.os_mod_down & phys_side_bit) == 0 {
                    return HookAction {
                        suppress: true,
                        outputs: Vec::new(),
                    };
                }
                self.state.os_mod_down &= !phys_side_bit;
                self.state.synthetic_held[key_idx] = false;
            }
            return HookAction::pass_through();
        };

        self.state.suppressed_physical_sides &= !phys_side_bit;

        let mut outputs = Vec::new();
        match entry {
            ActiveKey::Chord { to_key, .. } => {
                if let Some(ev) = WinKeyOutput::tracked_up(to_key) {
                    outputs.push(ev);
                }
                self.sync_os_modifiers(&mut outputs);
            }
            ActiveKey::ModifierToKey { to_key } => {
                if let Some(ev) = WinKeyOutput::tracked_up(to_key) {
                    outputs.push(ev);
                }
                self.sync_os_modifiers(&mut outputs);
            }
            ActiveKey::ModifierToModifier { target_side_idx } => {
                let idx = usize::from(target_side_idx);
                self.state.virtual_side_refcount[idx] =
                    self.state.virtual_side_refcount[idx].saturating_sub(1);
                self.sync_os_modifiers(&mut outputs);
            }
        }

        HookAction {
            suppress: true,
            outputs,
        }
    }

    pub(crate) fn commit_send_result(
        &mut self,
        outputs: &[WinKeyOutput],
        sent_count: usize,
    ) -> Vec<WinKeyOutput> {
        let applied = sent_count.min(outputs.len());
        for ev in &outputs[..applied] {
            if let Some(canonical) = ev.tracked_canonical {
                let idx = usize::from(canonical);
                if idx < KEY_COUNT {
                    self.state.synthetic_held[idx] = !ev.key_up;
                }
            }
        }
        if applied < outputs.len() {
            return self.release_all();
        }
        Vec::new()
    }

    pub(crate) fn release_all(&mut self) -> Vec<WinKeyOutput> {
        let mut non_mod_ups = Vec::new();
        let mut mod_ups = Vec::new();

        for (key_idx, held) in self.state.synthetic_held.iter_mut().enumerate() {
            if !*held {
                continue;
            }
            *held = false;
            let key = key_idx as u16;
            if let Some(ev) = WinKeyOutput::tracked_up(key) {
                if is_modifier_key(key) {
                    mod_ups.push(ev);
                } else {
                    non_mod_ups.push(ev);
                }
            }
        }

        self.state = MapperState::default();

        non_mod_ups.extend(mod_ups);
        non_mod_ups
    }

    #[cfg(test)]
    pub(crate) fn synthetic_held_keys(&self) -> Vec<u16> {
        self.state
            .synthetic_held
            .iter()
            .enumerate()
            .filter_map(|(idx, &held)| held.then_some(idx as u16))
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn physical_sides_mask(&self) -> u8 {
        self.state.physical_sides
    }

    #[cfg(test)]
    pub(crate) fn os_mod_down_mask(&self) -> u8 {
        self.state.os_mod_down
    }
}

fn is_vk_down_os(vk: u16) -> bool {
    // SAFETY: GetAsyncKeyState is a thread-safe kernel query; bit 15 indicates key down.
    unsafe { (GetAsyncKeyState(i32::from(vk)) as u16 & 0x8000) != 0 }
}

fn send_outputs(outputs: &[WinKeyOutput]) -> usize {
    if outputs.is_empty() {
        return 0;
    }
    let inputs: Vec<INPUT> = outputs
        .iter()
        .copied()
        .map(WinKeyOutput::to_input)
        .collect();
    // SAFETY: `inputs` is a contiguous slice of valid `INPUT` structs matching Win32 ABI size.
    let sent = unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            size_of::<INPUT>() as i32,
        )
    };
    sent as usize
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is a valid Win32 handle owned exclusively by this guard.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

fn query_token_integrity_rid(token: HANDLE) -> Option<u32> {
    let mut needed = 0u32;
    // SAFETY: Queries required buffer size for TokenIntegrityLevel without writing to null.
    unsafe {
        GetTokenInformation(token, TokenIntegrityLevel, ptr::null_mut(), 0, &mut needed);
    }
    if needed < size_of::<TOKEN_MANDATORY_LABEL>() as u32 || needed > 4096 {
        return None;
    }
    // Allocate usize-aligned storage so casting to &TOKEN_MANDATORY_LABEL is properly aligned.
    let word_count = (needed as usize).div_ceil(size_of::<usize>());
    let mut buf = vec![0usize; word_count];
    let mut returned = (buf.len() * size_of::<usize>()) as u32;
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenIntegrityLevel,
            buf.as_mut_ptr().cast(),
            returned,
            &mut returned,
        )
    };
    if ok == 0 || (returned as usize) < size_of::<TOKEN_MANDATORY_LABEL>() {
        return None;
    }
    // SAFETY: `buf` is usize-aligned and initialized by GetTokenInformation(TokenIntegrityLevel).
    let label = unsafe { &*(buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()) };
    if label.Label.Sid.is_null() {
        return None;
    }
    let count_ptr = unsafe { GetSidSubAuthorityCount(label.Label.Sid) };
    if count_ptr.is_null() {
        return None;
    }
    let count = unsafe { *count_ptr };
    if count == 0 {
        return None;
    }
    let rid_ptr = unsafe { GetSidSubAuthority(label.Label.Sid, u32::from(count - 1)) };
    if rid_ptr.is_null() {
        return None;
    }
    Some(unsafe { *rid_ptr })
}

fn query_current_process_integrity_rid() -> u32 {
    let mut token: HANDLE = ptr::null_mut();
    // SAFETY: Queries current process token with read-only TOKEN_QUERY access.
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
    if ok == 0 || token.is_null() {
        return SECURITY_MANDATORY_MEDIUM_RID;
    }
    let _guard = OwnedHandle(token);
    query_token_integrity_rid(token).unwrap_or(SECURITY_MANDATORY_MEDIUM_RID)
}

fn is_foreground_window_elevated(hwnd: HWND, self_integrity_rid: u32) -> bool {
    let mut pid = 0u32;
    if !hwnd.is_null() {
        // SAFETY: Writes owning PID for a valid HWND (or leaves 0 if destroyed).
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
        }
    }
    if pid == 0 {
        let live_hwnd = unsafe { GetForegroundWindow() };
        if !live_hwnd.is_null() {
            unsafe {
                GetWindowThreadProcessId(live_hwnd, &mut pid);
            }
        }
    }
    if pid == 0 {
        return false;
    }
    if pid == unsafe { GetCurrentProcessId() } {
        return false;
    }
    let proc_handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if proc_handle.is_null() {
        return unsafe { GetLastError() } == ERROR_ACCESS_DENIED;
    }
    let _proc_guard = OwnedHandle(proc_handle);

    let mut token: HANDLE = ptr::null_mut();
    let ok = unsafe { OpenProcessToken(proc_handle, TOKEN_QUERY, &mut token) };
    if ok == 0 || token.is_null() {
        return unsafe { GetLastError() } == ERROR_ACCESS_DENIED;
    }
    let _token_guard = OwnedHandle(token);

    match query_token_integrity_rid(token) {
        Some(fg_rid) => fg_rid > self_integrity_rid,
        None => false,
    }
}

enum WorkerCommand {
    UpdateRules {
        compiled: Box<CompiledRuleSet>,
        ack: SyncSender<()>,
    },
    Shutdown {
        ack: SyncSender<()>,
    },
}

struct HookThreadState {
    mapper: WindowsKeyMapper,
    rx: Receiver<WorkerCommand>,
    hook: HHOOK,
    fg_event_hook: HWINEVENTHOOK,
    desktop_event_hook: HWINEVENTHOOK,
    self_integrity_rid: u32,
    foreground_elevated: bool,
    should_exit: bool,
}

thread_local! {
    static HOOK_STATE: RefCell<Option<HookThreadState>> = const { RefCell::new(None) };
}

unsafe extern "system" fn low_level_keyboard_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // Never unwind across an extern "system" Win32 FFI boundary.
    match catch_unwind(AssertUnwindSafe(|| {
        low_level_keyboard_proc_inner(code, wparam, lparam)
    })) {
        Ok(result) => result,
        Err(_) => unsafe { CallNextHookEx(ptr::null_mut(), code, wparam, lparam) },
    }
}

fn low_level_keyboard_proc_inner(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code < 0 || lparam == 0 {
        return unsafe { CallNextHookEx(ptr::null_mut(), code, wparam, lparam) };
    }

    // SAFETY: When code >= 0 on WH_KEYBOARD_LL, lparam points to a valid KBDLLHOOKSTRUCT.
    let kb = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };

    // Must check before borrowing HOOK_STATE so re-entrant SendInput callbacks never panic or recurse.
    if is_own_synthetic_event(kb.flags, kb.dwExtraInfo) {
        return unsafe { CallNextHookEx(ptr::null_mut(), code, wparam, lparam) };
    }

    let vk = kb.vkCode as u16;
    if is_altgr_fake_lctrl(vk, kb.scanCode) {
        return unsafe { CallNextHookEx(ptr::null_mut(), code, wparam, lparam) };
    }

    let key_up = match wparam as u32 {
        WM_KEYDOWN | WM_SYSKEYDOWN => false,
        WM_KEYUP | WM_SYSKEYUP => true,
        _ => return unsafe { CallNextHookEx(ptr::null_mut(), code, wparam, lparam) },
    };
    let extended = (kb.flags & LLKHF_EXTENDED) != 0;

    // Drop the RefCell borrow before calling SendInput because Win32 may synchronously
    // re-enter LowLevelKeyboardProc on the same thread during injection.
    let prepared = HOOK_STATE.with(|cell| {
        let Ok(mut guard) = cell.try_borrow_mut() else {
            return PreparedHookEvent::PassThrough;
        };
        let Some(state) = guard.as_mut() else {
            return PreparedHookEvent::PassThrough;
        };
        if state.foreground_elevated {
            return PreparedHookEvent::PassThrough;
        }
        state
            .mapper
            .prepare_hook_event(vk, extended, key_up, is_vk_down_os)
    });

    match prepared {
        PreparedHookEvent::PassThrough => unsafe {
            CallNextHookEx(ptr::null_mut(), code, wparam, lparam)
        },
        PreparedHookEvent::SuppressOnly => 1,
        PreparedHookEvent::Emit { prev_state, action } => {
            let sent = send_outputs(&action.outputs);
            let (suppress, recovery) = HOOK_STATE.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return (false, Vec::new());
                };
                let Some(state) = guard.as_mut() else {
                    return (false, Vec::new());
                };
                state.mapper.finish_hook_event(*prev_state, &action, sent)
            });
            if !recovery.is_empty() {
                let _ = send_outputs(&recovery);
            }
            if suppress {
                1
            } else {
                unsafe { CallNextHookEx(ptr::null_mut(), code, wparam, lparam) }
            }
        }
    }
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _id_event_thread: u32,
    _event_time: u32,
) {
    // Never unwind across an extern "system" Win32 FFI boundary.
    let _ = catch_unwind(AssertUnwindSafe(|| {
        win_event_proc_inner(event, hwnd);
    }));
}

fn flush_releases_with_uipi_compensation(releases: &[WinKeyOutput]) {
    if releases.is_empty() {
        return;
    }
    let sent = send_outputs(releases);
    if sent < releases.len() {
        HOOK_STATE.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut()
                && let Some(state) = guard.as_mut()
            {
                state.mapper.record_undelivered_releases(&releases[sent..]);
            }
        });
    }
}

fn flush_pending_releases_before_resync() {
    let pending = HOOK_STATE.with(|cell| {
        cell.try_borrow_mut()
            .ok()
            .and_then(|mut guard| guard.as_mut().map(|s| s.mapper.take_pending_releases()))
            .unwrap_or_default()
    });
    flush_releases_with_uipi_compensation(&pending);
}

fn win_event_proc_inner(event: u32, hwnd: HWND) {
    match event {
        EVENT_SYSTEM_DESKTOPSWITCH => {
            let (releases, self_rid) = HOOK_STATE.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return (Vec::new(), SECURITY_MANDATORY_MEDIUM_RID);
                };
                let Some(state) = guard.as_mut() else {
                    return (Vec::new(), SECURITY_MANDATORY_MEDIUM_RID);
                };
                (state.mapper.release_all(), state.self_integrity_rid)
            });
            flush_releases_with_uipi_compensation(&releases);
            let fg_hwnd = unsafe { GetForegroundWindow() };
            let elevated = is_foreground_window_elevated(fg_hwnd, self_rid);
            if !elevated {
                flush_pending_releases_before_resync();
            }
            HOOK_STATE.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut()
                    && let Some(state) = guard.as_mut()
                {
                    state.foreground_elevated = elevated;
                    if !elevated {
                        state.mapper.sync_physical_sides_from_os(is_vk_down_os);
                    }
                }
            });
        }
        EVENT_SYSTEM_FOREGROUND => {
            let self_rid = HOOK_STATE.with(|cell| {
                cell.try_borrow()
                    .ok()
                    .and_then(|guard| guard.as_ref().map(|s| s.self_integrity_rid))
                    .unwrap_or(SECURITY_MANDATORY_MEDIUM_RID)
            });
            let next_elevated = is_foreground_window_elevated(hwnd, self_rid);

            let (releases, returned_to_normal) = HOOK_STATE.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return (Vec::new(), false);
                };
                let Some(state) = guard.as_mut() else {
                    return (Vec::new(), false);
                };
                let prev_elevated = state.foreground_elevated;
                state.foreground_elevated = next_elevated;
                if next_elevated {
                    (state.mapper.release_all(), false)
                } else {
                    (Vec::new(), prev_elevated)
                }
            });

            flush_releases_with_uipi_compensation(&releases);
            if returned_to_normal {
                flush_pending_releases_before_resync();
                HOOK_STATE.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut()
                        && let Some(state) = guard.as_mut()
                    {
                        state.mapper.sync_physical_sides_from_os(is_vk_down_os);
                    }
                });
            }
        }
        _ => {}
    }
}

fn drain_worker_commands() {
    loop {
        enum NextCmd {
            None,
            Update(Box<CompiledRuleSet>, Vec<WinKeyOutput>, SyncSender<()>),
            Shutdown(
                HHOOK,
                HWINEVENTHOOK,
                HWINEVENTHOOK,
                Vec<WinKeyOutput>,
                SyncSender<()>,
            ),
        }

        let next = HOOK_STATE.with(|cell| {
            let Ok(mut guard) = cell.try_borrow_mut() else {
                return NextCmd::None;
            };
            let Some(state) = guard.as_mut() else {
                return NextCmd::None;
            };
            match state.rx.try_recv() {
                Ok(WorkerCommand::UpdateRules { compiled, ack }) => {
                    let releases = state.mapper.release_all();
                    NextCmd::Update(compiled, releases, ack)
                }
                Ok(WorkerCommand::Shutdown { ack }) => {
                    let hook = state.hook;
                    let fg_hook = state.fg_event_hook;
                    let desktop_hook = state.desktop_event_hook;
                    state.hook = ptr::null_mut();
                    state.fg_event_hook = ptr::null_mut();
                    state.desktop_event_hook = ptr::null_mut();
                    state.should_exit = true;
                    let releases = state.mapper.release_all();
                    NextCmd::Shutdown(hook, fg_hook, desktop_hook, releases, ack)
                }
                Err(_) => NextCmd::None,
            }
        });

        match next {
            NextCmd::None => break,
            NextCmd::Update(compiled, releases, ack) => {
                // Flush synthetic keyups BEFORE polling GetAsyncKeyState so just-released
                // synthetic modifiers are never mistaken for physically held keys.
                flush_releases_with_uipi_compensation(&releases);
                flush_pending_releases_before_resync();
                HOOK_STATE.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut()
                        && let Some(state) = guard.as_mut()
                    {
                        state
                            .mapper
                            .install_rules_and_sync_physical(*compiled, is_vk_down_os);
                    }
                });
                let _ = ack.send(());
            }
            NextCmd::Shutdown(hook, fg_hook, desktop_hook, releases, ack) => {
                unhook_all(hook, fg_hook, desktop_hook);
                flush_releases_with_uipi_compensation(&releases);
                flush_pending_releases_before_resync();
                let _ = ack.send(());
                break;
            }
        }
    }
}

fn unhook_all(hook: HHOOK, fg_hook: HWINEVENTHOOK, desktop_hook: HWINEVENTHOOK) {
    // SAFETY: All hooks were installed on this exact thread.
    unsafe {
        if !fg_hook.is_null() {
            UnhookWinEvent(fg_hook);
        }
        if !desktop_hook.is_null() {
            UnhookWinEvent(desktop_hook);
        }
        if !hook.is_null() {
            UnhookWindowsHookEx(hook);
        }
    }
}

fn run_hook_thread(
    initial_rules: CompiledRuleSet,
    rx: Receiver<WorkerCommand>,
    ready_tx: SyncSender<Result<u32, String>>,
) {
    // Force message-queue creation before reporting thread_id so PostThreadMessageW cannot race.
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    unsafe {
        PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_NOREMOVE);
    }

    let thread_id = unsafe { GetCurrentThreadId() };
    let self_integrity_rid = query_current_process_integrity_rid();
    let initial_elevated =
        is_foreground_window_elevated(unsafe { GetForegroundWindow() }, self_integrity_rid);

    let mut mapper = WindowsKeyMapper::new(initial_rules);
    mapper.sync_physical_sides_from_os(is_vk_down_os);

    HOOK_STATE.with(|cell| {
        *cell.borrow_mut() = Some(HookThreadState {
            mapper,
            rx,
            hook: ptr::null_mut(),
            fg_event_hook: ptr::null_mut(),
            desktop_event_hook: ptr::null_mut(),
            self_integrity_rid,
            foreground_elevated: initial_elevated,
            should_exit: false,
        });
    });

    let hook = unsafe {
        SetWindowsHookExW(
            WH_KEYBOARD_LL,
            Some(low_level_keyboard_proc),
            ptr::null_mut(),
            0,
        )
    };
    if hook.is_null() {
        let win32_err = unsafe { GetLastError() };
        HOOK_STATE.with(|cell| {
            *cell.borrow_mut() = None;
        });
        let _ = ready_tx.send(Err(format!(
            "SetWindowsHookExW(WH_KEYBOARD_LL) failed (Win32 error {win32_err})"
        )));
        return;
    }

    let fg_event_hook = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            ptr::null_mut(),
            Some(win_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        )
    };
    let desktop_event_hook = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_DESKTOPSWITCH,
            EVENT_SYSTEM_DESKTOPSWITCH,
            ptr::null_mut(),
            Some(win_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        )
    };

    HOOK_STATE.with(|cell| {
        if let Some(state) = cell.borrow_mut().as_mut() {
            state.hook = hook;
            state.fg_event_hook = fg_event_hook;
            state.desktop_event_hook = desktop_event_hook;
        }
    });

    if ready_tx.send(Ok(thread_id)).is_err() {
        unhook_all(hook, fg_event_hook, desktop_event_hook);
        HOOK_STATE.with(|cell| {
            *cell.borrow_mut() = None;
        });
        return;
    }

    loop {
        let should_exit =
            HOOK_STATE.with(|cell| cell.borrow().as_ref().is_none_or(|state| state.should_exit));
        if should_exit {
            break;
        }

        let status = unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) };
        if status <= 0 {
            break;
        }
        if msg.message == WM_APP_COMMAND {
            drain_worker_commands();
            continue;
        }
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    let (remaining_hook, remaining_fg, remaining_desktop, remaining_releases) =
        HOOK_STATE.with(|cell| {
            let Some(mut state) = cell.borrow_mut().take() else {
                return (
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    Vec::new(),
                );
            };
            let h = state.hook;
            let fg = state.fg_event_hook;
            let dt = state.desktop_event_hook;
            state.hook = ptr::null_mut();
            state.fg_event_hook = ptr::null_mut();
            state.desktop_event_hook = ptr::null_mut();
            let releases = state.mapper.release_all();
            state.mapper.record_undelivered_releases(&releases);
            let all_releases = state.mapper.take_pending_releases();
            (h, fg, dt, all_releases)
        });
    unhook_all(remaining_hook, remaining_fg, remaining_desktop);
    if !remaining_releases.is_empty() {
        let _ = send_outputs(&remaining_releases);
    }
}

fn post_and_wait_ack<F>(post_msg: F, ack_rx: &Receiver<()>, timeout: Duration) -> Result<(), String>
where
    F: FnOnce() -> bool,
{
    if !post_msg() {
        return Err("PostThreadMessageW failed".to_owned());
    }
    match ack_rx.recv_timeout(timeout) {
        Ok(()) => Ok(()),
        Err(RecvTimeoutError::Timeout) => {
            Err("key mapping worker timed out acknowledging command".to_owned())
        }
        Err(RecvTimeoutError::Disconnected) => {
            Err("key mapping worker disconnected before acknowledging command".to_owned())
        }
    }
}

struct HookWorker {
    thread_id: u32,
    tx: Sender<WorkerCommand>,
    join: Option<JoinHandle<()>>,
}

impl HookWorker {
    fn start(compiled: CompiledRuleSet) -> Result<Self, String> {
        let (tx, rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let join = thread::Builder::new()
            .name("maka-win-key-mapping".to_owned())
            .spawn(move || run_hook_thread(compiled, rx, ready_tx))
            .map_err(|error| format!("failed to spawn key mapping thread: {error}"))?;

        match ready_rx.recv_timeout(WORKER_ACK_TIMEOUT) {
            Ok(Ok(thread_id)) => Ok(Self {
                thread_id,
                tx,
                join: Some(join),
            }),
            Ok(Err(error)) => {
                let _ = join.join();
                Err(error)
            }
            Err(RecvTimeoutError::Timeout) => {
                Err("key mapping hook thread timed out during initialization".to_owned())
            }
            Err(RecvTimeoutError::Disconnected) => {
                let _ = join.join();
                Err("key mapping hook thread exited before initialization".to_owned())
            }
        }
    }

    fn update_rules(&self, compiled: Box<CompiledRuleSet>) -> Result<(), String> {
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        self.tx
            .send(WorkerCommand::UpdateRules {
                compiled,
                ack: ack_tx,
            })
            .map_err(|_| "key mapping worker channel closed".to_owned())?;
        post_and_wait_ack(
            // SAFETY: `thread_id` belongs to the live worker holding the receiver.
            || unsafe { PostThreadMessageW(self.thread_id, WM_APP_COMMAND, 0, 0) != 0 },
            &ack_rx,
            WORKER_ACK_TIMEOUT,
        )
    }

    fn stop(&mut self) {
        if let Some(join) = self.join.take() {
            let (ack_tx, ack_rx) = mpsc::sync_channel(1);
            let sent = self
                .tx
                .send(WorkerCommand::Shutdown { ack: ack_tx })
                .is_ok();
            // If sending fails, the worker has already dropped its receiver and exited;
            // never post to a Win32 TID that the OS may already have recycled.
            if !sent {
                let _ = join.join();
                return;
            }
            let posted_cmd =
                unsafe { PostThreadMessageW(self.thread_id, WM_APP_COMMAND, 0, 0) != 0 };
            let posted_quit = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0) != 0 };

            let worker_acked = if posted_cmd || posted_quit {
                match ack_rx.recv_timeout(WORKER_ACK_TIMEOUT) {
                    Ok(()) | Err(RecvTimeoutError::Disconnected) => true,
                    Err(RecvTimeoutError::Timeout) => false,
                }
            } else {
                true
            };

            if worker_acked {
                let _ = join.join();
            }
        }
    }
}

impl Drop for HookWorker {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum StoppedStatus {
    Inactive,
    Unavailable(Option<String>),
}

struct ActiveController {
    worker: HookWorker,
    owner: String,
    lease_id: String,
    rule_count: usize,
}

enum ControllerState {
    Stopped(StoppedStatus),
    Active(ActiveController),
}

impl Default for ControllerState {
    fn default() -> Self {
        Self::Stopped(StoppedStatus::Inactive)
    }
}

impl ControllerState {
    fn stop(&mut self, status: StoppedStatus) {
        if let Self::Active(mut active) = std::mem::replace(self, Self::Stopped(status)) {
            active.worker.stop();
        }
    }

    fn publish(&self) -> PublishedState {
        match self {
            Self::Stopped(status) => PublishedState::Stopped(status.clone()),
            Self::Active(active) => PublishedState::Active {
                owner: active.owner.clone(),
                lease_id: active.lease_id.clone(),
                rule_count: active.rule_count,
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PublishedState {
    Stopped(StoppedStatus),
    Active {
        owner: String,
        lease_id: String,
        rule_count: usize,
    },
}

impl Default for PublishedState {
    fn default() -> Self {
        Self::Stopped(StoppedStatus::Inactive)
    }
}

impl PublishedState {
    fn visible_lease_for(&self, caller_owner: Option<&str>) -> Option<String> {
        let caller = caller_owner?;
        match self {
            Self::Active {
                owner, lease_id, ..
            } if owner == caller => Some(lease_id.clone()),
            _ => None,
        }
    }

    fn status_snapshot(&self, caller_owner: Option<&str>) -> StatusSnapshot {
        match self {
            Self::Active { rule_count, .. } => StatusSnapshot {
                supported: true,
                status: StatusCode::Active,
                rule_count: *rule_count,
                active_lease_id: self.visible_lease_for(caller_owner),
                error: None,
            },
            Self::Stopped(StoppedStatus::Inactive) => StatusSnapshot {
                supported: true,
                status: StatusCode::Inactive,
                rule_count: 0,
                active_lease_id: None,
                error: None,
            },
            Self::Stopped(StoppedStatus::Unavailable(error)) => StatusSnapshot {
                supported: true,
                status: StatusCode::Unavailable,
                rule_count: 0,
                active_lease_id: None,
                error: error.clone(),
            },
        }
    }

    fn invalid_rules_snapshot(&self, caller_owner: Option<&str>, error: String) -> StatusSnapshot {
        let rule_count = match self {
            Self::Active { rule_count, .. } => *rule_count,
            Self::Stopped(_) => 0,
        };
        StatusSnapshot {
            supported: true,
            status: StatusCode::InvalidRules,
            rule_count,
            active_lease_id: self.visible_lease_for(caller_owner),
            error: Some(error),
        }
    }
}

enum ControlCommand {
    Apply {
        owner: String,
        lease_id: String,
        compiled: Box<CompiledRuleSet>,
        call: HostCall,
    },
    Status {
        owner: Option<String>,
        call: HostCall,
    },
    InvalidRules {
        owner: Option<String>,
        error: String,
        call: HostCall,
    },
    Deactivate {
        owner: String,
        call: HostCall,
    },
    RevokeLease {
        lease_id: String,
    },
    ClearAll {
        ack: SyncSender<()>,
    },
}

static CONTROL_TX: OnceLock<Sender<ControlCommand>> = OnceLock::new();

fn ensure_control_actor() -> &'static Sender<ControlCommand> {
    CONTROL_TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        let _ = thread::Builder::new()
            .name("maka-win-km-control".to_owned())
            .spawn(move || run_control_actor(rx));
        tx
    })
}

fn run_control_actor(rx: Receiver<ControlCommand>) {
    let mut state = ControllerState::default();

    while let Ok(cmd) = rx.recv() {
        match cmd {
            ControlCommand::Apply {
                owner,
                lease_id,
                compiled,
                call,
            } => {
                if call.sender().is_closed() {
                    call.reject("the engine is closing");
                    continue;
                }
                if !verify_lease(&lease_id, &owner, PrivilegedCapability::KeyMapping) {
                    call.reject("active keyMapping lease is required");
                    continue;
                }

                let next_count = compiled.len();
                let applied = match &mut state {
                    ControllerState::Active(active) => match active.worker.update_rules(compiled) {
                        Ok(()) => {
                            active.owner = owner.clone();
                            active.lease_id = lease_id.clone();
                            active.rule_count = next_count;
                            Ok(())
                        }
                        Err(error) => {
                            state.stop(StoppedStatus::Unavailable(Some(error)));
                            Err(())
                        }
                    },
                    ControllerState::Stopped(_) => match HookWorker::start(*compiled) {
                        Ok(worker) => {
                            state = ControllerState::Active(ActiveController {
                                worker,
                                owner: owner.clone(),
                                lease_id: lease_id.clone(),
                                rule_count: next_count,
                            });
                            Ok(())
                        }
                        Err(error) => {
                            state.stop(StoppedStatus::Unavailable(Some(error)));
                            Err(())
                        }
                    },
                };

                match applied {
                    Ok(()) => {
                        if !verify_lease(&lease_id, &owner, PrivilegedCapability::KeyMapping) {
                            state.stop(StoppedStatus::Inactive);
                            call.reject("active keyMapping lease is required");
                        } else {
                            let snapshot = state.publish().status_snapshot(Some(&owner));
                            resolve_snapshot(call, snapshot);
                        }
                    }
                    Err(()) => {
                        let snapshot = state.publish().status_snapshot(Some(&owner));
                        revoke_lease_by_id(&lease_id, RevokeReason::Unavailable);
                        resolve_snapshot(call, snapshot);
                    }
                }
            }
            ControlCommand::Status { owner, call } => {
                let snapshot = state.publish().status_snapshot(owner.as_deref());
                resolve_snapshot(call, snapshot);
            }
            ControlCommand::InvalidRules { owner, error, call } => {
                let snapshot = state
                    .publish()
                    .invalid_rules_snapshot(owner.as_deref(), error);
                resolve_snapshot(call, snapshot);
            }
            ControlCommand::Deactivate { owner, call } => {
                if let ControllerState::Active(active) = &state
                    && active.owner == owner
                {
                    state.stop(StoppedStatus::Inactive);
                }
                let snapshot = state.publish().status_snapshot(Some(&owner));
                resolve_snapshot(call, snapshot);
            }
            ControlCommand::RevokeLease { lease_id } => {
                if let ControllerState::Active(active) = &state
                    && active.lease_id == lease_id
                {
                    state.stop(StoppedStatus::Inactive);
                }
            }
            ControlCommand::ClearAll { ack } => {
                state.stop(StoppedStatus::Inactive);
                let _ = ack.send(());
            }
        }
    }
}

fn resolve_snapshot(call: HostCall, snapshot: StatusSnapshot) {
    call.resolve(serde_json::to_value(snapshot).unwrap_or(JsonValue::Null));
}

pub(crate) fn apply_async(
    owner: String,
    lease_id: String,
    compiled: CompiledRuleSet,
    call: HostCall,
) {
    if call.sender().is_closed() {
        call.reject("the engine is closing");
        return;
    }
    if let Err(err) = ensure_control_actor().send(ControlCommand::Apply {
        owner,
        lease_id,
        compiled: Box::new(compiled),
        call,
    }) {
        err.0
            .reject_if_call("key mapping control thread is unavailable");
    }
}

pub(crate) fn invalid_rules_async(owner: String, error: String, call: HostCall) {
    if let Some(tx) = CONTROL_TX.get() {
        if let Err(err) = tx.send(ControlCommand::InvalidRules {
            owner: Some(owner),
            error,
            call,
        }) {
            err.0
                .reject_if_call("key mapping control thread is unavailable");
        }
    } else {
        let snapshot = PublishedState::default().invalid_rules_snapshot(Some(&owner), error);
        resolve_snapshot(call, snapshot);
    }
}

pub(crate) fn status_async(owner: String, call: HostCall) {
    if let Some(tx) = CONTROL_TX.get() {
        if let Err(err) = tx.send(ControlCommand::Status {
            owner: Some(owner),
            call,
        }) {
            err.0
                .reject_if_call("key mapping control thread is unavailable");
        }
    } else {
        let snapshot = PublishedState::default().status_snapshot(Some(&owner));
        resolve_snapshot(call, snapshot);
    }
}

pub(crate) fn deactivate_async(owner: String, call: HostCall) {
    if let Some(tx) = CONTROL_TX.get() {
        if let Err(err) = tx.send(ControlCommand::Deactivate { owner, call }) {
            err.0
                .reject_if_call("key mapping control thread is unavailable");
        }
    } else {
        let snapshot = PublishedState::default().status_snapshot(Some(&owner));
        resolve_snapshot(call, snapshot);
    }
}

pub(crate) fn revoke_lease(lease_id: String) {
    if let Some(tx) = CONTROL_TX.get() {
        let _ = tx.send(ControlCommand::RevokeLease { lease_id });
    }
}

pub(crate) fn clear_all() {
    if let Some(tx) = CONTROL_TX.get() {
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        if tx.send(ControlCommand::ClearAll { ack: ack_tx }).is_ok() {
            // Drain with a bounded wait so shutdown/reload unhooks and flushes keyups
            // before exiting, without risking an unbounded hang.
            let _ = ack_rx.recv_timeout(WORKER_ACK_TIMEOUT);
        }
    }
}

impl ControlCommand {
    fn reject_if_call(self, reason: &str) {
        match self {
            Self::Apply { call, .. }
            | Self::Status { call, .. }
            | Self::InvalidRules { call, .. }
            | Self::Deactivate { call, .. } => call.reject(reason),
            Self::RevokeLease { .. } | Self::ClearAll { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::key_mapping::{
        KEY_CAPS_LOCK, KEY_LEFT_CONTROL, KeyAction, KeyMappingRule, MOD_COMMAND, MOD_CONTROL,
        MOD_OPTION, MOD_SHIFT, ModifierRemapRule, TapHoldRule, is_supported_key,
        state_machine::{SIDE_LEFT_CONTROL, SIDE_LEFT_SHIFT},
    };
    use std::collections::HashSet;

    const KEY_A: u16 = 0x00;
    const KEY_C: u16 = 0x08;
    const KEY_V: u16 = 0x09;
    const KEY_J: u16 = 0x26;
    const KEY_ESCAPE: u16 = 0x35;
    const KEY_DOWN: u16 = 0x7D;
    const KEY_F1: u16 = 0x7A;
    const KEY_F2: u16 = 0x78;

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

    fn dispatch_with<P, S>(
        mapper: &mut WindowsKeyMapper,
        vk: u16,
        extended: bool,
        key_up: bool,
        is_vk_down: P,
        mut send: S,
    ) -> bool
    where
        P: Fn(u16) -> bool,
        S: FnMut(&[WinKeyOutput]) -> usize,
    {
        match mapper.prepare_hook_event(vk, extended, key_up, is_vk_down) {
            PreparedHookEvent::PassThrough => false,
            PreparedHookEvent::SuppressOnly => true,
            PreparedHookEvent::Emit { prev_state, action } => {
                let sent = send(&action.outputs);
                let (suppress, recovery) = mapper.finish_hook_event(*prev_state, &action, sent);
                if !recovery.is_empty() {
                    let _ = send(&recovery);
                }
                suppress
            }
        }
    }

    #[test]
    fn keycode_mapping_is_complete_bijection_and_disambiguates_numpad() {
        let mut seen_vks = HashSet::new();
        let mut supported_count = 0usize;

        for canonical in 0u16..=0xFF {
            let mapped = canonical_key_to_win(canonical);
            if is_supported_key(canonical) {
                supported_count += 1;
                let spec = mapped.unwrap_or_else(|| {
                    panic!("supported canonical key 0x{canonical:02X} missing Windows mapping")
                });
                assert!(
                    seen_vks.insert(spec.vk),
                    "duplicate Windows VK 0x{:02X} for canonical key 0x{canonical:02X}",
                    spec.vk
                );
                assert_eq!(
                    win_vk_to_canonical(spec.vk, spec.extended),
                    Some(canonical),
                    "round-trip failed for canonical 0x{canonical:02X} -> vk 0x{:02X} (ext={})",
                    spec.vk,
                    spec.extended
                );
            } else {
                assert!(
                    mapped.is_none(),
                    "unsupported canonical key 0x{canonical:02X} must not map to Windows VK"
                );
            }
        }

        assert_eq!(supported_count, 71);

        assert_eq!(win_vk_to_canonical(VK_RETURN, false), Some(0x24));
        assert_eq!(win_vk_to_canonical(VK_RETURN, true), None);

        for vk in [
            VK_HOME, VK_END, VK_PRIOR, VK_NEXT, VK_DELETE, VK_LEFT, VK_RIGHT, VK_UP, VK_DOWN,
        ] {
            assert!(win_vk_to_canonical(vk, true).is_some());
            assert_eq!(win_vk_to_canonical(vk, false), None);
        }

        assert_eq!(canonical_key_to_win(0x48), None);
        assert_eq!(canonical_key_to_win(0x5A), None);
        assert_eq!(win_vk_to_canonical(VK_MENU_MASK, false), None);
    }

    #[test]
    fn windows_mvp_validator_rejects_app_filters_tap_hold_and_reserved_shortcuts() {
        let ok_rules = CompiledRuleSet::compile_v2(
            vec![chord(KEY_J, MOD_OPTION, KEY_DOWN, 0)],
            vec![remap(KEY_CAPS_LOCK, KEY_ESCAPE)],
            Vec::new(),
        )
        .unwrap();
        assert!(validate_windows_mvp_rules(&ok_rules).is_ok());

        let mut chord_if = chord(KEY_J, MOD_OPTION, KEY_DOWN, 0);
        chord_if.frontmost_application_if = vec!["com.example.app".to_owned()];
        let compiled_if = CompiledRuleSet::compile(vec![chord_if]).unwrap();
        assert!(
            validate_windows_mvp_rules(&compiled_if)
                .unwrap_err()
                .contains("app filters")
        );

        let mut chord_unless = chord(KEY_J, MOD_OPTION, KEY_DOWN, 0);
        chord_unless.frontmost_application_unless = vec!["com.example.app".to_owned()];
        let compiled_unless = CompiledRuleSet::compile(vec![chord_unless]).unwrap();
        assert!(
            validate_windows_mvp_rules(&compiled_unless)
                .unwrap_err()
                .contains("app filters")
        );

        let mut remap_if = remap(KEY_CAPS_LOCK, KEY_ESCAPE);
        remap_if.frontmost_application_if = vec!["com.example.app".to_owned()];
        let compiled_remap_if =
            CompiledRuleSet::compile_v2(Vec::new(), vec![remap_if], Vec::new()).unwrap();
        assert!(
            validate_windows_mvp_rules(&compiled_remap_if)
                .unwrap_err()
                .contains("app filters")
        );

        let compiled_th = CompiledRuleSet::compile_v2(
            Vec::new(),
            Vec::new(),
            vec![TapHoldRule {
                from_key: KEY_CAPS_LOCK,
                to_if_alone: Some(KeyAction {
                    key: KEY_ESCAPE,
                    modifiers: 0,
                }),
                to_while_held: Some(MOD_CONTROL),
                to_while_held_keys: None,
                alone_timeout_ms: None,
                frontmost_application_if: Vec::new(),
                frontmost_application_unless: Vec::new(),
            }],
        )
        .unwrap();
        assert!(
            validate_windows_mvp_rules(&compiled_th)
                .unwrap_err()
                .contains("tapHoldRules")
        );

        let cad_src = CompiledRuleSet::compile(vec![chord(
            KEY_FORWARD_DELETE,
            MOD_CONTROL | MOD_OPTION,
            KEY_ESCAPE,
            0,
        )])
        .unwrap();
        assert!(
            validate_windows_mvp_rules(&cad_src)
                .unwrap_err()
                .contains("Ctrl+Alt+Delete")
        );

        let cad_dst = CompiledRuleSet::compile(vec![chord(
            KEY_F1,
            0,
            KEY_FORWARD_DELETE,
            MOD_CONTROL | MOD_OPTION,
        )])
        .unwrap();
        assert!(
            validate_windows_mvp_rules(&cad_dst)
                .unwrap_err()
                .contains("Ctrl+Alt+Delete")
        );

        let win_l =
            CompiledRuleSet::compile(vec![chord(KEY_L, MOD_COMMAND, KEY_ESCAPE, 0)]).unwrap();
        assert!(
            validate_windows_mvp_rules(&win_l)
                .unwrap_err()
                .contains("Win+L")
        );

        let allowed_win_l_variants = CompiledRuleSet::compile(vec![
            chord(KEY_L, MOD_COMMAND | MOD_SHIFT, KEY_ESCAPE, 0),
            chord(KEY_L, MOD_COMMAND | MOD_CONTROL, KEY_ESCAPE, 0),
            chord(KEY_L, MOD_COMMAND | MOD_OPTION, KEY_ESCAPE, 0),
        ])
        .unwrap();
        assert!(validate_windows_mvp_rules(&allowed_win_l_variants).is_ok());
    }

    #[test]
    fn synthetic_flag_and_altgr_fake_lctrl_filters_work_precisely() {
        assert!(is_own_synthetic_event(
            LLKHF_INJECTED,
            SYNTHETIC_EVENT_EXTRA_INFO
        ));
        assert!(is_own_synthetic_event(
            LLKHF_INJECTED | LLKHF_EXTENDED,
            SYNTHETIC_EVENT_EXTRA_INFO
        ));
        assert!(!is_own_synthetic_event(0, SYNTHETIC_EVENT_EXTRA_INFO));
        assert!(!is_own_synthetic_event(LLKHF_INJECTED, 0));
        assert!(!is_own_synthetic_event(
            LLKHF_INJECTED,
            SYNTHETIC_EVENT_EXTRA_INFO ^ 1
        ));

        assert!(is_altgr_fake_lctrl(VK_LCONTROL, 0x21D));
        assert!(!is_altgr_fake_lctrl(VK_LCONTROL, 0x1D));
        assert!(!is_altgr_fake_lctrl(VK_RCONTROL, 0x21D));
        assert!(!is_altgr_fake_lctrl(VK_RMENU, 0x21D));
    }

    #[test]
    fn lost_modifier_keyup_after_win_l_lock_is_reconciled_before_matching() {
        let compiled =
            CompiledRuleSet::compile(vec![chord(KEY_J, MOD_COMMAND, KEY_DOWN, 0)]).unwrap();
        let mut mapper = WindowsKeyMapper::new(compiled);

        let mut os_down = HashSet::new();
        os_down.insert(VK_LWIN);
        let mut emitted = Vec::new();

        let suppress = dispatch_with(
            &mut mapper,
            VK_LWIN,
            true,
            false,
            |vk| os_down.contains(&vk),
            |outs| {
                emitted.extend_from_slice(outs);
                outs.len()
            },
        );
        assert!(!suppress);
        assert_eq!(mapper.physical_sides_mask(), SIDE_LEFT_COMMAND);

        os_down.clear();

        let suppress_j = dispatch_with(
            &mut mapper,
            VK_J,
            false,
            false,
            |vk| os_down.contains(&vk),
            |outs| {
                emitted.extend_from_slice(outs);
                outs.len()
            },
        );
        assert!(!suppress_j);
        assert!(emitted.is_empty());
        assert_eq!(mapper.physical_sides_mask(), 0);
        assert_eq!(mapper.os_mod_down_mask(), 0);
    }

    #[test]
    fn reconcile_preserves_os_mod_down_and_transfers_ownership_when_virtual_ref_active() {
        let compiled = CompiledRuleSet::compile_v2(
            Vec::new(),
            vec![remap(KEY_CAPS_LOCK, KEY_LEFT_CONTROL)],
            Vec::new(),
        )
        .unwrap();
        let mut mapper = WindowsKeyMapper::new(compiled);

        assert!(!mapper.handle_key_event(VK_LCONTROL, false, false).suppress);
        let caps_down = mapper.handle_key_event(VK_CAPITAL, false, false);
        assert!(caps_down.suppress);
        assert!(caps_down.outputs.is_empty());

        // Physical LeftControl keyup lost while CapsLock->LeftControl is still held.
        mapper.reconcile_physical_sides(|_| false, Some(VK_A));
        assert_eq!(mapper.physical_sides_mask(), 0);
        assert_eq!(mapper.os_mod_down_mask(), SIDE_LEFT_CONTROL);
        assert_eq!(mapper.synthetic_held_keys(), vec![KEY_LEFT_CONTROL]);

        let caps_up = mapper.handle_key_event(VK_CAPITAL, false, true);
        assert_eq!(caps_up.outputs.len(), 1);
        assert_eq!(caps_up.outputs[0].spec.vk, VK_LCONTROL);
        assert!(caps_up.outputs[0].key_up);
        assert!(
            mapper
                .commit_send_result(&caps_up.outputs, caps_up.outputs.len())
                .is_empty()
        );
        assert_eq!(mapper.os_mod_down_mask(), 0);
        assert!(mapper.synthetic_held_keys().is_empty());
    }

    #[test]
    fn release_all_and_hot_swap_clear_stale_physical_sides_and_resync_real_os_state() {
        let rules1 = CompiledRuleSet::compile_v2(
            vec![chord(KEY_J, MOD_OPTION, KEY_DOWN, 0)],
            vec![remap(KEY_LEFT_CONTROL, KEY_ESCAPE)],
            Vec::new(),
        )
        .unwrap();
        let mut mapper = WindowsKeyMapper::new(rules1);

        let _ = mapper.handle_key_event(VK_LSHIFT, false, false);
        let ctrl_down = mapper.handle_key_event(VK_LCONTROL, false, false);
        assert!(ctrl_down.suppress);
        assert!(
            mapper
                .commit_send_result(&ctrl_down.outputs, ctrl_down.outputs.len())
                .is_empty()
        );
        assert_eq!(mapper.synthetic_held_keys(), vec![KEY_ESCAPE]);

        let releases = mapper.release_all();
        assert_eq!(releases.len(), 1);
        assert_eq!(releases[0].spec.vk, VK_ESCAPE);
        assert!(releases[0].key_up);
        assert_eq!(mapper.physical_sides_mask(), 0);
        assert_eq!(mapper.os_mod_down_mask(), 0);
        assert!(mapper.synthetic_held_keys().is_empty());

        let rules2 = CompiledRuleSet::compile(vec![chord(KEY_A, 1, KEY_C, 0)]).unwrap();
        mapper.install_rules_and_sync_physical(rules2, |vk| vk == VK_LSHIFT);
        assert_eq!(mapper.physical_sides_mask(), SIDE_LEFT_SHIFT);
        assert_eq!(mapper.os_mod_down_mask(), SIDE_LEFT_SHIFT);
    }

    #[test]
    fn rollover_chords_never_leak_or_prematurely_release_modifiers() {
        let compiled = CompiledRuleSet::compile(vec![
            chord(KEY_F1, 0, KEY_C, MOD_CONTROL),
            chord(KEY_F2, 0, KEY_V, MOD_OPTION),
            chord(KEY_A, 0, KEY_V, MOD_CONTROL),
        ])
        .unwrap();
        let mut mapper = WindowsKeyMapper::new(compiled);

        let f1_down = mapper.handle_key_event(VK_F1, false, false);
        assert!(
            mapper
                .commit_send_result(&f1_down.outputs, f1_down.outputs.len())
                .is_empty()
        );
        assert_eq!(mapper.os_mod_down_mask(), SIDE_LEFT_CONTROL);

        let f2_down = mapper.handle_key_event(VK_F2, false, false);
        assert!(
            f2_down
                .outputs
                .iter()
                .any(|o| o.spec.vk == VK_LCONTROL && o.key_up),
            "expected Ctrl up before Alt+V, got {:?}",
            f2_down.outputs
        );
        assert!(
            f2_down
                .outputs
                .iter()
                .any(|o| o.spec.vk == VK_LMENU && !o.key_up)
        );
        assert_eq!(f2_down.outputs.last().unwrap().spec.vk, VK_V);
        assert!(
            mapper
                .commit_send_result(&f2_down.outputs, f2_down.outputs.len())
                .is_empty()
        );
        assert_eq!(mapper.os_mod_down_mask(), SIDE_LEFT_OPTION);

        let f1_up = mapper.handle_key_event(VK_F1, false, true);
        assert_eq!(f1_up.outputs.len(), 1);
        assert_eq!(f1_up.outputs[0].spec.vk, VK_C);
        assert!(f1_up.outputs[0].key_up);
        assert!(
            mapper
                .commit_send_result(&f1_up.outputs, f1_up.outputs.len())
                .is_empty()
        );
        assert_eq!(mapper.os_mod_down_mask(), SIDE_LEFT_OPTION);

        let f2_up = mapper.handle_key_event(VK_F2, false, true);
        assert!(f2_up.outputs.iter().any(|o| o.spec.vk == VK_V && o.key_up));
        assert!(
            f2_up
                .outputs
                .iter()
                .any(|o| o.spec.vk == VK_LMENU && o.key_up)
        );
        assert!(
            mapper
                .commit_send_result(&f2_up.outputs, f2_up.outputs.len())
                .is_empty()
        );
        assert_eq!(mapper.os_mod_down_mask(), 0);
        assert!(mapper.synthetic_held_keys().is_empty());

        let f1_down2 = mapper.handle_key_event(VK_F1, false, false);
        assert!(
            mapper
                .commit_send_result(&f1_down2.outputs, f1_down2.outputs.len())
                .is_empty()
        );
        let a_down = mapper.handle_key_event(VK_A, false, false);
        assert_eq!(a_down.outputs.len(), 1);
        assert_eq!(a_down.outputs[0].spec.vk, VK_V);
        assert!(
            mapper
                .commit_send_result(&a_down.outputs, a_down.outputs.len())
                .is_empty()
        );

        let f1_up2 = mapper.handle_key_event(VK_F1, false, true);
        assert_eq!(f1_up2.outputs.len(), 1);
        assert_eq!(f1_up2.outputs[0].spec.vk, VK_C);
        assert!(
            mapper
                .commit_send_result(&f1_up2.outputs, f1_up2.outputs.len())
                .is_empty()
        );
        assert_eq!(mapper.os_mod_down_mask(), SIDE_LEFT_CONTROL);

        let a_up = mapper.handle_key_event(VK_A, false, true);
        assert_eq!(a_up.outputs.len(), 2);
        assert_eq!(a_up.outputs[0].spec.vk, VK_V);
        assert!(a_up.outputs[0].key_up);
        assert_eq!(a_up.outputs[1].spec.vk, VK_LCONTROL);
        assert!(a_up.outputs[1].key_up);
        assert!(
            mapper
                .commit_send_result(&a_up.outputs, a_up.outputs.len())
                .is_empty()
        );
        assert!(mapper.synthetic_held_keys().is_empty());
        assert_eq!(mapper.os_mod_down_mask(), 0);
    }

    #[test]
    fn physical_and_virtual_same_side_modifier_interleaving_never_sticks_or_drops() {
        let compiled = CompiledRuleSet::compile_v2(
            vec![chord(KEY_J, MOD_CONTROL, KEY_DOWN, 0)],
            vec![remap(KEY_CAPS_LOCK, KEY_LEFT_CONTROL)],
            Vec::new(),
        )
        .unwrap();
        let mut mapper = WindowsKeyMapper::new(compiled);

        let p_down = mapper.handle_key_event(VK_LCONTROL, false, false);
        assert!(!p_down.suppress);
        assert_eq!(mapper.os_mod_down_mask(), SIDE_LEFT_CONTROL);

        let caps_down = mapper.handle_key_event(VK_CAPITAL, false, false);
        assert!(caps_down.suppress);
        assert!(caps_down.outputs.is_empty());

        let p_up = mapper.handle_key_event(VK_LCONTROL, false, true);
        assert!(p_up.suppress);
        assert!(p_up.outputs.is_empty());
        assert_eq!(mapper.os_mod_down_mask(), SIDE_LEFT_CONTROL);
        assert_eq!(mapper.synthetic_held_keys(), vec![KEY_LEFT_CONTROL]);

        let caps_up = mapper.handle_key_event(VK_CAPITAL, false, true);
        assert!(caps_up.suppress);
        assert_eq!(caps_up.outputs.len(), 1);
        assert_eq!(caps_up.outputs[0].spec.vk, VK_LCONTROL);
        assert!(caps_up.outputs[0].key_up);
        assert!(
            mapper
                .commit_send_result(&caps_up.outputs, caps_up.outputs.len())
                .is_empty()
        );
        assert_eq!(mapper.os_mod_down_mask(), 0);
        assert!(mapper.synthetic_held_keys().is_empty());

        assert!(!mapper.handle_key_event(VK_LCONTROL, false, false).suppress);
        let j_down = mapper.handle_key_event(VK_J, false, false);
        assert!(j_down.suppress);
        assert!(
            mapper
                .commit_send_result(&j_down.outputs, j_down.outputs.len())
                .is_empty()
        );
        assert_eq!(mapper.os_mod_down_mask(), 0);

        let tap_down = mapper.handle_key_event(VK_CAPITAL, false, false);
        assert!(tap_down.suppress);
        assert!(tap_down.outputs.is_empty());
        let tap_up = mapper.handle_key_event(VK_CAPITAL, false, true);
        assert!(tap_up.suppress);
        assert!(tap_up.outputs.is_empty());

        let p_up2 = mapper.handle_key_event(VK_LCONTROL, false, true);
        assert!(p_up2.suppress);
        assert!(p_up2.outputs.is_empty());
        let j_up = mapper.handle_key_event(VK_J, false, true);
        assert_eq!(j_up.outputs.len(), 1);
        assert_eq!(j_up.outputs[0].spec.vk, VK_DOWN);
        assert!(j_up.outputs[0].key_up);
        assert!(
            mapper
                .commit_send_result(&j_up.outputs, j_up.outputs.len())
                .is_empty()
        );
        assert_eq!(mapper.os_mod_down_mask(), 0);
        assert!(mapper.synthetic_held_keys().is_empty());
    }

    #[test]
    fn uipi_zero_send_rolls_back_and_never_swallows_user_key() {
        let compiled =
            CompiledRuleSet::compile(vec![chord(KEY_F1, 0, KEY_C, MOD_CONTROL)]).unwrap();
        let mut mapper = WindowsKeyMapper::new(compiled);

        let suppressed = dispatch_with(&mut mapper, VK_F1, false, false, |_| false, |_| 0);
        assert!(!suppressed);
        assert!(mapper.synthetic_held_keys().is_empty());
        assert_eq!(mapper.os_mod_down_mask(), 0);

        let suppressed_up = dispatch_with(&mut mapper, VK_F1, false, true, |_| false, |_| 0);
        assert!(!suppressed_up);

        let mut recovery_events = Vec::new();
        let mut call_idx = 0usize;
        let suppressed_partial = dispatch_with(
            &mut mapper,
            VK_F1,
            false,
            false,
            |_| false,
            |outs| {
                call_idx += 1;
                if call_idx == 1 {
                    1
                } else {
                    recovery_events.extend_from_slice(outs);
                    outs.len()
                }
            },
        );
        assert!(suppressed_partial);
        assert_eq!(recovery_events.len(), 1);
        assert_eq!(recovery_events[0].spec.vk, VK_LCONTROL);
        assert!(recovery_events[0].key_up);
        assert!(mapper.synthetic_held_keys().is_empty());
    }

    #[test]
    fn post_and_wait_ack_fails_fast_on_post_error_and_timeout() {
        let (_tx, rx) = mpsc::channel::<()>();
        let err_post = post_and_wait_ack(|| false, &rx, Duration::from_millis(50)).unwrap_err();
        assert!(err_post.contains("PostThreadMessageW"));

        let err_timeout = post_and_wait_ack(|| true, &rx, Duration::from_millis(20)).unwrap_err();
        assert!(err_timeout.contains("timed out"));

        let (tx_ok, rx_ok) = mpsc::channel::<()>();
        tx_ok.send(()).unwrap();
        assert!(post_and_wait_ack(|| true, &rx_ok, Duration::from_millis(50)).is_ok());
    }

    #[test]
    fn published_state_enforces_owner_visibility_and_invalid_rules_snapshot() {
        let stopped = PublishedState::Stopped(StoppedStatus::Inactive);
        let snap = stopped.status_snapshot(Some("owner-a"));
        assert!(snap.supported);
        assert_eq!(snap.status, StatusCode::Inactive);
        assert_eq!(snap.rule_count, 0);
        assert_eq!(snap.active_lease_id, None);

        let active = PublishedState::Active {
            owner: "owner-a".to_owned(),
            lease_id: "lease-1".to_owned(),
            rule_count: 2,
        };
        let own = active.status_snapshot(Some("owner-a"));
        assert_eq!(own.status, StatusCode::Active);
        assert_eq!(own.rule_count, 2);
        assert_eq!(own.active_lease_id.as_deref(), Some("lease-1"));

        let other = active.status_snapshot(Some("owner-b"));
        assert_eq!(other.status, StatusCode::Active);
        assert_eq!(other.rule_count, 2);
        assert_eq!(other.active_lease_id, None);

        let invalid = active.invalid_rules_snapshot(Some("owner-a"), "bad rule".to_owned());
        assert_eq!(invalid.status, StatusCode::InvalidRules);
        assert_eq!(invalid.rule_count, 2);
        assert_eq!(invalid.active_lease_id.as_deref(), Some("lease-1"));
        assert_eq!(invalid.error.as_deref(), Some("bad rule"));

        let unavailable = PublishedState::Stopped(StoppedStatus::Unavailable(Some(
            "SetWindowsHookExW(WH_KEYBOARD_LL) failed (Win32 error 5)".to_owned(),
        )));
        let unavail_snap = unavailable.status_snapshot(Some("owner-a"));
        assert_eq!(unavail_snap.status, StatusCode::Unavailable);
        assert_eq!(
            unavail_snap.error.as_deref(),
            Some("SetWindowsHookExW(WH_KEYBOARD_LL) failed (Win32 error 5)")
        );
    }

    #[test]
    fn unmapped_normal_key_rollover_during_active_chord_restores_non_chord_modifiers() {
        // Case A: F1 -> Ctrl+C held, rollover presses unmapped A -> must release synthetic LCtrl before passing A through.
        let compiled_a =
            CompiledRuleSet::compile(vec![chord(KEY_F1, 0, KEY_C, MOD_CONTROL)]).unwrap();
        let mut mapper_a = WindowsKeyMapper::new(compiled_a);

        let f1_down = mapper_a.handle_key_event(VK_F1, false, false);
        assert!(f1_down.suppress);
        assert!(
            mapper_a
                .commit_send_result(&f1_down.outputs, f1_down.outputs.len())
                .is_empty()
        );
        assert_eq!(mapper_a.os_mod_down_mask(), SIDE_LEFT_CONTROL);

        let a_down = mapper_a.handle_key_event(VK_A, false, false);
        assert!(!a_down.suppress);
        assert_eq!(a_down.outputs.len(), 1);
        assert_eq!(a_down.outputs[0].spec.vk, VK_LCONTROL);
        assert!(a_down.outputs[0].key_up);
        assert!(
            mapper_a
                .commit_send_result(&a_down.outputs, a_down.outputs.len())
                .is_empty()
        );
        assert_eq!(mapper_a.os_mod_down_mask(), 0);
        assert_eq!(mapper_a.synthetic_held_keys(), vec![KEY_C]);

        let f1_up = mapper_a.handle_key_event(VK_F1, false, true);
        assert!(f1_up.suppress);
        assert_eq!(f1_up.outputs.len(), 1);
        assert_eq!(f1_up.outputs[0].spec.vk, VK_C);
        assert!(f1_up.outputs[0].key_up);
        assert!(
            mapper_a
                .commit_send_result(&f1_up.outputs, f1_up.outputs.len())
                .is_empty()
        );
        assert!(mapper_a.synthetic_held_keys().is_empty());

        // Case B: Ctrl+J -> Down held (physical LCtrl temporarily released), rollover presses unmapped C ->
        // must restore physical LCtrl before passing C through so the app receives Ctrl+C, not bare c.
        let compiled_b =
            CompiledRuleSet::compile(vec![chord(KEY_J, MOD_CONTROL, KEY_DOWN, 0)]).unwrap();
        let mut mapper_b = WindowsKeyMapper::new(compiled_b);

        assert!(
            !mapper_b
                .handle_key_event(VK_LCONTROL, false, false)
                .suppress
        );
        let j_down = mapper_b.handle_key_event(VK_J, false, false);
        assert!(j_down.suppress);
        assert!(
            mapper_b
                .commit_send_result(&j_down.outputs, j_down.outputs.len())
                .is_empty()
        );
        assert_eq!(mapper_b.os_mod_down_mask(), 0);

        let c_down = mapper_b.handle_key_event(VK_C, false, false);
        assert!(!c_down.suppress);
        assert_eq!(c_down.outputs.len(), 1);
        assert_eq!(c_down.outputs[0].spec.vk, VK_LCONTROL);
        assert!(!c_down.outputs[0].key_up);
        assert_eq!(c_down.outputs[0].tracked_canonical, None);
        assert!(
            mapper_b
                .commit_send_result(&c_down.outputs, c_down.outputs.len())
                .is_empty()
        );
        assert_eq!(mapper_b.os_mod_down_mask(), SIDE_LEFT_CONTROL);

        let j_up = mapper_b.handle_key_event(VK_J, false, true);
        assert!(j_up.suppress);
        assert_eq!(j_up.outputs.len(), 1);
        assert_eq!(j_up.outputs[0].spec.vk, VK_DOWN);
        assert!(j_up.outputs[0].key_up);
        assert!(
            mapper_b
                .commit_send_result(&j_up.outputs, j_up.outputs.len())
                .is_empty()
        );
        assert_eq!(mapper_b.os_mod_down_mask(), SIDE_LEFT_CONTROL);
        assert!(mapper_b.synthetic_held_keys().is_empty());
    }

    #[test]
    fn modifier_to_key_repeat_after_os_sync_releases_os_modifier_without_sticking() {
        let compiled = CompiledRuleSet::compile_v2(
            Vec::new(),
            vec![remap(KEY_LEFT_CONTROL, KEY_ESCAPE)],
            Vec::new(),
        )
        .unwrap();
        let mut mapper = WindowsKeyMapper::new(compiled);

        // Simulate returning from an elevated window / hot-swap while physical LCtrl is already held.
        mapper.sync_physical_sides_from_os(|vk| vk == VK_LCONTROL);
        assert_eq!(mapper.physical_sides_mask(), SIDE_LEFT_CONTROL);
        assert_eq!(mapper.os_mod_down_mask(), SIDE_LEFT_CONTROL);

        // Repeat WM_KEYDOWN for LeftControl enters ModifierToKey: must release OS LCtrl before Escape down.
        let repeat_down = mapper.handle_key_event(VK_LCONTROL, false, false);
        assert!(repeat_down.suppress);
        assert_eq!(repeat_down.outputs.len(), 2);
        assert_eq!(repeat_down.outputs[0].spec.vk, VK_LCONTROL);
        assert!(repeat_down.outputs[0].key_up);
        assert_eq!(repeat_down.outputs[1].spec.vk, VK_ESCAPE);
        assert!(!repeat_down.outputs[1].key_up);
        assert!(
            mapper
                .commit_send_result(&repeat_down.outputs, repeat_down.outputs.len())
                .is_empty()
        );
        assert_eq!(mapper.os_mod_down_mask(), 0);
        assert_eq!(mapper.synthetic_held_keys(), vec![KEY_ESCAPE]);

        let up = mapper.handle_key_event(VK_LCONTROL, false, true);
        assert!(up.suppress);
        assert_eq!(up.outputs.len(), 1);
        assert_eq!(up.outputs[0].spec.vk, VK_ESCAPE);
        assert!(up.outputs[0].key_up);
        assert!(
            mapper
                .commit_send_result(&up.outputs, up.outputs.len())
                .is_empty()
        );
        assert_eq!(mapper.physical_sides_mask(), 0);
        assert_eq!(mapper.os_mod_down_mask(), 0);
        assert!(mapper.synthetic_held_keys().is_empty());
    }

    #[test]
    fn uipi_blocked_release_all_is_compensated_before_resync_on_return() {
        let compiled =
            CompiledRuleSet::compile(vec![chord(KEY_F1, 0, KEY_C, MOD_CONTROL)]).unwrap();
        let mut mapper = WindowsKeyMapper::new(compiled);

        let f1_down = mapper.handle_key_event(VK_F1, false, false);
        assert!(
            mapper
                .commit_send_result(&f1_down.outputs, f1_down.outputs.len())
                .is_empty()
        );
        assert_eq!(mapper.synthetic_held_keys(), vec![KEY_C, KEY_LEFT_CONTROL]);

        // Switching to an elevated foreground window calls release_all(), but UIPI rejects SendInput (sent = 0).
        let releases = mapper.release_all();
        assert_eq!(releases.len(), 2);
        mapper.record_undelivered_releases(&releases);

        // While LCtrl is still pending release, sync_physical_sides_from_os must NOT mistake it for a physical hold.
        mapper.sync_physical_sides_from_os(|vk| vk == VK_LCONTROL || vk == VK_LSHIFT);
        assert_eq!(mapper.physical_sides_mask(), SIDE_LEFT_SHIFT);
        assert_eq!(mapper.os_mod_down_mask(), SIDE_LEFT_SHIFT);

        // Returning to a standard desktop flushes pending releases first, then re-syncs physical modifiers.
        let compensated = mapper.take_pending_releases();
        assert_eq!(compensated.len(), 2);
        assert_eq!(compensated[0].spec.vk, VK_C);
        assert!(compensated[0].key_up);
        assert_eq!(compensated[1].spec.vk, VK_LCONTROL);
        assert!(compensated[1].key_up);

        mapper.sync_physical_sides_from_os(|vk| vk == VK_LSHIFT);
        assert_eq!(mapper.physical_sides_mask(), SIDE_LEFT_SHIFT);
        assert_eq!(mapper.os_mod_down_mask(), SIDE_LEFT_SHIFT);
        assert!(mapper.take_pending_releases().is_empty());
    }
}
