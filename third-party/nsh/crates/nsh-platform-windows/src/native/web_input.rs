//! `sendInput()` on WebView2: input the page sees as the user's own
//! (`isTrusted`), which injected scripts cannot give. A click goes through
//! the composition controller's `SendMouseInput`, as the user's mouse does;
//! keys and text through the page's DevTools protocol
//! (`Input.dispatchKeyEvent`), the browser's own key path, since a
//! composition-hosted page takes no window keyboard messages.

use nsh_core::WebKey;

/// One key's `Input.dispatchKeyEvent` fields, without its `type`.
#[derive(Debug, PartialEq)]
pub(super) struct KeyEvent {
    /// The DOM `key`.
    pub key: String,
    /// The DOM `code`: the US layout's key, empty for none.
    pub code: &'static str,
    /// The Windows virtual key (0: none).
    pub vk: u32,
    /// The text it types (empty: none).
    pub text: String,
    /// What it types without Shift.
    pub plain: String,
    /// Shift held.
    pub shift: bool,
}

impl KeyEvent {
    /// The protocol's parameters of its `kind` (`keyDown`, `keyUp`).
    pub(super) fn params(&self, kind: &str) -> String {
        let mut p = serde_json::json!({
            "type": kind,
            "key": self.key,
            "code": self.code,
            "windowsVirtualKeyCode": self.vk,
            "nativeVirtualKeyCode": self.vk,
            "modifiers": if self.shift { 8 } else { 0 },
        });
        if kind == "keyDown" && !self.text.is_empty() {
            p["text"] = self.text.clone().into();
            p["unmodifiedText"] = self.plain.clone().into();
        }
        p.to_string()
    }
}

/// The key typing `c` (`\n`: Return), on the US layout; a character no US
/// key types (`é`, CJK, emoji) comes as text alone (`code` empty).
pub(super) fn typing(c: char) -> KeyEvent {
    if c == '\n' || c == '\r' {
        return named(WebKey::Enter).expect("a known key");
    }
    if c == '\t' {
        return named(WebKey::Tab).expect("a known key");
    }
    let text = c.to_string();
    let Some((code, vk, plain, shift)) = us_key(c) else {
        return KeyEvent {
            key: text.clone(),
            code: "",
            vk: 0,
            plain: text.clone(),
            text,
            shift: false,
        };
    };
    KeyEvent {
        key: text.clone(),
        code,
        vk,
        text,
        plain: plain.to_string(),
        shift,
    }
}

/// A named key (`None`: one this backend does not know).
pub(super) fn named(key: WebKey) -> Option<KeyEvent> {
    let (name, code, vk, text) = match key {
        WebKey::Enter => ("Enter", "Enter", 0x0D, "\r"),
        WebKey::Tab => ("Tab", "Tab", 0x09, "\t"),
        WebKey::Escape => ("Escape", "Escape", 0x1B, ""),
        WebKey::Backspace => ("Backspace", "Backspace", 0x08, ""),
        _ => return None,
    };
    Some(KeyEvent {
        key: name.into(),
        code,
        vk,
        text: text.into(),
        plain: text.into(),
        shift: false,
    })
}

/// `c`'s key on the US layout: its DOM code, virtual key, what it types
/// without Shift, and whether Shift types `c`.
fn us_key(c: char) -> Option<(&'static str, u32, char, bool)> {
    const LETTERS: [&str; 26] = [
        "KeyA", "KeyB", "KeyC", "KeyD", "KeyE", "KeyF", "KeyG", "KeyH", "KeyI", "KeyJ", "KeyK",
        "KeyL", "KeyM", "KeyN", "KeyO", "KeyP", "KeyQ", "KeyR", "KeyS", "KeyT", "KeyU", "KeyV",
        "KeyW", "KeyX", "KeyY", "KeyZ",
    ];
    const DIGITS: [&str; 10] = [
        "Digit0", "Digit1", "Digit2", "Digit3", "Digit4", "Digit5", "Digit6", "Digit7", "Digit8",
        "Digit9",
    ];
    // Punctuation: (plain, shifted, code, virtual key).
    const PUNCTUATION: [(char, char, &str, u32); 11] = [
        ('`', '~', "Backquote", 0xC0),
        ('-', '_', "Minus", 0xBD),
        ('=', '+', "Equal", 0xBB),
        ('[', '{', "BracketLeft", 0xDB),
        (']', '}', "BracketRight", 0xDD),
        ('\\', '|', "Backslash", 0xDC),
        (';', ':', "Semicolon", 0xBA),
        ('\'', '"', "Quote", 0xDE),
        (',', '<', "Comma", 0xBC),
        ('.', '>', "Period", 0xBE),
        ('/', '?', "Slash", 0xBF),
    ];
    const SHIFTED_DIGITS: &str = ")!@#$%^&*(";
    match c {
        'a'..='z' => Some((
            LETTERS[(c as u8 - b'a') as usize],
            c.to_ascii_uppercase() as u32,
            c,
            false,
        )),
        'A'..='Z' => Some((
            LETTERS[(c as u8 - b'A') as usize],
            c as u32,
            c.to_ascii_lowercase(),
            true,
        )),
        '0'..='9' => Some((DIGITS[(c as u8 - b'0') as usize], c as u32, c, false)),
        ' ' => Some(("Space", 0x20, ' ', false)),
        _ => {
            if let Some(i) = SHIFTED_DIGITS.find(c) {
                let d = (b'0' + i as u8) as char;
                return Some((DIGITS[i], d as u32, d, true));
            }
            PUNCTUATION.iter().find_map(|&(plain, shifted, code, vk)| {
                if c == plain {
                    Some((code, vk, plain, false))
                } else if c == shifted {
                    Some((code, vk, plain, true))
                } else {
                    None
                }
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_us_keys() {
        let a = typing('A');
        assert_eq!(
            (a.code, a.vk, a.plain.as_str(), a.shift),
            ("KeyA", 0x41, "a", true)
        );
        let bang = typing('!');
        assert_eq!((bang.code, bang.vk, bang.shift), ("Digit1", 0x31, true));
        let q = typing('?');
        assert_eq!((q.code, q.plain.as_str(), q.shift), ("Slash", "/", true));
        let e = typing('é');
        assert_eq!((e.code, e.vk, e.text.as_str()), ("", 0, "é"));
        assert_eq!(Some(typing('\n')), named(WebKey::Enter));
    }

    #[test]
    fn makes_protocol_params() {
        let down: serde_json::Value = serde_json::from_str(&typing('b').params("keyDown")).unwrap();
        assert_eq!(down["type"], "keyDown");
        assert_eq!(down["text"], "b");
        assert_eq!(down["code"], "KeyB");
        let up: serde_json::Value = serde_json::from_str(&typing('b').params("keyUp")).unwrap();
        assert!(up.get("text").is_none());
        let esc: serde_json::Value =
            serde_json::from_str(&named(WebKey::Escape).unwrap().params("keyDown")).unwrap();
        assert!(esc.get("text").is_none());
        assert_eq!(esc["windowsVirtualKeyCode"], 0x1B);
    }
}
