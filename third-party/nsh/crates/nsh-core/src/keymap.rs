//! App-level keyboard shortcuts (`nsh/keymap`): keystrokes parsed from
//! their text (`"mod+k"`, `"ctrl+shift+p"`, `"escape"`, `"f5"`) and the
//! table of a surface's bindings.
//!
//! The main thread never waits for JS: JS sends the whole table to the
//! platform ([`crate::Prop::Keymap`] on the root, mounted as
//! [`crate::MountItem::Keymap`]), the platform matches each key against it
//! on the spot ([`Keymap::find`]) and consumes the keys it binds, then
//! tells JS which binding matched ([`crate::EventKind::KeyCommand`]).
//!
//! Keys are named by the character they type on the US layout without
//! Shift (`"/"`, `"["`, `"1"`); Shift is a modifier (`"shift+/"` is `?`).
//! Platforms match a key by the character it types without modifiers, and
//! on a layout that types no ASCII there (Cyrillic, Greek, ...) by the US
//! layout's character of the same key, as menus do, so shortcuts work on
//! any layout.

use std::{fmt, sync::Arc};

use crate::platform::Os;

/// The modifiers of a keystroke.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Modifiers {
    /// Control.
    pub ctrl: bool,
    /// Option on Apple platforms, Alt elsewhere.
    pub alt: bool,
    /// Shift.
    pub shift: bool,
    /// Command on Apple platforms; the Super (Windows) key elsewhere.
    pub cmd: bool,
    /// AltGr (the DOM's `getModifierState("AltGraph")`): the key's
    /// character came from the layout's AltGr level, so Control and Alt are
    /// held to type text rather than for a shortcut. Only key events set
    /// it; shortcuts never name or match it.
    pub alt_graph: bool,
}

impl Modifiers {
    /// Whether a key pressed with these modifiers is a shortcut rather
    /// than the keyboard navigating or typing: Command (Super), Control or
    /// Alt (Option) is held, and the key does not type from the layout's
    /// AltGr level. Such a key does not report
    /// [`crate::platform::InputModality::Keyboard`], so a shortcut (Copy, a
    /// command palette's binding) leaves `focus-visible:` as the last
    /// pointer or key decided, as CSS's `:focus-visible` does in
    /// browsers. Shift alone is navigation (Shift+Tab, a selection's
    /// Shift+arrows).
    pub fn holds_shortcut(&self) -> bool {
        (self.cmd || self.ctrl || self.alt) && !self.alt_graph
    }
}

/// A key, by what it is on the US layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    /// A key typing a printable ASCII character without Shift: a lower
    /// case letter, a digit, punctuation, or `' '` (space).
    Char(char),
    /// Return / Enter (the keypad's too).
    Enter,
    /// Escape.
    Escape,
    /// Tab.
    Tab,
    /// Backspace (the Mac's Delete).
    Backspace,
    /// Forward delete.
    Delete,
    /// Insert (Help on Apple keyboards).
    Insert,
    /// Up arrow.
    Up,
    /// Down arrow.
    Down,
    /// Left arrow.
    Left,
    /// Right arrow.
    Right,
    /// Home.
    Home,
    /// End.
    End,
    /// Page Up.
    PageUp,
    /// Page Down.
    PageDown,
    /// A function key, F1 to F24.
    F(u8),
}

/// The US layout's punctuation keys' Windows virtual-key codes
/// (`VK_OEM_*`).
const OEM_KEYS: &[(u16, char)] = &[
    (0xBA, ';'),
    (0xBB, '='),
    (0xBC, ','),
    (0xBD, '-'),
    (0xBE, '.'),
    (0xBF, '/'),
    (0xC0, '`'),
    (0xDB, '['),
    (0xDC, '\\'),
    (0xDD, ']'),
    (0xDE, '\''),
];

impl Key {
    /// The key of Windows virtual-key code `vk` (`VK_*`, which the Windows
    /// and GPUI backends get); punctuation by the US layout's keys.
    pub fn from_virtual_key(vk: u16) -> Option<Key> {
        Some(match vk {
            0x08 => Key::Backspace,
            0x09 => Key::Tab,
            0x0D => Key::Enter,
            0x1B => Key::Escape,
            0x20 => Key::Char(' '),
            0x21 => Key::PageUp,
            0x22 => Key::PageDown,
            0x23 => Key::End,
            0x24 => Key::Home,
            0x25 => Key::Left,
            0x26 => Key::Up,
            0x27 => Key::Right,
            0x28 => Key::Down,
            0x2D => Key::Insert,
            0x2E => Key::Delete,
            // `0`-`9`, `A`-`Z`.
            0x30..=0x39 => Key::Char(char::from(vk as u8)),
            0x41..=0x5A => Key::Char(char::from(vk as u8).to_ascii_lowercase()),
            // The keypad's digits.
            0x60..=0x69 => Key::Char(char::from(b'0' + (vk - 0x60) as u8)),
            // The keypad's operators and decimal point.
            0x6A => Key::Char('*'),
            0x6B => Key::Char('+'),
            0x6D => Key::Char('-'),
            0x6E => Key::Char('.'),
            0x6F => Key::Char('/'),
            // F1 to F24.
            0x70..=0x87 => Key::F((vk - 0x6F) as u8),
            _ => {
                return OEM_KEYS
                    .iter()
                    .find(|(k, _)| *k == vk)
                    .map(|&(_, c)| Key::Char(c));
            }
        })
    }

    /// The Windows virtual-key code of this key (the main keyboard's, not
    /// the keypad's): what a key event for it carries.
    pub fn virtual_key(self) -> Option<u16> {
        Some(match self {
            Key::Backspace => 0x08,
            Key::Tab => 0x09,
            Key::Enter => 0x0D,
            Key::Escape => 0x1B,
            Key::Char(' ') => 0x20,
            Key::PageUp => 0x21,
            Key::PageDown => 0x22,
            Key::End => 0x23,
            Key::Home => 0x24,
            Key::Left => 0x25,
            Key::Up => 0x26,
            Key::Right => 0x27,
            Key::Down => 0x28,
            Key::Insert => 0x2D,
            Key::Delete => 0x2E,
            Key::Char(c @ '0'..='9') => c as u16,
            Key::Char(c @ 'a'..='z') => c.to_ascii_uppercase() as u16,
            Key::F(n @ 1..=24) => 0x6F + u16::from(n),
            Key::Char(c) => return OEM_KEYS.iter().find(|(_, k)| *k == c).map(|&(vk, _)| vk),
            Key::F(_) => return None,
        })
    }

    /// The key of USB HID keyboard usage `usage` (usage page 7, which
    /// UIKit's `UIKey.keyCode` is): the key's place on the US layout,
    /// whatever layout types on it; the keypad's digits, operators and
    /// Enter too.
    pub fn from_hid_usage(usage: u16) -> Option<Key> {
        Some(match usage {
            4..=29 => Key::Char(char::from(b'a' + (usage - 4) as u8)),
            30..=38 => Key::Char(char::from(b'1' + (usage - 30) as u8)),
            39 => Key::Char('0'),
            40 | 88 => Key::Enter,
            41 => Key::Escape,
            42 => Key::Backspace,
            43 => Key::Tab,
            44 => Key::Char(' '),
            58..=69 => Key::F((usage - 57) as u8),
            73 => Key::Insert,
            74 => Key::Home,
            75 => Key::PageUp,
            76 => Key::Delete,
            77 => Key::End,
            78 => Key::PageDown,
            79 => Key::Right,
            80 => Key::Left,
            81 => Key::Down,
            82 => Key::Up,
            // The keypad's operators.
            84 => Key::Char('/'),
            85 => Key::Char('*'),
            86 => Key::Char('-'),
            87 => Key::Char('+'),
            89..=97 => Key::Char(char::from(b'1' + (usage - 89) as u8)),
            98 => Key::Char('0'),
            // The keypad's decimal point.
            99 => Key::Char('.'),
            104..=115 => Key::F((usage - 91) as u8),
            _ => {
                return HID_KEYS
                    .iter()
                    .find(|(u, _)| *u == usage)
                    .map(|&(_, c)| Key::Char(c));
            }
        })
    }

    /// The USB HID keyboard usage of this key (the main keyboard's, not
    /// the keypad's): what a hardware keyboard sends for it.
    pub fn hid_usage(self) -> Option<u16> {
        Some(match self {
            Key::Char(c @ 'a'..='z') => 4 + u16::from(c as u8 - b'a'),
            Key::Char(c @ '1'..='9') => 30 + u16::from(c as u8 - b'1'),
            Key::Char('0') => 39,
            Key::Enter => 40,
            Key::Escape => 41,
            Key::Backspace => 42,
            Key::Tab => 43,
            Key::Char(' ') => 44,
            Key::F(n @ 1..=12) => 57 + u16::from(n),
            Key::F(n @ 13..=24) => 91 + u16::from(n),
            Key::Insert => 73,
            Key::Home => 74,
            Key::PageUp => 75,
            Key::Delete => 76,
            Key::End => 77,
            Key::PageDown => 78,
            Key::Right => 79,
            Key::Left => 80,
            Key::Down => 81,
            Key::Up => 82,
            Key::Char(c) => return HID_KEYS.iter().find(|(_, k)| *k == c).map(|&(u, _)| u),
            Key::F(_) => return None,
        })
    }

    /// The key of Android key code `code` (`KeyEvent.KEYCODE_*`); the
    /// keypad's digits, operators and Enter, and the D-pad's center
    /// (Enter), too.
    pub fn from_android_keycode(code: i32) -> Option<Key> {
        Some(match code {
            7..=16 => Key::Char(char::from(b'0' + (code - 7) as u8)),
            29..=54 => Key::Char(char::from(b'a' + (code - 29) as u8)),
            19 => Key::Up,
            20 => Key::Down,
            21 => Key::Left,
            22 => Key::Right,
            61 => Key::Tab,
            62 => Key::Char(' '),
            23 | 66 | 160 => Key::Enter,
            67 => Key::Backspace,
            92 => Key::PageUp,
            93 => Key::PageDown,
            111 => Key::Escape,
            112 => Key::Delete,
            122 => Key::Home,
            123 => Key::End,
            124 => Key::Insert,
            131..=142 => Key::F((code - 130) as u8),
            144..=153 => Key::Char(char::from(b'0' + (code - 144) as u8)),
            // The keypad's operators and decimal point.
            154 => Key::Char('/'),
            155 => Key::Char('*'),
            156 => Key::Char('-'),
            157 => Key::Char('+'),
            158 => Key::Char('.'),
            _ => {
                return ANDROID_KEYS
                    .iter()
                    .find(|(k, _)| *k == code)
                    .map(|&(_, c)| Key::Char(c));
            }
        })
    }

    /// The Android key code of this key (`KeyEvent.KEYCODE_*`, the main
    /// keyboard's): what a key event for it carries.
    pub fn android_keycode(self) -> Option<i32> {
        Some(match self {
            Key::Char(c @ '0'..='9') => 7 + i32::from(c as u8 - b'0'),
            Key::Char(c @ 'a'..='z') => 29 + i32::from(c as u8 - b'a'),
            Key::Up => 19,
            Key::Down => 20,
            Key::Left => 21,
            Key::Right => 22,
            Key::Tab => 61,
            Key::Char(' ') => 62,
            Key::Enter => 66,
            Key::Backspace => 67,
            Key::PageUp => 92,
            Key::PageDown => 93,
            Key::Escape => 111,
            Key::Delete => 112,
            Key::Home => 122,
            Key::End => 123,
            Key::Insert => 124,
            Key::F(n @ 1..=12) => 130 + i32::from(n),
            Key::Char(c) => return ANDROID_KEYS.iter().find(|(_, k)| *k == c).map(|&(k, _)| k),
            Key::F(_) => return None,
        })
    }
}

/// The US layout's punctuation keys' USB HID usages.
const HID_KEYS: &[(u16, char)] = &[
    (45, '-'),
    (46, '='),
    (47, '['),
    (48, ']'),
    (49, '\\'),
    (51, ';'),
    (52, '\''),
    (53, '`'),
    (54, ','),
    (55, '.'),
    (56, '/'),
];

/// The US layout's punctuation keys' Android key codes.
const ANDROID_KEYS: &[(i32, char)] = &[
    (55, ','),
    (56, '.'),
    (68, '`'),
    (69, '-'),
    (70, '='),
    (71, '['),
    (72, ']'),
    (73, '\\'),
    (74, ';'),
    (75, '\''),
    (76, '/'),
];

/// One key with its modifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Keystroke {
    /// Modifiers held.
    pub modifiers: Modifiers,
    /// The key.
    pub key: Key,
}

/// Why a keystroke's text is not one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeystrokeError(pub String);

impl fmt::Display for KeystrokeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for KeystrokeError {}

/// Characters typed with Shift on the US layout, and the key typing them.
const SHIFTED: &[(char, char)] = &[
    ('~', '`'),
    ('!', '1'),
    ('@', '2'),
    ('#', '3'),
    ('$', '4'),
    ('%', '5'),
    ('^', '6'),
    ('&', '7'),
    ('*', '8'),
    ('(', '9'),
    (')', '0'),
    ('_', '-'),
    ('+', '='),
    ('{', '['),
    ('}', ']'),
    ('|', '\\'),
    (':', ';'),
    ('"', '\''),
    ('<', ','),
    ('>', '.'),
    ('?', '/'),
];

/// Named keys, by their names (lower case).
const NAMED: &[(&str, Key)] = &[
    ("enter", Key::Enter),
    ("return", Key::Enter),
    ("escape", Key::Escape),
    ("esc", Key::Escape),
    ("tab", Key::Tab),
    ("space", Key::Char(' ')),
    ("backspace", Key::Backspace),
    ("delete", Key::Delete),
    ("del", Key::Delete),
    ("insert", Key::Insert),
    ("up", Key::Up),
    ("arrowup", Key::Up),
    ("down", Key::Down),
    ("arrowdown", Key::Down),
    ("left", Key::Left),
    ("arrowleft", Key::Left),
    ("right", Key::Right),
    ("arrowright", Key::Right),
    ("home", Key::Home),
    ("end", Key::End),
    ("pageup", Key::PageUp),
    ("pagedown", Key::PageDown),
    // The plus key is the one typing `=`, as on the US layout.
    ("plus", Key::Char('=')),
    ("minus", Key::Char('-')),
];

fn error(text: &str, reason: impl fmt::Display) -> KeystrokeError {
    KeystrokeError(format!("invalid keystroke {text:?}: {reason}"))
}

impl Keystroke {
    /// Parses `text`: modifiers and a key joined by `+` (`"mod+shift+k"`,
    /// `"mod+-"` for Command and minus), in any case (lowercase is the
    /// style; a capital letter is the same key, not Shift). Modifiers:
    /// `ctrl`, `alt` (`option`), `shift`, `cmd` (`super`, `win`) and `mod`,
    /// which is Command on Apple platforms (`os`, [`apple_keys`]) and
    /// Control elsewhere. Keys: a character of the US layout typed without Shift (`k`, `1`,
    /// `/`, `[`, `=`: the plus key is `=`, `shift+=` with Shift), `space`,
    /// `enter`, `escape`, `tab`, `backspace`, `delete`, the arrows `up` /
    /// `down` / `left` / `right`, `home`, `end`, `pageup`, `pagedown`, `f1`
    /// to `f24`.
    pub fn parse(text: &str, os: Os) -> Result<Keystroke, KeystrokeError> {
        Keystroke::parse_with(text, apple_keys(os, false))
    }

    /// Parses `text` as [`Keystroke::parse`] does, with Apple's conventions
    /// (`mod` is Command) or not: a browser decides by the platform it runs
    /// on ([`apple_keys`]).
    pub fn parse_with(text: &str, apple: bool) -> Result<Keystroke, KeystrokeError> {
        let (modifiers, key) = parse_keystroke(text, apple, parse_key)?;
        Ok(Keystroke { modifiers, key })
    }

    /// Why the platform keeps this keystroke for itself on `os` (quitting,
    /// hiding, minimizing the app or making it full screen), if it does:
    /// such keystrokes cannot be bound.
    pub fn reserved(&self, os: Os) -> Option<&'static str> {
        let m = self.modifiers;
        let only = |ctrl, alt, cmd| m.ctrl == ctrl && m.alt == alt && m.cmd == cmd && !m.shift;
        match os {
            Os::MacOs | Os::Ios => match self.key {
                Key::Char('q') if only(false, false, true) => Some("it quits the app"),
                Key::Char('h') if only(false, false, true) => Some("it hides the app"),
                Key::Char('h') if only(false, true, true) => Some("it hides the other apps"),
                Key::Char('m') if only(false, false, true) => Some("it minimizes the window"),
                Key::Char('f') if only(true, false, true) => Some("it toggles full screen"),
                _ => None,
            },
            Os::Linux | Os::Windows | Os::Android => match self.key {
                Key::Char('q') if only(true, false, false) => Some("it quits the app"),
                Key::F(4) if only(false, true, false) => Some("it closes the window"),
                Key::F(11) if m == Modifiers::default() => Some("it toggles full screen"),
                _ => None,
            },
            // The browser keeps its own keys: the page never sees them.
            Os::Web => None,
        }
    }

    /// Whether this is the development hosts' reload key on `os` (`mod+r`:
    /// Cmd+R, Ctrl+R): built with their `dev` feature, platforms leave it
    /// to the dev server client, whatever the app binds.
    pub fn reloads(&self, os: Os) -> bool {
        let m = self.modifiers;
        let apple = apple_keys(os, false);
        self.key == Key::Char('r') && !m.shift && !m.alt && m.cmd == apple && m.ctrl != apple
    }

    /// Whether a text input that has the keyboard focus uses this
    /// keystroke itself: keys that type, move the caret or delete, and the
    /// editing shortcuts (select all, cut, copy, paste, undo, redo).
    /// Bindings of these keystrokes do not fire while text is edited,
    /// unless they ask to ([`When::Always`]).
    pub fn edits_text(&self) -> bool {
        let m = self.modifiers;
        match self.key {
            Key::F(_) => false,
            Key::Char(c) => !(m.cmd || m.ctrl) || matches!(c, 'a' | 'c' | 'v' | 'x' | 'y' | 'z'),
            _ => true,
        }
    }
}

/// The modifiers and the key of `text` (`"mod+shift+k"`).
pub(crate) fn parse_keystroke<K>(
    text: &str,
    apple: bool,
    parse_key: impl FnOnce(&str, &str) -> Result<K, KeystrokeError>,
) -> Result<(Modifiers, K), KeystrokeError> {
    // Case does not matter (lowercase is the style); messages quote
    // the text as written and suggest lowercase.
    let lower = text.to_ascii_lowercase();
    if text.is_empty() {
        return Err(error(text, "empty"));
    }
    if text.contains(char::is_whitespace) {
        return Err(error(
            text,
            "one keystroke per binding (key sequences such as \"mod+k mod+s\" are not supported)",
        ));
    }
    if lower == "+" || lower.ends_with("++") {
        let mods = lower.strip_suffix("++").unwrap_or("");
        let plus = if mods.is_empty() {
            "plus".to_owned()
        } else {
            format!("{mods}+plus")
        };
        return Err(error(
            text,
            format_args!("write the plus key as \"plus\": {plus:?}"),
        ));
    }
    let mut parts = lower.split('+');
    let Some(key) = parts.next_back().filter(|key| !key.is_empty()) else {
        return Err(error(text, "no key after the modifiers"));
    };
    let mut modifiers = Modifiers::default();
    for name in parts {
        let flag = modifier(&mut modifiers, name, apple).map_err(|why| error(text, why))?;
        if *flag {
            return Err(error(text, format_args!("{name:?} twice")));
        }
        *flag = true;
    }
    Ok((modifiers, parse_key(text, key)?))
}

/// The flag of modifier `name` in `modifiers`, or why it is none.
fn modifier<'a>(
    modifiers: &'a mut Modifiers,
    name: &str,
    apple: bool,
) -> Result<&'a mut bool, String> {
    Ok(match name {
        "ctrl" | "control" => &mut modifiers.ctrl,
        "alt" | "option" | "opt" => &mut modifiers.alt,
        "shift" => &mut modifiers.shift,
        "cmd" | "command" | "meta" | "super" | "win" => &mut modifiers.cmd,
        "mod" | "cmdorctrl" | "commandorcontrol" if apple => &mut modifiers.cmd,
        "mod" | "cmdorctrl" | "commandorcontrol" => &mut modifiers.ctrl,
        "" => return Err("an empty modifier".into()),
        other => {
            return Err(format!(
                "unknown modifier {other:?} (ctrl, alt, shift, cmd or mod)"
            ));
        }
    })
}

pub(crate) fn parse_key(text: &str, key: &str) -> Result<Key, KeystrokeError> {
    if let Some(&(_, named)) = NAMED.iter().find(|(name, _)| *name == key) {
        return Ok(named);
    }
    if let Some(n) = key
        .strip_prefix('f')
        .filter(|n| !n.starts_with('0'))
        .and_then(|n| n.parse::<u8>().ok())
        && (1..=24).contains(&n)
    {
        return Ok(Key::F(n));
    }
    let mut chars = key.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        let hint = if let Some((first, _)) = key.split_once('-')
            && modifier(&mut Modifiers::default(), first, false).is_ok()
        {
            // `mod--` is `mod+-`.
            let joined = match key.strip_suffix("--") {
                Some(mods) => format!("{}+-", mods.replace('-', "+")),
                None => key.replace('-', "+"),
            };
            format!(" (join modifiers and the key with \"+\": {joined:?})")
        } else {
            String::new()
        };
        return Err(error(text, format_args!("unknown key {key:?}{hint}")));
    };
    if let Some(&(_, base)) = SHIFTED.iter().find(|(shifted, _)| *shifted == c) {
        return Err(error(
            text,
            format_args!("{c:?} is typed with Shift: write \"shift+{base}\""),
        ));
    }
    if !c.is_ascii_graphic() {
        return Err(error(
            text,
            "keys are named by the US layout's characters (they match on any layout)",
        ));
    }
    Ok(Key::Char(c))
}

/// The character the key typing `c` types with Shift on the US layout
/// (`8` a `*`, `a` an `A`): what `shift+8` types.
pub fn shifted(c: char) -> char {
    SHIFTED
        .iter()
        .find(|(_, base)| *base == c)
        .map_or(c.to_ascii_uppercase(), |(shifted, _)| *shifted)
}

/// Whether keyboard shortcuts on `os` follow Apple's conventions: `mod` is
/// Command and labels use ⌘ ([`Keystroke::label`]). macOS and iOS do; a
/// browser does when it runs on an Apple platform (`apple_keyboard`,
/// [`crate::platform::Environment::apple_keyboard`]).
pub fn apple_keys(os: Os, apple_keyboard: bool) -> bool {
    match os {
        Os::MacOs | Os::Ios => true,
        Os::Web => apple_keyboard,
        Os::Android | Os::Windows | Os::Linux => false,
    }
}

impl Keystroke {
    /// The keys pressed for this keystroke: where Ctrl stands in for
    /// Command (`ctrl_for_command`, a terminal on macOS that cannot report
    /// Command: [`crate::platform::Environment::ctrl_for_command`]), its
    /// Command is Ctrl, so a label shows the key to press (`⌃O` for
    /// `mod+o`). A keystroke with both keeps them.
    pub fn pressed(mut self, ctrl_for_command: bool) -> Keystroke {
        if ctrl_for_command && self.modifiers.cmd && !self.modifiers.ctrl {
            self.modifiers.cmd = false;
            self.modifiers.ctrl = true;
        }
        self
    }

    /// The keystroke as menus and hints show it: `⌃⌥⇧⌘K` with Apple's
    /// conventions ([`apple_keys`]), else `Ctrl+Alt+Shift+K` (the Command
    /// modifier is `Win` on Windows, `Meta` in a browser, `Super`
    /// elsewhere).
    pub fn label(&self, os: Os, apple: bool) -> String {
        let m = self.modifiers;
        let mut s = String::new();
        if apple {
            for (on, glyph) in [(m.ctrl, '⌃'), (m.alt, '⌥'), (m.shift, '⇧'), (m.cmd, '⌘')] {
                if on {
                    s.push(glyph);
                }
            }
        } else {
            let cmd = match os {
                Os::Windows => "Win+",
                Os::Web => "Meta+",
                _ => "Super+",
            };
            for (on, name) in [
                (m.ctrl, "Ctrl+"),
                (m.alt, "Alt+"),
                (m.shift, "Shift+"),
                (m.cmd, cmd),
            ] {
                if on {
                    s.push_str(name);
                }
            }
        }
        let named = |mac: &'static str, other: &'static str| if apple { mac } else { other };
        match self.key {
            Key::Char(' ') => s.push_str("Space"),
            Key::Char(c) => s.push(c.to_ascii_uppercase()),
            Key::F(n) => {
                let _ = fmt::Write::write_fmt(&mut s, format_args!("F{n}"));
            }
            Key::Enter => s.push_str(named("↩", "Enter")),
            Key::Escape => s.push_str(named("⎋", "Esc")),
            Key::Tab => s.push_str(named("⇥", "Tab")),
            Key::Backspace => s.push_str(named("⌫", "Backspace")),
            Key::Delete => s.push_str(named("⌦", "Del")),
            Key::Insert => s.push_str(named("Help", "Ins")),
            Key::Up => s.push('↑'),
            Key::Down => s.push('↓'),
            Key::Left => s.push('←'),
            Key::Right => s.push('→'),
            Key::Home => s.push_str(named("↖", "Home")),
            Key::End => s.push_str(named("↘", "End")),
            Key::PageUp => s.push_str(named("⇞", "PgUp")),
            Key::PageDown => s.push_str(named("⇟", "PgDn")),
        }
        s
    }
}

impl fmt::Display for Keystroke {
    /// The canonical text: `ctrl+alt+shift+cmd+<key>`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let m = self.modifiers;
        for (on, name) in [
            (m.ctrl, "ctrl+"),
            (m.alt, "alt+"),
            (m.shift, "shift+"),
            (m.cmd, "cmd+"),
        ] {
            if on {
                f.write_str(name)?;
            }
        }
        match self.key {
            Key::Char(' ') => f.write_str("space"),
            Key::Char(c) => write!(f, "{c}"),
            Key::F(n) => write!(f, "f{n}"),
            key => {
                let name = NAMED.iter().find(|(_, k)| *k == key).map(|(n, _)| *n);
                f.write_str(name.unwrap_or("?"))
            }
        }
    }
}

/// When a binding fires.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum When {
    /// Unless a text input (or a hosted native view, such as a web view)
    /// has the keyboard focus and the keystroke is one it uses
    /// ([`Keystroke::edits_text`]): the default.
    #[default]
    Auto,
    /// Wherever the keyboard focus is, in text inputs too.
    Always,
    /// Only while no text input or hosted native view has the keyboard
    /// focus.
    NotEditing,
}

/// What a binding takes from the control with the keyboard focus
/// ([`KeyBinding::over_focused`]; TS: `keymap.bind`'s `overFocused`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum OverFocused {
    /// Nothing: Return and Space press a focused control, and the
    /// focus' own bindings take its keys first (default).
    #[default]
    Never,
    /// A key a focused component binds itself (a query editor's mod+enter
    /// over the editor's own), for as long as the app keeps the binding:
    /// the binding comes before the views' bindings of its keystroke, not
    /// after them. The root's table puts such bindings after the others
    /// (`Core::keymap`), where the newest that may fire wins.
    Always,
    /// Return and Space, from a focused control that a pointer gave the
    /// focus (`Keymap::pointer_focus`): a press, or a popup a press used
    /// giving the focus back to its trigger. A control the keyboard
    /// focused (Tab, the arrows) keeps them. A media player's Space plays
    /// after a click on Mute.
    Pointer,
}

impl From<bool> for OverFocused {
    /// `true` is [`OverFocused::Always`], `false` [`OverFocused::Never`].
    fn from(over: bool) -> OverFocused {
        if over {
            OverFocused::Always
        } else {
            OverFocused::Never
        }
    }
}

/// One binding of a [`Keymap`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyBinding {
    /// What the platform reports when it fires
    /// ([`crate::EventKind::KeyCommand`]'s payload).
    pub id: u32,
    /// The keystroke.
    pub keystroke: Keystroke,
    /// It fires while a text input or hosted native view has the keyboard
    /// focus ([`When`], resolved).
    pub in_text: bool,
    /// It fires again on the auto-repeats of a held key; else once until
    /// the key is released.
    pub repeat: bool,
    /// It fires and lets the key go on as if there were no binding
    /// ([`KeyMatch::Notify`]): Tab still moves the focus, a text input
    /// still types. Else the platform consumes the key.
    pub pass_through: bool,
    /// The window it belongs to, as its root node (a dialog root for a
    /// window of the app's own): it fires only for keys pressed there.
    /// `None`: in any window. [`crate::ROOT_ID`] is the app root, which is
    /// app-wide in window model v2 (it is not a user window): its bindings
    /// carry `None`, except the keys of its focus ([`Self::for_focus`]) on a
    /// desktop, which carry its id and fire only in the main window.
    pub window: Option<crate::NodeId>,
    /// It is the keys of the view with the keyboard focus (a component's,
    /// bound while its part has the focus or its popup is open): Return
    /// and Space reach it while the focus is on a control they press
    /// ([`Keymap::find_at`]). Other bindings of those keys give way to the
    /// focused control.
    pub for_focus: bool,
    /// What it takes from the control with the keyboard focus
    /// ([`OverFocused`]).
    pub over_focused: OverFocused,
}

impl KeyBinding {
    /// A binding of `keystroke` firing as `when` says, on auto-repeats
    /// too when `repeat`.
    pub fn new(id: u32, keystroke: Keystroke, when: When, repeat: bool) -> KeyBinding {
        let in_text = match when {
            When::Auto => !keystroke.edits_text(),
            When::Always => true,
            When::NotEditing => false,
        };
        KeyBinding {
            id,
            keystroke,
            in_text,
            repeat,
            pass_through: false,
            window: None,
            for_focus: false,
            over_focused: OverFocused::Never,
        }
    }

    /// The binding firing only in the window of root node `window`
    /// ([`Self::window`]).
    pub fn in_window(mut self, window: crate::NodeId) -> KeyBinding {
        self.window = Some(window);
        self
    }

    /// The binding firing without consuming the key when `pass_through`
    /// ([`Self::pass_through`]).
    pub fn passing_through(mut self, pass_through: bool) -> KeyBinding {
        self.pass_through = pass_through;
        self
    }

    /// The binding being the keys of the view with the keyboard focus when
    /// `for_focus` ([`Self::for_focus`]).
    pub fn focus_keys(mut self, for_focus: bool) -> KeyBinding {
        self.for_focus = for_focus;
        self
    }

    /// The binding taking from the control with the keyboard focus what
    /// `over` says ([`Self::over_focused`]; `true` is
    /// [`OverFocused::Always`], `false` [`OverFocused::Never`]).
    pub fn over_focused(mut self, over: impl Into<OverFocused>) -> KeyBinding {
        self.over_focused = over.into();
        self
    }

    /// It comes after the views' bindings in the root's table
    /// ([`OverFocused::Always`]).
    pub(crate) fn comes_after_views(&self) -> bool {
        self.over_focused == OverFocused::Always
    }

    /// It takes Return and Space from a control a pointer gave the focus
    /// ([`OverFocused::Pointer`]).
    fn over_pointer_focus(&self) -> bool {
        self.over_focused == OverFocused::Pointer
    }
}

/// Where the keyboard focus is as a key comes ([`Keymap::find_with`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct KeyFocus {
    /// A text input or hosted native view has it.
    pub editing: bool,
    /// It is on a control (a view that takes presses, not a text input)
    /// in the focus scope: the newest modal over its window, else the
    /// window. Return and Space are the control's
    /// ([`Keymap::find_at`]).
    pub control: bool,
    /// It is on a view the newest modal over its window covers: a focus
    /// the app left there (a popup closing gave it back to its trigger as
    /// a dialog opened). The keys are not that view's.
    pub covered: bool,
}

/// What a key does with a [`Keymap`] ([`Keymap::find`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyMatch {
    /// No binding: the key goes on as if there were no keymap.
    None,
    /// It fires binding `id`: the platform consumes the key and reports it
    /// ([`crate::EventKind::KeyCommand`]).
    Fire(u32),
    /// An auto-repeat of a held key whose binding fires once: the platform
    /// consumes it and reports nothing.
    Held,
    /// It fires binding `id`, which passes the key through
    /// ([`KeyBinding::pass_through`]): the platform reports it
    /// ([`crate::EventKind::KeyCommand`]) and lets the key go on as if there
    /// were no keymap (Tab moves the focus after the report).
    Notify(u32),
}

impl KeyMatch {
    /// The platform consumes the key.
    pub fn consumed(self) -> bool {
        matches!(self, KeyMatch::Fire(_) | KeyMatch::Held)
    }

    /// The binding the key fires, which the platform reports
    /// ([`crate::EventKind::KeyCommand`]): a consumed one's or a passing
    /// one's.
    pub fn fired(self) -> Option<u32> {
        match self {
            KeyMatch::Fire(id) | KeyMatch::Notify(id) => Some(id),
            KeyMatch::None | KeyMatch::Held => None,
        }
    }
}

/// The bindings of a surface, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Keymap {
    pub(crate) titles: Arc<[(u32, Arc<str>)]>,
    bindings: Vec<KeyBinding>,
    /// The bindings of typed characters ([`Self::find_typed`]); their
    /// keystroke is not matched.
    typed: Vec<KeyBinding>,
    pointer_focus: bool,
}

impl Keymap {
    /// A table of `bindings`, oldest first.
    pub fn new(bindings: Vec<KeyBinding>) -> Keymap {
        Keymap {
            bindings,
            titles: Arc::default(),
            typed: Vec::new(),
            pointer_focus: false,
        }
    }

    /// Localized command titles keyed by binding ID, for platform shortcut menus.
    pub fn with_titles(mut self, titles: Arc<[(u32, Arc<str>)]>) -> Self {
        self.titles = titles;
        self
    }

    /// Localized titles of bindings that opt into shortcut discovery.
    pub fn titles(&self) -> &[(u32, Arc<str>)] {
        &self.titles
    }

    /// The table with `typed` as its bindings of typed characters, oldest
    /// first ([`Self::find_typed`]; each one's keystroke is not matched).
    #[doc(hidden)]
    pub fn with_typed(mut self, typed: Vec<KeyBinding>) -> Keymap {
        self.typed = typed;
        self
    }

    /// Whether a binding takes typed characters ([`Self::find_typed`]):
    /// the platform need not work out a key's text otherwise.
    #[doc(hidden)]
    pub fn takes_typed(&self) -> bool {
        !self.typed.is_empty()
    }

    /// What a key no binding took ([`Self::find_with`] gave
    /// [`KeyMatch::None`]) does as typed text: `text` is the characters the
    /// key types on the layout in use, in their case (the DOM's `key` of a
    /// printable key, AppKit's `characters`, `WM_CHAR`, the GDK keyval's
    /// character), with `modifiers` held. The newest binding of typed
    /// characters of `window` (or of no window) takes it when it is text:
    /// printable characters, not Space alone (it presses the focused
    /// control, and its bindings are keys'), typed without Command, and
    /// without Control or Alt unless AltGr typed it
    /// ([`Modifiers::alt_graph`]) or `apple` (Option types characters on
    /// Apple platforms). While a text input edits, only a binding that
    /// fires in text ([`KeyBinding::in_text`]: [`When::Always`]) takes it,
    /// as [`Self::find_with`] matches keys. Keys an input method composes
    /// are never text here: the platform does not ask while one composes.
    #[doc(hidden)]
    pub fn find_typed(
        &self,
        window: crate::NodeId,
        text: &str,
        modifiers: Modifiers,
        focus: KeyFocus,
        repeat: bool,
        apple: bool,
    ) -> KeyMatch {
        if self.typed.is_empty() || !is_typed_text(text, modifiers, apple) {
            return KeyMatch::None;
        }
        let found = self
            .typed
            .iter()
            .rev()
            .find(|b| b.window.is_none_or(|w| w == window) && (b.in_text || !focus.editing));
        match found {
            None => KeyMatch::None,
            Some(b) if repeat && !b.repeat => KeyMatch::Held,
            Some(b) => KeyMatch::Fire(b.id),
        }
    }

    /// The table with the keyboard focus given by a pointer when
    /// `pointer_focus` (`Keymap::pointer_focus`).
    pub(crate) fn with_pointer_focus(mut self, pointer_focus: bool) -> Keymap {
        self.pointer_focus = pointer_focus;
        self
    }

    /// Whether a pointer gave the keyboard focus where it is: a press, or
    /// a popup a press used giving it back to its trigger. The core keeps
    /// it as the focus moves, in the table it mounts, while a binding
    /// asks for it ([`OverFocused::Pointer`]); the keys that
    /// follow are matched with it on the spot.
    #[cfg(test)]
    pub(crate) fn pointer_focus(&self) -> bool {
        self.pointer_focus
    }

    /// Whether a binding asks how the focus came
    /// ([`OverFocused::Pointer`]): the core keeps
    /// `Keymap::pointer_focus` in the table only then.
    pub(crate) fn takes_over_pointer_focus(&self) -> bool {
        self.bindings.iter().any(KeyBinding::over_pointer_focus)
    }

    /// Whether `binding` gives way while the keyboard focus is on a
    /// control its key presses (Return, Space;
    /// [`crate::input::presses_focused_control`]). The focus' own bindings
    /// ([`KeyBinding::for_focus`]) take such a key, the others give way to
    /// the control. When a pointer gave the focus
    /// (`Keymap::pointer_focus`) and an eligible binding of the key takes it over
    /// such a focus ([`OverFocused::Pointer`]), only those take
    /// it: the focus' own give way to them too (a `Select` trigger's Space
    /// opening its list). A platform that matches keys itself (GTK's
    /// shortcuts) passes the bindings eligible in the current window and focus.
    pub fn gives_way(&self, binding: &KeyBinding, eligible: impl Fn(&KeyBinding) -> bool) -> bool {
        let key = binding.keystroke;
        if !crate::input::presses_focused_control(key.key, key.modifiers) {
            return false;
        }
        if self.overrides_control(binding) {
            return false;
        }
        !binding.for_focus
            || (self.pointer_focus
                && self
                    .bindings
                    .iter()
                    .any(|b| b.keystroke == key && self.overrides_control(b) && eligible(b)))
    }

    fn overrides_control(&self, binding: &KeyBinding) -> bool {
        self.pointer_focus && binding.over_pointer_focus()
    }

    /// No bindings: the platform need not look at keys.
    pub fn is_empty(&self) -> bool {
        self.bindings.is_empty() && self.typed.is_empty()
    }

    /// The bindings, oldest first.
    pub fn bindings(&self) -> &[KeyBinding] {
        &self.bindings
    }

    /// What a key does: the newest binding of `keystroke` that fires while
    /// `editing` (a text input or hosted native view has the keyboard
    /// focus) takes it; `repeat` is an auto-repeat of a held key, which only
    /// fires bindings that ask for it. A binding that passes the key
    /// through gives [`KeyMatch::Notify`], and its held key's auto-repeats
    /// go on ([`KeyMatch::None`]) unless it repeats.
    /// The key is pressed with the app root as the window ([`Self::find_in`]).
    pub fn find(&self, keystroke: Keystroke, editing: bool, repeat: bool) -> KeyMatch {
        self.find_in(crate::ROOT_ID, keystroke, editing, repeat)
    }

    /// [`Self::find`] for a key pressed in the window of root node
    /// `window`: only that window's bindings and those of no window
    /// ([`KeyBinding::window`]) take it.
    pub fn find_in(
        &self,
        window: crate::NodeId,
        keystroke: Keystroke,
        editing: bool,
        repeat: bool,
    ) -> KeyMatch {
        self.find_at(window, keystroke, editing, false, repeat)
    }

    /// [`Self::find_in`] where the keyboard focus may be on a control
    /// (`control`: a view that takes presses, not a text input). The keys
    /// that press it ([`crate::input::presses_focused_control`]: Return
    /// and Space) are its own: only the bindings of the focus
    /// ([`KeyBinding::for_focus`], a menu button's Return opening its
    /// menu) take them first; with none, the key goes on and the platform
    /// presses the control. A binding of Return elsewhere (a dialog's main
    /// action) does not act instead of the control the user moved the
    /// focus to; one that takes them over a pointer's focus
    /// ([`OverFocused::Pointer`]) does when a pointer gave it
    /// (`Keymap::pointer_focus`).
    pub fn find_at(
        &self,
        window: crate::NodeId,
        keystroke: Keystroke,
        editing: bool,
        control: bool,
        repeat: bool,
    ) -> KeyMatch {
        let focus = KeyFocus {
            editing,
            control,
            ..KeyFocus::default()
        };
        self.find_with(window, keystroke, focus, repeat)
    }

    /// [`Self::find_at`] with where the keyboard focus is as one value. A
    /// focus the newest modal over its window covers ([`KeyFocus::covered`])
    /// has no keys of its own: the bindings of the focus
    /// ([`KeyBinding::for_focus`], a menu button's Return opening its menu
    /// under a dialog) do not take the key, so the dialog's do.
    pub fn find_with(
        &self,
        window: crate::NodeId,
        keystroke: Keystroke,
        focus: KeyFocus,
        repeat: bool,
    ) -> KeyMatch {
        self.find_among(&self.bindings, window, keystroke, focus, repeat)
    }

    /// [`Self::find_with`] among the bindings older than binding `id`: what a
    /// key it passes on does. Nothing for an unknown id.
    pub(crate) fn find_below(
        &self,
        id: u32,
        window: crate::NodeId,
        keystroke: Keystroke,
        focus: KeyFocus,
        repeat: bool,
    ) -> KeyMatch {
        let end = self.bindings.iter().position(|b| b.id == id).unwrap_or(0);
        self.find_among(&self.bindings[..end], window, keystroke, focus, repeat)
    }

    fn find_among(
        &self,
        bindings: &[KeyBinding],
        window: crate::NodeId,
        keystroke: Keystroke,
        focus: KeyFocus,
        repeat: bool,
    ) -> KeyMatch {
        let KeyFocus {
            editing,
            control,
            covered,
        } = focus;
        let pressing = control
            && !editing
            && crate::input::presses_focused_control(keystroke.key, keystroke.modifiers);
        let mut found = None;
        for binding in bindings.iter().rev() {
            if binding.keystroke != keystroke
                || (editing && !binding.in_text)
                || binding.window.is_some_and(|w| w != window)
                || (binding.for_focus && covered)
            {
                continue;
            }
            if !pressing || self.overrides_control(binding) {
                found = Some(binding);
                break;
            }
            if found.is_none() && binding.for_focus {
                found = Some(binding);
                // An older eligible pointer override can still take the key.
                if !self.pointer_focus {
                    break;
                }
            }
        }
        match found {
            None => KeyMatch::None,
            Some(b) if repeat && !b.repeat && b.pass_through => KeyMatch::None,
            Some(b) if repeat && !b.repeat => KeyMatch::Held,
            Some(b) if b.pass_through => KeyMatch::Notify(b.id),
            Some(b) => KeyMatch::Fire(b.id),
        }
    }
}

/// Whether `text`, typed with `modifiers`, is text a binding of typed
/// characters takes ([`Keymap::find_typed`]).
fn is_typed_text(text: &str, modifiers: Modifiers, apple: bool) -> bool {
    if text.is_empty() || text == " " || text.chars().any(char::is_control) {
        return false;
    }
    if modifiers.cmd {
        return false;
    }
    if modifiers.alt_graph {
        return true;
    }
    !modifiers.ctrl && (!modifiers.alt || apple)
}

/// The root's [`crate::EventKind::KeyCommand`] payload for typed text
/// binding `id` took ([`Keymap::find_typed`]): its id and the text.
#[doc(hidden)]
pub fn typed_payload(id: u32, text: &str) -> crate::EventPayload {
    crate::EventPayload::Map(vec![
        ("id", crate::PayloadValue::Number(id as f64)),
        ("text", crate::PayloadValue::Str(text.to_owned())),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed_table() -> Keymap {
        let any = Keystroke::parse_with("a", false).unwrap();
        Keymap::new(vec![]).with_typed(vec![
            KeyBinding::new(1, any, When::NotEditing, false),
            KeyBinding::new(2, any, When::NotEditing, true).in_window(7),
        ])
    }

    #[test]
    fn typed_text_goes_to_the_newest_binding_of_its_window() {
        let table = typed_table();
        let none = Modifiers::default();
        let focus = KeyFocus::default();
        assert_eq!(
            table.find_typed(7, "A", none, focus, false, false),
            KeyMatch::Fire(2)
        );
        assert_eq!(
            table.find_typed(9, "é", none, focus, false, false),
            KeyMatch::Fire(1)
        );
        assert_eq!(
            table.find_typed(9, "ж", none, focus, true, false),
            KeyMatch::Held
        );
        assert_eq!(
            table.find_typed(7, "ж", none, focus, true, false),
            KeyMatch::Fire(2)
        );
        let editing = KeyFocus {
            editing: true,
            ..KeyFocus::default()
        };
        assert_eq!(
            table.find_typed(7, "a", none, editing, false, false),
            KeyMatch::None
        );
        assert_eq!(
            Keymap::new(vec![]).find_typed(7, "a", none, focus, false, false),
            KeyMatch::None
        );
    }

    #[test]
    fn typed_text_reaches_a_binding_that_fires_in_text_while_an_input_edits() {
        let any = Keystroke::parse_with("a", false).unwrap();
        // The newest binding does not fire in text; an older one does.
        let table = Keymap::new(vec![]).with_typed(vec![
            KeyBinding::new(1, any, When::Always, false),
            KeyBinding::new(2, any, When::NotEditing, false),
        ]);
        let none = Modifiers::default();
        let editing = KeyFocus {
            editing: true,
            ..KeyFocus::default()
        };
        assert_eq!(
            table.find_typed(7, "s", none, editing, false, false),
            KeyMatch::Fire(1)
        );
        assert_eq!(
            table.find_typed(7, "s", none, KeyFocus::default(), false, false),
            KeyMatch::Fire(2)
        );
        assert_eq!(
            table.find_typed(7, "s", none, editing, true, false),
            KeyMatch::Held
        );
    }

    #[test]
    fn is_empty_includes_typed_bindings() {
        let key = Keystroke::parse_with("a", false).unwrap();
        let binding = KeyBinding::new(1, key, When::NotEditing, false);
        let typed = KeyBinding::new(2, key, When::NotEditing, false);

        let empty = Keymap::new(vec![]);
        assert!(empty.is_empty());
        assert!(!empty.takes_typed());
        assert!(Keymap::default().is_empty());
        assert!(Keymap::new(vec![]).with_typed(vec![]).is_empty());

        let typed_only = Keymap::new(vec![]).with_typed(vec![typed]);
        assert!(!typed_only.is_empty());
        assert!(typed_only.takes_typed());

        let keystroke_only = Keymap::new(vec![binding]);
        assert!(!keystroke_only.is_empty());
        assert!(!keystroke_only.takes_typed());

        let both = Keymap::new(vec![binding]).with_typed(vec![typed]);
        assert!(!both.is_empty());
        assert!(both.takes_typed());
    }

    #[test]
    fn only_text_without_shortcut_modifiers_is_typed() {
        let m = |ctrl, alt, cmd, alt_graph| Modifiers {
            ctrl,
            alt,
            cmd,
            alt_graph,
            shift: false,
        };
        let none = Modifiers::default();
        let shift = Modifiers {
            shift: true,
            ..Default::default()
        };
        assert!(is_typed_text("A", shift, false));
        assert!(is_typed_text("é", none, false));
        assert!(is_typed_text("日", none, false));
        assert!(!is_typed_text("", none, false));
        assert!(!is_typed_text(" ", none, false));
        assert!(!is_typed_text("\u{1}", none, false));
        assert!(!is_typed_text("\r", none, false));
        assert!(!is_typed_text("a", m(false, false, true, false), true));
        assert!(!is_typed_text("a", m(true, false, false, false), false));
        assert!(!is_typed_text("a", m(false, true, false, false), false));
        // Option types characters on Apple platforms; AltGr everywhere.
        assert!(is_typed_text("ø", m(false, true, false, false), true));
        assert!(is_typed_text("€", m(true, true, false, true), false));
    }

    #[test]
    fn a_windows_binding_takes_only_its_windows_keys() {
        let escape = Keystroke::parse_with("escape", true).unwrap();
        let k = |id| KeyBinding::new(id, escape, When::Always, false);
        // JS's (any window), the app root's, then window 7's.
        let table = Keymap::new(vec![
            k(1),
            k(2).in_window(crate::ROOT_ID),
            k(3).in_window(7),
        ]);
        assert_eq!(table.find_in(7, escape, false, false), KeyMatch::Fire(3));
        assert_eq!(
            table.find_in(crate::ROOT_ID, escape, false, false),
            KeyMatch::Fire(2)
        );
        assert_eq!(table.find(escape, false, false), KeyMatch::Fire(2));
        // A window with none of its own: the one of no window.
        assert_eq!(table.find_in(9, escape, false, false), KeyMatch::Fire(1));
        let only = Keymap::new(vec![k(3).in_window(7)]);
        assert_eq!(only.find_in(9, escape, false, false), KeyMatch::None);
    }

    #[test]
    fn return_and_space_on_a_control_fire_only_the_focus_bindings() {
        let key = |s| Keystroke::parse_with(s, true).unwrap();
        let (enter, space, cmd_enter) = (key("enter"), key("space"), key("cmd+enter"));
        // A dialog's Return, Space and Command+Return, then a menu button's
        // Return while it has the focus.
        let mut bindings = vec![
            KeyBinding::new(1, enter, When::NotEditing, false),
            KeyBinding::new(2, space, When::NotEditing, false),
            KeyBinding::new(3, cmd_enter, When::Always, false),
        ];
        let table = Keymap::new(bindings.clone());
        let at = |t: &Keymap, k, control| t.find_at(crate::ROOT_ID, k, false, control, false);
        // The focus on no control: they fire.
        assert_eq!(at(&table, enter, false), KeyMatch::Fire(1));
        assert_eq!(at(&table, space, false), KeyMatch::Fire(2));
        // On a control: they are its, but with Command held.
        assert_eq!(at(&table, enter, true), KeyMatch::None);
        assert_eq!(at(&table, space, true), KeyMatch::None);
        assert_eq!(at(&table, key("shift+enter"), true), KeyMatch::None);
        assert_eq!(at(&table, cmd_enter, true), KeyMatch::Fire(3));
        // The focus' own binding takes Return first.
        bindings.push(KeyBinding::new(4, enter, When::NotEditing, false).focus_keys(true));
        let table = Keymap::new(bindings);
        assert_eq!(at(&table, enter, true), KeyMatch::Fire(4));
        assert_eq!(at(&table, space, true), KeyMatch::None);
        // In a text field the control is not focused: as before.
        assert_eq!(
            table.find_at(crate::ROOT_ID, cmd_enter, true, true, false),
            KeyMatch::Fire(3)
        );
    }

    #[test]
    fn a_binding_over_a_pointers_focus_takes_space_from_a_control_a_pointer_focused() {
        let key = |s| Keystroke::parse_with(s, false).unwrap();
        let (space, enter) = (key("space"), key("enter"));
        // A media player's Space and Return, then a Select trigger's own
        // Space (newer), bound while it has the focus.
        let table = Keymap::new(vec![
            KeyBinding::new(1, space, When::NotEditing, false).over_focused(OverFocused::Pointer),
            KeyBinding::new(2, enter, When::NotEditing, false),
            KeyBinding::new(3, space, When::NotEditing, false).focus_keys(true),
        ]);
        assert!(table.takes_over_pointer_focus());
        let at =
            |t: &Keymap, k, editing, control| t.find_at(crate::ROOT_ID, k, editing, control, false);
        // The keyboard focused the control: its own Space opens it, and
        // Return presses it, as without the option.
        assert_eq!(at(&table, space, false, true), KeyMatch::Fire(3));
        assert_eq!(at(&table, enter, false, true), KeyMatch::None);
        // A pointer focused it: the app's Space takes the key, over the
        // focus' own; Return, which does not ask, still presses it.
        let pointer = table.clone().with_pointer_focus(true);
        assert!(pointer.pointer_focus());
        assert_eq!(at(&pointer, space, false, true), KeyMatch::Fire(1));
        assert_eq!(at(&pointer, enter, false, true), KeyMatch::None);
        // No control focused, or a text field: as before.
        assert_eq!(at(&pointer, space, false, false), KeyMatch::Fire(3));
        assert_eq!(at(&pointer, space, true, true), KeyMatch::None);
        // `true` is the binding that comes after the views', which does
        // not ask how the focus came.
        let always = KeyBinding::new(4, space, When::NotEditing, false).over_focused(true);
        assert_eq!(always.over_focused, OverFocused::Always);
        assert!(always.comes_after_views());
        assert!(!Keymap::new(vec![always]).takes_over_pointer_focus());
        // A table where no binding asks.
        assert!(
            !Keymap::new(vec![KeyBinding::new(1, space, When::NotEditing, false)])
                .takes_over_pointer_focus()
        );
    }

    #[test]
    fn an_ineligible_pointer_override_leaves_space_to_the_focused_control() {
        let space = Keystroke::parse_with("space", false).unwrap();
        let focus = KeyBinding::new(1, space, When::Always, false)
            .in_window(7)
            .focus_keys(true);
        let pointer = KeyBinding::new(2, space, When::Always, false)
            .in_window(8)
            .over_focused(OverFocused::Pointer);
        let table = Keymap::new(vec![focus, pointer]).with_pointer_focus(true);
        assert_eq!(
            table.find_at(7, space, false, true, false),
            KeyMatch::Fire(1)
        );
        assert_eq!(
            table.find_at(8, space, false, true, false),
            KeyMatch::Fire(2)
        );

        assert!(!table.gives_way(&focus, |b| b.window.is_none_or(|w| w == 7)));
        assert!(table.gives_way(&focus, |_| true));
    }

    #[test]
    fn a_covered_focus_leaves_return_to_the_other_bindings() {
        let enter = Keystroke::parse_with("enter", true).unwrap();
        // A dialog's Return, then a menu button's under it, bound while
        // it has the focus.
        let table = Keymap::new(vec![
            KeyBinding::new(1, enter, When::NotEditing, false),
            KeyBinding::new(2, enter, When::NotEditing, false).focus_keys(true),
        ]);
        let find = |covered| {
            let focus = KeyFocus {
                covered,
                ..KeyFocus::default()
            };
            table.find_with(crate::ROOT_ID, enter, focus, false)
        };
        assert_eq!(find(false), KeyMatch::Fire(2));
        assert_eq!(find(true), KeyMatch::Fire(1));
    }

    #[test]
    fn shift_types_the_us_layouts_characters() {
        assert_eq!(shifted('8'), '*');
        assert_eq!(shifted('2'), '@');
        assert_eq!(shifted('/'), '?');
        assert_eq!(shifted('a'), 'A');
        assert_eq!(shifted('*'), '*');
    }

    #[test]
    fn keys_have_windows_virtual_key_codes_both_ways() {
        assert_eq!(Key::from_virtual_key(0x4B), Some(Key::Char('k')));
        assert_eq!(Key::from_virtual_key(0x31), Some(Key::Char('1')));
        assert_eq!(Key::from_virtual_key(0x74), Some(Key::F(5)));
        assert_eq!(Key::from_virtual_key(0xBF), Some(Key::Char('/')));
        assert_eq!(Key::from_virtual_key(0x62), Some(Key::Char('2')));
        assert_eq!(Key::from_virtual_key(0x10), None);
        assert_eq!(Key::from_virtual_key(0x6B), Some(Key::Char('+')));
        assert_eq!(Key::from_virtual_key(0x6D), Some(Key::Char('-')));
        assert_eq!(Key::from_virtual_key(0x6A), Some(Key::Char('*')));
        assert_eq!(Key::from_virtual_key(0x6F), Some(Key::Char('/')));
        // The keypad's keys share the main keyboard's characters; a key
        // turns back into the main keyboard's code.
        for vk in (0..=0xFF).filter(|vk| !(0x60..=0x6F).contains(vk)) {
            if let Some(key) = Key::from_virtual_key(vk) {
                assert_eq!(key.virtual_key(), Some(vk), "{key:?}");
            }
        }
        assert_eq!(Key::Char('?').virtual_key(), None);
        assert_eq!(Key::F(25).virtual_key(), None);
    }

    #[test]
    fn keys_have_hid_usages_and_android_key_codes_both_ways() {
        assert_eq!(Key::from_hid_usage(4), Some(Key::Char('a')));
        assert_eq!(Key::from_hid_usage(39), Some(Key::Char('0')));
        assert_eq!(Key::from_hid_usage(81), Some(Key::Down));
        assert_eq!(Key::from_hid_usage(56), Some(Key::Char('/')));
        assert_eq!(Key::from_hid_usage(88), Some(Key::Enter));
        assert_eq!(Key::from_hid_usage(104), Some(Key::F(13)));
        assert_eq!(Key::from_hid_usage(225), None);
        assert_eq!(Key::from_hid_usage(84), Some(Key::Char('/')));
        assert_eq!(Key::from_hid_usage(85), Some(Key::Char('*')));
        assert_eq!(Key::from_hid_usage(86), Some(Key::Char('-')));
        assert_eq!(Key::from_hid_usage(87), Some(Key::Char('+')));
        assert_eq!(Key::from_hid_usage(99), Some(Key::Char('.')));
        // The keypad's keys share the main keyboard's characters; a key
        // turns back into the main keyboard's usage.
        for usage in (0..=0xFF).filter(|u| !(84..=99).contains(u)) {
            if let Some(key) = Key::from_hid_usage(usage) {
                assert_eq!(key.hid_usage(), Some(usage), "{key:?}");
            }
        }
        assert_eq!(Key::from_android_keycode(29), Some(Key::Char('a')));
        assert_eq!(Key::from_android_keycode(7), Some(Key::Char('0')));
        assert_eq!(Key::from_android_keycode(20), Some(Key::Down));
        assert_eq!(Key::from_android_keycode(76), Some(Key::Char('/')));
        assert_eq!(Key::from_android_keycode(160), Some(Key::Enter));
        assert_eq!(Key::from_android_keycode(23), Some(Key::Enter));
        assert_eq!(Key::from_android_keycode(59), None);
        assert_eq!(Key::from_android_keycode(154), Some(Key::Char('/')));
        assert_eq!(Key::from_android_keycode(155), Some(Key::Char('*')));
        assert_eq!(Key::from_android_keycode(156), Some(Key::Char('-')));
        assert_eq!(Key::from_android_keycode(157), Some(Key::Char('+')));
        assert_eq!(Key::from_android_keycode(158), Some(Key::Char('.')));
        // The keypad's keys share the main keyboard's characters; a key
        // turns back into the main keyboard's code.
        for code in (0..=300).filter(|c| *c != 23 && *c != 160 && !(144..=158).contains(c)) {
            if let Some(key) = Key::from_android_keycode(code) {
                assert_eq!(key.android_keycode(), Some(code), "{key:?}");
            }
        }
    }

    fn parse(text: &str) -> Result<Keystroke, KeystrokeError> {
        Keystroke::parse(text, Os::MacOs)
    }

    fn stroke(ctrl: bool, alt: bool, shift: bool, cmd: bool, key: Key) -> Keystroke {
        Keystroke {
            modifiers: Modifiers {
                ctrl,
                alt,
                shift,
                cmd,
                alt_graph: false,
            },
            key,
        }
    }

    #[test]
    fn parses_keystrokes() {
        let c = |c| Key::Char(c);
        assert_eq!(parse("k"), Ok(stroke(false, false, false, false, c('k'))));
        assert_eq!(
            parse("cmd+shift+k"),
            Ok(stroke(false, false, true, true, c('k')))
        );
        assert_eq!(
            parse("ctrl+alt+enter"),
            Ok(stroke(true, true, false, false, Key::Enter))
        );
        assert_eq!(
            parse("cmd+-"),
            Ok(stroke(false, false, false, true, c('-')))
        );
        assert_eq!(parse("-"), Ok(stroke(false, false, false, false, c('-'))));
        assert_eq!(
            parse("cmd+="),
            Ok(stroke(false, false, false, true, c('=')))
        );
        assert_eq!(
            parse("space"),
            Ok(stroke(false, false, false, false, c(' ')))
        );
        assert_eq!(
            parse("f5"),
            Ok(stroke(false, false, false, false, Key::F(5)))
        );
        assert_eq!(
            parse("shift+/"),
            Ok(stroke(false, false, true, false, c('/')))
        );
        assert_eq!(
            parse("option+escape"),
            Ok(stroke(false, true, false, false, Key::Escape))
        );
        // `mod` is Command on Apple platforms, Control elsewhere.
        assert_eq!(parse("mod+k"), parse("cmd+k"));
        // Case does not matter, and a capital letter is not Shift.
        assert_eq!(parse("Mod+Shift+N"), parse("mod+shift+n"));
        assert_eq!(parse("CMD+K"), parse("cmd+k"));
        assert_eq!(parse("mod+K"), parse("mod+k"));
        assert_eq!(parse("Escape"), parse("escape"));
        assert_eq!(parse("F5"), parse("f5"));
        assert_eq!(parse("Ctrl+Plus"), parse("ctrl+="));
        assert_eq!(parse("cmdorctrl+k"), parse("meta+k"));
        assert_eq!(parse("mod+plus"), parse("mod+="));
        assert_eq!(parse("ctrl+minus"), parse("ctrl+-"));
        assert_eq!(parse("arrowup"), parse("up"));
        assert_eq!(parse("insert").unwrap().key, Key::Insert);
        assert_eq!(
            Keystroke::parse("mod+k", Os::Linux),
            Keystroke::parse("ctrl+k", Os::Linux)
        );
        assert_eq!(parse("mod+k").unwrap().to_string(), "cmd+k");
        assert_eq!(
            parse("shift+cmd+alt+ctrl+pagedown").unwrap().to_string(),
            "ctrl+alt+shift+cmd+pagedown"
        );
    }

    #[test]
    fn follows_the_browsers_platform() {
        // A browser resolves `mod` by the platform it runs on.
        assert!(apple_keys(Os::Web, true));
        assert!(!apple_keys(Os::Web, false));
        assert!(apple_keys(Os::MacOs, false));
        assert_eq!(
            Keystroke::parse_with("mod+k", true),
            Keystroke::parse("cmd+k", Os::MacOs)
        );
        assert_eq!(
            Keystroke::parse("mod+k", Os::Web),
            Keystroke::parse("ctrl+k", Os::Web)
        );
        // Literal modifiers stay what they say.
        assert_eq!(
            Keystroke::parse_with("ctrl+k", true),
            Keystroke::parse("ctrl+k", Os::Linux)
        );
    }

    #[test]
    fn labels_keystrokes() {
        let label = |t, os, apple| Keystroke::parse_with(t, apple).unwrap().label(os, apple);
        assert_eq!(label("mod+shift+l", Os::Web, true), "⇧⌘L");
        assert_eq!(label("mod+shift+l", Os::Web, false), "Ctrl+Shift+L");
        assert_eq!(label("mod+backspace", Os::MacOs, true), "⌘⌫");
        assert_eq!(label("ctrl+alt+enter", Os::Linux, false), "Ctrl+Alt+Enter");
        assert_eq!(label("cmd+space", Os::Windows, false), "Win+Space");
        assert_eq!(label("f5", Os::Web, true), "F5");
        assert_eq!(label("mod+/", Os::Web, false), "Ctrl+/");
        // Where Ctrl stands in for Command, the label shows Ctrl.
        let pressed = |t| {
            Keystroke::parse_with(t, true)
                .unwrap()
                .pressed(true)
                .label(Os::MacOs, true)
        };
        assert_eq!(pressed("mod+o"), "⌃O");
        assert_eq!(pressed("mod+shift+t"), "⌃⇧T");
        assert_eq!(pressed("ctrl+cmd+f"), "⌃⌘F");
    }

    #[test]
    fn explains_invalid_keystrokes() {
        let err = |t| parse(t).unwrap_err().0;
        assert_eq!(err(""), "invalid keystroke \"\": empty");
        assert!(err("mod+k mod+s").contains("one keystroke per binding"));
        assert!(err("cmd+").contains("no key after the modifiers"));
        assert!(err("hyper+k").contains("unknown modifier \"hyper\""));
        assert!(err("cmd+cmd+k").contains("\"cmd\" twice"));
        assert!(err("cmd+kk").contains("unknown key \"kk\""));
        assert!(err("mod-k").contains("join modifiers and the key with \"+\": \"mod+k\""));
        assert!(err("ctrl-shift-p").contains("\"ctrl+shift+p\""));
        assert!(err("mod--").contains("\"mod+-\""));
        // Hints suggest lowercase, whatever case the text was written in.
        assert!(err("Mod-K").contains("join modifiers and the key with \"+\": \"mod+k\""));
        assert!(err("CTRL++").contains("\"ctrl+plus\""));
        assert!(err("cmd+?").contains("write \"shift+/\""));
        assert!(err("mod++").contains("write the plus key as \"plus\": \"mod+plus\""));
        assert!(err("+").contains("\"plus\""));
        assert!(err("cmd+é").contains("US layout"));
        assert!(err("f25").contains("unknown key"));
        assert!(err("f05").contains("unknown key"));
        assert!(err("cmd++k").contains("an empty modifier"));
    }

    #[test]
    fn reserves_what_the_platform_keeps() {
        let reserved = |t, os| Keystroke::parse(t, os).unwrap().reserved(os).is_some();
        assert!(reserved("mod+q", Os::MacOs));
        assert!(reserved("cmd+alt+h", Os::MacOs));
        assert!(reserved("ctrl+cmd+f", Os::MacOs));
        assert!(!reserved("cmd+shift+q", Os::MacOs));
        assert!(!reserved("ctrl+q", Os::MacOs));
        assert!(!reserved("cmd+w", Os::MacOs));
        assert!(reserved("mod+q", Os::Linux));
        assert!(reserved("f11", Os::Linux));
        assert!(reserved("alt+f4", Os::Windows));
        assert!(!reserved("cmd+q", Os::Linux));
    }

    #[test]
    fn the_dev_reload_key() {
        let reloads = |t, os| Keystroke::parse(t, os).unwrap().reloads(os);
        assert!(reloads("mod+r", Os::MacOs));
        assert!(reloads("ctrl+r", Os::Windows));
        assert!(!reloads("ctrl+r", Os::MacOs));
        assert!(!reloads("mod+shift+r", Os::Linux));
    }

    #[test]
    fn text_inputs_keep_their_keys() {
        let edits = |t| parse(t).unwrap().edits_text();
        assert!(edits("k"));
        assert!(edits("shift+k"));
        assert!(edits("alt+k"));
        assert!(edits("escape"));
        assert!(edits("cmd+left"));
        assert!(edits("cmd+c"));
        assert!(edits("cmd+shift+z"));
        assert!(edits("ctrl+y"));
        assert!(edits("cmd+y"));
        assert!(!edits("cmd+k"));
        assert!(!edits("ctrl+shift+p"));
        assert!(!edits("f5"));
    }

    #[test]
    fn the_newest_binding_that_fires_wins() {
        let k = parse("cmd+k").unwrap();
        let e = parse("escape").unwrap();
        let map = Keymap::new(vec![
            KeyBinding::new(1, k, When::Auto, false),
            KeyBinding::new(2, e, When::Auto, true),
            KeyBinding::new(3, k, When::NotEditing, false),
        ]);
        assert_eq!(map.find(k, false, false), KeyMatch::Fire(3));
        assert_eq!(map.find(k, true, false), KeyMatch::Fire(1));
        assert_eq!(map.find(e, false, false), KeyMatch::Fire(2));
        assert_eq!(map.find(e, true, false), KeyMatch::None);
        assert_eq!(
            map.find(parse("cmd+j").unwrap(), false, false),
            KeyMatch::None
        );
        // A held key fires once, unless its binding repeats.
        assert_eq!(map.find(k, false, true), KeyMatch::Held);
        assert_eq!(map.find(e, false, true), KeyMatch::Fire(2));
        let always = Keymap::new(vec![KeyBinding::new(4, e, When::Always, false)]);
        assert_eq!(always.find(e, true, false), KeyMatch::Fire(4));
    }

    #[test]
    fn a_passing_binding_fires_and_leaves_the_key() {
        let tab = parse("tab").unwrap();
        let map = Keymap::new(vec![
            KeyBinding::new(1, tab, When::Auto, false).passing_through(true),
        ]);
        let found = map.find(tab, false, false);
        assert_eq!(found, KeyMatch::Notify(1));
        assert_eq!(found.fired(), Some(1));
        assert!(!found.consumed());
        // Its held key's repeats go on, unreported.
        assert_eq!(map.find(tab, false, true), KeyMatch::None);
        let repeating = Keymap::new(vec![
            KeyBinding::new(2, tab, When::Auto, true).passing_through(true),
        ]);
        assert_eq!(repeating.find(tab, false, true), KeyMatch::Notify(2));
        assert_eq!(KeyMatch::Fire(3).fired(), Some(3));
        assert!(KeyMatch::Fire(3).consumed() && KeyMatch::Held.consumed());
        assert_eq!(KeyMatch::Held.fired(), None);
    }
}
