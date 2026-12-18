//! What the keys with no text and pastes send, as xterm sends them.

use super::TerminalModes;

/// The bytes of a bound key.
#[derive(Debug, Clone, Copy)]
pub(super) enum KeyBytes {
    /// The same in every mode.
    Fixed(&'static str),
    /// An arrow, Home or End: `ESC [ x`, or `ESC O x` in application
    /// cursor mode.
    Cursor(char),
    /// An arrow, Home or End with modifiers: `ESC [ 1 ; m x` (xterm's
    /// modifier parameter `m`, in every cursor mode).
    ModCursor(char, u8),
    /// Delete, Page Up or Page Down with modifiers: `ESC [ n ; m ~`.
    ModTilde(u8, u8),
    /// Alt with a letter: the letter after `ESC` (Meta).
    Meta(char),
}

impl KeyBytes {
    pub(super) fn encode(self, modes: TerminalModes) -> String {
        match self {
            KeyBytes::Fixed(s) => s.to_owned(),
            KeyBytes::Cursor(c) if modes.application_cursor => format!("\x1bO{c}"),
            KeyBytes::Cursor(c) => format!("\x1b[{c}"),
            KeyBytes::ModCursor(c, m) => format!("\x1b[1;{m}{c}"),
            KeyBytes::ModTilde(n, m) => format!("\x1b[{n};{m}~"),
            KeyBytes::Meta(c) => format!("\x1b{c}"),
        }
    }
}

const CTRL: [&str; 29] = [
    "\x01", "\x02", "\x03", "\x04", "\x05", "\x06", "\x07", "\x08", "\x09", "\x0a", "\x0b", "\x0c",
    "\x0d", "\x0e", "\x0f", "\x10", "\x11", "\x12", "\x13", "\x14", "\x15", "\x16", "\x17", "\x18",
    "\x19", "\x1a", "\x1b", "\x1c", "\x1d",
];

const CTRL_KEYS: [&str; 29] = [
    "ctrl+a", "ctrl+b", "ctrl+c", "ctrl+d", "ctrl+e", "ctrl+f", "ctrl+g", "ctrl+h", "ctrl+i",
    "ctrl+j", "ctrl+k", "ctrl+l", "ctrl+m", "ctrl+n", "ctrl+o", "ctrl+p", "ctrl+q", "ctrl+r",
    "ctrl+s", "ctrl+t", "ctrl+u", "ctrl+v", "ctrl+w", "ctrl+x", "ctrl+y", "ctrl+z", "ctrl+[",
    "ctrl+\\", "ctrl+]",
];

/// The function keys as xterm sends them: F1–F4 as `ESC O P`–`S`, the
/// rest as `ESC [ n ~`.
const FUNCTION_KEYS: [(&str, &str); 12] = [
    ("f1", "\x1bOP"),
    ("f2", "\x1bOQ"),
    ("f3", "\x1bOR"),
    ("f4", "\x1bOS"),
    ("f5", "\x1b[15~"),
    ("f6", "\x1b[17~"),
    ("f7", "\x1b[18~"),
    ("f8", "\x1b[19~"),
    ("f9", "\x1b[20~"),
    ("f10", "\x1b[21~"),
    ("f11", "\x1b[23~"),
    ("f12", "\x1b[24~"),
];

/// The modifier combinations of xterm's modifier parameter: 1 plus 1 for
/// Shift, 2 for Alt, 4 for Control.
const MODIFIERS: [(&str, u8); 7] = [
    ("shift+", 2),
    ("alt+", 3),
    ("shift+alt+", 4),
    ("ctrl+", 5),
    ("ctrl+shift+", 6),
    ("ctrl+alt+", 7),
    ("ctrl+shift+alt+", 8),
];

/// Every bound key and what it sends. `apple`: Control is free of the
/// app's shortcuts (Command is theirs), and Command's line editing keys
/// send what macOS terminals send ([`APPLE_LINE_EDITING`]); Option types
/// characters, so Option with a letter is not Meta. Elsewhere Ctrl+Q and
/// F11 stay the system's, Ctrl+Shift+C / V are the clipboard's, as in
/// terminals, and Alt with a letter sends it after `ESC`.
pub(super) fn bindings(apple: bool) -> Vec<(String, KeyBytes)> {
    use KeyBytes::*;
    let mut out: Vec<(String, KeyBytes)> = [
        ("enter", Fixed("\r")),
        ("backspace", Fixed("\x7f")),
        ("tab", Fixed("\t")),
        ("shift+tab", Fixed("\x1b[Z")),
        ("escape", Fixed("\x1b")),
        ("up", Cursor('A')),
        ("down", Cursor('B')),
        ("right", Cursor('C')),
        ("left", Cursor('D')),
        ("home", Cursor('H')),
        ("end", Cursor('F')),
        ("delete", Fixed("\x1b[3~")),
        ("pageup", Fixed("\x1b[5~")),
        ("pagedown", Fixed("\x1b[6~")),
        ("alt+left", Fixed("\x1bb")),
        ("alt+right", Fixed("\x1bf")),
        ("alt+backspace", Fixed("\x1b\x7f")),
    ]
    .into_iter()
    .map(|(keys, bytes)| (keys.to_owned(), bytes))
    .collect();
    for (keys, bytes) in CTRL_KEYS.iter().zip(CTRL) {
        if !apple && *keys == "ctrl+q" {
            continue;
        }
        out.push((keys.to_string(), Fixed(bytes)));
    }
    for (keys, bytes) in FUNCTION_KEYS {
        if !apple && keys == "f11" {
            continue;
        }
        out.push((keys.to_owned(), Fixed(bytes)));
    }
    for (prefix, m) in MODIFIERS {
        for (key, c) in [
            ("up", 'A'),
            ("down", 'B'),
            ("right", 'C'),
            ("left", 'D'),
            ("home", 'H'),
            ("end", 'F'),
        ] {
            // Alt+Left / Right keep readline's word moves (above).
            if prefix == "alt+" && (key == "left" || key == "right") {
                continue;
            }
            out.push((format!("{prefix}{key}"), ModCursor(c, m)));
        }
        for (key, n) in [("delete", 3), ("pageup", 5), ("pagedown", 6)] {
            out.push((format!("{prefix}{key}"), ModTilde(n, m)));
        }
    }
    if apple {
        out.extend(
            APPLE_LINE_EDITING
                .iter()
                .map(|&(keys, bytes)| (keys.to_owned(), Fixed(bytes))),
        );
    } else {
        out.extend(('a'..='z').map(|c| (format!("alt+{c}"), Meta(c))));
    }
    out
}

/// Bracketed paste's markers (mode 2004): the program reads what is
/// between them as typed text, not as commands.
const PASTE_START: &str = "\x1b[200~";
const PASTE_END: &str = "\x1b[201~";

/// The bytes of a paste: its line breaks as Enter's `\r`, between
/// bracketed paste's markers when the program asked for them. The markers
/// the text holds are dropped, so a pasted `ESC [ 201~` cannot end the
/// paste early and run what follows it as typed commands. They are dropped
/// outside bracketed mode too: the mode the emulator has read can trail the
/// program's. Each is dropped as it completes, so one that dropping another
/// joins up (`ESC [20` + marker + `0~`) goes too.
pub(super) fn encode_paste(text: &str, bracketed: bool) -> String {
    let mut out = String::with_capacity(text.len() + PASTE_START.len() + PASTE_END.len());
    if bracketed {
        out.push_str(PASTE_START);
    }
    let body = out.len();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                chars.next_if_eq(&'\n');
                out.push('\r');
            }
            '\n' => out.push('\r'),
            c => out.push(c),
        }
        // Both markers are the same length.
        if out.len() - body >= PASTE_END.len()
            && (out.ends_with(PASTE_START) || out.ends_with(PASTE_END))
        {
            out.truncate(out.len() - PASTE_END.len());
        }
    }
    if bracketed {
        out.push_str(PASTE_END);
    }
    out
}

/// Command's line editing keys on Apple platforms, sent as Ghostty sends
/// them, for the moves they make in a text field: Command+Backspace
/// deletes to the line's start (Ctrl+U), Command+Left and Command+Right go
/// to its start and end (Ctrl+A, Ctrl+E).
const APPLE_LINE_EDITING: [(&str, &str); 3] = [
    ("cmd+backspace", "\x15"),
    ("cmd+left", "\x01"),
    ("cmd+right", "\x05"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_keys_follow_the_mode() {
        let app = TerminalModes {
            application_cursor: true,
            ..Default::default()
        };
        assert_eq!(
            KeyBytes::Cursor('A').encode(TerminalModes::default()),
            "\x1b[A"
        );
        assert_eq!(KeyBytes::Cursor('A').encode(app), "\x1bOA");
    }

    #[test]
    fn command_edits_the_line_on_apple_platforms_only() {
        let sends = |apple: bool, keys: &str| {
            bindings(apple)
                .into_iter()
                .find(|(k, _)| *k == keys)
                .map(|(_, bytes)| bytes.encode(TerminalModes::default()))
        };
        assert_eq!(sends(true, "cmd+backspace").as_deref(), Some("\x15"));
        assert_eq!(sends(true, "cmd+left").as_deref(), Some("\x01"));
        assert_eq!(sends(true, "cmd+right").as_deref(), Some("\x05"));
        for keys in ["cmd+backspace", "cmd+left", "cmd+right"] {
            assert_eq!(sends(false, keys), None, "{keys} stays the system's");
        }
    }

    #[test]
    fn function_modified_and_meta_keys_send_what_xterm_sends() {
        let sends = |apple: bool, keys: &str| {
            bindings(apple)
                .into_iter()
                .find(|(k, _)| k == keys)
                .map(|(_, bytes)| bytes.encode(TerminalModes::default()))
        };
        assert_eq!(sends(false, "f1").as_deref(), Some("\x1bOP"));
        assert_eq!(sends(false, "f5").as_deref(), Some("\x1b[15~"));
        assert_eq!(sends(true, "f12").as_deref(), Some("\x1b[24~"));
        assert_eq!(sends(false, "f11"), None, "f11 stays the system's");
        assert_eq!(sends(false, "ctrl+left").as_deref(), Some("\x1b[1;5D"));
        assert_eq!(sends(false, "shift+up").as_deref(), Some("\x1b[1;2A"));
        assert_eq!(sends(true, "ctrl+shift+end").as_deref(), Some("\x1b[1;6F"));
        assert_eq!(sends(false, "alt+up").as_deref(), Some("\x1b[1;3A"));
        assert_eq!(sends(false, "shift+delete").as_deref(), Some("\x1b[3;2~"));
        assert_eq!(sends(false, "ctrl+pageup").as_deref(), Some("\x1b[5;5~"));
        assert_eq!(sends(false, "alt+left").as_deref(), Some("\x1bb"));
        assert_eq!(sends(false, "alt+b").as_deref(), Some("\x1bb"));
        assert_eq!(
            sends(true, "alt+b"),
            None,
            "Option types on Apple platforms"
        );
        assert_eq!(sends(false, "ctrl+[").as_deref(), Some("\x1b"));
        assert_eq!(sends(false, "ctrl+\\").as_deref(), Some("\x1c"));
        assert_eq!(sends(false, "ctrl+]").as_deref(), Some("\x1d"));
        assert_eq!(sends(true, "ctrl+[").as_deref(), Some("\x1b"));
        // The modifier parameter holds in application cursor mode.
        let app = TerminalModes {
            application_cursor: true,
            ..Default::default()
        };
        assert_eq!(KeyBytes::ModCursor('D', 5).encode(app), "\x1b[1;5D");
    }

    #[test]
    fn pastes_send_line_breaks_as_enter() {
        assert_eq!(encode_paste("a\r\nb\nc\rd", false), "a\rb\rc\rd");
        assert_eq!(encode_paste("ls\n", true), "\x1b[200~ls\r\x1b[201~");
        assert_eq!(encode_paste("", true), "\x1b[200~\x1b[201~");
    }

    #[test]
    fn pastes_drop_the_markers_they_hold() {
        // An end marker would end the paste and run the rest as typed.
        assert_eq!(
            encode_paste("echo hi\x1b[201~injected\r", true),
            "\x1b[200~echo hiinjected\r\x1b[201~"
        );
        assert_eq!(
            encode_paste("\x1b[200~a\x1b[201~", true),
            "\x1b[200~a\x1b[201~"
        );
        assert_eq!(encode_paste("a\x1b[201~b\x1b[200~", false), "ab");
        // Markers that dropping others joins up go too.
        assert_eq!(
            encode_paste("\x1b[20\x1b[20\x1b[201~1~0~x", true),
            "\x1b[200~x\x1b[201~"
        );
        assert_eq!(encode_paste("\x1b[20\x1b[201~1~", false), "");
    }

    #[test]
    fn pastes_keep_other_escapes() {
        assert_eq!(
            encode_paste("\x1b[A\x1b[200\x1b[2017~\x1b", true),
            "\x1b[200~\x1b[A\x1b[200\x1b[2017~\x1b\x1b[201~"
        );
    }

    #[test]
    fn every_key_parses() {
        for apple in [true, false] {
            let os = if apple {
                nsh_core::platform::Os::MacOs
            } else {
                nsh_core::platform::Os::Linux
            };
            let mut seen = std::collections::HashSet::new();
            for (keys, _) in bindings(apple) {
                let stroke = nsh_core::keymap::Keystroke::parse_with(&keys, apple).unwrap();
                assert!(stroke.reserved(os).is_none(), "{keys} is the system's");
                assert!(seen.insert(stroke), "{keys} is bound twice");
            }
        }
    }
}
