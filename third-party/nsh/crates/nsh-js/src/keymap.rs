//! `nsh/keymap`: app-level keyboard shortcuts.
//!
//! `keymap.bind("mod+k", handler)` parses the keystroke natively
//! (`nsh_core::keymap`), keeps the handler and sends the surface's whole
//! table to the platform (`Prop::Keymap` on the root). The platform
//! decides on the spot whether a key fires a binding and consumes it, then
//! reports the binding's id with the root's `KeyCommand` event, which runs
//! the handler here: the main thread never waits for JS.
//!
//! A binding made while a component renders (or an effect runs) is undone
//! with it; one made by a module's top-level code is undone when hot
//! module replacement runs that module again (`hot::undo_on_rerun`).

use std::{
    cell::{Cell, RefCell},
    sync::Arc,
};

use nsh_core::{
    EventKind, NodeId, Op, Prop, ROOT_ID,
    actions::ActionKeymap,
    keymap::{KeyBinding, Keystroke, OverFocused, When, apple_keys},
};
use rquickjs::qjs;

use crate::{
    modules::{Export, Item, Ts},
    web::js::{self, Args, Ctx, R, Raw, UNDEFINED, V, closure, native, type_error},
};

struct Binding {
    id: u32,
    /// The keystroke as the app wrote it (what the handler gets).
    text: String,
    keystroke: Keystroke,
    options: Options,
    /// The window it fires in (`None`: every window).
    window: Option<NodeId>,
    handler: V,
}

/// How a binding fires: `keymap.bind`'s options.
#[derive(Clone, Default)]
struct Options {
    title: Option<Arc<str>>,
    when: When,
    repeat: bool,
    pass_through: bool,
    for_focus: bool,
    /// What it takes from the focused control (`overFocused`).
    over_focused: OverFocused,
    /// Where it fires; `None`: the current window, or every window in the
    /// app root.
    scope: Option<Scope>,
}

/// `keymap.bind`'s `scope`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    /// Every window.
    App,
    /// The window the binding is made in.
    Window,
}

/// A context's bindings, oldest first.
#[derive(Default)]
pub(crate) struct Keymap {
    bindings: RefCell<Vec<Binding>>,
    next: Cell<u32>,
    /// The view or component whose event handler runs.
    event_view: Cell<Option<NodeId>>,
    /// The action keymap: the platform's defaults and the app's tables
    /// (made on first use).
    actions: RefCell<Option<ActionKeymap>>,
    /// `onAction` handlers, oldest first.
    handlers: RefCell<Vec<ActionHandler>>,
    /// The keystrokes sent for actions, by `id - ACTION_IDS`.
    action_keys: RefCell<Vec<nsh_core::keymap::Keystroke>>,
}

/// An `onAction` handler.
struct ActionHandler {
    id: u32,
    name: String,
    handler: V,
}

/// The first id of the bindings sent for actions (`keymap.bind`'s own ids
/// stay below it).
const ACTION_IDS: u32 = 1 << 30;

impl Keymap {
    /// Frees the handlers (the state is unregistered).
    pub(crate) fn free_all(&self) {
        self.bindings.borrow_mut().clear();
        self.handlers.borrow_mut().clear();
    }
}

/// Runs `f`, the handler of an event of node `view`: a `forFocus` binding it
/// makes is of that view's window.
pub(crate) fn in_event_of<T>(cx: Ctx, view: NodeId, f: impl FnOnce() -> T) -> T {
    struct Restore<'a>(&'a Cell<Option<NodeId>>, Option<NodeId>);
    impl Drop for Restore<'_> {
        fn drop(&mut self) {
            self.0.set(self.1);
        }
    }
    let at = &keymap(cx).event_view;
    let _restore = Restore(at, at.replace(Some(view)));
    f()
}

/// Runs `f` on the action keymap, made with the platform's defaults first.
fn with_actions<T>(cx: Ctx, f: impl FnOnce(&mut ActionKeymap) -> T) -> T {
    let k = keymap(cx);
    let mut actions = k.actions.borrow_mut();
    let actions = actions.get_or_insert_with(|| {
        ActionKeymap::defaults(os(cx), crate::env::current(cx).apple_keyboard)
    });
    f(actions)
}

fn keymap<'a>(cx: Ctx) -> &'a Keymap {
    // SAFETY: a projection of the state's field, by shared reference.
    unsafe { &(*crate::state::state(cx)).keymap }
}

fn os(cx: Ctx) -> nsh_core::platform::Os {
    // SAFETY: the state's renderer, by shared reference.
    unsafe { &(*crate::state::state(cx)).dom }.os()
}

/// Whether shortcuts follow Apple's conventions here (`mod` is Command):
/// the app's OS, or for a browser the platform it runs on.
fn apple(cx: Ctx) -> bool {
    apple_keys(os(cx), crate::env::current(cx).apple_keyboard)
}

/// The `keymap` object.
fn make(cx: Ctx) -> Raw {
    let made = (|| -> R<V> {
        let obj = js::new_object(cx)?;
        let bind = js::function(cx, c"bind", bind, 3)?;
        js::define(cx, obj.raw(), "bind", bind, true)?;
        let label = js::function(cx, c"label", label, 1)?;
        js::define(cx, obj.raw(), "label", label, true)?;
        let keystrokes_for = js::function(cx, c"keystrokesFor", keystrokes_for, 1)?;
        js::define(cx, obj.raw(), "keystrokesFor", keystrokes_for, true)?;
        let load = js::function(cx, c"load", load, 1)?;
        js::define(cx, obj.raw(), "load", load, true)?;
        let on_action = js::function(cx, c"onAction", on_action, 2)?;
        js::define(cx, obj.raw(), "onAction", on_action, true)?;
        Ok(obj)
    })();
    made.map_or(qjs::JS_EXCEPTION, V::take)
}

/// The options: `title` (a non-empty string), `when` (`undefined`, `"always"` or `"notEditing"`),
/// `repeat`, `passThrough`, `forFocus`, `overFocused` (a boolean or
/// `"pointer"`) and `scope` (`"app"` or `"window"`).
fn parse_options(cx: Ctx, options: Raw) -> R<Options> {
    if js::is_nullish(options) {
        return Ok(Options::default());
    }
    if !js::is_object(options) {
        return Err(type_error(cx, "keymap.bind: options must be an object"));
    }
    let title = js::get(cx, options, "title")?;
    let title = if title.is_undefined() {
        None
    } else {
        let invalid = || type_error(cx, "keymap.bind: title must be a non-empty string");
        // SAFETY: an inline tag check.
        if !unsafe { qjs::JS_IsString(title.raw()) } {
            return Err(invalid());
        }
        let text = js::to_string(cx, title.raw())?;
        if text.trim().is_empty() {
            return Err(invalid());
        }
        Some(Arc::from(text))
    };
    let repeat = js::to_bool(cx, js::get(cx, options, "repeat")?.raw());
    let pass_through = js::to_bool(cx, js::get(cx, options, "passThrough")?.raw());
    let for_focus = js::to_bool(cx, js::get(cx, options, "forFocus")?.raw());
    let over = js::get(cx, options, "overFocused")?;
    // SAFETY: an inline tag check.
    let over_focused = if !unsafe { qjs::JS_IsString(over.raw()) } {
        if js::to_bool(cx, over.raw()) {
            OverFocused::Always
        } else {
            OverFocused::Never
        }
    } else {
        match js::to_string(cx, over.raw())?.as_str() {
            "pointer" => OverFocused::Pointer,
            other => {
                return Err(type_error(
                    cx,
                    &format!(
                        "keymap.bind: overFocused must be a boolean or \"pointer\", not {other:?}"
                    ),
                ));
            }
        }
    };
    let scope = js::get(cx, options, "scope")?;
    let scope = if scope.is_undefined() {
        None
    } else {
        Some(match js::to_string(cx, scope.raw())?.as_str() {
            "app" => Scope::App,
            "window" => Scope::Window,
            other => {
                return Err(type_error(
                    cx,
                    &format!("keymap.bind: scope must be \"app\" or \"window\", not {other:?}"),
                ));
            }
        })
    };
    let value = js::get(cx, options, "when")?;
    if value.is_undefined() {
        return Ok(Options {
            title,
            when: When::Auto,
            repeat,
            pass_through,
            for_focus,
            over_focused,
            scope,
        });
    }
    let when = match js::to_string(cx, value.raw())?.as_str() {
        "always" => When::Always,
        "notEditing" => When::NotEditing,
        other => {
            return Err(type_error(
                cx,
                &format!("keymap.bind: when must be \"always\" or \"notEditing\", not {other:?}"),
            ));
        }
    };
    Ok(Options {
        title,
        when,
        repeat,
        pass_through,
        for_focus,
        over_focused,
        scope,
    })
}

native! {
    /// `label(keystroke)`: the keystroke as hints show it here (`⇧⌘L`,
    /// `Ctrl+Shift+L`).
    fn label(cx, _this, args) {
        let text = js::to_string(cx, args.get(0))?;
        let keystroke = Keystroke::parse_with(&text, apple(cx))
            .map_err(|e| type_error(cx, &format!("keymap.label: {e}")))?;
        let ctrl = crate::env::current(cx).ctrl_for_command;
        js::string(cx, &keystroke.pressed(ctrl).label(os(cx), apple(cx)))
    }
}

native! {
    /// `keystrokesFor(action)`: the keystrokes that run the action at the
    /// root, in the order they were bound.
    fn keystrokes_for(cx, _this, args) {
        let name = js::to_string(cx, args.get(0))?;
        let keys = with_actions(cx, |a| a.keystrokes_for(&name, &[]));
        let items = keys
            .iter()
            .map(|key| js::string(cx, &key.to_string()))
            .collect::<R<Vec<V>>>()?;
        js::new_array(cx, items)
    }
}

native! {
    /// `bind(keystroke, handler, options?)` or `bind({ keystroke: handler },
    /// options?)`: returns a function that removes the bindings.
    fn bind(cx, _this, args) {
        let first = args.get(0);
        // `bind(keystroke, action | null, { context })`: a binding of the
        // action keymap.
        // SAFETY: an inline tag check.
        let second = args.get(1);
        if !js::is_object(first)
            && unsafe { qjs::JS_IsString(second) || qjs::JS_IsNull(second) }
        {
            return bind_action(cx, first, second, args.get(2));
        }
        let (pairs, options) = if js::is_object(first) && !js::is_function(cx, first) {
            (js::record(cx, first)?, args.get(1))
        } else {
            let text = match js::opt_string(cx, first)? {
                Some(text) if !js::is_nullish(first) => text,
                _ => {
                    return Err(type_error(
                        cx,
                        "keymap.bind: expected a keystroke (\"mod+k\") or an object of keystrokes and handlers",
                    ));
                }
            };
            (vec![(text, V::dup(cx, args.get(1)))], args.get(2))
        };
        let options = parse_options(cx, options)?;
        let current = crate::window::keymap_window(cx);
        let window = match (options.scope, current) {
            (Some(Scope::App), _) => None,
            (Some(Scope::Window), crate::window::KeymapWindow::Window(id)) => Some(id),
            (Some(Scope::Window), crate::window::KeymapWindow::Surface) => None,
            // The app root is not a window: an explicit window scope there
            // is a mistake, not an app-wide binding.
            (Some(Scope::Window), crate::window::KeymapWindow::None) => {
                return Err(type_error(
                    cx,
                    "keymap.bind: scope \"window\" needs a window: bind it in a component inside <Window>, or use scope \"app\"",
                ));
            }
            (None, crate::window::KeymapWindow::Window(id)) => Some(id),
            (
                None,
                crate::window::KeymapWindow::Surface | crate::window::KeymapWindow::None,
            ) if !options.for_focus => None,
            // The focus of a window stays while another has the keyboard,
            // whose keys are not that focus' own.
            (None, _) => crate::window::focus_window(cx, keymap(cx).event_view.get()),
        };
        let (os, apple) = (os(cx), apple(cx));
        // Every binding is checked before any is made.
        let mut parsed = Vec::with_capacity(pairs.len());
        for (text, handler) in pairs {
            let keystroke = Keystroke::parse_with(&text, apple)
                .map_err(|e| type_error(cx, &format!("keymap.bind: {e}")))?;
            if let Some(why) = keystroke.reserved(os) {
                return Err(type_error(
                    cx,
                    &format!("keymap.bind: {text:?} cannot be bound: {why}"),
                ));
            }
            if !js::is_function(cx, handler.raw()) {
                return Err(type_error(
                    cx,
                    &format!("keymap.bind: the handler of {text:?} is not a function"),
                ));
            }
            parsed.push((text, keystroke, handler));
        }
        let k = keymap(cx);
        let first_id = k.next.get() + 1;
        let count = parsed.len() as u32;
        k.next.set(first_id + count);
        let was_empty = k.bindings.borrow().is_empty();
        k.bindings.borrow_mut().extend(parsed.into_iter().enumerate().map(
            |(i, (text, keystroke, handler))| Binding {
                id: first_id + i as u32,
                text,
                keystroke,
                options: options.clone(),
                window,
                handler,
            },
        ));
        if was_empty && count > 0 {
            let on = js::function(cx, c"onKeyCommand", on_key_command, 1)?;
            crate::dom::set_handler(cx, ROOT_ID, EventKind::KeyCommand, on.raw())
                .map_err(|_| js::Throw)?;
        }
        send(cx)?;
        let unbind = closure(cx, Vec::new(), move |cx, _, _| {
            unbind(cx, first_id..first_id + count)?;
            Ok(V::undefined())
        })?;
        undo_with_owner(cx, &unbind);
        Ok(unbind)
    }
}

/// `bind(keystroke, action | null, { context? })`.
fn bind_action(cx: Ctx, keys: Raw, action: Raw, options: Raw) -> R<V> {
    let keys = js::to_string(cx, keys)?;
    let action = if js::is_nullish(action) {
        None
    } else {
        let name = js::to_string(cx, action)?;
        Some(
            nsh_core::actions::Action::new(&name)
                .map_err(|e| type_error(cx, &format!("keymap.bind: {e}")))?,
        )
    };
    let context = if js::is_nullish(options) {
        None
    } else {
        let context = js::get(cx, options, "context")?;
        if js::is_nullish(context.raw()) {
            None
        } else {
            Some(js::to_string(cx, context.raw())?)
        }
    };
    with_actions(cx, |a| a.bind(&keys, action, context.as_deref()))
        .map_err(|e| type_error(cx, &format!("keymap.bind: {e}")))?;
    send(cx)?;
    Ok(V::undefined())
}

native! {
    /// `load(json)`: loads a keymap table (a JSON string or the value) over
    /// the defaults and the tables loaded before.
    fn load(cx, _this, args) {
        let value = args.get(0);
        // SAFETY: an inline tag check.
        let json = if unsafe { qjs::JS_IsString(value) } {
            js::to_string(cx, value)?
        } else {
            json_stringify(cx, value)?
        };
        with_actions(cx, |a| a.load_json(&json))
            .map_err(|e| type_error(cx, &format!("keymap.load: {e}")))?;
        send(cx)?;
        Ok(V::undefined())
    }
}

native! {
    /// `onAction(name, handler)`: runs `handler` when a key runs the action;
    /// returns a function that removes it.
    fn on_action(cx, _this, args) {
        let name = js::to_string(cx, args.get(0))?;
        nsh_core::actions::Action::new(&name)
            .map_err(|e| type_error(cx, &format!("keymap.onAction: {e}")))?;
        let handler = args.get(1);
        if !js::is_function(cx, handler) {
            return Err(type_error(cx, "keymap.onAction: the handler is not a function"));
        }
        let k = keymap(cx);
        let id = k.next.get() + 1;
        k.next.set(id);
        let was_empty = k.bindings.borrow().is_empty() && k.handlers.borrow().is_empty();
        k.handlers.borrow_mut().push(ActionHandler {
            id,
            name,
            handler: V::dup(cx, handler),
        });
        if was_empty {
            let on = js::function(cx, c"onKeyCommand", on_key_command, 1)?;
            crate::dom::set_handler(cx, ROOT_ID, EventKind::KeyCommand, on.raw())
                .map_err(|_| js::Throw)?;
        }
        send(cx)?;
        let remove = closure(cx, Vec::new(), move |cx, _, _| {
            let gone: Vec<ActionHandler> = keymap(cx)
                .handlers
                .borrow_mut()
                .extract_if(.., |h| h.id == id)
                .collect();
            if !gone.is_empty() {
                drop(gone);
                send(cx)?;
            }
            Ok(V::undefined())
        })?;
        undo_with_owner(cx, &remove);
        Ok(remove)
    }
}

/// Removes the bindings with ids in `ids` (once: later calls find none).
fn unbind(cx: Ctx, ids: std::ops::Range<u32>) -> R<()> {
    let k = keymap(cx);
    let (gone, empty) = {
        let mut bindings = k.bindings.borrow_mut();
        let gone: Vec<Binding> = bindings.extract_if(.., |b| ids.contains(&b.id)).collect();
        (gone, bindings.is_empty() && k.handlers.borrow().is_empty())
    };
    if gone.is_empty() {
        return Ok(());
    }
    // The handlers are freed with no borrow held.
    drop(gone);
    if empty {
        crate::dom::set_handler(cx, ROOT_ID, EventKind::KeyCommand, UNDEFINED)
            .map_err(|_| js::Throw)?;
    }
    send(cx)
}

/// The function undoing a binding runs when the current owner (a
/// component, an effect) goes, or, at a module's top level, when hot
/// module replacement runs the module again.
pub(crate) fn undo_with_owner(cx: Ctx, unbind: &V) {
    if crate::reactive::has_owner(cx) {
        let mut f = unbind.raw();
        // SAFETY: one borrowed argument; the result is a new reference.
        let r = unsafe { crate::reactive::on_cleanup(cx, UNDEFINED, 1, &mut f) };
        drop(V::own(cx, r));
    } else {
        crate::hot::undo_on_rerun(cx, unbind.clone_ref());
    }
}

/// Sends the table to the platform.
fn send(cx: Ctx) -> R<()> {
    // The keystrokes whose root action has a handler. Contexts come from
    // the focus chain; until elements carry them, only root bindings (no
    // context) fire here.
    let k = keymap(cx);
    let action_keys: Vec<nsh_core::keymap::Keystroke> = if k.handlers.borrow().is_empty() {
        Vec::new()
    } else {
        let handlers = k.handlers.borrow();
        with_actions(cx, |a| {
            a.keystrokes()
                .into_iter()
                .filter(|key| {
                    a.resolve(key, &[])
                        .is_some_and(|action| handlers.iter().any(|h| h.name == action.name()))
                })
                .collect()
        })
    };
    let mut table: Vec<KeyBinding> = action_keys
        .iter()
        .enumerate()
        .map(|(i, key)| KeyBinding::new(ACTION_IDS + i as u32, *key, When::Auto, false))
        .collect();
    *k.action_keys.borrow_mut() = action_keys;
    let bindings = keymap(cx).bindings.borrow();
    let views = bindings.iter().map(|b| {
        let binding = KeyBinding::new(b.id, b.keystroke, b.options.when, b.options.repeat)
            .passing_through(b.options.pass_through)
            .focus_keys(b.options.for_focus)
            .over_focused(b.options.over_focused);
        match b.window {
            Some(window) => binding.in_window(window),
            None => binding,
        }
    });
    table.extend(views);
    let titles = bindings
        .iter()
        .filter_map(|b| Some((b.id, b.options.title.clone()?)))
        .collect();
    drop(bindings);
    let op = Op::SetProp {
        id: ROOT_ID,
        prop: Prop::Keymap(Arc::new(
            nsh_core::keymap::Keymap::new(table).with_titles(titles),
        )),
    };
    crate::dom::push_op(cx, op).map_err(|_| js::Throw)
}

/// The root's `onKeyCommand(id)`: runs the binding's handler with
/// `{ keystroke }` (as written; one object, as every event).
unsafe extern "C" fn on_key_command(
    cx: Ctx,
    _this: Raw,
    argc: std::ffi::c_int,
    argv: *mut Raw,
) -> Raw {
    // SAFETY: QuickJS passes `argc` live arguments.
    let args = unsafe { Args::new(argc, argv) };
    let run = || -> R<V> {
        let id = js::to_number(cx, args.get(0))? as u32;
        if id >= ACTION_IDS {
            return run_action(cx, id - ACTION_IDS);
        }
        let found = keymap(cx)
            .bindings
            .borrow()
            .iter()
            .find(|b| b.id == id)
            .map(|b| (b.handler.clone_ref(), b.text.clone()));
        // A binding removed since the platform matched it.
        let Some((handler, text)) = found else {
            return Ok(V::undefined());
        };
        let event = js::new_object(cx)?;
        js::define(cx, event.raw(), "keystroke", js::string(cx, &text)?, true)?;
        js::call(cx, handler.raw(), UNDEFINED, &[event.raw()])
    };
    run().map_or(qjs::JS_EXCEPTION, V::take)
}

/// Runs the handlers of the action the `index`th action keystroke runs,
/// newest first, with `{ action, args, keystroke }`.
fn run_action(cx: Ctx, index: u32) -> R<V> {
    let k = keymap(cx);
    let Some(key) = k.action_keys.borrow().get(index as usize).copied() else {
        return Ok(V::undefined());
    };
    let Some(action) = with_actions(cx, |a| a.resolve(&key, &[]).cloned()) else {
        return Ok(V::undefined());
    };
    let handler = k
        .handlers
        .borrow()
        .iter()
        .rev()
        .find(|h| h.name == action.name())
        .map(|h| h.handler.clone_ref());
    let Some(handler) = handler else {
        return Ok(V::undefined());
    };
    let event = js::new_object(cx)?;
    js::define(
        cx,
        event.raw(),
        "action",
        js::string(cx, action.name())?,
        true,
    )?;
    let args = match action.args() {
        Some(args) => json_parse(cx, &args.to_string())?,
        None => V::undefined(),
    };
    js::define(cx, event.raw(), "args", args, true)?;
    js::define(
        cx,
        event.raw(),
        "keystroke",
        js::string(cx, &key.to_string())?,
        true,
    )?;
    js::call(cx, handler.raw(), UNDEFINED, &[event.raw()])
}

fn json_parse(cx: Ctx, text: &str) -> R<V> {
    let mut bytes = text.as_bytes().to_vec();
    let len = bytes.len();
    bytes.push(0);
    // SAFETY: a NUL-terminated buffer of `len` bytes.
    V::checked(cx, unsafe {
        qjs::JS_ParseJSON(cx, bytes.as_ptr().cast(), len as _, c"<keymap>".as_ptr())
    })
}

fn json_stringify(cx: Ctx, value: Raw) -> R<String> {
    // SAFETY: a borrowed value; the result is a new reference.
    let text = V::checked(cx, unsafe {
        qjs::JS_JSONStringify(cx, value, UNDEFINED, UNDEFINED)
    })?;
    js::to_string(cx, text.raw())
}

/// `nsh/keymap`'s exports.
pub(crate) const EXPORTS: &[Item] = &[(
    "keymap",
    Export::Value(make),
    Ts::value(
        "The app's keyboard shortcuts: `keymap.bind(\"mod+k\", openSearch)`.",
        "Keymap",
    ),
)];

/// `nsh/keymap`'s types.
pub(crate) const TYPES: &str = r#"/** A section of a keymap table (`keymap.load`). */
export interface KeymapSection {
  /** The focus chain predicate (`"Editor"`, `"Select && open"`); none: the root. */
  context?: string;
  /** Keystrokes and the action each runs: a name, `[name, args]`, or `null` to unbind. */
  bindings: Record<string, string | [string, unknown] | null>;
}

/** What an action handler gets. */
export interface ActionEvent {
  /** The action's name (`"editor::Rename"`). */
  action: string;
  /** Its arguments from the keymap, if any. */
  args?: any;
  /** The keystroke that ran it. */
  keystroke: string;
}

export interface KeyBindingOptions {
  /** Localized shortcut menu title for Command character bindings on iPad. */
  title?: string;
  /** When the binding fires while a text input (or a web view) has the
   * keyboard focus. By default it does unless the input uses the keystroke
   * itself: keys that type, move the caret or delete, and select all, cut,
   * copy, paste, undo, redo. `"always"`: in text inputs too.
   * `"notEditing"`: never while one has the focus. */
  when?: "always" | "notEditing";
  /** Fire again on the auto-repeats of a held key (default false: once until
   * the key is released). */
  repeat?: boolean;
  /** Let the key go on after the handler runs, as if nothing were bound
   * (default false: the platform consumes the key). A binding of `"tab"`
   * that closes a popup lets the focus move on as Tab moves it. */
  passThrough?: boolean;
  /** The keys of the view that has the keyboard focus (default false). A
   * plain Return or Space (Shift allowed) presses the focused control
   * (`onPress`), and other bindings of those keys give way to it; a
   * `forFocus` binding takes them first. Bind it while your view has the
   * focus (`onFocus`) and remove it as the focus leaves (`onBlur`): a tile
   * whose Space flips its switch and whose Return opens it. On the desktops
   * it fires only in that view's window, which keeps its focus while another
   * window has the keyboard. */
  forFocus?: boolean;
  /** What the binding takes from the control with the keyboard focus
   * (default false: a focused component's own binding of the keystroke and
   * its press win over the app's).
   *
   * `true`: come before the bindings of the views, to take a key a focused
   * component binds itself, as a query editor's mod+enter over the editor's
   * insert-line-below: bind it while that view has the focus (`onFocus`)
   * and remove it as the focus leaves (`onBlur`), so the component keeps
   * the key elsewhere.
   *
   * `"pointer"`: take Return and Space from a control that a pointer gave
   * the keyboard focus. A press can focus the control it lands on (on
   * Windows, as native buttons do), and a popup a press used gives the
   * focus back to its trigger (except on macOS and iOS, where a press
   * leaves the focus where it was): with this, the binding fires instead
   * of pressing that control again. A control the keyboard focused (Tab,
   * the arrows) still takes them, and text inputs keep their keys as
   * `when` says. A media player's Space plays and pauses after a click on
   * Mute: `keymap.bind("space", toggle, { when: "notEditing", overFocused:
   * "pointer" })`. */
  overFocused?: boolean | "pointer";
  /** Where the binding fires. By default it fires in the window it is bound
   * in (a component inside `<Window>`), and in every window when it is bound
   * in the app root (a `forFocus` binding: in the window of the view with
   * the focus). `"app"`: every window, even when bound inside one.
   * `"window"`: only the window it is bound in; binding it in the app root
   * is an error. */
  scope?: "app" | "window";
}

/** The app's keyboard shortcuts: on the desktops, the web, and iOS and
 * Android with a hardware keyboard. A keystroke is modifiers and a key joined by
 * `+`, in any case (lowercase is the recommended style; a capital letter is
 * the same key, not Shift): `"mod+k"`, `"ctrl+shift+p"`, `"alt+enter"`, `"escape"`,
 * `"f5"`, `"mod+plus"`. Modifiers: `mod` (`cmdorctrl`): Command on Apple
 * platforms (and in a browser on one), Control elsewhere, for the app's own shortcuts; `cmd`
 * (`command`, `meta`, `super`, `win`), `ctrl` (`control`), `alt` (`option`,
 * `opt`), `shift`. Keys: the character a key types on the US layout without
 * Shift (`k`, `1`, `/`, `[`; `"shift+/"` for `?`), `plus` (`=`), `minus`
 * (`-`), `space`, `enter`, `escape`, `tab`, `backspace`, `delete`, `insert`,
 * `up`, `down`, `left`, `right`, `home`, `end`, `pageup`, `pagedown`, `f1` to
 * `f24`; they match on any keyboard layout, and menu shortcuts
 * (`nsh/desktop`) take the same. The platform consumes a key that fires a
 * binding, unless the binding passes it through (`passThrough`); when several bindings have its keystroke, the newest that may
 * fire runs. */
export interface Keymap {
  /** Runs `handler` when `keystroke` is pressed (it gets `{ keystroke }`,
   * the keystroke as written, in its case); returns a function that removes the binding. A binding made while a component renders is removed
   * with the component. Throws on an invalid keystroke, or one the platform
   * keeps (Command+Q, Command+H, Command+M, Control+Command+F on Apple
   * platforms; Control+Q, Alt+F4, F11 elsewhere). */
  bind(keystroke: string, handler: (e: { keystroke: string }) => void, options?: KeyBindingOptions): () => void;
  /** Binds each keystroke of `bindings` to its handler, which gets
   * `{ keystroke }` as written; returns a function that removes them all. */
  bind(bindings: Record<string, (e: { keystroke: string }) => void>, options?: KeyBindingOptions): () => void;
  /** Binds `keystroke` to the named action (`"editor::Rename"`) over the
   * defaults and the tables loaded before; `null` unbinds it. `context` is a
   * predicate on the focus chain (`"Editor"`, `"Editor && !read_only"`); none
   * binds it at the root. */
  bind(keystroke: string, action: string | null, options?: { context?: string }): void;
  /** Loads a keymap table (an array, or its JSON text) over the platform's
   * defaults and the tables loaded before: `[{ context?: "Editor",
   * bindings: { "mod+shift+r": "editor::Rename", "mod+]": ["editor::Indent", { levels: 1
   * }], "mod+shift+z": null } }]`. The same keystroke in the same context
   * rebinds it, `null` unbinds it. Throws on an invalid table, keeping none of it. */
  load(table: string | KeymapSection[]): void;
  /** Runs `handler` when a key runs the action `name`; returns a function
   * that removes it. A handler added while a component renders is removed
   * with the component; the newest handler of an action runs. */
  onAction(name: string, handler: (e: ActionEvent) => void): () => void;
  /** The keystrokes that run the action `name` (at the root, as `onAction`
   * handles it), in the order they were bound, as `ActionEvent.keystroke`
   * writes them (`"cmd+shift+k"`): the platform's defaults, the tables
   * loaded and the `bind` calls, an empty array when no key runs it. Pass
   * one to `label` to show it. */
  keystrokesFor(name: string): string[];
  /** `keystroke` as menus and hints show it where the app runs: `"⇧⌘L"` on
   * Apple platforms (and in a browser on one), `"Ctrl+Shift+L"` elsewhere,
   * for `"mod+shift+l"`; `"⌃⇧L"` in a macOS terminal that cannot report
   * Command, where Ctrl stands in for it. Throws on an invalid keystroke. */
  label(keystroke: string): string;
}
"#;
