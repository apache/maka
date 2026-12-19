//! What only desktops have: windows ([`window`]), the application menu,
//! context menus and keyboard shortcuts (TS `nsh/desktop`). The platforms
//! get them as [`DesktopCommand`]s on a window's root node (the main
//! window's is the root) and report a chosen menu item as
//! [`crate::EventKind::Menu`]; mobile platforms ignore them. The platforms
//! report the main window's state in the environment ([`WindowState`]),
//! the other windows' as [`WindowEvent`]s, and the displays with their own
//! message ([`Display`]). The app's login item is a backend the runner
//! gives the core ([`LoginItemBackend`]).

use std::sync::Arc;

use crate::{
    ImageSource,
    color::Hsla,
    element::{JsHost, JsIn, JsKind, JsObject, JsOwned, JsValue, PropEnum, PropError, TsTypes},
    geometry::{Point, Points},
    keymap::{self, Keystroke, Modifiers, When},
    platform::Os,
};

mod login_item;
#[cfg(not(target_arch = "wasm32"))]
pub mod menu_icon;
pub mod window;
mod window_state;

pub(crate) use login_item::LoginItems;
pub use login_item::{LaunchAtLoginError, LoginItemBackend, LoginItemStatus};
pub use window::{
    Backdrop, CloseReason, ControlsOffset, MainWindowOptions, OpenWindow, ProgressState,
    ResizeEdge, SizeToContent, TitleBarOptions, WindowAttributes, WindowBackend, WindowCloseCause,
    WindowControl, WindowEvent, WindowKind, WindowMode, WindowOptions, WindowPointerEvents,
    WindowPosition, WindowProgress, WindowRequest, Workspaces,
};
pub use window_state::{
    Display, DisplayId, NativeDesktopBounds, NativeDesktopUnit, WindowPlacement, WindowState, notch,
};

pub use crate::element::desktop::set_quit_mode;

/// When closing the app's last window quits it: nsh.json's
/// `application.quitMode`, the runtime's `Application.setQuitMode` and
/// Rust's [`set_quit_mode`] once the app runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum QuitMode {
    /// As the platform does: macOS stays, Windows and Linux quit.
    #[default]
    Platform,
    /// Every platform quits when the last window closes.
    LastWindowClosed,
    /// Never on its own: the app decides.
    Explicit,
}

impl QuitMode {
    /// Whether closing the last window quits on `os`.
    pub fn quits(self, os: crate::platform::Os) -> bool {
        match self {
            Self::Platform => matches!(
                os,
                crate::platform::Os::Windows | crate::platform::Os::Linux
            ),
            Self::LastWindowClosed => true,
            Self::Explicit => false,
        }
    }

    /// Reads the option: `"platform"`, `"lastWindowClosed"` or `"explicit"`.
    pub fn from_json(value: &serde_json::Value) -> Result<Self, String> {
        match value.as_str() {
            Some("platform") => Ok(Self::Platform),
            Some("lastWindowClosed") => Ok(Self::LastWindowClosed),
            Some("explicit") => Ok(Self::Explicit),
            _ => Err("expected \"platform\", \"lastWindowClosed\" or \"explicit\"".to_owned()),
        }
    }
}

/// The app's `"application"` block of nsh.json (or `app.json`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct ApplicationOptions {
    /// When closing the last window quits.
    pub quit_mode: QuitMode,
    /// Whether nsh.json set `quitMode` (a plain root's implicit main
    /// window quits on close unless it did).
    quit_mode_set: bool,
}

impl ApplicationOptions {
    /// Reads `"application"`: an unknown key or a wrong value is an error.
    pub fn from_json(value: &serde_json::Value) -> Result<Self, String> {
        let object = value
            .as_object()
            .ok_or_else(|| "expected an object".to_owned())?;
        let mut options = Self::default();
        for (key, value) in object {
            match key.as_str() {
                "quitMode" => {
                    options.quit_mode =
                        QuitMode::from_json(value).map_err(|e| format!("quitMode: {e}"))?;
                    options.quit_mode_set = true;
                }
                other => return Err(format!("unknown key `{other}`")),
            }
        }
        Ok(options)
    }

    /// The quit mode nsh.json set, `None` when it omitted `quitMode`.
    /// Engine plumbing, not app API.
    #[doc(hidden)]
    pub fn __explicit_quit_mode(&self) -> Option<QuitMode> {
        self.quit_mode_set.then_some(self.quit_mode)
    }
}

/// Additional sources of quit requests on standalone apps: `system` on
/// macOS and Windows, `main_window_close` on macOS. Both options default to
/// false and require a quit request listener. Other platforms and embedded
/// views keep their existing lifecycle.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, JsObject)]
#[non_exhaustive]
pub struct QuitRequestOptions {
    /// Asks the app before logout, restart or shutdown. Call `quit()` to
    /// approve, or `cancel_quit_request()` to cancel the system request.
    #[prop(default)]
    pub system: bool,
    /// Legacy in window model v2: there is no user-closable main window, so
    /// this asks for nothing. A window with `close_on_press: false` uses its
    /// close handler; a window kept alive on close still hides.
    #[prop(default)]
    pub main_window_close: bool,
}

impl QuitRequestOptions {
    /// Whether logout, restart and shutdown ask the quit listener.
    pub fn system(mut self, system: bool) -> Self {
        self.system = system;
        self
    }

    /// Whether closing the main window asks the quit listener: legacy, and
    /// no window is the main one in window model v2.
    pub fn main_window_close(mut self, main_window_close: bool) -> Self {
        self.main_window_close = main_window_close;
        self
    }
}

/// How a window's title bar looks ([`TitleBarOptions::style`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
pub enum TitleBarStyle {
    /// The system's title bar, above the app.
    #[default]
    Default,
    /// No system title bar: the app fills the window up to its top edge
    /// and draws its own title bar, which views with `windowDrag` make
    /// draggable. Mark the bar's background with `windowDrag`: that is the
    /// only way to move the window on every platform and in every window
    /// (on macOS the strip no view claims also drags the app's main window,
    /// but not a window declared with `desktop::window()`). The system's window controls stay (macOS's traffic
    /// lights, Windows' caption buttons, GTK's window buttons) in the area
    /// the environment's `title_bar` reports.
    Hidden,
}

/// Who draws a window's buttons ([`TitleBarOptions::controls`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
pub enum TitleBarControls {
    /// The system's: macOS's traffic lights, Windows' caption buttons,
    /// GTK's window buttons.
    #[default]
    System,
    /// The app's own, drawn with `windowControl` views: the platform draws
    /// none and the environment's `title_bar` reports zero `left` and
    /// `right` widths. `closable`, `minimizable` and `maximizable` keep
    /// their meaning, and on Linux the client-side frame keeps its shadow,
    /// rounded corners and resize edges.
    App,
}

/// When the window's menu bar shows (`Menu.setMenuBar`), where the app's
/// window draws one (the GPUI backend on Windows and Linux).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
pub enum MenuBarMode {
    /// Always, above the app.
    #[default]
    Shown,
    /// Hidden until Alt is pressed and released alone, which shows it until
    /// Alt alone hides it again. F10 and Alt with a menu's initial open a
    /// menu, and the bar shows while it is open.
    #[prop(rename = "autoHide")]
    AutoHide,
}

/// A window's frame (`WindowRef.setBounds`): the part of it to move, in
/// points, in screen coordinates; a field left out keeps its value. The
/// origin is the window's top left corner, measured from the top left of
/// the primary screen (the one with the menu bar on macOS) with `y`
/// growing down, on every platform. TS gives `origin` (`x`, `y`) and
/// `size` (`width`, `height`) as `Partial<Point>` and `Partial<Size>`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct WindowFrame {
    /// Its left edge.
    pub x: Option<Points>,
    /// Its top edge, growing down; changing the height without a `y`
    /// keeps the top edge where it is (the window grows and shrinks at its
    /// bottom edge).
    pub y: Option<Points>,
    /// Its outer width on macOS / Windows, GTK default width on Linux;
    /// in GPUI windows, the content's width (at least 1 point).
    pub width: Option<Points>,
    /// Its outer height on macOS / Windows, GTK default height on Linux;
    /// in GPUI windows, the content's height (at least 1 point).
    pub height: Option<Points>,
    /// Animates the change on macOS (false by default; GPUI ignores it).
    pub animated: Option<bool>,
}

/// TS: `{ origin?: Partial<Point>; size?: Partial<Size>; animated? }`.
impl JsValue for WindowFrame {
    fn ts_type(types: &mut TsTypes) -> String {
        types.declare("WindowFrame", |_| {
            "/** A window's frame (`WindowRef.setBounds`): the part of it to move, in points, in screen coordinates; a field left out keeps its value. */\n\
             export interface WindowFrame {\n  \
             /** Its top left corner, from the primary screen's top left corner, `y` growing down. A height changed without a `y` keeps the top edge where it is: the window grows and shrinks at its bottom edge. */\n  \
             origin?: Partial<Point>;\n  \
             /** Its outer size on macOS / Windows, GTK's default size on Linux. */\n  \
             size?: Partial<Size>;\n  \
             /** Animates the change on macOS (false by default). */\n  \
             animated?: boolean;\n}"
                .into()
        })
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        if value.kind() != JsKind::Object {
            return Err(value.expected("an object"));
        }
        // Field `key` of `object` as `T`, `None` when it is left out.
        fn get<T: JsValue>(object: JsIn<'_>, key: &str) -> Result<Option<T>, PropError> {
            let v = object.field(key)?;
            let v = v.get();
            if v.is_nullish() {
                return Ok(None);
            }
            T::from_js(v)
                .map(Some)
                .map_err(|e| PropError(format!("`{key}`: {e}")))
        }
        let mut frame = WindowFrame {
            animated: get(value, "animated")?,
            ..WindowFrame::default()
        };
        let origin = value.field("origin")?;
        if !origin.get().is_nullish() {
            frame.x = get(origin.get(), "x")?;
            frame.y = get(origin.get(), "y")?;
        }
        let size = value.field("size")?;
        if !size.get().is_nullish() {
            frame.width = get(size.get(), "width")?;
            frame.height = get(size.get(), "height")?;
        }
        Ok(frame)
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        let owned = JsOwned::new(host, host.new_object()?);
        let object = owned.get().raw();
        let part = |fields: [(&str, Option<Points>); 2]| -> Result<Option<JsOwned<'a>>, PropError> {
            if fields.iter().all(|(_, v)| v.is_none()) {
                return Ok(None);
            }
            let part = JsOwned::new(host, host.new_object()?);
            for (key, value) in fields {
                if let Some(value) = value {
                    host.set_field(part.get().raw(), key, value.to_js(host)?.into_raw())?;
                }
            }
            Ok(Some(part))
        };
        if let Some(origin) = part([("x", self.x), ("y", self.y)])? {
            host.set_field(object, "origin", origin.into_raw())?;
        }
        if let Some(size) = part([("width", self.width), ("height", self.height)])? {
            host.set_field(object, "size", size.into_raw())?;
        }
        if let Some(v) = self.animated {
            host.set_field(object, "animated", v.to_js(host)?.into_raw())?;
        }
        Ok(owned)
    }
}

/// How high a window floats (its `level`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PropEnum)]
#[non_exhaustive]
pub enum WindowLevel {
    /// The normal level.
    #[default]
    Normal,
    /// Above normal windows: a floating palette or a widget.
    Floating,
    /// Above the Dock and the taskbar (an overlay, a launcher).
    #[prop(rename = "aboveDock")]
    AboveDock,
    /// macOS's desktop icon level; on Windows, moves to the bottom of
    /// the current z-order (later activation can raise the window).
    #[prop(rename = "desktopIcon")]
    DesktopIcon,
    /// Above other apps' popup menus on macOS. Topmost on Windows.
    #[prop(rename = "screenSaver")]
    ScreenSaver,
}

/// Whether a window has the system's frame (its `frame`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PropEnum)]
pub enum WindowFrameStyle {
    /// The system's title bar and border.
    #[default]
    Default,
    /// No title bar or border: the app draws everything.
    None,
}

/// A key of a [`Shortcut`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    /// A character key, lowercase (`a`, `1`, `,`, `=`).
    Char(char),
    /// Enter / Return.
    Enter,
    /// Escape.
    Escape,
    /// Tab.
    Tab,
    /// Backspace.
    Backspace,
    /// Delete (forward).
    Delete,
    /// Insert.
    Insert,
    /// The space bar.
    Space,
    /// Arrow up.
    Up,
    /// Arrow down.
    Down,
    /// Arrow left.
    Left,
    /// Arrow right.
    Right,
    /// Home.
    Home,
    /// End.
    End,
    /// Page up.
    PageUp,
    /// Page down.
    PageDown,
    /// A function key, F1 to F24.
    F(u8),
    /// Print Screen (Windows `VK_SNAPSHOT`, X11 `Print`)..
    PrintScreen,
}

impl Key {
    /// The key named `name`: a key name (`"enter"`, `"f5"`, `"plus"`) or
    /// the character the key types on the US layout without Shift (`"n"`,
    /// `"1"`, `","`), in any case ([`Shortcut::parse`]).
    pub fn parse(name: &str) -> Option<Key> {
        parse_key(name, &name.to_ascii_lowercase()).ok()
    }

    /// Its name in a shortcut's label (`N`, `Enter`, `F5`).
    pub fn label(self) -> String {
        match self {
            Key::Char(c) => c.to_uppercase().collect(),
            Key::Enter => "Enter".into(),
            Key::Escape => "Esc".into(),
            Key::Tab => "Tab".into(),
            Key::Backspace => "Backspace".into(),
            Key::Delete => "Del".into(),
            Key::Insert => "Ins".into(),
            Key::Space => "Space".into(),
            Key::Up => "Up".into(),
            Key::Down => "Down".into(),
            Key::Left => "Left".into(),
            Key::Right => "Right".into(),
            Key::Home => "Home".into(),
            Key::End => "End".into(),
            Key::PageUp => "PgUp".into(),
            Key::PageDown => "PgDn".into(),
            Key::F(n) => format!("F{n}"),
            Key::PrintScreen => "PrtSc".into(),
        }
    }
}

/// A keyboard shortcut of a menu item (`"mod+shift+n"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Shortcut {
    /// The key.
    pub key: Key,
    /// Control.
    pub ctrl: bool,
    /// Alt / Option.
    pub alt: bool,
    /// Shift.
    pub shift: bool,
    /// Command (macOS) / the Windows key / Super.
    pub meta: bool,
}

impl Shortcut {
    /// A shortcut of `key` alone.
    pub const fn key(key: Key) -> Shortcut {
        Shortcut {
            key,
            ctrl: false,
            alt: false,
            shift: false,
            meta: false,
        }
    }

    /// Parses `"mod+shift+n"`: modifiers and one key joined by `+`, in any
    /// case (lowercase is the style; a capital letter is the same key, not
    /// Shift). `mod` (`cmdorctrl`, `commandorcontrol`) is Command when
    /// `mod_is_meta` (macOS), else Control; `cmd` (`command`, `meta`,
    /// `super`, `win`) is Command, the Windows key or Super; then `ctrl`
    /// (`control`), `alt` (`option`, `opt`) and `shift`. The key is a name
    /// or the US layout's unshifted character ([`Key::parse`]); `plus` is
    /// the `=` key. `nsh/keymap` (`crate::keymap`) reads the same
    /// keystrokes, with the same messages for those that are not.
    pub fn parse(text: &str, mod_is_meta: bool) -> Result<Shortcut, ShortcutError> {
        // Case does not matter; messages quote the text as written and
        // suggest lowercase.
        let lower = text.to_ascii_lowercase();
        let (mods, key) = split(text, &lower)?;
        // Modifiers first, as `nsh/keymap` reads them (so are its errors).
        let mut shortcut = Shortcut::key(Key::Space);
        for name in mods {
            let flag =
                modifier(&mut shortcut, name, mod_is_meta).map_err(|why| error(text, why))?;
            if *flag {
                return Err(error(text, format_args!("{name:?} twice")));
            }
            *flag = true;
        }
        shortcut.key = parse_key(text, key)?;
        Ok(shortcut)
    }

    /// Its label on Windows and Linux (`Ctrl+Shift+N`).
    pub fn label(&self) -> String {
        let mut out = String::new();
        for (on, name) in [
            (self.ctrl, "Ctrl+"),
            (self.alt, "Alt+"),
            (self.shift, "Shift+"),
            (self.meta, "Win+"),
        ] {
            if on {
                out.push_str(name);
            }
        }
        out.push_str(&self.key.label());
        out
    }

    /// Its label on `os`: on macOS as symbols in the order Apple writes
    /// them (`⌃⌥⇧⌘C`), else [`Shortcut::label`].
    pub fn label_for(&self, os: Os) -> String {
        if os != Os::MacOs {
            return self.label();
        }
        // Print Screen is no key of `nsh/keymap`.
        match self.keystroke() {
            Some(keystroke) => keystroke.label(os, true),
            None => self.label(),
        }
    }

    /// Whether a focused text field uses this shortcut itself, as it uses
    /// the same keystroke of `nsh/keymap` ([`Keystroke::edits_text`]).
    pub fn edits_text(&self) -> bool {
        self.keystroke().is_some_and(|k| k.edits_text())
    }

    /// The same keystroke as `nsh/keymap` reads it.
    fn keystroke(&self) -> Option<Keystroke> {
        let key = match self.key {
            Key::Char(c) => keymap::Key::Char(c),
            Key::Space => keymap::Key::Char(' '),
            Key::Enter => keymap::Key::Enter,
            Key::Escape => keymap::Key::Escape,
            Key::Tab => keymap::Key::Tab,
            Key::Backspace => keymap::Key::Backspace,
            Key::Delete => keymap::Key::Delete,
            Key::Insert => keymap::Key::Insert,
            Key::Up => keymap::Key::Up,
            Key::Down => keymap::Key::Down,
            Key::Left => keymap::Key::Left,
            Key::Right => keymap::Key::Right,
            Key::Home => keymap::Key::Home,
            Key::End => keymap::Key::End,
            Key::PageUp => keymap::Key::PageUp,
            Key::PageDown => keymap::Key::PageDown,
            Key::F(n) => keymap::Key::F(n),
            Key::PrintScreen => return None,
        };
        let modifiers = Modifiers {
            ctrl: self.ctrl,
            alt: self.alt,
            shift: self.shift,
            cmd: self.meta,
            alt_graph: false,
        };
        Some(Keystroke { modifiers, key })
    }
}

/// Why a shortcut's text is not one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutError(pub String);

impl std::fmt::Display for ShortcutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ShortcutError {}

fn error(text: &str, reason: impl std::fmt::Display) -> ShortcutError {
    ShortcutError(format!("invalid keystroke {text:?}: {reason}"))
}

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

/// Named keys, by their (lowercase) names.
const NAMED: &[(&str, Key)] = &[
    ("enter", Key::Enter),
    ("return", Key::Enter),
    ("escape", Key::Escape),
    ("esc", Key::Escape),
    ("tab", Key::Tab),
    ("space", Key::Space),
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
    ("printscreen", Key::PrintScreen),
    ("print", Key::PrintScreen),
    ("prtsc", Key::PrintScreen),
    // The plus key is the one typing `=`, as on the US layout.
    ("plus", Key::Char('=')),
    ("minus", Key::Char('-')),
];

/// The modifiers and the key of `text` (`"mod+shift+n"`).
fn split<'a>(text: &str, lower: &'a str) -> Result<(Vec<&'a str>, &'a str), ShortcutError> {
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
    let (mods, key) = match lower.rsplit_once('+') {
        Some((mods, key)) => (mods.split('+').collect(), key),
        None => (Vec::new(), lower),
    };
    if key.is_empty() {
        return Err(error(text, "no key after the modifiers"));
    }
    Ok((mods, key))
}

/// The flag of modifier `name` in `shortcut`, or why it is none.
fn modifier<'a>(
    shortcut: &'a mut Shortcut,
    name: &str,
    mod_is_meta: bool,
) -> Result<&'a mut bool, String> {
    Ok(match name {
        "ctrl" | "control" => &mut shortcut.ctrl,
        "alt" | "option" | "opt" => &mut shortcut.alt,
        "shift" => &mut shortcut.shift,
        "cmd" | "command" | "meta" | "super" | "win" => &mut shortcut.meta,
        "mod" | "cmdorctrl" | "commandorcontrol" if mod_is_meta => &mut shortcut.meta,
        "mod" | "cmdorctrl" | "commandorcontrol" => &mut shortcut.ctrl,
        "" => return Err("an empty modifier".into()),
        other => {
            return Err(format!(
                "unknown modifier {other:?} (ctrl, alt, shift, cmd or mod)"
            ));
        }
    })
}

fn parse_key(text: &str, key: &str) -> Result<Key, ShortcutError> {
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
            && modifier(&mut Shortcut::key(Key::Space), first, false).is_ok()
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

/// A standard menu item: the platform carries it out (and labels it when
/// the item has no label of its own).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PropEnum)]
pub enum MenuRole {
    /// The about panel (macOS); elsewhere the app hears it and shows its own.
    About,
    /// Hides the app (macOS); minimizes the window on Windows and Linux.
    Hide,
    /// Hides the other apps (macOS only; left out elsewhere, with a warning).
    HideOthers,
    /// Shows all apps (macOS only; left out elsewhere, with a warning).
    ShowAll,
    /// Quits the app.
    Quit,
    /// Undo in the focused text field, or what the focused view binds to
    /// the key (`mod+z`; an editor's or an app canvas's own history).
    Undo,
    /// Redo in the focused text field, or what the focused view binds to
    /// the key (`mod+shift+z` on macOS).
    Redo,
    /// Cut the focused text field's selection.
    Cut,
    /// Copy the selection.
    Copy,
    /// Paste into the focused text field.
    Paste,
    /// Select all of the focused text field.
    SelectAll,
    /// Minimizes the window.
    Minimize,
    /// Maximizes (zooms) or restores the window.
    Zoom,
    /// Enters or leaves full screen.
    ToggleFullScreen,
    /// Closes the window.
    Close,
}

impl MenuRole {
    /// Every role.
    pub const ALL: &[MenuRole] = &[
        MenuRole::About,
        MenuRole::Hide,
        MenuRole::HideOthers,
        MenuRole::ShowAll,
        MenuRole::Quit,
        MenuRole::Undo,
        MenuRole::Redo,
        MenuRole::Cut,
        MenuRole::Copy,
        MenuRole::Paste,
        MenuRole::SelectAll,
        MenuRole::Minimize,
        MenuRole::Zoom,
        MenuRole::ToggleFullScreen,
        MenuRole::Close,
    ];

    /// The label of an item with this role and no label of its own.
    pub fn label(self) -> &'static str {
        match self {
            MenuRole::About => "About",
            MenuRole::Hide => "Hide",
            MenuRole::HideOthers => "Hide Others",
            MenuRole::ShowAll => "Show All",
            MenuRole::Quit => "Quit",
            MenuRole::Undo => "Undo",
            MenuRole::Redo => "Redo",
            MenuRole::Cut => "Cut",
            MenuRole::Copy => "Copy",
            MenuRole::Paste => "Paste",
            MenuRole::SelectAll => "Select All",
            MenuRole::Minimize => "Minimize",
            MenuRole::Zoom => "Zoom",
            MenuRole::ToggleFullScreen => "Toggle Full Screen",
            MenuRole::Close => "Close",
        }
    }

    /// The shortcut of an item with this role and no shortcut of its own,
    /// on a Mac (`mac`) or elsewhere.
    pub fn shortcut(self, mac: bool) -> Option<Shortcut> {
        let primary = |key: char| Shortcut {
            ctrl: !mac,
            meta: mac,
            ..Shortcut::key(Key::Char(key))
        };
        Some(match self {
            MenuRole::About | MenuRole::ShowAll => return None,
            MenuRole::Hide if mac => primary('h'),
            MenuRole::HideOthers if mac => Shortcut {
                alt: true,
                ..primary('h')
            },
            MenuRole::Hide | MenuRole::HideOthers => return None,
            MenuRole::Quit if mac => primary('q'),
            MenuRole::Quit => Shortcut {
                alt: true,
                ..Shortcut::key(Key::F(4))
            },
            MenuRole::Undo => primary('z'),
            MenuRole::Redo if mac => Shortcut {
                shift: true,
                ..primary('z')
            },
            MenuRole::Redo => primary('y'),
            MenuRole::Cut => primary('x'),
            MenuRole::Copy => primary('c'),
            MenuRole::Paste => primary('v'),
            MenuRole::SelectAll => primary('a'),
            MenuRole::Minimize if mac => primary('m'),
            MenuRole::Minimize | MenuRole::Zoom => return None,
            MenuRole::ToggleFullScreen if mac => Shortcut {
                ctrl: true,
                ..primary('f')
            },
            MenuRole::ToggleFullScreen => Shortcut::key(Key::F(11)),
            MenuRole::Close => primary('w'),
        })
    }

    /// The role edits the focused text field (its shortcut is the field's
    /// own: a menu does not take it from the field).
    pub fn edits_text(self) -> bool {
        matches!(
            self,
            MenuRole::Undo
                | MenuRole::Redo
                | MenuRole::Cut
                | MenuRole::Copy
                | MenuRole::Paste
                | MenuRole::SelectAll
        )
    }
}

/// The translated labels sent by the core to desktop backends for the
/// menus NSH builds. These follow the app's language (`nsh/i18n`); apps
/// override individual menu items through their existing `label` field.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct MenuLabels {
    /// Role labels; `%{app}` is replaced with the app name on macOS.
    pub roles: std::collections::HashMap<MenuRole, String>,
    /// The title of the standard menu bar's Edit menu (`"Edit"`).
    pub edit_menu: Option<String>,
    /// The title of the standard menu bar's Window menu (`"Window"`).
    pub window_menu: Option<String>,
    /// The Delete item of a text field's edit menu, where NSH shows its own
    /// (`"Delete"`).
    pub delete: Option<String>,
}

/// NSH's translations of the menus it builds (`desktop/menu.json`).
fn menu_texts() -> &'static crate::i18n::Translations {
    static TEXTS: std::sync::OnceLock<crate::i18n::Translations> = std::sync::OnceLock::new();
    TEXTS.get_or_init(|| {
        crate::i18n::Translations::from_json(include_str!("desktop/menu.json"))
            .expect("the built-in menu translations are valid")
    })
}

/// Whether `label` titles an Edit menu in one of the languages NSH
/// translates its menus to (`"Edit"`, `"编辑"`, `"&Edit"`), ignoring case
/// and Windows mnemonics. AppKit finds the Edit menu it adds Dictation and
/// Emoji & Symbols to by its title, too.
fn is_edit_title(label: &str) -> bool {
    let title = label.replace('&', "");
    let title = title.trim();
    if title.is_empty() {
        return false;
    }
    let texts = menu_texts();
    texts.locales().iter().any(|locale| {
        ["Edit", "Windows Edit"].iter().any(|key| {
            texts.lookup(locale, key).is_some_and(|edit| {
                edit.replace('&', "").trim().to_lowercase() == title.to_lowercase()
            })
        })
    })
}

impl MenuLabels {
    pub(crate) fn for_locale(locale: crate::platform::Locale, mac: bool) -> Self {
        let texts = menu_texts();
        // Region-only Chinese tags select the traditional script there.
        let language = match locale.as_str() {
            "zh-TW" | "zh-HK" | "zh-MO" => "zh-Hant",
            language => language,
        };
        let text = |key: &str| texts.lookup(language, key).map(|text| text.into_owned());
        let platform = |key: &str| {
            if mac {
                text(key)
            } else {
                text(&format!("Windows {key}")).or_else(|| text(key))
            }
        };
        Self {
            roles: MenuRole::ALL
                .iter()
                .filter_map(|role| {
                    let key = match (role, mac) {
                        (MenuRole::About, true) => "About App",
                        (MenuRole::Hide, true) => "Hide App",
                        (MenuRole::Quit, true) => "Quit App",
                        (MenuRole::ToggleFullScreen, true) => "Enter Full Screen",
                        _ => role.label(),
                    };
                    platform(key).map(|label| (*role, label))
                })
                .collect(),
            edit_menu: platform("Edit"),
            window_menu: platform("Window"),
            delete: platform("Delete"),
        }
    }

    /// The labels for a platform's language identifier (`zh-Hans`), which a
    /// backend shows before the core sends the app's own
    /// ([`DesktopCommand::SetMenuLabels`]). Engine plumbing, not app API.
    #[doc(hidden)]
    pub fn __for_language(identifier: &str, mac: bool) -> Option<Self> {
        crate::platform::Locale::parse(identifier).map(|locale| Self::for_locale(locale, mac))
    }

    /// Titles the menus of `bar` ([`menu_bar`]) that have none: the
    /// standard Edit and Window menus, in these labels' language.
    #[doc(hidden)]
    pub fn title_menus(&self, bar: &mut [MenuItem]) {
        for item in bar {
            if let MenuItem::Submenu { label, items, .. } = item
                && label.is_empty()
            {
                let window = items.iter().any(|item| {
                    matches!(
                        item,
                        MenuItem::Action(MenuAction {
                            role: Some(MenuRole::Minimize | MenuRole::Zoom | MenuRole::Close),
                            ..
                        })
                    )
                });
                *label = if window {
                    self.window_menu.as_deref().unwrap_or("Window")
                } else {
                    self.edit_menu.as_deref().unwrap_or("Edit")
                }
                .to_owned();
            }
        }
    }

    /// NSH's translated label of `role`, when available.
    pub fn role(&self, role: MenuRole) -> Option<&str> {
        self.roles.get(&role).map(String::as_str)
    }

    /// The label of an item with `role` and no label of its own: the
    /// translated label, else [`MenuRole::label`].
    pub fn label(&self, role: MenuRole) -> &str {
        self.role(role).unwrap_or(role.label())
    }
}

/// An item of a menu that does something.
#[derive(Debug, Clone, PartialEq)]
pub struct MenuAction {
    /// Reported as [`crate::EventKind::Menu`] when chosen (0: never
    /// reported, a role-only item).
    pub id: u32,
    /// What it shows.
    pub label: String,
    /// Its keyboard shortcut.
    pub shortcut: Option<Shortcut>,
    /// It can be chosen.
    pub enabled: bool,
    /// A check mark: `Some` makes it a checkable item.
    pub checked: Option<bool>,
    /// What the platform does with it (the app is not told).
    pub role: Option<MenuRole>,
    /// When its shortcut chooses it while a text field has the keyboard
    /// focus (`when`); [`When::Always`] unless the app says otherwise.
    pub when: When,
    /// What it shows beside its label, the app's own image ([`menu_icon`]).
    pub icon: Option<ImageSource>,
    /// An SF Symbol name beside its label in iOS header menus and macOS
    /// menus; ignored elsewhere. Prefer this over putting a symbol name
    /// in [`Self::icon`], which is an image source.
    pub symbol: Option<String>,
    /// Shown as a destructive action on iOS (red); the desktops ignore it.
    pub destructive: bool,
    /// A second line under its label, on macOS 14.4 and later
    /// (`NSMenuItem.subtitle`); the other desktops show the label alone.
    pub subtitle: Option<String>,
}

impl MenuAction {
    /// Whether its shortcut chooses it while a text field has the keyboard
    /// focus: with [`When::Auto`], unless the field uses the keystroke
    /// itself ([`Shortcut::edits_text`]), as `nsh/keymap`'s bindings.
    pub fn fires_while_editing(&self) -> bool {
        match self.when {
            When::Always => true,
            When::NotEditing => false,
            When::Auto => !self.shortcut.is_some_and(|s| s.edits_text()),
        }
    }
}

/// An item of a menu.
#[derive(Debug, Clone, PartialEq)]
pub enum MenuItem {
    /// A line between groups of items.
    Separator,
    /// An item that does something.
    Action(MenuAction),
    /// An item opening a menu of its own (the top-level menus of a menu
    /// bar), or an inline section when [`inline`](Self::Submenu::inline) is
    /// set.
    Submenu {
        /// What it shows.
        label: String,
        /// It can be opened.
        enabled: bool,
        /// Its items.
        items: Vec<MenuItem>,
        /// What it shows beside its label ([`menu_icon`]), but for the
        /// top-level menus of a menu bar, which show their titles alone.
        icon: Option<ImageSource>,
        /// An SF Symbol name beside its label in iOS header menus and macOS
        /// menus; ignored elsewhere.
        symbol: Option<String>,
        /// An inline section: on iOS, `UIMenuOptions.displayInline` with
        /// `label` as the section title; on the desktops, its items between
        /// separators, its label not shown ([`Self::with_inline_expanded`]).
        inline: bool,
    },
}

impl MenuItem {
    /// The items of a selection menu (`selectionMenu`), as the platforms
    /// show them after the system's own: plain items and separators.
    /// Inline sections are expanded ([`Self::with_inline_expanded`]);
    /// submenus, roles (the system's items are there already), shortcuts
    /// and check marks are left out, as are items with no label and
    /// separators that separate nothing.
    pub fn selection_menu(items: &[MenuItem]) -> Vec<MenuItem> {
        let mut out: Vec<MenuItem> = Vec::new();
        for item in Self::with_inline_expanded(items) {
            match item {
                MenuItem::Separator => {
                    if matches!(out.last(), Some(MenuItem::Action(_))) {
                        out.push(MenuItem::Separator);
                    }
                }
                MenuItem::Action(action) if action.role.is_none() && !action.label.is_empty() => {
                    out.push(MenuItem::Action(MenuAction {
                        shortcut: None,
                        checked: None,
                        when: When::Always,
                        ..action
                    }));
                }
                MenuItem::Action(_) | MenuItem::Submenu { .. } => {}
            }
        }
        if matches!(out.last(), Some(MenuItem::Separator)) {
            out.pop();
        }
        out
    }

    /// Expands [`inline`](Self::Submenu::inline) submenus into their items
    /// between separators (no leading or trailing separator, label not
    /// shown), for the desktops. Nested non-inline submenus are kept;
    /// their children are expanded the same way. A disabled inline section
    /// disables the items it brings, as iOS disables a disabled section's
    /// children. iOS header menus keep inline sections as they are.
    #[doc(hidden)]
    pub fn with_inline_expanded(items: &[MenuItem]) -> Vec<MenuItem> {
        let mut out = Vec::new();
        for item in items {
            match item {
                MenuItem::Submenu {
                    items,
                    enabled,
                    inline: true,
                    ..
                } => {
                    if !out.is_empty() && !matches!(out.last(), Some(MenuItem::Separator)) {
                        out.push(MenuItem::Separator);
                    }
                    // A separator leading the section would double the one
                    // pushed above, or lead the menu.
                    let expanded: Vec<MenuItem> = Self::with_inline_expanded(items)
                        .into_iter()
                        .skip_while(|item| matches!(item, MenuItem::Separator))
                        .collect();
                    if *enabled {
                        out.extend(expanded);
                    } else {
                        out.extend(expanded.into_iter().map(MenuItem::disabled));
                    }
                    if !matches!(out.last(), Some(MenuItem::Separator) | None) {
                        out.push(MenuItem::Separator);
                    }
                }
                MenuItem::Submenu {
                    label,
                    enabled,
                    items,
                    icon,
                    symbol,
                    inline: false,
                } => out.push(MenuItem::Submenu {
                    label: label.clone(),
                    enabled: *enabled,
                    items: Self::with_inline_expanded(items),
                    icon: icon.clone(),
                    symbol: symbol.clone(),
                    inline: false,
                }),
                // An explicit separator after an inline section would
                // otherwise double the one the expansion already pushed.
                MenuItem::Separator if matches!(out.last(), Some(MenuItem::Separator)) => {}
                other => out.push(other.clone()),
            }
        }
        while matches!(out.last(), Some(MenuItem::Separator)) {
            out.pop();
        }
        out
    }

    /// This item, disabled: an action can't be chosen, a submenu can't be
    /// opened. A separator stays as it is.
    fn disabled(self) -> MenuItem {
        match self {
            MenuItem::Action(action) => MenuItem::Action(MenuAction {
                enabled: false,
                ..action
            }),
            MenuItem::Submenu {
                label,
                items,
                icon,
                symbol,
                inline,
                ..
            } => MenuItem::Submenu {
                label,
                enabled: false,
                items,
                icon,
                symbol,
                inline,
            },
            MenuItem::Separator => MenuItem::Separator,
        }
    }

    /// The index in `items` (a menu bar's top-level items) of its Window
    /// menu: the first submenu holding a window role (`Minimize`, `Zoom` or
    /// `Close`), at any depth; failing that, the first holding
    /// `ToggleFullScreen`, which macOS menus usually put under View. macOS
    /// lists the app's open windows at its end.
    #[doc(hidden)]
    pub fn window_menu(items: &[MenuItem]) -> Option<usize> {
        fn has_role(items: &[MenuItem], role: &impl Fn(MenuRole) -> bool) -> bool {
            items.iter().any(|item| match item {
                MenuItem::Action(action) => action.role.is_some_and(role),
                MenuItem::Submenu { items, .. } => has_role(items, role),
                MenuItem::Separator => false,
            })
        }
        let first = |role: &dyn Fn(MenuRole) -> bool| {
            items.iter().position(|item| match item {
                MenuItem::Submenu { items, .. } => has_role(items, &role),
                _ => false,
            })
        };
        first(&|r| matches!(r, MenuRole::Minimize | MenuRole::Zoom | MenuRole::Close))
            .or_else(|| first(&|r| r == MenuRole::ToggleFullScreen))
    }

    /// Calls `f` with the icon of every item of `items`, submenus' too.
    pub fn each_icon<'a>(items: &'a [MenuItem], f: &mut impl FnMut(&'a ImageSource)) {
        for item in items {
            match item {
                MenuItem::Action(action) => action.icon.iter().for_each(&mut *f),
                MenuItem::Submenu { items, icon, .. } => {
                    icon.iter().for_each(&mut *f);
                    MenuItem::each_icon(items, f);
                }
                MenuItem::Separator => {}
            }
        }
    }

    /// Calls `f` with every action of `items`, submenus' too.
    pub fn each_action<'a>(items: &'a [MenuItem], f: &mut impl FnMut(&'a MenuAction)) {
        for item in items {
            match item {
                MenuItem::Action(action) => f(action),
                MenuItem::Submenu { items, .. } => MenuItem::each_action(items, f),
                MenuItem::Separator => {}
            }
        }
    }

    /// The action of `items` (or their submenus) that `shortcut` chooses:
    /// enabled, with an id or a role that is not a text field's own.
    pub fn find_shortcut<'a>(items: &'a [MenuItem], shortcut: &Shortcut) -> Option<&'a MenuAction> {
        for item in items {
            match item {
                MenuItem::Action(action)
                    if action.enabled
                        && action.shortcut.as_ref() == Some(shortcut)
                        && !action.role.is_some_and(MenuRole::edits_text) =>
                {
                    return Some(action);
                }
                MenuItem::Submenu {
                    enabled: true,
                    items,
                    ..
                } => {
                    if let Some(found) = MenuItem::find_shortcut(items, shortcut) {
                        return Some(found);
                    }
                }
                _ => {}
            }
        }
        None
    }
}

/// The menu bar a platform shows for the application menu `items` (its
/// top-level menus): `items` completed with the
/// platform's standard menus, so every app's menu bar has what the
/// platform's users expect without the app building it per platform:
///
/// - macOS: the app menu first (About, Hide, Hide Others, Show All,
///   Quit) unless the first menu already holds one of those roles but
///   Quit;
///   then the roles found in the app's other menus (a cross-platform
///   File menu's Quit) move there. A Window menu (Minimize, Zoom, Full
///   Screen, Close) ends the bar unless one exists
///   ([`MenuItem::window_menu`]).
/// - Windows and Linux: Quit (Exit) ends the first menu unless the
///   menu has it somewhere.
/// - Everywhere: an Edit menu (Undo, Redo, Cut, Copy, Paste, Select
///   All) follows the app's first menu (its File menu) unless the menu
///   holds an editing role or a top-level menu titled Edit (in any
///   language NSH translates its menus to), so text fields answer the
///   standard keys and the menu bar lists them. An app's own Edit menu
///   without roles (an editor with its own undo and clipboard) replaces
///   the standard one, as an app's menu does in AppKit and Electron: its
///   items take their shortcuts; give them the editing roles to leave the
///   keys to a focused text field.
///
/// An empty menu stays empty. The added items are roles (id 0): the
/// platform labels them and carries them out. The added Edit and Window
/// menus have no title: the platform gives them theirs in the app's
/// language ([`MenuLabels::title_menus`]).
#[doc(hidden)]
pub fn menu_bar(items: &[MenuItem], mac: bool) -> Vec<MenuItem> {
    use MenuRole as R;
    const APP: &[MenuRole] = &[R::About, R::Hide, R::HideOthers, R::ShowAll, R::Quit];
    const EDIT: &[MenuRole] = &[R::Undo, R::Redo, R::Cut, R::Copy, R::Paste, R::SelectAll];
    fn has(items: &[MenuItem], roles: &[MenuRole]) -> bool {
        items.iter().any(|item| match item {
            MenuItem::Action(action) => action.role.is_some_and(|r| roles.contains(&r)),
            MenuItem::Submenu { items, .. } => has(items, roles),
            MenuItem::Separator => false,
        })
    }
    /// `items` without the actions of `roles`, and without the
    /// separators left leading, trailing or doubled.
    fn without(items: &[MenuItem], roles: &[MenuRole]) -> Vec<MenuItem> {
        let mut out: Vec<MenuItem> = Vec::new();
        for item in items {
            match item {
                MenuItem::Action(a) if a.role.is_some_and(|r| roles.contains(&r)) => {}
                MenuItem::Separator if matches!(out.last(), None | Some(MenuItem::Separator)) => {}
                MenuItem::Submenu {
                    label,
                    enabled,
                    items,
                    icon,
                    symbol,
                    inline,
                } => out.push(MenuItem::Submenu {
                    label: label.clone(),
                    enabled: *enabled,
                    items: without(items, roles),
                    icon: icon.clone(),
                    symbol: symbol.clone(),
                    inline: *inline,
                }),
                other => out.push(other.clone()),
            }
        }
        while matches!(out.last(), Some(MenuItem::Separator)) {
            out.pop();
        }
        out
    }
    let role = |role: MenuRole| {
        MenuItem::Action(MenuAction {
            id: 0,
            label: String::new(),
            shortcut: None,
            enabled: true,
            checked: None,
            role: Some(role),
            when: When::Always,
            icon: None,
            symbol: None,
            destructive: false,
            subtitle: None,
        })
    };
    let menu = |label: &str, roles: &[Option<MenuRole>]| MenuItem::Submenu {
        label: label.to_owned(),
        enabled: true,
        items: roles
            .iter()
            .map(|r| r.map_or(MenuItem::Separator, role))
            .collect(),
        icon: None,
        symbol: None,
        inline: false,
    };
    if items.is_empty() {
        return Vec::new();
    }
    let mut out = items.to_vec();
    // The index of the app menu (macOS), which the Edit menu follows
    // with the app's first menu.
    let mut first = 0;
    if mac {
        // Quit alone does not make an app menu: a cross-platform File
        // menu ends with it.
        const MAC_ONLY: &[MenuRole] = &[R::About, R::Hide, R::HideOthers, R::ShowAll];
        let leads =
            matches!(out.first(), Some(MenuItem::Submenu { items, .. }) if has(items, MAC_ONLY));
        if !leads {
            // A menu left empty by the move (a File menu that held
            // only Quit) goes.
            out = without(&out, APP)
                .into_iter()
                .filter(|item| !matches!(item, MenuItem::Submenu { items, inline: false, .. } if items.is_empty()))
                .collect();
            // AppKit titles the first menu with the app's name.
            out.insert(
                0,
                menu(
                    "App",
                    &[
                        Some(R::About),
                        None,
                        Some(R::Hide),
                        Some(R::HideOthers),
                        Some(R::ShowAll),
                        None,
                        Some(R::Quit),
                    ],
                ),
            );
        }
        first = 1;
    } else if !has(&out, &[R::Quit])
        && let Some(MenuItem::Submenu { items, .. }) = out
            .iter_mut()
            .find(|item| matches!(item, MenuItem::Submenu { inline: false, .. }))
    {
        if !items.is_empty() {
            items.push(MenuItem::Separator);
        }
        items.push(role(R::Quit));
    }
    let titled_edit = out
        .iter()
        .any(|item| matches!(item, MenuItem::Submenu { label, inline: false, .. } if is_edit_title(label)));
    if !has(&out, EDIT) && !titled_edit {
        let at = if out.len() > first {
            first + 1
        } else {
            out.len()
        };
        // Titled by the platform in the app's language
        // ([`MenuLabels::title_menus`]).
        let edit = "";
        out.insert(
            at,
            menu(
                edit,
                &[
                    Some(R::Undo),
                    Some(R::Redo),
                    None,
                    Some(R::Cut),
                    Some(R::Copy),
                    Some(R::Paste),
                    Some(R::SelectAll),
                ],
            ),
        );
    }
    if mac && MenuItem::window_menu(&out).is_none() {
        let window = "";
        out.push(menu(
            window,
            &[
                Some(R::Minimize),
                Some(R::Zoom),
                Some(R::ToggleFullScreen),
                None,
                Some(R::Close),
            ],
        ));
    }
    out
}

impl MenuRole {
    /// The role named `name` as TS writes it (`"copy"`, `"selectAll"`,
    /// `"toggleFullScreen"`, …).
    #[doc(hidden)]
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "about" => Self::About,
            "hide" => Self::Hide,
            "hideOthers" => Self::HideOthers,
            "showAll" => Self::ShowAll,
            "quit" => Self::Quit,
            "undo" => Self::Undo,
            "redo" => Self::Redo,
            "cut" => Self::Cut,
            "copy" => Self::Copy,
            "paste" => Self::Paste,
            "selectAll" => Self::SelectAll,
            "minimize" => Self::Minimize,
            "zoom" => Self::Zoom,
            "toggleFullScreen" => Self::ToggleFullScreen,
            "close" => Self::Close,
            _ => return None,
        })
    }
}

/// A desktop command, on a window's root node (the root for the main
/// window and what is the app's: menus, the tray, global shortcuts).
#[derive(Debug, Clone, PartialEq)]
pub enum DesktopCommand {
    /// Shows the dialog root the command is addressed to in a window of its
    /// own, until the node is removed. Sent before the node is inserted; a
    /// platform without windows of its own ignores it (the runtime does not
    /// send it there).
    OpenWindow(Box<OpenWindow>),
    /// The window's attributes that changed since the last commit (the
    /// fields set; one command per window and commit).
    SetAttributes(Box<WindowAttributes>),
    /// A request to the window.
    Request(WindowRequest),
    /// Quits the app, as its `quit` menu role does: the app ends without a
    /// per-window close path, also when closing the window would leave it
    /// running (a window kept hidden, a tray icon). A view embedded in
    /// another app leaves the app's lifecycle to that app.
    Quit,
    /// Quits the app as [`DesktopCommand::Quit`] does, then starts it again
    /// with the same arguments once this process has exited
    /// ([`crate::restart`]). A view embedded in another app leaves the
    /// app's lifecycle to that app: nothing happens there.
    Restart,
    /// When the app quits if its last window closes (the mode
    /// `Application.setQuitMode` sets; `"platform"` defaults to it on
    /// Windows and Linux, not macOS). The core sends
    /// [`DesktopCommand::Quit`] on the root when the last window goes and
    /// the mode quits there.
    SetQuitMode(QuitMode),
    /// Whether the user's quit requests quit the app: its Quit item and
    /// the platform's quit key (Command-Q, Ctrl+Q). `false` while the app
    /// listens to them ([`crate::element::desktop::on_quit_request`]): the
    /// platform reports them on the root ([`WindowEvent::QuitRequest`])
    /// instead, and the app sends [`DesktopCommand::Quit`] when it is
    /// ready. The system ending the app quits either way by default;
    /// macOS and Windows can include it with
    /// [`DesktopCommand::SetQuitRequestOptions`].
    /// Sent when it changes; `true` until the first. On the
    /// web, while it is `false`, the user leaving the page is the request.
    SetQuitOnRequest(bool),
    /// Sets the additional quit request sources (macOS; `system` on
    /// Windows and, with a session manager, Linux too). Both default to false. Other platforms ignore this
    /// command.
    SetQuitRequestOptions(QuitRequestOptions),
    /// Cancels a pending quit request on macOS, Windows and Linux, including the
    /// system's logout or shutdown. Nothing happens without a pending
    /// request.
    CancelQuitRequest,
    /// The application menu (macOS's menu bar, the window's menu bar on
    /// Windows and Linux; not shown there while the title bar is hidden,
    /// its shortcuts still work); `None` restores the platform's default.
    SetMenu(Option<Arc<[MenuItem]>>),
    /// The menu of the app's Dock icon on macOS, shown above the items
    /// the system adds (Options, Show All Windows, Hide, Quit); `None`
    /// removes it. Other platforms ignore this command.
    SetDockMenu(Option<Arc<[MenuItem]>>),
    /// When the menu bar the window draws for the application menu shows.
    SetMenuBar(MenuBarMode),
    /// Performs a menu role as the application menu's item of that role
    /// does (`Menu.perform`): an edit role acts on the focused view, a
    /// window role on the focused window. For menus the app draws itself.
    PerformMenuRole(MenuRole),
    /// The core translated the labels of NSH's menus for the language
    /// the app shows. Native backends update their menus at once.
    SetMenuLabels(Box<MenuLabels>),
    /// Shows a context menu at `at` (root coordinates, points) or at the
    /// pointer.
    PopupMenu {
        /// Its items.
        items: Arc<[MenuItem]>,
        /// Where its top left corner goes.
        at: Option<Point<Points>>,
    },
    /// Closes the context menu [`DesktopCommand::PopupMenu`] showed, if
    /// it is still open, with nothing chosen. The core sends it when the
    /// owner that showed the menu goes, so its choices could no longer
    /// run; it settles the menu's answer itself, so the platform need not
    /// report this close. Nothing happens without an open context menu.
    ClosePopupMenu,
    /// Shows the app's icon in the system tray (the notification area on
    /// Windows, the menu bar's status items on macOS, a StatusNotifierItem
    /// on Linux), or changes it; `None` removes it. One per app: the last
    /// window's wins.
    SetTray(Option<Tray>),
    /// Registers `shortcut` system-wide, whichever app has the keyboard: the
    /// root's [`crate::EventKind::Menu`] reports `id` with `registered`
    /// (whether the system took it), then `id` alone at each press.
    RegisterGlobalShortcut {
        /// Reported at each press (not 0).
        id: u32,
        /// The keystroke.
        shortcut: Shortcut,
    },
    /// Gives back the global shortcut registered as `id`.
    UnregisterGlobalShortcut(u32),
}

impl DesktopCommand {
    /// A command about a window that the core keeps a record of or adjusts
    /// (opening one, its attributes, a placement to fit).
    /// It is addressed to one window: opening it, its attributes or a
    /// request.
    pub(crate) fn is_window_command(&self) -> bool {
        matches!(
            self,
            DesktopCommand::OpenWindow(_)
                | DesktopCommand::SetAttributes(_)
                | DesktopCommand::Request(_)
        )
    }

    /// Whether the core carries the command out itself (the windows it
    /// keeps records of, the app-wide quit mode) instead of handing it
    /// to the platform.
    pub(crate) fn is_core_handled(&self) -> bool {
        matches!(
            self,
            DesktopCommand::OpenWindow(_)
                | DesktopCommand::SetAttributes(_)
                | DesktopCommand::Request(WindowRequest::SetPlacement(_))
                | DesktopCommand::SetQuitMode(_)
        )
    }
}

/// A run of a tray's title ([`Tray::title`]): text in one color, as GPUI's
/// `TextRun`s are.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct TrayTitleRun {
    /// The text.
    pub text: String,
    /// Its color; `None`: the panel's text color (on macOS the menu bar's,
    /// which follows its appearance).
    pub color: Option<Hsla>,
}

impl TrayTitleRun {
    /// A run of `text` in the panel's text color.
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            color: None,
        }
    }

    /// The run in `color`.
    pub fn color(mut self, color: impl Into<Hsla>) -> Self {
        self.color = Some(color.into());
        self
    }
}

/// Which side of the tray's icon its title shows on ([`Tray::title_placement`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, PropEnum)]
pub enum TrayTitlePlacement {
    /// Right of the icon, as menu bar apps usually show it.
    #[default]
    Right,
    /// Left of the icon. macOS only: Linux's panels draw the title right of
    /// the icon.
    Left,
}

/// The app's icon in the system tray ([`DesktopCommand::SetTray`]).
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct Tray {
    /// The icon, the app's own image (an SVG is a template, drawn in the
    /// panel's text color where the platform has such icons: macOS);
    /// `None`: the app's icon where the platform has one.
    pub icon: Option<ImageSource>,
    /// Shown when the pointer rests on it; `""` for the app's name.
    pub tooltip: String,
    /// Text beside the icon, in runs each of its own color: what the app
    /// keeps in sight (a price, a count). macOS's menu bar shows it in its
    /// colors; Linux's panels that show AppIndicator labels (GNOME's
    /// AppIndicator extension, Unity, MATE, Budgie) show its text right of
    /// the icon; Windows' notification area shows the icon alone. Empty: the
    /// icon alone.
    pub title: Vec<TrayTitleRun>,
    /// Which side of the icon the title shows on.
    pub title_placement: TrayTitlePlacement,
    /// Its menu: opened by a secondary click (a primary one too when
    /// [`Self::click`] is 0); empty for none.
    pub menu: Arc<[MenuItem]>,
    /// Reported as [`crate::EventKind::Menu`] when the icon is clicked
    /// (primary button), with `bounds`: the icon's frame in screen points
    /// (as [`WindowState::bounds`]), left out where the platform does not
    /// know it; 0: the click opens the menu.
    pub click: u32,
}

pub(crate) fn title_bar_height(height: Option<Points>) -> Option<Points> {
    height
        .filter(|h| h.is_finite() && h.0 > 0.0)
        .map(|h| Points(h.0.min(200.0)))
}

#[cfg(test)]
mod tests {
    /// The bar's menus as (title, roles), a separator as `None`.
    fn outline(items: &[super::MenuItem]) -> Vec<(String, Vec<Option<super::MenuRole>>)> {
        use super::MenuItem;
        items
            .iter()
            .filter_map(|item| match item {
                MenuItem::Submenu { label, items, .. } => Some((
                    label.clone(),
                    items
                        .iter()
                        .map(|i| match i {
                            MenuItem::Action(a) => a.role,
                            _ => None,
                        })
                        .collect(),
                )),
                _ => None,
            })
            .collect()
    }

    fn titled(mut bar: Vec<super::MenuItem>, labels: &super::MenuLabels) -> Vec<super::MenuItem> {
        labels.title_menus(&mut bar);
        bar
    }

    fn file_menu() -> Vec<super::MenuItem> {
        use super::{MenuAction, MenuItem, MenuRole, When};
        let action = |label: &str, role| {
            MenuItem::Action(MenuAction {
                id: 1,
                label: label.into(),
                shortcut: None,
                enabled: true,
                checked: None,
                role,
                when: When::Always,
                icon: None,
                symbol: None,
                destructive: false,
                subtitle: None,
            })
        };
        vec![MenuItem::Submenu {
            label: "File".into(),
            enabled: true,
            items: vec![
                action("New", None),
                MenuItem::Separator,
                action("Exit", Some(MenuRole::Quit)),
            ],
            icon: None,
            symbol: None,
            inline: false,
        }]
    }

    #[test]
    fn macos_completes_the_menu_with_the_app_edit_and_window_menus() {
        use super::{MenuLabels, MenuRole as R};
        let out = outline(&titled(
            super::menu_bar(&file_menu(), true),
            &MenuLabels::default(),
        ));
        let titles: Vec<&str> = out.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(titles, ["App", "File", "Edit", "Window"]);
        assert!(out[0].1.contains(&Some(R::Quit)));
        // The cross-platform Exit moved to the app menu, with its separator.
        assert_eq!(out[1].1, [None]);
        assert!(out[2].1.contains(&Some(R::Copy)));
        assert!(out[3].1.contains(&Some(R::Minimize)));
        // Complete already: nothing more.
        let done = titled(super::menu_bar(&file_menu(), true), &MenuLabels::default());
        assert_eq!(super::menu_bar(&done, true), done);
    }

    #[test]
    fn windows_and_linux_add_the_edit_menu_and_exit() {
        use super::{MenuItem, MenuLabels, MenuRole as R};
        let labels = MenuLabels {
            edit_menu: Some("编辑".into()),
            ..MenuLabels::default()
        };
        let out = outline(&titled(super::menu_bar(&file_menu(), false), &labels));
        let titles: Vec<&str> = out.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(titles, ["File", "编辑"]);
        // The app's own Exit stays, once.
        assert_eq!(out[0].1.iter().filter(|r| **r == Some(R::Quit)).count(), 1);
        let mut bare = file_menu();
        if let MenuItem::Submenu { items, .. } = &mut bare[0] {
            items.truncate(1);
        }
        let out = outline(&titled(super::menu_bar(&bare, false), &labels));
        assert_eq!(out[0].1.last(), Some(&Some(R::Quit)));
        assert!(super::menu_bar(&[], false).is_empty());
    }

    #[test]
    fn an_app_edit_menu_without_roles_replaces_the_standard_one() {
        use super::{MenuItem, MenuLabels};
        // An editor's own Edit menu: its own undo and copy, no roles.
        let with_edit = |title: &str| {
            let mut menu = file_menu();
            let mut edit = menu[0].clone();
            if let MenuItem::Submenu { label, items, .. } = &mut edit {
                *label = title.into();
                items.truncate(1);
            }
            menu.push(edit);
            menu
        };
        for mac in [true, false] {
            for title in ["Edit", "&Edit", "编辑", "Bearbeiten"] {
                let out = outline(&titled(
                    super::menu_bar(&with_edit(title), mac),
                    &MenuLabels::default(),
                ));
                let edits = out
                    .iter()
                    .filter(|(t, _)| t == "Edit" || t == title)
                    .count();
                assert_eq!(edits, 1, "{title} on mac: {mac}");
            }
            // Another title is not an Edit menu.
            let out = outline(&titled(
                super::menu_bar(&with_edit("View"), mac),
                &MenuLabels::default(),
            ));
            assert!(out.iter().any(|(t, _)| t == "Edit"), "mac: {mac}");
        }
    }

    #[test]
    fn the_application_block_reads_the_quit_mode() {
        let read = |json: &str| {
            ApplicationOptions::from_json(&serde_json::from_str::<crate::JsonValue>(json).unwrap())
        };
        assert_eq!(read(r#"{}"#).unwrap().__explicit_quit_mode(), None);
        assert_eq!(
            read(r#"{"quitMode":"platform"}"#).unwrap().quit_mode,
            QuitMode::Platform
        );
        assert_eq!(
            read(r#"{"quitMode":"lastWindowClosed"}"#)
                .unwrap()
                .quit_mode,
            QuitMode::LastWindowClosed
        );
        assert_eq!(
            read(r#"{"quitMode":"explicit"}"#).unwrap().quit_mode,
            QuitMode::Explicit
        );
        assert!(read(r#"{"quitMode":"sometimes"}"#).is_err());
        assert!(read(r#"{"quitMode":true}"#).is_err());
        assert!(read(r#"{"quitOnLastWindowClosed":"platform"}"#).is_err());
        assert!(read("[]").is_err());

        use crate::platform::Os;
        assert!(QuitMode::Platform.quits(Os::Windows));
        assert!(QuitMode::Platform.quits(Os::Linux));
        assert!(!QuitMode::Platform.quits(Os::MacOs));
        assert!(QuitMode::LastWindowClosed.quits(Os::MacOs));
        assert!(!QuitMode::Explicit.quits(Os::Windows));
    }

    #[test]
    fn built_in_menu_labels_follow_locale_fallbacks_and_platform_titles() {
        for (locale, copy, quit) in [
            ("en", "Copy", "Quit"),
            ("ja-JP", "コピー", "終了"),
            ("zh-CN", "复制", "退出"),
            ("zh-Hant-TW", "複製", "結束"),
            ("zh-TW", "複製", "結束"),
            ("zh-HK", "複製", "結束"),
            ("zh-MO", "複製", "結束"),
            ("ko-KR", "복사", "종료"),
            ("es-ES", "Copiar", "Salir"),
            ("fr-FR", "Copier", "Quitter"),
            ("de-DE", "Kopieren", "Beenden"),
            ("pt-BR", "Copiar", "Sair"),
            ("ru-RU", "Копировать", "Выход"),
            ("it-IT", "Copia", "Esci"),
            ("nl-NL", "Copy", "Quit"),
        ] {
            let locale = crate::platform::Locale::parse(locale).unwrap();
            let labels = MenuLabels::for_locale(locale, false);
            assert_eq!(labels.label(MenuRole::Copy), copy);
            assert_eq!(labels.label(MenuRole::Quit), quit);
            for role in MenuRole::ALL {
                assert!(!labels.label(*role).contains("%{app}"));
            }
        }
        let japanese = crate::platform::Locale::parse("ja").unwrap();
        let labels = MenuLabels::for_locale(japanese, true);
        assert_eq!(labels.label(MenuRole::Quit), "%{app}を終了");
        assert_eq!(labels.delete.as_deref(), Some("削除"));
        assert_eq!(
            MenuLabels::for_locale(japanese, false).label(MenuRole::Paste),
            "貼り付け"
        );
        // Platform-specific menu titles and action labels (macOS vs Windows).
        let spanish = crate::platform::Locale::parse("es").unwrap();
        assert_eq!(
            MenuLabels::for_locale(spanish, true).edit_menu.as_deref(),
            Some("Edición")
        );
        assert_eq!(
            MenuLabels::for_locale(spanish, false).edit_menu.as_deref(),
            Some("Editar")
        );
        let portuguese = crate::platform::Locale::parse("pt").unwrap();
        assert_eq!(
            MenuLabels::for_locale(portuguese, true).label(MenuRole::Cut),
            "Cortar"
        );
        assert_eq!(
            MenuLabels::for_locale(portuguese, false).label(MenuRole::Cut),
            "Recortar"
        );
        assert_eq!(
            MenuLabels::for_locale(portuguese, true).delete.as_deref(),
            Some("Apagar")
        );
        assert_eq!(
            MenuLabels::for_locale(portuguese, false).delete.as_deref(),
            Some("Excluir")
        );
        let russian = crate::platform::Locale::parse("ru").unwrap();
        assert_eq!(
            MenuLabels::for_locale(russian, true).label(MenuRole::Minimize),
            "Убрать в Dock"
        );
        assert_eq!(
            MenuLabels::for_locale(russian, false).label(MenuRole::Minimize),
            "Свернуть"
        );
        for tag in ["ko", "es", "fr", "de", "pt", "ru", "it"] {
            let locale = crate::platform::Locale::parse(tag).unwrap();
            let mac = MenuLabels::for_locale(locale, true);
            assert!(
                mac.label(MenuRole::Quit).contains("%{app}"),
                "{tag} mac Quit"
            );
            assert!(mac.edit_menu.is_some(), "{tag} edit_menu");
            assert!(mac.window_menu.is_some(), "{tag} window_menu");
            assert!(mac.delete.is_some(), "{tag} delete");
        }
    }

    use super::*;
    use crate::geometry::px;

    #[test]
    fn window_menu_is_the_submenu_with_a_window_role() {
        let action = |role: Option<MenuRole>| {
            MenuItem::Action(MenuAction {
                id: 0,
                label: String::new(),
                shortcut: None,
                enabled: true,
                checked: None,
                role,
                when: When::default(),
                icon: None,
                symbol: None,
                destructive: false,
                subtitle: None,
            })
        };
        let sub = |items: Vec<MenuItem>| MenuItem::Submenu {
            label: String::new(),
            enabled: true,
            items,
            icon: None,
            symbol: None,
            inline: false,
        };
        let bar = vec![
            sub(vec![action(Some(MenuRole::Quit))]),
            sub(vec![action(Some(MenuRole::Copy))]),
            sub(vec![action(None), sub(vec![action(Some(MenuRole::Zoom))])]),
            sub(vec![action(Some(MenuRole::Minimize))]),
        ];
        assert_eq!(MenuItem::window_menu(&bar), Some(2));
        assert_eq!(MenuItem::window_menu(&bar[..2]), None);
        // A top-level role item is not a submenu of the bar.
        assert_eq!(
            MenuItem::window_menu(&[action(Some(MenuRole::Close))]),
            None
        );
        // Full screen under an earlier View menu: Window is still the one with
        // Minimize or Close.
        let view_then_window = vec![
            sub(vec![action(Some(MenuRole::Copy))]),
            sub(vec![action(None), action(Some(MenuRole::ToggleFullScreen))]),
            sub(vec![
                action(Some(MenuRole::Minimize)),
                action(Some(MenuRole::Close)),
            ]),
        ];
        assert_eq!(MenuItem::window_menu(&view_then_window), Some(2));
        // With no other window role, the menu holding full screen.
        assert_eq!(MenuItem::window_menu(&view_then_window[..2]), Some(1));
    }

    #[test]
    fn custom_title_bar_height_is_finite_positive_and_bounded() {
        for height in [
            None,
            Some(0.0),
            Some(-1.0),
            Some(f32::NAN),
            Some(f32::INFINITY),
        ] {
            assert_eq!(title_bar_height(height.map(Points)), None);
        }
        assert_eq!(title_bar_height(Some(px(42.0))), Some(px(42.0)));
        assert_eq!(title_bar_height(Some(px(300.0))), Some(px(200.0)));
    }

    #[test]
    fn mac_labels_use_symbols() {
        let copy = MenuRole::Copy.shortcut(true).unwrap();
        assert_eq!(copy.label_for(Os::MacOs), "⌘C");
        assert_eq!(
            MenuRole::Redo.shortcut(true).unwrap().label_for(Os::MacOs),
            "⇧⌘Z"
        );
        assert_eq!(
            MenuRole::ToggleFullScreen
                .shortcut(true)
                .unwrap()
                .label_for(Os::MacOs),
            "⌃⌘F"
        );
        assert_eq!(
            MenuRole::Copy
                .shortcut(false)
                .unwrap()
                .label_for(Os::Windows),
            "Ctrl+C"
        );
        // Off macOS it is `label()` as it was, `Win+` and all.
        let win = Shortcut {
            meta: true,
            ..Shortcut::key(Key::Char('e'))
        };
        assert_eq!(win.label_for(Os::Linux), win.label());
        assert_eq!(win.label_for(Os::Windows), win.label());
        assert_eq!(win.label_for(Os::Linux), "Win+E");
        let copy = MenuRole::Copy.shortcut(false).unwrap();
        assert_eq!(copy.label_for(Os::Linux), copy.label());
    }

    #[test]
    fn shortcuts_parse() {
        let s = Shortcut::parse("mod+shift+n", false).unwrap();
        assert_eq!(
            s,
            Shortcut {
                ctrl: true,
                shift: true,
                ..Shortcut::key(Key::Char('n'))
            }
        );
        // Labels stay the platform's style.
        assert_eq!(s.label(), "Ctrl+Shift+N");
        let mac = Shortcut::parse("cmdorctrl+,", true).unwrap();
        assert!(mac.meta && !mac.ctrl);
        assert_eq!(mac.key, Key::Char(','));
        assert_eq!(
            Shortcut::parse("meta+k", false),
            Shortcut::parse("cmd+k", false)
        );
        // Case does not matter, and a capital letter is not Shift.
        assert_eq!(Shortcut::parse("Mod+Shift+N", false), Ok(s));
        assert_eq!(
            Shortcut::parse("CMD+K", false),
            Shortcut::parse("cmd+k", false)
        );
        assert_eq!(
            Shortcut::parse("mod+N", false),
            Shortcut::parse("mod+n", false)
        );
        assert_eq!(
            Shortcut::parse("Escape", false),
            Shortcut::parse("escape", false)
        );
        assert_eq!(Shortcut::parse("F5", false), Shortcut::parse("f5", false));
        assert_eq!(
            Shortcut::parse("Ctrl+Plus", false),
            Shortcut::parse("ctrl+=", false)
        );
        assert_eq!(Key::parse("PageUp"), Some(Key::PageUp));
        // Print Screen is a key of a shortcut.
        for name in ["print", "PrintScreen", "prtsc"] {
            assert_eq!(Key::parse(name), Some(Key::PrintScreen), "{name}");
        }
        let print = Shortcut::parse("ctrl+shift+print", false).unwrap();
        assert_eq!(print.label(), "Ctrl+Shift+PrtSc");
        // `nsh/keymap` has no such key: the label stays the plain one.
        assert_eq!(print.label_for(Os::MacOs), print.label());
        assert!(!print.edits_text());
        // The plus key is the `=` key.
        assert_eq!(
            Shortcut::parse("ctrl+plus", false),
            Shortcut::parse("ctrl+=", false)
        );
        assert_eq!(
            Shortcut::parse("ctrl+minus", false),
            Shortcut::parse("ctrl+-", false)
        );
        assert_eq!(
            Shortcut::parse("arrowup", false),
            Shortcut::parse("up", false)
        );
        assert_eq!(Shortcut::parse("alt+f4", false).unwrap().key, Key::F(4));
        assert_eq!(
            Shortcut::parse("f11", false).unwrap(),
            Shortcut::key(Key::F(11))
        );
        let win = Shortcut::parse("win+option+pagedown", true).unwrap();
        assert!(win.meta && win.alt && win.key == Key::PageDown);
    }

    #[test]
    fn shortcuts_explain_errors() {
        // The same messages as `nsh/keymap`'s.
        let err = |t| Shortcut::parse(t, false).unwrap_err().0;
        assert_eq!(err(""), "invalid keystroke \"\": empty");
        assert!(err("mod+k mod+s").contains("one keystroke per binding"));
        assert!(err("mod+").contains("no key after the modifiers"));
        assert!(err("hyper+k").contains("unknown modifier \"hyper\""));
        assert!(err("ctrl+ctrl+k").contains("\"ctrl\" twice"));
        assert!(err("mod-k").contains("join modifiers and the key with \"+\": \"mod+k\""));
        // Hints suggest lowercase, whatever case the text was written in.
        assert!(err("Mod-N").contains("join modifiers and the key with \"+\": \"mod+n\""));
        assert!(err("CTRL++").contains("\"ctrl+plus\""));
        assert!(err("mod+?").contains("write \"shift+/\""));
        assert!(err("ctrl++").contains("write the plus key as \"plus\": \"ctrl+plus\""));
        assert!(err("ctrl+f25").contains("unknown key"));
    }

    #[test]
    fn shortcuts_find_items() {
        let copy = Shortcut::parse("ctrl+c", false).unwrap();
        let new = Shortcut::parse("ctrl+n", false).unwrap();
        let action = |id, shortcut, role| {
            MenuItem::Action(MenuAction {
                id,
                label: String::new(),
                shortcut: Some(shortcut),
                enabled: true,
                checked: None,
                role,
                when: When::Always,
                icon: None,
                symbol: None,
                destructive: false,
                subtitle: None,
            })
        };
        let menu = vec![MenuItem::Submenu {
            label: "File".into(),
            enabled: true,
            items: vec![
                action(1, new, None),
                MenuItem::Separator,
                action(0, copy, Some(MenuRole::Copy)),
            ],
            icon: None,
            symbol: None,
            inline: false,
        }];
        assert_eq!(MenuItem::find_shortcut(&menu, &new).map(|a| a.id), Some(1));
        // Text fields keep their own shortcuts.
        assert!(MenuItem::find_shortcut(&menu, &copy).is_none());
    }

    #[test]
    fn items_leave_a_focused_field_the_keys_it_uses_when_asked() {
        let item = |shortcut: &str, when| MenuAction {
            id: 1,
            label: String::new(),
            shortcut: Some(Shortcut::parse(shortcut, false).unwrap()),
            enabled: true,
            checked: None,
            role: None,
            when,
            icon: None,
            symbol: None,
            destructive: false,
            subtitle: None,
        };
        let fires = |shortcut, when| item(shortcut, when).fires_while_editing();
        assert!(fires("ctrl+z", When::Always));
        assert!(!fires("ctrl+z", When::Auto));
        assert!(!fires("ctrl+y", When::Auto));
        assert!(fires("ctrl+y", When::Always));
        assert!(!fires("delete", When::Auto));
        assert!(!fires("ctrl+enter", When::Auto));
        assert!(!fires("space", When::Auto));
        assert!(fires("ctrl+shift+n", When::Auto));
        assert!(fires("f5", When::Auto));
        assert!(!fires("ctrl+shift+n", When::NotEditing));
    }

    #[test]
    fn inline_submenus_expand_between_separators() {
        let action = |label: &str| {
            MenuItem::Action(MenuAction {
                id: 0,
                label: label.into(),
                shortcut: None,
                enabled: true,
                checked: None,
                role: None,
                when: When::Always,
                icon: None,
                symbol: None,
                destructive: false,
                subtitle: None,
            })
        };
        let items = [
            action("New"),
            MenuItem::Submenu {
                label: "Danger".into(),
                enabled: true,
                items: vec![action("Delete"), action("Wipe")],
                icon: None,
                symbol: None,
                inline: true,
            },
            action("Quit"),
            MenuItem::Submenu {
                label: "More".into(),
                enabled: true,
                items: vec![
                    action("Share"),
                    MenuItem::Submenu {
                        label: "Nested".into(),
                        enabled: true,
                        items: vec![action("Deep")],
                        icon: None,
                        symbol: None,
                        inline: true,
                    },
                ],
                icon: None,
                symbol: None,
                inline: false,
            },
        ];
        let expanded = MenuItem::with_inline_expanded(&items);
        assert_eq!(
            expanded
                .iter()
                .map(|i| match i {
                    MenuItem::Separator => "—".into(),
                    MenuItem::Action(a) => a.label.clone(),
                    MenuItem::Submenu {
                        label,
                        items,
                        inline,
                        ..
                    } => {
                        assert!(!inline, "nested non-inline kept");
                        format!(
                            "{label}[{}]",
                            items
                                .iter()
                                .map(|c| match c {
                                    MenuItem::Separator => "—",
                                    MenuItem::Action(a) => a.label.as_str(),
                                    MenuItem::Submenu { .. } => "sub",
                                })
                                .collect::<Vec<_>>()
                                .join(",")
                        )
                    }
                })
                .collect::<Vec<String>>(),
            [
                "New",
                "—",
                "Delete",
                "Wipe",
                "—",
                "Quit",
                "More[Share,—,Deep]",
            ]
            .map(str::to_owned)
        );
        // Separators only between groups: none leading or trailing.
        assert!(!matches!(expanded.first(), Some(MenuItem::Separator)));
        assert!(!matches!(expanded.last(), Some(MenuItem::Separator)));
        // A lone inline group: no separators around it.
        let alone = MenuItem::with_inline_expanded(&[MenuItem::Submenu {
            label: "Only".into(),
            enabled: true,
            items: vec![action("A"), action("B")],
            icon: None,
            symbol: None,
            inline: true,
        }]);
        assert_eq!(
            alone
                .iter()
                .map(|i| match i {
                    MenuItem::Action(a) => a.label.as_str(),
                    _ => "?",
                })
                .collect::<Vec<_>>(),
            ["A", "B"]
        );
        // An explicit separator after an inline section must not double.
        let after_inline = MenuItem::with_inline_expanded(&[
            action("A"),
            MenuItem::Submenu {
                label: "Group".into(),
                enabled: true,
                items: vec![action("B")],
                icon: None,
                symbol: None,
                inline: true,
            },
            MenuItem::Separator,
            action("C"),
        ]);
        assert_eq!(
            after_inline
                .iter()
                .map(|i| match i {
                    MenuItem::Separator => "—",
                    MenuItem::Action(a) => a.label.as_str(),
                    _ => "?",
                })
                .collect::<Vec<_>>(),
            ["A", "—", "B", "—", "C"]
        );
    }

    #[test]
    fn an_inline_section_with_leading_separators_does_not_double_them() {
        let action = |label: &str| {
            MenuItem::Action(MenuAction {
                id: 1,
                label: label.into(),
                shortcut: None,
                enabled: true,
                checked: None,
                role: None,
                when: When::Always,
                icon: None,
                symbol: None,
                destructive: false,
                subtitle: None,
            })
        };
        let section = |items: Vec<MenuItem>| MenuItem::Submenu {
            label: "Group".into(),
            enabled: true,
            items,
            icon: None,
            symbol: None,
            inline: true,
        };
        let outline = |items: &[MenuItem]| {
            MenuItem::with_inline_expanded(items)
                .iter()
                .map(|i| match i {
                    MenuItem::Separator => "—",
                    MenuItem::Action(a) => a.label.as_str(),
                    _ => "?",
                })
                .collect::<Vec<_>>()
                .join(",")
        };
        let body = || vec![MenuItem::Separator, action("B")];
        // After an item: one separator, not two.
        assert_eq!(outline(&[action("A"), section(body())]), "A,—,B");
        // First in the menu: no separator leads it.
        assert_eq!(outline(&[section(body()), action("C")]), "B,—,C");
    }

    #[test]
    fn a_disabled_inline_section_disables_its_items() {
        let action = |label: &str| {
            MenuItem::Action(MenuAction {
                id: 1,
                label: label.into(),
                shortcut: None,
                enabled: true,
                checked: None,
                role: None,
                when: Default::default(),
                icon: None,
                symbol: None,
                destructive: false,
                subtitle: None,
            })
        };
        let section = |enabled: bool| MenuItem::Submenu {
            label: "Group".into(),
            enabled,
            items: vec![
                action("B"),
                MenuItem::Submenu {
                    label: "More".into(),
                    enabled: true,
                    items: vec![action("C")],
                    icon: None,
                    symbol: None,
                    inline: false,
                },
            ],
            icon: None,
            symbol: None,
            inline: true,
        };
        let enabled = |items: &[MenuItem]| {
            items
                .iter()
                .map(|i| match i {
                    MenuItem::Action(a) => (a.label.clone(), a.enabled),
                    MenuItem::Submenu { label, enabled, .. } => (label.clone(), *enabled),
                    MenuItem::Separator => ("—".into(), true),
                })
                .collect::<Vec<_>>()
        };
        let off = MenuItem::with_inline_expanded(&[action("A"), section(false)]);
        assert_eq!(
            enabled(&off),
            [
                ("A".into(), true),
                ("—".into(), true),
                ("B".into(), false),
                ("More".into(), false)
            ]
        );
        let on = MenuItem::with_inline_expanded(&[action("A"), section(true)]);
        assert_eq!(
            enabled(&on),
            [
                ("A".into(), true),
                ("—".into(), true),
                ("B".into(), true),
                ("More".into(), true)
            ]
        );
    }
}
