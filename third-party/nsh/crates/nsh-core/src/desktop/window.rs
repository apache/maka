//! An app's windows (TS `nsh/desktop`'s `Window`, `WindowRef` and
//! `currentWindow()`; Rust [`crate::element::desktop::window`]).
//!
//! Every window of an app renders from the app's one engine: the main
//! window is the root, every other window a dialog root (a `modal` node)
//! the platform shows in a window of its own. A window's kind
//! ([`WindowKind`]) is a set of defaults for its attributes
//! ([`WindowAttributes::for_kind`]); the core resolves them, keeps one
//! record of each window's attributes and sends the platform what changed
//! once per commit ([`DesktopCommand::SetAttributes`](super::DesktopCommand)).
//! What the user also changes (the bounds, the mode, being open) starts
//! from the options ([`WindowOptions`]), changes through requests
//! ([`WindowRequest`]) and comes back as events ([`WindowEvent`]).

use super::{
    DisplayId, TitleBarControls, TitleBarStyle, WindowLevel, WindowPlacement, WindowState,
};
use crate::{
    NodeId,
    element::{JsHost, JsIn, JsKind, JsObject, JsOwned, JsValue, PropEnum, PropError, TsTypes},
    geometry::{Edges, Percentage, Point, Points, Size},
};

/// What a window is for: a set of defaults its attributes start from
/// ([`WindowAttributes::for_kind`]); any attribute set overrides its kind's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PropEnum)]
pub enum WindowKind {
    /// The main window and document windows: in the taskbar, activates
    /// when it opens, resizable, minimizable and maximizable.
    #[default]
    Normal,
    /// Settings, an about box, a confirmation: owned by the window that
    /// opened it and centered on it, neither minimizable nor maximizable,
    /// closed by Escape, not in the taskbar.
    Dialog,
    /// An inspector, a palette, a tool window: floats over its parent, not
    /// in the taskbar.
    Panel,
    /// A launcher, a tray popover, a command palette: no frame, floats on
    /// every workspace, closed by Escape and when it loses the focus, not
    /// in the taskbar. On macOS it takes the focus without activating the
    /// app, as Spotlight does, so it also shows over another app's full
    /// screen space.
    Popup,
    /// A HUD, captions, annotations: transparent, lets the pointer through,
    /// never takes the focus, above everything on every workspace. Needs
    /// the `windows` capability's `overlay`.
    Overlay,
}

/// A window's mode (TS `WindowMode`). Minimized is apart from it: a
/// maximized window that is minimized comes back maximized.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PropEnum, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "camelCase")]
pub enum WindowMode {
    /// A window of its own size.
    #[default]
    Normal,
    /// Maximized (zoomed on macOS).
    Maximized,
    /// In full screen.
    FullScreen,
}

/// How the user asked to close a window (`closePress`'s `reason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PropEnum)]
pub enum CloseReason {
    /// The window's close button (the system's or a view marked
    /// `windowControl: "close"`).
    #[default]
    CloseButton,
    /// The platform's close key (Command-W, Alt-F4).
    Shortcut,
    /// A menu's close item (the window menu, the Dock's or the taskbar's).
    Menu,
    /// The taskbar's or the window switcher's close action.
    Taskbar,
    /// The system: logging out, shutting down.
    System,
}

/// Why a window of the app's own closed (`<Window>`'s `onOpenChange`'s
/// `reason`): one of the platform's ([`WindowEvent::Closed`]), or the
/// app's `close()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PropEnum)]
pub enum WindowCloseCause {
    /// The user closed it ([`CloseReason`]) and `closeOnPress` let it close.
    #[default]
    ClosePress,
    /// Escape, with `closeOnEscape`.
    Escape,
    /// It lost the focus, with `closeOnBlur`.
    Blur,
    /// Its parent closed.
    ParentClose,
    /// The app closed it (`WindowRef.close()`): `<Window>` reports it too,
    /// so the app's `open` state follows. Never from the platform.
    Close,
}

/// On which workspaces (macOS Spaces, virtual desktops) a window shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PropEnum)]
pub enum Workspaces {
    /// The one it opened on.
    #[default]
    Current,
    /// Every one.
    All,
}

/// Whether a window takes the pointer (the names of a view's
/// `pointerEvents`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PropEnum)]
pub enum WindowPointerEvents {
    /// It takes the pointer.
    #[default]
    Auto,
    /// Presses and the pointer go through it to what is below. Needs the
    /// `windows` capability's `overlay`.
    None,
    /// Its root view is `box-none`: the window takes the pointer where it
    /// is over a view in the root that takes it under the views' own
    /// rules (`hidden`, `pointerEvents`, `hitSlop`, `overflow`), and lets
    /// it through to what is below everywhere else, as if the window were
    /// not there. Like a view's `box-none`, a view that fills the root
    /// still takes the pointer unless it is `box-none` (or `none`) itself;
    /// a background does not decide it. Needs the `windows` capability's
    /// `overlay`. Every desktop lets the pointer through this way; on
    /// Linux a rotated or skewed view and a rounded or `polygon()`
    /// `clipPath` count by the box around them.
    #[prop(rename = "box-none")]
    BoxNone,
}

/// The system material behind a window's content, named for what it is
/// for; each platform maps it to its own (macOS's visual effect materials,
/// Windows 11's Mica, Mica Alt and Acrylic).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PropEnum)]
pub enum Backdrop {
    /// No material: the window's own background.
    #[default]
    None,
    /// A window's background material.
    Window,
    /// A sidebar's.
    Sidebar,
    /// A popover's.
    Popover,
    /// A heads-up display's.
    Hud,
}

/// The state of a window's progress on the taskbar or the Dock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PropEnum)]
pub enum ProgressState {
    /// Running.
    #[default]
    Normal,
    /// Running, without a known share done.
    Indeterminate,
    /// Paused.
    Paused,
    /// Failed.
    Error,
}

/// A window's progress, shown on its taskbar button or the Dock's icon.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Default, JsObject)]
pub struct WindowProgress {
    /// The share done, from 0 to 1.
    pub value: Option<Percentage>,
    /// Its state.
    #[prop(default)]
    pub state: ProgressState,
}

/// Where a window's controls go in a hidden title bar (`controlsOffset`).
#[derive(Debug, Clone, Copy, PartialEq, Default, JsObject)]
pub struct ControlsOffset {
    /// Distance from the window's left edge to the close button's left edge, in points.
    pub x: Points,
    /// Distance from the window's top edge to the close button's top edge, in points;
    /// omit to keep the controls vertically centered in the bar.
    pub y: Option<Points>,
}

impl From<Point<Points>> for ControlsOffset {
    fn from(point: Point<Points>) -> Self {
        Self {
            x: point.x,
            y: Some(point.y),
        }
    }
}

/// The title bar a window has (`titleBar`).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Default, JsObject)]
pub struct TitleBarOptions {
    /// `Default`: the system's title bar; `Hidden`: the app draws its own,
    /// filling the window up to its top edge.
    #[prop(default)]
    pub style: TitleBarStyle,
    /// The app's bar's height in points, the system's window controls
    /// centered in it; the platform's own without it. The height moves the
    /// controls, not their size: macOS's traffic lights and Linux's GTK
    /// window buttons keep the size and spacing the system and its theme
    /// give them, however tall the bar is.
    pub height: Option<Points>,
    /// Where the system's window controls go in a hidden title bar, from the
    /// window's top left corner. Omitting `y` keeps them vertically centered
    /// in `height` (or AppKit's natural bar without one). On Windows the
    /// caption buttons move `x` in from the top right corner and `y` down,
    /// with the same inset below them, so their hover fills stay inside an
    /// inset header. GTK places its window buttons by the desktop's
    /// decoration layout, so on Linux it has no effect.
    pub controls_offset: Option<ControlsOffset>,
    /// Who draws the window's buttons (close, minimize, maximize):
    /// `System` keeps the platform's; `App` hides them for an app that
    /// draws its own (with `windowControl` views), and the environment's
    /// `title_bar` reports no area for them.
    #[prop(default)]
    pub controls: TitleBarControls,
}

/// How a window follows its content's laid-out size (`sizeToContent`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SizeToContent {
    /// It keeps the size it is given.
    #[default]
    Off,
    /// Its width and height follow the content's.
    Both,
    /// Its width follows the content's.
    Width,
    /// Its height follows the content's.
    Height,
}

/// TS: `boolean | "width" | "height"`.
impl JsValue for SizeToContent {
    fn ts_type(_types: &mut TsTypes) -> String {
        "boolean | \"width\" | \"height\"".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        if let Some(on) = value.as_bool() {
            return Ok(if on {
                SizeToContent::Both
            } else {
                SizeToContent::Off
            });
        }
        match value.as_string().as_deref() {
            Some("width") => Ok(SizeToContent::Width),
            Some("height") => Ok(SizeToContent::Height),
            _ => Err(value.expected("a boolean, \"width\" or \"height\"")),
        }
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        match self {
            SizeToContent::Off => false.to_js(host),
            SizeToContent::Both => true.to_js(host),
            SizeToContent::Width => "width".to_owned().to_js(host),
            SizeToContent::Height => "height".to_owned().to_js(host),
        }
    }
}

/// Where a window opens (`defaultPosition`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WindowPosition {
    /// Its top left corner at this point, in screen coordinates.
    At(Point<Points>),
    /// Centered on its display.
    Center,
    /// Centered on its parent.
    ParentCenter,
}

/// TS: `Point | "center" | "parentCenter"`.
impl JsValue for WindowPosition {
    fn ts_type(_types: &mut TsTypes) -> String {
        "Point | \"center\" | \"parentCenter\"".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        match value.as_string().as_deref() {
            Some("center") => Ok(WindowPosition::Center),
            Some("parentCenter") => Ok(WindowPosition::ParentCenter),
            Some(_) => Err(value.expected("a point, \"center\" or \"parentCenter\"")),
            None => Point::<Points>::from_js(value).map(WindowPosition::At),
        }
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        match self {
            WindowPosition::At(point) => point.to_js(host),
            WindowPosition::Center => "center".to_owned().to_js(host),
            WindowPosition::ParentCenter => "parentCenter".to_owned().to_js(host),
        }
    }
}

/// A view of a title bar the app draws that acts as one of the system's
/// window buttons (`desktop={{ windowControl }}`): the platform hit-tests it
/// as that button (Windows 11's snap layouts show over a maximize button)
/// and carries out its press; assistive technologies see the button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PropEnum)]
pub enum WindowControl {
    /// Minimizes the window.
    Minimize,
    /// Maximizes the window, or restores it.
    Maximize,
    /// Closes the window, as its close button (`closeOnPress` applies).
    Close,
}

/// An edge or a corner of a frameless window that a view resizes it by
/// (`desktop={{ windowResize }}`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PropEnum)]
pub enum ResizeEdge {
    /// The top edge.
    Top,
    /// The bottom edge.
    Bottom,
    /// The left edge.
    Left,
    /// The right edge.
    Right,
    /// The top left corner.
    TopLeft,
    /// The top right corner.
    TopRight,
    /// The bottom left corner.
    BottomLeft,
    /// The bottom right corner.
    BottomRight,
}

/// Declares [`WindowAttributes`] with its fields' JS names, and its
/// merging, diffing and conversions. A field is an `Option`: set or not
/// (a partial, a diff); a nullable attribute is an `Option<Option<_>>`,
/// `Some(None)` clearing it (`null` in JS).
macro_rules! attributes {
    (
        $(
            $(#[doc = $doc:literal])*
            $field:ident: $ty:ty = $js:literal, $nullable:tt;
        )*
    ) => {
        /// What only the app changes of a window (TS `WindowAttributes`):
        /// `<Window>`'s reactive props, `WindowRef.set()`'s argument, and
        /// the diff the core sends the platform. Every field is optional:
        /// one left out is not changed. A window's kind gives every
        /// attribute a default ([`WindowAttributes::for_kind`]).
        #[non_exhaustive]
        #[derive(Debug, Clone, PartialEq, Default)]
        pub struct WindowAttributes {
            $(
                $(#[doc = $doc])*
                pub $field: Option<$ty>,
            )*
        }

        impl WindowAttributes {
            /// The JS names of the attributes, in declaration order.
            pub const NAMES: &'static [&'static str] = &[$($js),*];

            /// Sets the fields `other` sets.
            pub fn merge(&mut self, other: &WindowAttributes) {
                $(
                    if let Some(v) = &other.$field {
                        self.$field = Some(v.clone());
                    }
                )*
            }

            /// The fields of `next` that differ from `self` (what was sent):
            /// `None` when nothing does.
            pub fn diff(&self, next: &WindowAttributes) -> Option<WindowAttributes> {
                let mut out = WindowAttributes::default();
                let mut any = false;
                $(
                    if next.$field.is_some() && next.$field != self.$field {
                        out.$field = next.$field.clone();
                        any = true;
                    }
                )*
                any.then_some(out)
            }

            /// No field is set.
            pub fn is_empty(&self) -> bool {
                true $(&& self.$field.is_none())*
            }

            /// Declares TS `WindowAttributes` in `types`, each attribute
            /// with its doc.
            pub(crate) fn declare(types: &mut TsTypes) -> String {
                types.declare("WindowAttributes", |types| {
                    let mut out = String::from(
                        "/** What only the app changes of a window: `<Window>`'s props and\n \
                         * `WindowRef.set()`'s argument. Its kind gives every attribute a\n \
                         * default. */\nexport interface WindowAttributes {\n",
                    );
                    $(
                        out.push_str("  /**");
                        let docs: &[&str] = &[$($doc),*];
                        for (i, line) in docs.iter().enumerate() {
                            if i > 0 {
                                out.push_str("\n   *");
                            }
                            out.push_str(line);
                        }
                        out.push_str(" */\n");
                        out.push_str(&format!(
                            "  {}: {};\n",
                            $js,
                            <$ty as JsValue>::ts_type(types)
                        ));
                    )*
                    out.push('}');
                    out
                })
            }

            /// The JS names of the fields set.
            pub fn names(&self) -> Vec<&'static str> {
                let mut out = Vec::new();
                $(
                    if self.$field.is_some() {
                        out.push($js);
                    }
                )*
                out
            }
        }

        /// TS: `WindowAttributes` (declared by `nsh/desktop`), a partial
        /// one: left-out keys are unchanged, `null` clears a nullable one.
        impl JsValue for WindowAttributes {
            fn ts_type(_types: &mut TsTypes) -> String {
                "Partial<WindowAttributes>".into()
            }

            fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
                if value.kind() != JsKind::Object {
                    return Err(value.expected("an object of window attributes"));
                }
                let mut out = WindowAttributes::default();
                $(
                    out.$field = attributes!(@read $nullable value, $js, $ty)?;
                )*
                Ok(out)
            }

            fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
                let owned = JsOwned::new(host, host.new_object()?);
                let object = owned.get().raw();
                $(
                    if let Some(v) = &self.$field {
                        host.set_field(object, $js, v.to_js(host)?.into_raw())?;
                    }
                )*
                Ok(owned)
            }
        }
    };
    (@read plain $value:ident, $js:literal, $ty:ty) => {{
        let v = $value.field($js)?;
        let v = v.get();
        if v.kind() == JsKind::Undefined {
            Ok(None)
        } else {
            <$ty>::from_js(v)
                .map(Some)
                .map_err(|e| PropError(format!("`{}`: {e}", $js)))
        }
    }};
    (@read nullable $value:ident, $js:literal, $ty:ty) => {{
        let v = $value.field($js)?;
        let v = v.get();
        if v.kind() == JsKind::Undefined {
            Ok(None)
        } else {
            <$ty>::from_js(v)
                .map(Some)
                .map_err(|e| PropError(format!("`{}`: {e}", $js)))
        }
    }};
}

attributes! {
    /// Shown in the title bar, the taskbar, the window switcher and to
    /// assistive technologies.
    title: String = "title", plain;
    /// The title bar: the system's, or hidden for one the app draws.
    title_bar: TitleBarOptions = "titleBar", plain;
    /// The system's frame (title bar and border), or none.
    frame: super::WindowFrameStyle = "frame", plain;
    /// The least size the user may give it (content size, points).
    min_size: Option<Size<Points>> = "minSize", nullable;
    /// The largest size the user may give it (content size, points).
    max_size: Option<Size<Points>> = "maxSize", nullable;
    /// The ratio of width to height the user's resizes keep its content
    /// at (`16 / 9`); the app's own `setBounds` is not limited.
    aspect_ratio: Option<f32> = "aspectRatio", nullable;
    /// The window follows its content's laid-out size.
    size_to_content: SizeToContent = "sizeToContent", plain;
    /// The user may resize it.
    resizable: bool = "resizable", plain;
    /// The user may move it.
    movable: bool = "movable", plain;
    /// The user may minimize it.
    minimizable: bool = "minimizable", plain;
    /// The user may maximize it.
    maximizable: bool = "maximizable", plain;
    /// The user may close it.
    closable: bool = "closable", plain;
    /// It takes the keyboard focus.
    focusable: bool = "focusable", plain;
    /// It activates (and takes the focus) when it opens or shows.
    activate: bool = "activate", plain;
    /// A press of its close button (or the close key) closes it at once;
    /// `false`: the app hears `closePress` and closes it when it decides.
    close_on_press: bool = "closeOnPress", plain;
    /// Escape closes it.
    close_on_escape: bool = "closeOnEscape", plain;
    /// Losing the focus closes it.
    close_on_blur: bool = "closeOnBlur", plain;
    /// How high it floats.
    level: WindowLevel = "level", plain;
    /// It shows in the taskbar.
    taskbar: bool = "taskbar", plain;
    /// The workspaces it shows on.
    workspaces: Workspaces = "workspaces", plain;
    /// Whether it takes the pointer.
    pointer_events: WindowPointerEvents = "pointerEvents", plain;
    /// Fill of the native root behind its content. Null restores its own style.
    background_color: Option<crate::Color> = "backgroundColor", nullable;
    /// Its background is transparent.
    transparent: bool = "transparent", plain;
    /// The system material behind its content.
    backdrop: Backdrop = "backdrop", plain;
    /// The system's shadow around it.
    shadow: bool = "shadow", plain;
    /// It shows in screen captures and recordings.
    capture: bool = "capture", plain;
    /// Progress on its taskbar button or the Dock's icon.
    progress: Option<WindowProgress> = "progress", nullable;
}

// `window().attributes(WindowAttributes { .. })`: a static value.
crate::static_reactive!(WindowAttributes: WindowAttributes);

impl WindowAttributes {
    /// Every attribute's default for a window of `kind`: what a window
    /// opened with no attributes of its own has.
    pub fn for_kind(kind: WindowKind) -> WindowAttributes {
        let normal = WindowAttributes {
            title: Some(String::new()),
            title_bar: Some(TitleBarOptions::default()),
            frame: Some(super::WindowFrameStyle::Default),
            min_size: Some(None),
            max_size: Some(None),
            aspect_ratio: Some(None),
            size_to_content: Some(SizeToContent::Off),
            resizable: Some(true),
            movable: Some(true),
            minimizable: Some(true),
            maximizable: Some(true),
            closable: Some(true),
            focusable: Some(true),
            activate: Some(true),
            close_on_press: Some(true),
            close_on_escape: Some(false),
            close_on_blur: Some(false),
            level: Some(WindowLevel::Normal),
            taskbar: Some(true),
            workspaces: Some(Workspaces::Current),
            pointer_events: Some(WindowPointerEvents::Auto),
            background_color: Some(None),
            transparent: Some(false),
            backdrop: Some(Backdrop::None),
            shadow: Some(true),
            capture: Some(true),
            progress: Some(None),
        };
        match kind {
            WindowKind::Normal => normal,
            WindowKind::Dialog => WindowAttributes {
                minimizable: Some(false),
                maximizable: Some(false),
                close_on_escape: Some(true),
                taskbar: Some(false),
                ..normal
            },
            WindowKind::Panel => WindowAttributes {
                minimizable: Some(false),
                maximizable: Some(false),
                level: Some(WindowLevel::Floating),
                taskbar: Some(false),
                activate: Some(false),
                ..normal
            },
            WindowKind::Popup => WindowAttributes {
                frame: Some(super::WindowFrameStyle::None),
                resizable: Some(false),
                minimizable: Some(false),
                maximizable: Some(false),
                close_on_escape: Some(true),
                close_on_blur: Some(true),
                level: Some(WindowLevel::Floating),
                taskbar: Some(false),
                workspaces: Some(Workspaces::All),
                ..normal
            },
            WindowKind::Overlay => WindowAttributes {
                frame: Some(super::WindowFrameStyle::None),
                resizable: Some(false),
                movable: Some(false),
                minimizable: Some(false),
                maximizable: Some(false),
                closable: Some(false),
                focusable: Some(false),
                activate: Some(false),
                level: Some(WindowLevel::AboveDock),
                taskbar: Some(false),
                workspaces: Some(Workspaces::All),
                pointer_events: Some(WindowPointerEvents::None),
                transparent: Some(true),
                shadow: Some(false),
                ..normal
            },
        }
    }

    /// The attributes of a window of `kind` given `own`: the kind's
    /// defaults with `own`'s fields over them.
    pub fn resolve(kind: WindowKind, own: &WindowAttributes) -> WindowAttributes {
        let mut out = WindowAttributes::for_kind(kind);
        out.merge(own);
        out
    }

    /// Whether these make the window an overlay's: click-through
    /// (`pointerEvents: "none"`, or `"box-none"` where nothing in it takes
    /// the pointer), which the `windows` capability's `overlay` grants.
    pub fn passes_pointer(&self) -> bool {
        matches!(
            self.pointer_events,
            Some(WindowPointerEvents::None | WindowPointerEvents::BoxNone)
        )
    }

    /// Keeps the values in their ranges: a size or an aspect ratio not
    /// finite and positive and a progress out of 0 to 1 are left out (with `false`), the title bar's height capped as
    /// [`super::title_bar_height`] does.
    pub fn sanitize(&mut self) -> bool {
        let mut fine = true;
        let size_ok = |s: &Size<Points>| {
            s.width.0.is_finite() && s.height.0.is_finite() && s.width.0 > 0.0 && s.height.0 > 0.0
        };
        for size in [&mut self.min_size, &mut self.max_size] {
            if let Some(Some(s)) = size
                && !size_ok(s)
            {
                *size = None;
                fine = false;
            }
        }
        if let Some(Some(r)) = self.aspect_ratio
            && !(r.is_finite() && r > 0.0)
        {
            self.aspect_ratio = None;
            fine = false;
        }
        if let Some(Some(p)) = &mut self.progress
            && let Some(v) = p.value
        {
            if !v.0.is_finite() {
                p.value = None;
                fine = false;
            } else {
                p.value = Some(Percentage(v.0.clamp(0.0, 1.0)));
            }
        }
        if let Some(t) = &mut self.title_bar {
            t.height = super::title_bar_height(t.height);
        }
        fine
    }
}

/// A window to open (TS `WindowOptions`): its identity, kind and
/// relations, the starting values of what the user also changes, and its
/// attributes ([`WindowAttributes`]).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WindowOptions {
    /// The app's id for it: one window per id (`"main"` is the main
    /// window's), and the key its bounds are kept under
    /// ([`Self::restore_bounds`]).
    pub id: String,
    /// What it is for: its attributes' defaults.
    pub kind: WindowKind,
    /// The id of the window that owns it: it stays above it, and minimizes
    /// and closes with it. Dialogs and panels default to the window that
    /// opened them.
    pub parent: Option<String>,
    /// The parent takes no input while it is open (dialogs).
    pub modal: bool,
    /// Its content size when it opens, in points.
    pub default_size: Option<Size<Points>>,
    /// Where it opens; dialogs default to their parent's center, other
    /// windows to where the system places them.
    pub default_position: Option<WindowPosition>,
    /// The display it opens on.
    pub display: Option<DisplayId>,
    /// The mode it opens in.
    pub default_mode: Option<WindowMode>,
    /// Opens where the user left it: the core keeps its placement under its
    /// id in the app's data, and fits it on the displays there are when it
    /// opens again.
    pub restore_bounds: bool,
    /// Its attributes (over its kind's defaults).
    pub attributes: WindowAttributes,
    /// One of NSH's own windows (the update prompt of `nsh/updater`), not
    /// the app's: `capabilities.windows` neither grants nor counts it. Set
    /// only by [`crate::element::desktop::open_builtin_window`].
    pub(crate) builtin: bool,
}

impl WindowOptions {
    /// Options of a window with `id`.
    pub fn new(id: impl Into<String>) -> WindowOptions {
        WindowOptions {
            id: id.into(),
            ..WindowOptions::default()
        }
    }
}

/// Launch-time options for the first app window: nsh.json `"window"`, which
/// the command line writes into the app's `app.json` (and the dev server's
/// app info) and the runners read before any JS runs. The same keys as
/// `WindowOptions` without `id`, `kind`, `parent` and `modal`: every
/// attribute, `defaultSize`, `defaultPosition`, `display`, `defaultMode`
/// and `restoreBounds`. The app declares the window with `<Window>` or
/// [`crate::element::desktop::window()`] and inherits these; its own options
/// override them. The retired `defaultVisible` is ignored with a warning
/// (window model v2: the app host never shows). An unmodified window made before the
/// app was known (a development host's) follows the attributes the engine
/// sends with the first frame ([`crate::Core::set_main_window`]).
///
/// Only standalone builds read it (their `app.json`). Signed packages
/// (`.nshpkg`) carry none: they run in host apps, which own their windows.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MainWindowOptions {
    /// Its content size when it opens.
    pub default_size: Option<Size<Points>>,
    /// Where it opens.
    pub default_position: Option<WindowPosition>,
    /// The display it opens on (the system's choice when it is not there).
    pub display: Option<DisplayId>,
    /// The mode it opens in.
    pub default_mode: Option<WindowMode>,
    /// Opens where the user left it (the runner keeps its placement).
    pub restore_bounds: bool,
    /// The attributes the app sets (the platform's main window keeps its
    /// own for the rest: the app's name as its title, ...).
    pub attributes: WindowAttributes,
}

impl MainWindowOptions {
    /// Where to open the main window with `restoreBounds`: the placement
    /// the app's last run kept in `storage` (the app's own, as the engine
    /// is given it), fitted on `displays`, the ones there are now. `None`
    /// without `restoreBounds`, or with nothing kept: the window opens by
    /// `defaultSize`, `defaultPosition`, `display` and `defaultMode`. For
    /// the runners, before they make the window; the engine keeps the
    /// placement as the window changes ([`crate::Core::set_main_window`]).
    pub fn kept_placement(
        &self,
        storage: &dyn crate::storage::StorageBackend,
        displays: &[super::Display],
    ) -> Option<WindowPlacement> {
        if !self.restore_bounds {
            return None;
        }
        let entries = storage
            .load()
            .map_err(|e| log::warn!("nsh: the main window's placement could not be read: {e}"))
            .ok()?;
        let json = entries.get(&placement_key("main"))?;
        let placement = serde_json::from_str::<WindowPlacement>(json).ok()?;
        Some(placement.fit_on_displays(displays))
    }

    /// Whether the host shows when the app starts: never in the window model
    /// v2, where it is the invisible app host; the app declares its windows
    /// with `<Window>`.
    #[doc(hidden)]
    pub fn visible_at_launch(&self) -> bool {
        false
    }

    /// The keys `"window"` takes besides the attributes.
    const KEYS: &'static [&'static str] = &[
        "defaultSize",
        "defaultPosition",
        "display",
        "defaultMode",
        "restoreBounds",
    ];

    /// Keys `"window"` no longer takes: ignored with a warning, whatever
    /// their value, so an older nsh.json still builds.
    const RETIRED: &'static [&'static str] = &["defaultVisible"];

    /// Reads nsh.json's (or `app.json`'s) `"window"`: an unknown key or a
    /// wrong value is an error, as in the rest of nsh.json. A retired key
    /// (`defaultVisible`) is ignored with a warning.
    pub fn from_json(json: &crate::JsonValue) -> Result<MainWindowOptions, String> {
        let object = json
            .as_object()
            .ok_or_else(|| "\"window\" is an object".to_owned())?;
        for key in object.keys() {
            if Self::RETIRED.contains(&key.as_str()) {
                log::warn!("nsh.json \"window.{key}\" is retired and has no effect: remove it");
                continue;
            }
            if !WindowAttributes::NAMES.contains(&key.as_str())
                && !Self::KEYS.contains(&key.as_str())
            {
                return Err(format!("\"window\": unknown key {key:?}"));
            }
        }
        let read =
            |key: &str| -> Option<&crate::JsonValue> { object.get(key).filter(|v| !v.is_null()) };
        fn typed<T: JsValue>(key: &str, v: Option<&crate::JsonValue>) -> Result<Option<T>, String> {
            v.map(|v| {
                crate::element::from_json::<T>(v).map_err(|e| format!("\"window.{key}\": {e}"))
            })
            .transpose()
        }
        let mut attributes = object.clone();
        for key in Self::RETIRED {
            attributes.remove(*key);
        }
        let mut own =
            crate::element::from_json::<WindowAttributes>(&crate::JsonValue::Object(attributes))
                .map_err(|e| format!("\"window\": {e}"))?;
        own.sanitize();
        let options = MainWindowOptions {
            default_size: typed("defaultSize", read("defaultSize"))?,
            default_position: typed("defaultPosition", read("defaultPosition"))?,
            display: typed("display", read("display"))?,
            default_mode: typed("defaultMode", read("defaultMode"))?,
            restore_bounds: typed("restoreBounds", read("restoreBounds"))?.unwrap_or(false),
            attributes: own,
        };
        if let Some(size) = options.default_size
            && !(size.width.0.is_finite()
                && size.height.0.is_finite()
                && size.width.0 > 0.0
                && size.height.0 > 0.0)
        {
            return Err("\"window.defaultSize\": a positive width and height".into());
        }
        Ok(options)
    }
}

/// Opens and applies the app's windows of its own in place of the
/// platform's built-in one. Every desktop backend opens these windows
/// itself (`<Window>` and `Window.open` work wherever NSH runs on a desktop,
/// embedded or standalone); a host that wants them as its own windows (a
/// GPUI app's), or a test's fake, sets this instead. The core hands it every command addressed to a window of the
/// app's own (opening it, its attributes' diffs, the requests); the main
/// window's stay with the platform. It reports what happens to a window
/// back as the platform would: [`WindowEvent`]s on the window's root node
/// (`EngineControl::dispatch_event` with `EventKind::Window`).
pub trait WindowBackend: Send + Sync {
    /// Carries out `command` for the window whose root node is `window`.
    fn command(&self, window: crate::NodeId, command: &super::DesktopCommand);
}

/// The TypeScript declarations of `nsh/desktop`'s window types, generated
/// from the Rust types: the attributes, the options, the placement, the
/// displays and the names of their enumerations. `nsh-js` declares the
/// window handle and the component around them.
#[doc(hidden)]
pub fn declarations() -> String {
    if !crate::element::DECLARATIONS {
        return String::new();
    }
    use std::fmt::Write as _;
    let mut types = TsTypes::default();
    let mut out = String::new();
    // The enumerations declare themselves (with their own docs) as their
    // types are asked for; only a type that has no declaration of its own
    // gets an alias here.
    WindowKind::ts_type(&mut types);
    WindowMode::ts_type(&mut types);
    CloseReason::ts_type(&mut types);
    WindowCloseCause::ts_type(&mut types);
    WindowControl::ts_type(&mut types);
    ResizeEdge::ts_type(&mut types);
    let _ = write!(
        out,
        "/** A display, the same in the app's next launch (sixteen hexadecimal digits). */\n\
         export type DisplayId = {};\n\n",
        DisplayId::ts_type(&mut types)
    );
    WindowAttributes::declare(&mut types);
    WindowPlacement::ts_type(&mut types);
    super::Display::ts_type(&mut types);
    let options = format!(
        "/** A window to open (`<Window>`'s props, `Window.open`'s options): its\n \
         * identity, kind and relations, the starting values of what the user\n \
         * also changes, and its attributes. */\n\
         export interface WindowOptions extends Partial<WindowAttributes> {{\n  \
         /** The app's id for it: one window per id, the key its bounds are kept\n   \
         * under (`restoreBounds`). `\"main\"` is a conventional first-window id,\n   \
         * with no special behavior. */\n  \
         id: string;\n  \
         /** What it is for: its attributes' defaults (`\"normal\"`). */\n  \
         kind?: WindowKind;\n  \
         /** The window that owns it (a `WindowRef` or an id): it stays above\n   \
         * it and closes with it. */\n  \
         parent?: WindowRef | string;\n  \
         /** Its parent takes no input while it is open (dialogs). */\n  \
         modal?: boolean;\n  \
         /** Its content size when it opens, in points. */\n  \
         defaultSize?: {size};\n  \
         /** Where it opens: a point on the screen, the display's center or\n   \
         * its parent's. */\n  \
         defaultPosition?: {position};\n  \
         /** The display it opens on. */\n  \
         display?: DisplayId;\n  \
         /** The mode it opens in. */\n  \
         defaultMode?: WindowMode;\n  \
         /** Opens where the user left it: its placement is kept under its id\n   \
         * and fitted on the displays there are when it opens again. */\n  \
         restoreBounds?: boolean;\n}}\n",
        size = Size::<Points>::ts_type(&mut types),
        position = WindowPosition::ts_type(&mut types),
    );
    out.push_str(&options);
    for declaration in types.declarations() {
        let _ = write!(out, "\n{declaration}\n");
    }
    out
}

/// TS: `WindowOptions` (declared by `nsh/desktop`): `id`, `kind`,
/// `parent` (an id; `nsh-js` also takes a `WindowRef`), the creation-time
/// fields, and every attribute.
impl JsValue for WindowOptions {
    fn ts_type(_types: &mut TsTypes) -> String {
        "WindowOptions".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        if value.kind() != JsKind::Object {
            return Err(value.expected("window options"));
        }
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
        let mut options = WindowOptions {
            id: get::<String>(value, "id")?.ok_or_else(|| PropError("`id`: a string".into()))?,
            kind: get(value, "kind")?.unwrap_or_default(),
            modal: get(value, "modal")?.unwrap_or(false),
            default_size: get(value, "defaultSize")?,
            default_position: get(value, "defaultPosition")?,
            display: get(value, "display")?,
            default_mode: get(value, "defaultMode")?,
            restore_bounds: get(value, "restoreBounds")?.unwrap_or(false),
            attributes: WindowAttributes::from_js(value)?,
            ..WindowOptions::default()
        };
        // A `WindowRef` (an object with an `id`) or an id.
        let parent = value.field("parent")?;
        let parent = parent.get();
        options.parent = match parent.kind() {
            JsKind::Undefined | JsKind::Null => None,
            JsKind::String => parent.as_string(),
            JsKind::Object => get::<String>(parent, "id")?,
            _ => return Err(PropError("`parent`: a WindowRef or a window id".into())),
        };
        if let Some(size) = options.default_size
            && !(size.width.0.is_finite()
                && size.height.0.is_finite()
                && size.width.0 > 0.0
                && size.height.0 > 0.0)
        {
            return Err(PropError(
                "`defaultSize`: a positive width and height".into(),
            ));
        }
        Ok(options)
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        let owned = self.attributes.to_js(host)?;
        let object = owned.get().raw();
        host.set_field(object, "id", self.id.to_js(host)?.into_raw())?;
        host.set_field(object, "kind", self.kind.to_js(host)?.into_raw())?;
        if let Some(parent) = &self.parent {
            host.set_field(object, "parent", parent.to_js(host)?.into_raw())?;
        }
        host.set_field(object, "modal", self.modal.to_js(host)?.into_raw())?;
        if let Some(v) = self.default_size {
            host.set_field(object, "defaultSize", v.to_js(host)?.into_raw())?;
        }
        if let Some(v) = self.default_position {
            host.set_field(object, "defaultPosition", v.to_js(host)?.into_raw())?;
        }
        if let Some(v) = self.display {
            host.set_field(object, "display", v.to_js(host)?.into_raw())?;
        }
        if let Some(v) = self.default_mode {
            host.set_field(object, "defaultMode", v.to_js(host)?.into_raw())?;
        }
        host.set_field(
            object,
            "restoreBounds",
            self.restore_bounds.to_js(host)?.into_raw(),
        )?;
        Ok(owned)
    }
}

/// What the platform gets to open a window
/// ([`DesktopCommand::OpenWindow`](super::DesktopCommand::OpenWindow)): the
/// options with their attributes resolved (every field set: the kind's
/// defaults with the app's over them), the parent's root node and the
/// placement kept from an earlier launch.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OpenWindow {
    /// The options, [`WindowOptions::attributes`] resolved.
    pub options: WindowOptions,
    /// The implicit first window `mount` opens around a released app's
    /// plain root: the main window that app always had, not a window of
    /// its own, so `capabilities.windows` does not grant it.
    #[doc(hidden)]
    pub implicit: bool,
    /// The root node of the parent window, if the app has it open.
    pub parent: Option<NodeId>,
    /// The placement kept for its id ([`WindowOptions::restore_bounds`]),
    /// fitted on the displays there are now: it wins over the default size,
    /// position and mode.
    pub placement: Option<WindowPlacement>,
}

/// What the app asks of a window
/// ([`DesktopCommand::Request`](super::DesktopCommand::Request)). Requests
/// are not results: the platform may decline or adjust one (a window
/// manager that does not let windows place themselves), and the window's
/// state ([`WindowState`]) says what happened.
#[derive(Debug, Clone, PartialEq)]
pub enum WindowRequest {
    /// Shows it, restoring it when minimized.
    Show,
    /// Hides it.
    Hide,
    /// Shows it, brings it to the front of its level and focuses it (the
    /// app activates).
    Focus,
    /// Closes it, whatever `closeOnPress` says (the main window: as the
    /// user closing it, the app ends with its last window).
    Close,
    /// Minimizes it.
    Minimize,
    /// Brings it back from being minimized, in the mode it had.
    Restore,
    /// Puts it in this mode (doing it again changes nothing).
    SetMode(WindowMode),
    /// Moves and sizes it (screen coordinates, points; a field left out
    /// keeps its value).
    SetBounds(super::WindowFrame),
    /// Sizes its content area (what its root view fills) to these, a side
    /// left out keeping its size; its top left corner stays unless a height
    /// increase would push a window that was inside its display area past
    /// the bottom edge, in which case it shifts up to keep the bottom in.
    /// What the core sends for `sizeToContent`, having measured the content.
    SetContentSize {
        /// The content's width.
        width: Option<Points>,
        /// The content's height.
        height: Option<Points>,
    },
    /// Puts it in a mode with its normal bounds: restored to the bounds,
    /// then maximized or in full screen when the mode says so; the core has
    /// fitted the bounds on the displays there are.
    SetPlacement(WindowPlacement),
    /// Centers it on a display (its own without one).
    Center {
        /// The display.
        display: Option<DisplayId>,
    },
    /// Asks for the user's attention: the Dock's icon bounces, the taskbar
    /// button flashes.
    RequestAttention {
        /// Until the user activates the app (else once).
        critical: bool,
    },
}

/// What a platform reports about a window of the app's own, on its root
/// node ([`crate::EventKind::Window`]). The main window reports its state
/// in the environment ([`crate::platform::Environment::window_state`]).
#[derive(Debug, Clone, PartialEq)]
pub enum WindowEvent {
    /// Its state changed; a move or a resize is reported once it settles.
    State(Box<WindowState>),
    /// The area of its title bar while the app hides it
    /// ([`TitleBarStyle::Hidden`]), as the environment's
    /// [`crate::platform::Environment::title_bar`] is the main window's:
    /// `top` the bar's height, `left` and `right` the widths its window
    /// controls take; all 0 while the system shows its title bar. Reported
    /// before the window's first state and whenever it changes (a change of
    /// style, of mode, of display).
    TitleBar(Edges<Points>),
    /// The user asked to close it: reported whether or not `closeOnPress`
    /// let the platform close it (then [`WindowEvent::Closed`] follows).
    ClosePress {
        /// How they asked.
        reason: CloseReason,
    },
    /// The platform closed it by itself (a policy the app set: its root
    /// stays until the app removes it, hidden).
    Closed {
        /// Which policy.
        cause: WindowCloseCause,
    },
    /// The OS asked the app to show itself: macOS's Dock or Finder reopen,
    /// or a second launch on Windows or Linux. Reported on the root only.
    /// The app opens or focuses the window it wants; NSH shows none by
    /// itself ([`crate::element::desktop::on_reopen`]).
    Reopen,
    /// The user asked to quit the app (its Quit item, the platform's quit
    /// key) while the app listens to quit requests
    /// ([`super::DesktopCommand::SetQuitOnRequest`]): the platform did not
    /// quit. Reported on the root only.
    QuitRequest,
}

/// The record the core keeps of one window's attributes: what it last sent
/// the platform, and what was set since.
#[derive(Debug, Clone, Default)]
pub(crate) struct WindowRecord {
    /// What the platform has.
    pub(crate) sent: WindowAttributes,
    /// Set since the last commit (merged over `sent`).
    pub(crate) pending: WindowAttributes,
    /// The content size last sent for `sizeToContent`.
    pub(crate) fitted: Option<Size<Points>>,
    /// The size it opened at, its content's until the platform reports
    /// it (`Core::set_root_size`).
    pub(crate) size: Option<Size<Points>>,
    /// Whether this window is the implicit first window created by `mount`
    /// for a plain root that declared no `<Window>` scenes.
    pub(crate) implicit: bool,
    /// Whether this is one of NSH's own windows
    /// ([`WindowOptions::builtin`]).
    pub(crate) builtin: bool,
}

impl WindowRecord {
    /// A window the platform opened with `attributes`, at `size`.
    pub(crate) fn opened(
        attributes: WindowAttributes,
        size: Option<Size<Points>>,
        implicit: bool,
        builtin: bool,
    ) -> WindowRecord {
        WindowRecord {
            sent: attributes,
            pending: WindowAttributes::default(),
            fitted: None,
            size,
            implicit,
            builtin,
        }
    }

    pub(crate) fn background_color(&self) -> Option<crate::Color> {
        self.pending
            .background_color
            .or(self.sent.background_color)
            .flatten()
    }

    /// Which of its sides follow its content (`sizeToContent`): (width,
    /// height).
    pub(crate) fn fits(&self) -> (bool, bool) {
        match self.pending.size_to_content.or(self.sent.size_to_content) {
            None | Some(SizeToContent::Off) => (false, false),
            Some(SizeToContent::Both) => (true, true),
            Some(SizeToContent::Width) => (true, false),
            Some(SizeToContent::Height) => (false, true),
        }
    }

    /// What to send this commit: the pending fields that differ from what
    /// was sent, now counted as sent.
    pub(crate) fn take_diff(&mut self) -> Option<WindowAttributes> {
        let pending = std::mem::take(&mut self.pending);
        let diff = self.sent.diff(&pending)?;
        self.sent.merge(&diff);
        Some(diff)
    }
}

/// The key the core keeps a window's placement under in the app's storage
/// ([`WindowOptions::restore_bounds`]).
pub(crate) fn placement_key(id: &str) -> String {
    format!("nsh.window:{id}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{px, size};

    #[test]
    fn kinds_give_every_attribute_a_default() {
        for kind in [
            WindowKind::Normal,
            WindowKind::Dialog,
            WindowKind::Panel,
            WindowKind::Popup,
            WindowKind::Overlay,
        ] {
            let a = WindowAttributes::for_kind(kind);
            assert_eq!(
                a.names().len(),
                WindowAttributes::NAMES.len(),
                "{kind:?} leaves an attribute out"
            );
        }
        let dialog = WindowAttributes::for_kind(WindowKind::Dialog);
        assert_eq!(dialog.close_on_escape, Some(true));
        assert_eq!(dialog.taskbar, Some(false));
        assert_eq!(dialog.maximizable, Some(false));
        let popup = WindowAttributes::for_kind(WindowKind::Popup);
        assert_eq!(popup.close_on_blur, Some(true));
        assert_eq!(popup.frame, Some(super::super::WindowFrameStyle::None));
        let overlay = WindowAttributes::for_kind(WindowKind::Overlay);
        assert!(overlay.passes_pointer());
        assert_eq!(overlay.focusable, Some(false));
        assert!(!WindowAttributes::for_kind(WindowKind::Normal).passes_pointer());
    }

    #[test]
    fn windows_show_in_captures_unless_the_app_says_not() {
        // Every kind shows in screen captures by default: leaving a
        // window out of them is the app's choice, never a kind's.
        for kind in [
            WindowKind::Normal,
            WindowKind::Dialog,
            WindowKind::Panel,
            WindowKind::Popup,
            WindowKind::Overlay,
        ] {
            assert_eq!(WindowAttributes::for_kind(kind).capture, Some(true));
        }
        let json = serde_json::json!({ "capture": false });
        let a = crate::element::from_json::<WindowAttributes>(&json).unwrap();
        assert_eq!(a.capture, Some(false));
        assert_eq!(a.names(), ["capture"]);
        let resolved = WindowAttributes::resolve(WindowKind::Overlay, &a);
        assert_eq!(resolved.capture, Some(false));
        // Only the change is sent to the platform.
        let before = WindowAttributes::for_kind(WindowKind::Normal);
        let diff = before.diff(&resolved).unwrap();
        assert_eq!(diff.capture, Some(false));
        assert!(
            crate::element::from_json::<WindowAttributes>(&serde_json::json!({ "capture": "no" }))
                .is_err()
        );
    }

    #[test]
    fn a_box_none_window_passes_the_pointer() {
        let json = serde_json::json!({ "pointerEvents": "box-none" });
        let a = crate::element::from_json::<WindowAttributes>(&json).unwrap();
        assert_eq!(a.pointer_events, Some(WindowPointerEvents::BoxNone));
        // It lets the pointer through where nothing takes it: the
        // `overlay` grant, as `none`.
        assert!(a.passes_pointer());
        // The view's spelling only.
        let json = serde_json::json!({ "pointerEvents": "boxNone" });
        assert!(crate::element::from_json::<WindowAttributes>(&json).is_err());
    }

    #[test]
    fn title_bars_say_who_draws_the_window_buttons() {
        let read = |json: serde_json::Value| {
            crate::element::from_json::<WindowAttributes>(&json).map(|a| a.title_bar)
        };
        // The system's by default, also in an object without it.
        assert_eq!(
            TitleBarOptions::default().controls,
            TitleBarControls::System
        );
        let bar = read(serde_json::json!({ "titleBar": { "style": "hidden" } }))
            .unwrap()
            .unwrap();
        assert_eq!(bar.style, TitleBarStyle::Hidden);
        assert_eq!(bar.controls, TitleBarControls::System);
        let bar = read(serde_json::json!({
            "titleBar": { "style": "hidden", "height": 40, "controls": "app" }
        }))
        .unwrap()
        .unwrap();
        assert_eq!(bar.controls, TitleBarControls::App);
        assert_eq!(bar.height, Some(Points(40.0)));
        let bar = read(serde_json::json!({ "titleBar": { "controls": "system" } }))
            .unwrap()
            .unwrap();
        assert_eq!(bar.controls, TitleBarControls::System);
        // Only the two words.
        assert!(read(serde_json::json!({ "titleBar": { "controls": "none" } })).is_err());
        assert!(read(serde_json::json!({ "titleBar": { "controls": true } })).is_err());
        // nsh.json's first window takes it too.
        let options = MainWindowOptions::from_json(
            &serde_json::from_str::<crate::JsonValue>(
                r#"{"titleBar":{"style":"hidden","controls":"app"}}"#,
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            options.attributes.title_bar.map(|b| b.controls),
            Some(TitleBarControls::App)
        );
    }

    #[test]
    fn the_apps_attributes_override_the_kinds() {
        let own = WindowAttributes {
            taskbar: Some(true),
            title: Some("Settings".into()),
            ..WindowAttributes::default()
        };
        let a = WindowAttributes::resolve(WindowKind::Dialog, &own);
        assert_eq!(a.taskbar, Some(true));
        assert_eq!(a.title.as_deref(), Some("Settings"));
        assert_eq!(a.close_on_escape, Some(true));
    }

    #[test]
    fn main_windows_open_where_they_were_kept() {
        use crate::{
            desktop::{Display, DisplayId, WindowMode},
            geometry::{Bounds, point, px, size},
            storage::{StorageBackend, StorageChange},
        };
        struct Kept(String);
        impl StorageBackend for Kept {
            fn load(&self) -> Result<std::collections::BTreeMap<String, String>, String> {
                Ok([("nsh.window:main".to_owned(), self.0.clone())].into())
            }
            fn write(&self, _: StorageChange) -> Result<(), String> {
                Ok(())
            }
        }
        let display = Display::new(
            DisplayId(1),
            Bounds::new(point(px(0.0), px(0.0)), size(px(1440.0), px(900.0))),
            Bounds::new(point(px(0.0), px(25.0)), size(px(1440.0), px(875.0))),
            true,
        );
        let kept = Kept(
            r#"{"mode":"maximized","bounds":{"origin":{"x":-3000,"y":0},"size":{"width":800,"height":600}}}"#
                .into(),
        );
        let mut options = MainWindowOptions::default();
        assert_eq!(
            options.kept_placement(&kept, std::slice::from_ref(&display)),
            None
        );
        options.restore_bounds = true;
        // On a display that is gone: centered on the one there is.
        assert_eq!(
            options.kept_placement(&kept, &[display]),
            Some(WindowPlacement::new(
                WindowMode::Maximized,
                Bounds::new(point(px(320.0), px(162.5)), size(px(800.0), px(600.0)))
            ))
        );
    }

    #[test]
    fn the_main_window_may_start_hidden() {
        let read = |json: &str| {
            MainWindowOptions::from_json(&serde_json::from_str::<crate::JsonValue>(json).unwrap())
        };
        // The host never shows. The retired `defaultVisible` is ignored
        // with a warning, whatever its value, so an older nsh.json builds.
        assert!(!MainWindowOptions::default().visible_at_launch());
        let shown = read(r#"{"title":"Mail"}"#).unwrap();
        assert!(!shown.visible_at_launch());
        assert!(
            !read(r#"{"defaultVisible":true}"#)
                .unwrap()
                .visible_at_launch()
        );
        let hidden = read(r#"{"defaultVisible":false,"title":"Mail"}"#).unwrap();
        assert!(!hidden.visible_at_launch());
        assert_eq!(hidden.attributes.title.as_deref(), Some("Mail"));
        assert_eq!(
            read(r#"{"defaultVisible":"no","title":"Mail"}"#).unwrap(),
            hidden
        );
        // Other unknown keys are still errors.
        assert!(read(r#"{"defaultHidden":true}"#).is_err());
    }

    #[test]
    fn diffs_send_only_what_changed() {
        let mut record = WindowRecord::opened(
            WindowAttributes::resolve(WindowKind::Normal, &Default::default()),
            None,
            false,
            false,
        );
        // Setting what it has sends nothing.
        record.pending.title = Some(String::new());
        assert_eq!(record.take_diff(), None);
        // Two sets in one commit: one diff with the last values.
        record.pending.merge(&WindowAttributes {
            title: Some("A".into()),
            ..Default::default()
        });
        record.pending.merge(&WindowAttributes {
            title: Some("B".into()),
            level: Some(WindowLevel::Floating),
            ..Default::default()
        });
        let diff = record.take_diff().unwrap();
        assert_eq!(diff.names(), ["title", "level"]);
        assert_eq!(diff.title.as_deref(), Some("B"));
        assert_eq!(record.take_diff(), None);
        // Clearing a nullable attribute is a change.
        record.pending.min_size = Some(Some(size(px(10.0), px(10.0))));
        assert!(record.take_diff().is_some());
        record.pending.min_size = Some(None);
        assert_eq!(record.take_diff().unwrap().min_size, Some(None));
    }

    #[test]
    fn the_main_windows_record_sends_every_first_set() {
        // The main window's record starts empty: the runner applied its
        // launch attributes, which the core does not know.
        let mut record = WindowRecord::default();
        record.pending.title = Some(String::new());
        assert_eq!(record.take_diff().unwrap().title.as_deref(), Some(""));
    }

    #[test]
    fn values_out_of_range_are_left_out() {
        let mut a = WindowAttributes {
            min_size: Some(Some(size(px(-1.0), px(10.0)))),
            aspect_ratio: Some(Some(0.0)),
            progress: Some(Some(WindowProgress {
                value: Some(Percentage(2.0)),
                state: ProgressState::Normal,
            })),
            ..Default::default()
        };
        assert!(!a.sanitize());
        assert_eq!(a.min_size, None);
        assert_eq!(a.aspect_ratio, None);
        assert_eq!(a.progress.unwrap().unwrap().value, Some(Percentage(1.0)));
        for bad in [f32::NAN, f32::INFINITY, -1.5] {
            let mut a = WindowAttributes {
                aspect_ratio: Some(Some(bad)),
                ..Default::default()
            };
            assert!(!a.sanitize());
            assert_eq!(a.aspect_ratio, None);
        }
        // A ratio given and `null` (cleared) are both kept.
        for fine in [Some(16.0 / 9.0), None] {
            let mut a = WindowAttributes {
                aspect_ratio: Some(fine),
                ..Default::default()
            };
            assert!(a.sanitize());
            assert_eq!(a.aspect_ratio, Some(fine));
        }
    }
}
