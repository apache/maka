//! The app's keyboard shortcuts (`nsh/keymap`): the table the engine
//! mounts ([`MountItem::Keymap`](nsh_core::MountItem::Keymap)), matched on
//! every key down the window gets ([`crate::input::key`]): after the dialogs
//! the surface shows, before the focused field, selectable text, navigation
//! and scroll views. A key that fires a binding is consumed and reported to
//! JS with the root's `KeyCommand` event; JS runs the handler afterwards.
//! Only a key whose message `TranslateMessage` actually translated has
//! characters to remove ([`KeyEvent::translated`]): an untranslated key (a
//! captured private message, input synthesized inside the backend) made
//! none, and none are taken for it.
//!
//! Keys are matched by virtual key code: letters and digits are the same
//! on every layout (a Cyrillic layout's keys have the US layout's codes),
//! punctuation by the US layout's `VK_OEM_*` keys. A key no binding takes
//! is typed text for the bindings of typed characters (a list's
//! typeahead, [`Keymap::find_typed`]): the character `TranslateMessage`
//! queued for it (`WM_CHAR`), as the layout in use types it.

use std::{cell::RefCell, rc::Rc, sync::Arc};

use nsh_core::{
    EventKind, EventPayload, NodeId, PayloadValue, ROOT_ID,
    keymap::{Key, KeyFocus, KeyMatch, Keymap, Keystroke, Modifiers},
    platform::Os,
};
use windows::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{
        MSG, PM_NOREMOVE, PM_REMOVE, PeekMessageW, WM_CHAR, WM_DEADCHAR, WM_SYSCHAR,
    },
};

use crate::{input::KeyEvent, surface::Surface};

/// A surface's table, while it has bindings.
#[derive(Default)]
pub(crate) struct KeymapState {
    table: RefCell<Option<Arc<Keymap>>>,
}

/// `MountItem::Keymap`: replaces the surface's table.
pub(crate) fn set(surface: &Surface, keymap: Arc<Keymap>) {
    *surface.keymap.table.borrow_mut() = (!keymap.is_empty()).then_some(keymap);
}

/// Drops the table (the app stopped).
pub(crate) fn clear(surface: &Surface) {
    surface.keymap.table.borrow_mut().take();
}

/// A key down: whether one of the bindings consumes it (it fired one, or,
/// held, repeats one). A binding passing the key through fires and leaves
/// it to the window.
pub(crate) fn key(surface: &Rc<Surface>, event: &KeyEvent) -> bool {
    let Some(table) = surface.keymap.table.borrow().clone() else {
        return false;
    };
    let keystroke = keystroke(event);
    // The dev host's Ctrl+R reloads, whatever the app binds.
    if cfg!(feature = "dev") && keystroke.is_some_and(|k| k.reloads(Os::Windows)) {
        return false;
    }
    // Only the bindings of the window the key is in (and JS's) take it.
    let window = surface.input_root().id();
    // Flush RichEdit notifications still waiting on `NOTES_LATER` (such as a
    // TSF/IME commit outside a window message) so `ChangeText` / `Composition`
    // / `Selection` reach the engine ahead of `KeyCommand`.
    crate::text_input::flush_focused_in(surface, window);
    if crate::text_input::composing_focused_in(surface, window) {
        return false;
    }
    // A secure field (a password) keeps the characters typed into it:
    // no binding takes them or hears them (nsh#6800).
    if types_secret(surface, window, event, keystroke) {
        return false;
    }
    let focus = key_focus(surface, window);
    let found = keystroke.map_or(KeyMatch::None, |keystroke| {
        table.find_with(window, keystroke, focus, event.repeat)
    });
    // Copy and Select All act on the text selected around a focused field
    // (an Editor's sink) rather than by the focus' bindings of their keys:
    // the user selected it after the field's own text (nsh#6663). A key the
    // field edits or selects by (typing, Shift+Left, the editor's own
    // bindings) makes the field's text the newer: the selection around it
    // goes.
    if keystroke.is_some() && crate::text_input::copies_around(surface, window) {
        let field = crate::text_input::focused_in(surface, window);
        let m = event.modifiers;
        let is_unmatched_shifted_copy =
            found == KeyMatch::None && m.ctrl && m.shift && !m.alt && !m.meta && event.vk == 0x43;
        let focus_binding = found
            .fired()
            .is_some_and(|id| table.bindings().iter().any(|b| b.id == id && b.for_focus));
        let document_copy = focus_binding
            && event.vk == 0x43
            && field.is_some_and(|view| {
                view.state()
                    .props
                    .accessibility
                    .value
                    .as_ref()
                    .and_then(|value| value.text_selection)
                    .is_some_and(|(start, end)| start != end)
            });
        if (matches!(found, KeyMatch::Fire(_)) && is_text_command(event) && !document_copy)
            || is_unmatched_shifted_copy
        {
            let done =
                crate::text::key(surface, event) || crate::selectable_view::key(surface, event);
            if done && event.translated {
                drop_char(surface, window);
            }
            return done;
        }
        let edits =
            focus_binding || (found.fired().is_none() && !crate::keyboard::holds_shortcut(event));
        if edits && !is_text_command(event) {
            crate::text::clear_selected();
            crate::selectable_view::clear();
        }
    }
    if let Some(id) = found.fired() {
        surface.event(
            ROOT_ID,
            EventKind::KeyCommand,
            EventPayload::Value(PayloadValue::Number(id as f64)),
        );
        if keystroke.is_some_and(|k| k.key != Key::Escape) && found.consumed() {
            crate::text_input::arm(surface);
        }
    }
    let found = match found {
        KeyMatch::None if table.takes_typed() => typed(surface, &table, event, window, focus),
        found => found,
    };
    if found.consumed() && event.translated {
        // Only characters this key's translation made may go: a key that
        // was never translated (a captured private message, input
        // synthesized in the backend) queued none, and anything found
        // would be someone else's.
        drop_char(surface, window);
    }
    found.consumed()
}

/// Whether keyboard focus in `window` is currently inside an editing or hosted
/// surface (text input, IME host, focusable hosted view, or focused WebView2).
pub(crate) fn is_editing(surface: &Surface, window: NodeId) -> bool {
    crate::text_input::focused_in(surface, window).is_some()
        || crate::text_input::ime_focused_in(surface, window).is_some()
        || crate::keyboard::focused_is_hosted(surface, window)
        || crate::native::web_focused_in(surface, window)
}

/// Where the keyboard focus is in `window` as a key is matched against
/// the surface's bindings.
fn key_focus(surface: &Surface, window: NodeId) -> KeyFocus {
    let editing = is_editing(surface, window);
    // Return and Space press a focused control: a binding of the focus
    // takes them first, any other leaves them to the control
    // (`crate::keyboard::activate`).
    let control = !editing && crate::keyboard::focused_control(surface).is_some();
    let covered = crate::keyboard::focus_covered(surface, window);
    let mut focus = KeyFocus::default();
    focus.editing = editing;
    focus.control = control;
    focus.covered = covered;
    focus
}

/// Whether key-down `event` (read as `stroke`) types into a secure text
/// field that has the keyboard focus in `window`: a character (including
/// Space and keypad characters), or Backspace or Delete, with no shortcut
/// modifier held (plain, Shift, or AltGr typing a character). Such a key is
/// the field's alone, whatever the bindings ask (`when: "always"`, a
/// binding passing its key through, or typed-character bindings): a
/// password's characters never reach the app's keymap (nsh#6800). Shortcuts
/// (`Ctrl`, `Alt`, `Win`, and `Ctrl+Alt` keys that type no character) and
/// the keys that type nothing (Return, Escape, Tab, arrows, function keys)
/// keep their bindings. A key no US key matches (`stroke` none) types.
///
/// Only NSH's own windowless RichEdit `secureTextEntry` input delivers keys
/// through the surface window's procedure: a `NativeComponent` child `HWND`
/// (such as a Win32 `EDIT` or `RICHEDIT` password control) receives its
/// `WM_KEYDOWN` directly from Win32 and never enters [`key`].
fn types_secret(
    surface: &Surface,
    window: NodeId,
    event: &KeyEvent,
    stroke: Option<Keystroke>,
) -> bool {
    if !crate::text_input::secure_focused_in(surface, window) {
        return false;
    }
    let m = event.modifiers;
    let alt_gr_types = m.ctrl
        && m.alt
        && !m.meta
        && !event.sys
        && event.vk != VK_PROCESSKEY
        && ((event.translated && has_queued_typed_char(surface, window))
            || crate::keyboard::alt_graph(event));
    secret_key(m, stroke, alt_gr_types)
}

/// Whether a key down with `modifiers` and US `stroke` types into a secure
/// text field (`alt_gr_types`: `Ctrl+Alt` produced a typed character or dead
/// key on the active layout's AltGr level).
fn secret_key(
    modifiers: crate::input::Modifiers,
    stroke: Option<Keystroke>,
    alt_gr_types: bool,
) -> bool {
    let types_char = stroke.is_none_or(|k| matches!(k.key, Key::Char(_)));
    if alt_gr_types && types_char {
        return true;
    }
    let shortcut = modifiers.ctrl || modifiers.alt || modifiers.meta;
    let types = types_char || matches!(stroke.map(|k| k.key), Some(Key::Backspace | Key::Delete));
    !shortcut && types
}

/// Whether `TranslateMessage` queued a typed character (printable `WM_CHAR`,
/// high UTF-16 surrogate, or dead-key `WM_DEADCHAR`) for `window`.
pub(crate) fn has_queued_typed_char(surface: &Surface, window: NodeId) -> bool {
    let Some(hwnd) = keyboard_window(surface, window) else {
        return false;
    };
    let mut msg = MSG::default();
    // SAFETY: a look at this thread's queue (no removal), with a local out
    // value.
    let char_queued = unsafe { PeekMessageW(&mut msg, Some(hwnd), WM_CHAR, WM_CHAR, PM_NOREMOVE) };
    if char_queued.as_bool() {
        let unit = msg.wParam.0 as u16;
        if (0xD800..0xDC00).contains(&unit) || typed_text(unit).is_some() {
            return true;
        }
    }
    // SAFETY: as above.
    unsafe { PeekMessageW(&mut msg, Some(hwnd), WM_DEADCHAR, WM_DEADCHAR, PM_NOREMOVE) }.as_bool()
}

/// Whether `event` is Copy's or Select All's key (Ctrl+C, Ctrl+Insert,
/// Ctrl+A), which selected text answers ([`crate::text::key`],
/// [`crate::selectable_view::key`]).
fn is_text_command(event: &KeyEvent) -> bool {
    const VK_A: u16 = 0x41;
    const VK_C: u16 = 0x43;
    const VK_INSERT: u16 = 0x2D;
    let m = event.modifiers;
    m.ctrl && !m.shift && !m.alt && !m.meta && matches!(event.vk, VK_A | VK_C | VK_INSERT)
}

/// What the bindings of typed characters do with a key no binding took:
/// its text is the character `TranslateMessage` queued for it, still in
/// the queue. A key it did not translate, a dead key (`WM_DEADCHAR`) and a
/// key an input method composes (`VK_PROCESSKEY`: the IME takes it and
/// queues no `WM_CHAR` for it) type none. AltGr is Ctrl+Alt here: with
/// both held, a key that types a character typed it on the layout's AltGr
/// level. Reports the binding it fires.
fn typed(
    surface: &Surface,
    table: &Keymap,
    event: &KeyEvent,
    window: NodeId,
    focus: KeyFocus,
) -> KeyMatch {
    if !event.translated || event.sys || event.vk == VK_PROCESSKEY {
        return KeyMatch::None;
    }
    let Some(hwnd) = keyboard_window(surface, window) else {
        return KeyMatch::None;
    };
    let mut msg = MSG::default();
    // SAFETY: a look at this thread's queue (no removal), with a local out
    // value.
    let queued = unsafe { PeekMessageW(&mut msg, Some(hwnd), WM_CHAR, WM_CHAR, PM_NOREMOVE) };
    let Some(text) = queued
        .as_bool()
        .then(|| typed_text(msg.wParam.0 as u16))
        .flatten()
    else {
        return KeyMatch::None;
    };
    let found = table.find_typed(
        window,
        &text,
        typed_modifiers(event.modifiers),
        focus,
        event.repeat,
        false,
    );
    if let KeyMatch::Fire(id) = found {
        surface.event(
            ROOT_ID,
            EventKind::KeyCommand,
            nsh_core::keymap::typed_payload(id, &text),
        );
    }
    found
}

/// `VK_PROCESSKEY`: a key the input method took.
pub(crate) const VK_PROCESSKEY: u16 = 0xE5;

/// The text of a `WM_CHAR`'s UTF-16 unit: none for a control character
/// (Ctrl+A's 0x01, Return) or half of a surrogate pair (a character
/// beyond the BMP comes as two messages; only the first is in view).
fn typed_text(unit: u16) -> Option<String> {
    char::from_u32(u32::from(unit))
        .filter(|c| !c.is_control())
        .map(String::from)
}

/// The modifiers of typed text: Ctrl+Alt is AltGr (Windows reports the
/// AltGr key as both).
fn typed_modifiers(m: crate::input::Modifiers) -> Modifiers {
    Modifiers {
        ctrl: m.ctrl,
        alt: m.alt,
        shift: m.shift,
        cmd: m.meta,
        alt_graph: m.ctrl && m.alt,
    }
}

/// Removes the character `TranslateMessage` queued for the consumed key,
/// including the trailing low surrogate when it produced a UTF-16 surrogate
/// pair.
pub(crate) fn drop_char(surface: &Surface, window: NodeId) {
    let Some(hwnd) = keyboard_window(surface, window) else {
        return;
    };
    for kind in [WM_CHAR, WM_SYSCHAR] {
        let mut msg = MSG::default();
        // SAFETY: a plain call with a local out value, for a window of
        // this thread.
        let removed = unsafe { PeekMessageW(&mut msg, Some(hwnd), kind, kind, PM_REMOVE) };
        if !removed.as_bool() || !matches!(msg.wParam.0 as u16, 0xD800..=0xDBFF) {
            continue;
        }
        let mut next = MSG::default();
        // SAFETY: a look at this thread's queue (no removal), with a local
        // out value, for a window of this thread.
        let queued = unsafe { PeekMessageW(&mut next, Some(hwnd), kind, kind, PM_NOREMOVE) };
        if queued.as_bool() && matches!(next.wParam.0 as u16, 0xDC00..=0xDFFF) {
            // SAFETY: removes the low surrogate just inspected for this
            // window on this thread.
            let _ = unsafe { PeekMessageW(&mut next, Some(hwnd), kind, kind, PM_REMOVE) };
        }
    }
}

/// `TranslateMessage` posts to the key's window. Focus can already be
/// elsewhere by dispatch. A null HWND would search the whole thread.
pub(crate) fn keyboard_window(surface: &Surface, window: NodeId) -> Option<HWND> {
    let hwnd = if window == ROOT_ID {
        surface.display_hwnd()
    } else {
        crate::app_window::hwnd_of(surface, window)?
    };
    (!hwnd.is_invalid()).then_some(hwnd)
}

/// The shortcut stroke shared by bindings and key captures.
pub(crate) fn keystroke(event: &KeyEvent) -> Option<Keystroke> {
    let mut modifiers = event.modifiers.core();
    modifiers.alt_graph = crate::keyboard::alt_graph(event);
    virtual_keystroke(event.vk, modifiers)
}

/// The keystroke of virtual key code `vk` with `modifiers` held, as a
/// binding names it. Bindings name keys by the US layout's characters, so
/// a character typed with Shift there is `shift+` its key: the keypad's
/// `+` and `*` are `shift+=` and `shift+8`, as on the main keyboard
/// (`"+"` is no valid binding).
fn virtual_keystroke(vk: u16, mut modifiers: Modifiers) -> Option<Keystroke> {
    let key = match key_of(vk)? {
        Key::Char('+') => {
            modifiers.shift = true;
            Key::Char('=')
        }
        Key::Char('*') => {
            modifiers.shift = true;
            Key::Char('8')
        }
        key => key,
    };
    Some(Keystroke { modifiers, key })
}

/// The key of virtual key code `vk` (`VK_*`).
fn key_of(vk: u16) -> Option<Key> {
    Key::from_virtual_key(vk)
}

#[cfg(test)]
mod tests {
    use nsh_core::keymap::Key;

    #[test]
    fn virtual_keys() {
        assert_eq!(super::key_of(0x4B), Some(Key::Char('k')));
        assert_eq!(super::key_of(0x31), Some(Key::Char('1')));
        assert_eq!(super::key_of(0x74), Some(Key::F(5)));
        assert_eq!(super::key_of(0xBF), Some(Key::Char('/')));
        assert_eq!(super::key_of(0x10), None);
    }

    /// The keypad's operators match the bindings the main keyboard's
    /// characters do: `+` is `shift+=`, `*` is `shift+8`, and `-`, `/`
    /// and `.` are themselves (#4408).
    #[test]
    fn keypad_operators_match_their_bindings() {
        use nsh_core::keymap::{Keystroke, Modifiers};
        let stroke = |vk| super::virtual_keystroke(vk, Modifiers::default());
        let parse = |s| Some(Keystroke::parse_with(s, false).unwrap());
        assert_eq!(stroke(0x6B), parse("shift+="));
        assert_eq!(stroke(0x6A), parse("shift+8"));
        assert_eq!(stroke(0x6D), parse("-"));
        assert_eq!(stroke(0x6F), parse("/"));
        assert_eq!(stroke(0x6E), parse("."));
    }

    /// A `WM_CHAR` unit's text keeps its case and layout; control
    /// characters and lone surrogates are none.
    #[test]
    fn typed_text() {
        assert_eq!(super::typed_text(u16::from(b'A')).as_deref(), Some("A"));
        assert_eq!(super::typed_text(0xE9).as_deref(), Some("\u{e9}"));
        assert_eq!(super::typed_text(0x436).as_deref(), Some("\u{436}"));
        assert_eq!(super::typed_text(0x01), None);
        assert_eq!(super::typed_text(0x0D), None);
        assert_eq!(super::typed_text(0xD83D), None);
    }

    /// Ctrl+Alt is AltGr; Ctrl alone is not.
    #[test]
    fn typed_modifiers() {
        let m = |ctrl, alt| crate::input::Modifiers {
            ctrl,
            alt,
            ..Default::default()
        };
        assert!(super::typed_modifiers(m(true, true)).alt_graph);
        assert!(!super::typed_modifiers(m(true, false)).alt_graph);
        assert!(!super::typed_modifiers(m(false, true)).alt_graph);
    }

    /// Secure-field key classification: typed characters (including Space,
    /// Shift, keypad digits/operators, non-US keys, and AltGr characters),
    /// Backspace and Delete stay in the field; Ctrl/Alt/Win shortcuts,
    /// non-typing Ctrl+Alt shortcuts and non-typing keys keep their bindings.
    #[test]
    fn secret_key_classification() {
        use crate::input::Modifiers as M;
        let stroke = |vk: u16, m: M| super::virtual_keystroke(vk, m.core());
        let plain = M::default();
        let shift = M {
            shift: true,
            ..plain
        };
        let ctrl = M {
            ctrl: true,
            ..plain
        };
        let alt = M { alt: true, ..plain };
        let meta = M {
            meta: true,
            ..plain
        };
        let ctrl_alt = M {
            ctrl: true,
            alt: true,
            ..plain
        };

        // Plain & shifted characters, Space, Backspace, Delete, keypad, non-US keys.
        for vk in [
            0x41, // A
            0x51, // Q
            0x31, // 1
            0x20, // Space
            0xBA, // ;
            0xBF, // /
            0x08, // Backspace
            0x2E, // Delete
            0x60, // Numpad 0
            0x69, // Numpad 9
            0x6A, // Numpad *
            0x6B, // Numpad +
            0x6D, // Numpad -
            0x6E, // Numpad .
            0x6F, // Numpad /
            0xE2, // VK_OEM_102 (non-US key, stroke is None)
            0xDF, // VK_OEM_8 (non-US key, stroke is None)
        ] {
            assert!(
                super::secret_key(plain, stroke(vk, plain), false),
                "plain vk {vk:#x} should be kept in a secure field"
            );
            assert!(
                super::secret_key(shift, stroke(vk, shift), false),
                "shift vk {vk:#x} should be kept in a secure field"
            );
        }

        // Ctrl, Alt and Win shortcuts keep their bindings.
        for (label, m) in [("ctrl", ctrl), ("alt", alt), ("meta", meta)] {
            for vk in [0x4B, 0x56, 0x20, 0x08, 0x2E, 0x0D] {
                assert!(
                    !super::secret_key(m, stroke(vk, m), false),
                    "{label}+vk {vk:#x} should remain a shortcut"
                );
            }
        }

        // AltGr typing a character stays in the field; a Ctrl+Alt shortcut that
        // types nothing (or is on a non-char key) keeps its binding.
        assert!(super::secret_key(ctrl_alt, stroke(0x51, ctrl_alt), true));
        assert!(super::secret_key(ctrl_alt, stroke(0xE2, ctrl_alt), true));
        assert!(!super::secret_key(ctrl_alt, stroke(0x4B, ctrl_alt), false));
        for vk in [0x1B, 0x74, 0x25, 0x08, 0x2E] {
            assert!(
                !super::secret_key(ctrl_alt, stroke(vk, ctrl_alt), true),
                "ctrl+alt non-char vk {vk:#x} should remain a shortcut"
            );
        }

        // Keys that type nothing keep their bindings.
        for vk in [
            0x0D, // Return
            0x1B, // Escape
            0x09, // Tab
            0x2D, // Insert
            0x25, // Left
            0x26, // Up
            0x27, // Right
            0x28, // Down
            0x24, // Home
            0x23, // End
            0x21, // PageUp
            0x22, // PageDown
            0x70, // F1
            0x74, // F5
            0x7B, // F12
        ] {
            assert!(
                !super::secret_key(plain, stroke(vk, plain), false),
                "plain non-typing vk {vk:#x} should keep its binding"
            );
            assert!(
                !super::secret_key(shift, stroke(vk, shift), false),
                "shift non-typing vk {vk:#x} should keep its binding"
            );
        }
    }

    fn apply(surface: &std::rc::Rc<crate::surface::Surface>, items: &[nsh_core::MountItem]) {
        for item in items {
            surface.mounter.borrow_mut().apply(surface, item);
        }
    }

    fn test_surface() -> std::rc::Rc<crate::surface::Surface> {
        let surface = crate::surface::Surface::new(nsh_core::platform::Environment::default());
        surface.root.state_mut().frame = crate::geom::rect(0.0, 0.0, 400.0, 400.0);
        surface.record_events();
        surface
    }

    fn mount_view(
        surface: &std::rc::Rc<crate::surface::Surface>,
        id: nsh_core::NodeId,
        kind: nsh_core::ViewKind,
        focusable: Option<bool>,
        pressable: bool,
    ) -> crate::view::NshView {
        use nsh_core::{EventKind, EventMask, MountItem, ROOT_ID, ViewProps};
        apply(
            surface,
            &[
                MountItem::Create { id, kind },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: id,
                    before: None,
                },
                MountItem::Frame {
                    id,
                    frame: crate::geom::rect(0.0, 0.0, 100.0, 40.0),
                },
            ],
        );
        let view = surface.view(id).expect("mounted view");
        let mut props: ViewProps = (*view.state().props).clone();
        props.focusable = focusable;
        apply(
            surface,
            &[MountItem::ViewProps {
                id,
                props: Box::new(props),
            }],
        );
        if pressable {
            let mut events = EventMask::default();
            events.set(EventKind::Press, true);
            apply(surface, &[MountItem::Events { id, events }]);
        }
        view
    }

    fn key_down(vk: u16, translated: bool) -> crate::input::KeyEvent {
        crate::input::KeyEvent {
            vk,
            down: true,
            repeat: false,
            modifiers: crate::input::Modifiers::default(),
            scan: 0,
            extended: false,
            sys: false,
            translated,
            time: None,
        }
    }

    #[test]
    fn covered_control_behind_modal_yields_return_to_modal() {
        use std::sync::Arc;

        use nsh_core::{
            EventKind, EventPayload, ModalAnimation, ModalConfig, PayloadValue, ROOT_ID, ViewKind,
            keymap::{KeyBinding, Keymap, Keystroke, When},
            platform::Os,
        };

        let surface = test_surface();
        let button = mount_view(&surface, 2, ViewKind::View, None, true);
        let enter = Keystroke::parse("enter", Os::Windows).unwrap();
        let modal_binding = KeyBinding::new(1, enter, When::NotEditing, false);
        let focus_binding = KeyBinding::new(2, enter, When::NotEditing, false).focus_keys(true);
        super::set(
            &surface,
            Arc::new(Keymap::new(vec![modal_binding, focus_binding])),
        );

        assert!(crate::keyboard::focus_control(&surface, &button));
        let focus = super::key_focus(&surface, ROOT_ID);
        assert!(!focus.editing);
        assert!(focus.control);
        assert!(!focus.covered);
        let _ = surface.take_events();
        assert!(super::key(&surface, &key_down(0x0D, false)));
        assert_eq!(
            surface.take_events(),
            vec![(
                ROOT_ID,
                EventKind::KeyCommand,
                EventPayload::Value(PayloadValue::Number(2.0)),
            )]
        );

        let modal = crate::view::NshView::new(4, ViewKind::Modal);
        modal.state_mut().frame = crate::geom::rect(0.0, 0.0, 400.0, 400.0);
        crate::navigation::modal_config(
            &surface,
            &modal,
            &ModalConfig {
                animation: ModalAnimation::None,
                ..Default::default()
            },
        );
        crate::navigation::present(&surface, &modal);
        assert!(crate::keyboard::focused_in(&surface, ROOT_ID).is_none());

        // Simulate focus landing on a control behind the open modal.
        assert!(crate::keyboard::focus_control(&surface, &button));
        assert!(crate::keyboard::focus_covered(&surface, ROOT_ID));
        assert!(crate::keyboard::focused_control(&surface).is_none());
        let focus = super::key_focus(&surface, ROOT_ID);
        assert!(!focus.editing);
        assert!(!focus.control);
        assert!(focus.covered);
        let _ = surface.take_events();

        assert!(super::key(&surface, &key_down(0x0D, false)));
        assert_eq!(
            surface.take_events(),
            vec![(
                ROOT_ID,
                EventKind::KeyCommand,
                EventPayload::Value(PayloadValue::Number(1.0)),
            )]
        );
        assert!(!crate::keyboard::activate(&surface, &key_down(0x0D, false)));
        assert!(surface.take_events().is_empty());
    }

    #[test]
    fn hosted_native_views_are_editing() {
        use std::sync::Arc;

        use nsh_core::{
            EventKind, EventPayload, PayloadValue, ROOT_ID, ViewKind,
            keymap::{KeyBinding, Keymap, Keystroke, When},
            platform::Os,
        };

        let surface = test_surface();
        let web = mount_view(&surface, 2, ViewKind::WebView, None, true);
        let focusable_native = mount_view(&surface, 3, ViewKind::Native, Some(true), true);
        let plain_native = mount_view(&surface, 4, ViewKind::Native, None, true);

        let k = Keystroke::parse("k", Os::Windows).unwrap();
        let m = Keystroke::parse("m", Os::Windows).unwrap();
        super::set(
            &surface,
            Arc::new(Keymap::new(vec![
                KeyBinding::new(1, k, When::NotEditing, false),
                KeyBinding::new(2, m, When::Always, false),
            ])),
        );

        for hosted in [&web, &focusable_native] {
            assert!(crate::keyboard::focus_control(&surface, hosted));
            assert!(crate::keyboard::focused_is_hosted(&surface, ROOT_ID));
            assert!(crate::keyboard::focused_control(&surface).is_none());
            let focus = super::key_focus(&surface, ROOT_ID);
            assert!(focus.editing);
            assert!(!focus.control);
            assert!(!focus.covered);
            let _ = surface.take_events();

            assert!(!super::key(&surface, &key_down(0x4B, false)));
            assert!(surface.take_events().is_empty());
            assert!(super::key(&surface, &key_down(0x4D, false)));
            assert_eq!(
                surface.take_events(),
                vec![(
                    ROOT_ID,
                    EventKind::KeyCommand,
                    EventPayload::Value(PayloadValue::Number(2.0)),
                )]
            );
            assert!(!crate::keyboard::activate(&surface, &key_down(0x0D, false)));
            assert!(surface.take_events().is_empty());
        }

        // A non-focusable native view that only handles presses stays a plain control.
        assert!(crate::keyboard::focus_control(&surface, &plain_native));
        assert!(!crate::keyboard::focused_is_hosted(&surface, ROOT_ID));
        assert_eq!(
            crate::keyboard::focused_control(&surface).as_ref(),
            Some(&plain_native)
        );
        let focus = super::key_focus(&surface, ROOT_ID);
        assert!(!focus.editing);
        assert!(focus.control);
        assert!(!focus.covered);
        let _ = surface.take_events();
        assert!(super::key(&surface, &key_down(0x4B, false)));
        assert_eq!(
            surface.take_events(),
            vec![(
                ROOT_ID,
                EventKind::KeyCommand,
                EventPayload::Value(PayloadValue::Number(1.0)),
            )]
        );
    }

    #[test]
    fn typed_binding_receives_focus() {
        use std::sync::Arc;

        use nsh_core::{
            EventKind, ModalAnimation, ModalConfig, ROOT_ID, ViewKind,
            keymap::{KeyBinding, Keymap, Keystroke, When},
            platform::Os,
        };
        use windows::Win32::{
            Foundation::{LPARAM, WPARAM},
            UI::WindowsAndMessaging::{
                DestroyWindow, MSG, PM_NOREMOVE, PM_REMOVE, PeekMessageW, PostMessageW, WM_CHAR,
            },
        };

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        surface.root.state_mut().frame = crate::geom::rect(0.0, 0.0, 400.0, 400.0);
        surface.record_events();
        let hwnd = app.hwnd();

        let button = mount_view(surface, 2, ViewKind::View, None, true);
        let web = mount_view(surface, 3, ViewKind::WebView, None, false);
        let a = Keystroke::parse("a", Os::Windows).unwrap();
        super::set(
            surface,
            Arc::new(Keymap::new(vec![]).with_typed(vec![KeyBinding::new(
                7,
                a,
                When::NotEditing,
                false,
            )])),
        );
        let typed_a = key_down(0x41, true);
        let char_queued = |remove| {
            let mut msg = MSG::default();
            let flags = if remove { PM_REMOVE } else { PM_NOREMOVE };
            // SAFETY: inspecting this thread's queue for our own test window.
            unsafe { PeekMessageW(&mut msg, Some(hwnd), WM_CHAR, WM_CHAR, flags).as_bool() }
        };
        let post_a = || {
            // SAFETY: posting WM_CHAR to our own test window on this thread.
            unsafe {
                PostMessageW(Some(hwnd), WM_CHAR, WPARAM(usize::from(b'a')), LPARAM(1)).unwrap();
            }
        };

        // Plain focused control: typed binding fires and consumes WM_CHAR.
        assert!(crate::keyboard::focus_control(surface, &button));
        let _ = surface.take_events();
        post_a();
        assert!(super::key(surface, &typed_a));
        assert_eq!(
            surface.take_events(),
            vec![(
                ROOT_ID,
                EventKind::KeyCommand,
                nsh_core::keymap::typed_payload(7, "a"),
            )]
        );
        assert!(!char_queued(false));

        // Hosted native view: editing == true suppresses typed bindings and keeps WM_CHAR.
        assert!(crate::keyboard::focus_control(surface, &web));
        let _ = surface.take_events();
        post_a();
        assert!(!super::key(surface, &typed_a));
        assert!(surface.take_events().is_empty());
        assert!(char_queued(true));

        // Covered control behind a modal: key_focus exposes covered == true.
        let modal = crate::view::NshView::new(4, ViewKind::Modal);
        modal.state_mut().frame = crate::geom::rect(0.0, 0.0, 400.0, 400.0);
        crate::navigation::modal_config(
            surface,
            &modal,
            &ModalConfig {
                animation: ModalAnimation::None,
                ..Default::default()
            },
        );
        crate::navigation::present(surface, &modal);
        assert!(crate::keyboard::focus_control(surface, &button));
        let covered_focus = super::key_focus(surface, ROOT_ID);
        assert!(!covered_focus.editing);
        assert!(!covered_focus.control);
        assert!(covered_focus.covered);

        // SAFETY: test app host window.
        let _ = unsafe { DestroyWindow(hwnd) };
    }

    struct TestWindow {
        app: std::rc::Rc<crate::app::AppView>,
    }

    impl TestWindow {
        fn new() -> Self {
            let app = crate::app::AppView::new(None, Default::default()).unwrap();
            app.surface().root.state_mut().frame = crate::geom::rect(0.0, 0.0, 400.0, 400.0);
            app.surface().record_events();
            Self { app }
        }

        fn surface(&self) -> &std::rc::Rc<crate::surface::Surface> {
            self.app.surface()
        }

        fn hwnd(&self) -> windows::Win32::Foundation::HWND {
            self.app.hwnd()
        }
    }

    impl Drop for TestWindow {
        fn drop(&mut self) {
            use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;

            // SAFETY: destroys the hidden test app host window on this thread.
            let _ = unsafe { DestroyWindow(self.app.hwnd()) };
        }
    }

    fn post_chars(hwnd: windows::Win32::Foundation::HWND, kind: u32, units: &[u16]) {
        use windows::Win32::{
            Foundation::{LPARAM, WPARAM},
            UI::WindowsAndMessaging::PostMessageW,
        };

        for &unit in units {
            // SAFETY: posting a test character message to our own window on
            // this thread.
            unsafe {
                PostMessageW(Some(hwnd), kind, WPARAM(usize::from(unit)), LPARAM(1)).unwrap();
            }
        }
    }

    fn drain_chars(hwnd: windows::Win32::Foundation::HWND, kind: u32) -> Vec<u16> {
        use windows::Win32::UI::WindowsAndMessaging::{MSG, PM_REMOVE, PeekMessageW};

        let mut units = Vec::new();
        let mut msg = MSG::default();
        // SAFETY: draining test character messages for our own window on this
        // thread into a local out value.
        while unsafe { PeekMessageW(&mut msg, Some(hwnd), kind, kind, PM_REMOVE) }.as_bool() {
            units.push(msg.wParam.0 as u16);
        }
        units
    }

    #[test]
    fn drop_char_removes_surrogate_pair_and_keeps_following_chars() {
        use nsh_core::ROOT_ID;
        use windows::Win32::UI::WindowsAndMessaging::{WM_CHAR, WM_SYSCHAR};

        let win = TestWindow::new();
        for kind in [WM_CHAR, WM_SYSCHAR] {
            // U+1F600 (0xD83D, 0xDE00) followed by an unrelated 'z'.
            post_chars(win.hwnd(), kind, &[0xD83D, 0xDE00, u16::from(b'z')]);
            super::drop_char(win.surface(), ROOT_ID);
            assert_eq!(drain_chars(win.hwnd(), kind), vec![u16::from(b'z')]);

            // Two boundary surrogate pairs: only the first pair is removed.
            post_chars(win.hwnd(), kind, &[0xD800, 0xDC00, 0xDBFF, 0xDFFF]);
            super::drop_char(win.surface(), ROOT_ID);
            assert_eq!(drain_chars(win.hwnd(), kind), vec![0xDBFF, 0xDFFF]);

            // Surrogate pair with nothing after it.
            post_chars(win.hwnd(), kind, &[0xDBFF, 0xDFFF]);
            super::drop_char(win.surface(), ROOT_ID);
            assert!(drain_chars(win.hwnd(), kind).is_empty());
        }
    }

    #[test]
    fn drop_char_keeps_non_low_surrogate_after_high_surrogate() {
        use nsh_core::ROOT_ID;
        use windows::Win32::UI::WindowsAndMessaging::{WM_CHAR, WM_SYSCHAR};

        let win = TestWindow::new();
        for kind in [WM_CHAR, WM_SYSCHAR] {
            for trailing in [u16::from(b'x'), 0xDBFF, 0xE000] {
                post_chars(win.hwnd(), kind, &[0xD83D, trailing]);
                super::drop_char(win.surface(), ROOT_ID);
                assert_eq!(drain_chars(win.hwnd(), kind), vec![trailing]);
            }

            // Lone high surrogate at the end of the queue.
            post_chars(win.hwnd(), kind, &[0xD83D]);
            super::drop_char(win.surface(), ROOT_ID);
            assert!(drain_chars(win.hwnd(), kind).is_empty());
        }
    }

    #[test]
    fn drop_char_removes_only_first_bmp_char() {
        use nsh_core::ROOT_ID;
        use windows::Win32::UI::WindowsAndMessaging::{WM_CHAR, WM_SYSCHAR};

        let win = TestWindow::new();
        for kind in [WM_CHAR, WM_SYSCHAR] {
            post_chars(win.hwnd(), kind, &[u16::from(b'a'), u16::from(b'b')]);
            super::drop_char(win.surface(), ROOT_ID);
            assert_eq!(drain_chars(win.hwnd(), kind), vec![u16::from(b'b')]);

            // Non-high-surrogate boundaries followed by a low surrogate must
            // still remove only the first message.
            for (first, second) in [(0xD7FF, 0xDC00), (0xDC00, 0xDFFF)] {
                post_chars(win.hwnd(), kind, &[first, second]);
                super::drop_char(win.surface(), ROOT_ID);
                assert_eq!(drain_chars(win.hwnd(), kind), vec![second]);
            }
        }
    }

    #[test]
    fn drop_char_consumed_shortcut_removes_surrogate_pair() {
        use std::sync::Arc;

        use nsh_core::{
            EventKind, EventPayload, PayloadValue, ROOT_ID,
            keymap::{KeyBinding, Keymap, Keystroke, When},
            platform::Os,
        };
        use windows::Win32::UI::WindowsAndMessaging::{WM_CHAR, WM_SYSCHAR};

        let win = TestWindow::new();
        let k = Keystroke::parse("k", Os::Windows).unwrap();
        let alt_k = Keystroke::parse("alt+k", Os::Windows).unwrap();
        super::set(
            win.surface(),
            Arc::new(Keymap::new(vec![
                KeyBinding::new(11, k, When::NotEditing, false),
                KeyBinding::new(12, alt_k, When::NotEditing, false),
            ])),
        );

        // Consuming `k` drops both halves of its queued WM_CHAR surrogate pair.
        post_chars(win.hwnd(), WM_CHAR, &[0xD83D, 0xDE00]);
        assert!(super::key(win.surface(), &key_down(0x4B, true)));
        assert_eq!(
            win.surface().take_events(),
            vec![(
                ROOT_ID,
                EventKind::KeyCommand,
                EventPayload::Value(PayloadValue::Number(11.0)),
            )]
        );
        assert!(drain_chars(win.hwnd(), WM_CHAR).is_empty());

        // Subsequent unrelated WM_CHAR stays queued after the pair is dropped.
        post_chars(win.hwnd(), WM_CHAR, &[0xD83D, 0xDE00, u16::from(b'z')]);
        assert!(super::key(win.surface(), &key_down(0x4B, true)));
        let _ = win.surface().take_events();
        assert_eq!(drain_chars(win.hwnd(), WM_CHAR), vec![u16::from(b'z')]);

        // Consuming `alt+k` drops both halves of its queued WM_SYSCHAR surrogate pair.
        let mut alt_k_down = key_down(0x4B, true);
        alt_k_down.modifiers.alt = true;
        alt_k_down.sys = true;
        post_chars(win.hwnd(), WM_SYSCHAR, &[0xD83D, 0xDE00]);
        assert!(super::key(win.surface(), &alt_k_down));
        assert_eq!(
            win.surface().take_events(),
            vec![(
                ROOT_ID,
                EventKind::KeyCommand,
                EventPayload::Value(PayloadValue::Number(12.0)),
            )]
        );
        assert!(drain_chars(win.hwnd(), WM_SYSCHAR).is_empty());
    }
}
