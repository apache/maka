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

//! Key names and chords such as `cmd+shift+n`.

use objc2_core_graphics::CGEventFlags;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chord {
    pub code: u16,
    pub flags: CGEventFlags,
    /// The character the key stands for, sent along so that a keyboard layout other than US
    /// does not change its meaning.
    pub character: Option<char>,
}

/// The US key code of a character and whether it needs shift.
pub fn key_code(c: char) -> Option<(u16, bool)> {
    const PLAIN: &str = "asdfhgzxcv\u{0}bqweryt123465=97-80]ou[ip\u{0}lj'k;\\,/nm.\u{0} `";
    const SHIFTED: &str = "ASDFHGZXCV\u{0}BQWERYT!@#$^%+(&_*)}OU{IP\u{0}LJ\"K:|<?NM>\u{0}\u{0}~";
    if c == '\u{0}' {
        return None;
    }
    let find = |table: &str| {
        table
            .chars()
            .position(|other| other == c)
            .map(|code| code as u16)
    };
    find(PLAIN)
        .map(|code| (code, false))
        .or_else(|| find(SHIFTED).map(|code| (code, true)))
}

fn named(key: &str) -> Option<u16> {
    Some(match key {
        "return" | "enter" => 36,
        "tab" => 48,
        "space" => 49,
        "delete" | "backspace" => 51,
        "escape" | "esc" => 53,
        "forwarddelete" | "del" => 117,
        "home" => 115,
        "end" => 119,
        "pageup" => 116,
        "pagedown" => 121,
        "left" => 123,
        "right" => 124,
        "down" => 125,
        "up" => 126,
        "f1" => 122,
        "f2" => 120,
        "f3" => 99,
        "f4" => 118,
        "f5" => 96,
        "f6" => 97,
        "f7" => 98,
        "f8" => 100,
        "f9" => 101,
        "f10" => 109,
        "f11" => 103,
        "f12" => 111,
        _ => return None,
    })
}

pub fn parse(chord: &str) -> Option<Chord> {
    let chord = chord.trim().to_lowercase();
    // `cmd++` means cmd and the plus key.
    let (modifiers, key) = match chord.strip_suffix("++") {
        Some(modifiers) => (modifiers, "+"),
        None if chord == "+" => ("", "+"),
        None => chord.rsplit_once('+').unwrap_or(("", &chord)),
    };
    let mut flags = CGEventFlags::empty();
    for modifier in modifiers.split('+').filter(|part| !part.is_empty()) {
        flags |= match modifier.trim() {
            "cmd" | "command" | "meta" | "super" | "⌘" => CGEventFlags::MaskCommand,
            "shift" | "⇧" => CGEventFlags::MaskShift,
            "alt" | "opt" | "option" | "⌥" => CGEventFlags::MaskAlternate,
            "ctrl" | "control" | "⌃" => CGEventFlags::MaskControl,
            "fn" => CGEventFlags::MaskSecondaryFn,
            _ => return None,
        };
    }
    let key = key.trim();
    if let Some(code) = named(&key.replace(['_', '-', ' '], "")).filter(|_| key.chars().count() > 1)
    {
        return Some(Chord {
            code,
            flags,
            character: None,
        });
    }
    let mut chars = key.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return None;
    };
    let (code, shift) = key_code(c)?;
    if shift {
        flags |= CGEventFlags::MaskShift;
    }
    Some(Chord {
        code,
        flags,
        character: Some(c),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_chords() {
        let cmd = CGEventFlags::MaskCommand;
        let shift = CGEventFlags::MaskShift;
        let cases = [
            ("cmd+n", 45, cmd, Some('n')),
            ("Cmd+Shift+Z", 6, cmd | shift, Some('z')),
            ("return", 36, CGEventFlags::empty(), None),
            ("ctrl+left", 123, CGEventFlags::MaskControl, None),
            ("page_down", 121, CGEventFlags::empty(), None),
            ("cmd++", 24, cmd | shift, Some('+')),
            ("cmd+-", 27, cmd, Some('-')),
            ("7", 26, CGEventFlags::empty(), Some('7')),
            ("f5", 96, CGEventFlags::empty(), None),
        ];
        for (text, code, flags, character) in cases {
            assert_eq!(
                parse(text),
                Some(Chord {
                    code,
                    flags,
                    character
                }),
                "{text}"
            );
        }
        assert_eq!(parse("hyper+n"), None);
        assert_eq!(parse("cmd+nope"), None);
    }

    #[test]
    fn key_codes_match_the_us_layout() {
        for (c, code) in [
            ('a', 0),
            ('b', 11),
            ('q', 12),
            ('1', 18),
            ('=', 24),
            ('o', 31),
            ('l', 37),
            ('k', 40),
            ('n', 45),
            ('m', 46),
            (' ', 49),
            ('`', 50),
        ] {
            assert_eq!(key_code(c), Some((code, false)), "{c}");
        }
        assert_eq!(key_code('+'), Some((24, true)));
        assert_eq!(key_code('你'), None);
    }
}
