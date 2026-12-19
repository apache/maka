//! The app's keyboard shortcuts (`nsh/keymap`): the table the engine
//! mounts ([`MountItem::Keymap`](nsh_core::MountItem::Keymap)) and the
//! match of every key against it on the spot.
//!
//! The key is seen before AppKit dispatches it by [`crate::keyboard`]'s
//! monitor, which runs this match first: before menus' key equivalents
//! (which is why the keystrokes of Quit, Hide, Minimize and Full Screen
//! cannot be bound: `Keystroke::reserved`; the dev host's Cmd+R is left
//! alone), before the field editor's key bindings and before the root's
//! own keys (going back, scrolling). A key that fires a binding is
//! consumed (no beep, nothing typed) and reported to JS with the root's
//! `KeyCommand` event; JS runs the handler afterwards. Other keys go on as
//! if there were no table.
//!
//! A surface takes the keys of its window while the keyboard focus is in
//! it (its root, one of its views, a field or hosted view inside it), or
//! nowhere (the window itself).

use std::{cell::RefCell, rc::Rc, sync::Arc};

use nsh_core::{
    EventKind, EventPayload, PayloadValue, ROOT_ID,
    keymap::{Key, Keymap, Keystroke, Modifiers},
    platform::Os,
};
use objc2::{ProtocolType, msg_send};
use objc2_app_kit::{
    NSEvent, NSEventModifierFlags, NSTextInputClient, NSTextView, NSView, NSWindow,
};
use objc2_foundation::NSObjectProtocol;

use crate::surface::Surface;

/// A surface's table of bindings.
#[derive(Default)]
pub(crate) struct KeymapState {
    table: RefCell<Option<Arc<Keymap>>>,
}

/// `MountItem::Keymap`: replaces the surface's table.
pub(crate) fn set(surface: &Surface, keymap: Arc<Keymap>) {
    let state = &surface.keymap;
    if keymap.is_empty() {
        clear(surface);
        return;
    }
    *state.table.borrow_mut() = Some(keymap);
}

/// Drops the table (the app stopped).
pub(crate) fn clear(surface: &Surface) {
    surface.keymap.table.borrow_mut().take();
}

/// What the monitor does with key-down `event`, for a key given to a
/// window that is not the key window (`nsh test`'s, whose events the
/// application's monitors do not see because the window is handed them
/// directly): whether a binding consumed it (then the window must not get
/// it; a binding passing it through is reported and the window gets it).
#[cfg(any(feature = "dev", feature = "terminal"))]
pub(crate) fn fires(surface: &Rc<Surface>, event: &NSEvent) -> bool {
    fires_now(surface, event)
}

/// Whether key-down `event` is held by an unsettled focus fence or consumed
/// by one of the surface's bindings. Runs in [`crate::keyboard`]'s monitor,
/// before the raw key and the menus.
pub(crate) fn pressed(surface: &Rc<Surface>, event: &NSEvent) -> bool {
    if crate::text_input::is_replaying(surface) {
        return false;
    }
    let Some(window) = event.window(surface.mtm) else {
        return false;
    };
    let Some(root) = crate::window::root_in(surface, &window) else {
        return false;
    };
    if editing(&window, &root).is_none() {
        return false;
    }
    crate::text_input::hold_nsevent(surface, event) || fires_now(surface, event)
}

/// Whether key-down `event` is consumed by one of the surface's bindings
/// without re-checking the focus-settle fence. A binding it fires is
/// reported to JS, one passing the key through
/// ([`nsh_core::keymap::KeyMatch::Notify`]) without consuming it.
pub(crate) fn fires_now(surface: &Rc<Surface>, event: &NSEvent) -> bool {
    if surface.input_paused.get() && !crate::text_input::is_replaying(surface) {
        return true;
    }
    // The monitor sees the key before any view: the window it is in (the
    // main one or a window of the app's own) is the one picked in.
    let Some(window) = event.window(surface.mtm) else {
        return false;
    };
    let Some(root) = crate::window::root_in(surface, &window) else {
        return false;
    };
    let Some(table) = surface.keymap.table.borrow().clone() else {
        return false;
    };
    // Before a binding acts: the focus it moves shows (`focus-visible:`),
    // unless the key is a shortcut (held with Command, Control or Option).
    if !crate::input::modifiers(event.modifierFlags()).holds_shortcut() {
        surface.control(|c| c.set_input_modality(nsh_core::platform::InputModality::Keyboard));
    }
    let control = || crate::input::control_activation_target(surface, event).is_some();
    let around = {
        let root = root.clone();
        move || crate::text_input::selects_around(surface, &root)
    };
    let Some((window_root, focus)) = focus_in(surface, &window, root, control) else {
        return false;
    };
    // A key another layout types no US key for (`keystroke` is none) can
    // still type text.
    let stroke = keystroke(event);
    // The dev host's Cmd+R reloads, whatever the app binds.
    if cfg!(feature = "dev") && stroke.is_some_and(|k| k.reloads(Os::MacOs)) {
        return false;
    }
    // A secure field (a password) keeps the characters typed into it:
    // no binding takes them or hears them (nsh#6800).
    if types_secret(&window, event, stroke) {
        return false;
    }
    if stroke.is_some_and(|k| k.key == Key::Escape) && crate::text_input::composing_focused(surface)
    {
        return false;
    }
    let ctrl_for_command = surface.environment.get().ctrl_for_command;
    if let Some(keystroke) = stroke
        && focus.editing
        && crate::text::can_copy(surface)
    {
        let field_selected = crate::popup::focus_window(&window)
            .firstResponder()
            .is_some_and(|r| {
                r.downcast_ref::<NSTextView>()
                    .is_some_and(|v| v.selectedRange().length > 0)
            });
        if !field_selected {
            let m = keystroke.modifiers;
            let is_copy = keystroke.key == Key::Char('c')
                && !m.alt
                && !m.shift
                && ((m.cmd && !m.ctrl) || (ctrl_for_command && m.ctrl && !m.cmd));
            if is_copy {
                return crate::text::copy(surface);
            }
            if keystroke.key == Key::Escape && m == Modifiers::default() {
                crate::text::clear(surface);
                return true;
            }
            crate::text::clear(surface);
        }
    }
    let repeat = event.isARepeat();
    let found = match stroke {
        Some(keystroke) => {
            let mut found = table.find_with(window_root, keystroke, focus, repeat);
            if matches!(found, nsh_core::keymap::KeyMatch::None)
                && ctrl_for_command
                && keystroke.modifiers.ctrl
                && !keystroke.modifiers.cmd
            {
                let mut command = keystroke;
                command.modifiers.ctrl = false;
                command.modifiers.cmd = true;
                found = table.find_with(window_root, command, focus, repeat);
            }
            found
        }
        None => nsh_core::keymap::KeyMatch::None,
    };
    // Copy and Select All act on the text selected around a focused input
    // (an Editor's sink) rather than by the focus' bindings of their keys:
    // the user selected it after the input's own text (nsh#6663). A key
    // the input edits or selects by (typing, Shift+Left, the editor's own
    // bindings) makes the input's text the newer: the selection around it
    // goes.
    if around()
        && let Some(keystroke) = stroke
    {
        let fires = matches!(found, nsh_core::keymap::KeyMatch::Fire(_));
        if fires && let Some(act) = text_command(keystroke) {
            act(surface);
            return true;
        }
        let edits = match found.fired() {
            Some(id) => table.bindings().iter().any(|b| b.id == id && b.for_focus),
            None => !keystroke.modifiers.holds_shortcut(),
        };
        if edits && text_command(keystroke).is_none() {
            crate::text::clear(surface);
        }
    }
    if let Some(id) = found.fired() {
        surface.event(
            ROOT_ID,
            EventKind::KeyCommand,
            EventPayload::Value(PayloadValue::Number(id as f64)),
        );
        if stroke.is_some_and(|k| k.key != Key::Escape) && found.consumed() {
            crate::text_input::arm(surface);
        }
    }
    if found == nsh_core::keymap::KeyMatch::None && table.takes_typed() {
        // What the key types on the layout in use, in its case (Option's
        // characters too); a dead key types none yet.
        let text = event
            .characters()
            .map(|t| t.to_string())
            .unwrap_or_default();
        let modifiers = crate::input::modifiers(event.modifierFlags());
        let typed = table.find_typed(window_root, &text, modifiers, focus, repeat, true);
        if let Some(id) = typed.fired() {
            surface.event(
                ROOT_ID,
                EventKind::KeyCommand,
                nsh_core::keymap::typed_payload(id, &text),
            );
        }
        return typed.consumed();
    }
    found.consumed()
}

/// The window root and the focus the bindings of a key in `window` are
/// matched for; none when the key is not the surface's (a modal blocks
/// it, the focus is in another surface's views, an input method is
/// composing). `control`: whether the focus is on a control taking Return
/// and Space, asked once the input is in `window`.
fn focus_in(
    surface: &Rc<Surface>,
    window: &NSWindow,
    root: crate::view::NshView,
    control: impl FnOnce() -> bool,
) -> Option<(nsh_core::NodeId, nsh_core::keymap::KeyFocus)> {
    let own = root.ns() != surface.root.ns();
    let window_root = root.id();
    if crate::window::blocked(surface, own.then_some(&root)) {
        return None;
    }
    let editing = editing(window, &root)?;
    crate::input::enter(surface, own.then_some(root));
    if composing(window) {
        return None;
    }
    // Only the bindings of the window the key is in (and JS's) take it.
    // A focus a dialog covers has no keys of its own: the dialog's take
    // them. Return and Space on a focused control fire only the focus'
    // own bindings; else the control takes them (`input::key`).
    let mut focus = nsh_core::keymap::KeyFocus::default();
    focus.editing = editing;
    focus.control = control();
    focus.covered = crate::input::focus_covered(surface);
    Some((window_root, focus))
}

/// An Edit menu command chosen with the mouse (or by accessibility) in
/// `window`, whose standard shortcut is `stroke` (Copy's Cmd+C): the
/// bindings that key would fire where the focus is decide, as they do when
/// the key is pressed (the monitor runs them before the menu's key
/// equivalent), so a focused table copies its cells. Reports the binding
/// when `fire`; whether one takes the command (one passing its key
/// through does not: the default still runs).
pub(crate) fn command(
    surface: &Rc<Surface>,
    window: &NSWindow,
    stroke: Keystroke,
    fire: bool,
) -> bool {
    if surface.input_paused.get() && !crate::text_input::is_replaying(surface) {
        return true;
    }
    let Some(table) = surface.keymap.table.borrow().clone() else {
        return false;
    };
    let Some(root) = crate::window::root_in(surface, window) else {
        return false;
    };
    let around =
        text_command(stroke).is_some() && crate::text_input::selects_around(surface, &root);
    let Some((window_root, focus)) = focus_in(surface, window, root, || false) else {
        return false;
    };
    let found = table.find_with(window_root, stroke, focus, false);
    // As a pressed key ([`pressed`]): the text selected around a focused
    // input takes Copy and Select All from a binding that would take them.
    if around && matches!(found, nsh_core::keymap::KeyMatch::Fire(_)) {
        return false;
    }
    if fire && let Some(id) = found.fired() {
        surface.event(
            ROOT_ID,
            EventKind::KeyCommand,
            EventPayload::Value(PayloadValue::Number(id as f64)),
        );
    }
    found.consumed()
}

/// The keystroke of a menu command's standard shortcut on a Mac (Copy's
/// Cmd+C).
pub(crate) fn menu_keystroke(role: nsh_core::desktop::MenuRole) -> Option<Keystroke> {
    let shortcut = role.shortcut(true)?;
    let nsh_core::desktop::Key::Char(c) = shortcut.key else {
        return None;
    };
    Some(Keystroke {
        modifiers: Modifiers {
            ctrl: shortcut.ctrl,
            alt: shortcut.alt,
            shift: shortcut.shift,
            cmd: shortcut.meta,
            alt_graph: false,
        },
        key: Key::Char(c),
    })
}

/// What Copy's or Select All's key (`stroke`) does to selected text: the
/// selection copied, or all of the selectable text selected. None for
/// another key.
fn text_command(stroke: Keystroke) -> Option<fn(&crate::surface::Surface) -> bool> {
    use nsh_core::desktop::MenuRole;
    if menu_keystroke(MenuRole::Copy) == Some(stroke) {
        Some(crate::text::copy)
    } else if menu_keystroke(MenuRole::SelectAll) == Some(stroke) {
        Some(crate::text::select_all)
    } else {
        None
    }
}

/// Whether an input method is composing in the focused input client (it has
/// marked text: pinyin, kana). Every key is then the input method's:
/// Backspace deletes a letter of the composition, Return and Space
/// commit it, arrows move through its candidates. A binding taking one
/// first would leave the composition stuck.
pub(crate) fn composing(window: &NSWindow) -> bool {
    crate::popup::focus_window(window)
        .firstResponder()
        .is_some_and(|responder| {
            // Hosted inputs can implement the text input protocol without
            // inheriting from NSTextView (a terminal, for example).
            if !responder.conformsToProtocol(
                <dyn NSTextInputClient>::protocol().expect("AppKit's text input protocol"),
            ) {
                return false;
            }
            // SAFETY: The responder conforms to NSTextInputClient, whose required
            // hasMarkedText method is called on the main thread.
            unsafe { msg_send![&*responder, hasMarkedText] }
        })
}

/// Whether key-down `event` (read as `stroke`) types into a secure text
/// field that has the keyboard focus in `window` (an `NSSecureTextField`: a
/// secure input's, or one a native component hosts): a character, or
/// Backspace or Delete, with no Command or Control held. Such a key is the
/// field's alone, whatever the bindings ask (`when: "always"`, a binding
/// passing its key through): a password's characters never reach the app's
/// keymap, as macOS keeps them from other apps (secure event input).
/// Shortcuts and the keys that type nothing (Return, Escape, Tab, arrows,
/// function keys) keep their bindings. A key no US key matches (`stroke`
/// none) types.
fn types_secret(window: &NSWindow, event: &NSEvent, stroke: Option<Keystroke>) -> bool {
    let shortcut = event
        .modifierFlags()
        .intersects(NSEventModifierFlags::Command | NSEventModifierFlags::Control);
    let types = stroke.is_none_or(|k| matches!(k.key, Key::Char(_) | Key::Backspace | Key::Delete));
    !shortcut && types && secure_focus(window)
}

/// Whether the keyboard focus of `window` is in an `NSSecureTextField`: on
/// the field itself or on the field editor it edits with (whose delegate it
/// is).
fn secure_focus(window: &NSWindow) -> bool {
    let Some(responder) = crate::popup::focus_window(window).firstResponder() else {
        return false;
    };
    let secure = |object: &objc2::runtime::AnyObject| {
        object
            .downcast_ref::<objc2_app_kit::NSSecureTextField>()
            .is_some()
    };
    if secure(&responder) {
        return true;
    }
    responder
        .downcast_ref::<objc2_app_kit::NSTextView>()
        .and_then(|text| text.delegate())
        .is_some_and(|delegate| secure(objc2::runtime::ProtocolObject::as_ref(&*delegate)))
}

/// Where the keyboard focus is: `Some(true)` in a text input or hosted
/// view of the surface (an AppKit view of its own), `Some(false)` on one
/// of nsh's views or nowhere, `None` in another surface's views.
fn editing(window: &NSWindow, root: &crate::view::NshView) -> Option<bool> {
    let Some(responder) = crate::popup::focus_window(window).firstResponder() else {
        return Some(false);
    };
    // The window itself: nothing has the focus.
    let Some(view) = responder.downcast_ref::<NSView>() else {
        return Some(false);
    };
    if !crate::view::is_descendant(view, root.ns()) {
        return None;
    }
    Some(!crate::view::is_ours(view))
}

/// The keystroke of `event`, by its key on the US layout: the shortcut
/// vocabulary [`crate::keyboard`] matches capture rules with too.
pub(crate) fn keystroke(event: &NSEvent) -> Option<Keystroke> {
    let flags = event.modifierFlags();
    let modifiers = Modifiers {
        ctrl: flags.contains(NSEventModifierFlags::Control),
        alt: flags.contains(NSEventModifierFlags::Option),
        shift: flags.contains(NSEventModifierFlags::Shift),
        cmd: flags.contains(NSEventModifierFlags::Command),
        alt_graph: false,
    };
    // The virtual key codes (`kVK_*`) of keys that type no character.
    let code = event.keyCode();
    let key = match code {
        53 => Key::Escape,
        36 | 76 => Key::Enter,
        48 => Key::Tab,
        49 => Key::Char(' '),
        51 => Key::Backspace,
        117 => Key::Delete,
        // Help, where PC keyboards have Insert.
        114 => Key::Insert,
        123 => Key::Left,
        124 => Key::Right,
        125 => Key::Down,
        126 => Key::Up,
        115 => Key::Home,
        119 => Key::End,
        116 => Key::PageUp,
        121 => Key::PageDown,
        _ => match function_key(code) {
            Some(n) => Key::F(n),
            None => Key::Char(character(event, modifiers)?),
        },
    };
    Some(Keystroke { modifiers, key })
}

/// Whether `event` is the dev host's reload (Cmd+R): the raw keys leave it
/// to the reload monitor, as the keymap does.
pub(crate) fn reloads(event: &NSEvent) -> bool {
    keystroke(event).is_some_and(|keystroke| keystroke.reloads(Os::MacOs))
}

/// The character `event`'s key types without modifiers (Shift included:
/// Shift+/ is `shift+/`), in lower case; on a layout that types no ASCII
/// there, the US layout's character of the key, as menus match it. With
/// Command or Control, a number row key is its US digit, as menus match it
/// too: Czech types `+` on the 1 key and AZERTY `&` (#3859).
fn character(event: &NSEvent, modifiers: Modifiers) -> Option<char> {
    if let Some(digit) = shortcut_digit(event.keyCode(), modifiers) {
        return Some(digit);
    }
    let shift = modifiers.shift;
    // A letter is the same key with Shift or without: the event's own
    // letter, as without Shift. Applying no modifiers translates the key
    // code again through the current layout, which for a key code from
    // another layout (QWERTZ swaps Z and Y) is another letter.
    if let Some(c) = event
        .charactersIgnoringModifiers()
        .and_then(|s| letter(&s.to_string()))
    {
        return Some(c);
    }
    let typed = if shift {
        event.charactersByApplyingModifiers(NSEventModifierFlags::empty())
    } else {
        event.charactersIgnoringModifiers()
    };
    match typed.and_then(|s| s.to_string().chars().next()) {
        Some(c) if c.is_ascii_graphic() => Some(c.to_ascii_lowercase()),
        _ => crate::input::us_key(event.keyCode()),
    }
}

/// The US digit of the number row key `code` when `modifiers` make the key
/// a shortcut (Command or Control): none for another key or without them.
fn shortcut_digit(code: u16, modifiers: Modifiers) -> Option<char> {
    if !(modifiers.cmd || modifiers.ctrl) {
        return None;
    }
    crate::input::us_key(code).filter(char::is_ascii_digit)
}

/// The letter, in lower case, that `typed` (an event's characters) starts
/// with: none for any other character.
fn letter(typed: &str) -> Option<char> {
    typed
        .chars()
        .next()
        .filter(char::is_ascii_alphabetic)
        .map(|c| c.to_ascii_lowercase())
}

/// The virtual key codes of F1 to F20.
const FUNCTION_KEYS: [u16; 20] = [
    122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111, 105, 107, 113, 106, 64, 79, 80, 90,
];

/// F1 to F20, by virtual key code.
pub(crate) fn function_key(code: u16) -> Option<u8> {
    FUNCTION_KEYS
        .iter()
        .position(|&k| k == code)
        .map(|i| i as u8 + 1)
}

/// The virtual key code of F`n` (macOS's keyboards end at F20).
pub(crate) fn function_key_code(n: u8) -> Option<u16> {
    FUNCTION_KEYS.get(usize::from(n).checked_sub(1)?).copied()
}

#[cfg(test)]
mod tests {

    /// An Edit menu command runs the bindings of the key an app writes for
    /// it (`mod+c` for Copy, #4177).
    #[test]
    fn a_menu_command_is_the_key_its_bindings_name() {
        use nsh_core::{desktop::MenuRole, keymap::Keystroke, platform::Os};
        for (role, keys) in [
            (MenuRole::Copy, "mod+c"),
            (MenuRole::Cut, "mod+x"),
            (MenuRole::Paste, "mod+v"),
            (MenuRole::SelectAll, "mod+a"),
        ] {
            let bound = Keystroke::parse(keys, Os::MacOs).unwrap();
            assert_eq!(super::menu_keystroke(role), Some(bound), "{role:?}");
        }
        assert_eq!(super::menu_keystroke(MenuRole::About), None);
    }
    #[test]
    fn function_keys() {
        assert_eq!(super::function_key(122), Some(1));
        assert_eq!(super::function_key(96), Some(5));
        assert_eq!(super::function_key(90), Some(20));
        assert_eq!(super::function_key(0), None);
        assert_eq!(super::function_key_code(1), Some(122));
        assert_eq!(super::function_key_code(20), Some(90));
        assert_eq!(super::function_key_code(0), None);
        assert_eq!(super::function_key_code(21), None);
    }

    /// A key event's letter is its own, with Shift as without: not the
    /// letter its key code types on the current layout (QWERTZ's Z is the
    /// US layout's Y, #3245).
    #[test]
    fn a_letter_is_the_events_own_with_shift() {
        assert_eq!(super::letter("Z"), Some('z'));
        assert_eq!(super::letter("z"), Some('z'));
        assert_eq!(super::letter("Y"), Some('y'));
        // Not a letter: the key's character without Shift decides.
        assert_eq!(super::letter("?"), None);
        assert_eq!(super::letter("1"), None);
        assert_eq!(super::letter("é"), None);
        assert_eq!(super::letter(""), None);
    }

    /// With Command or Control, a number row key is its US digit whatever
    /// the layout types there (Czech `+` on 1, #3859); without them, the
    /// layout's own character decides.
    #[test]
    fn a_number_row_shortcut_is_its_us_digit() {
        use nsh_core::keymap::Modifiers;
        let cmd = Modifiers {
            cmd: true,
            ..Modifiers::default()
        };
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };
        let cmd_shift = Modifiers { shift: true, ..cmd };
        // kVK_ANSI_1, kVK_ANSI_2, kVK_ANSI_0.
        assert_eq!(super::shortcut_digit(18, cmd), Some('1'));
        assert_eq!(super::shortcut_digit(19, ctrl), Some('2'));
        assert_eq!(super::shortcut_digit(29, cmd_shift), Some('0'));
        // Not the number row: kVK_ANSI_A, kVK_ANSI_Equal.
        assert_eq!(super::shortcut_digit(0, cmd), None);
        assert_eq!(super::shortcut_digit(24, cmd), None);
        // No shortcut modifier.
        assert_eq!(super::shortcut_digit(18, Modifiers::default()), None);
        let alt_shift = Modifiers {
            alt: true,
            shift: true,
            ..Modifiers::default()
        };
        assert_eq!(super::shortcut_digit(18, alt_shift), None);
    }
}
