//! Keyboard focus for custom views, and the hardware key events they hear.
//!
//! Windows gives the keyboard to a text field NSH hosts or to a web view's
//! window; nothing else in a surface could take it. This module adds the
//! third case: a mounted view that is a focus stop
//! ([`nsh_core::ViewProps::focus_stop`]: `focusable`, or a view that takes
//! presses) takes the keyboard focus with Tab, a click, `ref.focus()` or
//! UI Automation. While it has the focus, the window's `WM_KEYDOWN` /
//! `WM_KEYUP` messages become [`nsh_core::KeyEvent`]s
//! ([`crate::surface::Surface::event`]): the engine bubbles both to the
//! view's listening ancestors within its native window.
//!
//! The logical key comes from the current keyboard layout
//! (`ToUnicodeEx`), never from a US layout guess; `code` is the DOM
//! `KeyboardEvent.code` of the message's scan code and extended bit, the
//! key's physical place on any layout (`""` when the message carries no
//! scan code, as input injected as text does). The keys are the same
//! shortcut keys [`crate::keymap`] matches (virtual keys, US letters under
//! non-Latin layouts), so a captured key is one the app can also bind.
//!
//! Capture rules ([`nsh_core::KeyCapture`]) are read from the mounted
//! props of the focused view and its enabled ancestors — walking
//! [`nsh_core::ViewProps::key_parent`] when core set one for a view a
//! native surface portals at a root it does not logically live under —
//! before the native defaults of [`crate::input::key`] (the application menu, a focused
//! field's editing, navigation, scrolling, Tab's traversal). A captured
//! key is still reported, with `default_prevented` set, and runs none of
//! those defaults. A captured key is never translated into characters:
//! [`suppress_translation`] runs from the thread's `WH_GETMESSAGE` hook
//! (and the standalone loop) before `TranslateMessage`, and turns the key
//! down into a private message the window procedure handles as the key
//! down it was. Nothing of the message queue is inspected, moved or
//! restamped, so a character queued around the key keeps its place and
//! its delivery.
//!
//! Focus is per native window (the main window's root, or the root of a
//! window of the app's own): a window in the background keeps its view, and
//! the keys of the window in front only reach its own. A modal presented
//! over a window saves the custom view with the focus, as it saves a
//! text field, and gives it back when it closes if that view is still a
//! shown, enabled stop. A view that is removed, concealed or disabled
//! loses the focus without a synthetic key release; releases are reported
//! when the source sends them, on whatever view has the focus then, and
//! repeats are what the message's previous-key-state bit says.

use std::cell::RefCell;

use nsh_core::{
    EventKind, EventPayload, FocusDirection, NodeId, PointerEvents, ViewKind,
    element::SharedString, keymap::Keystroke,
};
use rustc_hash::{FxHashMap, FxHashSet};
#[cfg(test)]
use windows::Win32::UI::Input::KeyboardAndMouse::SetKeyboardState;
use windows::Win32::UI::{
    Input::KeyboardAndMouse::{
        GetFocus, GetKeyState, GetKeyboardLayout, GetKeyboardState, HKL, MAPVK_VK_TO_CHAR,
        MapVirtualKeyExW, SetFocus, ToUnicodeEx, VK_NUMLOCK,
    },
    WindowsAndMessaging::{MSG, PM_NOREMOVE, PeekMessageW, WM_CHAR, WM_KEYDOWN, WM_SYSKEYDOWN},
};

mod child_focus;
pub(crate) use child_focus::FocusWatch;

use crate::{app_window::window_of, input::KeyEvent, surface::Surface, view::NshView};

/// `ToUnicodeEx`'s "keyboard state is not changed" flag (Windows 10
/// 1607+): translating a key for an event must not store the dead key,
/// ligature or Alt+numpad state it reads.
const NO_STATE_CHANGE: u32 = 0x4;

/// A surface's keyboard focus: the view with it in each of its windows.
#[derive(Default)]
pub(crate) struct Keyboard {
    /// The focused custom view of each native window, by the window's root
    /// node ([`ROOT_ID`](nsh_core::ROOT_ID) for the main window).
    focus: RefCell<FxHashMap<NodeId, NshView>>,
    /// Windows whose custom-view focus was restored while inactive, so UIA
    /// announcement and hosted child focus wait for the next `WM_SETFOCUS`
    /// (or an explicit `focus()`).
    pending_activation: RefCell<FxHashSet<NodeId>>,
}

/// The app stopped: its views are gone with it.
pub(crate) fn reset(surface: &Surface) {
    surface.keyboard.focus.borrow_mut().clear();
    surface.keyboard.pending_activation.borrow_mut().clear();
}

/// Whether Tab stops at `view`: it takes presses, is a web view, or is
/// `focusable`, it has an area and the pointer could reach it. A text field
/// is a stop of its own ([`crate::text_input`]) and not one of these.
pub(crate) fn is_stop(view: &NshView) -> bool {
    {
        let state = view.state();
        let default_stop = matches!(state.kind, ViewKind::WebView | ViewKind::PluginSurface)
            || state.events.contains(EventKind::Press);
        if state.kind == ViewKind::Input || !state.props.focus_stop(default_stop) {
            return false;
        }
    }
    has_area(view) && targetable(view)
}

/// Whether `view`'s hosted items participate in keyboard focus: any
/// explicitly `focusable` view (native components), or a web view that has
/// not opted out with `focusable={false}`.
fn hosts_focus(state: &crate::view::ViewState) -> bool {
    state.kind == ViewKind::PluginSurface
        || state.props.focusable == Some(true)
        || (state.kind == ViewKind::WebView && state.props.focusable != Some(false))
}

/// Whether `state` is a view whose hosted native item participates in
/// keyboard focus (a web view or focusable native component with a hosted
/// item).
fn is_hosted(state: &crate::view::ViewState) -> bool {
    hosts_focus(state) && !state.natives.is_empty()
}

/// Whether `view` has an area. `display: none` lays out each view it holds
/// at no size and hides none of them, so without this Tab would stop at
/// them and a focused one that hides would keep taking keys (as on macOS,
/// `seen_by_keys`).
pub(crate) fn has_area(view: &NshView) -> bool {
    let size = view.state().frame.size;
    size.width.0 > 0.0 && size.height.0 > 0.0
}

/// Whether the keyboard may act on `view`: it has an area and neither it
/// nor a view around it is `visibility: hidden` (macOS's `seen_by_keys`)
/// or disabled: a region that is disabled gives the focus up (#4612).
pub(crate) fn seen(view: &NshView) -> bool {
    if !has_area(view) {
        return false;
    }
    let mut current = Some(view.clone());
    while let Some(view) = current {
        let state = view.state();
        if state.style.hidden || state.props.accessibility.state.disabled {
            return false;
        }
        drop(state);
        current = view.parent_view();
    }
    true
}

/// A batch is applied: the keyboard focus leaves a custom view, or a text
/// field, that the batch hid (`display: none` around it lays it out at no
/// size, or `visibility: hidden`), and its blur is reported, as on macOS
/// (`release_hidden_focus`). Neither hides a window, so the keys would
/// still act on what the user cannot see.
pub(crate) fn release_hidden_focus(surface: &Surface) {
    if let Some(field) = crate::text_input::focused(surface)
        && !seen(&field)
    {
        crate::text_input::blur(&field);
    }
    let hidden: Vec<NodeId> = surface
        .keyboard
        .focus
        .borrow()
        .iter()
        .filter(|(_, view)| view.attached() && !seen(view))
        .map(|(window, _)| *window)
        .collect();
    for window in hidden {
        clear(surface, window);
    }
}

/// Whether the pointer may reach `view` (it and its ancestors are shown,
/// targetable and not leaving).
fn targetable(view: &NshView) -> bool {
    let mut current = Some(view.clone());
    while let Some(view) = current {
        {
            let state = view.state();
            if state.style.hidden
                || state.concealed
                || state.props.pointer_events == PointerEvents::None
                || state.live.as_ref().is_some_and(|live| live.dying())
            {
                return false;
            }
        }
        current = view.parent_view();
    }
    view.attached()
}

/// Whether `view` is the root of a window of the app's own: the keyboard
/// boundary its ancestors do not cross.
fn window_root(surface: &Surface, view: &NshView) -> bool {
    view.kind() == ViewKind::Modal && crate::app_window::is_window(surface, view.id())
}

/// Walks `view` and its keyboard ancestry within its native window, with
/// `f` deciding; true when `f` does.
///
/// The next ancestor is [`nsh_core::ViewProps::key_parent`] when core set
/// one — a view a native surface portals at a root it does not logically
/// live under (an `Overlay`): the mounted parent there is not proof of
/// logical ancestry — and the mounted parent otherwise. The walk ends
/// after the root of a window of the app's own: keys do not cross native
/// windows. Ordinary focus, hit testing and layout keep their mounted
/// parents; only this interest/capture walk follows the override.
fn walk_keyboard(surface: &Surface, view: &NshView, mut f: impl FnMut(&NshView) -> bool) -> bool {
    let window = window_of(surface, view);
    let content = view.state().props.key_content;
    let mut current = Some(
        content
            .and_then(|id| surface.view(id))
            .unwrap_or_else(|| view.clone()),
    );
    // Bounded: a routing override is core's, but a broken one must not hang
    // the window.
    for _ in 0..1024 {
        let Some(view) = current else {
            return false;
        };
        if f(&view) {
            return true;
        }
        if window_root(surface, &view) {
            return false;
        }
        let logical = view
            .state()
            .props
            .key_parent
            .and_then(|id| surface.view(id))
            // A native window is a keyboard boundary even across a
            // routing override.
            .filter(|parent| window_of(surface, parent) == window);
        current = logical.or_else(|| view.parent_view());
    }
    false
}

/// Whether `view` or a keyboard ancestor within its window hears
/// `KeyDown` / `KeyUp` or captures keys. A view that does neither takes
/// the original path of [`crate::input::key`], with no event built.
pub(crate) fn listens(surface: &Surface, view: &NshView) -> bool {
    walk_keyboard(surface, view, |view| {
        let state = view.state();
        state.events.contains(EventKind::KeyDown)
            || state.events.contains(EventKind::KeyUp)
            || !state.props.key_capture.is_none()
    })
}

/// Whether `stroke` is Windows' window-close shortcut (`Alt+F4`), which
/// `DefWindowProcW` turns into `WM_SYSCOMMAND(SC_CLOSE)`. Unlike `Ctrl+Q`
/// and `F11` (which terminal and editor views may legitimately capture),
/// `Alt+F4` is left to the system even under [`nsh_core::KeyCapture::All`].
fn closes_window(stroke: &Keystroke) -> bool {
    let m = stroke.modifiers;
    stroke.key == nsh_core::keymap::Key::F(4) && m.alt && !m.ctrl && !m.cmd && !m.shift
}

/// Whether the focused `view` or one of its enabled keyboard ancestors
/// captures the key of `stroke` (`capture_keys`;
/// [`nsh_core::KeyCapture`]). Disabled views and the views outside the
/// window capture nothing.
///
/// Windows' close shortcut (`Alt+F4`) is never captured, not even by
/// [`nsh_core::KeyCapture::All`]: the view still hears it with
/// `default_prevented: false`, and `DefWindowProcW` closes the window.
/// `Ctrl+Q` and `F11` remain capturable for terminal and editor views.
pub(crate) fn captures(surface: &Surface, view: &NshView, stroke: Option<&Keystroke>) -> bool {
    if stroke.is_some_and(closes_window) {
        return false;
    }
    walk_keyboard(surface, view, |view| {
        let state = view.state();
        !state.props.accessibility.state.disabled && state.props.key_capture.captures_key(stroke)
    })
}

/// The text input a typing key moves into (`captureKeys="text"`): the first
/// visible, enabled, editable `Input` inside the nearest enabled keyboard
/// ancestor of `view` (itself included) within the same native window whose
/// `capture_keys` rule is [`nsh_core::KeyCapture::Text`]. `None` when no rule
/// applies or the rule's view holds no eligible input.
fn text_target(surface: &Surface, view: &NshView) -> Option<NshView> {
    let mut rule = None;
    walk_keyboard(surface, view, |candidate| {
        let state = candidate.state();
        if !state.props.accessibility.state.disabled && state.props.key_capture.types_into_input() {
            rule = Some(candidate.clone());
            return true;
        }
        false
    });
    let rule = rule?;
    let window = window_of(surface, &rule);
    first_input(surface, &rule, window)
}

/// The first visible, enabled, editable `Input` in `view`'s subtree within
/// `window`, in tree order.
fn first_input(surface: &Surface, view: &NshView, window: NodeId) -> Option<NshView> {
    let children = view.with_children_in_reading_order(<[NshView]>::to_vec);
    for child in children {
        if window_root(surface, &child) || window_of(surface, &child) != window {
            continue;
        }
        let kind = {
            let state = child.state();
            if state.style.hidden
                || state.concealed
                || state.props.accessibility.state.disabled
                || state.live.as_ref().is_some_and(|live| live.dying())
            {
                continue;
            }
            state.kind
        };
        if kind == ViewKind::Input
            && has_area(&child)
            && crate::text_input::accessible_flags(&child).is_some_and(|(read_only, _)| !read_only)
            && crate::navigation::in_focus_scope(surface, &child)
        {
            return Some(child);
        }
        if let Some(input) = first_input(surface, &child, window) {
            return Some(input);
        }
    }
    None
}

/// Focuses `input` in `window` for a `captureKeys="text"` key: true when
/// `input` now holds that window's text focus.
fn move_into(surface: &Surface, window: NodeId, input: &NshView) -> bool {
    crate::text_input::focus(input);
    crate::text_input::focused_in(surface, window).as_ref() == Some(input)
}

/// Focuses the `captureKeys="text"` input for `surface`'s input window when
/// no input is focused there yet (`synth::type_text`).
#[cfg(feature = "dev")]
pub(crate) fn focus_text_target(surface: &Surface) -> bool {
    let window = surface.input_root().id();
    let Some(view) = key_target(surface, window) else {
        return false;
    };
    text_target(surface, &view).is_some_and(|input| move_into(surface, window, &input))
}

/// The custom views of `surface` that hold a window's keyboard focus and
/// listen with `onTextInput`.
pub(crate) fn ime_focused_views(surface: &Surface) -> Vec<NshView> {
    surface
        .keyboard
        .focus
        .borrow()
        .values()
        .filter(|view| {
            view.state().kind != nsh_core::ViewKind::Input
                && view.state().events.contains(nsh_core::EventKind::TextInput)
        })
        .cloned()
        .collect()
}

/// The focused custom view of window `window`, if it is still a stop
/// (a view that lost `focusable`, was hidden or was removed loses the
/// focus quietly).
pub(crate) fn focused_in(surface: &Surface, window: NodeId) -> Option<NshView> {
    let view = surface.keyboard.focus.borrow().get(&window).cloned()?;
    if !valid(surface, &view) || window_of(surface, &view) != window {
        clear(surface, window);
        return None;
    }
    Some(view)
}

pub(crate) fn focused_plugin(surface: &Surface, window: NodeId) -> Option<std::rc::Rc<Surface>> {
    let view = surface.keyboard.focus.borrow().get(&window).cloned()?;
    if view.kind() != ViewKind::PluginSurface
        || crate::system::dialog_shown_in(surface, window)
        || !crate::navigation::in_focus_scope(surface, &view)
    {
        return None;
    }
    crate::native::plugin_child(surface, &view).filter(|child| child.placed())
}

/// Whether the focused view of `window` hosts a native view (such as a web
/// view or a focusable native component).
pub(crate) fn focused_is_hosted(surface: &Surface, window: NodeId) -> bool {
    focused_in(surface, window).is_some_and(|view| is_hosted(&view.state()))
}

/// Whether the keyboard focus in `window` is on a view covered by the
/// newest modal over that window.
pub(crate) fn focus_covered(surface: &Surface, window: NodeId) -> bool {
    let focused =
        crate::text_input::focused_in(surface, window).or_else(|| focused_in(surface, window));
    focused.is_some_and(|view| !crate::navigation::in_focus_scope(surface, &view))
}

/// The focused custom view of the input window (or of any window when that
/// one has none): fallback for the dev host's update prompt.
#[cfg(feature = "dev")]
pub(crate) fn focused_any(surface: &Surface) -> Option<NshView> {
    let windows: Vec<NodeId> = surface.keyboard.focus.borrow().keys().copied().collect();
    let input = surface.input_root().id();
    if windows.contains(&input)
        && let Some(view) = focused_in(surface, input)
    {
        return Some(view);
    }
    for window in windows {
        if let Some(view) = focused_in(surface, window) {
            return Some(view);
        }
    }
    None
}

/// The view the raw keys of window `window` go to: its focused custom
/// view, else its root when nothing in it has the keyboard (no custom
/// view, no text field), as a browser reports a key at `document.body`.
/// The root is no stop: it is only notified, never pressed.
pub(crate) fn key_target(surface: &Surface, window: NodeId) -> Option<NshView> {
    if let Some(view) = focused_in(surface, window) {
        return Some(view);
    }
    if crate::text_input::focused(surface).is_some_and(|field| window_of(surface, &field) == window)
    {
        return None;
    }
    if window == nsh_core::ROOT_ID {
        Some(surface.root.clone())
    } else {
        crate::app_window::root_view(surface, window)
    }
}

/// The focused `Input` in `window` when the key is one the field does not
/// use: a function key, or Tab on a single-line field, outside a
/// composition ([`nsh_core::keyboard::input_passes_key`]). Its ancestors'
/// listeners hear it and their capture rules may take it; every other key
/// stays the field's.
fn passing_field(surface: &Surface, window: NodeId, event: &KeyEvent) -> Option<NshView> {
    let field = crate::text_input::focused_in(surface, window)?;
    let stroke = crate::keymap::keystroke(event);
    let composing =
        crate::text_input::is_composing(&field) || event.vk == crate::keymap::VK_PROCESSKEY;
    nsh_core::keyboard::input_passes_key(
        stroke.as_ref(),
        crate::text_input::multiline(&field),
        composing,
    )
    .then_some(field)
}

/// The view `event` in `window` reports to: [`key_target`], or a focused
/// `Input` that lets this key pass to its keyboard ancestors
/// ([`passing_field`]).
fn event_target(surface: &Surface, window: NodeId, event: &KeyEvent) -> Option<NshView> {
    // A focused listening view keeps the keys it composes and its direct
    // typing keys (including Space), as a field keeps the keys it edits:
    // during composition no raw key reaches it or its ancestors, and direct
    // typing arrives solely through `WM_CHAR` -> `onTextInput`.
    if crate::text_input::ime_focused_in(surface, window).is_some()
        && (crate::text_input::ime_composing_in(surface, window)
            || event.vk == crate::keymap::VK_PROCESSKEY
            || (event.down && types_text_input(event)))
    {
        return None;
    }
    key_target(surface, window).or_else(|| passing_field(surface, window, event))
}

/// Whether `event` types text into a focused listening custom view
/// (`onTextInput`): everything [`types_text`] takes plus plain Space.
fn types_text_input(event: &KeyEvent) -> bool {
    let plain_space =
        event.vk == 0x20 && !event.modifiers.ctrl && !event.modifiers.alt && !event.modifiers.meta;
    plain_space || types_text(event)
}

/// Whether the focus held for `view` is still valid: a stop, and not
/// given to a text field of the same window (a field and a custom view
/// never both have the keyboard of one window).
fn valid(surface: &Surface, view: &NshView) -> bool {
    if !is_stop(view) {
        return false;
    }
    let Some(field) = crate::text_input::focused(surface) else {
        return true;
    };
    window_of(surface, &field) != window_of(surface, view)
}

/// `ref.focus()` on a view that is not a field: the keyboard focus moves
/// to it if it is a stop, as Tab moves it there. False when it is not.
pub(crate) fn focus_control(surface: &std::rc::Rc<Surface>, view: &NshView) -> bool {
    focus_control_toward(surface, view, FocusDirection::Programmatic)
}

/// As [`focus_control`], for Tab (`Forward`) and Shift + Tab (`Backward`):
/// a native component there focuses its first or last control
/// ([`crate::NativeComponent::focus`]).
pub(crate) fn focus_control_toward(
    surface: &std::rc::Rc<Surface>,
    view: &NshView,
    direction: FocusDirection,
) -> bool {
    if view.kind() == ViewKind::Input || view.id() == nsh_core::ROOT_ID || !is_stop(view) {
        return false;
    }
    focus_view(surface, view, true, direction, Activation::Request);
    true
}

/// Restores custom-control focus after a modal leaves. When `view`'s window is
/// not active (for example, the user is typing in another window), records the
/// NSH focus and `FOCUSED` state without calling `SetFocus`, focusing a hosted
/// child window, or raising a UIA focus event on it, and defers the hosted
/// child focus and UIA announcement until the window receives `WM_SETFOCUS`
/// (or an explicit `focus()`).
pub(crate) fn restore_control(surface: &std::rc::Rc<Surface>, view: &NshView) -> bool {
    if !is_stop(view) {
        return false;
    }
    let window = window_of(surface, view);
    let active = crate::text_input::window_active_in(surface, window)
        || (!crate::text_input::another_window_active(surface, window)
            && window_is_active_hwnd(surface, view));
    focus_view(
        surface,
        view,
        true,
        FocusDirection::Programmatic,
        if active {
            Activation::Request
        } else {
            Activation::Defer
        },
    );
    true
}

/// True when `view`'s window is the thread's active window, or owns the
/// currently focused child HWND (for example, a WebView or hosted component
/// inside a modal that sent `WM_KILLFOCUS` to its top-level window).
fn window_is_active_hwnd(surface: &Surface, view: &NshView) -> bool {
    use windows::Win32::UI::{
        Input::KeyboardAndMouse::GetActiveWindow, WindowsAndMessaging::IsChild,
    };
    let hwnd = crate::app_window::hwnd_showing(surface, view);
    if hwnd.is_invalid() {
        return false;
    }
    // SAFETY: plain queries on windows of this thread.
    unsafe {
        let active = GetActiveWindow();
        if !active.is_invalid() && active == hwnd {
            return true;
        }
        let focus = GetFocus();
        !focus.is_invalid() && IsChild(hwnd, focus).as_bool()
    }
}

/// A press at `view`: the focus stop it belongs to is the view itself or
/// its nearest focusable ancestor within the same window.
pub(crate) fn focus_target(surface: &Surface, view: &NshView) -> Option<NshView> {
    let window = window_of(surface, view);
    let mut current = Some(view.clone());
    while let Some(view) = current {
        if is_stop(&view) {
            return Some(view);
        }
        if window_of(surface, &view) != window {
            return None;
        }
        current = view.parent_view();
    }
    None
}

/// A press, or the pointer moving onto it (`Command::FocusInPlace`),
/// focused `view`: as [`focus_control`], without scrolling it into view
/// (the pointer is on it).
pub(crate) fn focus_pointer(surface: &std::rc::Rc<Surface>, view: &NshView) {
    if is_stop(view) {
        focus_view(
            surface,
            view,
            false,
            FocusDirection::Programmatic,
            Activation::Request,
        );
    }
}

/// Whether `window`'s keyboard focus announcement is deferred until `WM_SETFOCUS`.
pub(crate) fn is_activation_deferred(surface: &Surface, window: NodeId) -> bool {
    surface
        .keyboard
        .pending_activation
        .borrow()
        .contains(&window)
}

#[cfg(test)]
pub(crate) fn set_activation_deferred_for_test(surface: &Surface, window: NodeId, deferred: bool) {
    let mut pending = surface.keyboard.pending_activation.borrow_mut();
    if deferred {
        pending.insert(window);
    } else {
        pending.remove(&window);
    }
}

/// Completes deferred UIA announcement and hosted child focus for `window`
/// once it is active and no dialog covers it.
pub(crate) fn complete_activation(surface: &std::rc::Rc<Surface>, window: NodeId) {
    if crate::system::dialog_shown_in(surface, window) {
        return;
    }
    if !surface
        .keyboard
        .pending_activation
        .borrow_mut()
        .remove(&window)
    {
        return;
    }
    let Some(view) = focused_in(surface, window) else {
        return;
    };
    crate::access::focus_changed(surface, &view);
    for item in hosted(&view) {
        item.focus(FocusDirection::Programmatic);
    }
}

/// The input window just received `WM_SETFOCUS`. When custom-control focus was
/// restored while the window was in the background, complete the deferred UIA
/// announcement and hosted child focus once — unless focus is returning from
/// one of this window's own child windows or a dialog currently covers it.
pub(crate) fn window_activated(surface: &std::rc::Rc<Surface>, from_child: bool) {
    let window = surface.input_root().id();
    if from_child {
        surface
            .keyboard
            .pending_activation
            .borrow_mut()
            .remove(&window);
        return;
    }
    complete_activation(surface, window);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Activation {
    Request,
    Defer,
    AlreadyFocused,
}

/// A hosted child already owns the keys. Record the stop for Tab and
/// accessibility without moving focus out of the child and back. Returns
/// `true` when `view` is an eligible hosted focus stop and now holds (or
/// already held) the window's NSH focus.
pub(crate) fn child_focused(surface: &std::rc::Rc<Surface>, view: &NshView) -> bool {
    if hosts_focus(&view.state())
        && is_stop(view)
        && !crate::system::dialog_shown_in(surface, window_of(surface, view))
    {
        focus_view(
            surface,
            view,
            false,
            FocusDirection::Programmatic,
            Activation::AlreadyFocused,
        );
        true
    } else {
        false
    }
}

/// Moves NSH focus and reports blur and focus in the view's own window.
fn focus_view(
    surface: &std::rc::Rc<Surface>,
    view: &NshView,
    reveal: bool,
    direction: FocusDirection,
    activation: Activation,
) {
    let window = window_of(surface, view);
    if surface
        .keyboard
        .focus
        .borrow()
        .get(&window)
        .is_some_and(|held| held == view)
    {
        if activation != Activation::Defer
            && surface
                .keyboard
                .pending_activation
                .borrow_mut()
                .remove(&window)
        {
            if activation == Activation::Request {
                take_keyboard(surface, view);
            }
            crate::access::focus_changed(surface, view);
            if activation == Activation::Request {
                for item in hosted(view) {
                    item.focus(direction);
                }
            }
        } else if activation != Activation::Defer {
            crate::access::keyboard_focus_kept(surface, view);
        }
        return;
    }
    // A field of this window that edits leaves the focus to the custom
    // view, as Tab does; another window's field keeps its own.
    if let Some(field) = crate::text_input::focused(surface)
        && window_of(surface, &field) == window
    {
        crate::text_input::blur(&field);
    }
    clear(surface, window);
    if activation == Activation::Request {
        take_keyboard(surface, view);
    }
    surface
        .keyboard
        .focus
        .borrow_mut()
        .insert(window, view.clone());
    crate::input::set_state(surface, view, nsh_core::tailwind::state::FOCUSED, true);
    surface.event(view.id(), EventKind::Focus, EventPayload::None);
    // Focused stops report it to assistive technologies, as fields do, when
    // their window is active; otherwise only clear stale explicit UIA focus in
    // that window and defer hosted focus / UIA notification to `WM_SETFOCUS`.
    if activation != Activation::Defer {
        crate::access::focus_changed(surface, view);
        // A native component's child window takes the keys from here on (after
        // `take_keyboard` gave them to the window).
        if activation == Activation::Request {
            for item in hosted(view) {
                item.focus(direction);
            }
        }
    } else {
        crate::access::clear_focus(surface, window);
        surface
            .keyboard
            .pending_activation
            .borrow_mut()
            .insert(window);
    }
    if reveal {
        crate::scroll::reveal(surface, view);
    }
    crate::text_input::update_ime(surface);
    view.changed();
}

/// Gives the window showing `view` the keyboard focus, so the next
/// `WM_KEY*` message comes to it rather than to a child a page took it
/// from.
fn take_keyboard(surface: &Surface, view: &NshView) {
    if surface.portal.get().is_some()
        && !crate::text_input::window_active_in(surface, nsh_core::ROOT_ID)
    {
        return;
    }
    let hwnd = crate::app_window::hwnd_showing(surface, view);
    if hwnd.is_invalid() {
        return;
    }
    // SAFETY: plain calls on a window of this thread.
    unsafe {
        if GetFocus() != hwnd {
            let _ = SetFocus(Some(hwnd));
        }
    }
}

/// `ref.blur()` on a custom view, when it has the focus.
pub(crate) fn blur(surface: &Surface, view: &NshView) {
    let window = window_of(surface, view);
    let holds = surface
        .keyboard
        .focus
        .borrow()
        .get(&window)
        .is_some_and(|held| held == view);
    if holds {
        surface
            .keyboard
            .pending_activation
            .borrow_mut()
            .remove(&window);
        surface.keyboard.focus.borrow_mut().remove(&window);
        blur_view(surface, view);
        crate::text_input::update_ime(surface);
    }
}

/// Blurs the focused custom view of window `window` (a modal is presented
/// over it).
pub(crate) fn blur_window(surface: &Surface, window: NodeId) {
    clear(surface, window);
}

/// Blurs the focus held inside `ancestor` (it is being concealed).
pub(crate) fn blur_within(surface: &Surface, ancestor: &NshView) {
    let affected: Vec<(NodeId, NshView)> = {
        let focus = surface.keyboard.focus.borrow();
        focus
            .iter()
            .filter(|(_, view)| within(view, ancestor))
            .map(|(window, view)| (*window, view.clone()))
            .collect()
    };
    let any = !affected.is_empty();
    for (window, view) in affected {
        surface
            .keyboard
            .pending_activation
            .borrow_mut()
            .remove(&window);
        surface.keyboard.focus.borrow_mut().remove(&window);
        blur_view(surface, &view);
    }
    if any {
        crate::text_input::update_ime(surface);
    }
}

/// `view` (or one of its views) is gone: forget the focus without an
/// event (the core blurs a focused view it took out of the window), while
/// still blurring any hosted component that held it. Returns the view that
/// had it, in the one window `view` is in.
pub(crate) fn forget(surface: &Surface, view: &NshView) -> Option<NshView> {
    let mut forgotten = Vec::new();
    {
        let mut focus = surface.keyboard.focus.borrow_mut();
        focus.retain(|_, focused| {
            if &*focused == view || within(focused, view) {
                forgotten.push(focused.clone());
                false
            } else {
                true
            }
        });
        surface
            .keyboard
            .pending_activation
            .borrow_mut()
            .retain(|window| focus.contains_key(window));
    }
    if !forgotten.is_empty() {
        crate::text_input::update_ime(surface);
    }
    for focused in &forgotten {
        blur_quietly(surface, focused);
    }
    forgotten.pop()
}

/// The window showing dialog root `window` was destroyed.
pub(crate) fn forget_window(surface: &Surface, window: NodeId) {
    surface
        .keyboard
        .pending_activation
        .borrow_mut()
        .remove(&window);
    let removed = surface.keyboard.focus.borrow_mut().remove(&window);
    if let Some(view) = removed {
        crate::text_input::update_ime(surface);
        blur_quietly(surface, &view);
    }
}

/// Removes `view` from keyboard focus without emitting a JS blur event,
/// returning whether its hosted item participates in keyboard focus and
/// should be blurred.
pub(crate) fn take_focused_hosted(surface: &Surface, view: &NshView) -> bool {
    let removed = {
        let mut focus = surface.keyboard.focus.borrow_mut();
        let window = focus
            .iter()
            .find_map(|(&window, focused)| (focused == view).then_some(window));
        window.and_then(|window| {
            surface
                .keyboard
                .pending_activation
                .borrow_mut()
                .remove(&window);
            focus.remove(&window)
        })
    };
    let Some(removed) = removed else {
        return false;
    };
    crate::text_input::update_ime(surface);
    crate::input::set_state(surface, &removed, nsh_core::tailwind::state::FOCUSED, false);
    hosts_focus(&removed.state())
}

/// Whether `view` is `ancestor` or inside it.
fn within(view: &NshView, ancestor: &NshView) -> bool {
    let mut current = Some(view.clone());
    while let Some(view) = current {
        if view == *ancestor {
            return true;
        }
        current = view.parent_view();
    }
    false
}

/// The items `view` hosts that hear the keyboard focus, copied out so their
/// callbacks may change it: only on views whose hosted items participate in
/// keyboard focus ([`hosts_focus`]), so a component on a view that is a stop
/// solely because it takes presses is left as it was.
fn hosted(view: &NshView) -> Vec<std::rc::Rc<dyn crate::view::Hosted>> {
    let state = view.state();
    if !hosts_focus(&state) {
        return Vec::new();
    }
    state.natives.iter().map(|n| n.item.clone()).collect()
}

/// `view` lost the focus without a `Blur` event: its hosted items hear it and
/// its `FOCUSED` state goes off. An app can keep a removed view and put it
/// back: with the state left on, its next focus would be no change to report,
/// and its next hover would report a focus it does not have.
fn blur_quietly(surface: &Surface, view: &NshView) {
    for item in hosted(view) {
        item.blur();
    }
    crate::input::set_state(surface, view, nsh_core::tailwind::state::FOCUSED, false);
}

/// Reports the blur of `view`: its `focus:` state goes off and a `Blur`
/// event follows.
fn blur_view(surface: &Surface, view: &NshView) {
    for item in hosted(view) {
        item.blur();
    }
    crate::input::set_state(surface, view, nsh_core::tailwind::state::FOCUSED, false);
    surface.event(view.id(), EventKind::Blur, EventPayload::None);
    view.changed();
}

/// Clears the focus held in `window`, reporting the blur.
fn clear(surface: &Surface, window: NodeId) {
    surface
        .keyboard
        .pending_activation
        .borrow_mut()
        .remove(&window);
    let view = surface.keyboard.focus.borrow_mut().remove(&window);
    if let Some(view) = view {
        blur_view(surface, &view);
        crate::text_input::update_ime(surface);
    }
}

/// The DOM name of a non-character virtual key (or Space), if `vk` is one.
fn named_key(vk: u16) -> Option<&'static str> {
    Some(match vk {
        0x03 => "Cancel",
        0x08 => "Backspace",
        0x09 => "Tab",
        0x0C => "Clear",
        0x0D => "Enter",
        0x13 => "Pause",
        0x14 => "CapsLock",
        0x1B => "Escape",
        0x20 => " ",
        0x21 => "PageUp",
        0x22 => "PageDown",
        0x23 => "End",
        0x24 => "Home",
        0x25 => "ArrowLeft",
        0x26 => "ArrowUp",
        0x27 => "ArrowRight",
        0x28 => "ArrowDown",
        0x29 => "Select",
        0x2A => "Print",
        0x2B => "Execute",
        0x2C => "PrintScreen",
        0x2D => "Insert",
        0x2E => "Delete",
        0x2F => "Help",
        0x5D => "ContextMenu",
        0x5F => "Sleep",
        // The keypad's operators and decimal point are named by the
        // character they type (`+`, `.` or the locale's `,`), as in DOM and
        // on the other backends; only the separator has no character.
        0x6C => "Separator",
        // The Windows, Command/Super key.
        0x5B | 0x5C => "Meta",
        // The modifier keys themselves (the left and right ones too).
        0x10 | 0xA0 | 0xA1 => "Shift",
        0x11 | 0xA2 | 0xA3 => "Control",
        0x12 | 0xA4 | 0xA5 => "Alt",
        0x90 => "NumLock",
        0x91 => "ScrollLock",
        0xA6 => "BrowserBack",
        0xA7 => "BrowserForward",
        0xA8 => "BrowserRefresh",
        0xA9 => "BrowserStop",
        0xAA => "BrowserSearch",
        0xAB => "BrowserFavorites",
        0xAC => "BrowserHome",
        0xAD => "AudioVolumeMute",
        0xAE => "AudioVolumeDown",
        0xAF => "AudioVolumeUp",
        0xB0 => "MediaTrackNext",
        0xB1 => "MediaTrackPrevious",
        0xB2 => "MediaStop",
        0xB3 => "MediaPlayPause",
        0xB4 => "LaunchMail",
        0xB5 => "LaunchMediaPlayer",
        0xB6 => "LaunchApplication1",
        0xB7 => "LaunchApplication2",
        0xFA => "MediaPlay",
        _ => return None,
    })
}

/// The key a key message went down or up on, as the layout names it: a
/// named key by its DOM spelling (`Enter`, `ArrowLeft`, `F5`), a
/// character by the character it types (its actual case, with Shift and
/// Caps Lock), and `Unidentified` for a key the layout cannot name (a dead
/// key, `VK_PROCESSKEY`).
fn key_name(event: &KeyEvent) -> SharedString {
    // With Num Lock off, the keypad's keys are the navigation keys they
    // are labeled with, as they are to the system (`WM_CHAR` comes for
    // none of them).
    if !num_lock()
        && let Some(name) = keypad_navigation(event.vk)
    {
        return SharedString::new_static(name);
    }
    if let Some(named) = named_key(event.vk) {
        return SharedString::new_static(named);
    }
    if (0x70..=0x87).contains(&event.vk) {
        let n = event.vk - 0x6F;
        return SharedString::from(format!("F{n}"));
    }
    match logical_char(event) {
        Some(c) => SharedString::from(c.to_string()),
        None => SharedString::new_static("Unidentified"),
    }
}

/// The character `event`'s key types on the current layout, as DOM's
/// `key` reports it: the source's own translation with every modifier and
/// lock held (AltGr's `@`, Shift's `A`). A Control/Alt/Windows combination
/// that only makes a control character (`Ctrl+A`'s 0x01) is no key name:
/// then the key without them is used (`a`), with Shift and Caps Lock kept
/// (a shortcut reports the character it is on). A dead key on any layer
/// has none (it composes with the next key), and neither has a key that
/// types nothing.
fn logical_char(event: &KeyEvent) -> Option<char> {
    // The source's own translation first: AltGr's `@`, Shift's `?` and
    // Caps Lock's `A` (including printable Shift/AltGr characters on a
    // base dead key) are the character the key is, even though the
    // modifiers held are Control and Alt. A dead key on any layer stops
    // here (`None`) instead of falling back to another layer; only a
    // non-character result (`Translation::None`, e.g. `Ctrl+A`'s 0x01)
    // falls back to the modifier-stripped state and then `mapped_char`.
    logical_char_from(
        translation(event, &actual_state()),
        || translation(event, &logical_state()),
        || mapped_char(event.vk),
    )
}

/// Resolves the logical character from the actual keyboard-state translation,
/// falling back to the modifier-stripped logical state and unshifted VK map
/// only when the prior step produced [`Translation::None`].
fn logical_char_from(
    actual: Translation,
    logical: impl FnOnce() -> Translation,
    mapped: impl FnOnce() -> Option<char>,
) -> Option<char> {
    match actual {
        Translation::Char(c) => Some(c),
        Translation::Dead => None,
        Translation::None => match logical() {
            Translation::Char(c) => Some(c),
            Translation::Dead => None,
            Translation::None => mapped().filter(|c| !c.is_control()),
        },
    }
}

/// Whether `event` is a shortcut, which does not show the focus
/// ([`nsh_core::keymap::Modifiers::holds_shortcut`]): Ctrl, Alt or the
/// Windows key is held and the key does not type AltGr's character.
pub(crate) fn holds_shortcut(event: &KeyEvent) -> bool {
    let m = event.modifiers;
    (m.ctrl || m.alt || m.meta) && !alt_graph(event)
}

fn is_alt_graph_translation(
    modifiers: crate::input::Modifiers,
    rmenu_down: bool,
    actual: Translation,
) -> bool {
    modifiers.ctrl
        && modifiers.alt
        && !modifiers.meta
        && rmenu_down
        && matches!(actual, Translation::Char(_) | Translation::Dead)
}

/// Whether `event` types its character (or composes a dead key) from the
/// layout's AltGr level, as DOM's `getModifierState("AltGraph")` reports:
/// Windows sends AltGr as Left Control plus Right Alt, without the Windows
/// key, and the key translates to a character or dead key with those modifiers
/// held. A Ctrl+Alt shortcut (left Alt, or a key with no AltGr output) is not.
pub(crate) fn alt_graph(event: &KeyEvent) -> bool {
    let m = event.modifiers;
    if !(m.ctrl && m.alt && !m.meta) {
        return false;
    }
    let state = actual_state();
    // VK_RMENU: the high bit is set while the key is down.
    is_alt_graph_translation(m, state[0xA5] & 0x80 != 0, translation(event, &state))
}

/// What `ToUnicodeEx` produced for a key without changing the thread's
/// keyboard state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Translation {
    None,
    Char(char),
    Dead,
}

/// Translates `event`'s key with `state` (`ToUnicodeEx`), always passing
/// [`NO_STATE_CHANGE`] so a dead key (including one on an AltGr layer),
/// ligatures and Alt+numpad entry are left as `TranslateMessage` left them.
fn translation(event: &KeyEvent, state: &[u8; 256]) -> Translation {
    let mut buffer = [0u16; 4];
    // SAFETY: plain calls; `buffer` is a local out value and `state` a
    // full keyboard-state array.
    let written = unsafe {
        ToUnicodeEx(
            event.vk as u32,
            event.scan as u32,
            state,
            &mut buffer,
            NO_STATE_CHANGE,
            Some(layout()),
        )
    };
    if written < 0 {
        return Translation::Dead;
    }
    if written == 0 {
        return Translation::None;
    }
    let text = String::from_utf16_lossy(&buffer[..written as usize]);
    match text.chars().next().filter(|c| !c.is_control()) {
        Some(c) => Translation::Char(c),
        None => Translation::None,
    }
}

/// `event`'s key translated with `state` (`ToUnicodeEx` with
/// [`NO_STATE_CHANGE`]): the first character, when the source writes one
/// and it is printable; `None` for dead keys and non-character keys.
#[cfg(test)]
fn translated(event: &KeyEvent, state: &[u8; 256]) -> Option<char> {
    match translation(event, state) {
        Translation::Char(c) => Some(c),
        Translation::None | Translation::Dead => None,
    }
}

/// Whether `event` types text into an input (`captureKeys="text"`): a key
/// that types a printable character or a dead key that composes one, with no
/// Control, Alt or Windows key held — except AltGr (Left Control + Right
/// Alt), which types characters and dead keys on layouts that use it. Named
/// keys (Return, Tab, Escape, arrows, function keys), modifier keys and
/// Space (which activates the focused control) stay where they are.
fn types_text(event: &KeyEvent) -> bool {
    let m = event.modifiers;
    if m.meta
        || event.vk == crate::keymap::VK_PROCESSKEY
        || named_key(event.vk).is_some()
        || (0x70..=0x87).contains(&event.vk)
    {
        return false;
    }
    if !num_lock() && keypad_navigation(event.vk).is_some() {
        return false;
    }
    let state = if m.ctrl || m.alt {
        if !(m.ctrl && m.alt) {
            return false;
        }
        let state = actual_state();
        // Windows sends AltGr as Left Control + Right Alt (`VK_RMENU`); a
        // Ctrl+Alt shortcut with Left Alt is never text.
        if state[0xA5] & 0x80 == 0 {
            return false;
        }
        state
    } else {
        let mut state = logical_state();
        if m.shift {
            state[0x10] |= 0x80;
        } else {
            state[0x10] &= !0x80;
            state[0xA0] &= !0x80;
            state[0xA1] &= !0x80;
        }
        state
    };
    match translation(event, &state) {
        Translation::Char(c) => c != ' ',
        Translation::Dead => true,
        Translation::None => false,
    }
}

/// Whether a `VK_PACKET` key down (Unicode text injected via `SendInput`)
/// queued a printable character other than Space in `window`'s message
/// queue.
fn packet_types_text(surface: &Surface, window: NodeId, event: &KeyEvent) -> bool {
    const VK_PACKET: u16 = 0xE7;
    let m = event.modifiers;
    if event.vk != VK_PACKET || !event.translated || event.sys || m.ctrl || m.alt || m.meta {
        return false;
    }
    let Some(hwnd) = crate::keymap::keyboard_window(surface, window) else {
        return false;
    };
    let mut msg = MSG::default();
    // SAFETY: a look at this thread's queue (no removal), with a local out
    // value.
    if !unsafe { PeekMessageW(&mut msg, Some(hwnd), WM_CHAR, WM_CHAR, PM_NOREMOVE) }.as_bool() {
        return false;
    }
    let unit = msg.wParam.0 as u16;
    if (0xD800..0xDC00).contains(&unit) {
        return true;
    }
    char::from_u32(u32::from(unit)).is_some_and(|c| !c.is_control() && c != ' ')
}

/// The keyboard state as the message found it: what the character is with
/// every modifier and lock the user holds (AltGr's `@`, Shift's `A`).
fn actual_state() -> [u8; 256] {
    let mut state = [0u8; 256];
    // SAFETY: a full keyboard-state array as an out value.
    let _ = unsafe { GetKeyboardState(&mut state) };
    state
}

/// Whether Num Lock is on (its toggle, as of the key being handled).
fn num_lock() -> bool {
    // SAFETY: a plain query of this thread's key state.
    let state = unsafe { GetKeyState(VK_NUMLOCK.0 as i32) };
    state & 1 != 0
}

/// The key a keypad key is with Num Lock off.
fn keypad_navigation(vk: u16) -> Option<&'static str> {
    Some(match vk {
        0x60 => "Insert",
        0x61 => "End",
        0x62 => "ArrowDown",
        0x63 => "PageDown",
        0x64 => "ArrowLeft",
        0x65 => "Clear",
        0x66 => "ArrowRight",
        0x67 => "Home",
        0x68 => "ArrowUp",
        0x69 => "PageUp",
        0x6E => "Delete",
        _ => return None,
    })
}

/// The keyboard state with Control, Alt and the Windows key up: what a
/// shortcut's key is, without the control character they make. Shift and
/// Caps Lock stay, so the key keeps its actual case; `ToUnicodeEx` ignores
/// Num Lock and Scroll Lock (a keypad key with Num Lock off is named as
/// its navigation key by [`key_name`] before this).
fn logical_state() -> [u8; 256] {
    let mut state = [0u8; 256];
    // SAFETY: a full keyboard-state array as an out value.
    if unsafe { GetKeyboardState(&mut state) }.is_err() {
        return state;
    }
    for vk in [0x11, 0xA2, 0xA3, 0x12, 0xA4, 0xA5, 0x5B, 0x5C] {
        state[vk] = 0;
    }
    state
}

/// Whether `vk` is a dead key on the active layout's unshifted layer
/// (`MapVirtualKeyExW`). Tests use this to locate a host-layout dead key;
/// runtime translation queries `ToUnicodeEx` with [`NO_STATE_CHANGE`] so
/// Shift and AltGr layers are respected.
#[cfg(test)]
fn dead_key(vk: u16) -> bool {
    // SAFETY: a plain query for this thread's active keyboard layout.
    let value = unsafe { MapVirtualKeyExW(vk as u32, MAPVK_VK_TO_CHAR, Some(layout())) };
    value & 0x8000_0000 != 0
}

/// The character `vk` maps to (`MapVirtualKeyEx`), when the layout has
/// one: letters come as the US layout's upper case here (the source's own
/// limit), which [`logical_char`] refines through `ToUnicodeEx`.
fn mapped_char(vk: u16) -> Option<char> {
    let value = unsafe { MapVirtualKeyExW(vk as u32, MAPVK_VK_TO_CHAR, Some(layout())) };
    if value & 0x8000_0000 != 0 {
        return None;
    }
    let unit = (value & 0xFFFF) as u16;
    if unit == 0 {
        return None;
    }
    char::from_u32(unit as u32)
}

/// The current thread's keyboard layout (the one its window's keys come
/// from).
fn layout() -> HKL {
    // SAFETY: a plain query for this thread's layout.
    unsafe { GetKeyboardLayout(0) }
}

/// The DOM `KeyboardEvent.code` of the message's physical key: its scan
/// code with the E0 prefix when the message sets the extended-key bit,
/// matching the native scan codes in the UI Events/Chromium table.
/// `""` when the message carries no scan code (input the system injected
/// as text, `VK_PACKET`) or names a key this backend has no code for.
/// Never derived from the layout's character or the virtual key.
fn dom_code(event: &KeyEvent) -> &'static str {
    if event.scan == 0 {
        return "";
    }
    let code = event.scan | if event.extended { 0xE000 } else { 0 };
    match code {
        0x0001 => "Escape",
        0x0002 => "Digit1",
        0x0003 => "Digit2",
        0x0004 => "Digit3",
        0x0005 => "Digit4",
        0x0006 => "Digit5",
        0x0007 => "Digit6",
        0x0008 => "Digit7",
        0x0009 => "Digit8",
        0x000A => "Digit9",
        0x000B => "Digit0",
        0x000C => "Minus",
        0x000D => "Equal",
        0x000E => "Backspace",
        0x000F => "Tab",
        0x0010 => "KeyQ",
        0x0011 => "KeyW",
        0x0012 => "KeyE",
        0x0013 => "KeyR",
        0x0014 => "KeyT",
        0x0015 => "KeyY",
        0x0016 => "KeyU",
        0x0017 => "KeyI",
        0x0018 => "KeyO",
        0x0019 => "KeyP",
        0x001A => "BracketLeft",
        0x001B => "BracketRight",
        0x001C => "Enter",
        0x001D => "ControlLeft",
        0x001E => "KeyA",
        0x001F => "KeyS",
        0x0020 => "KeyD",
        0x0021 => "KeyF",
        0x0022 => "KeyG",
        0x0023 => "KeyH",
        0x0024 => "KeyJ",
        0x0025 => "KeyK",
        0x0026 => "KeyL",
        0x0027 => "Semicolon",
        0x0028 => "Quote",
        0x0029 => "Backquote",
        0x002A => "ShiftLeft",
        0x002B => "Backslash",
        0x002C => "KeyZ",
        0x002D => "KeyX",
        0x002E => "KeyC",
        0x002F => "KeyV",
        0x0030 => "KeyB",
        0x0031 => "KeyN",
        0x0032 => "KeyM",
        0x0033 => "Comma",
        0x0034 => "Period",
        0x0035 => "Slash",
        0x0036 => "ShiftRight",
        0x0037 => "NumpadMultiply",
        0x0038 => "AltLeft",
        0x0039 => "Space",
        0x003A => "CapsLock",
        0x003B => "F1",
        0x003C => "F2",
        0x003D => "F3",
        0x003E => "F4",
        0x003F => "F5",
        0x0040 => "F6",
        0x0041 => "F7",
        0x0042 => "F8",
        0x0043 => "F9",
        0x0044 => "F10",
        0x0045 => "Pause",
        0x0046 => "ScrollLock",
        0x0047 => "Numpad7",
        0x0048 => "Numpad8",
        0x0049 => "Numpad9",
        0x004A => "NumpadSubtract",
        0x004B => "Numpad4",
        0x004C => "Numpad5",
        0x004D => "Numpad6",
        0x004E => "NumpadAdd",
        0x004F => "Numpad1",
        0x0050 => "Numpad2",
        0x0051 => "Numpad3",
        0x0052 => "Numpad0",
        0x0053 => "NumpadDecimal",
        0x0056 => "IntlBackslash",
        0x0057 => "F11",
        0x0058 => "F12",
        0x0059 => "NumpadEqual",
        0x0064 => "F13",
        0x0065 => "F14",
        0x0066 => "F15",
        0x0067 => "F16",
        0x0068 => "F17",
        0x0069 => "F18",
        0x006A => "F19",
        0x006B => "F20",
        0x006C => "F21",
        0x006D => "F22",
        0x006E => "F23",
        0x0070 => "KanaMode",
        0x0071 => "Lang2",
        0x0072 => "Lang1",
        0x0073 => "IntlRo",
        0x0076 => "F24",
        0x0077 => "Lang4",
        0x0078 => "Lang3",
        0x0079 => "Convert",
        0x007B => "NonConvert",
        0x007D => "IntlYen",
        0x007E => "NumpadComma",
        0xE008 => "Undo",
        0xE00A => "Paste",
        0xE010 => "MediaTrackPrevious",
        0xE017 => "Cut",
        0xE018 => "Copy",
        0xE019 => "MediaTrackNext",
        0xE01C => "NumpadEnter",
        0xE01D => "ControlRight",
        0xE020 => "AudioVolumeMute",
        0xE021 => "LaunchApp2",
        0xE022 => "MediaPlayPause",
        0xE024 => "MediaStop",
        0xE02C => "Eject",
        0xE02E => "AudioVolumeDown",
        0xE030 => "AudioVolumeUp",
        0xE032 => "BrowserHome",
        0xE035 => "NumpadDivide",
        0xE037 => "PrintScreen",
        0xE038 => "AltRight",
        0xE03B => "Help",
        0xE045 => "NumLock",
        0xE047 => "Home",
        0xE048 => "ArrowUp",
        0xE049 => "PageUp",
        0xE04B => "ArrowLeft",
        0xE04D => "ArrowRight",
        0xE04F => "End",
        0xE050 => "ArrowDown",
        0xE051 => "PageDown",
        0xE052 => "Insert",
        0xE053 => "Delete",
        0xE05B => "MetaLeft",
        0xE05C => "MetaRight",
        0xE05D => "ContextMenu",
        0xE05E => "Power",
        0xE05F => "Sleep",
        0xE063 => "WakeUp",
        0xE065 => "BrowserSearch",
        0xE066 => "BrowserFavorites",
        0xE067 => "BrowserRefresh",
        0xE068 => "BrowserStop",
        0xE069 => "BrowserForward",
        0xE06A => "BrowserBack",
        0xE06B => "LaunchApp1",
        0xE06C => "LaunchMail",
        0xE06D => "MediaSelect",
        _ => "",
    }
}

/// Whether `event` on `view` is captured by a mounted rule. Keys an input
/// method is translating (`VK_PROCESSKEY`) are never captured, not even by
/// [`nsh_core::KeyCapture::All`], so `TranslateMessage` and the IME still
/// receive them while the view hears the event with `is_composing: true`
/// and `default_prevented: false`.
fn captures_event(surface: &Surface, view: &NshView, event: &KeyEvent) -> bool {
    if event.vk == crate::keymap::VK_PROCESSKEY {
        return false;
    }
    let stroke = crate::keymap::keystroke(event);
    captures(surface, view, stroke.as_ref())
}

/// The core event of `event`, with the transition's capture decision.
#[allow(
    clippy::field_reassign_with_default,
    reason = "nsh_core::KeyEvent is #[non_exhaustive]: its default, then its fields"
)]
fn core_event(event: &KeyEvent, down: bool, default_prevented: bool) -> nsh_core::KeyEvent {
    let mut key = nsh_core::KeyEvent::default();
    key.key = key_name(event);
    key.code = SharedString::new_static(dom_code(event));
    key.modifiers = event.modifiers.core();
    key.modifiers.alt_graph = alt_graph(event);
    key.repeat = down && event.repeat;
    key.default_prevented = default_prevented;
    key.is_composing = event.vk == crate::keymap::VK_PROCESSKEY;
    key
}

/// Whether the focused view (or an enabled keyboard ancestor) captures
/// `event` (`captureKeys`): a shortcut recorder takes F11 and the dev
/// host's reload too, so the window's own shortcuts leave it alone.
pub(crate) fn captured(surface: &Surface, event: &KeyEvent) -> bool {
    event_target(surface, surface.input_root().id(), event)
        .is_some_and(|view| captures_event(surface, &view, event))
}

/// A key down on the focused custom view (or a focused `Input` whose key
/// passes to its ancestors): reports it and says whether a capture consumed
/// it (no native default follows).
pub(crate) fn press(surface: &std::rc::Rc<Surface>, event: &KeyEvent) -> bool {
    let window = surface.input_root().id();
    let Some(view) = event_target(surface, window, event) else {
        return false;
    };
    if !listens(surface, &view) {
        return false;
    }
    let captured = captures_event(surface, &view, event);
    // A typing key under a `captureKeys="text"` rule moves into its input
    // before any default: `TranslateMessage` already queued its `WM_CHAR`
    // (or updated the thread's dead-key state), which now delivers there.
    let typed_into = !captured
        && (types_text(event) || packet_types_text(surface, window, event))
        && text_target(surface, &view).is_some_and(|input| move_into(surface, window, &input));
    let mut key = core_event(event, true, captured || typed_into);
    key.is_composing |=
        crate::text_input::is_composing(&view) || crate::text_input::ime_composing(surface);
    key.timestamp = surface.event_time(event.time);
    surface.event(view.id(), EventKind::KeyDown, EventPayload::Key(key));
    // A captured key was never translated into characters
    // (`suppress_translation`), so no text follows it; no queue is
    // touched here, and a character the queue already held stays where it
    // is. For `typed_into`, `TranslateMessage` already queued `WM_CHAR` (or
    // stored the dead key), which now delivers to the focused input.
    captured || typed_into
}

/// The focused custom view of the input window when it takes presses and is
/// inside the window's active modal scope: a control Return and Space press
/// ([`activate`]). Hosted native views keep Return and Space for themselves.
pub(crate) fn focused_control(surface: &Surface) -> Option<NshView> {
    let view = focused_in(surface, surface.input_root().id())?;
    let takes_presses = {
        let state = view.state();
        state.events.contains(EventKind::Press)
            && !state.events.contains(EventKind::TextInput)
            && !state.props.accessibility.state.disabled
            && !is_hosted(&state)
    };
    (takes_presses && crate::navigation::in_focus_scope(surface, &view)).then_some(view)
}

/// Return or Space press the focused control
/// ([`nsh_core::input::presses_focused_control`]), as on the other
/// platforms, once the app's bindings and the view's own key listeners
/// passed on them. True when handled.
pub(crate) fn activate(surface: &std::rc::Rc<Surface>, event: &KeyEvent) -> bool {
    use nsh_core::keymap::{Key, Modifiers};
    let key = match event.vk {
        0x0D => Key::Enter,
        0x20 => Key::Char(' '),
        _ => return false,
    };
    let m = event.modifiers;
    let held = Modifiers {
        ctrl: m.ctrl,
        alt: m.alt,
        shift: m.shift,
        cmd: m.meta,
        alt_graph: false,
    };
    if !event.down || !nsh_core::input::presses_focused_control(key, held) {
        return false;
    }
    let Some(view) = focused_control(surface) else {
        return false;
    };
    // A held key presses once: its auto-repeats stay the control's without
    // pressing it again, as on macOS and Linux.
    if !event.repeat {
        surface.event(view.id(), EventKind::Press, EventPayload::None);
    }
    true
}

/// The Menu key or Shift+F10 ([`nsh_core::input::opens_context_menu`])
/// opens the context menu of what has the keyboard focus, with no
/// pointer, as a secondary click does: the focused view or the nearest
/// around it that listens to `onContextMenu` ([`crate::input::show_context_menu`]);
/// a focused text field shows its edit menu at its bottom-start corner
/// unless it listens itself.
/// True when handled.
pub(crate) fn context_menu(surface: &std::rc::Rc<Surface>, event: &KeyEvent) -> bool {
    if !opens_context_menu(event) {
        return false;
    }
    let window = surface.input_root().id();
    if let Some(view) = focused_in(surface, window) {
        return crate::input::show_context_menu(surface, &view);
    }
    let Some(field) = crate::text_input::focused_in(surface, window) else {
        return false;
    };
    if !crate::input::show_context_menu(surface, &field) {
        // At the field's bottom-start corner, where the app's menus open
        // without a pointer.
        let rtl = surface.mounter.try_borrow().is_ok_and(|m| m.rtl);
        let size = field.state().frame.size;
        let corner = nsh_core::input::context_menu_anchor(size, rtl);
        let at = field
            .to_root()
            .and_then(|m| m.map(corner.x.0, corner.y.0))
            .map(|at| screen_point(surface, &field, at));
        crate::text_input::context_menu(surface, &field, at);
    }
    true
}

/// Converts `(x, y)` (in the points of the window showing `view`) into
/// physical screen pixels using that window's actual DPI and screen origin.
pub(crate) fn screen_point(
    surface: &Surface,
    view: &NshView,
    (x, y): (f32, f32),
) -> windows::Win32::Foundation::POINT {
    use windows::Win32::{Foundation::POINT, Graphics::Gdi::ClientToScreen};
    let window = crate::app_window::hwnd_showing(surface, view);
    let scale = crate::chrome::scale_of(surface, window);
    let mut p = POINT {
        x: (x * scale).round() as i32,
        y: (y * scale).round() as i32,
    };
    // SAFETY: plain coordinate query on a window of this thread, with a local point.
    let _ = unsafe { ClientToScreen(window, &mut p) };
    p
}

/// Whether key down `event` asks for a context menu: the Menu key
/// (`VK_APPS`) or Shift+F10.
fn opens_context_menu(event: &KeyEvent) -> bool {
    use nsh_core::keymap::{Key, Modifiers};
    // Held down, the key opens the menu once.
    if !event.down || event.repeat {
        return false;
    }
    let m = event.modifiers;
    let held = Modifiers {
        ctrl: m.ctrl,
        alt: m.alt,
        shift: m.shift,
        cmd: m.meta,
        alt_graph: false,
    };
    let function = (event.vk == 0x79).then_some(Key::F(10));
    nsh_core::input::opens_context_menu(event.vk == crate::input::VK_APPS, function, held)
}

/// A key up: the focused custom view (or a focused `Input` whose key passes
/// to its ancestors) hears it (whichever view has the focus now), with the
/// capture rule that matches the release.
pub(crate) fn release(surface: &std::rc::Rc<Surface>, event: &KeyEvent) {
    let window = surface.input_root().id();
    let Some(view) = event_target(surface, window, event) else {
        return;
    };
    if !listens(surface, &view) {
        return;
    }
    // A dialog over the app owns the keyboard: the view under it hears
    // neither the presses nor their releases.
    if crate::system::dialog_shown(surface) {
        return;
    }
    let captured = captures_event(surface, &view, event);
    let mut key = core_event(event, false, captured);
    key.is_composing |= crate::text_input::is_composing(&view);
    key.timestamp = surface.event_time(event.time);
    surface.event(view.id(), EventKind::KeyUp, EventPayload::Key(key));
}

/// A key down that a mounted capture consumes must not be translated into
/// characters: this changes such a message to
/// [`crate::window::WM_NSH_KEYDOWN`] / [`crate::window::WM_NSH_SYSKEYDOWN`],
/// which `TranslateMessage` ignores, and the window procedure handles as
/// the key down it was.
///
/// The thread's `WH_GETMESSAGE` hook runs this before the caller's
/// `TranslateMessage` (the standalone loop calls it too), so a captured key
/// never queues a `WM_CHAR` / `WM_SYSCHAR`: nothing of the queue is
/// inspected, moved or restamped, and a character queued around the key
/// keeps its place. A key no mounted capture takes is left alone and
/// translates as usual.
pub(crate) fn suppress_translation(msg: &mut MSG) -> bool {
    let sys = msg.message == WM_SYSKEYDOWN;
    if !sys && msg.message != WM_KEYDOWN {
        return false;
    }
    let Some(surface) = crate::window::surface_of(msg.hwnd) else {
        return false;
    };
    let bits = msg.lParam.0 as usize;
    let event = KeyEvent {
        vk: msg.wParam.0 as u16,
        down: true,
        repeat: (bits >> 30) & 1 == 1,
        modifiers: crate::window::modifiers(),
        scan: ((bits >> 16) & 0xFF) as u16,
        extended: (bits >> 24) & 1 == 1,
        sys,
        translated: false,
        time: None,
    };
    let window = crate::window::app_window_root(msg.hwnd).unwrap_or(nsh_core::ROOT_ID);
    let plugin = focused_plugin(&surface, window);
    let captured = match plugin {
        Some(child) => captured_now(&child, nsh_core::ROOT_ID, &event),
        None => captured_now(&surface, window, &event),
    };
    if !captured {
        return false;
    }
    msg.message = if sys {
        crate::window::WM_NSH_SYSKEYDOWN
    } else {
        crate::window::WM_NSH_KEYDOWN
    };
    true
}

/// Whether the key down on window `window`'s focused custom view (or a
/// focused `Input` whose key passes to its ancestors) is consumed by a
/// mounted capture rule: the decision [`press`] makes when the message is
/// dispatched.
fn captured_now(surface: &Surface, window: NodeId, event: &KeyEvent) -> bool {
    // A modal alert dialog over this window owns its keyboard: leave its
    // key downs to `TranslateMessage` and `system::key`.
    if crate::system::dialog_shown_in(surface, window) {
        return false;
    }
    let Some(view) = event_target(surface, window, event) else {
        return false;
    };
    if !listens(surface, &view) {
        return false;
    }
    captures_event(surface, &view, event)
}

#[cfg(test)]
mod tests {
    use nsh_core::{
        EventMask, MountItem, ROOT_ID, ViewProps,
        keymap::{Key, Keystroke, Modifiers as CoreModifiers},
    };

    use super::*;
    use crate::{geom::rect, input::Modifiers};

    fn apply(surface: &std::rc::Rc<Surface>, items: &[MountItem]) {
        for item in items {
            surface.mounter.borrow_mut().apply(surface, item);
        }
    }

    fn surface() -> std::rc::Rc<Surface> {
        let surface = Surface::new(nsh_core::platform::Environment::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 400.0);
        surface
    }

    /// A focusable view `id` under the root.
    fn focusable(surface: &std::rc::Rc<Surface>, id: NodeId) -> NshView {
        apply(
            surface,
            &[
                MountItem::Create {
                    id,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: id,
                    before: None,
                },
                MountItem::Frame {
                    id,
                    frame: rect(0.0, 0.0, 100.0, 40.0),
                },
            ],
        );
        let view = surface.view(id).expect("the view");
        let mut props: ViewProps = (*view.state().props).clone();
        props.focusable = Some(true);
        apply(
            surface,
            &[MountItem::ViewProps {
                id,
                props: Box::new(props),
            }],
        );
        view
    }

    /// What a hosted item heard of the keyboard focus.
    #[derive(Default)]
    struct Heard(std::cell::RefCell<Vec<Option<FocusDirection>>>);

    impl crate::view::Hosted for Heard {
        fn draw(&self, _: &mut crate::render::DrawCx<'_>, _: (f32, f32)) {}

        fn focus(&self, direction: FocusDirection) -> bool {
            self.0.borrow_mut().push(Some(direction));
            true
        }

        fn blur(&self) {
            self.0.borrow_mut().push(None);
        }
    }

    /// #7574: a listening view leaves `WM_IME_SETCONTEXT` to the default
    /// handling, which hands it to the thread's IME window (it shows the
    /// candidates of an IMM32 input method), without the flag for the
    /// composition window: the app draws the composition.
    #[test]
    fn a_listening_view_leaves_the_ime_window_to_the_system() {
        use windows::Win32::{
            Foundation::{HWND, LPARAM, LRESULT, WPARAM},
            UI::{
                Input::Ime::{ISC_SHOWUIALL, ISC_SHOWUICOMPOSITIONWINDOW, ImmGetDefaultIMEWnd},
                Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
                WindowsAndMessaging::WM_IME_SETCONTEXT,
            },
        };

        thread_local! {
            static HEARD: std::cell::RefCell<Vec<(usize, isize)>> =
                const { std::cell::RefCell::new(Vec::new()) };
        }
        unsafe extern "system" fn hear(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
            _id: usize,
            _data: usize,
        ) -> LRESULT {
            if msg == WM_IME_SETCONTEXT {
                HEARD.with_borrow_mut(|heard| heard.push((wparam.0, lparam.0)));
            }
            // SAFETY: the subclass passes its own message on.
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }

        let app = crate::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 400.0);
        let view = focusable(surface, 2);
        view.state_mut().events.set(EventKind::TextInput, true);
        focus_control(surface, &view);
        let hwnd = surface.hwnd();
        // SAFETY: a plain query on the test's own live window.
        let ime = unsafe { ImmGetDefaultIMEWnd(hwnd) };
        if ime.is_invalid() {
            eprintln!("skipped: no input method support in this session");
            return;
        }
        // SAFETY: the IME window is this thread's, and the subclass goes
        // before it does.
        assert!(unsafe { SetWindowSubclass(ime, Some(hear), 1, 0) }.as_bool());
        HEARD.take();
        for shown in [1, 0] {
            let _ = crate::text_input::ime(
                surface,
                hwnd,
                WM_IME_SETCONTEXT,
                WPARAM(shown),
                LPARAM(ISC_SHOWUIALL as isize),
            );
        }
        // SAFETY: as above.
        let _ = unsafe { RemoveWindowSubclass(ime, Some(hear), 1) };
        let flags = (ISC_SHOWUIALL & !ISC_SHOWUICOMPOSITIONWINDOW) as isize;
        assert_eq!(HEARD.take(), [(1, flags), (0, flags)]);
    }

    /// A focusable view that listens with `onTextInput` holds an input
    /// context while focused: the IME composes on the window, keys during
    /// the composition stay the IME's, and the committed string and a
    /// directly typed character both come as `onTextInput`. A view without
    /// the listener keeps the IME detached and hears nothing; subscribing or
    /// unsubscribing while focused associates or cancels at once, switching
    /// between two listening views cancels the first, and moving the focus
    /// off cancels what was composed and detaches the context (#6143).
    #[test]
    fn listening_view_takes_input_method_text_while_focused() {
        use nsh_core::{EventKind, EventPayload, PayloadValue};
        use windows::Win32::{
            Foundation::{LPARAM, WPARAM},
            UI::{
                Input::Ime::{CPS_CANCEL, GCS_RESULTSTR, ImmGetContext, ImmReleaseContext},
                WindowsAndMessaging::{
                    WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION, WM_IME_STARTCOMPOSITION,
                },
            },
        };

        let app = crate::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 400.0);
        let plain = focusable(surface, 2);
        let opted = focusable(surface, 3);
        opted.state_mut().events.set(EventKind::TextInput, true);
        opted.state_mut().events.set(EventKind::KeyDown, true);
        opted
            .state_mut()
            .events
            .set(EventKind::CompositionChange, true);
        let other = focusable(surface, 4);
        other.state_mut().events.set(EventKind::TextInput, true);
        other
            .state_mut()
            .events
            .set(EventKind::CompositionChange, true);
        surface.record_events();
        let hwnd = surface.hwnd();
        // No TextInput listener: no context, and a typed character reaches no listener.
        let (_, associations) =
            crate::text_input::record_ime_associations_for_test(|| focus_control(surface, &plain));
        assert_eq!(associations.last(), Some(&(hwnd, false)));
        assert!(associations.iter().all(|&(w, _)| w == hwnd));
        surface.take_events();
        crate::text_input::char_input(surface, "a");
        assert!(surface.take_events().is_empty());
        // Subscribing while focused associates at once; unsubscribing detaches.
        let mut mask = EventMask::default();
        mask.set(EventKind::TextInput, true);
        let (_, associations) = crate::text_input::record_ime_associations_for_test(|| {
            apply(
                surface,
                &[MountItem::Events {
                    id: 2,
                    events: mask,
                }],
            );
        });
        assert_eq!(associations.last(), Some(&(hwnd, true)));
        let (_, associations) = crate::text_input::record_ime_associations_for_test(|| {
            apply(
                surface,
                &[MountItem::Events {
                    id: 2,
                    events: EventMask::default(),
                }],
            );
        });
        assert_eq!(associations.last(), Some(&(hwnd, false)));
        surface.take_events();
        // Listening: focusing associates the window's context.
        let (_, associations) =
            crate::text_input::record_ime_associations_for_test(|| focus_control(surface, &opted));
        assert_eq!(associations.last(), Some(&(hwnd, true)));
        // SAFETY: querying the context of the test's own live window.
        let himc = unsafe { ImmGetContext(hwnd) };
        assert!(!himc.is_invalid(), "the window holds an IME context");
        // SAFETY: releasing the context just acquired.
        let _ = unsafe { ImmReleaseContext(hwnd, himc) };
        surface.take_events();
        // A composition opens, and keys stay the IME's while it runs.
        let _ =
            crate::text_input::ime(surface, hwnd, WM_IME_STARTCOMPOSITION, WPARAM(0), LPARAM(0));
        assert!(crate::text_input::ime_composing(surface));
        assert!(crate::text_input::composing_focused_in(surface, ROOT_ID));
        assert_eq!(
            surface.take_events(),
            [(
                3,
                EventKind::CompositionChange,
                EventPayload::Map(vec![
                    ("composing", PayloadValue::Bool(true)),
                    ("text", PayloadValue::Str(String::new())),
                ]),
            )]
        );
        // While composing, raw keys stay the IME's: no KeyDown reaches the view.
        surface.take_events();
        assert!(!press(surface, &key(0x41)));
        assert!(surface.take_events().is_empty());
        assert!(!press(surface, &key(crate::keymap::VK_PROCESSKEY)));
        assert!(surface.take_events().is_empty());
        // The composition's change reports its text.
        crate::text_input::set_ime_result_for_test("wen");
        let _ = crate::text_input::ime(surface, hwnd, WM_IME_COMPOSITION, WPARAM(0), LPARAM(0));
        assert_eq!(
            surface.take_events(),
            [(
                3,
                EventKind::CompositionChange,
                EventPayload::Map(vec![
                    ("composing", PayloadValue::Bool(true)),
                    ("text", PayloadValue::Str("wen".into())),
                ]),
            )]
        );
        // Committing "文" reports it and ends the composition.
        crate::text_input::set_ime_result_for_test("文");
        let _ = crate::text_input::ime(
            surface,
            hwnd,
            WM_IME_COMPOSITION,
            WPARAM(0),
            LPARAM(GCS_RESULTSTR.0 as isize),
        );
        assert_eq!(
            surface.take_events(),
            [(
                3,
                EventKind::TextInput,
                EventPayload::Map(vec![("text", PayloadValue::Str("文".into()))]),
            )]
        );
        assert!(!crate::text_input::ime_composing(surface));
        // The composition's end follows the commit.
        let _ = crate::text_input::ime(surface, hwnd, WM_IME_ENDCOMPOSITION, WPARAM(0), LPARAM(0));
        assert_eq!(
            surface.take_events(),
            [(
                3,
                EventKind::CompositionChange,
                EventPayload::Map(vec![
                    ("composing", PayloadValue::Bool(false)),
                    ("text", PayloadValue::Str(String::new())),
                ]),
            )]
        );
        // A directly typed character comes as the same event.
        crate::text_input::char_input(surface, "a");
        assert_eq!(
            surface.take_events(),
            [(
                3,
                EventKind::TextInput,
                EventPayload::Map(vec![("text", PayloadValue::Str("a".into()))]),
            )]
        );
        // Unsubscribing mid-composition cancels it at once: the end reports, the
        // context detaches, and a later result reaches no listener.
        let _ =
            crate::text_input::ime(surface, hwnd, WM_IME_STARTCOMPOSITION, WPARAM(0), LPARAM(0));
        surface.take_events();
        let (associations, notifications) =
            crate::text_input::record_composition_notifications_for_test(false, || {
                let (_, associations) = crate::text_input::record_ime_associations_for_test(|| {
                    let mut mask = EventMask::default();
                    mask.set(EventKind::KeyDown, true);
                    mask.set(EventKind::CompositionChange, true);
                    apply(
                        surface,
                        &[MountItem::Events {
                            id: 3,
                            events: mask,
                        }],
                    );
                });
                associations
            });
        assert!(
            notifications.contains(&(hwnd, CPS_CANCEL)),
            "{notifications:?}"
        );
        assert_eq!(associations.last(), Some(&(hwnd, false)));
        assert!(surface.take_events().contains(&(
            3,
            EventKind::CompositionChange,
            EventPayload::Map(vec![
                ("composing", PayloadValue::Bool(false)),
                ("text", PayloadValue::Str(String::new())),
            ]),
        )));
        assert!(!crate::text_input::ime_composing(surface));
        crate::text_input::set_ime_result_for_test("文");
        let _ = crate::text_input::ime(
            surface,
            hwnd,
            WM_IME_COMPOSITION,
            WPARAM(0),
            LPARAM(GCS_RESULTSTR.0 as isize),
        );
        let _ = crate::text_input::ime(surface, hwnd, WM_IME_ENDCOMPOSITION, WPARAM(0), LPARAM(0));
        assert!(surface.take_events().iter().all(|(_, kind, _)| {
            *kind != EventKind::TextInput && *kind != EventKind::CompositionChange
        }));
        // Resubscribe for the segments below.
        let mut mask = EventMask::default();
        mask.set(EventKind::TextInput, true);
        mask.set(EventKind::KeyDown, true);
        mask.set(EventKind::CompositionChange, true);
        apply(
            surface,
            &[MountItem::Events {
                id: 3,
                events: mask,
            }],
        );
        surface.take_events();
        // Switching to another listening view in the same window cancels the
        // first view's composition; the window stays associated.
        let _ =
            crate::text_input::ime(surface, hwnd, WM_IME_STARTCOMPOSITION, WPARAM(0), LPARAM(0));
        surface.take_events();
        let (associations, notifications) =
            crate::text_input::record_composition_notifications_for_test(false, || {
                let (_, associations) = crate::text_input::record_ime_associations_for_test(|| {
                    focus_control(surface, &other)
                });
                associations
            });
        assert!(
            notifications.contains(&(hwnd, CPS_CANCEL)),
            "{notifications:?}"
        );
        assert_eq!(associations.last(), Some(&(hwnd, true)));
        assert!(surface.take_events().contains(&(
            3,
            EventKind::CompositionChange,
            EventPayload::Map(vec![
                ("composing", PayloadValue::Bool(false)),
                ("text", PayloadValue::Str(String::new())),
            ]),
        )));
        assert!(!crate::text_input::ime_composing(surface));
        // The new view composes and ends cleanly.
        let _ =
            crate::text_input::ime(surface, hwnd, WM_IME_STARTCOMPOSITION, WPARAM(0), LPARAM(0));
        assert!(surface.take_events().contains(&(
            4,
            EventKind::CompositionChange,
            EventPayload::Map(vec![
                ("composing", PayloadValue::Bool(true)),
                ("text", PayloadValue::Str(String::new())),
            ]),
        )));
        let _ = crate::text_input::ime(surface, hwnd, WM_IME_ENDCOMPOSITION, WPARAM(0), LPARAM(0));
        assert!(surface.take_events().contains(&(
            4,
            EventKind::CompositionChange,
            EventPayload::Map(vec![
                ("composing", PayloadValue::Bool(false)),
                ("text", PayloadValue::Str(String::new())),
            ]),
        )));
        assert!(focus_control(surface, &opted));
        surface.take_events();
        // Moving the focus cancels a composition in progress and detaches.
        let _ =
            crate::text_input::ime(surface, hwnd, WM_IME_STARTCOMPOSITION, WPARAM(0), LPARAM(0));
        let (associations, notifications) =
            crate::text_input::record_composition_notifications_for_test(false, || {
                let (_, associations) = crate::text_input::record_ime_associations_for_test(|| {
                    focus_control(surface, &plain)
                });
                associations
            });
        assert!(
            notifications.contains(&(hwnd, CPS_CANCEL)),
            "{notifications:?}"
        );
        assert!(!associations.is_empty());
        assert!(associations.iter().all(|&(w, on)| w == hwnd && !on));
        assert!(!crate::text_input::ime_composing(surface));
        assert!(surface.take_events().contains(&(
            3,
            EventKind::CompositionChange,
            EventPayload::Map(vec![
                ("composing", PayloadValue::Bool(false)),
                ("text", PayloadValue::Str(String::new())),
            ]),
        )));

        // The window losing the focus cancels a composition in progress.
        assert!(focus_control(surface, &opted));
        surface.take_events();
        let _ =
            crate::text_input::ime(surface, hwnd, WM_IME_STARTCOMPOSITION, WPARAM(0), LPARAM(0));
        assert!(crate::text_input::ime_composing(surface));
        let (_, notifications) =
            crate::text_input::record_composition_notifications_for_test(false, || {
                crate::text_input::window_focus(surface, false)
            });
        assert!(
            notifications.contains(&(hwnd, CPS_CANCEL)),
            "{notifications:?}"
        );
        assert!(!crate::text_input::ime_composing(surface));
        assert!(surface.take_events().contains(&(
            3,
            EventKind::CompositionChange,
            EventPayload::Map(vec![
                ("composing", PayloadValue::Bool(false)),
                ("text", PayloadValue::Str(String::new())),
            ]),
        )));
    }

    #[test]
    fn native_focus_does_not_request_focus_again() {
        use windows::{
            Win32::UI::{
                Accessibility::NotifyWinEvent,
                WindowsAndMessaging::{
                    CreateWindowExW, DestroyWindow, DispatchMessageW, EVENT_OBJECT_FOCUS,
                    OBJID_CLIENT, PM_REMOVE, PeekMessageW, WINDOW_EX_STYLE, WS_CHILD,
                },
            },
            core::w,
        };
        let app = crate::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 400.0);
        let hosting = focusable(surface, 2);
        let after = focusable(surface, 3);
        let heard = std::rc::Rc::new(Heard::default());
        let item: std::rc::Rc<dyn crate::view::Hosted> = heard.clone();
        hosting.set_native(&item, rect(0.0, 0.0, 100.0, 40.0));
        let child = |parent| {
            // SAFETY: temporary child windows on the test thread.
            unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("EDIT"),
                    w!(""),
                    WS_CHILD,
                    0,
                    0,
                    40,
                    20,
                    Some(parent),
                    None,
                    None,
                    None,
                )
                .unwrap()
            }
        };
        let container = child(app.hwnd());
        let editor = child(container);
        let watch = FocusWatch::new(surface, &hosting, container).unwrap();
        // SAFETY: focus and dispatch messages on the test thread's own windows.
        unsafe {
            let _ = SetFocus(Some(editor));
            assert_eq!(GetFocus(), editor);
            // A renderer can also announce focus on its accessible client.
            NotifyWinEvent(EVENT_OBJECT_FOCUS, editor, OBJID_CLIENT.0, 0);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            let mut msg = MSG::default();
            while focused_in(surface, ROOT_ID).is_none() && std::time::Instant::now() < deadline {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            assert_eq!(GetFocus(), editor);
        }
        assert_eq!(focused_in(surface, ROOT_ID).as_ref(), Some(&hosting));
        assert!(heard.0.borrow().is_empty());
        assert!(crate::input::tab_from(surface, None, false));
        assert_eq!(focused_in(surface, ROOT_ID).as_ref(), Some(&after));
        assert_eq!(*heard.0.borrow(), [None]);
        drop(watch);
        // SAFETY: destroying the test host also destroys its children.
        unsafe { DestroyWindow(app.hwnd()).unwrap() };
    }

    /// Tab into a focusable view hosting a native component focuses the
    /// component's first control, Shift + Tab its last, `ref.focus()` its
    /// own; leaving the view blurs it, and the component hands the focus on
    /// from its view (`ComponentContext::focus_next`, #5404).
    #[test]
    fn tab_moves_into_and_out_of_a_hosted_component() {
        let surface = surface();
        let before = focusable(&surface, 2);
        let hosting = focusable(&surface, 3);
        let after = focusable(&surface, 4);
        let heard = std::rc::Rc::new(Heard::default());
        let item: std::rc::Rc<dyn crate::view::Hosted> = heard.clone();
        hosting.set_native(&item, rect(0.0, 0.0, 100.0, 40.0));
        let held = |surface: &std::rc::Rc<Surface>| focused_in(surface, ROOT_ID);
        assert!(focus_control(&surface, &before));
        assert!(heard.0.borrow().is_empty());
        // Tab in.
        assert!(crate::input::tab_from(&surface, None, false));
        assert_eq!(held(&surface).as_ref(), Some(&hosting));
        assert_eq!(*heard.0.borrow(), [Some(FocusDirection::Forward)]);
        // Its last control hands the focus on.
        assert!(crate::input::tab_from(&surface, Some(&hosting), false));
        assert_eq!(held(&surface).as_ref(), Some(&after));
        // Shift + Tab back in, then out before it.
        assert!(crate::input::tab_from(&surface, None, true));
        assert_eq!(held(&surface).as_ref(), Some(&hosting));
        assert!(crate::input::tab_from(&surface, Some(&hosting), true));
        assert_eq!(held(&surface).as_ref(), Some(&before));
        // `ref.focus()`.
        assert!(focus_control(&surface, &hosting));
        assert_eq!(
            *heard.0.borrow(),
            [
                Some(FocusDirection::Forward),
                None,
                Some(FocusDirection::Backward),
                None,
                Some(FocusDirection::Programmatic),
            ]
        );
        blur(&surface, &hosting);
        assert_eq!(heard.0.borrow().last(), Some(&None));
    }

    /// A component's view that is not `focusable` is no stop: Tab passes
    /// it by and its component hears nothing.
    #[test]
    fn tab_passes_a_component_that_is_not_focusable() {
        let surface = surface();
        let before = focusable(&surface, 2);
        apply(
            &surface,
            &[
                MountItem::Create {
                    id: 3,
                    kind: ViewKind::Native,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 3,
                    before: None,
                },
                MountItem::Frame {
                    id: 3,
                    frame: rect(0.0, 0.0, 100.0, 40.0),
                },
            ],
        );
        let hosting = surface.view(3).expect("the view");
        let after = focusable(&surface, 4);
        let heard = std::rc::Rc::new(Heard::default());
        let item: std::rc::Rc<dyn crate::view::Hosted> = heard.clone();
        hosting.set_native(&item, rect(0.0, 0.0, 100.0, 40.0));
        assert!(focus_control(&surface, &before));
        assert!(crate::input::tab_from(&surface, None, false));
        assert_eq!(focused_in(&surface, ROOT_ID).as_ref(), Some(&after));
        assert!(heard.0.borrow().is_empty());
        // Its own control hands the focus on from where it is, not from
        // the ends.
        assert!(crate::input::tab_from(&surface, Some(&hosting), true));
        assert_eq!(focused_in(&surface, ROOT_ID).as_ref(), Some(&before));
        assert!(crate::input::tab_from(&surface, Some(&hosting), false));
        assert_eq!(focused_in(&surface, ROOT_ID).as_ref(), Some(&after));
        assert!(heard.0.borrow().is_empty());
    }

    fn key(vk: u16) -> KeyEvent {
        KeyEvent::synthetic(vk, true, false, Modifiers::default())
    }

    fn stroke(text: &str) -> Keystroke {
        Keystroke::parse_with(text, false).expect(text)
    }

    #[test]
    fn the_menu_key_and_shift_f10_open_a_context_menu() {
        let with = |vk: u16, modifiers: Modifiers| KeyEvent {
            modifiers,
            ..key(vk)
        };
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        assert!(opens_context_menu(&key(0x5D)));
        assert!(opens_context_menu(&with(0x5D, shift)));
        assert!(opens_context_menu(&with(0x79, shift)));
        // F10 alone is the menu bar's; Control or Alt make another shortcut.
        assert!(!opens_context_menu(&key(0x79)));
        let ctrl_shift = Modifiers {
            ctrl: true,
            ..shift
        };
        assert!(!opens_context_menu(&with(0x79, ctrl_shift)));
        let up = KeyEvent {
            down: false,
            ..key(0x5D)
        };
        assert!(!opens_context_menu(&up));
        let repeat = KeyEvent {
            repeat: true,
            ..key(0x5D)
        };
        assert!(!opens_context_menu(&repeat));
    }

    #[test]
    fn named_keys_follow_dom_spellings() {
        for (vk, name) in [
            (0x0D, "Enter"),
            (0x09, "Tab"),
            (0x08, "Backspace"),
            (0x1B, "Escape"),
            (0x20, " "),
            (0x2E, "Delete"),
            (0x25, "ArrowLeft"),
            (0x26, "ArrowUp"),
            (0x27, "ArrowRight"),
            (0x28, "ArrowDown"),
            (0x24, "Home"),
            (0x23, "End"),
            (0x21, "PageUp"),
            (0x22, "PageDown"),
            (0x10, "Shift"),
            (0x11, "Control"),
            (0x12, "Alt"),
            (0x5B, "Meta"),
            (0xB3, "MediaPlayPause"),
            (0xFA, "MediaPlay"),
            (0x70, "F1"),
            (0x74, "F5"),
            (0x87, "F24"),
        ] {
            assert_eq!(key_name(&key(vk)).as_str(), name, "{vk:#x}");
        }
        // The keypad's operators are the characters they type, not
        // `Add` / `Multiply`.
        for (vk, name) in [(0x6A, "*"), (0x6B, "+"), (0x6D, "-"), (0x6F, "/")] {
            assert_eq!(key_name(&key(vk)).as_str(), name, "{vk:#x}");
        }
        // A key the system means to a text service has no name of its own.
        assert_eq!(key_name(&key(0xE5)).as_str(), "Unidentified");
    }

    #[test]
    fn the_code_is_the_scan_codes_place_on_any_layout() {
        let with = |vk: u16, scan: u16, extended: bool| {
            let mut event = key(vk);
            event.scan = scan;
            event.extended = extended;
            event
        };
        // The physical key, not the layout's character: the A key's scan
        // is KeyA whatever virtual key the layout gives it.
        assert_eq!(dom_code(&with(0x41, 0x1E, false)), "KeyA");
        assert_eq!(dom_code(&with(0x51, 0x1E, false)), "KeyA");
        // Scan codes name the physical key: Numpad4 and ArrowLeft differ
        // only by the extended bit.
        assert_eq!(dom_code(&with(0x25, 0x4B, true)), "ArrowLeft");
        assert_eq!(dom_code(&with(0x64, 0x4B, false)), "Numpad4");
        // The keypad's enter is not the main Enter.
        assert_eq!(dom_code(&with(0x0D, 0x1C, false)), "Enter");
        assert_eq!(dom_code(&with(0x0D, 0x1C, true)), "NumpadEnter");
        // Both sides of each modifier have their own code.
        for (vk, scan, extended, code) in [
            (0x10, 0x2A, false, "ShiftLeft"),
            (0x10, 0x36, false, "ShiftRight"),
            (0x11, 0x1D, false, "ControlLeft"),
            (0x11, 0x1D, true, "ControlRight"),
            (0x12, 0x38, false, "AltLeft"),
            (0x12, 0x38, true, "AltRight"),
            (0x5B, 0x5B, true, "MetaLeft"),
            (0x5C, 0x5C, true, "MetaRight"),
        ] {
            assert_eq!(dom_code(&with(vk, scan, extended)), code, "{scan:#x}");
        }
        // Punctuation is the key's place too.
        assert_eq!(dom_code(&with(0xBA, 0x27, false)), "Semicolon");
        assert_eq!(dom_code(&with(0xBF, 0x35, false)), "Slash");
        // Input injected as text carries no scan code: no code is invented.
        assert_eq!(dom_code(&with(0x41, 0, false)), "");
        // A scan code with no DOM code reports the empty string.
        assert_eq!(dom_code(&with(0x41, 0xFC, false)), "");
    }

    #[test]
    fn capture_walks_enabled_ancestors_by_their_shortcuts() {
        let surface = surface();
        let outer = focusable(&surface, 2);
        let inner = focusable(&surface, 4);
        apply(
            &surface,
            &[MountItem::Insert {
                parent: 2,
                child: 4,
                before: None,
            }],
        );
        let escape = stroke("escape");
        assert!(!listens(&surface, &inner), "no listeners and no rules");
        let mut props = outer.state().props.clone();
        props.key_capture = nsh_core::KeyCapture::keys([escape]);
        apply(&surface, &[MountItem::ViewProps { id: 2, props }]);
        assert!(listens(&surface, &inner), "a capture rule is a raw path");
        let mut mask = EventMask::default();
        mask.set(EventKind::KeyDown, true);
        apply(
            &surface,
            &[MountItem::Events {
                id: 2,
                events: mask,
            }],
        );
        assert!(listens(&surface, &inner));
        assert!(captures(&surface, &inner, Some(&escape)));
        let enter = stroke("enter");
        assert!(!captures(&surface, &inner, Some(&enter)));
        // Only `All` takes a key no shortcut names.
        assert!(!captures(&surface, &inner, None));
        let mut props = outer.state().props.clone();
        props.key_capture = nsh_core::KeyCapture::All;
        apply(&surface, &[MountItem::ViewProps { id: 2, props }]);
        assert!(captures(&surface, &inner, None));
        // A disabled view captures nothing.
        let mut props = outer.state().props.clone();
        props.accessibility.state.disabled = true;
        apply(&surface, &[MountItem::ViewProps { id: 2, props }]);
        assert!(!captures(&surface, &inner, None));
    }

    #[test]
    fn the_capture_uses_the_keymaps_shortcut_key() {
        let mut event = key(0x41);
        assert_eq!(
            crate::keymap::keystroke(&event),
            Some(Keystroke {
                modifiers: CoreModifiers::default(),
                key: Key::Char('a'),
            })
        );
        event.modifiers.ctrl = true;
        assert_eq!(
            crate::keymap::keystroke(&event),
            Some(Keystroke {
                modifiers: CoreModifiers {
                    ctrl: true,
                    ..Default::default()
                },
                key: Key::Char('a'),
            })
        );
        // A modifier key has no shortcut.
        assert!(crate::keymap::keystroke(&key(0x10)).is_none());
    }

    #[test]
    fn altgr_text_bypasses_ctrl_alt_bindings_and_captures() {
        use nsh_core::keymap::{KeyBinding, KeyMatch, Keymap, When};

        let mut event = key(0x30);
        event.scan = 0x0B;
        event.modifiers.ctrl = true;
        event.modifiers.alt = true;
        let shortcut = stroke("ctrl+alt+0");
        let capture = nsh_core::KeyCapture::keys([shortcut]);
        let map = Keymap::new(vec![KeyBinding::new(7, shortcut, When::Always, false)]);

        let previous = actual_state();
        let set = |state: &[u8; 256]| {
            // SAFETY: a full keyboard-state array for this thread.
            unsafe { SetKeyboardState(state) }.unwrap();
        };
        let mut state = [0u8; 256];
        state[0x11] = 0x80; // Control
        state[0x12] = 0x80; // Alt
        state[0xA5] = 0x80; // Right Alt
        set(&state);
        let right = crate::keymap::keystroke(&event).unwrap();
        let types_text = matches!(
            translation(&event, &state),
            Translation::Char(_) | Translation::Dead
        );
        state[0xA5] = 0;
        state[0xA4] = 0x80; // Left Alt
        set(&state);
        let left = crate::keymap::keystroke(&event).unwrap();
        set(&previous);

        // AltGr+0 types e.g. '}' on a German layout, nothing on a US one.
        if types_text {
            assert_eq!(map.find(right, false, false), KeyMatch::None);
            assert!(!capture.captures_key(Some(&right)));
        } else {
            assert_eq!(map.find(right, false, false), KeyMatch::Fire(7));
            assert!(capture.captures_key(Some(&right)));
        }
        assert_eq!(map.find(left, false, false), KeyMatch::Fire(7));
        assert!(capture.captures_key(Some(&left)));
    }

    #[test]
    fn a_capture_consumes_the_press_and_a_listener_cannot() {
        let surface = surface();
        let view = focusable(&surface, 2);
        let mut props = view.state().props.clone();
        props.key_capture = nsh_core::KeyCapture::All;
        apply(&surface, &[MountItem::ViewProps { id: 2, props }]);
        assert!(focus_control(&surface, &view));
        assert!(
            press(&surface, &key(0x41)),
            "a captured key is consumed before the defaults"
        );
        // Listening does not consume.
        let mut props = view.state().props.clone();
        props.key_capture = nsh_core::KeyCapture::None;
        apply(&surface, &[MountItem::ViewProps { id: 2, props }]);
        let mut mask = EventMask::default();
        mask.set(EventKind::KeyDown, true);
        apply(
            &surface,
            &[MountItem::Events {
                id: 2,
                events: mask,
            }],
        );
        assert!(listens(&surface, &view));
        assert!(!press(&surface, &key(0x41)));
    }

    /// The Menu key asks the focused view for its context menu when it
    /// listens; the window then answers the key's own `WM_CONTEXTMENU`,
    /// once, rather than handing it on.
    #[test]
    fn the_menu_key_opens_the_focused_views_context_menu() {
        let surface = surface();
        let view = focusable(&surface, 2);
        assert!(focus_control(&surface, &view));
        let menu = key(crate::input::VK_APPS);
        // Nothing listens: the key goes on, and so does its request.
        assert!(!context_menu(&surface, &menu));
        assert!(!crate::input::key(&surface, menu));
        assert!(!crate::input::keyboard_context_menu_opened(&surface));
        let mut mask = EventMask::default();
        mask.set(EventKind::ContextMenu, true);
        apply(
            &surface,
            &[MountItem::Events {
                id: 2,
                events: mask,
            }],
        );
        assert!(crate::input::key(&surface, menu));
        assert!(crate::input::keyboard_context_menu_opened(&surface));
        assert!(
            !crate::input::keyboard_context_menu_opened(&surface),
            "only the request of the key that opened it"
        );
        // Another key in between: a later request is not NSH's.
        assert!(crate::input::key(&surface, menu));
        crate::input::key(&surface, key(0x41));
        assert!(!crate::input::keyboard_context_menu_opened(&surface));
    }

    #[test]
    fn return_and_space_press_the_focused_control() {
        let surface = surface();
        let view = focusable(&surface, 2);
        assert!(focus_control(&surface, &view));
        // A focusable view that takes no presses is not pressed.
        assert!(!activate(&surface, &key(0x0D)));
        let mut mask = EventMask::default();
        mask.set(EventKind::Press, true);
        apply(
            &surface,
            &[MountItem::Events {
                id: 2,
                events: mask,
            }],
        );
        assert!(focused_control(&surface).is_some());
        surface.record_events();
        assert!(activate(&surface, &key(0x0D)), "Return");
        assert!(activate(&surface, &key(0x20)), "Space");
        assert_eq!(
            surface.take_events(),
            vec![
                (view.id(), EventKind::Press, EventPayload::None),
                (view.id(), EventKind::Press, EventPayload::None),
            ]
        );
        // Auto-repeats stay consumed by the control without pressing it again.
        for vk in [0x0D, 0x20] {
            let mut held = key(vk);
            held.repeat = true;
            assert!(activate(&surface, &held), "a repeat stays the control's");
        }
        assert!(surface.take_events().is_empty(), "repeats press nothing");
        assert!(!activate(&surface, &key(0x41)), "another key");
        let mut ctrl = key(0x0D);
        ctrl.modifiers.ctrl = true;
        assert!(!activate(&surface, &ctrl), "a shortcut, not a press");
        let mut up = key(0x0D);
        up.down = false;
        assert!(!activate(&surface, &up), "the release presses nothing");
        let mut props = view.state().props.clone();
        props.accessibility.state.disabled = true;
        apply(&surface, &[MountItem::ViewProps { id: 2, props }]);
        assert!(!activate(&surface, &key(0x0D)), "a disabled control");
    }

    #[test]
    fn the_event_reports_the_transition() {
        let mut down = key(0x41);
        down.scan = 0x1E;
        down.repeat = true;
        let event = core_event(&down, true, true);
        assert!(event.default_prevented);
        assert_eq!(event.code, "KeyA");
        assert!(event.repeat, "the message's previous-key-state bit");
        let event = core_event(&down, false, false);
        assert!(!event.default_prevented);
        assert!(!event.repeat, "a release is never an auto-repeat");
        assert_eq!(event.code, "KeyA", "a release names the same physical key");
        // Control makes a shortcut, not another key.
        let mut ctrl = key(0x41);
        ctrl.scan = 0x1E;
        ctrl.modifiers.ctrl = true;
        let event = core_event(&ctrl, true, false);
        assert_eq!(event.code, "KeyA");
        assert!(!event.default_prevented);
    }

    /// A modal root `id`, presented without animation.
    fn modal(surface: &std::rc::Rc<Surface>, id: NodeId) -> NshView {
        use nsh_core::{ModalAnimation, ModalConfig};
        let view = NshView::new(id, ViewKind::Modal);
        view.state_mut().frame = rect(0.0, 0.0, 400.0, 400.0);
        crate::navigation::modal_config(
            surface,
            &view,
            &ModalConfig {
                animation: ModalAnimation::None,
                ..Default::default()
            },
        );
        view
    }

    /// A view `id` under `parent`.
    fn under(
        surface: &std::rc::Rc<Surface>,
        parent: NodeId,
        id: NodeId,
        focusable: bool,
    ) -> NshView {
        apply(
            surface,
            &[
                MountItem::Create {
                    id,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent,
                    child: id,
                    before: None,
                },
                MountItem::Frame {
                    id,
                    frame: rect(0.0, 0.0, 100.0, 40.0),
                },
            ],
        );
        let view = surface.view(id).expect("the view");
        let mut props: ViewProps = (*view.state().props).clone();
        props.focusable = focusable.then_some(true);
        apply(
            surface,
            &[MountItem::ViewProps {
                id,
                props: Box::new(props),
            }],
        );
        view
    }

    /// A view a native surface mounted at a root it does not logically live
    /// under (an `Overlay`, portaled by core) follows `key_parent` for its
    /// keyboard interest and capture: only its logical ancestors count, not
    /// the mounted parent or a sibling portal's views.
    #[test]
    fn a_portaled_views_keys_follow_its_logical_ancestors() {
        let surface = surface();
        // The logical ancestor, not the root, hears keys and captures one.
        let ancestor = under(&surface, ROOT_ID, 2, false);
        let mut mask = EventMask::default();
        mask.set(EventKind::KeyDown, true);
        apply(
            &surface,
            &[MountItem::Events {
                id: 2,
                events: mask,
            }],
        );
        let escape = stroke("escape");
        let mut props = ancestor.state().props.clone();
        props.key_capture = nsh_core::KeyCapture::keys([escape]);
        apply(&surface, &[MountItem::ViewProps { id: 2, props }]);
        // The portal: mounted at the root, logically under the ancestor.
        let portal = under(&surface, ROOT_ID, 4, false);
        let mut props = portal.state().props.clone();
        props.key_parent = Some(2);
        apply(&surface, &[MountItem::ViewProps { id: 4, props }]);
        let child = under(&surface, 4, 6, true);
        assert_eq!(
            portal.parent_view().map(|view| view.id()),
            Some(ROOT_ID),
            "the mounted parent is the root, not the logical one"
        );
        assert!(focus_control(&surface, &child));
        assert!(
            listens(&surface, &child),
            "the logical ancestor's listener is heard"
        );
        assert!(
            captures(&surface, &child, Some(&escape)),
            "the logical ancestor captures"
        );
        assert!(press(&surface, &key(0x1B)));
        // The raw payload keeps the source's key and code (`""`: the
        // synthetic event has no scan code).
        let reported = core_event(&key(0x1B), true, true);
        assert_eq!(reported.key.as_str(), "Escape");
        assert_eq!(reported.code, "");
        assert!(reported.default_prevented);
        assert!(!reported.is_composing);
        let composing = core_event(&key(crate::keymap::VK_PROCESSKEY), true, false);
        assert!(composing.is_composing);
        // An unrelated sibling portal has no such ancestor: nothing is
        // heard or captured, and a key there is not consumed.
        let sibling = under(&surface, ROOT_ID, 8, false);
        let other = under(&surface, 8, 10, true);
        assert!(sibling.parent_view().is_some());
        assert!(!listens(&surface, &other));
        assert!(!captures(&surface, &other, Some(&escape)));
        assert!(focus_control(&surface, &other));
        assert!(!press(&surface, &key(0x1B)));
    }

    #[test]
    fn a_modal_restores_the_custom_focus_it_took() {
        let surface = surface();
        let view = focusable(&surface, 2);
        assert!(focus_control(&surface, &view));
        let dialog = modal(&surface, 4);
        crate::navigation::present(&surface, &dialog);
        assert!(
            focused_in(&surface, ROOT_ID).is_none(),
            "the modal takes the keyboard from the view behind it"
        );
        crate::navigation::dismiss(&surface, &dialog);
        assert_eq!(
            focused_in(&surface, ROOT_ID).as_ref(),
            Some(&view),
            "closing the modal gives the focus back, as a field's"
        );
        // A view that is gone, disabled or no longer a stop restores
        // nothing.
        let dialog = modal(&surface, 6);
        crate::navigation::present(&surface, &dialog);
        let mut props: ViewProps = (*view.state().props).clone();
        props.accessibility.state.disabled = true;
        apply(
            &surface,
            &[MountItem::ViewProps {
                id: 2,
                props: Box::new(props),
            }],
        );
        crate::navigation::dismiss(&surface, &dialog);
        assert!(focused_in(&surface, ROOT_ID).is_none());
        let mut props: ViewProps = (*view.state().props).clone();
        props.accessibility.state.disabled = false;
        apply(
            &surface,
            &[MountItem::ViewProps {
                id: 2,
                props: Box::new(props),
            }],
        );
        assert!(focus_control(&surface, &view));
        let dialog = modal(&surface, 8);
        crate::navigation::present(&surface, &dialog);
        apply(&surface, &[MountItem::Delete { id: 2 }]);
        crate::navigation::dismiss(&surface, &dialog);
        assert!(focused_in(&surface, ROOT_ID).is_none());
    }

    /// A removed view an app keeps has no `FOCUSED` state left, so that the
    /// next focus is a change to report once it is back, whether the view
    /// itself or one around it was removed, or its window closed.
    #[test]
    fn a_removed_view_drops_its_focused_state() {
        let focused = |view: &NshView| view.state().states & nsh_core::tailwind::state::FOCUSED;
        let surface = surface();
        let around = focusable(&surface, 2);
        let inside = focusable(&surface, 3);
        let insert = |parent, child| MountItem::Insert {
            parent,
            child,
            before: None,
        };
        apply(&surface, &[MountItem::Remove { id: 3 }, insert(2, 3)]);
        surface.record_events();
        for view in [&around, &inside] {
            assert!(focus_control(&surface, view));
            assert_ne!(focused(view), 0);
            surface.take_events();
            apply(&surface, &[MountItem::Remove { id: 2 }]);
            assert!(focused_in(&surface, ROOT_ID).is_none());
            assert_eq!(focused(view), 0, "removed");
            assert!(surface.take_events().is_empty(), "the core blurs it");
            apply(&surface, &[insert(ROOT_ID, 2)]);
            assert!(focus_control(&surface, view));
            assert_ne!(focused(view), 0, "back and focused again");
            forget_window(&surface, ROOT_ID);
            assert_eq!(focused(view), 0, "its window closed");
        }
    }

    /// A focused view a batch takes out of one parent and puts in another
    /// has lost the focus, which it hears once: the core, for which it never
    /// left the window, tells nothing. Put in the new parent without being
    /// taken out first, it keeps the focus.
    #[test]
    fn a_focused_view_moved_to_another_parent_hears_one_blur_or_keeps_the_focus() {
        let surface = surface();
        let batch = |items: &[MountItem]| {
            let mut mounter = surface.mounter.borrow_mut();
            mounter.begin_batch();
            for item in items {
                mounter.apply(&surface, item);
            }
            mounter.end_batch(&surface);
        };
        let insert = |parent, child| MountItem::Insert {
            parent,
            child,
            before: None,
        };
        let remove = |id| MountItem::Remove { id };
        let focus = |id| MountItem::Command {
            id,
            command: nsh_core::Command::Focus,
        };
        // Two parents, and in the first a view (12) with a view (13) in it,
        // and a field (14).
        for id in [10, 11, 12, 13] {
            focusable(&surface, id);
        }
        batch(&[
            MountItem::Create {
                id: 14,
                kind: ViewKind::Input,
            },
            insert(10, 14),
            remove(12),
            insert(10, 12),
            remove(13),
            insert(12, 13),
        ]);
        let field = surface.view(14).expect("the field");
        crate::text_input::config(&surface, &field, &nsh_core::InputConfig::default());
        for kind in [EventKind::Focus, EventKind::Blur] {
            field.state_mut().events.set(kind, true);
        }
        surface.record_events();
        let heard = || -> Vec<_> {
            let events = surface.take_events().into_iter();
            events
                .filter(|(_, kind, _)| matches!(kind, EventKind::Focus | EventKind::Blur))
                .map(|(id, kind, _)| (id, kind))
                .collect()
        };
        let focused = || {
            focused_in(&surface, ROOT_ID)
                .or_else(|| crate::text_input::focused(&surface))
                .map(|view| view.id())
        };
        // The focused view, and the one moved: itself, or the one around it.
        for (id, moved) in [(12, 12), (13, 12), (14, 14)] {
            let state = || surface.view(id).expect("it").state().states;
            let bit = nsh_core::tailwind::state::FOCUSED;
            batch(&[focus(id)]);
            assert_eq!(heard(), [(id, EventKind::Focus)]);

            batch(&[insert(11, moved)]);
            assert_eq!(heard(), [], "{id}: put in from the old parent");
            assert_eq!(focused(), Some(id));
            assert_ne!(state() & bit, 0);

            batch(&[remove(moved), insert(10, moved)]);
            assert_eq!(heard(), [(id, EventKind::Blur)], "{id}: taken out first");
            assert_eq!(focused(), None);
            assert_eq!(state() & bit, 0);

            // Focused again in the same batch: the blur comes first.
            batch(&[focus(id)]);
            heard();
            batch(&[remove(moved), insert(11, moved), focus(id)]);
            assert_eq!(heard(), [(id, EventKind::Blur), (id, EventKind::Focus)]);
            assert_eq!(focused(), Some(id));

            // Out for good, the core blurs it; back later, it hears nothing.
            batch(&[remove(moved)]);
            batch(&[insert(10, moved)]);
            assert_eq!(heard(), [], "{id}: removed");
            assert_eq!(focused(), None);
        }
        // In a parent that is itself put in the tree later in the batch.
        batch(&[focus(12)]);
        heard();
        batch(&[remove(11), remove(12), insert(11, 12), insert(ROOT_ID, 11)]);
        assert_eq!(heard(), [(12, EventKind::Blur)]);
        // Out of a modal the batch dismisses: heard before the focus the
        // modal gives back.
        batch(&[
            focus(12),
            MountItem::Create {
                id: 15,
                kind: ViewKind::Modal,
            },
            insert(ROOT_ID, 15),
            remove(14),
            insert(15, 14),
            focus(14),
        ]);
        assert_eq!(focused(), Some(14));
        heard();
        batch(&[remove(14), insert(10, 14), remove(15)]);
        assert_eq!(heard(), [(14, EventKind::Blur), (12, EventKind::Focus)]);
        // Fading out of a view that moves, it is still in the tree, but only
        // to animate: the core blurs it.
        batch(&[focus(13)]);
        heard();
        batch(&[
            MountItem::LayoutAnimation(nsh_core::LayoutAnimation::EASE_IN_EASE_OUT),
            remove(13),
            remove(12),
            insert(11, 12),
        ]);
        assert!(surface.view(13).expect("it").attached());
        assert_eq!(heard(), []);
    }

    /// The blur in a removed modal is still reported, as the core does not
    /// blur the views of one that is only hidden.
    #[test]
    fn a_removed_modal_reports_the_blur_in_it() {
        let surface = surface();
        apply(
            &surface,
            &[
                MountItem::Create {
                    id: 4,
                    kind: ViewKind::Modal,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 4,
                    before: None,
                },
            ],
        );
        let view = under(&surface, 4, 6, true);
        assert!(focus_control(&surface, &view));
        surface.record_events();
        apply(&surface, &[MountItem::Remove { id: 4 }]);
        let events: Vec<_> = surface
            .take_events()
            .into_iter()
            .map(|(id, kind, _)| (id, kind))
            .collect();
        assert_eq!(events, [(6, EventKind::Blur)]);
        assert_eq!(view.state().states & nsh_core::tailwind::state::FOCUSED, 0);
    }

    #[test]
    fn keypad_keys_are_the_navigation_keys_with_num_lock_off() {
        for (vk, name) in [
            (0x60, "Insert"),
            (0x61, "End"),
            (0x62, "ArrowDown"),
            (0x63, "PageDown"),
            (0x64, "ArrowLeft"),
            (0x65, "Clear"),
            (0x66, "ArrowRight"),
            (0x67, "Home"),
            (0x68, "ArrowUp"),
            (0x69, "PageUp"),
            (0x6E, "Delete"),
        ] {
            assert_eq!(keypad_navigation(vk), Some(name), "{vk:#x}");
        }
        assert!(keypad_navigation(0x41).is_none());
    }

    /// AltGr (Windows reports it as Control+Alt) keeps the character the
    /// source translates, when it has one; a dead key stays `Unidentified`,
    /// and a control character is not the key's name, so the key without
    /// Control/Alt is used.
    #[test]
    fn the_logical_key_prefers_the_sources_actual_character() {
        let mut event = key(0x41);
        event.scan = 0x1E;
        let mut state = [0u8; 256];
        // Control and Alt down, as AltGr is reported.
        state[0x11] = 0x80;
        state[0x12] = 0x80;
        // SAFETY: a full keyboard-state array for this thread.
        if unsafe { SetKeyboardState(&state) }.is_err() {
            // A thread that cannot set its key state has no AltGr state to
            // exercise here.
            return;
        }
        let actual = translation(&event, &actual_state());
        let expected = match actual {
            Translation::Char(c) => Some(c),
            Translation::Dead => None,
            Translation::None => match translation(&event, &logical_state()) {
                Translation::Char(c) => Some(c),
                Translation::Dead => None,
                Translation::None => mapped_char(event.vk).filter(|c| !c.is_control()),
            },
        };
        let reported = core_event(&event, true, false);
        match expected {
            Some(character) => {
                assert_eq!(reported.key.as_str(), character.to_string().as_str())
            }
            None => assert_eq!(reported.key.as_str(), "Unidentified"),
        }
        if let Translation::Char(character) = actual {
            assert_eq!(
                reported.key.as_str(),
                character.to_string().as_str(),
                "the source's actual character wins (AltGr)"
            );
        }
        let clear = [0u8; 256];
        // SAFETY: as above.
        let _ = unsafe { SetKeyboardState(&clear) };
    }

    /// `ToUnicodeEx` runs with its no-state-change flag: a dead key read
    /// for an event is not stored, so asking twice is still the dead key
    /// (a state-changing call would compose it with itself). The setup
    /// looks for a dead key on this layout; one without any checks nothing.
    /// An AltGr-layer-only dead key is covered by the same flag, though
    /// `MapVirtualKeyEx` cannot name it.
    #[test]
    fn translations_do_not_store_a_dead_key() {
        let Some(vk) = (0x20u16..=0xFF).find(|vk| dead_key(*vk)) else {
            return;
        };
        let event = key(vk);
        let state = actual_state();
        assert!(translated(&event, &state).is_none(), "{vk:#x} is dead");
        assert!(
            translated(&event, &state).is_none(),
            "{vk:#x} composed with itself: the dead key was stored"
        );
    }

    /// Dead keys on any layer (`Translation::Dead`) never fall back to the
    /// modifier-stripped logical state or unshifted VK map, while a printable
    /// character on a Shift or AltGr layer (including on a base dead key) is
    /// returned directly and only `Translation::None` falls back.
    #[test]
    fn logical_char_respects_dead_keys_on_every_layer() {
        // Actual printable character wins without consulting fallbacks (e.g.
        // Shift+^ -> '°' on German, or AltGr on a base dead key).
        assert_eq!(
            logical_char_from(
                Translation::Char('°'),
                || panic!("printable actual char must not consult logical state"),
                || panic!("printable actual char must not consult mapped_char"),
            ),
            Some('°')
        );

        // Shift/AltGr-layer dead key never falls back to the unshifted base
        // character or VK map.
        assert_eq!(
            logical_char_from(
                Translation::Dead,
                || panic!("actual dead key must not fall back to logical state"),
                || panic!("actual dead key must not fall back to mapped_char"),
            ),
            None
        );

        // Control/Alt shortcut that produced no printable actual char falls
        // back to the modifier-stripped logical translation (e.g. Ctrl+A).
        assert_eq!(
            logical_char_from(
                Translation::None,
                || Translation::Char('a'),
                || panic!("logical char must not consult mapped_char"),
            ),
            Some('a')
        );

        // Shortcut on a dead key (e.g. Ctrl+<base dead key> or
        // Ctrl+Shift+<Shift dead key>) never falls back to mapped_char.
        assert_eq!(
            logical_char_from(
                Translation::None,
                || Translation::Dead,
                || panic!("logical dead key must not fall back to mapped_char"),
            ),
            None
        );

        // When neither ToUnicodeEx pass produces a character or dead key, a
        // printable mapped_char is used and control characters are rejected.
        assert_eq!(
            logical_char_from(Translation::None, || Translation::None, || Some('a')),
            Some('a')
        );
        assert_eq!(
            logical_char_from(Translation::None, || Translation::None, || Some('\x01')),
            None
        );
        assert_eq!(
            logical_char_from(Translation::None, || Translation::None, || None),
            None
        );
    }

    /// A disabled region (#4612): Tab passes every stop in it, and a stop
    /// in it that has the focus gives the focus up once the batch that
    /// disabled the region is applied.
    #[test]
    fn tab_passes_a_disabled_region_and_its_focus_is_given_up() {
        let surface = surface();
        let first = focusable(&surface, 2);
        let panel = focusable(&surface, 3);
        let inner = focusable(&surface, 4);
        apply(
            &surface,
            &[
                MountItem::Remove { id: 4 },
                MountItem::Insert {
                    parent: 3,
                    child: 4,
                    before: None,
                },
            ],
        );
        assert!(focus_control(&surface, &inner));
        let mut props: ViewProps = (*panel.state().props).clone();
        props.focusable = None;
        props.accessibility.state.disabled = true;
        apply(
            &surface,
            &[MountItem::ViewProps {
                id: 3,
                props: Box::new(props),
            }],
        );
        release_hidden_focus(&surface);
        assert!(surface.keyboard.focus.borrow().is_empty());
        assert!(focus_control(&surface, &first));
        // Only `first` is left: Tab stays on it.
        crate::input::tab(&surface, &key(0x09));
        assert_eq!(focused_in(&surface, ROOT_ID).as_ref(), Some(&first));
        crate::input::tab(&surface, &key(0x09));
        assert_eq!(focused_in(&surface, ROOT_ID).as_ref(), Some(&first));
    }

    /// A `zIndex` that raises a view moves it among its siblings' paint
    /// order only: Tab and Shift+Tab keep the tree order (#6276).
    #[test]
    fn tab_keeps_tree_order_when_a_view_is_raised() {
        let surface = surface();
        let start = focusable(&surface, 2);
        let rail = focusable(&surface, 3);
        let page = focusable(&surface, 4);
        // `rail` raised: drawn last.
        apply(
            &surface,
            &[
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 3,
                    before: None,
                },
                MountItem::TreeOrder(vec![ROOT_ID, 2, 3, 4]),
            ],
        );
        assert!(focus_control(&surface, &start));
        crate::input::tab(&surface, &key(0x09));
        assert_eq!(focused_in(&surface, ROOT_ID).as_ref(), Some(&rail));
        crate::input::tab(&surface, &key(0x09));
        assert_eq!(focused_in(&surface, ROOT_ID).as_ref(), Some(&page));
        crate::input::tab_from(&surface, Some(&page), true);
        assert_eq!(focused_in(&surface, ROOT_ID).as_ref(), Some(&rail));
    }

    /// A stop `display: none` holds (laid out at no size) is passed by Tab,
    /// and a focused stop that hides so gives up the focus once the batch
    /// that hid it is applied, as on macOS.
    #[test]
    fn tab_passes_a_stop_at_no_size_and_a_hidden_focus_is_given_up() {
        let surface = surface();
        let gone = focusable(&surface, 2);
        let shown = focusable(&surface, 4);
        let empty = rect(0.0, 0.0, 0.0, 0.0);
        apply(
            &surface,
            &[MountItem::Frame {
                id: 2,
                frame: empty,
            }],
        );
        assert!(!is_stop(&gone));
        assert!(crate::input::tab(&surface, &key(0x09)));
        assert_eq!(focused_in(&surface, ROOT_ID).as_ref(), Some(&shown));
        // The focused stop hides: the batch's end takes the focus from it.
        apply(
            &surface,
            &[MountItem::Frame {
                id: 4,
                frame: empty,
            }],
        );
        release_hidden_focus(&surface);
        assert!(surface.keyboard.focus.borrow().is_empty());
        // `visibility: hidden` around a focused stop does too.
        apply(
            &surface,
            &[MountItem::Frame {
                id: 4,
                frame: rect(0.0, 0.0, 100.0, 40.0),
            }],
        );
        assert!(focus_control(&surface, &shown));
        surface.root.state_mut().style.hidden = true;
        release_hidden_focus(&surface);
        assert!(surface.keyboard.focus.borrow().is_empty());
    }

    #[test]
    fn focus_and_tab_walk_the_focus_stops() {
        let surface = surface();
        let first = focusable(&surface, 2);
        let second = focusable(&surface, 4);
        assert!(focus_control(&surface, &first));
        assert_eq!(focused_in(&surface, ROOT_ID).as_ref(), Some(&first));
        assert!(!is_stop(&surface.root));
        // Tab moves to the next stop and Shift+Tab back.
        let tab = key(0x09);
        assert!(crate::input::tab(&surface, &tab));
        assert_eq!(focused_in(&surface, ROOT_ID).as_ref(), Some(&second));
        let back = KeyEvent {
            modifiers: Modifiers {
                shift: true,
                ..Default::default()
            },
            ..tab
        };
        assert!(crate::input::tab(&surface, &back));
        assert_eq!(focused_in(&surface, ROOT_ID).as_ref(), Some(&first));
        // A press on the top view focuses it.
        crate::input::pointer(
            &surface,
            crate::input::PointerEvent {
                kind: crate::input::PointerKind::Down,
                x: 10.0,
                y: 10.0,
                button: 0,
                buttons: 1,
                pointer: 1,
                touch: false,
                pen: false,
                time: 0.0,
                clicks: 1,
                modifiers: Modifiers::default(),
            },
        );
        assert_eq!(focused_in(&surface, ROOT_ID).as_ref(), Some(&second));
        // Removed: the focus goes with the view.
        apply(&surface, &[MountItem::Delete { id: 4 }]);
        assert!(focused_in(&surface, ROOT_ID).is_none());
    }

    /// An `Input` view `id` under `parent` with a non-empty frame and `config`.
    fn input_under(
        surface: &std::rc::Rc<Surface>,
        parent: NodeId,
        id: NodeId,
        config: nsh_core::InputConfig,
    ) -> NshView {
        apply(
            surface,
            &[
                MountItem::Create {
                    id,
                    kind: ViewKind::Input,
                },
                MountItem::Insert {
                    parent,
                    child: id,
                    before: None,
                },
                MountItem::Frame {
                    id,
                    frame: rect(0.0, 0.0, 100.0, 40.0),
                },
                MountItem::Input {
                    id,
                    config: Box::new(config),
                },
            ],
        );
        surface.view(id).expect("the input")
    }

    /// `captureKeys="text"`: which keys type into an input and which stay on
    /// the focused view.
    #[test]
    fn typing_keys_are_characters_and_dead_keys() {
        let with = |vk: u16, modifiers: Modifiers| KeyEvent {
            modifiers,
            ..key(vk)
        };
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };
        let alt = Modifiers {
            alt: true,
            ..Modifiers::default()
        };
        let meta = Modifiers {
            meta: true,
            ..Modifiers::default()
        };
        let ctrl_alt = Modifiers {
            ctrl: true,
            alt: true,
            ..Modifiers::default()
        };

        // Letters, Shift+letter, digits, punctuation and numpad operators type.
        for ev in [
            key(0x41),
            with(0x45, shift),
            key(0x30),
            key(0x39),
            key(0xBE),
            key(0x6A),
            key(0x6B),
            key(0x6D),
            key(0x6F),
        ] {
            assert!(types_text(&ev), "expected {ev:?} to type text");
        }

        // Shortcuts, named keys, Space, modifier keys and IME process keys stay.
        for ev in [
            with(0x41, ctrl),
            with(0x46, alt),
            with(0x4B, meta),
            key(0x20),
            with(0x20, shift),
            key(0x1B),
            key(0x0D),
            key(0x09),
            key(0x08),
            key(0x2E),
            key(0x2D),
            key(0x25),
            key(0x26),
            key(0x27),
            key(0x28),
            key(0x24),
            key(0x23),
            key(0x21),
            key(0x22),
            key(0x5D),
            key(0x70),
            key(0x7B),
            key(0x87),
            key(0x10),
            key(0xA0),
            key(0x11),
            key(0xA2),
            key(0x12),
            key(0xA4),
            key(0x5B),
            key(0x14),
            key(0x90),
            key(crate::keymap::VK_PROCESSKEY),
        ] {
            assert!(!types_text(&ev), "expected {ev:?} not to type text");
        }

        // Dead keys on the active layout count as typing without mutating
        // pending dead-key state.
        if let Some(vk) = (0x20u16..=0xFF).find(|vk| dead_key(*vk)) {
            let dead = key(vk);
            assert!(types_text(&dead), "{vk:#x} is a dead key");
            assert!(
                types_text(&dead),
                "{vk:#x} remains a dead key without mutating thread state"
            );
            assert!(translated(&dead, &actual_state()).is_none());
        }

        // Left Ctrl + Left Alt is a shortcut, never text; AltGr (Left Ctrl +
        // Right Alt) types iff the active layout maps that key on its AltGr
        // layer to a non-space character or dead key.
        let saved = actual_state();
        let mut left_ctrl_alt = saved;
        left_ctrl_alt[0x11] = 0x80;
        left_ctrl_alt[0xA2] = 0x80;
        left_ctrl_alt[0x12] = 0x80;
        left_ctrl_alt[0xA4] = 0x80;
        left_ctrl_alt[0xA5] = 0;
        // SAFETY: full keyboard-state array for this thread.
        if unsafe { SetKeyboardState(&left_ctrl_alt) }.is_ok() {
            assert!(!types_text(&with(0x51, ctrl_alt)));
            let mut alt_gr = left_ctrl_alt;
            alt_gr[0xA4] = 0;
            alt_gr[0xA5] = 0x80;
            // SAFETY: as above.
            if unsafe { SetKeyboardState(&alt_gr) }.is_ok() {
                let q = with(0x51, ctrl_alt);
                let expected = match translation(&q, &actual_state()) {
                    Translation::Char(c) => c != ' ',
                    Translation::Dead => true,
                    Translation::None => false,
                };
                assert_eq!(types_text(&q), expected);
            }
            // SAFETY: restore the thread's prior keyboard state.
            let _ = unsafe { SetKeyboardState(&saved) };
        }
    }

    /// `captureKeys="text"` over a real Win32 message loop: typing moves focus
    /// to the first visible, enabled, editable `Input`, reports
    /// `default_prevented` on the previously focused view, leaves `WM_KEYDOWN`
    /// translatable so `TranslateMessage` queues `WM_CHAR`, and delivers the
    /// typed character to the input. Non-typing keys and disabled rule
    /// ancestors keep focus where it was.
    #[test]
    fn capture_keys_text_moves_focus_and_delivers_the_character() {
        use nsh_core::{InputConfig, KeyCapture, ViewStyle};
        use windows::Win32::{
            Foundation::{LPARAM, WPARAM},
            UI::WindowsAndMessaging::{
                DestroyWindow, DispatchMessageW, PM_REMOVE, PostMessageW, TranslateMessage,
            },
        };

        let surface = Surface::new(Default::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 400.0, 400.0);
        let hwnd = crate::window::create(
            &surface,
            "NSH captureKeys text test",
            (400, 400),
            None,
            false,
        )
        .unwrap();

        let container = under(&surface, ROOT_ID, 2, false);
        let stop = under(&surface, 2, 3, true);
        let mut mask = EventMask::default();
        mask.set(EventKind::Press, true);
        mask.set(EventKind::KeyDown, true);
        apply(
            &surface,
            &[MountItem::Events {
                id: 3,
                events: mask,
            }],
        );

        // Skipped inputs before the real target: hidden, disabled, zero-area
        // (`display: none`), and read-only (`editable: false`).
        let _hidden = input_under(&surface, 2, 4, InputConfig::default());
        apply(
            &surface,
            &[MountItem::ViewStyle {
                id: 4,
                style: Box::new(ViewStyle {
                    hidden: true,
                    ..Default::default()
                }),
            }],
        );
        let disabled_input = input_under(&surface, 2, 5, InputConfig::default());
        let mut props = disabled_input.state().props.clone();
        props.accessibility.state.disabled = true;
        apply(&surface, &[MountItem::ViewProps { id: 5, props }]);

        let _zero_area = input_under(&surface, 2, 6, InputConfig::default());
        apply(
            &surface,
            &[MountItem::Frame {
                id: 6,
                frame: rect(0.0, 0.0, 0.0, 0.0),
            }],
        );

        let _read_only = input_under(
            &surface,
            2,
            7,
            InputConfig {
                editable: false,
                ..InputConfig::default()
            },
        );
        let input = input_under(&surface, 2, 8, InputConfig::default());

        let mut props = container.state().props.clone();
        props.key_capture = KeyCapture::Text;
        apply(&surface, &[MountItem::ViewProps { id: 2, props }]);

        let drain = || {
            let mut msg = MSG::default();
            // SAFETY: draining messages for this test's own window.
            unsafe {
                while PeekMessageW(&mut msg, Some(hwnd), 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        };
        let post_key = |vk: u16, scan: usize| {
            // SAFETY: posting to this test's own window.
            unsafe {
                PostMessageW(
                    Some(hwnd),
                    WM_KEYDOWN,
                    WPARAM(vk as usize),
                    LPARAM((1 | (scan << 16)) as isize),
                )
                .unwrap();
            }
        };

        assert!(focus_control(&surface, &stop));
        drain();

        // Non-typing keys (Escape, Left, Space, Ctrl+A) stay on `stop`.
        for (vk, scan) in [(0x1B, 0x01), (0x25, 0x4B), (0x20, 0x39)] {
            post_key(vk, scan);
            drain();
            assert_eq!(focused_in(&surface, ROOT_ID).as_ref(), Some(&stop));
            assert!(crate::text_input::focused_in(&surface, ROOT_ID).is_none());
        }
        let mut ctrl_a = key(0x41);
        ctrl_a.modifiers.ctrl = true;
        crate::input::key(&surface, ctrl_a);
        assert_eq!(focused_in(&surface, ROOT_ID).as_ref(), Some(&stop));
        assert!(crate::text_input::focused_in(&surface, ROOT_ID).is_none());
        assert_eq!(crate::text_input::current_text(&input).as_deref(), Some(""));

        // A typing key stays translatable (`WM_KEYDOWN`), focuses `input`,
        // reports `default_prevented` on `stop`, and delivers `WM_CHAR`.
        surface.record_events();
        let expected_char = translated(&key(0x41), &actual_state()).map(|c| c.to_string());
        post_key(0x41, 0x1E);
        let mut msg = MSG::default();
        let down = loop {
            // SAFETY: reading from this test's own window queue.
            assert!(unsafe { PeekMessageW(&mut msg, Some(hwnd), 0, 0, PM_REMOVE).as_bool() });
            if msg.message == WM_KEYDOWN || msg.message == crate::window::WM_NSH_KEYDOWN {
                break msg;
            }
            // SAFETY: dispatching unrelated messages.
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        };
        assert_eq!(
            down.message, WM_KEYDOWN,
            "captureKeys=\"text\" must not suppress TranslateMessage"
        );
        // SAFETY: translating and dispatching the posted key message.
        unsafe {
            let _ = TranslateMessage(&down);
            DispatchMessageW(&down);
        }
        assert!(focused_in(&surface, ROOT_ID).is_none());
        assert_eq!(
            crate::text_input::focused_in(&surface, ROOT_ID).as_ref(),
            Some(&input),
            "skipped hidden, disabled, zero-area and read-only inputs"
        );
        let events = surface.take_events();
        assert!(
            events.iter().any(|(id, kind, payload)| {
                *id == stop.id()
                    && *kind == EventKind::KeyDown
                    && matches!(payload, EventPayload::Key(k) if k.default_prevented)
            }),
            "previously focused view hears KeyDown with default_prevented: {events:?}"
        );
        // Dispatch the queued `WM_CHAR` into the newly focused input.
        drain();
        let typed = crate::text_input::current_text(&input).unwrap_or_default();
        assert!(!typed.is_empty(), "the typed character reached the input");
        if let Some(expected) = expected_char {
            assert_eq!(typed, expected);
        }

        // `VK_PACKET` with a queued printable `WM_CHAR` also moves focus and
        // delivers its character; Space via `VK_PACKET` does not.
        assert!(focus_control(&surface, &stop));
        drain();
        // SAFETY: posting `WM_CHAR` to simulate `TranslateMessage` for `VK_PACKET`.
        unsafe {
            PostMessageW(Some(hwnd), WM_CHAR, WPARAM(' ' as usize), LPARAM(1)).unwrap();
        }
        let mut packet = key(0xE7);
        packet.translated = true;
        assert!(!press(&surface, &packet));
        assert_eq!(focused_in(&surface, ROOT_ID).as_ref(), Some(&stop));
        drain();
        // SAFETY: posting `WM_CHAR` for a printable Unicode character.
        unsafe {
            PostMessageW(Some(hwnd), WM_CHAR, WPARAM('z' as usize), LPARAM(1)).unwrap();
        }
        assert!(press(&surface, &packet));
        assert_eq!(
            crate::text_input::focused_in(&surface, ROOT_ID).as_ref(),
            Some(&input)
        );
        drain();
        assert!(
            crate::text_input::current_text(&input).is_some_and(|text| text.ends_with('z')),
            "VK_PACKET character reached the input"
        );

        // A disabled rule ancestor does not move focus.
        let before = crate::text_input::current_text(&input).unwrap_or_default();
        assert!(focus_control(&surface, &stop));
        drain();
        let mut props = container.state().props.clone();
        props.accessibility.state.disabled = true;
        apply(&surface, &[MountItem::ViewProps { id: 2, props }]);
        post_key(0x42, 0x30);
        drain();
        assert_eq!(focused_in(&surface, ROOT_ID).as_ref(), Some(&stop));
        assert!(crate::text_input::focused_in(&surface, ROOT_ID).is_none());
        assert_eq!(
            crate::text_input::current_text(&input).as_deref(),
            Some(before.as_str())
        );

        // SAFETY: destroying this test's own window.
        unsafe { DestroyWindow(hwnd).unwrap() };
    }

    /// `captureKeys="text"` when nothing is focused, across portals
    /// (`key_parent`), when an explicit capture matches first, and when a
    /// second input already holds focus.
    #[test]
    fn capture_keys_text_respects_root_portals_explicit_capture_and_focused_inputs() {
        use nsh_core::{InputConfig, KeyCapture};

        let surface = surface();
        let ancestor = under(&surface, ROOT_ID, 2, false);
        let first = input_under(&surface, 2, 3, InputConfig::default());
        let second = input_under(&surface, 2, 4, InputConfig::default());

        let mut props = ancestor.state().props.clone();
        props.key_capture = KeyCapture::Text;
        apply(&surface, &[MountItem::ViewProps { id: 2, props }]);

        // Nothing focused in the window (`key_content` points at `ancestor`):
        // typing moves straight into `first`.
        let mut root_props = surface.root.state().props.clone();
        root_props.key_content = Some(2);
        apply(
            &surface,
            &[MountItem::ViewProps {
                id: ROOT_ID,
                props: root_props,
            }],
        );
        assert!(focused_in(&surface, ROOT_ID).is_none());
        assert!(crate::text_input::focused_in(&surface, ROOT_ID).is_none());
        assert!(press(&surface, &key(0x41)));
        assert_eq!(
            crate::text_input::focused_in(&surface, ROOT_ID).as_ref(),
            Some(&first)
        );

        // When a second input is already focused, typing stays there instead
        // of jumping back to the first input.
        crate::text_input::focus(&second);
        assert_eq!(
            crate::text_input::focused_in(&surface, ROOT_ID).as_ref(),
            Some(&second)
        );
        assert!(!press(&surface, &key(0x41)));
        assert_eq!(
            crate::text_input::focused_in(&surface, ROOT_ID).as_ref(),
            Some(&second)
        );

        // A portaled view (`key_parent` -> `ancestor`) moves focus to `first`;
        // an unrelated sibling portal does not.
        let portal = under(&surface, ROOT_ID, 5, false);
        let mut props = portal.state().props.clone();
        props.key_parent = Some(2);
        apply(&surface, &[MountItem::ViewProps { id: 5, props }]);
        let portal_stop = under(&surface, 5, 6, true);
        assert!(focus_control(&surface, &portal_stop));
        assert!(press(&surface, &key(0x41)));
        assert_eq!(
            crate::text_input::focused_in(&surface, ROOT_ID).as_ref(),
            Some(&first)
        );
        let sibling_portal = under(&surface, ROOT_ID, 7, false);
        let sibling_stop = under(&surface, 7, 8, true);
        assert!(sibling_portal.parent_view().is_some());
        assert!(focus_control(&surface, &sibling_stop));
        assert!(!press(&surface, &key(0x41)));
        assert_eq!(focused_in(&surface, ROOT_ID).as_ref(), Some(&sibling_stop));
        assert!(crate::text_input::focused_in(&surface, ROOT_ID).is_none());

        // An explicit `captureKeys` on a descendant wins over `KeyCapture::Text`.
        let mut props = portal_stop.state().props.clone();
        props.key_capture = KeyCapture::keys([stroke("a")]);
        apply(&surface, &[MountItem::ViewProps { id: 6, props }]);
        assert!(focus_control(&surface, &portal_stop));
        assert!(press(&surface, &key(0x41)));
        assert_eq!(focused_in(&surface, ROOT_ID).as_ref(), Some(&portal_stop));
        assert!(crate::text_input::focused_in(&surface, ROOT_ID).is_none());
    }

    fn alert_dialog(id: u32) -> nsh_core::AlertDialogRequest {
        nsh_core::AlertDialogRequest {
            id,
            title: Some("Confirm?".into()),
            message: None,
            buttons: vec![
                nsh_core::DialogButton {
                    text: "Cancel".into(),
                    style: nsh_core::DialogButtonStyle::Cancel,
                },
                nsh_core::DialogButton {
                    text: "OK".into(),
                    style: nsh_core::DialogButtonStyle::Default,
                },
            ],
            cancelable: true,
            sheet: false,
            input: None,
        }
    }

    /// Windows' close shortcut (`Alt+F4`) is never captured, not even under
    /// `KeyCapture::All` or an explicit `KeyCapture::keys` rule: the focused
    /// view still receives `KeyDown`/`KeyUp` with `default_prevented: false`.
    /// `Ctrl+Q`, `F11`, non-close `F4` variants, and modifier keys remain
    /// capturable for terminal and editor views.
    #[test]
    fn alt_f4_is_never_captured_while_ctrl_q_and_f11_stay_capturable() {
        let surface = surface();
        let view = focusable(&surface, 2);
        let mut mask = EventMask::default();
        mask.set(EventKind::KeyDown, true);
        mask.set(EventKind::KeyUp, true);
        apply(
            &surface,
            &[MountItem::Events {
                id: 2,
                events: mask,
            }],
        );
        let set_capture = |capture: nsh_core::KeyCapture| {
            let mut props = view.state().props.clone();
            props.key_capture = capture;
            apply(&surface, &[MountItem::ViewProps { id: 2, props }]);
        };
        set_capture(nsh_core::KeyCapture::All);
        assert!(focus_control(&surface, &view));

        let with = |vk: u16, modifiers: Modifiers, sys: bool| KeyEvent {
            modifiers,
            sys,
            ..key(vk)
        };
        let alt = Modifiers {
            alt: true,
            ..Modifiers::default()
        };
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };

        let alt_f4_stroke = stroke("alt+f4");
        let alt_f4_down = with(0x73, alt, true);
        assert!(
            !captures(&surface, &view, Some(&alt_f4_stroke)),
            "alt+f4 must not be captured under KeyCapture::All"
        );
        assert!(
            !captured_now(&surface, ROOT_ID, &alt_f4_down),
            "alt+f4 must not suppress translation"
        );
        surface.record_events();
        assert!(
            !press(&surface, &alt_f4_down),
            "alt+f4 must not be consumed by press()"
        );
        let events = surface.take_events();
        assert_eq!(events.len(), 1, "alt+f4 still delivers KeyDown");
        match &events[0] {
            (id, EventKind::KeyDown, EventPayload::Key(reported)) => {
                assert_eq!(*id, view.id());
                assert!(
                    !reported.default_prevented,
                    "alt+f4 KeyDown must report default_prevented = false"
                );
            }
            other => panic!("unexpected event for alt+f4: {other:?}"),
        }

        let alt_f4_up = KeyEvent {
            down: false,
            ..alt_f4_down
        };
        surface.record_events();
        release(&surface, &alt_f4_up);
        let events = surface.take_events();
        assert_eq!(events.len(), 1, "alt+f4 still delivers KeyUp");
        match &events[0] {
            (id, EventKind::KeyUp, EventPayload::Key(reported)) => {
                assert_eq!(*id, view.id());
                assert!(
                    !reported.default_prevented,
                    "alt+f4 KeyUp must report default_prevented = false"
                );
            }
            other => panic!("unexpected release event for alt+f4: {other:?}"),
        }

        // An explicit `KeyCapture::keys` rule naming `alt+f4` cannot take it either.
        set_capture(nsh_core::KeyCapture::keys([alt_f4_stroke]));
        assert!(
            !captures(&surface, &view, Some(&alt_f4_stroke)),
            "alt+f4 must not be captured by explicit KeyCapture::keys"
        );
        assert!(!captured_now(&surface, ROOT_ID, &alt_f4_down));
        assert!(!press(&surface, &alt_f4_down));

        // `Ctrl+Q`, `F11`, non-close `F4` variants, and modifier keys stay
        // captured under `KeyCapture::All`.
        set_capture(nsh_core::KeyCapture::All);
        let ctrl_alt = Modifiers { ctrl: true, ..alt };
        let shift_alt = Modifiers { shift: true, ..alt };
        let meta_alt = Modifiers { meta: true, ..alt };
        for (name, event) in [
            ("ctrl+q", with(0x51, ctrl, false)),
            ("f11", with(0x7A, Modifiers::default(), false)),
            ("f4", with(0x73, Modifiers::default(), false)),
            ("ctrl+alt+f4", with(0x73, ctrl_alt, true)),
            ("shift+alt+f4", with(0x73, shift_alt, true)),
            ("meta+alt+f4", with(0x73, meta_alt, true)),
            ("ctrl+s", with(0x53, ctrl, false)),
            ("shift modifier", with(0x10, shift, false)),
        ] {
            assert!(
                captured_now(&surface, ROOT_ID, &event),
                "{name} should remain captured under KeyCapture::All"
            );
            assert!(
                press(&surface, &event),
                "{name} should remain consumed by press()"
            );
        }
    }

    /// An IME-processed key (`VK_PROCESSKEY`) is never captured, not even under
    /// `KeyCapture::All`: `TranslateMessage` must still see it, and `KeyDown` /
    /// `KeyUp` report `is_composing: true` and `default_prevented: false`.
    #[test]
    fn ime_processkey_is_never_captured() {
        let surface = surface();
        let view = focusable(&surface, 2);
        let mut mask = EventMask::default();
        mask.set(EventKind::KeyDown, true);
        mask.set(EventKind::KeyUp, true);
        apply(
            &surface,
            &[MountItem::Events {
                id: 2,
                events: mask,
            }],
        );
        let mut props = view.state().props.clone();
        props.key_capture = nsh_core::KeyCapture::All;
        apply(&surface, &[MountItem::ViewProps { id: 2, props }]);
        assert!(focus_control(&surface, &view));

        let ime_down = key(crate::keymap::VK_PROCESSKEY);
        assert!(crate::keymap::keystroke(&ime_down).is_none());
        assert!(!captures_event(&surface, &view, &ime_down));
        assert!(!captured_now(&surface, ROOT_ID, &ime_down));
        // Contrast with a non-IME unmapped key (modifier): still captured by `All`.
        assert!(captures_event(&surface, &view, &key(0x10)));

        surface.record_events();
        assert!(!press(&surface, &ime_down));
        let events = surface.take_events();
        assert_eq!(events.len(), 1);
        match &events[0] {
            (id, EventKind::KeyDown, EventPayload::Key(reported)) => {
                assert_eq!(*id, view.id());
                assert_eq!(reported.key.as_str(), "Unidentified");
                assert!(reported.is_composing);
                assert!(!reported.default_prevented);
            }
            other => panic!("unexpected IME KeyDown event: {other:?}"),
        }

        let ime_up = KeyEvent {
            down: false,
            ..ime_down
        };
        surface.record_events();
        release(&surface, &ime_up);
        let events = surface.take_events();
        assert_eq!(events.len(), 1);
        match &events[0] {
            (id, EventKind::KeyUp, EventPayload::Key(reported)) => {
                assert_eq!(*id, view.id());
                assert!(reported.is_composing);
                assert!(!reported.default_prevented);
            }
            other => panic!("unexpected IME KeyUp event: {other:?}"),
        }
    }

    /// A modal alert dialog shown in one window stops `suppress_translation` /
    /// `captured_now` only in that window, leaving capture active in other
    /// windows and resuming once the dialog closes.
    #[test]
    fn modal_alert_stops_capture_in_its_window_only() {
        use windows::Win32::{
            Foundation::{HWND, LPARAM, WPARAM},
            UI::WindowsAndMessaging::{
                DestroyWindow, DispatchMessageW, PM_REMOVE, PeekMessageW, PostMessageW,
                TranslateMessage,
            },
        };

        let app = crate::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface().clone();
        let mut env = surface.environment.get();
        env.reduce_motion = true;
        surface.environment.set(env);

        let hwnd_a = crate::app_window::tests::open_test_window(&surface, 7, None);
        let hwnd_b = crate::app_window::tests::open_test_window(&surface, 8, None);
        let view_a = under(&surface, 7, 20, true);
        let view_b = under(&surface, 8, 21, true);
        for (id, view) in [(20, &view_a), (21, &view_b)] {
            let mut props = view.state().props.clone();
            props.key_capture = nsh_core::KeyCapture::All;
            apply(&surface, &[MountItem::ViewProps { id, props }]);
            assert!(focus_control(&surface, view));
        }

        let drain = |hwnd: HWND| {
            let mut msg = MSG::default();
            // SAFETY: draining queued messages on this thread's own test window.
            unsafe {
                while PeekMessageW(&mut msg, Some(hwnd), 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        };
        let post_and_peek = |hwnd: HWND| -> MSG {
            drain(hwnd);
            // SAFETY: posting and peeking a key down on this thread's own test window.
            unsafe {
                PostMessageW(
                    Some(hwnd),
                    WM_KEYDOWN,
                    WPARAM(0x41),
                    LPARAM(1 | (0x1E << 16)),
                )
                .unwrap();
            }
            let mut msg = MSG::default();
            // SAFETY: removing the posted message; the WH_GETMESSAGE hook runs on it.
            assert!(unsafe { PeekMessageW(&mut msg, Some(hwnd), 0, 0, PM_REMOVE).as_bool() });
            msg
        };

        assert!(captured_now(&surface, 7, &key(0x41)));
        assert!(captured_now(&surface, 8, &key(0x41)));

        crate::system::show_dialog(&surface, 7, &alert_dialog(1));
        assert!(
            !captured_now(&surface, 7, &key(0x41)),
            "alert dialog stops capture in its own window"
        );
        assert!(
            captured_now(&surface, 8, &key(0x41)),
            "alert dialog in window 7 does not affect window 8"
        );
        assert_eq!(
            post_and_peek(hwnd_a).message,
            WM_KEYDOWN,
            "WM_KEYDOWN in the alerted window must not be rewritten"
        );
        assert_eq!(
            post_and_peek(hwnd_b).message,
            crate::window::WM_NSH_KEYDOWN,
            "WM_KEYDOWN in the other window is still captured"
        );

        crate::system::clear(&surface);
        assert!(
            captured_now(&surface, 7, &key(0x41)),
            "capture resumes after the alert dialog closes"
        );
        assert_eq!(post_and_peek(hwnd_a).message, crate::window::WM_NSH_KEYDOWN);

        crate::app_window::close_all(&surface);
        // SAFETY: destroying this test's own host window.
        unsafe { DestroyWindow(app.hwnd()).unwrap() };
    }

    /// End-to-end Win32 message-loop test (via the real `WH_GETMESSAGE` hook,
    /// `TranslateMessage`, and `DispatchMessageW`): under `KeyCapture::All`,
    /// `VK_PROCESSKEY`, keys while a modal alert dialog is open, and `Alt+F4`
    /// are not rewritten to `WM_NSH_*`, `F11` stays captured, and `Alt+F4`
    /// still falls through to `DefWindowProcW` to close the window.
    #[test]
    fn suppress_translation_leaves_ime_alert_and_alt_f4_unmodified() {
        use windows::Win32::{
            Foundation::{HWND, LPARAM, WPARAM},
            UI::WindowsAndMessaging::{
                DestroyWindow, DispatchMessageW, IsWindow, PM_NOREMOVE, PM_REMOVE, PeekMessageW,
                PostMessageW, TranslateMessage, WM_CHAR,
            },
        };

        struct RestoreKeyboardState([u8; 256]);
        impl Drop for RestoreKeyboardState {
            fn drop(&mut self) {
                // SAFETY: restoring the thread keyboard state captured before the test.
                let _ = unsafe { SetKeyboardState(&self.0) };
            }
        }

        let app = crate::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface().clone();
        let hwnd = app.hwnd();
        surface.root.state_mut().frame = rect(0.0, 0.0, 200.0, 150.0);
        let mut env = surface.environment.get();
        env.reduce_motion = true;
        surface.environment.set(env);

        let view = focusable(&surface, 2);
        let mut mask = EventMask::default();
        mask.set(EventKind::KeyDown, true);
        apply(
            &surface,
            &[MountItem::Events {
                id: 2,
                events: mask,
            }],
        );
        let mut props = view.state().props.clone();
        props.key_capture = nsh_core::KeyCapture::All;
        apply(&surface, &[MountItem::ViewProps { id: 2, props }]);
        assert!(focus_control(&surface, &view));

        let next_message = |hwnd: HWND| -> Option<MSG> {
            let mut msg = MSG::default();
            // SAFETY: removing the next queued message on this thread's own test window.
            unsafe { PeekMessageW(&mut msg, Some(hwnd), 0, 0, PM_REMOVE) }
                .as_bool()
                .then_some(msg)
        };
        let char_queued = |hwnd: HWND| -> bool {
            let mut msg = MSG::default();
            // SAFETY: inspecting this thread's queue without removing messages.
            unsafe { PeekMessageW(&mut msg, Some(hwnd), WM_CHAR, WM_CHAR, PM_NOREMOVE).as_bool() }
        };
        let translate_and_dispatch = |msg: &MSG| -> bool {
            // SAFETY: translating and dispatching a message for this thread's own test window.
            let translated = unsafe { TranslateMessage(msg).as_bool() };
            // SAFETY: dispatching the message to this thread's own test window.
            unsafe { DispatchMessageW(msg) };
            translated
        };
        let drain_messages = |hwnd: HWND| {
            while let Some(msg) = next_message(hwnd) {
                let _ = translate_and_dispatch(&msg);
            }
        };
        let post = |hwnd: HWND, message: u32, vk: u16, scan: usize, flags: usize| {
            // SAFETY: posting a synthetic key message to this thread's own test window.
            unsafe {
                PostMessageW(
                    Some(hwnd),
                    message,
                    WPARAM(vk as usize),
                    LPARAM((1 | (scan << 16) | flags) as isize),
                )
                .unwrap();
            }
        };

        // 0. Baseline: a normal key under `KeyCapture::All` is rewritten to `WM_NSH_KEYDOWN`.
        drain_messages(hwnd);
        post(hwnd, WM_KEYDOWN, 0x41, 0x1E, 0);
        let down = next_message(hwnd).expect("normal key down");
        assert_eq!(down.message, crate::window::WM_NSH_KEYDOWN);
        assert!(!translate_and_dispatch(&down));
        assert!(!char_queued(hwnd));

        // 1. IME `VK_PROCESSKEY` must stay `WM_KEYDOWN` so `TranslateMessage` sees it.
        drain_messages(hwnd);
        post(hwnd, WM_KEYDOWN, crate::keymap::VK_PROCESSKEY, 0x1E, 0);
        let down = next_message(hwnd).expect("IME processkey");
        assert_eq!(
            down.message, WM_KEYDOWN,
            "VK_PROCESSKEY must not be rewritten to WM_NSH_KEYDOWN"
        );
        surface.record_events();
        let _ = translate_and_dispatch(&down);
        let events = surface.take_events();
        assert_eq!(events.len(), 1);
        match &events[0] {
            (id, EventKind::KeyDown, EventPayload::Key(reported)) => {
                assert_eq!(*id, view.id());
                assert!(reported.is_composing);
                assert!(!reported.default_prevented);
            }
            other => panic!("unexpected IME event: {other:?}"),
        }

        // 2. While a modal alert dialog is open, keys stay `WM_KEYDOWN` and translate normally.
        crate::system::show_dialog(&surface, ROOT_ID, &alert_dialog(1));
        drain_messages(hwnd);
        post(hwnd, WM_KEYDOWN, 0x41, 0x1E, 0);
        let down = next_message(hwnd).expect("key while alert open");
        assert_eq!(
            down.message, WM_KEYDOWN,
            "WM_KEYDOWN must not be rewritten while a modal alert dialog is open"
        );
        assert!(translate_and_dispatch(&down));
        assert!(char_queued(hwnd));
        drain_messages(hwnd);
        crate::system::clear(&surface);

        // 3. `F11` remains capturable under `KeyCapture::All`.
        drain_messages(hwnd);
        post(hwnd, WM_KEYDOWN, 0x7A, 0x57, 0);
        let down = next_message(hwnd).expect("F11 key down");
        assert_eq!(
            down.message,
            crate::window::WM_NSH_KEYDOWN,
            "F11 must remain capturable under KeyCapture::All"
        );
        let _ = translate_and_dispatch(&down);

        // 4. `Alt+F4` is not rewritten to `WM_NSH_SYSKEYDOWN`, reports
        // `KeyDown` with `default_prevented: false`, and falls through to
        // `DefWindowProcW` to close the window.
        let mut saved = [0u8; 256];
        // SAFETY: reading this thread's current keyboard state.
        let saved_ok = unsafe { GetKeyboardState(&mut saved) }.is_ok();
        let mut alt_down = [0u8; 256];
        alt_down[0x12] = 0x80; // VK_MENU
        // SAFETY: setting Alt held in this thread's keyboard state.
        if saved_ok && unsafe { SetKeyboardState(&alt_down) }.is_ok() {
            let _restore = RestoreKeyboardState(saved);
            drain_messages(hwnd);
            // Bit 29 (`KF_ALTDOWN`) matches Windows' `WM_SYSKEYDOWN` for Alt+F4.
            post(hwnd, WM_SYSKEYDOWN, 0x73, 0x3E, 1 << 29);
            let down = next_message(hwnd).expect("Alt+F4 syskeydown");
            assert_eq!(
                down.message, WM_SYSKEYDOWN,
                "Alt+F4 must not be rewritten to WM_NSH_SYSKEYDOWN"
            );
            surface.record_events();
            let _ = translate_and_dispatch(&down);
            let events = surface.take_events();
            assert!(
                events.iter().any(|(id, kind, payload)| {
                    *id == view.id()
                        && *kind == EventKind::KeyDown
                        && matches!(
                            payload,
                            EventPayload::Key(k)
                                if k.key.as_str() == "F4"
                                    && k.modifiers.alt
                                    && !k.default_prevented
                        )
                }),
                "Alt+F4 must still deliver KeyDown with default_prevented = false: {events:?}"
            );
            // Drain any queued `WM_SYSCOMMAND` / `WM_CLOSE` produced by `DefWindowProcW`.
            // SAFETY: querying whether this thread's own test window is still alive.
            while unsafe { IsWindow(Some(hwnd)) }.as_bool() {
                let Some(msg) = next_message(hwnd) else {
                    break;
                };
                let _ = translate_and_dispatch(&msg);
            }
            // SAFETY: querying whether `DefWindowProcW` closed this test's window.
            assert!(
                !unsafe { IsWindow(Some(hwnd)) }.as_bool(),
                "Alt+F4 must fall through to DefWindowProcW and close the window"
            );
        }

        // SAFETY: destroying the test window if it was not already closed above.
        if unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            // SAFETY: destroying this test's own window.
            unsafe { DestroyWindow(hwnd).unwrap() };
        }
    }

    fn key_events(surface: &Surface) -> Vec<(NodeId, EventKind, nsh_core::KeyEvent)> {
        surface
            .take_events()
            .into_iter()
            .filter_map(|(id, kind, payload)| match payload {
                EventPayload::Key(key) if matches!(kind, EventKind::KeyDown | EventKind::KeyUp) => {
                    Some((id, kind, key))
                }
                _ => None,
            })
            .collect()
    }

    fn key_up(mut event: KeyEvent) -> KeyEvent {
        event.down = false;
        event
    }

    fn listen_raw(surface: &std::rc::Rc<Surface>, id: NodeId) {
        let mut mask = EventMask::default();
        mask.set(EventKind::KeyDown, true);
        mask.set(EventKind::KeyUp, true);
        apply(surface, &[MountItem::Events { id, events: mask }]);
    }

    fn set_capture(surface: &std::rc::Rc<Surface>, view: &NshView, capture: nsh_core::KeyCapture) {
        let mut props: ViewProps = (*view.state().props).clone();
        props.key_capture = capture;
        apply(
            surface,
            &[MountItem::ViewProps {
                id: view.id(),
                props: Box::new(props),
            }],
        );
    }

    /// A single-line `Input` passes Tab, Shift+Tab and function keys to its
    /// keyboard ancestors' listeners and `captureKeys` rules while keeping
    /// editing keys, typing and Ctrl+Tab for itself.
    #[test]
    fn focused_single_line_input_passes_captured_tab_and_function_keys() {
        let surface = surface();
        let ancestor = under(&surface, ROOT_ID, 2, false);
        listen_raw(&surface, 2);
        set_capture(
            &surface,
            &ancestor,
            nsh_core::KeyCapture::keys([stroke("tab"), stroke("shift+tab"), stroke("f6")]),
        );
        let field = input_under(
            &surface,
            2,
            4,
            nsh_core::InputConfig {
                multiline: false,
                ..Default::default()
            },
        );
        let _after = focusable(&surface, 6);
        assert!(!crate::text_input::multiline(&field));
        crate::text_input::focus(&field);
        assert_eq!(
            crate::text_input::focused_in(&surface, ROOT_ID).as_ref(),
            Some(&field)
        );
        surface.record_events();

        // Tab is captured: reported on down and up, and focus stays in the field.
        let tab = key(0x09);
        assert!(captured_now(&surface, ROOT_ID, &tab));
        assert!(crate::input::key(&surface, tab));
        assert_eq!(
            crate::text_input::focused_in(&surface, ROOT_ID).as_ref(),
            Some(&field),
            "captured Tab must not move focus away from the input"
        );
        crate::input::key(&surface, key_up(tab));
        let events = key_events(&surface);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].0, 4);
        assert_eq!(events[0].1, EventKind::KeyDown);
        assert_eq!(events[0].2.key.as_str(), "Tab");
        assert!(events[0].2.default_prevented);
        assert!(!events[0].2.is_composing);
        assert_eq!(events[1].0, 4);
        assert_eq!(events[1].1, EventKind::KeyUp);
        assert_eq!(events[1].2.key.as_str(), "Tab");
        assert!(events[1].2.default_prevented);

        // Shift+Tab is captured too and keeps focus in the field.
        let shift_tab = KeyEvent {
            modifiers: Modifiers {
                shift: true,
                ..Default::default()
            },
            ..tab
        };
        assert!(captured_now(&surface, ROOT_ID, &shift_tab));
        assert!(crate::input::key(&surface, shift_tab));
        assert_eq!(
            crate::text_input::focused_in(&surface, ROOT_ID).as_ref(),
            Some(&field)
        );
        crate::input::key(&surface, key_up(shift_tab));
        let events = key_events(&surface);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].1, EventKind::KeyDown);
        assert!(events[0].2.modifiers.shift && events[0].2.default_prevented);
        assert_eq!(events[1].1, EventKind::KeyUp);
        assert!(events[1].2.modifiers.shift && events[1].2.default_prevented);

        // F6 is captured and reported on down and up.
        let f6 = key(0x75);
        assert!(captured_now(&surface, ROOT_ID, &f6));
        assert!(crate::input::key(&surface, f6));
        crate::input::key(&surface, key_up(f6));
        let events = key_events(&surface);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].0, 4);
        assert_eq!(events[0].1, EventKind::KeyDown);
        assert_eq!(events[0].2.key.as_str(), "F6");
        assert!(events[0].2.default_prevented);
        assert_eq!(events[1].0, 4);
        assert_eq!(events[1].1, EventKind::KeyUp);
        assert_eq!(events[1].2.key.as_str(), "F6");
        assert!(events[1].2.default_prevented);

        // Even under `KeyCapture::All`, typing, Return, Escape, Backspace,
        // arrows and Ctrl+Tab stay the field's and emit no raw key events.
        set_capture(&surface, &ancestor, nsh_core::KeyCapture::All);
        let ctrl_tab = KeyEvent {
            modifiers: Modifiers {
                ctrl: true,
                ..Default::default()
            },
            ..tab
        };
        for blocked in [
            key(0x41),
            key(0x0D),
            key(0x1B),
            key(0x08),
            key(0x25),
            ctrl_tab,
        ] {
            assert!(
                !captured_now(&surface, ROOT_ID, &blocked),
                "vk {:#x}",
                blocked.vk
            );
            assert!(!press(&surface, &blocked), "vk {:#x}", blocked.vk);
            release(&surface, &key_up(blocked));
        }
        assert!(key_events(&surface).is_empty());
        assert_eq!(
            crate::text_input::focused_in(&surface, ROOT_ID).as_ref(),
            Some(&field)
        );
        crate::text_input::destroyed(&surface);
    }

    /// Through the real message loop and `WH_GETMESSAGE` hook, a captured Tab
    /// on a focused single-line `Input` is rewritten to `WM_NSH_KEYDOWN` so
    /// `TranslateMessage` queues no `WM_CHAR`, while ordinary typing is still
    /// translated even under `KeyCapture::All`.
    #[test]
    fn focused_single_line_input_suppresses_translation_only_for_captured_passing_keys() {
        use windows::Win32::{
            Foundation::{LPARAM, WPARAM},
            UI::WindowsAndMessaging::{
                DestroyWindow, DispatchMessageW, PM_NOREMOVE, PM_REMOVE, PeekMessageW,
                PostMessageW, TranslateMessage, WM_CHAR, WM_KEYUP,
            },
        };

        let surface = surface();
        let hwnd = crate::window::create(
            &surface,
            "NSH input key capture test",
            (200, 150),
            None,
            false,
        )
        .unwrap();
        let ancestor = under(&surface, ROOT_ID, 2, false);
        listen_raw(&surface, 2);
        set_capture(
            &surface,
            &ancestor,
            nsh_core::KeyCapture::keys([stroke("tab"), stroke("f6")]),
        );
        let field = input_under(
            &surface,
            2,
            4,
            nsh_core::InputConfig {
                multiline: false,
                ..Default::default()
            },
        );
        let _after = focusable(&surface, 6);
        crate::text_input::focus(&field);

        let next_message = || {
            let mut msg = MSG::default();
            // SAFETY: a removal from this thread's queue for our test window.
            unsafe { PeekMessageW(&mut msg, Some(hwnd), 0, 0, PM_REMOVE) }
                .as_bool()
                .then_some(msg)
        };
        let char_queued = || {
            let mut msg = MSG::default();
            // SAFETY: a non-removing peek on our test window's queue.
            unsafe { PeekMessageW(&mut msg, Some(hwnd), WM_CHAR, WM_CHAR, PM_NOREMOVE).as_bool() }
        };
        while let Some(msg) = next_message() {
            // SAFETY: dispatching messages for our test window.
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        surface.record_events();

        // Tab down + up: hook rewrites Tab down to `WM_NSH_KEYDOWN` and no
        // `WM_CHAR` is queued; focus stays in the input.
        // SAFETY: posting key messages to our test window.
        unsafe {
            PostMessageW(
                Some(hwnd),
                WM_KEYDOWN,
                WPARAM(0x09),
                LPARAM(1 | (0x0F << 16)),
            )
            .unwrap();
            PostMessageW(
                Some(hwnd),
                WM_KEYUP,
                WPARAM(0x09),
                LPARAM((1u32 | (0x0F << 16) | (1 << 30) | (1 << 31)) as isize),
            )
            .unwrap();
        }
        let down = next_message().expect("Tab key down");
        assert_eq!(
            down.message,
            crate::window::WM_NSH_KEYDOWN,
            "captured Tab on a single-line input must skip TranslateMessage"
        );
        // SAFETY: translating and dispatching our test message.
        let translated = unsafe {
            let t = TranslateMessage(&down).as_bool();
            DispatchMessageW(&down);
            t
        };
        assert!(!translated);
        assert!(!char_queued(), "captured Tab must not queue a WM_CHAR");
        let up = next_message().expect("Tab key up");
        // SAFETY: translating and dispatching our test message.
        unsafe {
            let _ = TranslateMessage(&up);
            DispatchMessageW(&up);
        }
        assert_eq!(
            crate::text_input::focused_in(&surface, ROOT_ID).as_ref(),
            Some(&field)
        );
        let events = key_events(&surface);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].1, EventKind::KeyDown);
        assert_eq!(events[0].2.key.as_str(), "Tab");
        assert!(events[0].2.default_prevented);
        assert_eq!(events[1].1, EventKind::KeyUp);
        assert_eq!(events[1].2.key.as_str(), "Tab");
        assert!(events[1].2.default_prevented);

        // Even under `KeyCapture::All`, typing 'a' is NOT rewritten and still
        // translates to `WM_CHAR` with no raw `KeyDown`.
        set_capture(&surface, &ancestor, nsh_core::KeyCapture::All);
        // SAFETY: posting a key down to our test window.
        unsafe {
            PostMessageW(
                Some(hwnd),
                WM_KEYDOWN,
                WPARAM(0x41),
                LPARAM(1 | (0x1E << 16)),
            )
            .unwrap();
        }
        let down = next_message().expect("letter key down");
        assert_eq!(
            down.message, WM_KEYDOWN,
            "non-passing keys in a focused input must stay WM_KEYDOWN"
        );
        // SAFETY: translating and dispatching our test message.
        let translated = unsafe {
            let t = TranslateMessage(&down).as_bool();
            DispatchMessageW(&down);
            t
        };
        assert!(translated, "letter key must still translate into WM_CHAR");
        assert!(char_queued());
        assert!(key_events(&surface).is_empty());
        while let Some(msg) = next_message() {
            // SAFETY: draining queued test messages.
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        // SAFETY: destroying the test window.
        unsafe { DestroyWindow(hwnd).unwrap() };
    }

    /// Listening to `onKeyDown` on an ancestor without capturing reports Tab
    /// from a single-line `Input` with `default_prevented: false` and still
    /// lets Tab move focus to the next stop.
    #[test]
    fn focused_single_line_input_listened_tab_still_traverses_focus() {
        let surface = surface();
        let _ancestor = under(&surface, ROOT_ID, 2, false);
        listen_raw(&surface, 2);
        let field = input_under(
            &surface,
            2,
            4,
            nsh_core::InputConfig {
                multiline: false,
                ..Default::default()
            },
        );
        let after = focusable(&surface, 6);
        crate::text_input::focus(&field);
        surface.record_events();

        let tab = key(0x09);
        assert!(!captured_now(&surface, ROOT_ID, &tab));
        assert!(crate::input::key(&surface, tab));
        let events = key_events(&surface);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].0, 4);
        assert_eq!(events[0].1, EventKind::KeyDown);
        assert_eq!(events[0].2.key.as_str(), "Tab");
        assert!(!events[0].2.default_prevented);
        assert!(
            crate::text_input::focused_in(&surface, ROOT_ID).is_none(),
            "uncaptured Tab must leave the input"
        );
        assert_eq!(
            focused_in(&surface, ROOT_ID).as_ref(),
            Some(&after),
            "uncaptured Tab must traverse to the next focus stop"
        );
        crate::text_input::destroyed(&surface);
    }

    /// A multiline `Input` keeps Tab and Shift+Tab out of keyboard ancestors,
    /// while function keys still pass and can be captured.
    #[test]
    fn focused_multiline_input_keeps_tab_and_passes_function_keys() {
        let surface = surface();
        let ancestor = under(&surface, ROOT_ID, 2, false);
        listen_raw(&surface, 2);
        set_capture(
            &surface,
            &ancestor,
            nsh_core::KeyCapture::keys([
                stroke("tab"),
                stroke("shift+tab"),
                stroke("f6"),
                stroke("shift+f6"),
            ]),
        );
        let field = input_under(
            &surface,
            2,
            4,
            nsh_core::InputConfig {
                multiline: true,
                ..Default::default()
            },
        );
        assert!(crate::text_input::multiline(&field));
        crate::text_input::focus(&field);
        surface.record_events();

        let tab = key(0x09);
        let shift_tab = KeyEvent {
            modifiers: Modifiers {
                shift: true,
                ..Default::default()
            },
            ..tab
        };
        for kept in [tab, shift_tab] {
            assert!(!captured_now(&surface, ROOT_ID, &kept));
            assert!(!press(&surface, &kept));
            release(&surface, &key_up(kept));
        }
        assert!(key_events(&surface).is_empty());

        let f6 = key(0x75);
        let shift_f6 = KeyEvent {
            modifiers: Modifiers {
                shift: true,
                ..Default::default()
            },
            ..f6
        };
        for passed in [f6, shift_f6] {
            assert!(captured_now(&surface, ROOT_ID, &passed));
            assert!(crate::input::key(&surface, passed));
            crate::input::key(&surface, key_up(passed));
        }
        let events = key_events(&surface);
        assert_eq!(events.len(), 4);
        assert_eq!(events[0].1, EventKind::KeyDown);
        assert_eq!(events[0].2.key.as_str(), "F6");
        assert!(events[0].2.default_prevented);
        assert_eq!(events[1].1, EventKind::KeyUp);
        assert!(events[1].2.default_prevented);
        assert_eq!(events[2].1, EventKind::KeyDown);
        assert!(events[2].2.modifiers.shift && events[2].2.default_prevented);
        assert_eq!(events[3].1, EventKind::KeyUp);
        assert!(events[3].2.modifiers.shift && events[3].2.default_prevented);
        crate::text_input::destroyed(&surface);
    }

    /// While an IME composition is active (or for `VK_PROCESSKEY`), a focused
    /// `Input` passes neither Tab nor function keys to its ancestors.
    #[test]
    fn composing_input_passes_neither_tab_nor_function_keys() {
        use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;

        let surface = surface();
        let hwnd = crate::window::create(
            &surface,
            "NSH composing input key test",
            (200, 150),
            None,
            false,
        )
        .unwrap();
        let ancestor = under(&surface, ROOT_ID, 2, false);
        listen_raw(&surface, 2);
        set_capture(&surface, &ancestor, nsh_core::KeyCapture::All);
        let field = input_under(
            &surface,
            2,
            4,
            nsh_core::InputConfig {
                multiline: false,
                ..Default::default()
            },
        );
        crate::text_input::focus(&field);
        crate::text_input::start_ime_composition_for_test(&surface, &field);
        assert!(crate::text_input::is_composing(&field));
        surface.record_events();

        for event in [key(0x09), key(0x75)] {
            assert!(!captured_now(&surface, ROOT_ID, &event));
            assert!(!press(&surface, &event));
            release(&surface, &key_up(event));
        }
        assert!(key_events(&surface).is_empty());

        // `VK_PROCESSKEY` is also treated as composing even outside an active
        // RichEdit composition.
        let other = input_under(
            &surface,
            2,
            6,
            nsh_core::InputConfig {
                multiline: false,
                ..Default::default()
            },
        );
        crate::text_input::focus(&other);
        assert!(!crate::text_input::is_composing(&other));
        let process = key(crate::keymap::VK_PROCESSKEY);
        assert!(!captured_now(&surface, ROOT_ID, &process));
        assert!(!press(&surface, &process));
        release(&surface, &key_up(process));
        assert!(key_events(&surface).is_empty());

        // SAFETY: destroying the test window.
        unsafe { DestroyWindow(hwnd).unwrap() };
    }

    #[test]
    fn alt_graph_and_logical_char_handle_dead_keys_and_dead_base_layers() {
        let altgr = crate::input::Modifiers {
            ctrl: true,
            alt: true,
            ..Default::default()
        };
        // AltGr on a dead-base key (e.g. Spanish AltGr+VK_OEM_1 -> `[`) and
        // Shift on a dead-base key (e.g. German Shift+^ -> `°`) both report their char.
        assert_eq!(
            logical_char_from(Translation::Char('['), || Translation::Dead, || None),
            Some('[')
        );
        assert_eq!(
            logical_char_from(Translation::Char('°'), || Translation::Dead, || None),
            Some('°')
        );
        // Active dead key (plain or AltGr dead `~` / `` ` ``) reports None (never falls back to base).
        assert_eq!(
            logical_char_from(Translation::Dead, || Translation::Char('2'), || Some('2')),
            None
        );
        assert_eq!(
            logical_char_from(Translation::Dead, || Translation::Dead, || Some('^')),
            None
        );
        // Plain Ctrl+A (control char -> Translation::None) still falls back to logical base `'a'`.
        assert_eq!(
            logical_char_from(Translation::None, || Translation::Char('a'), || Some('A')),
            Some('a')
        );

        // AltGr recognizes both printed chars and AltGr dead keys (preventing ctrl+alt+* misfires).
        assert!(is_alt_graph_translation(
            altgr,
            true,
            Translation::Char('[')
        ));
        assert!(is_alt_graph_translation(altgr, true, Translation::Dead));
        assert!(!is_alt_graph_translation(altgr, true, Translation::None));
        // Left Alt (rmenu_down = false) or Meta held is never AltGr.
        assert!(!is_alt_graph_translation(
            altgr,
            false,
            Translation::Char('[')
        ));
        assert!(!is_alt_graph_translation(altgr, false, Translation::Dead));
        assert!(!is_alt_graph_translation(
            crate::input::Modifiers {
                meta: true,
                ..altgr
            },
            true,
            Translation::Char('['),
        ));
    }
}
