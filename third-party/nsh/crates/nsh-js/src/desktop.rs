//! `nsh/desktop`'s hand-written exports (with the registry's
//! `Application`): `isAvailable`, `displays()` (the environment's
//! accessor), the windows (`crate::window`) and `Menu`, `Tray` and
//! `GlobalShortcut`, whose items call the app's functions: the menus are decoded natively
//! into [`MenuItem`]s with an id per item, the functions kept by id, and
//! the platform's [`EventKind::Menu`] calls the chosen item's. Replacing
//! the application menu keeps its previous functions for one replacement
//! so queued clicks can still resolve their original items. UIKit may
//! present a header menu across any number of replacements, so its
//! actions and queued selections keep that specific binding alive.

use std::{
    cell::{Cell, RefCell},
    ffi::{CStr, c_int},
    ptr,
    sync::{Arc, Weak, mpsc},
};

use nsh_core::{
    Command, EventKind, HeaderItem, HeaderItemContent, HeaderSystemItem, ImageSource, NodeId, Op,
    Prop, ROOT_ID, ScreenProp,
    desktop::{
        DesktopCommand, MenuAction, MenuBarMode, MenuItem, MenuRole, Shortcut, Tray,
        TrayTitlePlacement, TrayTitleRun,
    },
    element::header::MenuLifetime,
    geometry::{Points, point},
    keymap::When,
    platform::Os,
};
use rquickjs::{Ctx, Value, qjs};

use crate::{
    dom,
    modules::{Export, Item, Ts},
    reactive::{self, arg},
};

type JsValue = qjs::JSValue;
type JsContext = qjs::JSContext;

const UNDEFINED: JsValue = qjs::JS_UNDEFINED;

/// Menu items' functions: (id, owned function).
type Functions = Vec<(u32, JsValue)>;

/// Whose functions an entry of [`Menus::header`] keeps, for one node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Handlers {
    /// A screen's `ios.headerLeftItems`.
    HeaderLeft,
    /// A screen's `ios.headerRightItems`.
    HeaderRight,
    /// A view's `contextMenu`.
    ContextMenu,
}

impl Handlers {
    const ALL: [Self; 3] = [Self::HeaderLeft, Self::HeaderRight, Self::ContextMenu];
}

pub(crate) struct MenuReleases {
    notify: Arc<dyn Fn(NodeId) + Send + Sync>,
    pub(crate) screens: mpsc::Receiver<NodeId>,
}

fn menu_lifetime(cx: *mut JsContext, screen: NodeId) -> Arc<MenuLifetime> {
    let shared = dom::shared(cx);
    let queue = shared.menu_releases.get_or_init(|| {
        let (tx, screens) = mpsc::channel();
        let wake = shared.system_wake.borrow().as_ref().map(Arc::downgrade);
        let notify = Arc::new(move |screen| {
            if tx.send(screen).is_ok()
                && let Some(wake) = wake.as_ref().and_then(Weak::upgrade)
            {
                wake();
            }
        });
        MenuReleases { notify, screens }
    });
    Arc::new(MenuLifetime::new(screen, &queue.notify))
}

struct HeaderBinding {
    lifetime: Option<Weak<MenuLifetime>>,
    functions: Functions,
}

impl HeaderBinding {
    fn live(&self) -> bool {
        self.lifetime
            .as_ref()
            .is_none_or(|token| token.strong_count() != 0)
    }
}

/// The menus' part of a context's state.
pub(crate) struct Menus {
    /// The application menu's functions (id, owned function).
    app: RefCell<Vec<(u32, JsValue)>>,
    /// The previous application menu's functions, for queued clicks.
    retired: RefCell<Vec<(u32, JsValue)>>,
    /// The last context menu's functions.
    popup: RefCell<Vec<(u32, JsValue)>>,
    /// iOS header bar button functions, by screen node id and side, and a
    /// selection menu's, by its view's id.
    header: RefCell<std::collections::HashMap<(u32, Handlers), Vec<HeaderBinding>>>,
    /// Resolves the promise of the context menu shown (owned), once the
    /// platform reports it closed.
    closed: Cell<JsValue>,
    /// The Dock menu's functions.
    dock: RefCell<Vec<(u32, JsValue)>>,
    /// The previous Dock menu's functions, for queued clicks.
    dock_retired: RefCell<Vec<(u32, JsValue)>>,
    /// The tray's functions: its menu's and its click's.
    tray: RefCell<Vec<(u32, JsValue)>>,
    /// The previous tray's functions, for clicks queued against its menu
    /// (#4667).
    tray_retired: RefCell<Vec<(u32, JsValue)>>,
    /// The id of the tray's click among them (0: none), whose function gets
    /// the click's event.
    tray_click: Cell<u32>,
    /// The previous tray's click id, among its retired functions.
    tray_retired_click: Cell<u32>,
    /// The global shortcuts registered.
    globals: RefCell<Vec<Global>>,
    /// The root's `onMenu` handler is set.
    listening: Cell<bool>,
    next: Cell<u32>,
}

impl Default for Menus {
    fn default() -> Self {
        Menus {
            app: RefCell::default(),
            retired: RefCell::default(),
            popup: RefCell::default(),
            header: RefCell::default(),
            dock: RefCell::default(),
            dock_retired: RefCell::default(),
            tray: RefCell::default(),
            tray_retired: RefCell::default(),
            tray_click: Cell::new(0),
            tray_retired_click: Cell::new(0),
            globals: RefCell::default(),
            closed: Cell::new(UNDEFINED),
            listening: Cell::new(false),
            next: Cell::new(0),
        }
    }
}

/// Resolves the promise of the context menu shown, if there is one.
fn resolve_closed(cx: *mut JsContext) {
    let resolve = menus(cx).closed.replace(UNDEFINED);
    if !nullish(resolve) {
        // SAFETY: an owned resolving function, called then freed.
        unsafe {
            let r = qjs::JS_Call(cx, resolve, UNDEFINED, 0, ptr::null_mut());
            qjs::JS_FreeValue(cx, r);
            qjs::JS_FreeValue(cx, resolve);
        }
    }
}

/// A global shortcut (`GlobalShortcut.register`).
struct Global {
    id: u32,
    shortcut: Shortcut,
    /// Called at each press (owned).
    on_press: JsValue,
    /// Resolves `register`'s promise once the platform answers (owned;
    /// `undefined` once it did).
    resolve: JsValue,
}

impl Global {
    /// Frees its functions, settling `register`'s promise with `false` when
    /// the platform has not answered yet.
    fn free(self, cx: *mut JsContext) {
        settle(cx, self.resolve, false);
        free(cx, self.on_press);
    }
}

/// Calls the owned resolving function `resolve` (if any) with `value`, then
/// frees it.
fn settle(cx: *mut JsContext, resolve: JsValue, value: bool) {
    if nullish(resolve) {
        return;
    }
    let mut arg = if value { qjs::JS_TRUE } else { qjs::JS_FALSE };
    // SAFETY: an owned resolving function, called then freed.
    unsafe {
        let r = qjs::JS_Call(cx, resolve, UNDEFINED, 1, &mut arg);
        qjs::JS_FreeValue(cx, r);
        qjs::JS_FreeValue(cx, resolve);
    }
}

impl Menus {
    /// Frees the values held (the state is unregistered).
    pub(crate) fn free_all(&mut self, raw: *mut JsContext) {
        for g in self.globals.get_mut().drain(..) {
            // SAFETY: owned values; no JS runs from here on.
            unsafe {
                qjs::JS_FreeValue(raw, g.on_press);
                qjs::JS_FreeValue(raw, g.resolve);
            }
        }
        // SAFETY: owned; no JS runs from here on.
        unsafe { qjs::JS_FreeValue(raw, self.closed.replace(UNDEFINED)) };
        for (_, f) in self
            .app
            .get_mut()
            .drain(..)
            .chain(self.retired.get_mut().drain(..))
            .chain(self.popup.get_mut().drain(..))
            .chain(self.dock.get_mut().drain(..))
            .chain(self.dock_retired.get_mut().drain(..))
            .chain(self.tray.get_mut().drain(..))
            .chain(self.tray_retired.get_mut().drain(..))
            .chain(
                self.header
                    .get_mut()
                    .drain()
                    .flat_map(|(_, bindings)| bindings.into_iter().flat_map(|b| b.functions)),
            )
        {
            // SAFETY: owned values; no JS runs from here on.
            unsafe { qjs::JS_FreeValue(raw, f) };
        }
    }
}

fn menus<'a>(cx: *mut JsContext) -> &'a Menus {
    // SAFETY: a projection of the state's field, by shared reference.
    unsafe { &(*crate::state::state(cx)).menus }
}

fn os(cx: *mut JsContext) -> Os {
    // SAFETY: the state's renderer, by shared reference.
    unsafe { &(*crate::state::state(cx)).dom }.os()
}

fn throw(cx: *mut JsContext, message: &str) -> JsValue {
    let message = std::ffi::CString::new(message).unwrap_or_default();
    // SAFETY: throws on a live context; `%s` keeps the message literal.
    unsafe { qjs::JS_ThrowTypeError(cx, c"%s".as_ptr(), message.as_ptr()) }
}

/// `undefined` or `null`.
fn nullish(v: JsValue) -> bool {
    // SAFETY: inline tag checks.
    unsafe { qjs::JS_IsUndefined(v) || qjs::JS_IsNull(v) }
}

fn is_object(v: JsValue) -> bool {
    // SAFETY: an inline tag check.
    unsafe { qjs::JS_IsObject(v) }
}

/// Property `key` of `object` (owned).
fn get(cx: *mut JsContext, object: JsValue, key: &CStr) -> JsValue {
    // SAFETY: a read of a live object.
    unsafe { qjs::JS_GetPropertyStr(cx, object, key.as_ptr()) }
}

fn free(cx: *mut JsContext, v: JsValue) {
    // SAFETY: an owned value.
    unsafe { qjs::JS_FreeValue(cx, v) };
}

/// String property `key`, if it is set.
fn string(cx: *mut JsContext, object: JsValue, key: &CStr) -> Option<String> {
    let v = get(cx, object, key);
    let s = if nullish(v) {
        None
    } else {
        dom::string_arg(cx, v)
    };
    free(cx, v);
    s
}

/// The role named `name`, as `MenuRole`'s conversion reads it.
fn menu_role(cx: *mut JsContext, name: &str) -> Option<MenuRole> {
    let host = crate::classes::host_outside_calls(cx);
    let value = nsh_core::element::JsHost::new_string(&host, name).ok()?;
    let value = nsh_core::element::JsOwned::new(&host, value);
    let role = <MenuRole as nsh_core::element::JsValue>::from_js(value.get()).ok();
    host.clear_pending();
    role
}

/// Boolean property `key`, if it is set.
fn flag(cx: *mut JsContext, object: JsValue, key: &CStr) -> Option<bool> {
    let v = get(cx, object, key);
    let b = if nullish(v) {
        None
    } else {
        // SAFETY: `ToBoolean` of a live value.
        Some(unsafe { qjs::JS_ToBool(cx, v) } == 1)
    };
    free(cx, v);
    b
}

/// The source of item `v`'s `icon`, as `<Image>`'s `src` takes it (a `blob:`
/// URL's bytes, in this VM, go with it); `None` when it has none. Anything
/// else throws, as a menu's other wrong values do: a failed load only
/// warns, on the platform.
fn icon(cx: *mut JsContext, v: JsValue) -> Result<Option<ImageSource>, String> {
    let icon = get(cx, v, c"icon");
    if nullish(icon) {
        return Ok(None);
    }
    // SAFETY: a context reference for the decoder, which reads a live
    // value it owns (its reference given to `Value`).
    let value =
        unsafe { Value::from_raw(Ctx::from_raw(std::ptr::NonNull::new_unchecked(cx)), icon) };
    let empty = value.as_string().is_some_and(|s| {
        // A string that cannot be read is no empty one.
        s.to_string().is_ok_and(|s| s.is_empty())
    });
    let Some(mut source) = crate::protocol::image_source(value) else {
        return match empty {
            true => Ok(None),
            false => Err("an item's `icon` is a URL or an imported image".into()),
        };
    };
    if let Some((uri, data)) = crate::web::blob::resolve_image_url(cx, &source.uri) {
        source.uri = uri;
        source.data = Some(data);
    }
    Ok(Some(source.inline()))
}

/// [`dom::take_len`] with its error as the message: arrays read here are
/// read natively, where the time budget cannot interrupt, and a sparse
/// array is as long as it says.
fn take_len(cx: *mut JsContext, list: JsValue, budget: &mut u32) -> Result<u32, String> {
    dom::take_len(cx, list, budget).ok_or_else(|| {
        // SAFETY: the pending exception (owned), freed after; its message
        // says why.
        unsafe {
            let e = qjs::JS_GetException(cx);
            let message = dom::string_arg(cx, e).unwrap_or_default();
            qjs::JS_FreeValue(cx, e);
            message
        }
    })
}

/// Decodes menus, keeping their functions.
struct Decoder {
    cx: *mut JsContext,
    mac: bool,
    /// The items' functions (id, owned function).
    functions: Vec<(u32, JsValue)>,
    /// The submenus the item being read is in.
    depth: u32,
    /// The items left to read of [`dom::MAX_ARRAY_ITEMS`], submenus counted
    /// together: a menu that is its own submenu multiplies its length at
    /// each level.
    budget: u32,
}

impl Decoder {
    /// The items of array `list`.
    fn items(&mut self, list: JsValue) -> Result<Vec<MenuItem>, String> {
        let cx = self.cx;
        // SAFETY: an inline tag check.
        if !unsafe { qjs::JS_IsArray(list) } {
            return Err("a menu is an array of items".into());
        }
        // Read natively, where neither the time budget nor the interpreter's
        // stack limit applies: a menu that is its own submenu would recurse
        // until the thread's stack overflows.
        if self.depth > dom::MAX_DEPTH {
            return Err("submenus nested too deeply".into());
        }
        let len = take_len(cx, list, &mut self.budget)?;
        let mut out = Vec::with_capacity(len.min(1 << 10) as usize);
        self.depth += 1;
        for i in 0..len {
            // SAFETY: an element of a live array (owned).
            let v = unsafe { qjs::JS_GetPropertyUint32(cx, list, i) };
            let item = self.item(v);
            free(cx, v);
            match item {
                Ok(Some(item)) => out.push(item),
                Ok(None) => {}
                Err(e) => {
                    self.depth -= 1;
                    return Err(e);
                }
            }
        }
        self.depth -= 1;
        Ok(out)
    }

    /// One item; `None` for items that are nothing (`null`, `false`: a
    /// condition left them out).
    fn item(&mut self, v: JsValue) -> Result<Option<MenuItem>, String> {
        let cx = self.cx;
        if !is_object(v) {
            // SAFETY: `ToBoolean` of a live value.
            return if unsafe { qjs::JS_ToBool(cx, v) } == 0 {
                Ok(None)
            } else {
                Err("a menu item is an object".into())
            };
        }
        if string(cx, v, c"type").as_deref() == Some("separator") {
            return Ok(Some(MenuItem::Separator));
        }
        let label = string(cx, v, c"label");
        let enabled = !flag(cx, v, c"disabled").unwrap_or(false);
        let icon = icon(cx, v)?;
        let symbol = string(cx, v, c"symbol");
        let submenu = get(cx, v, c"submenu");
        if !nullish(submenu) {
            let items = self.items(submenu);
            free(cx, submenu);
            return Ok(Some(MenuItem::Submenu {
                label: label.ok_or("a submenu needs a label")?,
                enabled,
                items: items?,
                icon,
                symbol,
                inline: flag(cx, v, c"inline").unwrap_or(false),
            }));
        }
        let role = match string(cx, v, c"role") {
            Some(name) => {
                Some(menu_role(cx, &name).ok_or_else(|| format!("unknown menu role `{name}`"))?)
            }
            None => None,
        };
        if label.is_none() && role.is_none() {
            return Err("a menu item needs a label or a role".into());
        }
        let shortcut = match string(cx, v, c"shortcut") {
            Some(text) => Some(Shortcut::parse(&text, self.mac).map_err(|e| e.to_string())?),
            None => role.and_then(|r| r.shortcut(self.mac)),
        };
        let when = match string(cx, v, c"when").as_deref() {
            None | Some("always") => When::Always,
            Some("auto") => When::Auto,
            Some("notEditing") => When::NotEditing,
            Some(other) => {
                return Err(format!(
                    "when must be \"always\", \"auto\" or \"notEditing\", not {other:?}"
                ));
            }
        };
        let on_select = get(cx, v, c"onSelect");
        // SAFETY: an inline check.
        let id = if unsafe { qjs::JS_IsFunction(cx, on_select) } {
            let id = next_id(cx);
            self.functions.push((id, on_select));
            id
        } else {
            free(cx, on_select);
            0
        };
        Ok(Some(MenuItem::Action(MenuAction {
            id,
            label: label.unwrap_or_default(),
            shortcut,
            enabled,
            checked: flag(cx, v, c"checked"),
            role,
            when,
            icon,
            symbol,
            destructive: flag(cx, v, c"destructive").unwrap_or(false),
            subtitle: None,
        })))
    }

    fn free(self) {
        for (_, f) in self.functions {
            free(self.cx, f);
        }
    }
}

/// Decodes `list` into items and their functions; throws on a bad menu.
fn decode(cx: *mut JsContext, list: JsValue) -> Result<(Arc<[MenuItem]>, Functions), JsValue> {
    let mut decoder = Decoder {
        cx,
        mac: os(cx) == Os::MacOs,
        functions: Vec::new(),
        depth: 0,
        budget: dom::MAX_ARRAY_ITEMS,
    };
    match decoder.items(list) {
        Ok(items) => Ok((items.into(), std::mem::take(&mut decoder.functions))),
        Err(message) => {
            decoder.free();
            Err(throw(cx, &format!("nsh/desktop: {message}")))
        }
    }
}

/// Keeps `functions` in `slot`, freeing the ones they replace.
fn keep(cx: *mut JsContext, slot: &RefCell<Vec<(u32, JsValue)>>, functions: Vec<(u32, JsValue)>) {
    let old = slot.replace(functions);
    for (_, f) in old {
        free(cx, f);
    }
}

/// Keeps `functions` in `slot`, and the ones they replace in `retired` for
/// clicks already queued against the replaced menu, freeing the generation
/// before.
fn keep_retiring(
    cx: *mut JsContext,
    slot: &RefCell<Vec<(u32, JsValue)>>,
    retired: &RefCell<Vec<(u32, JsValue)>>,
    functions: Vec<(u32, JsValue)>,
) {
    let old = retired.replace(slot.replace(functions));
    for (_, f) in old {
        free(cx, f);
    }
}

/// Keeps one replaced application menu alive for clicks already queued.
fn keep_app(cx: *mut JsContext, functions: Vec<(u32, JsValue)>) {
    let m = menus(cx);
    keep_retiring(cx, &m.app, &m.retired, functions);
}

/// Keeps one replaced tray alive for clicks already queued: an app that
/// sets its tray in an `effect` replaces it while a click on its menu is on
/// its way to the engine (#4667).
fn keep_tray(cx: *mut JsContext, functions: Vec<(u32, JsValue)>, click: u32) {
    let m = menus(cx);
    keep_retiring(cx, &m.tray, &m.tray_retired, functions);
    m.tray_retired_click.set(m.tray_click.replace(click));
}

fn send(cx: *mut JsContext, command: DesktopCommand) -> Result<(), JsValue> {
    send_to(cx, ROOT_ID, command)
}

/// Queues `command` for node `id`.
fn send_to(cx: *mut JsContext, id: NodeId, command: DesktopCommand) -> Result<(), JsValue> {
    dom::push_op(
        cx,
        Op::Command {
            id,
            command: Command::Desktop(Box::new(command)),
        },
    )
}

/// Sets the root's `onMenu` handler, once.
fn listen(cx: *mut JsContext) -> Result<(), JsValue> {
    let m = menus(cx);
    if m.listening.get() {
        return Ok(());
    }
    let on = reactive::new_function(cx, c"onMenu", on_menu, 1);
    let r = dom::set_handler(cx, ROOT_ID, EventKind::Menu, on);
    free(cx, on);
    r?;
    m.listening.set(true);
    Ok(())
}

/// `Menu.setApplicationMenu(items | null)`.
unsafe extern "C" fn set_application_menu(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    if !os(cx).is_desktop() {
        return UNDEFINED;
    }
    let list = arg(argc, argv, 0);
    let result = if nullish(list) {
        keep_app(cx, Vec::new());
        send(cx, DesktopCommand::SetMenu(None))
    } else {
        match decode(cx, list) {
            Ok((items, functions)) => {
                keep_app(cx, functions);
                let items = MenuItem::with_inline_expanded(&items).into();
                listen(cx).and_then(|()| send(cx, DesktopCommand::SetMenu(Some(items))))
            }
            Err(e) => Err(e),
        }
    };
    result.err().unwrap_or(UNDEFINED)
}

/// `Menu.setDockMenu(items | null)`: macOS only, nothing elsewhere.
unsafe extern "C" fn set_dock_menu(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    if os(cx) != Os::MacOs {
        return UNDEFINED;
    }
    let list = arg(argc, argv, 0);
    let result = if nullish(list) {
        let m = menus(cx);
        keep_retiring(cx, &m.dock, &m.dock_retired, Vec::new());
        send(cx, DesktopCommand::SetDockMenu(None))
    } else {
        match decode(cx, list) {
            Ok((items, functions)) => {
                let m = menus(cx);
                keep_retiring(cx, &m.dock, &m.dock_retired, functions);
                let items = MenuItem::with_inline_expanded(&items).into();
                listen(cx).and_then(|()| send(cx, DesktopCommand::SetDockMenu(Some(items))))
            }
            Err(e) => Err(e),
        }
    };
    result.err().unwrap_or(UNDEFINED)
}

/// `Menu.popup(items, at?)`: a promise, which a wrong item rejects.
unsafe extern "C" fn popup(
    cx: *mut JsContext,
    this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    // SAFETY: QuickJS's arguments, passed on.
    crate::web::js::rejecting(cx, unsafe { popup_menu(cx, this, argc, argv) })
}

/// [`popup`]'s work: its promise, or the exception of what it refuses.
unsafe fn popup_menu(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let mut funcs = [UNDEFINED; 2];
    // SAFETY: a new promise and its resolving functions (owned).
    let promise = unsafe { qjs::JS_NewPromiseCapability(cx, funcs.as_mut_ptr()) };
    free(cx, funcs[1]);
    if !os(cx).is_desktop() {
        // Nothing shows: settled at once.
        // SAFETY: an owned resolving function, called then freed.
        unsafe {
            let r = qjs::JS_Call(cx, funcs[0], UNDEFINED, 0, ptr::null_mut());
            qjs::JS_FreeValue(cx, r);
        }
        free(cx, funcs[0]);
        return promise;
    }
    let (items, functions) = match decode(cx, arg(argc, argv, 0)) {
        Ok(decoded) => decoded,
        Err(e) => {
            free(cx, funcs[0]);
            free(cx, promise);
            return e;
        }
    };
    keep(cx, &menus(cx).popup, functions);
    let items = MenuItem::with_inline_expanded(&items).into();
    // One context menu at a time: one shown before is closed by now.
    resolve_closed(cx);
    menus(cx).closed.set(funcs[0]);
    let at = arg(argc, argv, 1);
    let at = if is_object(at) {
        let number = |key: &CStr| {
            let v = get(cx, at, key);
            let mut n = 0f64;
            // SAFETY: `ToNumber` of a live value.
            unsafe { qjs::JS_ToFloat64(cx, &mut n, v) };
            free(cx, v);
            n as f32
        };
        Some(point(Points(number(c"x")), Points(number(c"y"))))
    } else {
        None
    };
    // On Windows a popup belongs to the window the app is working in, not
    // the hidden app host: its HWND owns the menu and its client origin
    // places `at`. macOS and Linux show the app's menus as one app menu, so
    // the app root keeps them there. The app root (the host) also remains
    // the target when no window is focused.
    let target = match os(cx) {
        Os::Windows => crate::window::focused_node(cx).unwrap_or(ROOT_ID),
        _ => ROOT_ID,
    };
    match listen(cx).and_then(|()| send_to(cx, target, DesktopCommand::PopupMenu { items, at })) {
        Ok(()) => promise,
        Err(e) => {
            free(cx, promise);
            e
        }
    }
}

/// The root's `onMenu`: calls the chosen item's function.
unsafe extern "C" fn on_menu(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let e = arg(argc, argv, 0);
    let v = get(cx, e, c"id");
    let mut id = 0f64;
    // SAFETY: `ToNumber` of a live value.
    unsafe { qjs::JS_ToFloat64(cx, &mut id, v) };
    free(cx, v);
    let id = id as u32;
    // The platform's answer to a global shortcut's registration.
    if let Some(registered) = flag(cx, e, c"registered") {
        let m = menus(cx);
        let resolve = m
            .globals
            .borrow_mut()
            .iter_mut()
            .find(|g| g.id == id)
            .map(|g| std::mem::replace(&mut g.resolve, UNDEFINED));
        if !registered {
            m.globals.borrow_mut().retain(|g| {
                if g.id == id {
                    free(cx, g.on_press);
                }
                g.id != id
            });
        }
        if let Some(resolve) = resolve {
            settle(cx, resolve, registered);
        }
        return UNDEFINED;
    }
    // A context menu closed (after its chosen item was reported).
    if flag(cx, e, c"closed") == Some(true) {
        resolve_closed(cx);
        return UNDEFINED;
    }
    let m = menus(cx);
    let f = [
        &m.app,
        &m.retired,
        &m.popup,
        &m.dock,
        &m.dock_retired,
        &m.tray,
        &m.tray_retired,
    ]
    .into_iter()
    .find_map(|slot| {
        slot.borrow()
            .iter()
            .find(|(i, _)| *i == id)
            // SAFETY: a dup for the call.
            .map(|&(_, f)| unsafe { qjs::JS_DupValue(cx, f) })
    })
    .or_else(|| {
        m.header
            .borrow()
            .values()
            .flatten()
            .filter(|b| b.live())
            .find_map(|binding| {
                binding
                    .functions
                    .iter()
                    .find(|(i, _)| *i == id)
                    .map(|&(_, f)| {
                        // SAFETY: a dup for the call.
                        unsafe { qjs::JS_DupValue(cx, f) }
                    })
            })
    })
    .or_else(|| {
        m.globals
            .borrow()
            .iter()
            .find(|g| g.id == id)
            // SAFETY: a dup for the call.
            .map(|g| unsafe { qjs::JS_DupValue(cx, g.on_press) })
    });
    let Some(f) = f else { return UNDEFINED };
    // The tray's click gets `{ bounds }`: the icon's frame, `null` where
    // the platform does not report one.
    let clicked = id == m.tray_click.get() || id == m.tray_retired_click.get();
    let mut event = (id != 0 && clicked).then(|| tray_click_event(cx, e));
    let (argc, argv) = match &mut event {
        Some(event) => (1, event as *mut JsValue),
        None => (0, ptr::null_mut()),
    };
    // SAFETY: a call of an owned function, freed after it, with its owned
    // argument.
    unsafe {
        let r = qjs::JS_Call(cx, f, UNDEFINED, argc, argv);
        qjs::JS_FreeValue(cx, f);
        if let Some(event) = event {
            qjs::JS_FreeValue(cx, event);
        }
        if qjs::JS_IsException(r) {
            return r;
        }
        qjs::JS_FreeValue(cx, r);
    }
    UNDEFINED
}

/// The tray click's event (owned): `{ bounds }`, from the platform's report
/// `e`.
fn tray_click_event(cx: *mut JsContext, e: JsValue) -> JsValue {
    let bounds = get(cx, e, c"bounds");
    let bounds = if nullish(bounds) {
        free(cx, bounds);
        qjs::JS_NULL
    } else {
        bounds
    };
    // SAFETY: a new object taking the owned value.
    unsafe {
        let o = qjs::JS_NewObject(cx);
        qjs::JS_SetPropertyStr(cx, o, c"bounds".as_ptr(), bounds);
        o
    }
}

/// The next id of a menu item, a tray's click or a global shortcut.
fn next_id(cx: *mut JsContext) -> u32 {
    let m = menus(cx);
    let id = m.next.get() + 1;
    m.next.set(id);
    id
}

/// Decodes `ios.headerLeftItems` / `ios.headerRightItems` (`prop`,
/// `side`) for screen `screen`: assigns menu / press ids, keeps their
/// functions by screen id and side, and returns the platform items (or an
/// error to throw).
pub(crate) fn decode_header_items(
    cx: *mut JsContext,
    screen: u32,
    side: Handlers,
    prop: &str,
    list: JsValue,
) -> Result<Vec<HeaderItem>, JsValue> {
    listen(cx)?;
    if nullish(list) {
        keep_header(cx, screen, side, Vec::new());
        return Ok(Vec::new());
    }
    // SAFETY: an inline tag check.
    if !unsafe { qjs::JS_IsArray(list) } {
        return Err(throw(cx, &format!("nsh: ios.{prop} is an array of items")));
    }
    let len = dom::checked_len(cx, list).ok_or(qjs::JS_EXCEPTION)?;
    // Not sized by `len`: the app sets an array's length, holes and all.
    let mut items = Vec::new();
    let mut bindings: Vec<HeaderBinding> = Vec::new();
    for i in 0..len {
        // SAFETY: an element of a live array (owned).
        let v = unsafe { qjs::JS_GetPropertyUint32(cx, list, i) };
        // SAFETY: an inline tag check.
        if unsafe { qjs::JS_IsException(v) } {
            for (_, f) in bindings.into_iter().flat_map(|b| b.functions) {
                free(cx, f);
            }
            return Err(v);
        }
        let mut functions = Vec::new();
        let item = decode_header_item(cx, v, &mut functions);
        free(cx, v);
        match item {
            Ok(Some(mut item)) => {
                if !functions.is_empty() {
                    item.menu_lifetime = item.menu.as_ref().map(|_| menu_lifetime(cx, screen));
                    bindings.push(HeaderBinding {
                        lifetime: item.menu_lifetime.as_ref().map(Arc::downgrade),
                        functions,
                    });
                }
                items.push(item);
            }
            Ok(None) => {}
            Err(message) => {
                for (_, f) in functions
                    .into_iter()
                    .chain(bindings.into_iter().flat_map(|b| b.functions))
                {
                    free(cx, f);
                }
                return Err(throw(cx, &format!("nsh: ios.{prop}: {message}")));
            }
        }
    }
    keep_header(cx, screen, side, bindings);
    Ok(items)
}

pub(crate) fn release_menus(cx: *mut JsContext, id: NodeId) {
    for side in [Handlers::HeaderLeft, Handlers::HeaderRight] {
        let dead: Vec<_> = {
            let mut header = menus(cx).header.borrow_mut();
            let Some(bindings) = header.get_mut(&(id, side)) else {
                continue;
            };
            bindings.extract_if(.., |b| !b.live()).collect()
        };
        // Freeing a function can re-enter the registry through a node finalizer.
        for (_, f) in dead.into_iter().flat_map(|b| b.functions) {
            free(cx, f);
        }
    }
}

pub(crate) fn clear_screen(cx: *mut JsContext, id: NodeId) {
    clear_header(cx, id, Handlers::HeaderLeft);
    clear_header(cx, id, Handlers::HeaderRight);
}

pub(crate) fn clear_header(cx: *mut JsContext, id: u32, side: Handlers) {
    let removed = menus(cx).header.borrow_mut().remove(&(id, side));
    if let Some(old) = removed {
        for (_, f) in old.into_iter().flat_map(|b| b.functions) {
            free(cx, f);
        }
    }
}

/// The functions kept until [`clear_header_rt`] are edges from the node,
/// not independent roots, even when several bindings share a function.
pub(crate) fn mark_header_rt(rt: *mut qjs::JSRuntime, id: u32, mark: qjs::JS_MarkFunc) {
    let Some(state) = crate::state::of_runtime(rt) else {
        return;
    };
    // SAFETY: the state's menus, while the runtime lives.
    let header = unsafe { &(*state).menus }.header.borrow();
    for side in Handlers::ALL {
        let Some(bindings) = header.get(&(id, side)) else {
            continue;
        };
        for &(_, f) in bindings.iter().flat_map(|b| &b.functions) {
            // SAFETY: each binding owns a reference in this runtime.
            unsafe { qjs::JS_MarkValue(rt, f, mark) };
        }
    }
}

/// As [`clear_header`] for every side of node `id`, from a finalizer (no
/// live context).
pub(crate) fn clear_header_rt(rt: *mut qjs::JSRuntime, id: u32) {
    let Some(state) = crate::state::of_runtime(rt) else {
        return;
    };
    // SAFETY: the state's menus, while the runtime lives.
    let menus = unsafe { &(*state).menus };
    for side in Handlers::ALL {
        let Some(old) = menus.header.borrow_mut().remove(&(id, side)) else {
            continue;
        };
        for (_, f) in old.into_iter().flat_map(|b| b.functions) {
            // SAFETY: owned values; no JS runs from a finalizer.
            unsafe { qjs::JS_FreeValueRT(rt, f) };
        }
    }
}

fn keep_header(cx: *mut JsContext, id: u32, side: Handlers, mut bindings: Vec<HeaderBinding>) {
    // UIKit can still present any earlier menu. Press targets, in contrast,
    // are rebound in place. Release JS values only on the VM thread.
    let header = &menus(cx).header;
    let old = header.borrow_mut().remove(&(id, side)).unwrap_or_default();
    for binding in old {
        if binding.lifetime.is_some() && binding.live() {
            bindings.push(binding);
        } else {
            for (_, f) in binding.functions {
                free(cx, f);
            }
        }
    }
    header.borrow_mut().insert((id, side), bindings);
}

fn decode_header_item(
    cx: *mut JsContext,
    v: JsValue,
    functions: &mut Functions,
) -> Result<Option<HeaderItem>, String> {
    if !is_object(v) {
        // SAFETY: `ToBoolean` of a live value.
        return if unsafe { qjs::JS_ToBool(cx, v) } == 0 {
            Ok(None)
        } else {
            Err("a header item is an object".into())
        };
    }
    let system = string(cx, v, c"systemItem")
        .map(|name| header_system_item(&name).ok_or_else(|| format!("unknown systemItem `{name}`")))
        .transpose()?;
    let symbol = string(cx, v, c"symbol").map(Into::into);
    let label_field = string(cx, v, c"label").map(Into::into);
    let title = string(cx, v, c"title").map(Into::into);
    let content = match (system, symbol, label_field.clone(), title) {
        (Some(item), None, _, None) => HeaderItemContent::SystemItem(item),
        (None, Some(name), _, None) => HeaderItemContent::Symbol(name),
        (None, Some(symbol), _, Some(title)) => HeaderItemContent::SymbolTitle { symbol, title },
        (None, None, Some(text), None) => HeaderItemContent::Label(text),
        (_, None, _, Some(_)) => return Err("a header item's title needs a symbol".into()),
        _ => {
            return Err("a header item needs exactly one of systemItem, symbol, or label".into());
        }
    };
    let label = match &content {
        HeaderItemContent::Label(_) => None,
        _ => label_field,
    };
    let badge = header_badge(cx, v)?;
    let menu_val = get(cx, v, c"menu");
    let menu = if nullish(menu_val) {
        free(cx, menu_val);
        None
    } else {
        let mut decoder = Decoder {
            cx,
            mac: os(cx) == Os::MacOs,
            functions: Vec::new(),
            depth: 0,
            budget: dom::MAX_ARRAY_ITEMS,
        };
        let items = decoder.items(menu_val);
        free(cx, menu_val);
        match items {
            Ok(items) => {
                functions.extend(std::mem::take(&mut decoder.functions));
                Some(items)
            }
            Err(message) => {
                decoder.free();
                return Err(message);
            }
        }
    };
    let on_press = get(cx, v, c"onPress");
    // SAFETY: an inline check.
    let press_id = if menu.is_none() && unsafe { qjs::JS_IsFunction(cx, on_press) } {
        let id = next_id(cx);
        functions.push((id, on_press));
        id
    } else {
        free(cx, on_press);
        0
    };
    let mut item = HeaderItem::from_parts(
        string(cx, v, c"key").map(Into::into),
        content,
        label,
        flag(cx, v, c"disabled").unwrap_or(false),
        press_id,
        menu,
    )
    .with_shares_background(flag(cx, v, c"sharesBackground").unwrap_or(true))
    .with_badge(badge);
    item.transition_id = string(cx, v, c"transitionId").map(Into::into);
    Ok(Some(item))
}

/// Item `v`'s `badge`: a text (`""`: a dot), `null` / `undefined` none;
/// anything else throws.
fn header_badge(cx: *mut JsContext, v: JsValue) -> Result<Option<Arc<str>>, String> {
    let badge = get(cx, v, c"badge");
    if nullish(badge) {
        return Ok(None);
    }
    // SAFETY: an inline tag check of a live value.
    let text = if unsafe { qjs::JS_IsString(badge) } {
        dom::string_arg(cx, badge)
    } else {
        None
    };
    free(cx, badge);
    match text {
        Some(text) => Ok(Some(text.into())),
        None => Err("a header item's badge is a string (`\"\"`: a dot)".into()),
    }
}

fn header_system_item(name: &str) -> Option<HeaderSystemItem> {
    Some(match name {
        "add" => HeaderSystemItem::Add,
        "done" => HeaderSystemItem::Done,
        "close" => HeaderSystemItem::Close,
        "edit" => HeaderSystemItem::Edit,
        "compose" => HeaderSystemItem::Compose,
        "search" => HeaderSystemItem::Search,
        "share" => HeaderSystemItem::Share,
        "trash" => HeaderSystemItem::Trash,
        "save" => HeaderSystemItem::Save,
        "cancel" => HeaderSystemItem::Cancel,
        _ => return None,
    })
}

/// Sets `ios.headerLeftItems` (`leading`) or `ios.headerRightItems` on
/// screen `id` from JS value `value`.
pub(crate) fn set_header_items(
    cx: *mut JsContext,
    id: u32,
    leading: bool,
    value: JsValue,
) -> Result<(), JsValue> {
    let prop = if leading {
        let items = decode_header_items(cx, id, Handlers::HeaderLeft, "headerLeftItems", value)?;
        ScreenProp::HeaderLeftItems(items)
    } else {
        let items = decode_header_items(cx, id, Handlers::HeaderRight, "headerRightItems", value)?;
        ScreenProp::HeaderRightItems(items)
    };
    dom::push_op(
        cx,
        Op::SetProp {
            id,
            prop: Prop::Screen(prop),
        },
    )
}

/// Sets `contextMenu` on view `id` from JS value `value`: nullish unsets it
/// (the platform's own selection menu), and an array assigns the items' ids
/// and keeps their `onSelect` functions by the view's id (in the slot header
/// items use), freed when the prop changes or the view goes. An empty array
/// replaces the menu with none.
pub(crate) fn set_context_menu(cx: *mut JsContext, id: u32, value: JsValue) -> Result<(), JsValue> {
    listen(cx)?;
    let prop = if nullish(value) {
        clear_header(cx, id, Handlers::ContextMenu);
        Prop::ContextMenu(None)
    } else {
        let mut decoder = Decoder {
            cx,
            mac: os(cx) == Os::MacOs,
            functions: Vec::new(),
            depth: 0,
            budget: dom::MAX_ARRAY_ITEMS,
        };
        match decoder.items(value) {
            Ok(items) => {
                keep_header(
                    cx,
                    id,
                    Handlers::ContextMenu,
                    vec![HeaderBinding {
                        lifetime: None,
                        functions: std::mem::take(&mut decoder.functions),
                    }],
                );
                Prop::ContextMenu(Some(items))
            }
            Err(message) => {
                decoder.free();
                return Err(throw(cx, &format!("nsh: contextMenu: {message}")));
            }
        }
    };
    dom::push_op(cx, Op::SetProp { id, prop })
}

/// `Tray.set(options | null)`.
unsafe extern "C" fn set_tray(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    if !os(cx).is_desktop() {
        return UNDEFINED;
    }
    let options = arg(argc, argv, 0);
    if nullish(options) {
        keep_tray(cx, Vec::new(), 0);
        return send(cx, DesktopCommand::SetTray(None))
            .err()
            .unwrap_or(UNDEFINED);
    }
    if !is_object(options) {
        return throw(cx, "nsh/desktop: Tray.set takes an object or null");
    }
    let icon = match icon(cx, options) {
        Ok(icon) => icon,
        Err(_) => {
            return throw(
                cx,
                "nsh/desktop: the tray's `icon` is a URL or an imported image",
            );
        }
    };
    // Before the menu and the click: a bad title must leave the tray shown,
    // and its functions, as they are.
    let title = match tray_title(cx, options) {
        Ok(title) => title,
        Err(message) => return throw(cx, &message),
    };
    let title_placement = match string(cx, options, c"titlePlacement").as_deref() {
        None | Some("right") => TrayTitlePlacement::Right,
        Some("left") => TrayTitlePlacement::Left,
        Some(_) => {
            return throw(
                cx,
                "nsh/desktop: the tray's `titlePlacement` is \"right\" or \"left\"",
            );
        }
    };
    let menu = get(cx, options, c"menu");
    let (items, mut functions) = if nullish(menu) {
        free(cx, menu);
        (Arc::from([]), Vec::new())
    } else {
        let decoded = decode(cx, menu);
        free(cx, menu);
        match decoded {
            Ok(decoded) => decoded,
            Err(e) => return e,
        }
    };
    let mut handler = |key| {
        let callback = get(cx, options, key);
        // SAFETY: an inline check.
        if unsafe { qjs::JS_IsFunction(cx, callback) } {
            let id = next_id(cx);
            functions.push((id, callback));
            id
        } else {
            free(cx, callback);
            0
        }
    };
    let click = handler(c"onClick");
    let menu_open = handler(c"onMenuOpen");
    keep_tray(cx, functions, click);
    let mut tray = Tray::default();
    tray.icon = icon;
    tray.tooltip = string(cx, options, c"tooltip").unwrap_or_default();
    tray.title = title;
    tray.title_placement = title_placement;
    tray.menu = MenuItem::with_inline_expanded(&items).into();
    tray.click = click;
    tray.menu_open = menu_open;
    listen(cx)
        .and_then(|()| send(cx, DesktopCommand::SetTray(Some(tray))))
        .err()
        .unwrap_or(UNDEFINED)
}

/// The tray's `title`: an array of `{ text, color? }`, `text` a string and
/// `color` a CSS color.
fn tray_title(cx: *mut JsContext, options: JsValue) -> Result<Vec<TrayTitleRun>, String> {
    let list = get(cx, options, c"title");
    let runs = tray_title_runs(cx, list);
    free(cx, list);
    runs
}

fn tray_title_runs(cx: *mut JsContext, list: JsValue) -> Result<Vec<TrayTitleRun>, String> {
    const SHAPE: &str =
        "nsh/desktop: the tray's `title` is an array of `{ text, color? }`, `text` a string";
    if nullish(list) {
        return Ok(Vec::new());
    }
    // SAFETY: an inline tag check.
    if !unsafe { qjs::JS_IsArray(list) } {
        return Err(SHAPE.into());
    }
    let len = take_len(cx, list, &mut { dom::MAX_ARRAY_ITEMS })?;
    // Not sized by `len`: the app sets an array's length, holes and all; the
    // first hole ends the decoding with an error.
    let mut runs = Vec::new();
    for i in 0..len {
        // SAFETY: an element of a live array (owned).
        let v = unsafe { qjs::JS_GetPropertyUint32(cx, list, i) };
        let fields = is_object(v).then(|| (text_string(cx, v), string(cx, v, c"color")));
        free(cx, v);
        let Some((Some(text), color)) = fields else {
            return Err(SHAPE.into());
        };
        let mut run = TrayTitleRun::default();
        run.text = text;
        run.color = match color {
            None => None,
            Some(color) => Some(color.parse().map_err(|_| {
                format!("nsh/desktop: the tray's title color `{color}` is not a CSS color")
            })?),
        };
        runs.push(run);
    }
    Ok(runs)
}

/// Property `text` when it is a string (no other value is converted).
fn text_string(cx: *mut JsContext, object: JsValue) -> Option<String> {
    let v = get(cx, object, c"text");
    // SAFETY: an inline tag check.
    let s = if unsafe { qjs::JS_IsString(v) } {
        dom::string_arg(cx, v)
    } else {
        None
    };
    free(cx, v);
    s
}

/// `Tray`: an object of its functions.
fn tray(cx: *mut JsContext) -> JsValue {
    // SAFETY: a new object taking the function.
    unsafe {
        let o = qjs::JS_NewObject(cx);
        let set = reactive::new_function(cx, c"set", set_tray, 1);
        qjs::JS_SetPropertyStr(cx, o, c"set".as_ptr(), set);
        o
    }
}

/// The keystroke of argument `i`, or the exception of a wrong one.
fn global_shortcut_arg(
    cx: *mut JsContext,
    argc: c_int,
    argv: *mut JsValue,
    name: &str,
) -> Result<Shortcut, JsValue> {
    let v = arg(argc, argv, 0);
    let text = (!nullish(v)).then(|| dom::string_arg(cx, v)).flatten();
    let Some(text) = text else {
        return Err(throw(
            cx,
            &format!(
                "nsh/desktop: GlobalShortcut.{name} takes a keystroke such as \"mod+shift+k\""
            ),
        ));
    };
    Shortcut::parse(&text, os(cx) == Os::MacOs)
        .map_err(|e| throw(cx, &format!("nsh/desktop: GlobalShortcut.{name}: {e}")))
}

/// Gives back the global shortcuts `remove` picks.
fn unregister_where(cx: *mut JsContext, remove: impl Fn(&Global) -> bool) -> Result<(), JsValue> {
    let removed: Vec<Global> = {
        let mut globals = menus(cx).globals.borrow_mut();
        let (removed, kept) = std::mem::take(&mut *globals).into_iter().partition(&remove);
        *globals = kept;
        removed
    };
    let mut result = Ok(());
    for g in removed {
        result = result.and(send(cx, DesktopCommand::UnregisterGlobalShortcut(g.id)));
        g.free(cx);
    }
    result
}

/// `GlobalShortcut.register(shortcut, onPress)`: a promise of whether the
/// system took it.
unsafe extern "C" fn register_global(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let shortcut = match global_shortcut_arg(cx, argc, argv, "register") {
        Ok(s) => s,
        Err(e) => return e,
    };
    let on_press = arg(argc, argv, 1);
    // SAFETY: an inline check.
    if !unsafe { qjs::JS_IsFunction(cx, on_press) } {
        return throw(
            cx,
            "nsh/desktop: GlobalShortcut.register takes a function to call at each press",
        );
    }
    let mut funcs = [UNDEFINED; 2];
    // SAFETY: a new promise and its resolving functions (owned).
    let promise = unsafe { qjs::JS_NewPromiseCapability(cx, funcs.as_mut_ptr()) };
    free(cx, funcs[1]);
    if !os(cx).is_desktop() {
        settle(cx, funcs[0], false);
        return promise;
    }
    // Registering a keystroke again replaces its function.
    if let Err(e) = unregister_where(cx, |g| g.shortcut == shortcut) {
        settle(cx, funcs[0], false);
        free(cx, promise);
        return e;
    }
    let id = next_id(cx);
    menus(cx).globals.borrow_mut().push(Global {
        id,
        shortcut,
        // SAFETY: a dup kept with the shortcut.
        on_press: unsafe { qjs::JS_DupValue(cx, on_press) },
        resolve: funcs[0],
    });
    match listen(cx)
        .and_then(|()| send(cx, DesktopCommand::RegisterGlobalShortcut { id, shortcut }))
    {
        Ok(()) => promise,
        Err(e) => {
            let _ = unregister_where(cx, |g| g.id == id);
            free(cx, promise);
            e
        }
    }
}

/// `GlobalShortcut.unregister(shortcut)`.
unsafe extern "C" fn unregister_global(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let shortcut = match global_shortcut_arg(cx, argc, argv, "unregister") {
        Ok(s) => s,
        Err(e) => return e,
    };
    unregister_where(cx, |g| g.shortcut == shortcut)
        .err()
        .unwrap_or(UNDEFINED)
}

/// `GlobalShortcut.unregisterAll()`.
unsafe extern "C" fn unregister_all_globals(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
) -> JsValue {
    unregister_where(cx, |_| true).err().unwrap_or(UNDEFINED)
}

/// `GlobalShortcut`: an object of its functions.
fn global_shortcut(cx: *mut JsContext) -> JsValue {
    // SAFETY: a new object taking the functions.
    unsafe {
        let o = qjs::JS_NewObject(cx);
        let f = reactive::new_function(cx, c"register", register_global, 2);
        qjs::JS_SetPropertyStr(cx, o, c"register".as_ptr(), f);
        let f = reactive::new_function(cx, c"unregister", unregister_global, 1);
        qjs::JS_SetPropertyStr(cx, o, c"unregister".as_ptr(), f);
        let f = reactive::new_function(cx, c"unregisterAll", unregister_all_globals, 0);
        qjs::JS_SetPropertyStr(cx, o, c"unregisterAll".as_ptr(), f);
        o
    }
}

/// `Menu`: an object of its functions.
fn menu(cx: *mut JsContext) -> JsValue {
    // SAFETY: a new object taking the functions.
    unsafe {
        let o = qjs::JS_NewObject(cx);
        let set = reactive::new_function(cx, c"setApplicationMenu", set_application_menu, 1);
        qjs::JS_SetPropertyStr(cx, o, c"setApplicationMenu".as_ptr(), set);
        let dock = reactive::new_function(cx, c"setDockMenu", set_dock_menu, 1);
        qjs::JS_SetPropertyStr(cx, o, c"setDockMenu".as_ptr(), dock);
        let pop = reactive::new_function(cx, c"popup", popup, 2);
        qjs::JS_SetPropertyStr(cx, o, c"popup".as_ptr(), pop);
        let f = reactive::new_function(cx, c"perform", perform, 1);
        qjs::JS_SetPropertyStr(cx, o, c"perform".as_ptr(), f);
        let bar = reactive::new_function(cx, c"setMenuBar", set_menu_bar, 1);
        qjs::JS_SetPropertyStr(cx, o, c"setMenuBar".as_ptr(), bar);
        o
    }
}

/// `Menu.perform(role)`: performs a menu role as the application menu's
/// item of that role does.
unsafe extern "C" fn perform(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let name = crate::dom::string_arg(cx, arg(argc, argv, 0));
    let Some(role) = name
        .as_deref()
        .and_then(nsh_core::desktop::MenuRole::from_name)
    else {
        return throw(
            cx,
            "Menu.perform: expected a menu role (\"copy\", \"paste\", …)",
        );
    };
    if !os(cx).is_desktop() {
        return UNDEFINED;
    }
    send(cx, DesktopCommand::PerformMenuRole(role))
        .err()
        .unwrap_or(UNDEFINED)
}

/// `Menu.setMenuBar(mode)`: when the window's menu bar shows, where the
/// app's window draws one.
unsafe extern "C" fn set_menu_bar(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let mode = crate::dom::string_arg(cx, arg(argc, argv, 0));
    let host = crate::classes::host_outside_calls(cx);
    let mode = mode.and_then(|m| {
        let value = nsh_core::element::JsHost::new_string(&host, &m).ok()?;
        let value = nsh_core::element::JsOwned::new(&host, value);
        <MenuBarMode as nsh_core::element::JsValue>::from_js(value.get()).ok()
    });
    host.clear_pending();
    let Some(mode) = mode else {
        return throw(cx, "Menu.setMenuBar: the mode is \"shown\" or \"autoHide\"");
    };
    match send(cx, DesktopCommand::SetMenuBar(mode)) {
        Ok(()) => UNDEFINED,
        Err(e) => e,
    }
}

/// The hand-written exports of `nsh/desktop` (with the registry's
/// `Application`).
pub(crate) const EXPORTS: &[Item] = &[
    (
        "isAvailable",
        Export::Value(|cx| {
            if crate::window::windows_supported(cx) {
                qjs::JS_TRUE
            } else {
                qjs::JS_FALSE
            }
        }),
        Ts::value(
            "True where this module's window and menu APIs work: macOS, Windows and\nLinux, but not a terminal app (which has one surface and no windows).\n`platform.desktop` (desktop behavior) also holds in browsers in the desktop\nidiom, where the browser keeps its own window and menus.",
            "boolean",
        ),
    ),
    (
        "displays",
        Export::Value(crate::env::displays),
        Ts::value(
            "The displays (reactive): their bounds and the parts of them windows\nuse, in points, in screen coordinates. Plugging in a display, unplugging\none or arranging them again changes them. Empty off desktops.",
            "Accessor<Display[]>",
        ),
    ),
    (
        "Window",
        Export::Value(crate::window::window_export),
        Ts::value(
            "A window of the app's own (desktops), rendered from the app's one engine:\nit shares the app's signals, context and theme. Open while `open` is not\nfalse and the user has not closed it (`onOpenChange` tells the app); it\ncloses when it unmounts. `Window.open` is the same imperatively;\n`Window.get` finds an open window by id. Off the desktops there are no\nwindows: `<Window>` renders its content, while open, as part of the app's\none surface, and `Window.open` throws `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`.",
            "WindowComponent",
        ),
    ),
    (
        "currentWindow",
        Export::Function(crate::window::current_window, 0),
        Ts::function(
            "The window the calling component renders in: the nearest `<Window>` (or\n`Window.open`'s) around it. Call it while rendering and keep the\n`WindowRef`: outside a component (an event handler, a timer, after an\n`await`) it throws a `TypeError`. In the app root it is the main window's\nref: the implicit first window `mount` gives a plain root, which it does\nnot open when the root declares `<Window>` scenes; off the desktops it is\nthe app's one surface.",
            &["(): WindowRef"],
        ),
    ),
    (
        "windows",
        Export::Function(crate::window::all_windows, 0),
        Ts::function(
            "The app's open windows (reactive), in the order they opened; off the\ndesktops it is the app's one surface.",
            &["(): WindowRef[]"],
        ),
    ),
    (
        "focusedWindow",
        Export::Function(crate::window::focused_window, 0),
        Ts::function(
            "The window with the keyboard focus, or `null` while another app has it\n(reactive).",
            &["(): WindowRef | null"],
        ),
    ),
    (
        "windowState",
        Export::Function(crate::window::window_state, 0),
        Ts::function(
            "The current window's state (reactive): `currentWindow().state()` while\nrendering, or the open `\"main\"` window's outside a render (event\nhandlers, timers, async callbacks, for compatibility). Returns `null`\noff desktops, before the window shows, or when no matching window is\nopen. In multi-window apps, capture `currentWindow()` while rendering\nand call `win.state()`.",
            &["(): WindowState | null"],
        ),
    ),
    (
        "titleBar",
        Export::Function(crate::window::title_bar, 0),
        Ts::function(
            "The current window's hidden title bar area, in points (reactive):\n`currentWindow().titleBar()` while rendering, or the open `\"main\"`\nwindow's outside a render (event handlers, timers, async callbacks, for\ncompatibility). All 0 while the system shows its title bar, off\ndesktops, or when no matching window is open. In multi-window apps,\ncapture `currentWindow()` while rendering and call `win.titleBar()`.",
            &["(): TitleBarArea"],
        ),
    ),
    (
        "Menu",
        Export::Value(menu),
        Ts::value(
            "The application menu and context menus (desktops; nothing happens\nelsewhere).",
            "MenuModule",
        ),
    ),
    (
        "Tray",
        Export::Value(tray),
        Ts::value(
            "The app's icon in the system tray (desktops; nothing happens elsewhere).",
            "TrayModule",
        ),
    ),
    (
        "GlobalShortcut",
        Export::Value(global_shortcut),
        Ts::value(
            "Keystrokes the app hears whichever app has the keyboard (desktops;\n`register` resolves `false` elsewhere).",
            "GlobalShortcutModule",
        ),
    ),
];

/// `nsh/desktop`'s types (with the registry's).
pub(crate) const TYPES: &str = r#"/** `<Window>`'s props: the window's options and attributes, whether it is
 * open, its content and its events. */
export interface WindowProps extends WindowOptions {
  /** Whether it is open (controlled). Without it, open from the start
   * unless `defaultOpen` is false. */
  open?: boolean;
  /** Whether it is open at first while `open` is not given (default true). */
  defaultOpen?: boolean;
  /** It closed while `open` held: the user's close press (with
   * `closeOnPress`), Escape (`closeOnEscape`), losing the focus
   * (`closeOnBlur`), its parent closing, or the app's `WindowRef.close()`
   * (`"close"`), so a controlled `open` follows. */
  onOpenChange?: (event: { open: boolean; reason: WindowCloseCause }) => void;
  /** The user asked to close it, whether or not `closeOnPress` lets it close. */
  onClosePress?: (event: { reason: CloseReason }) => void;
  /** It gained or lost the keyboard focus. */
  onFocusChange?: (event: { focused: boolean }) => void;
  /** Its mode changed, or it was minimized or restored. */
  onModeChange?: (event: { mode: WindowMode; minimized: boolean }) => void;
  /** It moved or was resized (once the move or resize settles). */
  onBoundsChange?: (event: { bounds: Bounds }) => void;
  /** It moved to another display. */
  onDisplayChange?: (event: { display: Display }) => void;
  /** What it shows; on the desktops `currentWindow()` in it is this window. */
  children?: JSX.Element;
  /** Takes the window's `WindowRef` once it opens (a variable, a signal or a
   * function); each opening gives a new one. */
  ref?: WindowRef | ((node: WindowRef) => void);
}

/** `Window`: the component, and opening and finding windows imperatively. */
export interface WindowComponent {
  (props: WindowProps): JSX.Element;
  /** Renders `component` in a window of its own and returns it, or focuses
   * and returns the open window of the same `id`. Throws `ERR_ACCESS_DENIED`
   * (`permission: "windows"`) when the app's capabilities do not grant
   * the window, and `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` off the
   * desktops. */
  open(component: () => JSX.Element, options: WindowOptions): WindowRef;
  /** The open window with `id`, or `null` (reactive). */
  get(id: string): WindowRef | null;
}

/** A window of the app's own. Requests return nothing: the platform may
 * decline or adjust them, and `state()` reports what happened. A closed
 * window's requests do nothing. */
export interface WindowRef {
  /** The app's id for it. */
  readonly id: string;
  /** Its id is `"main"` (a conventional first-window id; there is no
   * privileged window). */
  readonly main: boolean;
  /** The window that owns it, or `null`. */
  readonly parent: WindowRef | null;
  /** What the platform reports of it (reactive); `null` off desktops,
   * before it shows and once it closed. */
  state(): WindowState | null;
  /** Its hidden title bar's area, in points (reactive). */
  titleBar(): TitleBarArea;
  /** Changes the attributes `attributes` sets; the others keep their
   * values. An attribute the app's capabilities do not grant is left as it
   * is, with a warning. */
  set(attributes: Partial<WindowAttributes>): void;
  /** Shows it, restoring it when minimized. */
  show(): void;
  /** Hides it. */
  hide(): void;
  /** Shows it, brings it to the front of its level and focuses it. */
  focus(): void;
  /** Closes it, whatever `closeOnPress` says. */
  close(): void;
  /** Minimizes it. */
  minimize(): void;
  /** Brings it back from being minimized, in the mode it had. */
  restore(): void;
  /** Puts it in `mode`; doing it again changes nothing. */
  setMode(mode: WindowMode): void;
  /** Moves and sizes it, in points, in screen coordinates; fields left out
   * keep their values. */
  setBounds(bounds: { origin?: Partial<Point>; size?: Partial<Size>; animated?: boolean }): void;
  /** Restores a placement saved from `state().placement`, fitted on the
   * displays there are now. */
  setPlacement(placement: WindowPlacement): void;
  /** Centers it on `display` (its own without it). */
  center(options?: { display?: DisplayId }): void;
  /** Asks for the user's attention (the Dock's icon bounces, the taskbar
   * button flashes); `critical` until the user activates the app. */
  requestAttention(options?: { critical?: boolean }): void;
  /** Listens to it; returns a function that stops. A listener registered
   * while a component renders goes with the component. */
  on(event: "closePress", listener: (event: { reason: CloseReason }) => void): () => void;
  on(event: "close", listener: () => void): () => void;
  on(event: "focusChange", listener: (event: { focused: boolean }) => void): () => void;
  on(event: "modeChange", listener: (event: { mode: WindowMode; minimized: boolean }) => void): () => void;
  on(event: "boundsChange", listener: (event: { bounds: Bounds }) => void): () => void;
  on(event: "displayChange", listener: (event: { display: Display }) => void): () => void;
}

/** What the platform reports of a window. Bounds use screen points, from
 * the primary display's top left corner, except nativeContentBounds.
 * Screen coordinates grow downwards along y. */
export interface WindowState {
  /** Its mode (minimized apart). */
  mode: WindowMode;
  /** It is minimized (in the Dock, the taskbar). */
  minimized: boolean;
  /** It is on the screen (not hidden, not minimized). */
  visible: boolean;
  /** It has the keyboard focus. */
  focused: boolean;
  /** Its outer frame now, window decorations included. */
  bounds: Bounds;
  /** Its content area now. */
  contentBounds: Bounds;
  /** Content in OS desktop units (macOS points, Windows/X11 pixels).
   * Null when the platform cannot report a global native position. */
  nativeContentBounds: { x: number; y: number; width: number; height: number } | null;
  /** Its mode and windowed bounds: what to save, and give to
   * `setPlacement`, to open it the same way next time. */
  placement: WindowPlacement;
  /** The display it is on (the one with most of it). */
  display: Display | null;
  /** Device pixels per point. */
  scaleFactor: number;
}

/** A hidden title bar's area, in points. */
export interface TitleBarArea {
  /** Its height. */
  height: number;
  /** The width the window controls take at its left end (macOS). */
  left: number;
  /** The width the window controls take at its right end (Windows, GTK). */
  right: number;
}

/** A standard menu item: the platform carries it out, and labels it when the
 * item has no label (macOS adds the app's name to `about`, `hide` and
 * `quit`). The editing roles act on the focused text field and keep its own
 * shortcuts. `about`, `hide`, `hideOthers` and `showAll` are macOS's: left
 * out elsewhere. */
export type MenuRole =
  | "about"
  | "hide"
  | "hideOthers"
  | "showAll"
  | "quit"
  | "undo"
  | "redo"
  | "cut"
  | "copy"
  | "paste"
  | "selectAll"
  | "minimize"
  | "zoom"
  | "toggleFullScreen"
  | "close";

/** An item of a menu: a separator, a submenu, or an item that calls
 * `onSelect` (or carries out its `role`). `null`, `undefined` and `false`
 * items are left out (`cond && { … }`). */
export type MenuItem =
  | { type: "separator" }
  | {
      /** What it shows (a role's own label without it). */
      label?: string;
      /** A standard item. */
      role?: MenuRole;
      /** Its shortcut: modifiers and a key joined by `+`, in any case
       * (lowercase is the recommended style; a capital letter is the same
       * key, not Shift):
       * `"mod+n"`, `"mod+shift+z"`, `"alt+f4"`, `"f11"`. `mod` (`cmdorctrl`)
       * is Command on macOS and Control elsewhere; `cmd` (`command`,
       * `meta`, `super`, `win`), `ctrl` (`control`), `alt` (`option`,
       * `opt`), `shift`. Keys: the character a key types on the US layout
       * without Shift (`n`, `1`, `,`, `/`; `"shift+/"` for `?`), `plus`
       * (`=`), `minus` (`-`), `space`, `enter`, `escape`, `tab`,
       * `backspace`, `delete`, `insert`, `up`, `down`, `left`, `right`,
       * `home`, `end`, `pageup`, `pagedown`, `f1`–`f24`: the keystrokes of
       * `nsh/keymap`. A role has its platform's by default. */
      shortcut?: string;
      /** When its shortcut chooses it while a text field has the keyboard
       * focus: `"always"` (the default), `"auto"` (unless the field uses
       * the keystroke itself: keys that type, move the caret or delete,
       * and the editing shortcuts, as `nsh/keymap`'s bindings) or
       * `"notEditing"` (never). A key the item leaves goes to the field.
       * On the GPUI backend. */
      when?: "always" | "auto" | "notEditing";
      /** It cannot be chosen: shown dimmed (default false). */
      disabled?: boolean;
      /** A check mark: set (true or false) for a checkable item. */
      checked?: boolean;
      /** Called when it is chosen (by a click or its shortcut). */
      onSelect?: () => void;
      /** The image beside its label, as `<Image>`'s `src` takes it (an
       * imported file, or a URL such as a `data:` one), so that an app's menus
       * show its own icon set on every platform. It is fitted in the menu's
       * icon size (16 points on macOS, the small icon size at the window's
       * DPI on Windows) and drawn for the screen. An SVG is a template: only
       * its shape counts, in the color of the menu's text, whatever that is
       * (dark mode, a selected or disabled item); a bitmap keeps its colors.
       * It loads off the main thread, so a menu never blocks on it and the
       * icon shows once it has loaded (a context menu on Windows gives it
       * up to 100ms before opening); one that fails to load leaves the item
       * without an icon and logs a warning. The top-level menus of a
       * menu bar show their titles alone, and so do GPUI's native menus on
       * macOS. GTK's menus show no icon beside a label: GTK draws a menu
       * item's icon only when it has no text. A terminal shows no images.
       * Android's selection menu shows them in its overflow.
       * For an SF Symbol name in iOS header menus and macOS menus, use
       * `symbol` instead. */
      icon?: ImageAsset | string;
      /** An SF Symbol name beside its label in iOS header menus and macOS
       * menus; ignored elsewhere. An unknown name shows `icon`, if any.
       * Takes the place of `icon` when both are set. */
      symbol?: string;
      /** Destructive: iOS draws it red; the desktops ignore it. */
      destructive?: boolean;
      /** Its items: makes it a submenu (`label` is required). With
       * `inline: true`, an inline section: on iOS,
       * `UIMenuOptions.displayInline` with `label` as the section title;
       * on the desktops, its items between separators, its label not
       * shown. */
      submenu?: readonly (MenuItem | null | undefined | false)[];
      /** An inline section when `submenu` is set (see `submenu`). */
      inline?: boolean;
    };

/** The application menu and context menus. */
export interface MenuModule {
  /** Sets the application menu, a submenu per top-level item (`File`,
   * `Edit`, …): macOS's menu bar, whose first menu is the app menu (titled
   * with the app's name). On Windows it is the menu bar of each normal
   * window (not shown while its title bar is hidden or in full screen), and
   * its window roles act on the window whose bar or shortcut chose them. On
   * Linux it belongs to the hidden app host and is not shown in this
   * version (its shortcuts still work, and the app draws its own controls
   * for the rest). Call it
   * again to change it (in an `effect`, it follows the signals it reads);
   * `null` restores the platform's default menu. */
  setApplicationMenu(items: readonly (MenuItem | null | undefined | false)[] | null): void;
  /** Sets the menu of the app's Dock icon on macOS, shown above the items
   * the system adds (Options, Show All Windows, Hide, Quit): a "New Window"
   * item for a multi-window app, say. Items are those of the application
   * menu, and a chosen one's `onSelect` runs in the running app. Call it
   * again to change it (in an `effect`, it follows the signals it reads);
   * `null` removes it. Other platforms have no such menu: it does nothing
   * there. */
  setDockMenu(items: readonly (MenuItem | null | undefined | false)[] | null): void;
  /** Performs `role` as the application menu's item of that role does:
   * `"copy"`, `"paste"` and the other edit roles act on the focused view,
   * window roles on the focused window, `"quit"` asks as the Quit item does.
   * For menus the app draws itself, such as `MenuBar` from `nsh/base`.
   * Standalone apps on macOS, Windows and Linux; elsewhere it does
   * nothing. A `TypeError` for an unknown role. */
  perform(role: MenuRole): void;
  /** When the window's menu bar shows on Windows and Linux where the app's
   * window draws the application menu as a bar (the GPUI backend):
   * `"shown"` (the default) always; `"autoHide"` only after Alt is pressed
   * and released alone, until Alt alone hides it again. F10 and Alt with a
   * menu's initial open a menu either way. macOS's menu bar is the
   * system's. */
  setMenuBar(mode: "shown" | "autoHide"): void;
  /** Shows a context menu with its top left corner at `at` (the window's
   * coordinates, points: `Menu.popup(items, e.pagePosition)` in an
   * `onContextMenu`), else at the pointer. The promise resolves once
   * the menu closes, chosen or dismissed: a button that opened it can look
   * pressed until then. */
  popup(items: readonly (MenuItem | null | undefined | false)[], at?: Point): Promise<void>;
}

/** A click on the tray's icon. */
export interface TrayClickEvent {
  /** The icon's frame on the screen, in points, in the coordinates of
   * `displays()` and `setBounds` (from the primary display's top left,
   * `y` growing down): where to place a popup window beside it. `null`
   * when the system does not say where the icon is (always on Linux). */
  bounds: Bounds | null;
}

/** A run of the tray's `title`: text in one color. */
export interface TrayTitleRun {
  /** The text. */
  text: string;
  /** Its color, a CSS color (`#d92d20`, or a theme token's color from
   * `token`); without one, the
   * menu bar's text color, which follows its appearance. */
  color?: string;
}

/** The app's icon in the system tray. */
export interface TrayOptions {
  /** The icon, as `<Image>`'s `src` takes it (an imported file, or a URL).
   * Keep it simple and square: panels draw it at 16 to 24 pixels. An SVG is
   * a template on macOS, drawn in the menu bar's text color; elsewhere it
   * keeps its colors. Without one, the app's icon where the system has
   * one. */
  icon?: ImageAsset | string;
  /** Shown when the pointer rests on the icon (the app's name without it). */
  tooltip?: string;
  /** Text beside the icon, in runs each of its own color: what the app
   * keeps in sight, such as a price. macOS's menu bar shows it in its
   * colors; Linux's panels that show AppIndicator labels show its text;
   * Windows' notification area shows the icon alone. */
  title?: readonly TrayTitleRun[];
  /** Which side of the icon the title shows on: `"right"` (the default) or
   * `"left"`. macOS only: Linux's panels draw the title right of the icon. */
  titlePlacement?: "right" | "left";
  /** Its menu, opened by a secondary click (and a primary one without
   * `onClick`). */
  menu?: readonly (MenuItem | null | undefined | false)[];
  /** Called when the icon is clicked with the primary button (on Windows,
   * Enter or Space on the icon too), with where the icon is. */
  onClick?: (event: TrayClickEvent) => void;
  /** Runs before the tray menu opens. Call `Tray.set` before returning to
   * update this opening. The platform does not wait for a promise. */
  onMenuOpen?: () => void;
}

/** The app's icon in the system tray: the notification area on Windows, the
 * menu bar's right side on macOS, a StatusNotifierItem on Linux (Plasma,
 * Waybar and most panels; GNOME needs the AppIndicator extension). */
export interface TrayModule {
  /** Shows the icon, or changes it (in an `effect`, it follows the signals
   * it reads); `null` removes it. One per app. */
  set(options: TrayOptions | null): void;
}

/** Keystrokes the app hears whichever app has the keyboard. */
export interface GlobalShortcutModule {
  /** Registers `shortcut` (a keystroke as a menu item's `shortcut`:
   * `"mod+shift+k"`) and calls `onPress` at each press. Resolves with
   * whether the system took it: `false` when another app holds it, or off
   * desktops. On Linux it goes through the desktop portal
   * (`org.freedesktop.portal.GlobalShortcuts`): the desktop may ask the user
   * to confirm it or let them pick another keystroke, and Hyprland binds it
   * in its own configuration (`bind = …, global, <app id>:<shortcut>`).
   * Registering a keystroke again replaces its function. */
  register(shortcut: string, onPress: () => void): Promise<boolean>;
  /** Gives back `shortcut`. */
  unregister(shortcut: string): void;
  /** Gives back every shortcut the app registered. */
  unregisterAll(): void;
}
"#;

#[cfg(test)]
mod tests {
    use nsh_core::{desktop::MenuRole, element::JsValue as _};

    /// `MenuRole`'s declaration (written here, with the docs of each role)
    /// names the roles the Rust type reads.
    #[test]
    fn menu_roles_are_declared() {
        let declared = super::TYPES
            .split("export type MenuRole =")
            .nth(1)
            .and_then(|rest| rest.split(';').next())
            .expect("MenuRole's declaration");
        let mut names: Vec<String> = declared
            .split('|')
            .map(|n| n.trim().trim_matches('"').to_owned())
            .filter(|n| !n.is_empty())
            .collect();
        let host = crate::Host::new().unwrap();
        let mut roles: Vec<String> = host.with_raw(|cx| {
            let js = crate::classes::host_outside_calls(cx);
            MenuRole::ALL
                .iter()
                .map(|r| r.to_js(&js).unwrap().get().as_string().unwrap())
                .collect()
        });
        names.sort();
        roles.sort();
        assert_eq!(names, roles);
    }

    /// A sparse array is as long as it says and an element may be a getter:
    /// both throw, and nothing is allocated by the length.
    #[test]
    fn header_items_refuse_long_arrays_and_pass_on_what_an_element_throws() {
        let host = crate::Host::new().unwrap();
        host.eval_source(
            r#"
            import { element, prop } from "nsh:rt";
            const page = element("screen");
            const attempt = (name, items) => {
                try { prop(page, name, items); return "set"; } catch (e) { return `${e.name} ${e.message}`; }
            };
            for (const name of ["headerLeftItems", "headerRightItems"]) {
                const long = attempt(name, new Array((1 << 20) + 1));
                if (!long.startsWith("RangeError")) throw new Error(long);
                const items = [{ label: "Done", onPress() {} }];
                Object.defineProperty(items, 1, { get() { throw new TypeError("mine"); } });
                const thrown = attempt(name, items);
                if (thrown !== "TypeError mine") throw new Error(thrown);
                const set = attempt(name, [null, items[0]]);
                if (set !== "set") throw new Error(set);
            }
            "#,
        )
        .unwrap();
    }

    #[test]
    fn cleared_header_menus_live_until_delivery_or_page_disposal() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        use nsh_core::{
            EventKind, EventPayload, Op, PayloadValue, Prop, ROOT_ID, ScreenProp, desktop::MenuItem,
        };

        let host = crate::Host::new().unwrap();
        let woken = Arc::new(AtomicBool::new(false));
        let wake = woken.clone();
        host.set_system_wake(Arc::new(move || wake.store(true, Ordering::Relaxed)));
        host.eval_source(
            r#"import { mount } from "nsh";
            import { element, prop } from "nsh:rt";
            globalThis.calls = "";
            globalThis.refs = [];
            globalThis.dispose = mount(() => {
                const page = globalThis.kept = element("screen");
                const bind = (label, clear) => {
                    const onSelect = () => { calls += label };
                    refs.push(new WeakRef(onSelect));
                    prop(page, "headerLeftItems", [{ symbol: "folder", menu: [{ label, onSelect }] }]);
                    prop(page, "headerLeftItems", clear);
                };
                bind("A", null);
                bind("B", undefined);
                return page;
            });"#,
        ).unwrap();
        let mut ops = Vec::new();
        ops.extend(host.take_ops().ops);
        let mut actions = ops.into_iter().filter_map(|op| {
            let Op::SetProp {
                prop: Prop::Screen(ScreenProp::HeaderLeftItems(items)),
                ..
            } = op
            else {
                return None;
            };
            let item = items.first()?;
            let MenuItem::Action(action) = &item.menu.as_ref().unwrap()[0] else {
                panic!("expected action")
            };
            Some((action.id, item.menu_lifetime.clone().unwrap()))
        });
        let (a, first) = actions.next().unwrap();
        let (b, second) = actions.next().unwrap();
        let tap = |id: u32| {
            host.dispatch_event(
                ROOT_ID,
                EventKind::Menu,
                &EventPayload::Map(vec![("id", PayloadValue::Number(id as f64))]),
            )
        };
        tap(a);
        tap(b);
        woken.store(false, Ordering::Relaxed);
        drop(first);
        assert!(woken.load(Ordering::Relaxed), "last reference wakes the VM");
        host.run_system();
        host.collect_garbage();
        host.eval_source(
            r#"
            if (calls !== "AB") throw Error("lost a queued selection");
            if (refs[0].deref() || !refs[1].deref()) throw Error("wrong menu retained");
            dispose();
        "#,
        )
        .unwrap();
        tap(b);
        host.eval_source(r#"if (calls !== "AB") throw Error("disposed page ran");"#)
            .unwrap();
        drop(second);
    }

    #[test]
    fn a_click_queued_before_the_menu_was_replaced_still_runs() {
        use std::{cell::Cell, ffi::c_int};

        use super::{UNDEFINED, keep_app, on_menu, reactive};

        thread_local! {
            static CALLS: Cell<u32> = const { Cell::new(0) };
        }
        unsafe extern "C" fn record(
            _cx: *mut super::qjs::JSContext,
            _this: super::JsValue,
            _argc: c_int,
            _argv: *mut super::JsValue,
        ) -> super::JsValue {
            CALLS.with(|c| c.set(c.get() + 1));
            UNDEFINED
        }

        let host = crate::Host::new().unwrap();
        host.with_raw(|cx| {
            CALLS.with(|c| c.set(0));
            let event = |id: u32| {
                // SAFETY: `cx` is the host's live context.
                let e = unsafe { super::qjs::JS_NewObject(cx) };
                // SAFETY: `e` is this block's live object, in `cx`.
                unsafe {
                    super::qjs::JS_SetPropertyStr(
                        cx,
                        e,
                        c"id".as_ptr(),
                        super::qjs::JS_NewFloat64(f64::from(id)),
                    )
                };
                e
            };
            // SAFETY: `e` is a live object owned here; its result and
            // `e` are freed once read.
            let on = |id: u32| unsafe {
                let mut e = event(id);
                let r = on_menu(cx, UNDEFINED, 1, &mut e);
                super::qjs::JS_FreeValue(cx, r);
                super::qjs::JS_FreeValue(cx, e);
            };
            let function = || reactive::new_function(cx, c"f", record, 0);
            let calls = || CALLS.with(|c| c.get());

            // A preceding click replaced the menu while item 7's click
            // was queued against the old menu.
            keep_app(cx, vec![(7, function())]);
            keep_app(cx, vec![(9, function())]);
            on(7);
            assert_eq!(calls(), 1, "the click's item still resolves");
            on(9);
            assert_eq!(calls(), 2);
            // One replacement later, the first menu's functions retire.
            keep_app(cx, vec![(11, function())]);
            on(7);
            assert_eq!(calls(), 2, "a freed function cannot run");
            on(11);
            assert_eq!(calls(), 3);
            // Clearing the menu retains the previous generation too.
            keep_app(cx, Vec::new());
            on(11);
            assert_eq!(calls(), 4, "a click of the previous menu still runs");
            on(9);
            assert_eq!(calls(), 4);
        });
    }

    /// An app setting its tray in an `effect` replaces it while a click on
    /// its menu, or on its icon, is queued (#4667): the click runs once,
    /// with the click's event for the icon.
    #[test]
    fn a_click_queued_before_the_tray_was_replaced_still_runs() {
        use std::{cell::Cell, ffi::c_int};

        use super::{UNDEFINED, keep_tray, on_menu, reactive};

        thread_local! {
            static CALLS: Cell<u32> = const { Cell::new(0) };
            static WITH_EVENT: Cell<u32> = const { Cell::new(0) };
        }
        unsafe extern "C" fn record(
            _cx: *mut super::qjs::JSContext,
            _this: super::JsValue,
            argc: c_int,
            _argv: *mut super::JsValue,
        ) -> super::JsValue {
            CALLS.with(|c| c.set(c.get() + 1));
            if argc == 1 {
                WITH_EVENT.with(|c| c.set(c.get() + 1));
            }
            UNDEFINED
        }

        let host = crate::Host::new().unwrap();
        host.with_raw(|cx| {
            CALLS.with(|c| c.set(0));
            WITH_EVENT.with(|c| c.set(0));
            // SAFETY: a live object owned here, in `cx`; its result and the
            // object are freed once read.
            let on = |id: u32| unsafe {
                let mut e = super::qjs::JS_NewObject(cx);
                super::qjs::JS_SetPropertyStr(
                    cx,
                    e,
                    c"id".as_ptr(),
                    super::qjs::JS_NewFloat64(f64::from(id)),
                );
                let r = on_menu(cx, UNDEFINED, 1, &mut e);
                super::qjs::JS_FreeValue(cx, r);
                super::qjs::JS_FreeValue(cx, e);
            };
            let function = || reactive::new_function(cx, c"f", record, 0);
            let calls = || CALLS.with(|c| c.get());
            let with_event = || WITH_EVENT.with(|c| c.get());

            // Items 1 and 2, the icon's click 3.
            keep_tray(
                cx,
                vec![(1, function()), (2, function()), (3, function())],
                3,
            );
            // The effect sets the tray again while item 2's click and the
            // icon's are queued against the first one.
            keep_tray(
                cx,
                vec![(4, function()), (5, function()), (6, function())],
                6,
            );
            on(2);
            assert_eq!(calls(), 1, "the queued item's function runs");
            on(3);
            assert_eq!(calls(), 2, "the queued icon click runs");
            assert_eq!(with_event(), 1, "with the click's event");
            on(5);
            assert_eq!(calls(), 3, "the new tray's items run");
            on(6);
            assert_eq!(with_event(), 2);
            // Two replacements later, the first tray's functions are gone.
            keep_tray(cx, vec![(7, function())], 0);
            on(2);
            assert_eq!(calls(), 4, "a freed function cannot run");
            on(5);
            assert_eq!(calls(), 5, "the previous tray's still run");
            // Removing the tray keeps the previous one for its queued clicks.
            keep_tray(cx, Vec::new(), 0);
            on(7);
            assert_eq!(calls(), 6);
            on(5);
            assert_eq!(calls(), 6);
        });
    }
}
