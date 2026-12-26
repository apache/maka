//! `ShortcutInput`: records a keyboard shortcut (a settings page's "press
//! the keys for New Tab"), with no look of its own.
//!
//! A focusable view that captures every key while it has the focus
//! (`KeyCapture::All`, so the window's own keys such as F11's full screen
//! do not run) and turns the app's keymap off meanwhile
//! (`suspend_shortcuts`, so `on_key` and JS keymap bindings do not fire
//! on the keys the user presses to record). The next key pressed with its modifiers is the new value, as
//! `nsh/keymap` writes a keystroke (`ctrl+shift+t`, `cmd+k`, `f11`):
//!
//! - modifier keys alone change nothing: the recording waits for a key;
//! - Escape without modifiers ends the recording and keeps the value;
//! - Backspace or Delete without modifiers clears it (`onChange("")`);
//! - Tab and Shift+Tab without other modifiers move the focus as usual.
//!
//! A letter is the one the layout types on the key; digits and punctuation
//! are read from their physical position where the platform reports one
//! (`KeyEvent::code`), so Shift+1 is `shift+1`, not `!`. Keys the operating system keeps
//! for itself (Command+Tab, the Windows key's menus) never reach an app
//! and cannot be recorded.

use nsh_core::{
    KeyCapture, KeyEvent,
    keymap::{Key, Keystroke, Modifiers},
    prelude::*,
};

/// The props of [`ShortcutInput`].
#[derive(Debug, Clone, PartialEq, Props)]
pub struct ShortcutInputProps {
    /// The shortcut (controlled), a keystroke as `nsh/keymap` writes it
    /// (`"ctrl+shift+t"`); `""` for none. The app owns it and sets it in
    /// `onChange`. Without it the input keeps its own.
    pub value: Prop<Option<SharedString>>,
    /// The shortcut at first, while `value` is not set.
    pub default_value: Prop<Option<SharedString>>,
    /// What it shows while it holds no shortcut.
    pub placeholder: Prop<Option<SharedString>>,
    /// No focus and no recording; `disabled:` styles apply, and screen
    /// readers say it is dimmed.
    #[prop(default)]
    pub disabled: Prop<bool>,
    /// What screen readers say for it: the command the shortcut runs.
    pub accessibility_label: Prop<Option<SharedString>>,
}

/// The events of a [`ShortcutInput`].
#[derive(Debug, Clone, PartialEq, Event)]
pub enum ShortcutInputEvent {
    /// The user recorded a shortcut, or cleared it (`""`): the new
    /// keystroke text. A `value` the app passes is never reported.
    #[args(value)]
    Change(SharedString),
    /// The input took the keyboard focus: it records.
    Focus,
    /// The input lost the keyboard focus: it stops recording.
    Blur,
}

/// An input that records a keyboard shortcut: focused (a click, Tab), the
/// next key pressed with its modifiers is its value, the keystroke text
/// `nsh/keymap` takes (`ctrl+shift+t`), shown as menus show it (`⌃⇧T`,
/// `Ctrl+Shift+T`). While it has the focus every key is its own: the app's
/// shortcuts and the window's (F11) do not run. Escape stops recording,
/// Backspace clears the shortcut. It owns its behavior and leaves its look
/// to the app: `focus:` classes style it while it records, `data-empty:`
/// while it holds no shortcut, `disabled:` when disabled.
#[component]
pub fn ShortcutInput(props: ShortcutInputProps, cx: Scope<ShortcutInputEvent>) -> impl IntoElement {
    let own = signal(props.default_value.get_untracked().unwrap_or_default());
    let controlled = props.value;
    let current = move || controlled.get().unwrap_or_else(|| own.get());
    let this = element_ref();
    let focused = signal(false);
    let disabled = props.disabled;
    // Turning disabled while focused drops the keyboard focus immediately so
    // the input neither keeps recording nor re-suspends shortcuts when
    // re-enabled.
    effect(move || {
        if disabled.get() {
            untracked(move || {
                if focused.get() {
                    focused.set(false);
                    this.blur();
                    cx.emit(ShortcutInputEvent::Blur);
                }
            });
        }
    });
    // While it records, the app's shortcuts are off: the keys are its own.
    effect(move || {
        if focused.get() && !disabled.get() {
            nsh_core::element::suspend_shortcuts();
        }
    });
    let set = move |value: SharedString| {
        if controlled.get_untracked().is_none() {
            own.set(value.clone());
        }
        cx.emit(ShortcutInputEvent::Change(value));
    };
    view()
        .element_ref(&this)
        .focusable(move || !disabled.get())
        .disabled(disabled)
        .role(AccessibilityRole::Button)
        .optional_label(props.accessibility_label)
        .capture_keys(move || {
            if disabled.get() {
                KeyCapture::None
            } else {
                KeyCapture::All
            }
        })
        .project_data("empty", move || current().is_empty())
        // A click or tap starts recording.
        .on_press(move |_: &()| {
            if !disabled.get_untracked() {
                this.focus();
            }
        })
        .on_focus(move |_: &()| {
            if disabled.get_untracked() {
                this.blur();
                return;
            }
            if !focused.get_untracked() {
                focused.set(true);
                cx.emit(ShortcutInputEvent::Focus);
            }
        })
        .on_blur(move |_: &()| {
            if focused.get_untracked() {
                focused.set(false);
                cx.emit(ShortcutInputEvent::Blur);
            }
        })
        .on_key_down(move |e: &KeyEvent| {
            if e.repeat || disabled.get_untracked() {
                return;
            }
            match recorded(e) {
                Recorded::Stroke(stroke) => set(stroke.to_string().into()),
                Recorded::Clear => set(SharedString::default()),
                Recorded::Cancel => this.blur(),
                Recorded::Nothing => {}
            }
        })
        .child(text(move || {
            let value = current();
            if value.is_empty() {
                return props.placeholder.get().unwrap_or_default().to_string();
            }
            match Keystroke::parse_with(&value, apple_keys()) {
                Ok(stroke) => keystroke_label(stroke),
                Err(_) => value.to_string(),
            }
        }))
}

/// What a key down means to the recording.
#[derive(Debug, PartialEq)]
pub(crate) enum Recorded {
    /// The keystroke to record.
    Stroke(Keystroke),
    /// Backspace or Delete alone: no shortcut.
    Clear,
    /// Escape alone: stop recording.
    Cancel,
    /// A modifier alone, Tab, or a key with no keystroke.
    Nothing,
}

pub(crate) fn recorded(e: &KeyEvent) -> Recorded {
    // A letter is the one the layout puts on the key, as the keymap
    // matches it (Ctrl+A on AZERTY is `ctrl+a`); digits and punctuation
    // by position, so Shift+1 is `shift+1`, not `!`.
    let letter = {
        let mut chars = e.key.chars();
        match (chars.next(), chars.next()) {
            (Some(c), None) if c.is_ascii_alphabetic() => Some(Key::Char(c.to_ascii_lowercase())),
            _ => None,
        }
    };
    let Some(key) = letter
        .or_else(|| key_of(&e.code))
        .or_else(|| key_of_logical(&e.key))
    else {
        return Recorded::Nothing;
    };
    let m = e.modifiers;
    let modifiers = Modifiers {
        ctrl: m.ctrl,
        alt: m.alt,
        shift: m.shift,
        cmd: m.cmd,
        alt_graph: false,
    };
    let bare = !(m.ctrl || m.alt || m.shift || m.cmd);
    match key {
        Key::Escape if bare => Recorded::Cancel,
        Key::Backspace | Key::Delete if bare => Recorded::Clear,
        // Tab and Shift+Tab move the focus out, as from any control.
        Key::Tab if !(m.ctrl || m.alt || m.cmd) => Recorded::Nothing,
        key => Recorded::Stroke(Keystroke { modifiers, key }),
    }
}

/// The key at physical position `code` (the DOM's `KeyboardEvent.code`),
/// as the US layout names it.
fn key_of(code: &str) -> Option<Key> {
    if let Some(letter) = code.strip_prefix("Key") {
        let mut chars = letter.chars();
        if let (Some(c), None) = (chars.next(), chars.next())
            && c.is_ascii_alphabetic()
        {
            return Some(Key::Char(c.to_ascii_lowercase()));
        }
        return None;
    }
    if let Some(digit) = code.strip_prefix("Digit") {
        let mut chars = digit.chars();
        if let (Some(c), None) = (chars.next(), chars.next())
            && c.is_ascii_digit()
        {
            return Some(Key::Char(c));
        }
        return None;
    }
    Some(Key::Char(match code {
        "Minus" => '-',
        "Equal" => '=',
        "BracketLeft" => '[',
        "BracketRight" => ']',
        "Backslash" => '\\',
        "Semicolon" => ';',
        "Quote" => '\'',
        "Backquote" => '`',
        "Comma" => ',',
        "Period" => '.',
        "Slash" => '/',
        "Space" => ' ',
        // Named keys and modifiers are read from the logical key.
        _ => return None,
    }))
}

/// The key named `key` (the DOM's `KeyboardEvent.key`), for a source
/// without a physical code, and the named keys.
fn key_of_logical(key: &str) -> Option<Key> {
    Some(match key {
        "Enter" => Key::Enter,
        "Escape" => Key::Escape,
        "Tab" => Key::Tab,
        "Backspace" => Key::Backspace,
        "Delete" => Key::Delete,
        "Insert" => Key::Insert,
        "ArrowUp" => Key::Up,
        "ArrowDown" => Key::Down,
        "ArrowLeft" => Key::Left,
        "ArrowRight" => Key::Right,
        "Home" => Key::Home,
        "End" => Key::End,
        "PageUp" => Key::PageUp,
        "PageDown" => Key::PageDown,
        " " => Key::Char(' '),
        _ => {
            if let Some(n) = key.strip_prefix('F').and_then(|n| n.parse::<u8>().ok())
                && (1..=24).contains(&n)
            {
                return Some(Key::F(n));
            }
            let mut chars = key.chars();
            let (Some(c), None) = (chars.next(), chars.next()) else {
                // A modifier alone ("Shift", "Control"), or a key the
                // keymap cannot name.
                return None;
            };
            let c = unshifted(c.to_ascii_lowercase());
            if c.is_ascii_graphic() {
                Key::Char(c)
            } else {
                return None;
            }
        }
    })
}

/// The key typing `c` with Shift on the US layout (`!` is `1`), else `c`.
fn unshifted(c: char) -> char {
    const BASE: &[(char, char)] = &[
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
    BASE.iter()
        .find(|(s, _)| *s == c)
        .map_or(c, |&(_, base)| base)
}
