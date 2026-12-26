//! The app's keyboard shortcuts (`nsh/keymap`): the table the engine
//! mounts ([`MountItem::Keymap`](nsh_core::MountItem::Keymap)) becomes a
//! global-scope `gtk::ShortcutController` on the root view of each of the
//! app's windows (the main one and its own), one shortcut per binding,
//! newest first (GTK tries a controller's shortcuts in order).
//!
//! GTK matches the triggers, also on the keys of the layout's Latin group
//! under other layouts, as it does the application's accelerators. A
//! binding's action decides on the spot whether it fires (where the focus
//! is: `KeyBinding::in_text`; Return and Space on a focused control only
//! when `KeyBinding::for_focus`), reports it to JS with the root's
//! `KeyCommand` event and stops the key; JS runs the handler afterwards.
//! A binding that does not fire, or fires and passes the key through
//! (`KeyBinding::pass_through`), lets GTK try the next shortcut and then
//! the focus widget.
//!
//! A view that hears the raw keys ([`crate::keyboard`]) runs the bindings
//! itself, once, before it is notified ([`raw`]): the newest eligible
//! binding reports its `KeyCommand` there, as the controller would choose
//! it (an exact match before a Latin-group layout fallback), and its
//! shortcut's action does not report the same press again. Other views
//! keep the controller's path unchanged.
//!
//! A key no binding takes is typed text for the bindings of typed
//! characters (a list's typeahead, [`Keymap::find_typed`]): the character
//! of the keyval the event carries, as the layout in use types it
//! ([`typed`]).

use std::{
    cell::{Cell, LazyCell, RefCell},
    rc::Rc,
    sync::Arc,
};

use gtk4::{self as gtk, glib, prelude::*};
use nsh_core::{
    EventKind, EventPayload, NodeId, PayloadValue, ROOT_ID,
    keymap::{Key, KeyBinding, KeyFocus, KeyMatch, Keymap, Keystroke, Modifiers},
    platform::Os,
};

use crate::{surface::Surface, view::NshView};

/// A surface's shortcut controllers, while it has bindings.
#[derive(Default)]
pub(crate) struct KeymapState {
    /// The bindings.
    keymap: RefCell<Option<Arc<Keymap>>>,
    /// A controller on each window's root view.
    controllers: RefCell<Vec<(glib::WeakRef<NshView>, gtk::ShortcutController)>>,
    /// Each binding's trigger and the binding, for [`claims`] (a binding
    /// passing its key through claims none) and for the shortcut dispatch a
    /// raw view runs itself ([`raw`]).
    triggers: RefCell<Vec<Claim>>,
    /// The binding whose key is held down (GDK does not mark auto-repeats):
    /// it does not fire again until a key is released.
    held: Rc<Cell<Option<u32>>>,
    /// The windows' key controllers that see releases, and their windows.
    releases: RefCell<Vec<(glib::WeakRef<gtk::Window>, gtk::EventControllerKey)>>,
    /// A raw view's dispatch ran the app's bindings for the press in
    /// flight ([`raw`]): no shortcut reports or consumes it again, whichever
    /// binding the controller reaches.
    raw_fired: Cell<bool>,
}

/// A binding's trigger and when a press of it is the binding's, for
/// [`claims`].
struct Claim {
    trigger: gtk::ShortcutTrigger,
    /// The binding: a raw view's dispatch reports it ([`raw`]).
    binding: KeyBinding,
}

/// `MountItem::Keymap`: replaces the surface's shortcuts.
pub(crate) fn set(surface: &Rc<Surface>, keymap: Arc<Keymap>) {
    clear(surface);
    if keymap.is_empty() {
        return;
    }
    // What a press of the menus' shortcuts gives way to (`claims`) and how
    // a raw view's own dispatch runs them ([`raw`]).
    let display = surface.root.display();
    let mut triggers = Vec::new();
    for binding in keymap.bindings().iter().rev() {
        if skipped(binding) {
            continue;
        }
        if let Some(trigger) = trigger(&binding.keystroke, |key| shifted(&display, key))
            .and_then(|t| gtk::ShortcutTrigger::parse_string(&t))
        {
            triggers.push(Claim {
                trigger,
                binding: *binding,
            });
        }
    }
    *surface.keymap.triggers.borrow_mut() = triggers;
    *surface.keymap.keymap.borrow_mut() = Some(keymap);
    attach(surface, &surface.root);
    for (_, root) in crate::window::roots(surface) {
        attach(surface, &root);
    }
}

/// The dev host's Ctrl+R reloads, whatever the app binds.
fn skipped(binding: &nsh_core::keymap::KeyBinding) -> bool {
    cfg!(feature = "dev") && binding.keystroke.reloads(Os::Linux)
}

/// Gives the root view of a window (`root`) the app's shortcuts: a window
/// of the app's own as it opens, every window as the bindings change.
pub(crate) fn attach(surface: &Rc<Surface>, root: &NshView) {
    let keymap = surface.keymap.keymap.borrow().clone();
    let Some(keymap) = keymap else {
        return;
    };
    let mut controllers = surface.keymap.controllers.borrow_mut();
    controllers.retain(|(r, _)| r.upgrade().is_some());
    if controllers
        .iter()
        .any(|(r, _)| r.upgrade().as_ref() == Some(root))
    {
        return;
    }
    let controller = gtk::ShortcutController::new();
    controller.set_scope(gtk::ShortcutScope::Global);
    // The window runs global controllers in their phase: in the bubble
    // phase the focused field (and its own capture controller) would see
    // the key first, and `when: "always"` could not take Ctrl+A from it.
    controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    let controller_ref = controller.downgrade();
    let display = root.display();
    // Only the window's own bindings (and JS's, of no window).
    let window = root.id();
    for binding in keymap.bindings().iter().rev() {
        if skipped(binding) || binding.window.is_some_and(|w| w != window) {
            continue;
        }
        let Some(trigger) = trigger(&binding.keystroke, |key| shifted(&display, key)) else {
            continue;
        };
        let weak = Rc::downgrade(surface);
        let keys = controller_ref.clone();
        let binding = *binding;
        let (id, repeat, pass_through) = (binding.id, binding.repeat, binding.pass_through);
        // The widget is the root view of the window the key is in.
        let action = gtk::CallbackAction::new(move |widget, _| match weak.upgrade() {
            Some(surface) if surface.input_paused.get() => glib::Propagation::Stop,
            Some(surface)
                if keys
                    .upgrade()
                    .and_then(|c| c.current_event())
                    .is_some_and(|event| {
                        crate::text_input::hold_shortcut_event(&surface, &event)
                    }) =>
            {
                glib::Propagation::Stop
            }
            Some(surface) if controller_acts(&surface.keymap) => {
                let root = widget
                    .downcast_ref::<NshView>()
                    .expect("shortcut's window root");
                let fires = fires(&surface, root);
                if !fires(&binding) {
                    return glib::Propagation::Proceed;
                }
                if let Some(window) = widget.root().and_downcast::<gtk::Window>() {
                    watch_releases(&surface, &window);
                }
                let held = &surface.keymap.held;
                if repeat || held.get() != Some(id) {
                    held.set(Some(id));
                    crate::text_input::flush_in(root.upcast_ref());
                    surface.event(
                        ROOT_ID,
                        EventKind::KeyCommand,
                        EventPayload::Value(PayloadValue::Number(id as f64)),
                    );
                    if !pass_through && binding.keystroke.key != Key::Escape {
                        crate::text_input::arm(&surface);
                    }
                }
                if pass_through {
                    glib::Propagation::Proceed
                } else {
                    glib::Propagation::Stop
                }
            }
            _ => glib::Propagation::Proceed,
        });
        let Some(trigger) = gtk::ShortcutTrigger::parse_string(&trigger) else {
            continue;
        };
        controller.add_shortcut(gtk::Shortcut::new(Some(trigger), Some(action)));
    }
    root.add_controller(controller.clone());
    controllers.push((root.downgrade(), controller));
    // The window runs global shortcuts from its own controllers once the
    // root is in it.
    match root.root().and_downcast::<gtk::Window>() {
        Some(window) => no_mnemonics(&window),
        None => {
            root.connect_realize(|root| {
                if let Some(window) = root.root().and_downcast::<gtk::Window>() {
                    no_mnemonics(&window);
                }
            });
        }
    }
}

/// Stops `window`'s shortcut manager from treating Alt presses as
/// mnemonics. GTK runs the global controllers' shortcuts (the app's
/// bindings, a focused RichEditor's own) through the window's
/// `gtk-shortcut-manager-*` controllers; while their mnemonics modifier
/// (Alt) is the only one held, they go round the matching shortcuts, one
/// per press, instead of trying them in order, so an app binding of
/// Alt+Right that shares its key with a focused editor's ran at every
/// other press (#7329). NSH labels have no mnemonics: no press carries
/// Hyper, so none enables them.
fn no_mnemonics(window: &gtk::Window) {
    let controllers = window.observe_controllers();
    for i in 0..controllers.n_items() {
        if let Some(controller) = controllers
            .item(i)
            .and_downcast::<gtk::ShortcutController>()
            && controller
                .name()
                .is_some_and(|n| n.starts_with("gtk-shortcut-manager-"))
        {
            controller.set_mnemonics_modifiers(gtk::gdk::ModifierType::HYPER_MASK);
        }
    }
}

/// Removes the surface's shortcuts (the app stopped).
pub(crate) fn clear(surface: &Surface) {
    for (root, controller) in surface.keymap.controllers.borrow_mut().drain(..) {
        if let Some(root) = root.upgrade() {
            root.remove_controller(&controller);
        }
    }
    for (window, keys) in surface.keymap.releases.borrow_mut().drain(..) {
        if let Some(window) = window.upgrade() {
            window.remove_controller(&keys);
        }
    }
    surface.keymap.held.set(None);
    surface.keymap.raw_fired.set(false);
    surface.keymap.triggers.borrow_mut().clear();
    surface.keymap.keymap.borrow_mut().take();
}

/// An Edit menu command chosen in a menu (`role`, Copy): the bindings of
/// its standard key (Ctrl+C) where the focus is decide first, as when the
/// key is pressed, so a focused table copies its cells. Whether one took
/// the command (one passing its key through does not: the focused
/// widget's own action still runs).
pub(crate) fn menu_command(surface: &Surface, role: nsh_core::desktop::MenuRole) -> bool {
    menu_keystroke(role).is_some_and(|stroke| press(surface, stroke))
}

/// The keystroke of a menu command's standard shortcut off a Mac (Copy's
/// Ctrl+C); none for a key other than a character's.
fn menu_keystroke(role: nsh_core::desktop::MenuRole) -> Option<Keystroke> {
    let shortcut = role.shortcut(false)?;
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

/// A key pressed without a GDK event (GTK takes no made-up ones; `nsh test
/// --target linux`; a menu command, [`menu_command`]): the newest binding
/// of `stroke` that fires where the focus is reports it, as its shortcut's
/// action would. Whether it took the key: false if none fired or the one
/// that did passes it through.
pub(crate) fn press(surface: &Surface, stroke: Keystroke) -> bool {
    if surface.input_paused.get() && !crate::text_input::is_replaying(surface) {
        return true;
    }
    let keymap = surface.keymap.keymap.borrow().clone();
    let Some(keymap) = keymap else {
        return false;
    };
    let root = crate::window::key_root(surface);
    let fires = fires(surface, &root);
    let fired = keymap
        .bindings()
        .iter()
        .rev()
        .find(|b| b.keystroke == stroke && fires(b));
    let consumed = fired.is_some_and(|b| !b.pass_through);
    if let Some(binding) = fired {
        crate::text_input::flush_in(root.upcast_ref());
        surface.event(
            ROOT_ID,
            EventKind::KeyCommand,
            EventPayload::Value(PayloadValue::Number(binding.id as f64)),
        );
        if consumed && binding.keystroke.key != Key::Escape {
            crate::text_input::arm(surface);
        }
    }
    consumed
}

/// Replays capture-phase shortcut matching for a held GDK key event.
pub(crate) fn press_gdk(surface: &Surface, event: &gtk::gdk::Event) -> bool {
    if surface.input_paused.get() && !crate::text_input::is_replaying(surface) {
        return true;
    }
    let root = LazyCell::new(|| event_root(surface, event));
    let (fired, binding) = {
        let fires = LazyCell::new(|| fires(surface, &root));
        let triggers = surface.keymap.triggers.borrow();
        pick(
            &triggers[..],
            || root.id(),
            false,
            |claim| fires(&claim.binding),
            |trigger| trigger.trigger(event, false),
        )
    };
    let consumed = fired == RawFire::Consumed;
    if let Some(binding) = binding {
        crate::text_input::flush_in(root.upcast_ref());
        surface.event(
            ROOT_ID,
            EventKind::KeyCommand,
            EventPayload::Value(PayloadValue::Number(f64::from(binding.id))),
        );
        if consumed && binding.keystroke.key != Key::Escape {
            crate::text_input::arm(surface);
        }
    }
    consumed
}

/// Whether a binding fires for `event` where the focus is: the application
/// menu's shortcuts (`chrome.rs`), whose controller the window runs first,
/// give way to it, as menus' key equivalents do on macOS. Any match counts,
/// a Latin-group partial fallback too: this asks whether the app's own
/// dispatch takes the key, and [`raw`] or the shortcut controller then
/// chooses the best matching binding.
pub(crate) fn claims(surface: &Surface, event: &gtk::gdk::Event) -> bool {
    if surface.input_paused.get() {
        return true;
    }
    let fires = LazyCell::new(|| fires(surface, &event_root(surface, event)));
    surface.keymap.triggers.borrow().iter().any(|claim| {
        !claim.binding.pass_through
            && claim.trigger.trigger(event, false) != gtk::gdk::KeyMatch::None
            && fires(&claim.binding)
    })
}

/// The binding whose key is held down.
#[cfg(all(test, feature = "dev"))]
pub(crate) fn held_binding(surface: &Surface) -> Option<u32> {
    surface.keymap.held.get()
}

/// Listens to the releases of `window` (once per window), so that a held
/// key's binding fires again after it is released.
fn watch_releases(surface: &Surface, window: &gtk::Window) {
    let mut releases = surface.keymap.releases.borrow_mut();
    releases.retain(|(w, _)| w.upgrade().is_some());
    if releases
        .iter()
        .any(|(w, _)| w.upgrade().as_ref() == Some(window))
    {
        return;
    }
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let held = surface.keymap.held.clone();
    keys.connect_key_released(move |_, _, _, _| held.set(None));
    window.add_controller(keys.clone());
    releases.push((window.downgrade(), keys));
}

/// What the app's bindings did with a key a raw view hears.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RawFire {
    /// No binding takes it: the raw view, its capture rule and the
    /// platform's defaults.
    None,
    /// A binding reported it and took it: nothing hears the key after.
    Consumed,
    /// A binding reported it and passes the key on: the raw view and the
    /// defaults still get it.
    Passed,
}

/// Forgets the press a previous raw dispatch ran the bindings for, so the
/// shortcut controller acts on the next press again.
pub(crate) fn forget(surface: &Surface) {
    surface.keymap.raw_fired.set(false);
}

/// Runs the app's bindings for a key a raw view hears, before the view is
/// notified: the binding whose trigger matches the event best where the
/// shortcut controller would take it (an exact match before a Latin-group
/// layout fallback) and whose window is the key's (its `pass_through`
/// respected). Reports it once (`KeyCommand`) and says what it did; the
/// controller then leaves the whole press alone ([`controller_acts`]), so
/// an older binding of the same keystroke cannot report or consume it
/// either.
pub(crate) fn raw(surface: &Rc<Surface>, event: &gtk::gdk::Event, repeat: bool) -> RawFire {
    // This path makes the entire shortcut decision, even when a passing
    // binding's repeat reports nothing. The controller must not retry an
    // older match after it.
    surface.keymap.raw_fired.set(true);
    if surface.input_paused.get() && !crate::text_input::is_replaying(surface) {
        return RawFire::Consumed;
    }
    if crate::text_input::hold_shortcut_event(surface, event) {
        return RawFire::Consumed;
    }
    // The root view of the window the key is in, resolved only when needed.
    let root = LazyCell::new(|| event_root(surface, event));
    let (fired, binding) = {
        let fires = LazyCell::new(|| fires(surface, &root));
        let triggers = surface.keymap.triggers.borrow();
        pick(
            &triggers[..],
            || root.id(),
            repeat,
            |claim| fires(&claim.binding),
            |trigger| trigger.trigger(event, false),
        )
    };
    let Some(binding) = binding else {
        return fired;
    };
    if let Some(window) = root.root().and_downcast::<gtk::Window>() {
        watch_releases(surface, &window);
    }
    surface.keymap.held.set(Some(binding.id));
    crate::text_input::flush_in(root.upcast_ref());
    surface.event(
        ROOT_ID,
        EventKind::KeyCommand,
        EventPayload::Value(PayloadValue::Number(f64::from(binding.id))),
    );
    if fired == RawFire::Consumed && binding.keystroke.key != Key::Escape {
        crate::text_input::arm(surface);
    }
    fired
}

/// Runs the bindings of typed characters for a key the window's key
/// controller hears that no binding takes where the focus is (none of
/// their triggers matches, a passing one's either): its text is the
/// character of the event's keyval (Shift's capital, a French layout's
/// `é`, a Russian one's `ж`). An input method composes only in a text
/// input, whose focus is editing: while it composes, the key is the input
/// method's, even for a binding that fires in text. Reports the binding
/// it fires; whether one took the key.
pub(crate) fn typed(surface: &Surface, event: &gtk::gdk::Event, repeat: bool) -> bool {
    let keymap = surface.keymap.keymap.borrow().clone();
    let Some(keymap) = keymap.filter(|k| k.takes_typed()) else {
        return false;
    };
    let Some(key) = event.downcast_ref::<gtk::gdk::KeyEvent>() else {
        return false;
    };
    let Some(text) = typed_text(key.keyval()) else {
        return false;
    };
    // The root view of the window the key is in.
    let root = event
        .surface()
        .and_then(|s| crate::window::root_at(surface, &s))
        .unwrap_or_else(|| surface.root.clone());
    let fires = fires(surface, &root);
    let bound = surface.keymap.triggers.borrow().iter().any(|claim| {
        claim.trigger.trigger(event, false) != gtk::gdk::KeyMatch::None && fires(&claim.binding)
    });
    if bound {
        return false;
    }
    let focused = root.root().and_then(|r| r.focus());
    let composing = crate::keyboard::ime_composing(surface)
        || focused
            .as_ref()
            .and_then(|focus| focus.ancestor(NshView::static_type()))
            .and_downcast::<NshView>()
            .is_some_and(|view| crate::text_input::is_composing(&view));
    if composing {
        return false;
    }
    let mut focus = KeyFocus::default();
    focus.editing = is_editing(focused.as_ref());
    let modifiers = typed_modifiers(key.modifier_state(), key.consumed_modifiers());
    match keymap.find_typed(root.id(), &text, modifiers, focus, repeat, false) {
        KeyMatch::Fire(id) => {
            surface.event(
                ROOT_ID,
                EventKind::KeyCommand,
                nsh_core::keymap::typed_payload(id, &text),
            );
            true
        }
        found => found.consumed(),
    }
}

/// The text `keyval` types: none for a key that types no character or a
/// control character (Return, Tab).
fn typed_text(keyval: gtk::gdk::Key) -> Option<String> {
    keyval
        .to_unicode()
        .filter(|c| !c.is_control())
        .map(String::from)
}

/// The modifiers of typed text held as `state`: AltGr typed it when the
/// layout consumed Control or Alt in making the keyval (`consumed`). The
/// AltGr key itself is a level shift GDK does not report as either.
fn typed_modifiers(state: gtk::gdk::ModifierType, consumed: gtk::gdk::ModifierType) -> Modifiers {
    use gtk::gdk::ModifierType as M;
    Modifiers {
        alt_graph: consumed.intersects(M::CONTROL_MASK | M::ALT_MASK),
        ..crate::input::modifiers(state)
    }
}

/// The binding of `claims` (newest first) whose window is `window`, whose
/// trigger `matches` best and that `eligible` fires (`keymap::fires`), and
/// what its `pass_through` does with the key; `repeat` is the auto-repeat
/// of a key whose binding fires once (`KeyMatch`'s rules).
///
/// Match quality wins over newness, as in `gtk::ShortcutController`: a
/// trigger that names the keys of the layout's Latin group (`mod+w` under
/// Hebrew) matches partially, and an eligible exact match outranks every
/// partial one. Within a quality the newest eligible binding is the one, as
/// before.
fn pick(
    claims: &[Claim],
    window: impl Fn() -> NodeId,
    repeat: bool,
    eligible: impl Fn(&Claim) -> bool,
    matches: impl Fn(&gtk::ShortcutTrigger) -> gtk::gdk::KeyMatch,
) -> (RawFire, Option<KeyBinding>) {
    // The newest partial match, kept until no exact match turns up. One
    // pass, no allocation: the hot path is a key press.
    let mut partial = None;
    let mut exact = None;
    for claim in claims {
        let binding = &claim.binding;
        if binding.window.is_some_and(|w| w != window()) {
            continue;
        }
        match matches(&claim.trigger) {
            gtk::gdk::KeyMatch::Exact if eligible(claim) => {
                exact = Some(*binding);
                break;
            }
            gtk::gdk::KeyMatch::Partial if partial.is_none() && eligible(claim) => {
                partial = Some(*binding);
            }
            _ => {}
        }
    }
    let Some(binding) = exact.or(partial) else {
        return (RawFire::None, None);
    };
    if repeat && !binding.repeat && binding.pass_through {
        // Its auto-repeat goes on as if there were no binding.
        return (RawFire::None, None);
    }
    if repeat && !binding.repeat {
        // Consumed, reported once already.
        return (RawFire::Consumed, None);
    }
    let fired = if binding.pass_through {
        RawFire::Passed
    } else {
        RawFire::Consumed
    };
    (fired, Some(binding))
}

/// Whether the shortcut controller's action acts on this press at all: not
/// after a raw view's dispatch ran the bindings for it ([`raw`]), whatever
/// binding (`claim`) the controller reaches — the newest eligible one was
/// already chosen, and an older duplicate must not report or consume the
/// key either.
fn controller_acts(state: &KeymapState) -> bool {
    !state.raw_fired.get()
}

fn event_root(surface: &Surface, event: &gtk::gdk::Event) -> NshView {
    event
        .surface()
        .and_then(|s| crate::window::root_at(surface, &s))
        .unwrap_or_else(|| surface.root.clone())
}

/// Whether a binding fires in this window and focus. Pointer overrides
/// must meet the same eligibility rules as the binding they supersede.
fn fires<'a>(surface: &'a Surface, root: &NshView) -> impl Fn(&KeyBinding) -> bool + use<'a> {
    let focus = root.root().and_then(|r| r.focus());
    let composing = crate::text_input::composing_focused(surface);
    let in_window = focus
        .as_ref()
        .is_none_or(|focus| focus.is_ancestor(root) || focus == root.upcast_ref::<gtk::Widget>());
    let editing = is_editing(focus.as_ref());
    let control = in_window
        && !editing
        && focus
            .as_ref()
            .is_some_and(|focus| crate::key_focus::is_control(surface, focus));
    let window = root.id();
    move |binding| {
        if crate::keyboard::ime_composing(surface) {
            return false;
        }
        let eligible =
            |b: &KeyBinding| b.window.is_none_or(|w| w == window) && (b.in_text || !editing);
        !composing
            && in_window
            && eligible(binding)
            && (!control
                || surface
                    .keymap
                    .keymap
                    .borrow()
                    .as_ref()
                    .is_none_or(|table| !table.gives_way(binding, eligible)))
    }
}

/// Whether `focus` is in a text input, hosted native widget, or a custom view
/// listening with `onTextInput`.
fn is_editing(focus: Option<&gtk::Widget>) -> bool {
    focus.is_some_and(|focus| {
        focus
            .downcast_ref::<NshView>()
            .is_none_or(crate::keyboard::custom_ime_listening)
    })
}

/// How a shifted non-letter key resolves for a GTK shortcut trigger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ShiftedKey {
    key: gtk::gdk::Key,
    /// Whether the GTK trigger keeps `<Shift>` (false when the US fallback
    /// keyval is already typed without Shift at level 0 on the active layout,
    /// such as `+` on German QWERTZ for `mod+shift+=`).
    keep_shift: bool,
}

/// The keyval that `key` types with Shift on the US layout, for when the
/// active layout does not place `key` at level 0 (for example `/` is
/// `Shift+7` on German QWERTZ, so `shift+/` resolves to `question` instead
/// of `<Shift>slash`, which would collide with `/` and miss `?`).
///
/// Digits are excluded: on layouts like French AZERTY digits live at level 1,
/// where `mod+shift+1` still means Shift with the `1` key rather than `!`.
fn us_shifted(key: gtk::gdk::Key) -> Option<gtk::gdk::Key> {
    use gtk::gdk::Key as K;
    Some(match key {
        K::slash => K::question,
        K::equal => K::plus,
        K::minus => K::underscore,
        K::bracketleft => K::braceleft,
        K::bracketright => K::braceright,
        K::backslash => K::bar,
        K::semicolon => K::colon,
        K::apostrophe => K::quotedbl,
        K::comma => K::less,
        K::period => K::greater,
        K::grave => K::asciitilde,
        K::Tab => K::ISO_Left_Tab,
        _ => return None,
    })
}

/// Resolves the shifted keyval for `key` given what the active layout types
/// with Shift on `key`'s level-0 key (`layout_shifted`) and whether a keyval
/// exists at level 0 on that layout (`has_level0`).
fn resolve_shifted(
    key: gtk::gdk::Key,
    layout_shifted: impl Fn(gtk::gdk::Key) -> Option<gtk::gdk::Key>,
    has_level0: impl Fn(gtk::gdk::Key) -> bool,
) -> Option<ShiftedKey> {
    if has_level0(key) {
        return layout_shifted(key).map(|key| ShiftedKey {
            key,
            keep_shift: true,
        });
    }
    let fallback = us_shifted(key)?;
    Some(ShiftedKey {
        key: fallback,
        keep_shift: !has_level0(fallback),
    })
}

/// Whether `key` has a level-0 (unshifted) mapping on `display`.
fn has_level0(display: &gtk::gdk::Display, key: gtk::gdk::Key) -> bool {
    display
        .map_keyval(key)
        .is_some_and(|keys| keys.iter().any(|k| k.level() == 0))
}

/// The keyval that `key` types with Shift on the display's layout (`slash`
/// → `question`, `Tab` → `ISO_Left_Tab`), if it differs, falling back to
/// [`us_shifted`] when the layout does not place `key` at level 0.
fn shifted(display: &gtk::gdk::Display, key: gtk::gdk::Key) -> Option<ShiftedKey> {
    resolve_shifted(
        key,
        |key| {
            let keys = display.map_keyval(key)?;
            let base = keys
                .iter()
                .filter(|k| k.level() == 0)
                .min_by_key(|k| k.group())?;
            let (shifted, ..) = display.translate_key(
                base.keycode(),
                gtk::gdk::ModifierType::SHIFT_MASK,
                base.group(),
            )?;
            (shifted != key && shifted != gtk::gdk::Key::VoidSymbol).then_some(shifted)
        },
        |key| has_level0(display, key),
    )
}

/// The GTK trigger of `keystroke` (`<Control><Shift>p`). A key event
/// carries the keyval Shift typed, and Shift counts as consumed: a shifted
/// key other than a letter (`shift+/`, `mod+shift+=`, `shift+tab`) is
/// matched by the keyval `shifted` gives (`question`, `plus`,
/// `ISO_Left_Tab`), as GTK's own bindings name it.
fn trigger(
    keystroke: &Keystroke,
    shifted: impl Fn(gtk::gdk::Key) -> Option<ShiftedKey>,
) -> Option<String> {
    let m = keystroke.modifiers;
    let name = match keystroke.key {
        Key::Char(c) if c.is_ascii_alphanumeric() => c.to_string(),
        Key::Char(c) => match c {
            ' ' => "space",
            '-' => "minus",
            '=' => "equal",
            '[' => "bracketleft",
            ']' => "bracketright",
            '\\' => "backslash",
            ';' => "semicolon",
            '\'' => "apostrophe",
            ',' => "comma",
            '.' => "period",
            '/' => "slash",
            '`' => "grave",
            _ => return None,
        }
        .to_owned(),
        Key::Enter => "Return".to_owned(),
        Key::Escape => "Escape".to_owned(),
        Key::Tab => "Tab".to_owned(),
        Key::Backspace => "BackSpace".to_owned(),
        Key::Delete => "Delete".to_owned(),
        Key::Insert => "Insert".to_owned(),
        Key::Up => "Up".to_owned(),
        Key::Down => "Down".to_owned(),
        Key::Left => "Left".to_owned(),
        Key::Right => "Right".to_owned(),
        Key::Home => "Home".to_owned(),
        Key::End => "End".to_owned(),
        Key::PageUp => "Page_Up".to_owned(),
        Key::PageDown => "Page_Down".to_owned(),
        Key::F(n) => format!("F{n}"),
    };
    let letter = matches!(keystroke.key, Key::Char(c) if c.is_ascii_alphabetic());
    let (name, shift) = match gtk::gdk::Key::from_name(&name) {
        Some(key) if m.shift && !letter => match shifted(key) {
            Some(resolved) => match resolved.key.name() {
                Some(n) => (n.to_string(), resolved.keep_shift),
                None => (name, m.shift),
            },
            None => (name, m.shift),
        },
        _ => (name, m.shift),
    };
    let mut out = String::new();
    for (on, modifier) in [
        (m.ctrl, "<Control>"),
        (m.alt, "<Alt>"),
        (shift, "<Shift>"),
        (m.cmd, "<Super>"),
    ] {
        if on {
            out.push_str(modifier);
        }
    }
    out.push_str(&name);
    Some(out)
}

#[cfg(test)]
mod tests {

    /// Two global shortcuts of Alt+Right (an app's binding, the newest,
    /// and a focused RichEditor's): GTK tries them in order at every
    /// press, as it does other keys, instead of going round them one per
    /// press as it does mnemonics (#7329).
    // XTest drives the keys (dev builds, as CI tests them).
    #[cfg(feature = "dev")]
    #[test]
    fn alt_shortcuts_run_in_order_not_round_robin() {
        use std::{cell::Cell, rc::Rc};

        use gtk4::{self as gtk, prelude::*};

        use crate::{
            gtk_test::{run, wait_until},
            xtest::{ALT_L, Xtest, key_keysym},
        };
        run(|| {
            if gtk::gdk::Display::default().unwrap().type_().name() != "GdkX11Display" {
                return;
            }
            Xtest::with(|x| {
                let field = gtk::Text::new();
                let window = gtk::Window::new();
                window.set_child(Some(&field));
                let counts = [Rc::new(Cell::new(0)), Rc::new(Cell::new(0))];
                for count in &counts {
                    let count = count.clone();
                    let controller = gtk::ShortcutController::new();
                    controller.set_scope(gtk::ShortcutScope::Global);
                    controller.set_propagation_phase(gtk::PropagationPhase::Capture);
                    controller.add_shortcut(gtk::Shortcut::new(
                        gtk::ShortcutTrigger::parse_string("<Alt>Right"),
                        Some(gtk::CallbackAction::new(move |_, _| {
                            count.set(count.get() + 1);
                            gtk::glib::Propagation::Stop
                        })),
                    ));
                    field.add_controller(controller);
                }
                super::no_mnemonics(&window);
                window.present();
                assert!(wait_until(|| window.is_mapped()));
                x.focus(&window);
                field.grab_focus_without_selecting();
                assert!(wait_until(|| window.is_active()));
                let right = key_keysym(nsh_core::keymap::Key::Right);
                for press in 1..=4 {
                    assert!(x.stroke(&[ALT_L], right));
                    assert!(wait_until(|| counts[0].get() + counts[1].get() == press));
                }
                let counts = counts.each_ref().map(|c| c.get());
                window.close();
                assert!(
                    counts == [4, 0] || counts == [0, 4],
                    "one shortcut takes every press: {counts:?}"
                );
            })
            .expect("X11 tests require the XTest extension and libXtst");
        });
    }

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
            let bound = Keystroke::parse(keys, Os::Linux).unwrap();
            assert_eq!(super::menu_keystroke(role), Some(bound), "{role:?}");
        }
        assert_eq!(super::menu_keystroke(MenuRole::About), None);
    }
    use gtk4 as gtk;
    use nsh_core::{
        ROOT_ID,
        keymap::{KeyBinding, Keystroke, When},
        platform::Os,
    };

    use crate::gtk_test::run;

    /// A Linux keystroke of the bindings.
    fn stroke(stroke: &str) -> Keystroke {
        Keystroke::parse(stroke, Os::Linux).expect("a stroke")
    }

    /// The trigger GTK parses for `trigger` (`<Control>w`).
    fn trigger(trigger: &str) -> gtk::ShortcutTrigger {
        gtk::ShortcutTrigger::parse_string(trigger).expect("a trigger")
    }

    /// How each of a test's triggers matches the pressed key: the quality
    /// GTK gives a trigger of that name, `None` for the others.
    fn matches<const N: usize>(
        table: [(&'static str, gtk::gdk::KeyMatch); N],
    ) -> impl Fn(&gtk::ShortcutTrigger) -> gtk::gdk::KeyMatch {
        move |trigger| {
            let name = trigger.to_string();
            table
                .iter()
                .find(|entry| name.as_str() == entry.0)
                .map_or(gtk::gdk::KeyMatch::None, |entry| entry.1)
        }
    }

    /// `(trigger, binding)` pairs as [`super::set`] claims them.
    fn claims(pairs: Vec<(gtk::ShortcutTrigger, KeyBinding)>) -> Vec<super::Claim> {
        pairs
            .into_iter()
            .map(|(trigger, binding)| super::Claim { trigger, binding })
            .collect()
    }

    /// The lookup a raw view runs: the best match quality first (as
    /// `gtk::ShortcutController` picks), then the newest of the window's,
    /// `pass_through` respected, and a held key's auto-repeat once.
    #[test]
    fn pick_prefers_exact_over_newer_partial() {
        run(|| {
            // US plus Hebrew: with Hebrew active the physical US `w` types
            // `'`, so `mod+w` is only the layout's Latin-group fallback
            // while `mod+'` is the key the layout really names.
            let triggers = claims(vec![
                (
                    trigger("<Control>w"),
                    KeyBinding::new(1, stroke("mod+w"), When::Always, false),
                ),
                (
                    trigger("<Control>apostrophe"),
                    KeyBinding::new(2, stroke("mod+'"), When::Always, false),
                ),
            ]);
            let both = matches([
                ("<Control>w", gtk::gdk::KeyMatch::Partial),
                ("<Control>apostrophe", gtk::gdk::KeyMatch::Exact),
            ]);
            let (fired, binding) = super::pick(&triggers, || ROOT_ID, false, |_| true, both);
            assert_eq!(fired, super::RawFire::Consumed);
            assert_eq!(
                binding.map(|binding| binding.id),
                Some(2),
                "the exact match, not the newer partial one"
            );
            // Only the Latin-group fallback matches: it fires.
            let partial = matches([("<Control>w", gtk::gdk::KeyMatch::Partial)]);
            let (fired, binding) = super::pick(&triggers, || ROOT_ID, false, |_| true, &partial);
            assert_eq!(fired, super::RawFire::Consumed);
            assert_eq!(binding.map(|binding| binding.id), Some(1));
            // Nothing matches: nothing is reported.
            let (fired, binding) = super::pick(
                &triggers,
                || ROOT_ID,
                false,
                |_| true,
                |_| gtk::gdk::KeyMatch::None,
            );
            assert_eq!(fired, super::RawFire::None);
            assert!(binding.is_none());
        });
    }

    /// A window's own bindings only: another window's exact match is not
    /// this window's, and an ineligible binding never shadows an eligible
    /// partial one.
    #[test]
    fn pick_respects_windows_before_match_quality() {
        run(|| {
            let triggers = claims(vec![
                (
                    trigger("<Control>a"),
                    KeyBinding::new(1, stroke("mod+a"), When::Always, false).in_window(7),
                ),
                (
                    trigger("<Control>b"),
                    KeyBinding::new(2, stroke("mod+b"), When::Always, false)
                        .in_window(ROOT_ID)
                        .passing_through(true),
                ),
            ]);
            let quality = matches([
                ("<Control>a", gtk::gdk::KeyMatch::Exact),
                ("<Control>b", gtk::gdk::KeyMatch::Partial),
            ]);
            // The main window only has the passing partial fallback.
            let (fired, binding) = super::pick(&triggers, || ROOT_ID, false, |_| true, &quality);
            assert_eq!(fired, super::RawFire::Passed);
            assert_eq!(binding.map(|binding| binding.id), Some(2));
            // Window 7's exact binding takes the key.
            let (fired, binding) = super::pick(&triggers, || 7, false, |_| true, &quality);
            assert_eq!(fired, super::RawFire::Consumed);
            assert_eq!(binding.map(|binding| binding.id), Some(1));
            // A window with neither hears nothing.
            let (fired, binding) = super::pick(&triggers, || 9, false, |_| true, &quality);
            assert_eq!(fired, super::RawFire::None);
            assert!(binding.is_none());
        });
    }

    /// An ineligible binding never shadows an eligible one: the raw view
    /// rules (`keymap::fires`: a text field, a control's Return or Space)
    /// choose before match quality does.
    #[test]
    fn pick_skips_ineligible_bindings() {
        run(|| {
            let triggers = claims(vec![
                (
                    trigger("<Control>a"),
                    KeyBinding::new(1, stroke("mod+a"), When::Always, false),
                ),
                (
                    trigger("<Control>a"),
                    KeyBinding::new(2, stroke("mod+a"), When::Always, false).passing_through(true),
                ),
            ]);
            let exact = matches([("<Control>a", gtk::gdk::KeyMatch::Exact)]);
            // The newest binding does not fire here: the older one is the
            // press's.
            let (fired, binding) = super::pick(
                &triggers,
                || ROOT_ID,
                false,
                |claim| claim.binding.id == 1,
                &exact,
            );
            assert_eq!(fired, super::RawFire::Consumed);
            assert_eq!(binding.map(|binding| binding.id), Some(1));
            // None eligible: no binding takes the key at all.
            let (fired, binding) = super::pick(&triggers, || ROOT_ID, false, |_| false, &exact);
            assert_eq!(fired, super::RawFire::None);
            assert!(binding.is_none());
        });
    }

    #[test]
    fn pick_respects_repeats_and_pass_through_within_a_match_quality() {
        run(|| {
            // A repeat of an exact binding that fires once: consumed,
            // reported once already.
            let once = claims(vec![(
                trigger("<Control>a"),
                KeyBinding::new(1, stroke("mod+a"), When::Always, false),
            )]);
            let exact = matches([("<Control>a", gtk::gdk::KeyMatch::Exact)]);
            let (fired, binding) = super::pick(&once, || ROOT_ID, true, |_| true, &exact);
            assert_eq!(fired, super::RawFire::Consumed);
            assert!(binding.is_none());

            // A passing binding lets its auto-repeat go on as if it were
            // not there, partial or exact.
            let passing = claims(vec![(
                trigger("<Control>b"),
                KeyBinding::new(2, stroke("mod+b"), When::Always, false).passing_through(true),
            )]);
            let partial = matches([("<Control>b", gtk::gdk::KeyMatch::Partial)]);
            let (fired, binding) = super::pick(&passing, || ROOT_ID, true, |_| true, &partial);
            assert_eq!(fired, super::RawFire::None);
            assert!(binding.is_none());
            // Its press reports and passes the key on.
            let (fired, binding) = super::pick(&passing, || ROOT_ID, false, |_| true, &partial);
            assert_eq!(fired, super::RawFire::Passed);
            assert_eq!(binding.map(|binding| binding.id), Some(2));

            // A binding that repeats keeps reporting on the repeats.
            let repeating = claims(vec![(
                trigger("<Control>c"),
                KeyBinding::new(3, stroke("mod+c"), When::Always, true),
            )]);
            let exact = matches([("<Control>c", gtk::gdk::KeyMatch::Exact)]);
            let (fired, binding) = super::pick(&repeating, || ROOT_ID, true, |_| true, &exact);
            assert_eq!(fired, super::RawFire::Consumed);
            assert_eq!(binding.map(|binding| binding.id), Some(3));

            // The newest of two equal matches decides, so an older duplicate
            // (which the guard keeps the controller from acting on) never
            // takes the key.
            let duplicates = claims(vec![
                (
                    trigger("<Control>a"),
                    KeyBinding::new(4, stroke("mod+a"), When::Always, false).passing_through(true),
                ),
                (
                    trigger("<Control>a"),
                    KeyBinding::new(5, stroke("mod+a"), When::Always, false),
                ),
            ]);
            let exact = matches([("<Control>a", gtk::gdk::KeyMatch::Exact)]);
            let (fired, binding) = super::pick(&duplicates, || ROOT_ID, false, |_| true, &exact);
            assert_eq!(fired, super::RawFire::Passed, "the newest passes it on");
            assert_eq!(binding.map(|binding| binding.id), Some(4));
        });
    }

    /// A keyval's text keeps its case and layout; control characters and
    /// keys that type none are none.
    #[test]
    fn typed_text() {
        use gtk::gdk::Key;
        assert_eq!(super::typed_text(Key::A).as_deref(), Some("A"));
        assert_eq!(super::typed_text(Key::a).as_deref(), Some("a"));
        assert_eq!(super::typed_text(Key::eacute).as_deref(), Some("\u{e9}"));
        assert_eq!(
            super::typed_text(Key::Cyrillic_zhe).as_deref(),
            Some("\u{436}")
        );
        assert_eq!(super::typed_text(Key::Return), None);
        assert_eq!(super::typed_text(Key::Tab), None);
        assert_eq!(super::typed_text(Key::Shift_L), None);
    }

    /// Control or Alt the layout consumed is AltGr; held for a shortcut,
    /// they stay Control and Alt.
    #[test]
    fn typed_modifiers() {
        use gtk::gdk::ModifierType as M;
        let held = M::CONTROL_MASK | M::ALT_MASK;
        let altgr = super::typed_modifiers(held, M::ALT_MASK | M::CONTROL_MASK);
        assert!(altgr.alt_graph && altgr.ctrl && altgr.alt);
        let shortcut = super::typed_modifiers(M::CONTROL_MASK, M::empty());
        assert!(shortcut.ctrl && !shortcut.alt_graph);
        let shift = super::typed_modifiers(M::SHIFT_MASK, M::SHIFT_MASK);
        assert!(shift.shift && !shift.alt_graph);
    }

    #[test]
    fn pick_defers_eligibility_and_skips_other_windows_before_matching() {
        run(|| {
            // Global bindings never resolve the window or focus eligibility on a non-match.
            let global = claims(vec![(
                trigger("<Control>a"),
                KeyBinding::new(1, stroke("mod+a"), When::Always, false),
            )]);
            let window_calls = std::cell::Cell::new(0usize);
            let eligible_calls = std::cell::Cell::new(0usize);
            let (fired, binding) = super::pick(
                &global,
                || {
                    window_calls.set(window_calls.get() + 1);
                    ROOT_ID
                },
                false,
                |_| {
                    eligible_calls.set(eligible_calls.get() + 1);
                    true
                },
                |_| gtk::gdk::KeyMatch::None,
            );
            assert_eq!(fired, super::RawFire::None);
            assert!(binding.is_none());
            assert_eq!(
                window_calls.get(),
                0,
                "global bindings need no window lookup"
            );
            assert_eq!(eligible_calls.get(), 0, "eligibility deferred on non-match");

            // Another window's scoped bindings are rejected before GTK trigger matching
            // and never evaluate focus eligibility.
            let scoped = claims(vec![
                (
                    trigger("<Control>a"),
                    KeyBinding::new(2, stroke("mod+a"), When::Always, false).in_window(8),
                ),
                (
                    trigger("<Control>b"),
                    KeyBinding::new(3, stroke("mod+b"), When::Always, false).in_window(7),
                ),
            ]);
            let match_calls = std::cell::Cell::new(0usize);
            eligible_calls.set(0);
            let (fired, binding) = super::pick(
                &scoped,
                || 7,
                false,
                |_| {
                    eligible_calls.set(eligible_calls.get() + 1);
                    true
                },
                |_| {
                    match_calls.set(match_calls.get() + 1);
                    gtk::gdk::KeyMatch::None
                },
            );
            assert_eq!(fired, super::RawFire::None);
            assert!(binding.is_none());
            assert_eq!(
                match_calls.get(),
                1,
                "other window's binding skipped before trigger matching"
            );
            assert_eq!(eligible_calls.get(), 0, "eligibility deferred on non-match");
        });
    }

    #[test]
    fn triggers() {
        use gtk4::gdk::Key;
        // The US layout's shifted keys.
        let us = |key| {
            super::resolve_shifted(
                key,
                |k| match k {
                    Key::slash => Some(Key::question),
                    Key::equal => Some(Key::plus),
                    Key::_1 => Some(Key::exclam),
                    Key::Tab => Some(Key::ISO_Left_Tab),
                    _ => None,
                },
                |k| matches!(k, Key::slash | Key::equal | Key::_1 | Key::Tab),
            )
        };
        let t = |s| super::trigger(&Keystroke::parse(s, Os::Linux).unwrap(), us).unwrap();
        assert_eq!(t("mod+shift+p"), "<Control><Shift>p");
        assert_eq!(t("alt+enter"), "<Alt>Return");
        assert_eq!(t("cmd+["), "<Super>bracketleft");
        assert_eq!(t("f5"), "F5");
        assert_eq!(t("shift+/"), "<Shift>question");
        assert_eq!(t("mod+shift+="), "<Control><Shift>plus");
        assert_eq!(t("mod+shift+1"), "<Control><Shift>exclam");
        assert_eq!(t("shift+tab"), "<Shift>ISO_Left_Tab");
        assert_eq!(t("mod+="), "<Control>equal");
    }

    #[test]
    fn triggers_fall_back_when_base_punctuation_is_not_level_0() {
        use gtk4::gdk::Key;
        // German QWERTZ: `/` (Shift+7) and `=` (Shift+0) are at level 1, `?`
        // (Shift+ß) is at level 1, `+` is unshifted at level 0, `.` shifts to `:`.
        let de = |key| {
            super::resolve_shifted(
                key,
                |k| match k {
                    Key::period => Some(Key::colon),
                    Key::_1 => Some(Key::exclam),
                    Key::Tab => Some(Key::ISO_Left_Tab),
                    _ => None,
                },
                |k| matches!(k, Key::plus | Key::period | Key::_1 | Key::Tab),
            )
        };
        let t_de = |s| super::trigger(&Keystroke::parse(s, Os::Linux).unwrap(), de).unwrap();
        // `shift+/` (`?`) must become `<Shift>question`, not `<Shift>slash`
        // (which would steal Shift+7 `/` from the `/` binding and miss `?`).
        assert_eq!(t_de("/"), "slash");
        assert_eq!(t_de("shift+/"), "<Shift>question");
        // `mod+shift+=` (`+`): `+` is unshifted at level 0 on German QWERTZ.
        assert_eq!(t_de("mod+shift+="), "<Control>plus");
        // A level-0 key still follows the active layout's shifted keyval.
        assert_eq!(t_de("mod+shift+."), "<Control><Shift>colon");

        // French AZERTY: digits are at level 1, so `mod+shift+1` keeps `1`
        // rather than falling back to `exclam`.
        let fr = |key| super::resolve_shifted(key, |_| None, |_| false);
        let t_fr = |s| super::trigger(&Keystroke::parse(s, Os::Linux).unwrap(), fr).unwrap();
        assert_eq!(t_fr("mod+shift+1"), "<Control><Shift>1");
        assert_eq!(t_fr("shift+/"), "<Shift>question");
        assert_eq!(t_fr("shift+tab"), "<Shift>ISO_Left_Tab");
    }
}
